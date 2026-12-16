//! Replay and checkpoint operations for optional storage.

use super::*;

impl Engine {
    /// Restore a record the log holds.
    pub fn replay_insert(
        &self,
        db_name: &str,
        coll_name: &str,
        rid: u64,
        id_key: &[u8],
        bytes: &[u8],
    ) -> Result<(), EngineError> {
        let Some(stored) = crate::raw::StoredDoc::from_raw_bytes(bytes.to_vec()) else {
            return Err(EngineError::LogRecordInvalid(
                "a logged document does not parse".into(),
            ));
        };
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        db.ensure_collection_mut(coll_name)
            .replay_insert(rid, id_key, stored);
        Ok(())
    }

    /// Restore a record's new bytes.
    pub fn replay_replace(
        &self,
        db_name: &str,
        coll_name: &str,
        rid: u64,
        bytes: &[u8],
    ) -> Result<(), EngineError> {
        let Some(stored) = crate::raw::StoredDoc::from_raw_bytes(bytes.to_vec()) else {
            return Err(EngineError::LogRecordInvalid(
                "a logged document does not parse".into(),
            ));
        };
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        db.ensure_collection_mut(coll_name)
            .replay_replace(rid, stored);
        Ok(())
    }

    /// Restore a removal.
    pub fn replay_delete(
        &self,
        db_name: &str,
        coll_name: &str,
        rid: u64,
        id_key: &[u8],
    ) -> Result<(), EngineError> {
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        db.ensure_collection_mut(coll_name)
            .replay_delete(rid, id_key);
        Ok(())
    }

    /// Drop a collection the log says was dropped.
    ///
    /// Every record of it before that point is gone, and a replay reaches
    /// this record after them, so clearing the collection clears them all.
    pub fn replay_drop_collection(&self, db_name: &str, coll_name: &str) {
        if let Some(handle) = self.get_handle(db_name) {
            let mut db = handle.write();
            db.remove_collection(coll_name);
        }
    }

    /// Move a collection to the name the log says it was renamed to.
    ///
    /// The log holds the collection's documents under its OLD name, because a
    /// rename moves the collection in memory and re-writes nothing. A replay
    /// therefore reaches the rename's record with the documents already
    /// restored under the source name, and moves them: the target's own
    /// records come after this one and land on the moved state.
    ///
    /// The target is REPLACED, not merged: a `dropTarget` rename threw the
    /// target's documents away, and its records were replayed before this
    /// one.
    pub fn replay_rename_collection(&self, db_name: &str, from_coll: &str, to_coll: &str) {
        let Some(source) = self.get_handle(db_name) else {
            return;
        };
        let moved = {
            let mut db = source.write();
            let moved = db.get_collection(from_coll);
            if moved.is_some() {
                db.remove_collection(from_coll);
            }
            moved
        };
        let Some(moved) = moved else {
            return;
        };
        // The moved state carries the log handle of the collection it WAS:
        // its later writes are recorded under its new name.
        let target = self.get_or_create_handle(db_name);
        let mut target = target.write();
        target.set_collection(to_coll, moved);
    }

    /// Restore a database's lifecycle state: its pin, its seal, the memory
    /// ceiling it was granted, and the grace deadline it is counting down.
    ///
    /// `state` is the document the log wrote down (see
    /// `journal::Log::database_state`). A field that is absent means "not
    /// set", which is how a cleared pin or an unsealed database is written.
    pub fn restore_database_state(&self, db_name: &str, state: &bson::Document, now_ms: i64) {
        if state.get_bool("pinned").unwrap_or(false) {
            self.pins.write().insert(db_name.to_string());
        }
        if state.get_bool("sealed").unwrap_or(false) {
            self.sealed.write().insert(db_name.to_string());
            self.has_sealed.store(true, Ordering::Release);
        }
        if let Some(limit) = state.get_i64("mem_limit").ok().filter(|l| *l > 0) {
            self.db_limits
                .write()
                .insert(db_name.to_string(), limit as usize);
        }
        if let Some(duration) = state.get_i64("grace_ms").ok().filter(|d| *d > 0) {
            self.grace_overrides.write().insert(
                db_name.to_string(),
                std::time::Duration::from_millis(duration as u64),
            );
        }
        // The grace deadline is an absolute moment, like the TTL: a grace
        // that passed while the server was down has still passed, so the
        // branch goes on the janitor's first tick rather than getting a fresh
        // one. It stands on its own — a branch released under the server-wide
        // grace has a deadline and no override of its own.
        if let Some(deadline_ms) = state.get_i64("grace_deadline_ms").ok().filter(|d| *d > 0) {
            let remaining = deadline_ms.saturating_sub(now_ms).max(0) as u64;
            self.grace_deadlines.write().insert(
                db_name.to_string(),
                std::time::Instant::now() + std::time::Duration::from_millis(remaining),
            );
            self.has_grace.store(true, Ordering::Release);
        }
    }

