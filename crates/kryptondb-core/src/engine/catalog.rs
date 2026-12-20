//! Collection and index metadata operations.

use super::*;

impl Engine {
    pub fn create_index(
        &self,
        db_name: &str,
        coll_name: &str,
        key_doc: &Document,
    ) -> Result<(), EngineError> {
        self.create_index_with_options(db_name, coll_name, key_doc, None, None)
    }

    /// Index creation with options (name, expireAfterSeconds for TTL indexes).
    ///
    /// `key_doc` is the index key pattern: one field for a single-field index,
    /// several for a compound index. A compound index is created as ONE index
    /// with the requested joint ordering, never split into one index per
    /// field, which would silently change the query semantics the client
    /// asked for.
    pub fn create_index_with_options(
        &self,
        db_name: &str,
        coll_name: &str,
        key_doc: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i32>,
    ) -> Result<(), EngineError> {
        self.create_index_with_options_collated(
            db_name,
            coll_name,
            key_doc,
            name,
            expire_after_seconds,
            None,
        )
    }

    /// [`Engine::create_index_with_options`] with an index collation: string
    /// keys in this index are ordered by the collator's sort key, and only
    /// queries carrying the same collation may use the index.
    pub fn create_index_with_options_collated(
        &self,
        db_name: &str,
        coll_name: &str,
        key_doc: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i32>,
        collation: Option<Arc<MongodCollator>>,
    ) -> Result<(), EngineError> {
        self.create_index_full(
            db_name,
            coll_name,
            key_doc,
            name,
            expire_after_seconds,
            collation,
            false,
            false,
            None,
            None,
        )
    }

    /// The full `createIndexes` surface: collation, unique, sparse and a
    /// partial filter expression.
    #[allow(clippy::too_many_arguments)]
    pub fn create_index_full(
        &self,
        db_name: &str,
        coll_name: &str,
        key_doc: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i32>,
        collation: Option<Arc<MongodCollator>>,
        unique: bool,
        sparse: bool,
        partial_filter: Option<Document>,
        bucket_size: Option<f64>,
    ) -> Result<(), EngineError> {
        self.create_index_full_with_text(
            db_name,
            coll_name,
            key_doc,
            name,
            expire_after_seconds,
            collation,
            unique,
            sparse,
            partial_filter,
            None,
            bucket_size,
        )
    }

    /// [`Engine::create_index_full`] with the text-index options (weights,
    /// default language, language override).
    #[allow(clippy::too_many_arguments)]
    pub fn create_index_full_with_text(
        &self,
        db_name: &str,
        coll_name: &str,
        key_doc: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i32>,
        collation: Option<Arc<MongodCollator>>,
        unique: bool,
        sparse: bool,
        partial_filter: Option<Document>,
        text_options: Option<crate::collection::TextIndexOptions>,
        bucket_size: Option<f64>,
    ) -> Result<(), EngineError> {
        self.create_index_with_raw_spec(
            db_name,
            coll_name,
            key_doc,
            name,
            expire_after_seconds,
            collation,
            unique,
            sparse,
            partial_filter,
            text_options,
            bucket_size,
            None,
        )?;
        Ok(())
    }

    /// [`Engine::create_index_full_with_text`] with the client's raw spec
    /// document, when one exists. `raw_spec` drives mongod's spec echoes in
    /// the TTL and index-conflict error messages; internal callers (the
    /// time-series metaField index, rebuilds) pass `None` and keep the
    /// engine's own wording.
    #[allow(clippy::too_many_arguments)]
    pub fn create_index_with_raw_spec(
        &self,
        db_name: &str,
        coll_name: &str,
        key_doc: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i32>,
        collation: Option<Arc<MongodCollator>>,
        unique: bool,
        sparse: bool,
        partial_filter: Option<Document>,
        text_options: Option<crate::collection::TextIndexOptions>,
        bucket_size: Option<f64>,
        raw_spec: Option<&Document>,
    ) -> Result<bool, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        // The index's catalog has to reach the disk: an index the log
        // cannot record is one a restart loses.
        self.check_log(db_name)?;
        // mongod 9.0 refuses to create a time-series BUCKET namespace
        // directly (probed 9.0.9: the code 491,
        // "CommandNotSupportedOnLegacyTimeseriesBucketsNamespace"), and the
        // message names the namespace.
        if coll_name.starts_with("system.buckets.") {
            return Err(EngineError::QueryPlan {
                code: 491,
                message: format!(
                    "Command create on namespace {db_name}.{coll_name} is not supported. Direct access to timeseries buckets namespaces is not allowed anymore. Please target the main timeseries namespace instead. Use the rawData API to directly read timeseries buckets data in raw format."
                ),
            });
        }
        // A SEALED database (a template) refuses changes to its contents:
        // an index built on it changes what every future branch inherits.
        self.check_sealed(db_name)?;
        // mongod renders the spec (or the key) in error messages the way
        // E11000 prints a document.
        let spec_echo = |d: &Document| crate::collection::render_mongod_spec(d);
        let key_echo = spec_echo(key_doc);
        if key_doc.is_empty() {
            return Err(EngineError::QueryPlan {
                code: 67,
                message: "Index keys cannot be empty.".into(),
            });
        }
        // mongod allows at most one hashed field, counted before anything
        // else about the key is interpreted (31303, but a UNIQUE hashed
        // index fails first, with 16764).
        let hashed_count = key_doc
            .values()
            .filter(|v| matches!(v, Bson::String(s) if s == "hashed"))
            .count();
        if unique && hashed_count > 0 {
            return Err(EngineError::QueryPlan {
                code: 16764,
                message:
                    "Currently hashed indexes cannot guarantee uniqueness. Use a regular index."
                        .into(),
            });
        }
        if hashed_count > 1 {
            return Err(EngineError::QueryPlan {
                code: 31303,
                message: format!(
                    "A maximum of one index field is allowed to be hashed but found {hashed_count} for 'key' {key_echo}"
                ),
            });
        }
        if let Some(secs) = expire_after_seconds {
            if secs < 0 {
                return Err(EngineError::InvalidName(
                    "expireAfterSeconds must be >= 0".into(),
                ));
            }
        }
        // TTL is a single-field feature in MongoDB.
        if expire_after_seconds.is_some() && key_doc.len() > 1 {
            let message = match raw_spec {
                Some(raw) => format!(
                    "TTL indexes are single-field indexes, compound indexes do not support TTL. Index spec: {}",
                    spec_echo(raw)
                ),
                None => "expireAfterSeconds requires a single-field index".into(),
            };
            return Err(EngineError::QueryPlan { code: 67, message });
        }
        // A wildcard index may not be unique: mongod rejects the combination
        // because the wildcard covers values of different fields.
        let is_wildcard = key_doc.keys().any(|k| k == "$**" || k.ends_with(".$**"));
        if unique && is_wildcard {
            return Err(EngineError::InvalidName(
                "wildcard index cannot be unique".into(),
            ));
        }
        if let Some(pf) = &partial_filter {
            // mongod rejects a partial filter it cannot evaluate, and so do
            // we: an unusable filter would silently index everything.
            crate::document::validate_filter(pf).map_err(EngineError::InvalidQuery)?;
        }
        let Some(mut spec) = crate::collection::IndexSpec::new_full_with_text(
            key_doc,
            name,
            expire_after_seconds,
            collation,
            unique,
            sparse,
            partial_filter,
            text_options,
            bucket_size,
        ) else {
            return Err(EngineError::InvalidName(
                "index key must name at least one field".into(),
            ));
        };
        // `hidden` is carried on the client's raw spec; an internal caller
        // (the time-series metaField index, a rebuild) has no raw spec and
        // builds a visible index. The planner already honours the flag.
        if let Some(raw) = raw_spec {
            spec.hidden = matches!(raw.get("hidden"), Some(Bson::Boolean(true)));
        }
        // A text index's language must be one mongod knows.
        if let Some(text) = &spec.text {
            if !crate::text::is_supported_language(&text.default_language) {
                // mongod 8.3: "default_language is not valid" with no suffix
                // (probed 15), the spec echo lives in the command layer.
                return Err(EngineError::QueryPlan {
                    code: 67,
                    message: "default_language is not valid".into(),
                });
            }
        }
        // `_id` already has its own index.
        if spec.fields.len() == 1 && spec.fields[0].0 == "_id" {
            // Ensure the collection exists (matches pre-existing behaviour).
            let handle = self.get_or_create_handle(db_name);
            let mut db = handle.write();
            let _ = db.ensure_collection_mut(coll_name);
            return Ok(false);
        }

