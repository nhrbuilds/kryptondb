//! Database lifecycle and branch management.

use super::*;

impl Engine {
    /// Fork an existing database into an isolated branch in O(1) time.
    pub fn fork_database(&self, source_db: &str, target_db: &str) -> Result<(), EngineError> {
        validate_db_name(source_db)?;
        validate_db_name(target_db)?;
        if is_system_db(target_db) {
            return Err(EngineError::InvalidName(format!(
                "target '{}' is a system db",
                target_db
            )));
        }
        // Serialize target reservation with all other forks and drops. In
        // durable mode the fork base is written below; doing that only after
        // the target is known to be free prevents a rejected duplicate fork
        // from changing the target's recovery metadata.
        let mut databases = self.databases.write();
        if databases.contains_key(target_db) {
            return Err(EngineError::DatabaseExists(target_db.to_string()));
        }
        let src_handle = databases
            .get(source_db)
            .cloned()
            .ok_or_else(|| EngineError::DatabaseNotFound(source_db.to_string()))?;
        // Preserve get_handle's activity semantics for TTL-enabled parents.
        self.touch_ttl(source_db);
        // The fork is O(1): the state is copied by a pointer bump, never
        // by a document copy. The READ lock keeps the parent's writes
        // out while the copy is made.
        let (src_state, src_bases) = {
            let db = src_handle.read();
            let bases: Vec<(String, (usize, usize))> = db
                .collections
                .iter()
                .map(|(name, c)| {
                    (
                        name.clone(),
                        (c.estimated_bytes(), c.index_and_text_bytes()),
                    )
                })
                .collect();
            (db.clone(), bases)
        };
        // The base: the fork starts from the parent's DURABLE state, its
        // latest checkpoint plus the log that came after it. The fork's
        // own log holds only what the fork wrote afterwards.
        //
        // The base is the parent's state as it was DURABLE at the fork
        // moment: a write the parent had not yet flushed is not in it,
        // and a fork that came back after a restart would be that much
        // behind. The fork itself, in memory, holds every write.
        if let Some(storage) = &self.storage {
            let (generation, offset) = storage.base_of(source_db);
            storage
                .fork_base(target_db, source_db, generation, offset)
                .map_err(|e| EngineError::LogIo(e.to_string()))?;
        }
        databases.insert(target_db.to_string(), Arc::new(RwLock::new(src_state)));
        // The branch inherits the template's collections but allocated none of
        // them. Record the base so a per-database ceiling — and the 100 MB
        // per-collection guard — charge the branch only for what it writes from
        // here on. Without this, a branch minted from a template larger than
        // `--mem-limit-db` fails every write immediately.
        //
        // This takes `fork_base_bytes`, not `databases` — `databases` is held
        // above, so `estimate_db_bytes` would deadlock here. Hence `src_bases`.
        self.set_fork_base(target_db, src_bases);
        Ok(())
    }

    /// Fork with an optional TTL: the branch is dropped by the janitor after
    /// `ttl` elapses (matching `kryptondb branch --ttl`). `None` = permanent.
    pub fn fork_database_with_ttl(
        &self,
        source_db: &str,
        target_db: &str,
        ttl: Option<std::time::Duration>,
    ) -> Result<(), EngineError> {
        self.fork_database(source_db, target_db)?;
        if let Some(d) = ttl {
            self.set_ttl(target_db.to_string(), d)?;
        }
        Ok(())
    }

    pub fn set_ttl(&self, db_name: String, ttl: std::time::Duration) -> Result<(), EngineError> {
        // The deadline is written down BEFORE it takes effect: a branch
        // whose TTL never reached the disk would outlive its grant.
        let deadline_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
            .saturating_add(ttl.as_millis() as i64);
        if let Some(log) = &self.log {
            log.set_ttl(&db_name, deadline_ms, ttl.as_millis() as i64)
                .map_err(|e| EngineError::LogIo(e.to_string()))?;
        }
        self.ttl_durations.write().insert(db_name.clone(), ttl);
        let deadline = self.ttl_nanos_now().saturating_add(ttl_nanos(ttl));
        let mut m = self.ttl.write();
        m.insert(db_name.clone(), Arc::new(AtomicU64::new(deadline)));
        self.has_ttl.store(true, Ordering::Release);
        drop(m);
        self.ttl_persisted.write().insert(db_name, deadline);
        Ok(())
    }