    /// Restore a batch of records the log holds.
    ///
    /// One lock for the whole batch: a recovery restores a collection's
    /// documents one at a time, and a lock per document is a lock per
    /// document.
    ///
    /// The documents are BORROWED, and the copy happens here, once, where
    /// the bytes reach the store. A recovery reads a log that holds every
    /// document of a database; the bytes are copied exactly once on the
    /// way in.
    pub fn replay_documents<'a, I>(
        &self,
        db_name: &str,
        coll_name: &str,
        documents: I,
    ) -> Result<(), EngineError>
    where
        I: IntoIterator<Item = (u64, &'a [u8], &'a [u8])>,
    {
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        let state = db.ensure_collection_mut(coll_name);
        for (rid, id_key, bytes) in documents {
            let stored = crate::raw::StoredDoc::from_trusted_bytes(bytes.to_vec());
            state.replay_insert(rid, id_key, stored);
        }
        Ok(())
    }

    /// Restore a collection's catalog: its uuid, its options, its default
    /// collation, and its indexes.
    ///
    /// The indexes are BUILT, not copied: their entries come from the
    /// documents, so they are built the way `createIndex` builds them,
    /// one walk per distinct key, not the incremental path's
    /// lookup-then-insert double walk. The documents must already be in
    /// the store when this is called.
    pub fn replay_collection_meta(
        &self,
        db_name: &str,
        coll_name: &str,
        meta: &bson::Document,
        restored_levels: &std::collections::HashSet<String>,
    ) -> Result<(), EngineError> {
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        let state = db.ensure_collection_mut(coll_name);
        let Some(specs) = crate::catalog::apply_collection_meta(state, meta) else {
            return Err(EngineError::LogRecordInvalid(
                "a collection's catalog cannot be restored".into(),
            ));
        };
        for spec in specs {
            // A level the checkpoint wrote down is applied whole below, and
            // its entries are already what the build would produce: walking
            // the documents again to reach the same keys is the cost this
            // saves.
            if restored_levels.contains(&spec.name) {
                state.register_index_spec(&spec);
                continue;
            }
            state.create_index_with_options(&spec);
        }
        Ok(())
    }

    /// Restore one built index level a checkpoint wrote down.
    ///
    /// `entries` are the level's distinct keys in ascending byte order, each
    /// with its record ids as raw little-endian `u64`s. The facts the build
    /// derived from the documents come with them, so the level that comes
    /// back is the level that was written: same keys, same leaves, same
    /// numeric-type mask, and the same warning when it was incomplete.
    pub fn replay_index_level<'a, I>(
        &self,
        db_name: &str,
        coll_name: &str,
        name: &str,
        numeric_types: u8,
        complete: bool,
        entries: I,
    ) -> Result<(), EngineError>
    where
        I: IntoIterator<Item = (&'a [u8], &'a [u8])>,
    {
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        let state = db.ensure_collection_mut(coll_name);
        let pairs: Vec<(Vec<u8>, crate::collection::LeafIds)> = entries
            .into_iter()
            .map(|(key, rids)| {
                let ids: Vec<u64> = rids
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|chunk| u64::from_le_bytes(*chunk))
                    .collect();
                (
                    key.to_vec(),
                    crate::collection::LeafIds::from_sorted_rids(&ids),
                )
            })
            .collect();
        state.restore_index_level(name, numeric_types, complete, pairs);
        Ok(())
    }

    /// Make every recorded write durable, the `fsync` command's barrier.
    ///
    /// mongod's `fsync` really flushes (probed: with it, an acknowledged
    /// write survives a `kill -9` immediately; without it, everything
    /// inside the 100 ms window is lost), so a durable log that did not
    /// flush would promise something it cannot deliver.
    ///
    /// In the disposable mode there is nothing to make durable, and the
    /// call succeeds.
    pub fn sync_log(&self) -> Result<(), EngineError> {
        if let Some(log) = &self.log {
            log.sync().map_err(|e| EngineError::LogIo(e.to_string()))?;
        }
        Ok(())
    }

    /// Whether the durable log can record a write into `db_name` right now.
    ///
    /// A write the log cannot record is a write a restart loses, so the
    /// command that asked for it has to fail: the check runs before a write
    /// (opening the database's file is where a full disk or a vanished
    /// directory shows up) and again after one (a flush or a sync that
    /// failed while the write was happening). With no log attached — the
    /// disposable mode — there is nothing to check.
    pub fn check_log(&self, db_name: &str) -> Result<(), EngineError> {
        match &self.log {
            Some(log) => log
                .check(db_name)
                .map_err(|e| EngineError::LogIo(e.to_string())),
            None => Ok(()),
        }
    }

    // ---------------------------------------------------------------------
    // The branch deadline
    //
    // A TTL is lifecycle state: an expired branch must not come back after
    // a restart, and an idle one must not be handed a fresh clock. The
    // deadline is an absolute moment, written to the log's own file beside
    // the database's documents.
    //
    // Activity extends the deadline on a hot path (`get_handle`), so the
    // extension is written at most once a second per database rather than
    // on every command: a crash can then cost an idle branch up to a second
    // of its grant, never give it more.
    // ---------------------------------------------------------------------

    /// Restore a branch's deadline after a restart.
    ///
    /// `deadline_ms` is an absolute moment, milliseconds since the Unix
    /// epoch. A deadline that already passed is restored in the past, so
    /// the next reap drops the branch.
    pub fn restore_ttl(&self, db_name: &str, duration: std::time::Duration, deadline_ms: i64) {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let remaining = deadline_ms.saturating_sub(now_ms);
        let deadline = if remaining <= 0 {
            // Already expired: a moment in the past.
            0
        } else {
            self.ttl_nanos_now()
                .saturating_add(ttl_nanos(std::time::Duration::from_millis(
                    remaining as u64,
                )))
        };
        self.ttl_durations
            .write()
            .insert(db_name.to_string(), duration);
        self.ttl
            .write()
            .insert(db_name.to_string(), Arc::new(AtomicU64::new(deadline)));
        self.ttl_persisted
            .write()
            .insert(db_name.to_string(), deadline);
    }

    /// Write the deadlines that moved since they were last written.
    ///
    /// Only a deadline that moved FORWARD is written, so the file's write
    /// rate is the janitor's own tick (once a second) and a clean shutdown,
    /// however many commands a branch serves: nothing on the per-command path
    /// writes it.
    ///
    /// **The invariant this keeps:** the disk may only ever hold a deadline
    /// EARLIER than the one in memory. Activity extends a deadline in memory
    /// and the disk catches up at the next tick, so a crash costs a branch up
    /// to one tick of its grant and can never give it more than it was
    /// granted.
    ///
    /// Returns the number of databases written.
    pub fn persist_ttl_deadlines(&self) -> Result<usize, EngineError> {
        let Some(log) = &self.log else {
            return Ok(0);
        };
        let now_nanos = self.ttl_nanos_now();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let deadlines: Vec<(String, u64)> = self
            .ttl
            .read()
            .iter()
            .map(|(name, deadline)| (name.clone(), deadline.load(Ordering::Relaxed)))
            .collect();
        let mut written = 0usize;
        for (name, deadline) in deadlines {
            let last = self.ttl_persisted.read().get(&name).copied().unwrap_or(0);
            if deadline <= last {
                // The deadline did not move forward, so the disk already
                // holds this one or a later one and there is nothing to
                // write.
                continue;
            }
            let duration = match self.ttl_durations.read().get(&name).copied() {
                Some(duration) => duration,
                None => continue,
            };
            let remaining_ms = (deadline.saturating_sub(now_nanos) / 1_000_000) as i64;
            log.set_ttl(
                &name,
                now_ms.saturating_add(remaining_ms),
                ttl_nanos(duration) as i64,
            )
            .map_err(|e| EngineError::LogIo(e.to_string()))?;
            self.ttl_persisted.write().insert(name, deadline);
            written += 1;
        }
        Ok(written)
    }

    // ---------------------------------------------------------------------
    // The checkpoint
    //
    // A checkpoint is a flat, sorted snapshot of a database: its
    // collections, their metadata, and their documents. It is what the
    // log is replayed on top of, and what makes the log bounded, a
    // checkpoint covers everything the log holds, so the log can be
    // emptied.
    //
    // The snapshot is taken UNDER the database's write lock and the
    // checkpointer is called under that same lock: a write that slipped
    // between the snapshot and the log's emptying would be lost, and a
    // write cannot slip in while the lock is held.
    // ---------------------------------------------------------------------

    /// Set the durable storage. `None` disables checkpointing: the log
    /// then grows, and a restart replays all of it.
    pub fn set_storage(&mut self, storage: Option<Arc<dyn Storage>>) {
        self.storage = storage;
    }

    /// Write a checkpoint of one database using an off-lock CoW snapshot.
    ///
    /// Takes only a brief read lock to clone the CoW `DatabaseState` and its
    /// mutation generation, builds and streams/verifies the checkpoint file
    /// completely outside the database write lock, and takes only a brief
    /// write lock at the end to clear the WAL if no concurrent writes landed
    /// during the snapshot window (otherwise leaving the WAL intact for
    /// idempotent replay on top of the new verified checkpoint).
    ///
    /// `false` when there is no checkpointer, or no such database.
    pub fn checkpoint_database(&self, db_name: &str) -> std::io::Result<bool> {
        let Some(storage) = &self.storage else {
            return Ok(false);
        };
        let Some(handle) = self.get_handle(db_name) else {
            return Ok(false);
        };
        // Phase 1 (brief read lock): clone the CoW DatabaseState (O(1) pointer
        // work) and record its mutation generation.
        let (db_cow, db_gen) = {
            let db = handle.read();
            (db.clone(), db.generation)
        };
        // Fast skip when neither the in-memory database generation nor the
        // durable log/checkpoint file changed since our last clean checkpoint.
        if self.checkpoint_gens.read().get(db_name).copied() == Some(db_gen)
            && !storage.changed_since_checkpoint(db_name)
        {
            return Ok(true);
        }
        // Phase 2 (completely OFF any database lock): materialize the flat
        // snapshot and stream + verify the checkpoint file on disk.
        let snapshot = DatabaseSnapshot::of(&db_cow);
        match storage.prepare_checkpoint(db_name, &snapshot) {
            Ok(None) => {
                self.checkpoint_gens
                    .write()
                    .insert(db_name.to_string(), db_gen);
                Ok(true)
            }
            Ok(Some(prepared)) => {
                // Phase 3 (brief write lock): clear the WAL only if no
                // concurrent write mutated the database during Phase 2.
                let db = handle.write();
                let clean = db.generation == db_gen;
                storage.finalize_checkpoint(db_name, prepared, &snapshot, clean)?;
                if clean {
                    self.checkpoint_gens
                        .write()
                        .insert(db_name.to_string(), db_gen);
                }
                drop(db);
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                // Fallback for minimal Storage implementations that only
                // implement `checkpoint()`.
                let db = handle.write();
                let live_snapshot = DatabaseSnapshot::of(&db);
                storage.checkpoint(db_name, &live_snapshot)?;
                self.checkpoint_gens
                    .write()
                    .insert(db_name.to_string(), db.generation);
                Ok(true)
            }
            Err(e) => Err(e),
        }
    }

    /// Write a checkpoint of every database. Returns how many were
    /// written.
    pub fn checkpoint_all(&self) -> std::io::Result<usize> {
        let names: Vec<String> = self.databases.read().keys().cloned().collect();
        let mut written = 0;
        for name in names {
            if self.checkpoint_database(&name)? {
                written += 1;
            }
        }
        Ok(written)
    }
}