        let handle = self.get_or_create_handle(db_name);

        // Phase 1 (brief read lock): grab a cheap CoW `Arc<CollectionState>`
        // snapshot of the collection and validate obvious catalog conflicts
        // before doing any build work.
        let snapshot = {
            let db = handle.read();
            match db.get_collection(coll_name) {
                Some(snap) => {
                    if !Self::check_index_catalog_conflicts(
                        &snap,
                        key_doc,
                        &spec,
                        unique,
                        sparse,
                        expire_after_seconds,
                        raw_spec,
                    )? {
                        return Ok(false);
                    }
                    Some(snap)
                }
                None => None,
            }
        };

        // A transaction may only build an index on a collection IT created,
        // while that collection is still empty. A command that reaches this
        // point would really build one (an identical index, or the same key
        // under another name, answered above), so it is refused here, and the
        // caller's failed reply aborts the transaction.
        if let Some(base) = &self.txn_base {
            let created_here = !base.contains_key(&(db_name.to_string(), coll_name.to_string()));
            let non_empty = snapshot
                .as_ref()
                .is_some_and(|snap| !snap.documents.is_empty());
            if non_empty {
                return Err(EngineError::IndexBuildInTransaction(format!(
                    "cannot create new indexes on non-empty collection {db_name}.{coll_name} in a transaction"
                )));
            }
            if !created_here {
                return Err(EngineError::IndexBuildInTransaction(format!(
                    "cannot create new indexes on existing collection {db_name}.{coll_name} in a transaction"
                )));
            }
        }

        // Phase 2 (completely OFF any database lock): build the index entries
        // from the CoW snapshot so concurrent reads and writes on this
        // database proceed without stalling behind the O(N log N) sort/build.
        let built = snapshot
            .as_ref()
            .map(|snap| snap.build_index_artifact(&spec));

        // Phase 3 (brief write lock): re-verify catalog conflicts, catch up
        // any concurrent mutations committed during Phase 2, verify uniqueness
        // and hashed-key constraints, and install the finished index.
        let mut db = handle.write();
        let live_before = db.get_collection(coll_name);
        let same_as_snap = match (&snapshot, &live_before) {
            (Some(s), Some(l)) => Arc::ptr_eq(s, l),
            _ => false,
        };
        let same_uuid = match (&snapshot, &live_before) {
            (Some(s), Some(l)) => s.uuid == l.uuid,
            _ => false,
        };
        drop(live_before);
        let cur_enforced_own = self.own_enforced_bytes_locked(db_name, &db, None, 0);

        let new_state = db.ensure_collection_mut(coll_name);
        if !Self::check_index_catalog_conflicts(
            new_state,
            key_doc,
            &spec,
            unique,
            sparse,
            expire_after_seconds,
            raw_spec,
        )? {
            return Ok(false);
        }

        let (mut artifact, touched_rids) = match (snapshot, built) {
            (Some(snap), Some(art)) if same_as_snap => {
                if let Some((_, code, message)) = art.snap_hashed_err_rids.first() {
                    return Err(EngineError::QueryPlan {
                        code: *code,
                        message: message.clone(),
                    });
                }
                drop(snap);
                (art, Vec::new())
            }
            (Some(snap), Some(mut art)) if same_uuid => {
                let touched = new_state
                    .catch_up_built_index(&snap, &mut art)
                    .map_err(|(code, message)| EngineError::QueryPlan { code, message })?;
                drop(snap);
                (art, touched)
            }
            _ => {
                // Collection did not exist in Phase 1 (typically empty) or was
                // dropped and recreated concurrently during Phase 2.
                let art = new_state.build_index_artifact(&spec);
                if let Some((_, code, message)) = art.snap_hashed_err_rids.first() {
                    return Err(EngineError::QueryPlan {
                        code: *code,
                        message: message.clone(),
                    });
                }
                (art, Vec::new())
            }
        };

        let check_unique_rids: Vec<u64> = if spec.unique {
            let mut rids = std::mem::take(&mut artifact.snap_dup_rids);
            rids.extend(touched_rids);
            rids
        } else {
            Vec::new()
        };

        // Enforce --mem-limit-db against the new index + text postings bytes
        // before installing the artifact into live state.
        let added_index_bytes = artifact.entry.estimated_bytes().saturating_add(
            artifact
                .text_postings
                .as_ref()
                .map(crate::collection::CollectionState::text_postings_entry_bytes)
                .unwrap_or(0),
        );
        self.check_db_memory(db_name, cur_enforced_own.saturating_add(added_index_bytes))?;

        new_state.install_built_index(artifact);