    pub fn ttl_deadline(&self, db_name: &str) -> Option<std::time::Instant> {
        let entry = {
            let m = self.ttl.read();
            m.get(db_name).cloned()
        }?;
        Some(self.ttl_base + std::time::Duration::from_nanos(entry.load(Ordering::Relaxed)))
    }

    /// Mark a database as pinned: the janitor never TTL-drops it, however old
    /// its deadline. Returns true if the database exists.
    ///
    /// The pin is written down before it takes effect, like a drop: a pin a
    /// restart forgot is a database the janitor drops the moment its TTL
    /// passes, which is the one thing a pin exists to prevent.
    pub fn pin_database(&self, db_name: &str) -> Result<bool, EngineError> {
        if self.get_handle(db_name).is_none() {
            return Ok(false);
        }
        self.record_state_after(db_name, |state| {
            state.insert("pinned", true);
        })?;
        self.pins.write().insert(db_name.to_string());
        Ok(true)
    }

    /// Remove a pin. Returns true if it was pinned.
    pub fn unpin_database(&self, db_name: &str) -> Result<bool, EngineError> {
        if !self.pins.read().contains(db_name) {
            return Ok(false);
        }
        self.record_state_after(db_name, |state| {
            state.remove("pinned");
        })?;
        self.pins.write().remove(db_name);
        Ok(true)
    }

    pub fn is_pinned(&self, db_name: &str) -> bool {
        self.pins.read().contains(db_name)
    }

    pub fn pinned_databases(&self) -> Vec<String> {
        self.pins.read().iter().cloned().collect()
    }

    /// A per-database memory ceiling override (bytes; 0 = unlimited). Minted
    /// branches carry the session's allowance here, so one agent cannot crowd
    /// out the others.
    ///
    /// Written down with the pin, so a restarted branch still has the ceiling
    /// its session was granted rather than the process-wide default.
    pub fn set_db_memory_limit(&self, db_name: &str, limit: usize) -> Result<(), EngineError> {
        self.record_state_after(db_name, |state| {
            if limit > 0 {
                state.insert("mem_limit", limit as i64);
            } else {
                state.remove("mem_limit");
            }
        })?;
        self.db_limits.write().insert(db_name.to_string(), limit);
        self.has_db_limits.store(true, Ordering::Release);
        Ok(())
    }

    /// The memory ceiling a database was granted, when it has one of its own.
    ///
    /// `None` means the engine's default applies. This is the ceiling
    /// `db_memory_limit` falls back FROM, exposed so a restart can be shown to
    /// have kept it.
    pub fn db_memory_limit_for(&self, db_name: &str) -> Option<usize> {
        self.db_limits.read().get(db_name).copied()
    }

    pub(crate) fn db_memory_limit(&self, db_name: &str) -> usize {
        self.db_limits
            .read()
            .get(db_name)
            .copied()
            .unwrap_or(self.mem_limit_db)
    }

    /// Mint a branch database on first use: a client connecting
    /// to `<template>__<token>` gets that database forked from the existing
    /// `<template>` at O(1) cost. Connecting again is idempotent. The mint
    /// carries `ttl` (extended by activity) and `mem_limit`.
    ///
    /// Returns true when a mint happened.
    pub fn mint_from_template(
        &self,
        db_name: &str,
        ttl: std::time::Duration,
        mem_limit: usize,
    ) -> Result<bool, EngineError> {
        let Some((template, _token)) = db_name.rsplit_once("__") else {
            return Ok(false);
        };
        if template.is_empty()
            || template == db_name
            || is_system_db(template)
            || is_system_db(db_name)
        {
            return Ok(false);
        }
        if self.get_handle(db_name).is_some() {
            // Already minted (or a plain database with __ in its name): a
            // reconnect must not re-fork.
            return Ok(false);
        }
        if self.get_handle(template).is_none() {
            // No such template: treat the name as an ordinary database.
            return Ok(false);
        }
        self.fork_database(template, db_name)?;
        self.set_ttl(db_name.to_string(), ttl)?;
        if mem_limit > 0 {
            self.set_db_memory_limit(db_name, mem_limit)?;
        }
        Ok(true)
    }

    /// Drop all databases whose TTL deadline has passed. Returns dropped names.
    /// System DBs are never TTL-dropped, and pinned DBs are never dropped at
    /// all. Call this periodically (CLI spawns a janitor).
    pub fn reap_expired_ttl(&self) -> Vec<String> {
        let now = self.ttl_nanos_now();
        let expired: Vec<String> = {
            let m = self.ttl.read();
            let pins = self.pins.read();
            m.iter()
                .filter(|(k, dl)| {
                    dl.load(Ordering::Relaxed) <= now && !is_system_db(k) && !pins.contains(*k)
                })
                .map(|(k, _)| k.clone())
                .collect()
        };
        let mut dropped = Vec::new();
        for name in expired {
            // The deadline goes only with a drop that really happened: a
            // drop the log refused leaves the branch in place, and the
            // next tick tries again rather than forgetting it forever.
            match self.drop_database(&name) {
                Ok(true) => {
                    self.ttl.write().remove(&name);
                    dropped.push(name);
                }
                // Nothing to drop: the branch is already gone, so the
                // deadline has nothing left to count down.
                Ok(false) => {
                    self.ttl.write().remove(&name);
                }
                Err(e) => eprintln!("KryptonDB: the expired branch {name} was not dropped: {e}"),
            }
        }
        dropped
    }