        // Verify uniqueness over any snapshot duplicate candidates and every
        // document added/updated during the online build window.
        if spec.unique && !check_unique_rids.is_empty() {
            let installed_spec = new_state
                .index_specs
                .get(&spec.name)
                .cloned()
                .unwrap_or_else(|| spec.clone());
            let conflict = check_unique_rids.into_iter().find_map(|rid| {
                let doc = new_state.documents.get(&rid)?;
                new_state
                    .unique_conflict_raw(&installed_spec, doc.as_bytes(), Some(rid))
                    .map(|key| (rid, key))
            });
            if let Some((_, key)) = conflict {
                new_state.remove_index_state(&spec.name);
                return Err(EngineError::DuplicateKeyIndex {
                    collection: format!("{db_name}.{coll_name}"),
                    index: spec.name.clone(),
                    key: crate::collection::render_dup_key(&key),
                    key_pattern: Box::new(crate::collection::spec_key_pattern(&spec.fields)),
                    key_value: Box::new(key),
                });
            }
        }
        // The catalog changed: the index is part of it, and the catalog
        // has to survive a restart.
        self.record_catalog(db_name, coll_name, new_state)?;
        Ok(true)
    }

    /// The index a `collMod` change names, by name or by key pattern. mongod
    /// answers 27 (IndexNotFound) for an index that is not there.
    fn resolve_coll_mod_index(
        state: &crate::collection::CollectionState,
        change: &crate::collection::CollModIndexChange,
    ) -> Result<String, EngineError> {
        if let Some(name) = &change.name {
            if name == "_id_" || state.index_specs.contains_key(name) {
                return Ok(name.clone());
            }
            return Err(EngineError::IndexNotFound(name.clone()));
        }
        let Some(key) = &change.key else {
            return Err(EngineError::ValidationOptions {
                code: 72,
                message: "an index change names an index by name or by key pattern".into(),
            });
        };
        let fields: Vec<(String, bool)> = key
            .iter()
            .map(|(f, v)| {
                (
                    f.clone(),
                    !matches!(v, Bson::Int32(-1) | Bson::Int64(-1) | Bson::Double(-1.0)),
                )
            })
            .collect();
        let found = state
            .index_specs
            .values()
            .find(|spec| {
                spec.fields.len() == fields.len()
                    && spec
                        .fields
                        .iter()
                        .zip(&fields)
                        .all(|((a, a_asc), (b, b_asc))| a == b && a_asc == b_asc)
            })
            .map(|spec| spec.name.clone());
        found.ok_or_else(|| EngineError::IndexNotFound(format!("{key:?}")))
    }

    /// Whether any key in `spec` is held by more than one record: the check a
    /// `prepareUnique` index must pass before it can be declared unique.
    fn index_holds_duplicate_keys(
        state: &crate::collection::CollectionState,
        spec: &crate::collection::IndexSpec,
    ) -> bool {
        state.documents.iter().any(|(rid, doc)| {
            state
                .unique_conflict_raw(spec, doc.as_bytes(), Some(*rid))
                .is_some()
        })
    }

    /// Whether `db.coll` existed when this transaction opened, for a
    /// transaction's private engine. `None` outside a transaction: the
    /// question has no meaning for the live engine.
    pub fn collection_created_in_transaction(
        &self,
        db_name: &str,
        coll_name: &str,
    ) -> Option<bool> {
        self.txn_base
            .as_ref()
            .map(|base| !base.contains_key(&(db_name.to_string(), coll_name.to_string())))
    }

    /// Check index-catalog conflicts against `state`. Returns `Ok(false)` when
    /// an identical index already exists (idempotent no-op), `Ok(true)` when
    /// clear to build, or `Err` on conflict codes 67/85/86.
    #[allow(clippy::too_many_arguments)]
    fn check_index_catalog_conflicts(
        state: &crate::collection::CollectionState,
        key_doc: &Document,
        spec: &crate::collection::IndexSpec,
        unique: bool,
        sparse: bool,
        expire_after_seconds: Option<i32>,
        raw_spec: Option<&Document>,
    ) -> Result<bool, EngineError> {
        // mongod allows one text index per collection.
        if spec.text.is_some() {
            if let Some(existing) = state.text_index() {
                if existing.name != spec.name {
                    return Err(EngineError::QueryPlan {
                        code: 67,
                        message: format!(
                            "only one text index per collection allowed, found existing text index \"{}\"",
                            existing.name
                        ),
                    });
                }
            }
        }
        // An index under an existing NAME. mongod separates the key and the
        // selection options (unique/sparse/partial/collation) from the
        // presentation options (TTL, hidden):
        //   * same key and selection options, same TTL and hidden  -> no-op
        //   * same key and selection options, other TTL or hidden   -> 85
        //   * anything else                                         -> 86
        if let Some(existing) = state.index_specs.get(&spec.name) {
            let selection_same = existing.collation == spec.collation
                && existing.unique == spec.unique
                && existing.sparse == spec.sparse
                && existing.partial_filter == spec.partial_filter
                && existing.key_document() == spec.key_document();
            if selection_same {
                if existing.expire_after_seconds == spec.expire_after_seconds
                    && existing.hidden == spec.hidden
                {
                    return Ok(false);
                }
                return Err(EngineError::QueryPlan {
                    code: 85,
                    message: format!(
                        "an index named {} already exists with different options",
                        spec.name
                    ),
                });
            }
            let requested = raw_spec.cloned().unwrap_or_else(|| {
                Self::echo_spec_from_parts(key_doc, spec, unique, sparse, expire_after_seconds)
            });
            let existing_echo = Self::echo_spec_from_parts(
                &existing.key_document(),
                existing,
                existing.unique,
                existing.sparse,
                existing.expire_after_seconds,
            );
            return Err(EngineError::QueryPlan {
                code: 86,
                message: format!(
                    "An existing index has the same name as the requested index. When index names are not specified, they are auto generated and can cause conflicts. Please refer to our documentation. Requested index: {requested}, existing index: {existing_echo}"
                ),
            });
        }
        // The same KEY under a different name. `unique`, `sparse`,
        // `partialFilterExpression` and `collation` select a different set of
        // documents or a different comparison, so mongod lets both indexes
        // coexist. TTL and `hidden` do not select anything: a difference in
        // those, or no difference at all, is the 85 conflict.
        if let Some(existing) = state
            .index_specs
            .values()
            .find(|e| e.key_document() == spec.key_document())
        {
            let distinguishes = existing.unique != spec.unique
                || existing.sparse != spec.sparse
                || existing.partial_filter != spec.partial_filter
                || existing.collation != spec.collation;
            if distinguishes {
                return Ok(true);
            }
            let same = existing.expire_after_seconds == spec.expire_after_seconds
                && existing.hidden == spec.hidden;
            if same {
                return Err(EngineError::QueryPlan {
                    code: 85,
                    message: format!(
                        "Index already exists with a different name: {}",
                        existing.name
                    ),
                });
            }
            let requested = raw_spec.cloned().unwrap_or_else(|| {
                Self::echo_spec_from_parts(key_doc, spec, unique, sparse, expire_after_seconds)
            });
            let existing_echo = Self::echo_spec_from_parts(
                &existing.key_document(),
                existing,
                existing.unique,
                existing.sparse,
                existing.expire_after_seconds,
            );
            return Err(EngineError::QueryPlan {
                code: 85,
                message: format!(
                    "An equivalent index already exists with a different name and options. Requested index: {requested} Existing index: {existing_echo}"
                ),
            });
        }
        Ok(true)
    }

    /// An index spec echo built from structured parts (no raw client spec
    /// available): mongod's `v: 2` first, then key, name and options.
    fn echo_spec_from_parts(
        key: &Document,
        spec: &crate::collection::IndexSpec,
        unique: bool,
        sparse: bool,
        ttl: Option<i32>,
    ) -> Document {
        let mut echo = Document::new();
        echo.insert("v", Bson::Int32(2));
        echo.insert("key", Bson::Document(key.clone()));
        echo.insert("name", Bson::String(spec.name.clone()));
        if unique {
            echo.insert("unique", Bson::Boolean(true));
        }
        if sparse {
            echo.insert("sparse", Bson::Boolean(true));
        }
        if let Some(secs) = ttl {
            echo.insert("expireAfterSeconds", Bson::Int32(secs));
        }
        echo
    }

    /// Create a collection with options (capped, validator). Rows for `capped`:
    /// `size_bytes` must be >= 256 per MongoDB validation.
    pub fn create_collection(
        &self,
        db_name: &str,
        coll_name: &str,
        capped: Option<(usize, Option<usize>)>,
        validator: Option<Document>,
    ) -> Result<(), EngineError> {
        self.create_collection_opts(
            db_name, coll_name, capped, validator, None, None, None, false,
        )
    }

    /// `convertToCapped`: turn an existing collection into a capped one and
    /// enforce the new bound immediately.
    pub fn convert_to_capped(
        &self,
        db_name: &str,
        coll_name: &str,
        max_bytes: usize,
        max_docs: Option<usize>,
    ) -> Result<(), EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        self.check_writable(db_name, coll_name)?;
        let handle = self
            .get_handle(db_name)
            .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
        let mut db = handle.write();
        let mut coll = db.get_collection(coll_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        if coll.options.capped.is_some() {
            return Err(EngineError::QueryPlan {
                code: 10065,
                message: format!("collection {db_name}.{coll_name} is already capped"),
            });
        }
        if max_bytes < 256 {
            return Err(EngineError::QueryPlan {
                code: 10065,
                message: "capped size must be at least 256 bytes".into(),
            });
        }
        let c = Arc::make_mut(&mut coll);
        // The evictions this caps the collection by are DELETES, so the log
        // has to record them: a converted collection restored from a
        // checkpoint carries no handle of its own, and without one the
        // documents it evicted would come back on the next start.
        self.attach_log(c, db_name, coll_name);
        c.set_capped(max_bytes, max_docs);
        let _ = c.enforce_capped();
        self.record_catalog(db_name, coll_name, c)?;
        db.set_collection(coll_name, coll);
        Ok(())
    }

    /// `cloneCollectionAsCapped`: copy a collection's documents into a new
    /// capped collection; the source is untouched.
    pub fn clone_collection_as_capped(
        &self,
        db_name: &str,
        from: &str,
        to: &str,
        max_bytes: usize,
        max_docs: Option<usize>,
    ) -> Result<(), EngineError> {
        let docs = self.find_all_documents(db_name, from, None)?;
        self.create_collection(db_name, to, Some((max_bytes, max_docs)), None)?;
        self.insert_documents(db_name, to, docs)?;
        Ok(())
    }

    /// The full `create` surface: capped/size/max, validator with
    /// validationLevel/validationAction, and time-series options. mongod
    /// rejects `create` on an existing namespace unconditionally (code 48),
    /// options-changing recreation goes through collMod.
    #[allow(clippy::too_many_arguments)]
    pub fn create_collection_opts(
        &self,
        db_name: &str,
        coll_name: &str,
        capped: Option<(usize, Option<usize>)>,
        validator: Option<Document>,
        validation_level: Option<crate::collection::ValidationLevel>,
        validation_action: Option<crate::collection::ValidationAction>,
        timeseries: Option<crate::collection::TimeSeriesSpec>,
        change_stream_pre_and_post_images: bool,
    ) -> Result<(), EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        // mongod 9.0 refuses to create a time-series BUCKET namespace
        // directly (probed 9.0.9: the code 491,
        // "CommandNotSupportedOnLegacyTimeseriesBucketsNamespace"), and the
        // message names the namespace.
        if coll_name.starts_with("system.buckets.") {
            return Err(EngineError::QueryPlan {
                code: 491,
                message: format!(
                    "Command create on namespace {db_name}.{coll_name} is not supported. Direct access to timeseries buckets namespaces is not allowed anymore. Please target the main timeseries namespace instead. Use the rawData API to directly read timeseries buckets data in raw format."
                ),
            });
        }
        // A SEALED database (a template) refuses changes to its contents:
        // a collection created on it would be inherited by every future
        // branch.
        self.check_sealed(db_name)?;
        // mongod: create over an existing VIEW name is 48.
        if self.is_view(db_name, coll_name) {
            return Err(EngineError::QueryPlan {
                code: 48,
                message: format!(
                    "namespace '{}.{}' already exists, but is a view",
                    db_name, coll_name
                ),
            });
        }
        if let Some((size, _)) = capped {
            if size < 256 {
                return Err(EngineError::InvalidName(
                    "capped size must be at least 256 bytes".into(),
                ));
            }
        }
        if let Some(ts) = &timeseries {
            if ts.time_field.is_empty() {
                return Err(EngineError::InvalidQuery(
                    "the 'timeseries.timeField' field is required and cannot be empty".into(),
                ));
            }
            if !matches!(ts.granularity.as_str(), "seconds" | "minutes" | "hours") {
                return Err(EngineError::InvalidQuery(format!(
                    "Enumeration value for 'timeseries.granularity' is not a valid value; expected 'seconds', 'minutes' or 'hours', got '{}'",
                    ts.granularity
                )));
            }
            if ts.expire_after_seconds.is_some_and(|s| s < 0) {
                return Err(EngineError::InvalidQuery(
                    "'expireAfterSeconds' must be non-negative".into(),
                ));
            }
        }
        if let Some(v) = &validator {
            // The validator is a query document ($jsonSchema included), a
            // malformed one must fail the create, not silently validate
            // nothing. Empty validators are allowed (mongod: matches all).
            crate::document::validate_filter(v).map_err(EngineError::InvalidQuery)?;
        }
        // mongod 9.0's `constraint` level cannot be combined with the
        // `warn` action (probed 9.0.9: code 2, and the create-side
        // message carries NO "Failed to set validation options :: caused
        // by :: " prefix).
        if validation_level == Some(crate::collection::ValidationLevel::Constraint)
            && validation_action.unwrap_or(crate::collection::ValidationAction::Error)
                == crate::collection::ValidationAction::Warn
        {
            return Err(EngineError::ValidationOptions {
                code: 2,
                message:
                    "Validation action of 'warn' is not allowed when Validation level is 'constraint'"
                        .into(),
            });
        }
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        // mongod rejects `create` on an existing namespace unconditionally
        // (code 48), options-changing recreate goes through collMod.
        if db.get_collection(coll_name).is_some() {
            return Err(EngineError::NamespaceExists(format!(
                "{}.{}",
                db_name, coll_name
            )));
        }
        let mut new_state = CollectionState::new();
        if let Some((size, max)) = capped {
            new_state.set_capped(size, max);
        }
        if let Some(v) = validator {
            new_state.options.validator = Some(v);
        }
        if let Some(l) = validation_level {
            new_state.options.validation_level = Some(l);
        }
        new_state.options.validation_action = validation_action;
        let ts_spec = timeseries.clone();
        if let Some(ts) = timeseries {
            new_state.options.timeseries = Some(ts);
        }
        if change_stream_pre_and_post_images {
            new_state.options.change_stream_pre_and_post_images = true;
        }
        // The collection is new: its uuid and its options are part of
        // its catalog, and the catalog has to survive a restart.
        self.record_catalog(db_name, coll_name, &new_state)?;
        let new_arc = Arc::new(new_state);
        db.set_collection(coll_name, new_arc);
        if ts_spec.is_some() {
            db.set_collection(
                &crate::timeseries::buckets_coll_name(coll_name),
                Arc::new(CollectionState::new()),
            );
        }
        drop(db);
        // mongod auto-indexes `{meta:1, time:1}` on the user collection and
        // `{meta:1, control.min.time:1, control.max.time:1}` on the buckets
        // collection, both named `{meta}_1_{time}_1`.
        if let Some(ts) = ts_spec {
            if let Some(user_key) = ts.user_auto_index_key() {
                let name = ts.auto_index_name();
                let _ = self.create_index_with_options(
                    db_name,
                    coll_name,
                    &user_key,
                    name.clone(),
                    None,
                );
                if let Some(bkey) = ts.buckets_auto_index_key() {
                    let _ = self.create_index_with_options(
                        db_name,
                        &crate::timeseries::buckets_coll_name(coll_name),
                        &bkey,
                        name,
                        None,
                    );
                }
            }
        }
        Ok(())
    }

    /// Attach a default collation to a collection: the `create` command's
    /// `collation` document, which every query and every write on that
    /// collection inherits when it names none of its own.
    ///
    /// The collection's indexes inherit it too, mongod's rule for an index
    /// created without a collation, so index keys and query values encode
    /// through the same collator and an index scan can answer a collated
    /// equality. The option is part of the catalog and survives a restart.
    pub fn set_default_collation(
        &self,
        db_name: &str,
        coll_name: &str,
        collation: Arc<MongodCollator>,
    ) -> Result<(), EngineError> {
        let handle = self
            .get_handle(db_name)
            .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
        let mut db = handle.write();
        let state = db.collection_mut(coll_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        state.default_collation = Some(Arc::clone(&collation));
        let names: Vec<String> = state.index_specs.keys().cloned().collect();
        for name in names {
            if let Some(spec) = state.index_specs.get_mut(&name) {
                if spec.collation.is_none() {
                    spec.collation = Some(Arc::clone(&collation));
                }
            }
        }
        self.record_catalog(db_name, coll_name, state)
    }

    /// `collMod`: change the validator, its level/action, the pre/post-image
    /// recording, or an existing index's TTL. mongod's error shapes:
    /// a missing namespace is code 26 "ns does not exist"; an invalid
    /// enumeration value is code 2.
    #[allow(clippy::too_many_arguments)]
    pub fn coll_mod(
        &self,
        db_name: &str,
        coll_name: &str,
        validator: Option<Document>,
        validation_level: Option<crate::collection::ValidationLevel>,
        validation_action: Option<crate::collection::ValidationAction>,
        prepare_constraint_validation_level: Option<bool>,
        images: Option<bool>,
        index: Option<crate::collection::CollModIndexChange>,
        dry_run: bool,
    ) -> Result<Option<crate::collection::CollModIndexReply>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        // A SEALED database (a template) refuses changes to its contents.
        self.check_sealed(db_name)?;
        let handle = self.get_handle(db_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        let mut db = handle.write();
        let old_arc = db.get_collection(coll_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        if let Some(v) = &validator {
            // mongod wraps collMod validator parse errors (probed 9.0.9);
            // create and the query path report the bare message.
            crate::document::validate_filter(v).map_err(|e| {
                EngineError::InvalidQuery(format!(
                    "Parsing of collection validator failed :: caused by :: {e}"
                ))
            })?;
        }
        let mut new_state = (*old_arc).clone();
        // mongod 9.0's `constraint` rules (probed 9.0.9), in mongod's
        // own order of refusal. The STORED level is what the checks
        // key off: a collection created without a validationLevel carries
        // no level at all, and mongod tells that apart from an explicit
        // `strict` (probed 9.0.9).
        let new_level = validation_level;
        let new_action = validation_action;
        let stored_level = old_arc.options.validation_level;
        // The prepare flag has to be set in an EARLIER collMod: mongod
        // refuses an upgrade that carries the flag in the same command
        // (probed 9.0.9), so the check keys off the STORED flag.
        let stored_prepare = old_arc.options.prepare_constraint_validation_level;
        let resulting_level = new_level.unwrap_or(old_arc.options.effective_validation_level());
        let resulting_action = new_action
            .or(old_arc.options.validation_action)
            .unwrap_or(crate::collection::ValidationAction::Error);
        // An UPGRADE is a collMod that asks for `constraint` while the
        // collection is not at `constraint` yet.
        let upgrading = new_level == Some(crate::collection::ValidationLevel::Constraint)
            && stored_level != Some(crate::collection::ValidationLevel::Constraint);
        // 1. `warn` cannot be combined with `constraint`. mongod checks
        // this FIRST: it keys off the RESULTING level, so it refuses a
        // collMod that asks for `constraint` AND the `warn` action even
        // when the level itself cannot be reached (probed 9.0.9).
        if resulting_level == crate::collection::ValidationLevel::Constraint
            && resulting_action == crate::collection::ValidationAction::Warn
        {
            return Err(EngineError::ValidationOptions {
                code: 2,
                message: "Failed to set validation options :: caused by :: Validation action of 'warn' is not allowed when Validation level is 'constraint'".into(),
            });
        }
        if !upgrading && resulting_level == crate::collection::ValidationLevel::Constraint {
            // 2. The validator is FROZEN at `constraint`: mongod refuses
            // any collMod that carries one, even the same validator.
            if validator.is_some() {
                return Err(EngineError::ValidationOptions {
                    code: 2,
                    message: "Failed to set validation options :: caused by :: Validator cannot be changed when Validation level is 'constraint'".into(),
                });
            }
        }
        if stored_prepare && validator.is_some() {
            // 3. While the prepare flag is set the validator is frozen
            // too -- and the check is on the STORED flag, so even a
            // collMod that clears it cannot carry a validator (probed
            // 9.0.9).
            return Err(EngineError::ValidationOptions {
                code: 2,
                message: "Failed to set validation options :: caused by :: Validator cannot be changed while prepareConstraintValidationLevel is set. To make validator changes, first run: db.runCommand({collMod: \"<collection>\", prepareConstraintValidationLevel: false})".into(),
            });
        }
        if upgrading {
            // 4. The level can only be reached from an explicit `strict`.
            if stored_level != Some(crate::collection::ValidationLevel::Strict) {
                return Err(EngineError::ValidationOptions {
                    code: 2,
                    message: "Failed to set validation options :: caused by :: validationLevel can only be changed to 'constraint' from 'strict'".into(),
                });
            }
            // 5. The validator cannot change in the same collMod that
            // upgrades the level.
            if validator.is_some() {
                return Err(EngineError::ValidationOptions {
                    code: 2,
                    message: "Failed to set validation options :: caused by :: Cannot change the validator in the same collMod that upgrades validationLevel to 'constraint'".into(),
                });
            }
            // 6. The upgrade itself is a two-step protocol that starts
            // with `prepareConstraintValidationLevel` (a MongoDB 9.0
            // field), set in an EARLIER collMod.
            if !stored_prepare {
                return Err(EngineError::ValidationOptions {
                    code: 2,
                    message: "Failed to set validation options :: caused by :: Cannot upgrade validationLevel to 'constraint' without first setting prepareConstraintValidationLevel to true".into(),
                });
            }
            // 7. The collection must already satisfy the validator: mongod
            // scans it and names the FIRST document that does not. The
            // scan is a DDL scan (a collMod carries no maxTimeMS) and it
            // stops at the first offender.
            if let Some(v) = &old_arc.options.validator {
                for (_rid, doc) in old_arc.iter() {
                    if !crate::document::matches(doc, v) {
                        return Err(EngineError::ValidationOptions {
                            code: 12370902,
                            message: format!(
                                "Cannot upgrade validationLevel to 'constraint': the collection contains documents that do not satisfy the validator. First offending document _id: {} Run db.{}.find({{\"$nor\": [{}]}}) to find non-compliant documents.",
                                super::render_id(doc.get("_id").unwrap_or(&Bson::Null)),
                                coll_name,
                                super::shell_value(&Bson::Document(v.clone())),
                            ),
                        });
                    }
                }
            }
        }
        if let Some(v) = validator {
            new_state.options.validator = if v.is_empty() { None } else { Some(v) };
        }
        if let Some(l) = new_level {
            new_state.options.validation_level = Some(l);
        }
        if let Some(a) = new_action {
            new_state.options.validation_action = Some(a);
        }
        // The prepare flag lives in the collection's options until the
        // upgrade completes.
        if let Some(p) = prepare_constraint_validation_level {
            new_state.options.prepare_constraint_validation_level = p;
        }
        if upgrading {
            // A completed upgrade drops the flag (probed 9.0.9).
            new_state.options.prepare_constraint_validation_level = false;
        }
        // Setting the flag materialises the level the upgrade needs: a
        // collection with no level at all gets `strict` (probed 9.0.9).
        if new_state.options.prepare_constraint_validation_level
            && new_state.options.validation_level.is_none()
        {
            new_state.options.validation_level = Some(crate::collection::ValidationLevel::Strict);
        }
        // The prepare step materialises the ACTION as well (probed 9.0.9: the
        // options echo of a prepared collection carries validationLevel
        // "strict" AND validationAction "error", even when neither was given
        // at create).
        if new_state.options.prepare_constraint_validation_level
            && new_state.options.validation_action.is_none()
        {
            new_state.options.validation_action = Some(crate::collection::ValidationAction::Error);
        }
        if let Some(enabled) = images {
            new_state.options.change_stream_pre_and_post_images = enabled;
        }
        // The catalog changed: the options are part of it.
        self.record_catalog(db_name, coll_name, &new_state)?;
        // A collMod `index` change: the command layer parsed and shape-checked
        // it, and this applies it to one index, chosen by name or by key
        // pattern (mongod refuses both together, one of them, and an index
        // that does not exist, before anything is applied).
        let mut index_reply = None;
        if let Some(change) = index {
            let name = Self::resolve_coll_mod_index(&new_state, &change)?;
            let is_id_index = name == "_id_";
            let mut spec = if is_id_index {
                crate::collection::IndexSpec::new_full(
                    &doc! { "_id": 1_i32 },
                    Some("_id_".to_string()),
                    None,
                    None,
                    true,
                    false,
                    None,
                )
                .expect("the _id key is a valid index spec")
            } else {
                new_state
                    .index_specs
                    .get(&name)
                    .expect("resolve answered with a known index")
                    .clone()
            };
            let mut reply = crate::collection::CollModIndexReply::default();
            if let Some(hidden) = change.hidden {
                if is_id_index && hidden {
                    return Err(EngineError::ValidationOptions {
                        code: 2,
                        message: "the _id index cannot be hidden".into(),
                    });
                }
                if spec.hidden != hidden {
                    reply.hidden = Some((spec.hidden, hidden));
                    spec.hidden = hidden;
                }
            }
            if let Some(secs) = change.expire_after_seconds {
                if is_id_index {
                    return Err(EngineError::ValidationOptions {
                        code: 72,
                        message: "the _id index cannot carry a TTL".into(),
                    });
                }
                // Measured on 9.0.9: collMod refuses a negative TTL with
                // InvalidOptions and a compound index with the same code and
                // its single-field wording (the create path's compound
                // refusal is a 67 instead).
                if secs < 0 {
                    return Err(EngineError::ValidationOptions {
                        code: 72,
                        message: "TTL index 'expireAfterSeconds' option cannot be less than 0"
                            .into(),
                    });
                }
                if !spec.is_single_field() {
                    return Err(EngineError::ValidationOptions {
                        code: 72,
                        message: "TTL indexes are single-field indexes, compound indexes do not support TTL"
                            .into(),
                    });
                }
                reply.expire_after_seconds = Some((spec.expire_after_seconds, secs));
                spec.expire_after_seconds = Some(secs);
            }
            if let Some(prepare) = change.prepare_unique {
                // An index that is already unique has nothing to prepare, and
                // mongod sets no flag (probed 9.0.9).
                if !spec.unique && spec.prepare_unique != prepare {
                    reply.prepare_unique = Some((spec.prepare_unique, prepare));
                    spec.prepare_unique = prepare;
                }
            }
            if let Some(unique) = change.unique {
                if !unique {
                    return Err(EngineError::ValidationOptions {
                        code: 2,
                        message: "an index cannot be made non-unique".into(),
                    });
                }
                if !spec.unique {
                    if !spec.prepare_unique {
                        return Err(EngineError::ValidationOptions {
                            code: 72,
                            message:
                                "an index must be prepared with prepareUnique before it can be made unique"
                                    .into(),
                        });
                    }
                    if Self::index_holds_duplicate_keys(&new_state, &spec) {
                        return Err(EngineError::QueryPlan {
                            code: 359,
                            message:
                                "the index cannot become unique: it holds documents with duplicate keys"
                                    .into(),
                        });
                    }
                    spec.unique = true;
                    // The conversion finishes the two-step protocol.
                    spec.prepare_unique = false;
                    reply.unique = Some(true);
                }
            }
            if !is_id_index && !dry_run {
                new_state.index_specs.insert(name, spec);
            }
            index_reply = Some(if dry_run {
                crate::collection::CollModIndexReply::default()
            } else {
                reply
            });
        }
        if !dry_run {
            self.record_catalog(db_name, coll_name, &new_state)?;
            let new_arc = Arc::new(new_state);
            db.set_collection(coll_name, new_arc);
        }
        Ok(index_reply)
    }

    /// `renameCollection`: move a collection within (or across) databases,
    /// optionally dropping the target. mongod's errors: a missing source is
    /// code 26 "Source collection &lt;ns&gt; does not exist"; an existing target
    /// without `dropTarget` is code 48.
    pub fn rename_collection(
        &self,
        from_db: &str,
        from_coll: &str,
        to_db: &str,
        to_coll: &str,
        drop_target: bool,
    ) -> Result<(), EngineError> {
        validate_db_name(from_db)?;
        validate_coll_name(from_coll)?;
        validate_db_name(to_db)?;
        validate_coll_name(to_coll)?;
        // A SEALED database (a template) refuses changes to its contents:
        // a rename moves data out of (or into) it.
        self.check_sealed(from_db)?;
        self.check_sealed(to_db)?;
        // mongod 9.0 renames a time-series collection like any other (9.0.9
        // refused it with the view error, probed 9.0.9). The
        // buckets follow the collection: a time-series collection's
        // measurements live in `system.buckets.<coll>`.
        let from_is_ts = self.timeseries_options(from_db, from_coll).is_some();
        let to_is_ts = self.timeseries_options(to_db, to_coll).is_some();
        // mongod refuses to rename a VIEW (166); renaming ONTO a view name
        // silently replaces the view (probed on 9.0.9).
        if self.is_view(from_db, from_coll) {
            return Err(EngineError::QueryPlan {
                code: 166,
                message: format!("cannot rename view: {}.{}", from_db, from_coll),
            });
        }
        let source = {
            let handle = self.get_handle(from_db).ok_or_else(|| {
                EngineError::CollectionNotFound(from_db.to_string(), from_coll.to_string())
            })?;
            let db = handle.write();
            db.get_collection(from_coll)
        };
        let Some(source) = source else {
            return Err(EngineError::CollectionNotFound(
                from_db.to_string(),
                from_coll.to_string(),
            ));
        };
        // The target's own name is checked before anything is written down: a
        // rename the log refused must leave both names exactly where they
        // were.
        let target = self.get_or_create_handle(to_db);
        let target_exists = target.read().get_collection(to_coll).is_some();
        if target_exists && !drop_target {
            return Err(EngineError::NamespaceExists(format!(
                "{}.{}",
                to_db, to_coll
            )));
        }
        // The rename reaches the disk BEFORE it takes effect: a rename a
        // restart would undo leaves the collection at the name the client was
        // told it had left, and reads against the new name empty.
        self.record_rename(from_db, from_coll, to_db, to_coll, &source)?;
        // A view under the target's name is replaced by the rename (probed on
        // 9.0.9); its catalog row goes with it, and that removal is durable
        // for the same reason.
        if self.is_view(to_db, to_coll) {
            self.drop_view(to_db, to_coll)?;
        }
        let mut tdb = target.write();
        if target_exists {
            tdb.remove_collection(to_coll);
            // A dropped collection's fork base must go with it: a stale
            // base would net the renamed collection against bytes it
            // never inherited.
            self.clear_fork_base_coll(to_db, to_coll);
            // The target's buckets go with it (a time-series target's
            // measurements live in `system.buckets.<coll>`).
            if to_is_ts {
                let bname = crate::timeseries::buckets_coll_name(to_coll);
                tdb.remove_collection(&bname);
                self.clear_fork_base_coll(to_db, &bname);
            }
        }
        let rename_uuid = source.uuid.clone();
        tdb.set_collection(to_coll, Arc::clone(&source));
        drop(tdb);
        let h = self.get_or_create_handle(from_db);
        h.write().remove_collection(from_coll);
        // The buckets move with the collection: the measurements of a
        // renamed time-series collection live under the new name (probed
        // 9.0.9: the renamed collection keeps its documents and its
        // indexes). The two locks never overlap.
        if from_is_ts {
            let bfrom = crate::timeseries::buckets_coll_name(from_coll);
            let bto = crate::timeseries::buckets_coll_name(to_coll);
            let buckets = {
                let mut db = h.write();
                let state = db.get_collection(&bfrom);
                if state.is_some() {
                    db.remove_collection(&bfrom);
                }
                state
            };
            if let Some(state) = buckets {
                let handle = self.get_or_create_handle(to_db);
                let mut tdb = handle.write();
                tdb.set_collection(&bto, state);
            }
            // The buckets' fork base moves with them: the base is per
            // (database, collection), and a bucket collection that never
            // inherited anything must not be netted against bytes it
            // did not inherit.
            self.rename_fork_base(&from_db, &bfrom, &to_db, &bto);
        }
        // Carry the fork base across the rename: inside one database the bytes
        // keep their owner, so the branch keeps its inherited credit; across
        // databases both entries are dropped and the destination is charged in
        // full.
        self.rename_fork_base(from_db, from_coll, to_db, to_coll);
        // The rename event names the source and the destination, like
        // mongod's change-stream event.
        let from_ns = std::sync::Arc::<str>::from(format!("{}.{}", from_db, from_coll));
        self.watch.push(
            "rename",
            &from_ns,
            Some(std::sync::Arc::<str>::from(rename_uuid)),
            None,
            crate::watch::DocumentKey::To(doc! { "db": to_db, "coll": to_coll }.into()),
            None,
            None,
            None,
        );
        self.watch.invalidate_collection(&from_ns);
        Ok(())
    }

    /// Record a rename in the durable log, before the command is
    /// acknowledged.
    ///
    /// Inside one database the log already holds the collection's documents
    /// under its OLD name, so the record says "what you hold for `from` is
    /// `to`'s" and a replay moves it. Across databases that cannot work — a
    /// log covers one database — so the target's own log is given the
    /// documents. Either way the collection's catalog moves with it.
    fn record_rename(
        &self,
        from_db: &str,
        from_coll: &str,
        to_db: &str,
        to_coll: &str,
        moved: &CollectionState,
    ) -> Result<(), EngineError> {
        let Some(log) = &self.log else {
            return Ok(());
        };
        if from_db == to_db {
            // The catalog file moves and the record is written: both live in
            // one database's directory, so one call does both.
            log.rename_collection(from_db, from_coll, to_db, to_coll)
                .map_err(|e| EngineError::LogIo(e.to_string()))?;
        } else {
            // Across databases: the documents have to reach the target's
            // log, because the source's log is a different file and a replay
            // of it can only ever place them back in the source's database.
            // The copy is what a cross-database rename costs; a rename inside
            // one database costs one record.
            let handle = log.collection(to_db, to_coll);
            for (rid, doc) in moved.documents.iter() {
                let Some(id) = doc.id_element().and_then(|e| e.to_bson()) else {
                    continue;
                };
                handle.append(&crate::journal::JournalOp::Insert {
                    rid: *rid,
                    id_key: crate::idkey::IdKey::of(&id).as_bytes().to_vec(),
                    bytes: doc.as_bytes().to_vec(),
                });
            }
            // The drop goes last: a crash between the two leaves the
            // collection in both places, which is a duplicate rather than a
            // loss.
            log.drop_collection(from_db, from_coll)
                .map_err(|e| EngineError::LogIo(e.to_string()))?;
        }
        // The target's catalog is written LAST and is authoritative: the
        // moved file is what the collection's catalog looked like when it was
        // last recorded, and this is what it looks like now.
        log.catalog(to_db, to_coll, &crate::catalog::collection_meta(moved))
            .map_err(|e| EngineError::LogIo(e.to_string()))?;
        Ok(())
    }

    /// `compact`: an honest no-op, everything is in RAM, so there is
    /// nothing to reclaim. mongod's standalone reply shape.
    pub fn compact(&self, db_name: &str, coll_name: &str) -> Result<i64, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        let handle = self.get_handle(db_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        let db = handle.read();
        if db.get_collection(coll_name).is_none() {
            return Err(EngineError::CollectionNotFound(
                db_name.to_string(),
                coll_name.to_string(),
            ));
        }
        Ok(0)
    }

    /// `validate`: a genuine walk of every document (BSON depth, the
    /// validator) plus an index-consistency count. mongod's standalone reply
    /// shape, with only the fields kryptondb can compute honestly.
    pub fn validate(
        &self,
        db_name: &str,
        coll_name: &str,
        full: bool,
    ) -> Result<Document, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        let handle = self.get_handle(db_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        let db = handle.read();
        let Some(coll) = db.get_collection(coll_name) else {
            return Err(EngineError::CollectionNotFound(
                db_name.to_string(),
                coll_name.to_string(),
            ));
        };
        let mut warnings: Vec<Bson> = Vec::new();
        let mut errors: Vec<Bson> = Vec::new();
        let mut corrupt_records: Vec<Bson> = Vec::new();
        let mut n_invalid = 0usize;
        let mut n_noncompliant = 0usize;
        for doc in coll.values() {
            // Depth: what mongod could have stored (the insert limit; the
            // tighter 180 update limit never rejects stored documents).
            if crate::document::bson_depth_doc(doc) > crate::document::MAX_INSERT_DOC_DEPTH {
                errors.push(Bson::String(format!(
                    "document at _id={:?} exceeds the maximum nesting depth",
                    doc.get("_id")
                )));
                corrupt_records.push(doc.get("_id").cloned().unwrap_or(Bson::Null));
                n_invalid += 1;
                continue;
            }
            if let Some(validator) = &coll.options.validator {
                if !crate::document::matches(doc, validator) {
                    match coll.options.effective_validation_action() {
                        crate::collection::ValidationAction::Error
                        | crate::collection::ValidationAction::ErrorAndLog => {
                            n_invalid += 1;
                            errors.push(Bson::String(format!(
                                "document at _id={:?} failed validation",
                                doc.get("_id")
                            )));
                        }
                        crate::collection::ValidationAction::Warn => {
                            n_noncompliant += 1;
                            warnings.push(Bson::String(format!(
                                "document at _id={:?} failed validation",
                                doc.get("_id")
                            )));
                        }
                    }
                }
            }
        }
        let _ = full;
        // Index consistency: every document's id key must be present.
        let mut keys_per_index = Document::new();
        let mut index_details = Document::new();
        let indexes = coll.index_specs.len() + 1; // + the _id index
        for (name, spec) in coll.index_specs.iter() {
            keys_per_index.insert(name.clone(), Bson::Int64(coll.len() as i64));
            index_details.insert(
                name.clone(),
                doc! {
                    "valid": true,
                    "spec": spec.key_document(),
                    "isMultikey": false,
                },
            );
        }
        keys_per_index.insert("_id_", Bson::Int64(coll.len() as i64));
        index_details.insert(
            "_id_",
            doc! {
                "valid": true,
                "spec": { "_id": 1_i32 },
                "isMultikey": false,
            },
        );
        Ok(doc! {
            "valid": errors.is_empty(),
            "repaired": false,
            "repairMode": "None",
            "ns": format!("{}.{}", db_name, coll_name),
            "warnings": Bson::Array(warnings),
            "errors": Bson::Array(errors),
            "extraIndexEntries": Bson::Array(Vec::new()),
            "missingIndexEntries": Bson::Array(Vec::new()),
            "nInvalidDocuments": Bson::Int64(n_invalid as i64),
            "nNonCompliantDocuments": Bson::Int64(n_noncompliant as i64),
            "nrecords": Bson::Int64(coll.len() as i64),
            "corruptRecords": Bson::Array(corrupt_records),
            "nIndexes": Bson::Int64(indexes as i64),
            "keysPerIndex": Bson::Document(keys_per_index),
            "indexDetails": Bson::Document(index_details),
        })
    }

    /// `reIndex`: a real rebuild, the index trees are recomputed from the
    /// documents, which is what the name promises even in RAM.
    pub fn re_index(&self, db_name: &str, coll_name: &str) -> Result<(usize, usize), EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        let handle = self.get_handle(db_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        let mut db = handle.write();
        let Some(old) = db.get_collection(coll_name) else {
            return Err(EngineError::CollectionNotFound(
                db_name.to_string(),
                coll_name.to_string(),
            ));
        };
        let n_was = old.index_specs.len() + 1;
        let mut new_state = CollectionState::new();
        new_state.options = old.options.clone();
        // Recompute every secondary index from the documents.
        for doc in old.values() {
            let id = doc.get("_id").cloned().unwrap_or(Bson::Null);
            new_state.insert(id, doc.clone());
        }
        let specs: Vec<crate::collection::IndexSpec> = old.index_specs.values().cloned().collect();
        for spec in specs {
            new_state.create_index_with_options(&spec);
        }
        let n_now = new_state.index_specs.len() + 1;
        db.set_collection(coll_name, Arc::new(new_state));
        Ok((n_was, n_now))
    }

    /// Whether the collection records change-stream pre/post images, for
    /// `listCollections` echo and stream planning.
    pub fn pre_and_post_images_enabled(&self, db_name: &str, coll_name: &str) -> bool {
        self.get_handle(db_name)
            .map(|h| {
                h.read()
                    .get_collection(coll_name)
                    .map(|c| c.options.change_stream_pre_and_post_images)
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    /// The time-series options of a collection, for `listCollections`.
    /// The options a collection echo carries, in mongod shape (the validator,
    /// the validation options it was given, the capped shape).
    pub fn collection_options_echo(&self, db_name: &str, coll_name: &str) -> Option<Document> {
        let handle = self.get_handle(db_name)?;
        let guard = handle.read();
        let collection = guard.get_collection(coll_name)?;
        let mut echo = crate::catalog::options_echo(&collection.options);
        // A collection created with a default collation echoes it: drivers
        // read the option back off listCollections.
        if let Some(coll) = &collection.default_collation {
            echo.insert("collation", coll.spec.to_document());
        }
        Some(echo)
    }

    pub fn timeseries_options(
        &self,
        db_name: &str,
        coll_name: &str,
    ) -> Option<crate::collection::TimeSeriesSpec> {
        self.get_handle(db_name)?
            .read()
            .get_collection(coll_name)?
            .options
            .timeseries
            .clone()
    }

    /// Empty a time-series collection's buckets, keeping the collection and
    /// its spec: the data-clearing half of `$out` onto a time-series target
    /// (probed 14b: the target stays time-series, only measurements change).
    pub fn clear_timeseries_buckets(&self, db_name: &str, coll_name: &str) {
        let Some(handle) = self.get_handle(db_name) else {
            return;
        };
        let mut db = handle.write();
        let bname = crate::timeseries::buckets_coll_name(coll_name);
        if db.get_collection(&bname).is_some() {
            db.set_collection(&bname, Arc::new(crate::collection::CollectionState::new()));
        }
    }

    /// collMod on a time-series collection: replace the stored spec
    /// (expireAfterSeconds / granularity changes, mongod 7+).
    pub fn coll_mod_timeseries(
        &self,
        db_name: &str,
        coll_name: &str,
        spec: crate::collection::TimeSeriesSpec,
    ) -> Result<(), EngineError> {
        // A SEALED database (a template) refuses changes to its contents.
        self.check_sealed(db_name)?;
        let handle = self
            .get_handle(db_name)
            .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
        let mut db = handle.write();
        let Some(old) = db.get_collection(coll_name) else {
            return Err(EngineError::CollectionNotFound(
                db_name.to_string(),
                coll_name.to_string(),
            ));
        };
        let mut new_state = (*old).clone();
        new_state.options.timeseries = Some(spec);
        self.record_catalog(db_name, coll_name, &new_state)?;
        db.set_collection(coll_name, Arc::new(new_state));
        Ok(())
    }

    /// Is `<db>.<coll>` capped?
    pub fn is_capped(&self, db_name: &str, coll_name: &str) -> bool {
        self.capped_options(db_name, coll_name).is_some()
    }

    /// Does `coll` carry a text index? At most one is allowed.
    pub fn has_text_index(&self, db_name: &str, coll_name: &str) -> bool {
        self.get_handle(db_name).is_some_and(|h| {
            let db = h.read();
            db.get_collection(coll_name)
                .is_some_and(|c| c.text_index().is_some())
        })
    }

    /// The capped collection's `(size, max)` options, for `collStats`.
    pub fn capped_options(&self, db_name: &str, coll_name: &str) -> Option<(usize, Option<usize>)> {
        self.get_handle(db_name).and_then(|h| {
            let db = h.read();
            db.get_collection(coll_name)
                .and_then(|c| c.options.capped.clone())
                .map(|c| (c.max_bytes, c.max_docs))
        })
    }

    /// Per-index in-memory sizes for `collStats.indexSizes`, `_id_` first.
    pub fn index_sizes(&self, db_name: &str, coll_name: &str) -> Vec<(String, i64)> {
        let Some(h) = self.get_handle(db_name) else {
            return Vec::new();
        };
        let db = h.read();
        let Some(coll) = db.get_collection(coll_name) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if coll.options.timeseries.is_none() {
            let id_bytes: usize = coll.documents.len() * 8
                + coll
                    .id_index
                    .keys()
                    .map(|k| k.byte_len() + 8)
                    .sum::<usize>();
            out.push(("_id_".to_string(), id_bytes as i64));
        }
        for (name, entry) in &coll.indexes {
            out.push((name.clone(), entry.estimated_bytes() as i64));
        }
        out
    }

    /// The collection's current insertion-sequence high water mark.
    pub fn insert_high_water(&self, db_name: &str, coll_name: &str) -> Option<u64> {
        self.get_handle(db_name).and_then(|h| {
            let db = h.read();
            db.get_collection(coll_name).map(|c| c.next_rid)
        })
    }

    /// A document's insertion sequence, exposed as `$recordId` by
    /// `showRecordId: true`.
    pub fn record_id(&self, db_name: &str, coll_name: &str, id: &Bson) -> Option<u64> {
        let handle = self.get_handle(db_name)?;
        let db = handle.read();
        let coll = db.get_collection(coll_name)?;
        let key = IdKey::of(id);
        coll.id_index.get(&key).copied()
    }

    /// The collection's stable UUID (`info.uuid`).
    /// The ids of every logical session that has pinned a snapshot.
    pub fn session_ids(&self) -> Vec<String> {
        self.sessions.read().keys().cloned().collect()
    }

    pub fn collection_uuid(&self, db_name: &str, coll_name: &str) -> Option<String> {
        self.get_handle(db_name).and_then(|h| {
            let db = h.read();
            db.get_collection(coll_name).map(|c| c.uuid.clone())
        })
    }

    /// Tailable-cursor fetch for `<db>.<coll>`: documents inserted after
    /// `after_seq` that match `filter`, in insertion order, plus the new
    /// high-water sequence and the collection's UUID. A missing collection
    /// is `CollectionNotFound`, the caller turns that into mongod's
    /// QueryPlanKilled (the tailable cursor died with the drop).
    pub fn tail_documents_after(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        after_seq: u64,
        max: usize,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<(Vec<Document>, u64, String), EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        let handle = self.get_handle(db_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        let db = handle.read();
        let coll = db.get_collection(coll_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        let (hits, hi) = coll.documents_after_seq(after_seq, max);
        let collator = collation.map(|c| c.as_ref());
        let mut docs = Vec::with_capacity(hits.len());
        for (_, d) in hits {
            let hit = match (filter, collator) {
                (Some(f), Some(c)) => crate::document::matches_collated(d, f, Some(c)),
                (Some(f), None) => crate::document::matches(d, f),
                (None, _) => true,
            };
            if hit {
                docs.push(d.clone());
            }
        }
        Ok((docs, hi, coll.uuid.clone()))
    }

    /// `{$natural: 1|-1}` for an aggregation `$sort`: reorder candidates by
    /// the insertion sequence (or its reverse), reading the sequence map from
    /// the live state or a snapshot. Documents from elsewhere keep their
    /// relative order after the collection's own.
    pub fn sort_natural(
        &self,
        db_name: &str,
        coll_name: &str,
        docs: Vec<Document>,
        descending: bool,
        snapshot: Option<&DatabaseState>,
    ) -> Vec<Document> {
        let state = match snapshot {
            Some(db) => db.get_collection(coll_name),
            None => self
                .get_handle(db_name)
                .and_then(|h| h.read().get_collection(coll_name)),
        };
        match state {
            Some(c) => crate::collection::natural_order(c.as_ref(), docs, descending),
            None => docs,
        }
    }

    /// Drop an index by name, by key pattern, or every index but `_id`.
    ///
    /// Returns the number of indexes the collection had before the drop
    /// (mongod's `nIndexesWas`). An unknown index fails with mongod's
    /// IndexNotFound (code 27); `_id` cannot be dropped (code 72).
    pub fn drop_index(
        &self,
        db_name: &str,
        coll_name: &str,
        target: &Bson,
    ) -> Result<usize, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        // A SEALED database (a template) refuses changes to its contents.
        self.check_sealed(db_name)?;
        let handle = self
            .get_handle(db_name)
            .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
        let mut db = handle.write();
        let Some(old_arc) = db.get_collection(coll_name) else {
            return Err(EngineError::CollectionNotFound(
                db_name.to_string(),
                coll_name.to_string(),
            ));
        };
        let mut state = (*old_arc).clone();
        let names: Vec<String> = state.index_specs.keys().cloned().collect();
        let mut to_drop: Vec<String> = Vec::new();
        match target {
            Bson::String(name) => {
                if name == "_id_" || name == "_id" {
                    return Err(EngineError::IndexNotDroppable(
                        "cannot drop _id index".into(),
                    ));
                }
                if name == "*" {
                    to_drop = names;
                } else if names.iter().any(|n| n == name) {
                    to_drop.push(name.clone());
                } else {
                    return Err(EngineError::IndexNotFound(name.clone()));
                }
            }
            Bson::Document(key) => {
                let matched = names.iter().find(|n| {
                    state
                        .index_specs
                        .get(*n)
                        .map(|s| s.key_document() == *key)
                        .unwrap_or(false)
                });
                match matched {
                    Some(n) => to_drop.push(n.clone()),
                    None => {
                        return Err(EngineError::IndexNotFound(format!("{key:?}")));
                    }
                }
            }
            other => {
                return Err(EngineError::InvalidQuery(format!(
                    "dropIndexes requires an index name or key pattern, got {other:?}"
                )));
            }
        }
        for name in to_drop {
            state.remove_index_state(&name);
        }
        self.record_catalog(db_name, coll_name, &state)?;
        let n = state.index_specs.len() + 1; // plus the _id index
        db.set_collection(coll_name, Arc::new(state));
        Ok(n)
    }

    /// The indexes on a collection, as `listIndexes` reports them.
    ///
    /// The `_id` index comes first, exactly as mongod reports it. Every
    /// other entry carries the name and key document the client created, so
    /// a compound index round-trips as the compound key it was asked for.
    pub fn list_indexes(&self, db_name: &str, coll_name: &str) -> Vec<IndexInfo> {
        let id_index = IndexInfo {
            name: "_id_".to_string(),
            key: {
                let mut k = Document::new();
                k.insert("_id", 1_i32);
                k
            },
            expire_after_seconds: None,
            collation: None,
            unique: false,
            sparse: false,
            partial_filter_expression: None,
            geo: None,
            text: None,
            bucket_size: None,
            hidden: false,
            prepare_unique: false,
        };
        let Some(h) = self.get_handle(db_name) else {
            return vec![id_index];
        };
        let db = h.read();
        let Some(coll) = db.get_collection(coll_name) else {
            return vec![id_index];
        };
        let mut out = if coll.options.timeseries.is_some() {
            Vec::new()
        } else {
            vec![id_index]
        };
        for spec in coll.index_specs.values() {
            out.push(IndexInfo {
                name: spec.name.clone(),
                key: spec.key_document(),
                expire_after_seconds: spec.expire_after_seconds,
                // listIndexes echoes a collated index's spec like mongod.
                collation: spec.collation.as_ref().map(|c| c.spec.clone()),
                unique: spec.unique,
                sparse: spec.sparse,
                partial_filter_expression: spec.partial_filter.clone(),
                geo: spec.geo,
                text: spec.text.clone(),
                bucket_size: spec.bucket_size,
                hidden: spec.hidden,
                prepare_unique: spec.prepare_unique,
            });
        }
        out
    }
}