    /// Delete documents older than now - expireAfterSeconds for TTL indexes.
    /// Returns total deleted docs. Called from the janitor alongside reap_expired_ttl.
    pub fn reap_expired_documents(&self) -> usize {
        let handles: Vec<(String, Arc<RwLock<DatabaseState>>)> = {
            let g = self.databases.read();
            g.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        let mut total = 0usize;
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        for (db_name, handle) in handles {
            let coll_names: Vec<String> = {
                let db = handle.read();
                db.collection_names()
            };
            for coll_name in coll_names {
                if crate::timeseries::is_buckets_coll(&coll_name) {
                    continue;
                }
                let ts = {
                    let db = handle.read();
                    db.get_collection(&coll_name)
                        .and_then(|c| c.options.timeseries.clone())
                };
                if let Some(ts) = ts {
                    if ts.expire_after_seconds.is_some() {
                        total += self.reap_timeseries_collection(&db_name, &coll_name, &ts, now_ms);
                    }
                    continue;
                }
                // TTL indexes on this collection.
                let ttl_specs: Vec<crate::collection::IndexSpec> = {
                    let db = handle.read();
                    db.get_collection(&coll_name)
                        .map(|c| {
                            c.index_specs
                                .values()
                                .filter(|spec| {
                                    // mongod's TTL monitor skips special
                                    // (plugin) indexes: only plain btree
                                    // indexes expire documents.
                                    spec.expire_after_seconds.is_some()
                                        && spec.hashed_field.is_none()
                                        && spec.geo.is_none()
                                        && spec.text.is_none()
                                })
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default()
                };
                if ttl_specs.is_empty() {
                    continue;
                }
                // Collect expired ids under the read lock: the scan (or the
                // index walk) must not hold writers off.
                let mut expired_rids: Vec<u64> = Vec::new();
                {
                    let db = handle.read();
                    let Some(coll) = db.get_collection(&coll_name) else {
                        continue;
                    };
                    for spec in &ttl_specs {
                        let secs = i64::from(spec.expire_after_seconds.unwrap_or(0));
                        // A huge `expireAfterSeconds` must clamp at the
                        // representable floor, not wrap: an overflowed cutoff
                        // lands in the FUTURE and would expire every date in
                        // the collection.
                        let cutoff_ms = now_ms.saturating_sub(secs.saturating_mul(1000));
                        let field = spec.fields.first().map(|(f, _)| f.clone());
                        match coll.expired_ids_via_index(spec, cutoff_ms) {
                            Some(rids) => expired_rids.extend(rids),
                            None => {
                                // No usable index: scan the field.
                                let Some(field) = field else { continue };
                                for (rid, doc) in coll.documents.iter() {
                                    let Some(Bson::DateTime(dt)) =
                                        crate::document::get_nested(doc.parse(), &field).cloned()
                                    else {
                                        continue;
                                    };
                                    if dt.timestamp_millis() < cutoff_ms {
                                        expired_rids.push(*rid);
                                    }
                                }
                            }
                        }
                    }
                }
                let mut deleted_this_coll = 0usize;
                {
                    let mut db = handle.write();
                    let Some(old_coll) = db.get_collection(&coll_name) else {
                        continue;
                    };
                    let mut new_state = (*old_coll).clone();
                    // The expiry DELETES documents, so the log has to record
                    // them: without this a restart brings back every document
                    // the TTL monitor removed. The handle is attached here
                    // rather than inherited from the collection, which does
                    // not carry one after a recovery.
                    new_state.log = self
                        .log
                        .as_ref()
                        .map(|log| log.collection(&db_name, &coll_name));
                    let mut seen: std::collections::HashSet<u64> = std::collections::HashSet::new();
                    for rid in expired_rids {
                        if seen.insert(rid) && new_state.remove_by_rid(rid) {
                            deleted_this_coll += 1;
                        }
                    }
                    if deleted_this_coll > 0 {
                        total += deleted_this_coll;
                        db.set_collection(&coll_name, Arc::new(new_state));
                    }
                }
                let _ = deleted_this_coll;
            }
        }
        total
    }

    pub fn drop_database(&self, db_name: &str) -> Result<bool, EngineError> {
        if validate_db_name(db_name).is_err() {
            return Ok(false);
        }
        if is_system_db(db_name) {
            return Ok(false);
        }
        // A SEALED database (a template) is not dropped: it is the base
        // every future branch inherits.
        if self.check_sealed(db_name).is_err() {
            return Ok(false);
        }
        // The drop reaches the disk BEFORE the database leaves memory: a
        // drop a restart would undo is worse than a drop that fails and
        // says so, because the branch the user believed was gone comes
        // back with a client already using it.
        if let Some(log) = &self.log {
            log.drop_database(db_name)
                .map_err(|e| EngineError::LogIo(e.to_string()))?;
        }
        self.ttl_persisted.write().remove(db_name);
        self.ttl.write().remove(db_name);
        self.ttl_durations.write().remove(db_name);
        self.pins.write().remove(db_name);
        self.db_limits.write().remove(db_name);
        self.clear_fork_base(db_name);
        let collections: Vec<(String, Option<String>)> = self
            .get_handle(db_name)
            .map(|h| {
                let db = h.read();
                db.collection_names()
                    .into_iter()
                    .map(|c| {
                        let uuid = db.get_collection(&c).map(|coll| coll.uuid.clone());
                        (c, uuid)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let removed = {
            let mut g = self.databases.write();
            match g.remove(db_name) {
                Some(state) => {
                    // mongod's drop is a catalog operation plus a file
                    // unlink: the OS reclaims the files lazily, off the
                    // command path. Hand the whole state to the reaper
                    // instead of freeing every forest inline under the
                    // databases lock, and hand it over even when the reaper
                    // is behind: the queue holds it until the reaper gets to
                    // it, so the drop's cost does not grow with the
                    // database's size or with what the host is doing.
                    self.db_retire.retire(state);
                    true
                }
                None => false,
            }
        };
        if removed {
            for (coll, uuid) in collections {
                let ns = std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll));
                self.watch.push(
                    "drop",
                    &ns,
                    uuid.map(std::sync::Arc::<str>::from),
                    None,
                    crate::watch::DocumentKey::None,
                    None,
                    None,
                    None,
                );
                self.watch.invalidate_collection(&ns);
            }
            // The database-level event (mongod: one "dropDatabase" after the
            // collection drops).
            self.watch.push(
                "dropDatabase",
                &std::sync::Arc::<str>::from(db_name),
                None,
                None,
                crate::watch::DocumentKey::None,
                None,
                None,
                None,
            );
        }
        Ok(removed)
    }

    /// Remove a collection from a database. Returns true if it existed.
    /// Dropping a VIEW removes its catalog row instead.
    ///
    /// The drop reaches the durable log first: a collection a restart would
    /// bring back is worse than a drop that fails and says so.
    pub fn drop_collection(&self, db_name: &str, coll_name: &str) -> Result<bool, EngineError> {
        if validate_db_name(db_name).is_err() || validate_coll_name(coll_name).is_err() {
            return Ok(false);
        }
        // A SEALED database (a template) refuses changes to its contents.
        if self.check_sealed(db_name).is_err() {
            return Ok(false);
        }
        if self.drop_view(db_name, coll_name)? {
            return Ok(true);
        }
        let Some(h) = self.get_handle(db_name) else {
            return Ok(false);
        };
        // mongod delivers a "drop" event (to db- and cluster-scoped streams
        // AND the collection's own stream) and then invalidates only the
        // collection's own stream.
        let images = h
            .read()
            .get_collection(coll_name)
            .map(|c| c.options.change_stream_pre_and_post_images)
            .unwrap_or(false);
        let is_ts = h
            .read()
            .get_collection(coll_name)
            .and_then(|c| c.options.timeseries.clone())
            .is_some();
        let drop_uuid = h.read().get_collection(coll_name).map(|c| c.uuid.clone());
        let removed = {
            let mut db = h.write();
            // Dropping a buckets collection directly removes the time-series
            // collection itself (probed 14c: dp disappears from
            // listCollections and reads empty).
            if crate::timeseries::is_buckets_coll(coll_name) {
                let user = coll_name
                    .strip_prefix(crate::timeseries::BUCKETS_PREFIX)
                    .unwrap_or(coll_name);
                if db.get_collection(user).is_some() {
                    db.remove_collection(coll_name);
                    db.remove_collection(user);
                    // The fork base is per (db, collection): both entries go.
                    self.clear_fork_base_coll(db_name, coll_name);
                    self.clear_fork_base_coll(db_name, user);
                    self.record_collection_drop(db_name, coll_name)?;
                    self.record_collection_drop(db_name, user)?;
                    return Ok(true);
                }
            }
            let r = db.remove_collection(coll_name);
            if r && is_ts && !crate::timeseries::is_buckets_coll(coll_name) {
                let buckets = crate::timeseries::buckets_coll_name(coll_name);
                db.remove_collection(&buckets);
                self.clear_fork_base_coll(db_name, &buckets);
            }
            r
        };
        // A dropped collection's fork base must go with it: a stale base would
        // net a recreated collection against bytes it never inherited, flooring
        // its own bytes at zero for good.
        if removed {
            self.clear_fork_base_coll(db_name, coll_name);
            self.record_collection_drop(db_name, coll_name)?;
        }
        if removed {
            let ns = std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name));
            self.watch.push(
                "drop",
                &ns,
                drop_uuid.map(std::sync::Arc::<str>::from),
                None,
                crate::watch::DocumentKey::None,
                None,
                None,
                None,
            );
            self.watch.invalidate_collection(&ns);
        }
        let _ = images;
        Ok(removed)
    }

    /// Record a dropped collection in the durable log.
    pub(crate) fn record_collection_drop(
        &self,
        db_name: &str,
        coll_name: &str,
    ) -> Result<(), EngineError> {
        if let Some(log) = &self.log {
            log.drop_collection(db_name, coll_name)
                .map_err(|e| EngineError::LogIo(e.to_string()))?;
        }
        Ok(())
    }

    pub fn create_database(&self, db_name: &str) -> Result<(), EngineError> {
        validate_db_name(db_name)?;
        let mut g = self.databases.write();
        if g.contains_key(db_name) {
            return Err(EngineError::DatabaseExists(db_name.to_string()));
        }
        g.insert(
            db_name.to_string(),
            Arc::new(RwLock::new(DatabaseState::with_retire(self.retire.clone()))),
        );
        Ok(())
    }

    pub fn list_databases(&self) -> Vec<String> {
        let g = self.databases.read();
        g.keys().cloned().collect()
    }

    pub fn list_forks(&self) -> Vec<(String, usize, usize)> {
        let g = self.databases.read();
        let handles: Vec<_> = g.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        drop(g);
        handles
            .into_iter()
            .map(|(k, h)| {
                let db = h.read();
                let total: usize = db.collections.values().map(|c| c.len()).sum();
                (k, db.len(), total)
            })
            .collect()
    }

    pub fn list_collections(&self, db_name: &str) -> Option<Vec<String>> {
        let h = self.get_handle(db_name)?;
        let db = h.read();
        Some(db.collection_names())
    }
}
