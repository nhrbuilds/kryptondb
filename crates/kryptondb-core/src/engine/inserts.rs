//! Document insert and replacement operations.

use super::*;

impl Engine {
    /// Enforce every configured memory ceiling for a batch of `add` estimated
    /// bytes about to be written to `coll_name` in `db_name`.
    ///
    /// Called by `insert_documents_checked` and `insert_documents_reporting`
    /// — the latter carries every wire `insert` and previously enforced none
    /// of these, so an operator's `--mem-limit-db`, `--mem-limit-runtime` and
    /// `--rss-limit-mb` silently did nothing for ordinary inserts.
    ///
    /// NOT covered here: the time-series path, which returns to
    /// `insert_timeseries` before this runs and is checked by
    /// [`Self::check_timeseries_memory`] against the buckets collection.
    ///
    /// Gated on the limits actually being configured for THIS database: with
    /// none set (the default, and the configuration every benchmark runs) it
    /// costs one `db_limits` read and nothing else.
    fn check_insert_memory(
        &self,
        db_name: &str,
        coll_name: &str,
        add: usize,
    ) -> Result<(), EngineError> {
        // Hard RSS backstop: real RSS ceiling, checked with a ~75% watermark
        // so estimator slack cannot false-trip.
        if self.rss_limit > 0 {
            let rss = Self::rss_bytes();
            let watermark = self.rss_limit * 3 / 4;
            if rss > 0 && rss.saturating_add(add) > watermark {
                return Err(EngineError::OutOfMemory(format!(
                    "RSS limit exceeded ({} + {} > {} @75% watermark of {})",
                    rss, add, watermark, self.rss_limit
                )));
            }
        }
        // Gate on THIS database's ceiling. `!db_limits.is_empty()` is global:
        // one minted branch with its own allowance would turn the whole block
        // on for every insert on every database, and a global read lock is
        // taken on every insert even when nothing is configured.
        if self.mem_limit_db == 0
            && self.mem_limit_runtime == 0
            && self.db_memory_limit(db_name) == 0
        {
            return Ok(());
        }
        // One handle lookup for the whole block. Each `get_handle` extends the
        // branch's TTL, and extending a sliding TTL takes the process-wide
        // `ttl` write lock — so the three lookups this used to do charged three
        // global write-lock acquisitions to every insert.
        let existing = self.get_handle(db_name);
        let cur_coll_logical = existing
            .as_ref()
            .map(|h| {
                let db = h.read();
                db.get_collection(coll_name)
                    .map(|c| c.estimated_bytes())
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        let coll_base = self.fork_base_of(db_name, coll_name);

        // Per-collection hard cap: the bytes THIS database added to the
        // collection, not its inherited size, so a branch of a large template
        // can still write to the collection it inherited.
        let cur_coll_own = cur_coll_logical.saturating_sub(coll_base);
        if cur_coll_own + add > 100_000_000 {
            // 100MB hard ceiling per collection unless capped collection enforces lower FIFO cap.
            let capped_lower = existing
                .as_ref()
                .and_then(|h| {
                    h.read()
                        .get_collection(coll_name)
                        .map(|c| c.options.capped.clone())
                })
                .flatten()
                .map(|c| c.max_bytes)
                .unwrap_or(0);
            if capped_lower == 0 {
                return Err(EngineError::OutOfMemory(format!(
                    "per-collection hard cap exceeded ({} + {} > 100MB); use capped collection or smaller docs",
                    cur_coll_own, add
                )));
            }
        }

        // Per-database ceiling, charged against what this database added beyond
        // its fork base. `own_bytes_locked` subtracts each collection's base
        // itself, so it is given the LOGICAL projected total here — passing an
        // already-netted figure would subtract the base twice and let the
        // ceiling never fire.
        let projected_own = existing
            .as_ref()
            .map(|h| {
                let db = h.read();
                self.own_enforced_bytes_locked(
                    db_name,
                    &db,
                    Some((coll_name, cur_coll_logical.saturating_add(add))),
                    0,
                )
            })
            .unwrap_or(add.saturating_sub(coll_base));
        self.check_db_memory(db_name, projected_own)?;

        // Runtime ceiling: real memory, not a sum of logical sizes.
        self.check_runtime_memory(add)
    }

    /// Enforce the memory ceilings for a time-series insert, against the
    /// BUCKETS collection the bytes actually land in.
    ///
    /// [`Self::check_insert_memory`] cannot serve here, for two reasons. It
    /// reads `db.get_collection(coll_name)`, which for a time-series
    /// collection is the empty user-facing collection — every byte lives in
    /// `system.buckets.<coll>`. And it calls `get_handle`, which would deadlock
    /// against the write lock `insert_timeseries` already holds.
    ///
    /// `projected` is the buckets collection's logical size after the batch and
    /// `before` its size before, so the delta is exact rather than estimated.
    /// The caller checks BEFORE publishing, so a refusal leaves the state
    /// untouched — no rollback needed.
    ///
    /// Gated on the limits actually being configured for THIS database, so the
    /// default configuration (the one every benchmark runs) pays nothing.
    pub(crate) fn check_timeseries_memory(
        &self,
        db_name: &str,
        buckets_name: &str,
        db: &DatabaseState,
        before: usize,
        projected: usize,
    ) -> Result<(), EngineError> {
        let add = projected.saturating_sub(before);
        // Hard RSS backstop, the same ~75% watermark as the ordinary insert
        // path so estimator slack cannot false-trip.
        if self.rss_limit > 0 {
            let rss = Self::rss_bytes();
            let watermark = self.rss_limit * 3 / 4;
            if rss > 0 && rss.saturating_add(add) > watermark {
                return Err(EngineError::OutOfMemory(format!(
                    "RSS limit exceeded ({} + {} > {} @75% watermark of {})",
                    rss, add, watermark, self.rss_limit
                )));
            }
        }
        if self.mem_limit_db == 0
            && self.mem_limit_runtime == 0
            && self.db_memory_limit(db_name) == 0
        {
            return Ok(());
        }
        // Per-collection hard cap, on the bytes THIS database added to the
        // buckets collection beyond its fork base — a branch of a large
        // template can still write to the buckets it inherited.
        let base = self.fork_base_of(db_name, buckets_name);
        let own = projected.saturating_sub(base);
        if own > 100_000_000 {
            return Err(EngineError::OutOfMemory(format!(
                "per-collection hard cap exceeded ({own} > 100MB); use capped collection or smaller docs"
            )));
        }
        // Per-database ceiling. `own_bytes_locked` subtracts each collection's
        // base itself, so it is given the LOGICAL projected total here.
        let projected_own =
            self.own_enforced_bytes_locked(db_name, db, Some((buckets_name, projected)), 0);
        self.check_db_memory(db_name, projected_own)?;
        // Runtime ceiling: real memory, not a sum of logical sizes.
        self.check_runtime_memory(add)
    }

    pub fn insert_documents(
        &self,
        db_name: &str,
        coll_name: &str,
        docs: Vec<Document>,
    ) -> Result<usize, EngineError> {
        self.insert_documents_checked(db_name, coll_name, docs)
    }

    /// Replace a collection's whole contents with `docs`, atomically: the
    /// staging half of `$out`.
    ///
    /// Every document is prepared and keyed against a PRIVATE state first
    /// (size, the `_id` shape, the depth limits and `_id` uniqueness), so a
    /// refused document, a duplicate `_id` or a memory ceiling leaves the
    /// live collection exactly as it was. Only a batch that passed every
    /// check is installed, under one write lock, so a reader sees the old
    /// contents or the new ones and never a collection that a failed write
    /// emptied.
    ///
    /// The installed collection is a NEW one (mongod's `$out` stages into a
    /// temporary namespace and renames it over the target): it carries its
    /// `_id_` index and nothing else, and the target's validator does not
    /// apply to the documents that replace it.
    pub fn replace_collection_contents(
        &self,
        db_name: &str,
        coll_name: &str,
        docs: Vec<Document>,
    ) -> Result<usize, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        self.check_writable(db_name, coll_name)?;
        let add: usize = docs
            .iter()
            .map(|d| crate::collection::doc_bytes(d) as usize + 64)
            .sum();
        self.check_insert_memory(db_name, coll_name, add)?;
        let mut staged = CollectionState::new();
        let mut accepted: Vec<(usize, IdKey, Bson, crate::raw::StoredDoc, u64)> =
            Vec::with_capacity(docs.len());
        for (index, doc) in docs.into_iter().enumerate() {
            let size = crate::collection::doc_bytes(&doc);
            let Some(mut stored) = crate::raw::StoredDoc::from_document(doc) else {
                return Err(EngineError::DocTooLargeInsert { size });
            };
            let (key, id, bytes) =
                self.prepare_stored(&staged, &mut stored, &[], &[], &[], true, index, false)?;
            accepted.push((index, key, id, stored, bytes));
        }
        let batch = staged.insert_fresh_batch(accepted, true);
        if let Some((_, conflict)) = batch.conflicts.first() {
            if let crate::collection::BatchConflict::Id(rid) = conflict {
                let stored_id = staged
                    .documents
                    .get(rid)
                    .and_then(|doc| doc.id_element())
                    .and_then(|e| e.to_bson())
                    .unwrap_or(Bson::Null);
                return Err(Self::duplicate_id_error(db_name, coll_name, stored_id));
            }
        }
        let written = batch.written;
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        let existed = db.get_collection(coll_name).is_some();
        // The catalog records the replacement BEFORE the state changes: a
        // drop the log refused must not be visible in memory.
        if existed {
            self.record_collection_drop(db_name, coll_name)?;
            // A replaced collection is a DROP and a CREATE to a change
            // stream: the old uuid's stream is invalidated, exactly as the
            // previous drop-then-insert path did.
            if let Some(old) = db.get_collection(coll_name) {
                let ns = std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name));
                let uuid = std::sync::Arc::<str>::from(old.uuid.as_str());
                self.watch.push(
                    "drop",
                    &ns,
                    Some(uuid),
                    None,
                    crate::watch::DocumentKey::None,
                    None,
                    None,
                    None,
                );
                self.watch.invalidate_collection(&ns);
            }
        }
        staged.log = self
            .log
            .as_ref()
            .map(|log| log.collection(db_name, coll_name));
        // The catalog and the records are recorded BEFORE the state changes,
        // the order every other write path uses: a log that refused one of
        // them must leave the live collection untouched.
        self.record_catalog(db_name, coll_name, &staged)?;
        // The staged records are recorded as inserts now: the staging wrote
        // them with no log attached, so the journal sees them exactly once.
        for (id, rid, arc) in &written {
            let dk = IdKey::of(id);
            staged.record_insert(*rid, dk.as_bytes(), arc.as_bytes());
        }
        let staged = Arc::new(staged);
        db.set_collection(coll_name, Arc::clone(&staged));
        drop(db);
        if !existed {
            self.push_implicit_create(db_name, coll_name, &staged.uuid);
        }
        self.check_log(db_name)?;
        Ok(written.len())
    }

    /// Insert a batch the way mongod's bulk write does: each document is
    /// inserted independently, and a failing document does not undo the
    /// others.
    ///
    /// `ordered` is mongod's `ordered` option: `true` (the default) stops at
    /// the first failure, `false` attempts every document. The outcome
    /// carries the per-document failures with their batch index, which is
    /// what mongod reports as `writeErrors`.
    pub fn insert_documents_reporting(
        &self,
        db_name: &str,
        coll_name: &str,
        docs: Vec<crate::raw::StoredDoc>,
        ordered: bool,
    ) -> Result<InsertOutcome, EngineError> {
        self.insert_documents_reporting_gated(db_name, coll_name, docs, ordered, false)
    }

    /// [`Self::insert_documents_reporting`] with mongod's
    /// `bypassDocumentValidation`: the collection's validator does not apply
    /// to this batch (the size and depth limits still do).
    pub fn insert_documents_reporting_gated(
        &self,
        db_name: &str,
        coll_name: &str,
        docs: Vec<crate::raw::StoredDoc>,
        ordered: bool,
        bypass_document_validation: bool,
    ) -> Result<InsertOutcome, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        // A SEALED database (a template) refuses writes. The wire insert
        // path is the one that matters: it is how an agent would corrupt
        // the base every future branch inherits.
        self.check_sealed(db_name)?;
        // mongod: an insert onto a VIEW fails every document as a writeError
        // (ordered stops after the first); the catalog itself is a command
        // error.
        if coll_name == crate::views::VIEW_CATALOG {
            return Err(self.check_writable(db_name, coll_name).unwrap_err());
        }
        if self.is_view(db_name, coll_name) {
            let err = Self::view_write_error(db_name, coll_name);
            let mut outcome = InsertOutcome::default();
            if ordered {
                outcome.errors.push((0, err));
            } else {
                for i in 0..docs.len() {
                    outcome.errors.push((i, err.clone()));
                }
            }
            return Ok(outcome);
        }
        // mongod validates a directly-inserted bucket as a bucket; anything
        // not exactly mongod-shaped fails per document with 121 (probed 14b:
        // even a hand-built v1 bucket fails the _id/control.min timestamp
        // match). kryptondb rejects every direct bucket insert with the probed
        // validation shapes, the packing path is the only writer.
        if crate::timeseries::is_buckets_coll(coll_name) {
            let mut outcome = InsertOutcome::default();
            for (i, doc) in docs.iter().enumerate() {
                outcome
                    .errors
                    .push((i, crate::timeseries::direct_bucket_write_error(doc.parse())));
            }
            return Ok(outcome);
        }
        if let Some(spec) = self.timeseries_options(db_name, coll_name) {
            if docs.is_empty() {
                return Ok(InsertOutcome::default());
            }
            if docs.len() > 100_000 {
                return Err(EngineError::BatchTooLarge { got: docs.len() });
            }
            let parsed: Vec<Document> = docs.iter().map(|s| s.parse().clone()).collect();
            return self.insert_timeseries(db_name, coll_name, &spec, parsed, ordered);
        }
        if docs.is_empty() {
            return Ok(InsertOutcome::default());
        }
        if docs.len() > 100_000 {
            return Err(EngineError::BatchTooLarge { got: docs.len() });
        }
        // Memory ceilings. This path carries every wire `insert` and used to
        // enforce none of them, so `--mem-limit-db` / `--mem-limit-runtime` /
        // `--rss-limit-mb` were silently inert for ordinary inserts.
        let add: usize = docs.iter().map(|d| d.wire_len() + 64).sum();
        self.check_insert_memory(db_name, coll_name, add)?;
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        // mongod's all-rejected batch leaves no collection behind: the
        // per-document checks run against an immutable view, and the live
        // state is mutated in place (DatabaseState::collection_mut, no
        // clone-and-swap, no whole-forest free under the write lock) only
        // once something is accepted. The view is SCOPED so it is gone when
        // the mutation starts, an extra Arc holder forces copy-on-write on
        // each chunk the write touches, and this path carries every wire
        // insert (measured +450µs per single insert at 500k docs).
        let (created_now, accepted, mut outcome, whole_command_error) = {
            let existing = db.get_collection(coll_name);
            let created_now = existing.is_none();
            let empty_state = CollectionState::new();
            let view: &CollectionState = existing.as_deref().unwrap_or(&empty_state);
            // The index specifications are the SAME for every document of
            // the batch: the text indexes' language override fields and the
            // hashed specs are read off the specifications ONCE, not once per
            // document.
            let text_language_fields: Vec<&str> = view
                .index_specs
                .values()
                .filter_map(|s| s.text.as_ref().and_then(|t| t.language_override.as_deref()))
                .collect();
            let hashed_specs: Vec<&crate::collection::IndexSpec> = view
                .index_specs
                .values()
                .filter(|s| s.hashed_field.is_some())
                .collect();
            // The geospatial indexes, in catalog order: mongod checks them
            // in that order, and the first refusal is the one it reports.
            let geo_specs: Vec<super::geowrite::GeoSpec> = Self::geo_specs(view);
            let mut outcome = InsertOutcome::default();
            let mut whole_command_error: Option<EngineError> = None;
            let mut accepted: Vec<(usize, IdKey, Bson, crate::raw::StoredDoc, u64)> = Vec::new();
            for (index, mut stored) in docs.into_iter().enumerate() {
                match self.prepare_stored(
                    view,
                    &mut stored,
                    &text_language_fields,
                    &hashed_specs,
                    &geo_specs,
                    ordered,
                    index,
                    bypass_document_validation,
                ) {
                    Ok((key, id, bytes)) => {
                        accepted.push((index, key, id, stored, bytes));
                    }
                    Err(e) => {
                        if matches!(e, EngineError::BsonDepthInsert { .. }) {
                            // mongod validates every insert document up front: a
                            // document nested past the parse limit fails the
                            // whole command and nothing is written.
                            return Err(e);
                        }
                        if let EngineError::QueryPlan { code, message } = &e {
                            if ordered && *code == 16766 {
                                // mongod: prior documents stay, the command fails.
                                whole_command_error = Some(EngineError::QueryPlan {
                                    code: *code,
                                    message: message.clone(),
                                });
                                break;
                            }
                        }
                        outcome.errors.push((index, e));
                        if ordered {
                            break;
                        }
                    }
                }
            }
            (created_now, accepted, outcome, whole_command_error)
        };
        if !accepted.is_empty() {
            // A collection that did not exist is a new one: its uuid is
            // part of its catalog, and the catalog has to survive a
            // restart.
            let is_new = db.get_collection(coll_name).is_none();
            let new_state = db.ensure_collection_mut(coll_name);
            self.attach_log(new_state, db_name, coll_name);
            if is_new {
                self.record_catalog(db_name, coll_name, new_state)?;
            }
            let images = new_state.options.change_stream_pre_and_post_images;
            // The event's namespace and collection uuid are shared by every
            // event of the batch: one allocation for the statement, an Arc
            // clone per document (mongod's oplog entry carries the same two
            // strings for every entry of a batch).
            let uuid = std::sync::Arc::<str>::from(new_state.uuid.as_str());
            // The fresh batch writes the records directly and hands back the
            // stored (id, Arc) pairs, the events below borrow the STORED
            // documents with no re-walk of id_index (mongod's oplog entries
            // reference the record, they do not copy it).
            let batch = new_state.insert_fresh_batch(accepted, ordered);
            let written = batch.written;
            let conflicts = batch.conflicts;
            outcome.inserted = written.len();
            // A duplicate `_id` is reported the way mongod reports it: the
            // collection, the `_id_` index and the offending key, with the
            // STORED document's `_id` as the key value (probed 9.0.9:
            // inserting 1.0 against a stored 1 prints `{ _id: 1 }`).
            for (batch_index, conflict) in conflicts {
                match conflict {
                    crate::collection::BatchConflict::Id(existing_rid) => {
                        let stored_id = new_state
                            .documents
                            .get(&existing_rid)
                            .and_then(|doc| doc.id_element())
                            .and_then(|e| e.to_bson())
                            .unwrap_or(Bson::Null);
                        outcome.errors.push((
                            batch_index,
                            Self::duplicate_id_error(db_name, coll_name, stored_id),
                        ));
                    }
                    crate::collection::BatchConflict::Unique { index, key } => {
                        // The unique index refused the document: mongod's
                        // E11000, with the key the document carries.
                        let key_pattern = new_state
                            .index_specs
                            .get(&index)
                            .map(|spec| crate::collection::spec_key_pattern(&spec.fields))
                            .unwrap_or_default();
                        outcome.errors.push((
                            batch_index,
                            EngineError::DuplicateKeyIndex {
                                collection: format!("{db_name}.{coll_name}"),
                                index,
                                key: crate::collection::render_dup_key(&key),
                                key_pattern: Box::new(key_pattern),
                                key_value: Box::new(key),
                            },
                        ));
                    }
                }
            }
            // mongod's writeErrors are in batch order, and an ordered batch
            // stops at the FIRST failure, so only the lowest-index error
            // survives.
            outcome.errors.sort_by_key(|(index, _)| *index);
            if ordered && outcome.errors.len() > 1 {
                outcome.errors.truncate(1);
            }
            let _evicted = new_state.enforce_capped();
            // Watch emit while the per-DB write lock is held (per-DB order).
            if created_now {
                self.push_implicit_create(db_name, coll_name, &uuid);
            }
            let ns = std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name));
            // A capped collection may have evicted this record with the
            // batch's own inserts; an evicted record emits no event. A
            // collection that is not capped evicted nothing, so its record
            // store is not re-read, mongod appends the record and moves on.
            let capped = new_state.options.capped.is_some();
            let events = if capped {
                written
                    .into_iter()
                    .filter(|(_, rid, _)| new_state.documents.contains_key(rid))
                    .collect()
            } else {
                written
            };
            self.watch.push_insert_batch(&ns, &uuid, images, events);
        }
        match whole_command_error {
            Some(e) => Err(e),
            // The write is done; the log has to have it. A flush or a sync
            // that failed while the batch was being recorded leaves these
            // documents unlogged, so the command fails instead of being
            // acknowledged as durable.
            None => {
                self.check_log(db_name)?;
                Ok(outcome)
            }
        }
    }

    /// Prepare one STORED document of a batch, the byte-native twin of the
    /// parsed prepare the wire path used to pay. The record's size is its
    /// own length, its `_id` is read off the bytes (and generated there,
    /// PREPENDED the way mongod stores it, probed: `{b,_id,a}` stores as
    /// `[_id,b,a]`), and the unique-index and write checks read the record's
    /// bytes. Nothing parses the document.
    ///
    /// The duplicate `_id` is NOT checked here: the insert into the unique
    /// index IS the check (mongod), and it happens in the write phase.
    #[allow(clippy::too_many_arguments)]
    fn prepare_stored(
        &self,
        state: &CollectionState,
        stored: &mut crate::raw::StoredDoc,
        text_language_fields: &[&str],
        hashed_specs: &[&crate::collection::IndexSpec],
        geo_specs: &[super::geowrite::GeoSpec],
        ordered: bool,
        insert_index: usize,
        bypass_document_validation: bool,
    ) -> Result<(IdKey, Bson, u64), EngineError> {
        let bytes = stored.wire_len() as u64;
        if bytes > MAX_DOCUMENT_BYTES as u64 {
            return Err(EngineError::DocTooLargeInsert { size: bytes });
        }
        // mongod's text search spec reads a text index's language override on EVERY
        // document (probed 15c), the same check, off the bytes. The
        // overrides are the same for every document of the batch, so the
        // fields are read off the specifications once, not once per
        // document.
        for &field in text_language_fields {
            match crate::raw::find_element(stored.as_bytes(), field).and_then(|e| e.to_bson()) {
                Some(Bson::String(language)) => {
                    if !crate::text::is_supported_language(&language) {
                        return Err(EngineError::QueryPlan {
                            code: 17262,
                            message: format!("language override unsupported: {language}"),
                        });
                    }
                }
                Some(_) => {
                    return Err(EngineError::QueryPlan {
                        code: 17261,
                        message: "found language override field in document with non-string type"
                            .into(),
                    });
                }
                None => {}
            }
        }
        // The `_id` is read ONCE: mongod decodes the record into its slots
        // once and every use of the `_id` reads that slot. kryptondb walked
        // the record's bytes twice, once to see whether the record carries
        // an `_id` and once more for its value, and the key was built from
        // a third read of the same element.
        let id_element = stored.id_element();
        let has_id = id_element.is_some();
        let mut id = id_element.and_then(|e| e.to_bson());
        if !has_id {
            // A record without `_id` takes a generated ObjectId, prepended,
            // mongod's stored field order. The bytes were accepted at the
            // boundary already and the generated element is a plain ObjectId,
            // so the shape takes no second validation: a legal depth past the
            // fast decoder's parse ceiling still stores, its parsed image (the
            // same record with `_id` in front) riding in pre-computed, the
            // same contract `from_wire_parse` serves at the wire.
            let generated = Bson::ObjectId(crate::document::fast_object_id());
            let with_id = crate::raw::prepend_id(stored.as_bytes(), &generated)
                .ok_or(EngineError::DocTooLargeUpsert)?;
            if with_id.len() > MAX_DOCUMENT_BYTES {
                return Err(EngineError::DocTooLargeInsert {
                    size: with_id.len() as u64,
                });
            }
            let mut parsed = Document::new();
            parsed.insert("_id", generated.clone());
            for (k, v) in stored.parse().clone() {
                parsed.insert(k, v);
            }
            *stored = crate::raw::StoredDoc::from_wire_parse(with_id, parsed);
            id = Some(generated);
        }
        let id = id.unwrap_or(Bson::Null);
        // mongod never stores an array `_id` (probed 9.0.9:
        // the insert fails, per document, with code 53).
        if matches!(id, Bson::Array(_)) {
            return Err(super::idguard::array_id().into());
        }
        let key = IdKey::of(&id);
        // A unique index rejects a second document with the same key, and
        // the rejection IS the index insert (mongod's model): the write
        // phase extracts the record's keys once and asks the index whether
        // it already holds them, so no key is extracted twice and no key is
        // copied into a per-batch set.
        // The collection validator and the depth limits apply per document,
        // off the bytes.
        Self::check_write_doc_raw(
            state,
            stored.as_bytes(),
            stored.depth(),
            insert_index,
            bypass_document_validation,
        )?;
        // A geospatial index refuses a document it cannot key, and the
        // refusal is PER DOCUMENT: the earlier documents of the batch stay
        // written (probed 9.0.9).
        if !geo_specs.is_empty() {
            if let Some(doc) = crate::raw::materialize_document(stored.as_bytes()) {
                Self::check_geo_write(geo_specs, &doc, &id, false, None)?;
            }
        }
        // A hashed index cannot key array values: mongod fails the whole
        // ordered write (16766), while an unordered batch inserts the
        // document but leaves the hashed entry out (probed on 9.0.9). The
        // hashed specs are the same for every document of the batch, so
        // they are read off the specifications once.
        for &spec in hashed_specs {
            if let Err((code, message)) =
                crate::collection::index_paths_checked_raw(spec, stored.as_bytes())
            {
                if ordered {
                    return Err(EngineError::QueryPlan { code, message });
                }
                break;
            }
        }
        Ok((key, id, bytes))
    }

    /// mongod's write gate over stored bytes, the insert-only twin of
    /// [`Self::check_write_doc`]: the depth limits read off a byte walk, the
    /// validator answered by the byte matcher.
    fn check_write_doc_raw(
        state: &CollectionState,
        bytes: &[u8],
        depth: Option<u16>,
        insert_index: usize,
        bypass_document_validation: bool,
    ) -> Result<(), EngineError> {
        // The depth: the validator observed it when the record came from
        // the validating constructor, and the fast validator's ceiling
        // (100 levels) is below both limits, so such a record cannot
        // break them and is never walked. A record from a constructor
        // that did not validate is walked, and only when its size says
        // it could break a limit: a record of `len` bytes nests no
        // deeper than `len / 5` levels (every container level costs its
        // own length prefix and terminator). The error and its path are
        // unchanged.
        let depth = match depth {
            Some(depth) => depth as usize,
            None => {
                if crate::raw::depth_bound(bytes.len()) > crate::document::MAX_USER_DOC_DEPTH {
                    crate::raw::max_depth(bytes)
                } else {
                    0
                }
            }
        };
        if depth > crate::document::MAX_INSERT_DOC_DEPTH {
            // mongod names the violating element from its byte walk, the
            // path never costs a parse (serde's deserializer recursion
            // cannot carry a legal-depth record on a default stack).
            let path =
                crate::raw::depth_violation_raw(bytes, crate::document::MAX_INSERT_DOC_DEPTH)
                    .unwrap_or_default();
            return Err(EngineError::BsonDepthInsert {
                index: insert_index,
                path,
            });
        }
        if depth > crate::document::MAX_USER_DOC_DEPTH {
            return Err(EngineError::BsonDepthUserStorage);
        }
        if bypass_document_validation {
            return Ok(());
        }
        let opts = &state.options;
        if opts.effective_validation_level() == crate::collection::ValidationLevel::Off {
            return Ok(());
        }
        let Some(v) = &opts.validator else {
            return Ok(());
        };
        if crate::document::matches_raw(bytes, v) {
            return Ok(());
        }
        if opts.effective_validation_action() == crate::collection::ValidationAction::Warn {
            return Ok(());
        }
        Err(Self::document_validation_error(
            state,
            Some(bytes),
            None,
            None,
        ))
    }

    /// mongod's validation failure for a document held as bytes: the
    /// report is built only here, the verdict above stays the boolean
    /// byte matcher, so the hot path never pays for the report.
    fn document_validation_error(
        state: &CollectionState,
        bytes: Option<&[u8]>,
        doc: Option<&Document>,
        plan_executor: Option<&'static str>,
    ) -> EngineError {
        let doc = match (doc, bytes) {
            (Some(d), _) => d.clone(),
            (None, Some(bytes)) => match crate::raw::materialize_document(bytes) {
                Some(d) => d,
                None => {
                    return EngineError::DocumentValidation {
                        err_info: None,
                        plan_executor,
                    }
                }
            },
            (None, None) => {
                return EngineError::DocumentValidation {
                    err_info: None,
                    plan_executor,
                }
            }
        };
        let validator = state.options.validator.as_ref();
        let details = match validator.and_then(|v| v.get("$jsonSchema")) {
            Some(Bson::Document(schema)) => {
                crate::json_schema::failure_report(schema, &Bson::Document(doc.clone()))
            }
            _ => crate::json_schema::match_failure_report(
                validator.unwrap_or(&Document::new()),
                &doc,
            ),
        };
        let mut info = Document::new();
        if let Some(id) = doc.get("_id") {
            info.insert("failingDocumentId", id.clone());
        }
        info.insert("details", details);
        EngineError::DocumentValidation {
            err_info: Some(info),
            plan_executor,
        }
    }

    /// mongod's write gate: a view namespace rejects writes with 166 and the
    /// view catalog rejects writes with 73 (both probed on 9.0.9). A SEALED
    /// database — a template — rejects writes too, with 13 (Unauthorized).
    ///
    /// It is also where the durable log's health is checked: a write the log
    /// cannot record would be lost by a restart, so it is refused instead of
    /// acknowledged. With no log attached the check is one `Option` test.
    pub(crate) fn check_writable(&self, db_name: &str, coll_name: &str) -> Result<(), EngineError> {
        self.check_sealed(db_name)?;
        if coll_name == crate::views::VIEW_CATALOG {
            return Err(EngineError::QueryPlan {
                code: 73,
                message: format!("cannot write to {}.{}", db_name, coll_name),
            });
        }
        if self.is_view(db_name, coll_name) {
            return Err(Self::view_write_error(db_name, coll_name));
        }
        self.check_log(db_name)
    }

    /// mongod's duplicate-`_id` error (probed 9.0.9): the same shape as any
    /// other unique-index violation, the collection, the `_id_` index, the
    /// offending key, with the STORED document's `_id` as the key value
    /// (inserting 1.0 against a stored 1 prints `{ _id: 1 }`).
    fn duplicate_id_error(db_name: &str, coll_name: &str, stored_id: Bson) -> EngineError {
        let key_value = doc! { "_id": stored_id };
        EngineError::DuplicateKeyIndex {
            collection: format!("{db_name}.{coll_name}"),
            index: "_id_".to_string(),
            key: crate::collection::render_dup_key(&key_value),
            key_pattern: Box::new(doc! { "_id": 1_i32 }),
            key_value: Box::new(key_value),
        }
    }

    /// mongod's write-time document checks, shared by every write path:
    /// the BSON user-storage depth limit and the collection validator
    /// (validationLevel `moderate` exempts updates of documents that were
    /// already invalid; validationAction `warn` accepts).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_write_doc(
        state: &CollectionState,
        original: &Document,
        updated: &Document,
        is_update: bool,
        insert_index: usize,
        server_built: bool,
        bypass_document_validation: bool,
    ) -> Result<(), EngineError> {
        // mongod has two nesting limits (probed 9.0.9). A document carried
        // in an insert command parses only up to depth 199, deeper fails
        // the WHOLE command with code 15 and nothing is written. Every
        // stored document (insert, upsert, update result) must also stay
        // within the user-storage limit of 180, deeper fails per document
        // in writeErrors. Documents mongod builds itself (upserts) skip the
        // parse check, so only the storage limit applies to them.
        let depth = crate::document::bson_depth_doc(updated);
        if !is_update && !server_built && depth > crate::document::MAX_INSERT_DOC_DEPTH {
            let path = crate::document::bson_depth_violation(
                updated,
                crate::document::MAX_INSERT_DOC_DEPTH,
            )
            .unwrap_or_default();
            return Err(EngineError::BsonDepthInsert {
                index: insert_index,
                path,
            });
        }
        if depth > crate::document::MAX_USER_DOC_DEPTH {
            return Err(if is_update {
                EngineError::BsonDepth(crate::document::MAX_USER_DOC_DEPTH)
            } else {
                EngineError::BsonDepthUserStorage
            });
        }
        // `bypassDocumentValidation` skips the validator, nothing else: the
        // depth limits above still ran.
        if bypass_document_validation {
            return Ok(());
        }
        let opts = &state.options;
        if opts.effective_validation_level() == crate::collection::ValidationLevel::Off {
            return Ok(());
        }
        let Some(v) = &opts.validator else {
            return Ok(());
        };
        if crate::document::matches(updated, v) {
            return Ok(());
        }
        if opts.effective_validation_action() == crate::collection::ValidationAction::Warn {
            return Ok(());
        }
        // validationLevel moderate exempts ONLY updates of documents that
        // were already invalid, inserts always validate.
        if is_update
            && opts.effective_validation_level() == crate::collection::ValidationLevel::Moderate
            && !crate::document::matches(original, v)
        {
            return Ok(());
        }
        Err(Self::document_validation_error(
            state,
            None,
            Some(updated),
            // mongod names the plan executor on the update path (probed
            // 9.0.9): "Plan executor error during update :: caused by ::".
            is_update.then_some("update"),
        ))
    }

    /// Reject a write that would violate a unique index.
    ///
    /// `exclude` is the encoded `_id` of the document being rewritten (an
    /// update re-indexes the same document, which must not conflict with
    /// itself); `None` for a fresh insert.
    pub(super) fn check_unique(
        state: &CollectionState,
        db_name: &str,
        coll_name: &str,
        doc: &Document,
        exclude: Option<&Bson>,
    ) -> Result<(), EngineError> {
        let specs: Vec<crate::collection::IndexSpec> = state
            .index_specs
            .values()
            .filter(|s| s.enforces_unique())
            .cloned()
            .collect();
        Self::check_unique_with(state, db_name, coll_name, doc, exclude, &specs)
    }

    /// The unique-index check against the statement's unique specs. A
    /// statement reads the catalogue once: it cannot change while the
    /// statement holds the collection.
    fn check_unique_with(
        state: &CollectionState,
        db_name: &str,
        coll_name: &str,
        doc: &Document,
        exclude: Option<&Bson>,
        specs: &[crate::collection::IndexSpec],
    ) -> Result<(), EngineError> {
        for spec in specs {
            let exclude_rid = exclude.and_then(|id| state.id_index.get(&IdKey::of(id)).copied());
            if let Some(dup) = state.unique_conflict(spec, doc, exclude_rid) {
                return Err(EngineError::DuplicateKeyIndex {
                    collection: format!("{}.{}", db_name, coll_name),
                    index: spec.name.clone(),
                    key: crate::collection::render_dup_key(&dup),
                    key_pattern: Box::new(crate::collection::spec_key_pattern(&spec.fields)),
                    key_value: Box::new(dup.clone()),
                });
            }
        }
        Ok(())
    }

    /// The unique-index check over the stored bytes: the same check
    /// [`Self::check_unique_with`] makes, with the key paths read off the
    /// record's bytes. `exclude_rid` is the record being rewritten, it
    /// must not conflict with itself.
    pub(super) fn check_unique_raw_with(
        state: &CollectionState,
        db_name: &str,
        coll_name: &str,
        bytes: &[u8],
        exclude_rid: Option<u64>,
        specs: &[crate::collection::IndexSpec],
    ) -> Result<(), EngineError> {
        for spec in specs {
            if let Some(dup) = state.unique_conflict_raw(spec, bytes, exclude_rid) {
                return Err(EngineError::DuplicateKeyIndex {
                    collection: format!("{db_name}.{coll_name}"),
                    index: spec.name.clone(),
                    key: crate::collection::render_dup_key(&dup),
                    key_pattern: Box::new(crate::collection::spec_key_pattern(&spec.fields)),
                    key_value: Box::new(dup),
                });
            }
        }
        Ok(())
    }

    /// mongod's write gate over stored bytes, the UPDATE twin of
    /// [`Self::check_write_doc_raw`]: the user-storage depth limit off a
    /// byte walk, the validator answered by the byte matcher, and the
    /// `validationLevel: moderate` exemption, which compares the ORIGINAL
    /// record against the validator, answered off the original's bytes.
    /// An update result is never subject to the parse-side insert limit.
    pub(super) fn check_write_doc_raw_update(
        state: &CollectionState,
        original: &[u8],
        updated: &[u8],
        bypass_document_validation: bool,
    ) -> Result<(), EngineError> {
        // The same bound as the insert path: a record that cannot nest
        // past the limit is never walked.
        if crate::raw::depth_bound(updated.len()) > crate::document::MAX_USER_DOC_DEPTH {
            let depth = crate::raw::max_depth(updated);
            if depth > crate::document::MAX_USER_DOC_DEPTH {
                return Err(EngineError::BsonDepth(crate::document::MAX_USER_DOC_DEPTH));
            }
        }
        if bypass_document_validation {
            return Ok(());
        }
        let opts = &state.options;
        if opts.effective_validation_level() == crate::collection::ValidationLevel::Off {
            return Ok(());
        }
        let Some(v) = &opts.validator else {
            return Ok(());
        };
        if crate::document::matches_raw(updated, v) {
            return Ok(());
        }
        if opts.effective_validation_action() == crate::collection::ValidationAction::Warn {
            return Ok(());
        }
        // validationLevel moderate exempts ONLY updates of documents that
        // were already invalid, inserts always validate.
        if opts.effective_validation_level() == crate::collection::ValidationLevel::Moderate
            && !crate::document::matches_raw(original, v)
        {
            return Ok(());
        }
        Err(Self::document_validation_error(
            state,
            Some(updated),
            None,
            // The update path names the plan executor (probed 9.0.9).
            Some("update"),
        ))
    }

    fn insert_documents_checked(
        &self,
        db_name: &str,
        coll_name: &str,
        docs: Vec<Document>,
    ) -> Result<usize, EngineError> {
        self.check_writable(db_name, coll_name)?;
        if docs.is_empty() {
            return Ok(0);
        }
        if docs.len() > 100_000 {
            return Err(EngineError::BatchTooLarge { got: docs.len() });
        }
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        let mut prepared: Vec<(IdKey, Document, bool, u64)> = Vec::with_capacity(docs.len());
        for mut doc in docs {
            ensure_doc_size_as(&doc, |_| EngineError::DocTooLargeUpsert)?;
            let generated = !doc.contains_key("_id");
            let id = ensure_id(&mut doc);
            // mongod never stores an array `_id`.
            if matches!(id, Bson::Array(_)) {
                return Err(super::idguard::array_id().into());
            }
            let key = IdKey::of(&id);
            // The record's own length: the memory ceiling below and the stored
            // batch both need it, and it costs one walk of the document.
            let bytes = crate::collection::doc_bytes(&doc);
            prepared.push((key, doc, generated, bytes));
        }
        // Memory ceilings. Every insert path goes through this, including the
        // wire's `insert_documents_reporting`, which previously enforced none
        // of them — an operator's `--mem-limit-db` / `--mem-limit-runtime` /
        // `--rss-limit-mb` silently did nothing for ordinary wire inserts.
        let add: usize = prepared
            .iter()
            .map(|(_, _, _, bytes)| *bytes as usize + 64)
            .sum();
        self.check_insert_memory(db_name, coll_name, add)?;
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        // mongod's all-rejected batch leaves no collection behind: checks run
        // against an immutable view; the live state is mutated in place only
        // when the whole batch passes. The view is SCOPED so it is gone when
        // the mutation starts, `im` mutates its chunks IN PLACE when the
        // state is uniquely owned, and every extra holder forces
        // copy-on-write on each chunk the write touches (measured 130µs ->
        // 4µs per insert at 500k docs).
        let (created_now, batch, batch_keys) = {
            let existing = db.get_collection(coll_name);
            let created_now = existing.is_none();
            let empty_state = CollectionState::new();
            let view: &CollectionState = existing.as_deref().unwrap_or(&empty_state);
            let unique_specs: Vec<crate::collection::IndexSpec> = view
                .index_specs
                .values()
                .filter(|s| s.enforces_unique())
                .cloned()
                .collect();
            // The geospatial indexes, in catalog order (the same order
            // mongod checks them in).
            let geo_specs: Vec<super::geowrite::GeoSpec> = Self::geo_specs(view);
            let mut batch = Vec::with_capacity(prepared.len());
            let mut batch_ids: std::collections::HashSet<IdKey> = std::collections::HashSet::new();
            // The collated `_id_` index checks the same batch: two values the
            // collection's collation folds together are one key even when
            // their bytes differ.
            let mut batch_collated_ids: std::collections::HashSet<IdKey> =
                std::collections::HashSet::new();
            // Keys already claimed inside this batch, ONE SET PER UNIQUE
            // INDEX (the set's position is the spec's): a key is a path's
            // byte components and the set owns it, so a batch never builds
            // a string or a path copy per key.
            let mut batch_unique_keys: Vec<std::collections::HashSet<Vec<Vec<u8>>>> = unique_specs
                .iter()
                .map(|_| std::collections::HashSet::new())
                .collect();
            for (key, doc, _generated, bytes) in prepared {
                // Duplicate detection covers the collection and the batch
                // itself, so a batch is all-or-nothing. A collated collection
                // checks the collator's equality too: the stored document the
                // key names is read for the error's payload either way.
                let collated_key = view.default_collation.as_ref().and_then(|c| {
                    if matches!(doc.get("_id"), Some(Bson::String(_)))
                        || view.id_index_collated.is_some()
                    {
                        doc.get("_id")
                            .map(|id| IdKey::of_collated(id, Some(c.as_ref())))
                    } else {
                        None
                    }
                });
                let existing_rid = view.id_index.get(&key).copied().or_else(|| {
                    collated_key.as_ref().and_then(|ck| {
                        view.id_index_collated
                            .as_ref()
                            .and_then(|map| map.get(ck).copied())
                    })
                });
                let batch_duplicate = !batch_ids.insert(key.clone())
                    || collated_key
                        .as_ref()
                        .is_some_and(|ck| !batch_collated_ids.insert(ck.clone()));
                if batch_duplicate || existing_rid.is_some() {
                    // The stored document's `_id` is what mongod prints.
                    let stored_id = existing_rid
                        .and_then(|rid| view.documents.get(&rid))
                        .and_then(|d| d.id_element())
                        .and_then(|e| e.to_bson())
                        .or_else(|| doc.get("_id").cloned())
                        .unwrap_or(Bson::Null);
                    return Err(Self::duplicate_id_error(db_name, coll_name, stored_id));
                }
                // A unique index rejects a second document with the same key,
                // including a second document inside this same batch. The
                // key paths are extracted ONCE per index: they answer both
                // the collection's own entries and the batch's keys.
                for (spec_index, spec) in unique_specs.iter().enumerate() {
                    let paths = crate::collection::index_paths(spec, &doc);
                    // The collection's own entries: the same lookup
                    // `unique_conflict` makes, on the paths already
                    // extracted.
                    let mut dup: Option<Document> = None;
                    if let Some(paths) = &paths {
                        if let Some(entry) = view.indexes.get(&spec.name) {
                            for path in paths {
                                if !entry.ids_at_path(path).is_empty() {
                                    dup = Some(crate::collection::dup_key_document(spec, &doc));
                                    break;
                                }
                            }
                        }
                    }
                    // The keys this batch already claimed.
                    let batch_keys = &mut batch_unique_keys[spec_index];
                    if dup.is_none() {
                        if let Some(paths) = &paths {
                            for path in paths {
                                if batch_keys.contains(path) {
                                    dup = Some(crate::collection::dup_key_document(spec, &doc));
                                    break;
                                }
                            }
                        }
                    }
                    if let Some(dup) = dup {
                        if let Some(paths) = paths {
                            for path in paths {
                                batch_keys.insert(path);
                            }
                        }
                        return Err(EngineError::DuplicateKeyIndex {
                            collection: format!("{}.{}", db_name, coll_name),
                            index: spec.name.clone(),
                            key: crate::collection::render_dup_key(&dup),
                            key_pattern: Box::new(crate::collection::spec_key_pattern(
                                &spec.fields,
                            )),
                            key_value: Box::new(dup.clone()),
                        });
                    }
                    if let Some(paths) = paths {
                        for path in paths {
                            batch_keys.insert(path);
                        }
                    }
                }
                let id = doc.get("_id").cloned().unwrap_or(Bson::Null);
                Self::check_write_doc(view, &doc, &doc, false, 0, true, false)?;
                // A geospatial index refuses a document it cannot key.
                if !geo_specs.is_empty() {
                    Self::check_geo_write(&geo_specs, &doc, &id, false, None)?;
                }
                let dk = IdKey::of(&id);
                let stored = crate::raw::StoredDoc::from_document(doc)
                    .ok_or(EngineError::DocTooLargeUpsert)?;
                batch.push((dk, id, stored, bytes));
            }
            let batch_keys: Vec<IdKey> = batch.iter().map(|(k, ..)| k.clone()).collect();
            (created_now, batch, batch_keys)
            // `existing` and the view drop here: the state is uniquely owned
            // again before the mutation below.
        };
        let is_new = db.get_collection(coll_name).is_none();
        let new_state = db.ensure_collection_mut(coll_name);
        self.attach_log(new_state, db_name, coll_name);
        if is_new {
            self.record_catalog(db_name, coll_name, new_state)?;
        }
        let count = new_state.insert_prepared_batch(batch);
        // Capped enforcement is synchronous: the collection must never exceed
        // its size/count cap between writes (unlike TTL's eventual janitor).
        let _evicted = new_state.enforce_capped();
        let images = new_state.options.change_stream_pre_and_post_images;
        // Watch emit while per-DB write lock is held (per-DB ordering).
        let uuid = new_state.uuid.clone();
        if created_now {
            self.push_implicit_create(db_name, coll_name, &uuid);
        }
        // The stored documents answer the events through their Arcs, no
        // deep clone of a document on the write path. The namespace and the
        // collection uuid are built once for the batch.
        let ns = std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name));
        let uuid = std::sync::Arc::<str>::from(uuid.as_str());
        for dk in &batch_keys {
            let Some(doc) = new_state
                .id_index
                .get(dk)
                .and_then(|rid| new_state.documents.get(rid))
                .cloned()
            else {
                continue;
            };
            let post = if images { Some(Arc::clone(&doc)) } else { None };
            let key = crate::watch::DocumentKey::Id(
                doc.id_element()
                    .and_then(|e| e.to_bson())
                    .unwrap_or(Bson::Null),
            );
            let _ = self.watch.push(
                "insert",
                &ns,
                Some(std::sync::Arc::clone(&uuid)),
                Some(doc),
                key,
                None,
                None,
                post,
            );
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    fn stored(docs: Vec<Document>) -> Vec<crate::raw::StoredDoc> {
        docs.into_iter()
            .filter_map(crate::raw::StoredDoc::from_document)
            .collect()
    }

    /// A document nested `levels` deep: every level is a document under
    /// the field "a", so the record nests `levels + 2` container levels.
    fn nested(levels: usize) -> Document {
        let mut inner = Document::new();
        for _ in 0..levels {
            inner.insert("a", inner.clone());
        }
        let mut doc = Document::new();
        doc.insert("a", inner);
        doc
    }

    /// A unique index on "email", the way mongod names it.
    fn unique_email(engine: &Engine, coll: &str) {
        engine
            .create_index_with_raw_spec(
                "t",
                coll,
                &doc! { "email": 1_i32 },
                None,
                None,
                None,
                true,
                false,
                None,
                None,
                None,
                None,
            )
            .expect("create unique index");
    }

    #[test]
    fn a_unique_index_rejects_a_duplicate_inside_the_same_batch() {
        let engine = Engine::new();
        unique_email(&engine, "c");
        let outcome = engine
            .insert_documents_reporting(
                "t",
                "c",
                stored(vec![
                    doc! { "_id": 1_i32, "email": "a@x.io" },
                    doc! { "_id": 2_i32, "email": "b@x.io" },
                    doc! { "_id": 3_i32, "email": "a@x.io" },
                ]),
                true,
            )
            .expect("batch");
        // The ordered batch stops at the duplicate: the two documents
        // before it are written, the one after it is never attempted.
        assert_eq!(outcome.inserted, 2, "{outcome:?}");
        assert_eq!(outcome.errors.len(), 1, "{outcome:?}");
        assert_eq!(outcome.errors[0].0, 2, "{outcome:?}");
        match &outcome.errors[0].1 {
            EngineError::DuplicateKeyIndex {
                collection,
                index,
                key,
                key_pattern,
                key_value,
            } => {
                assert_eq!(collection, "t.c");
                assert_eq!(index, "email_1");
                assert_eq!(key, r#"{ email: "a@x.io" }"#);
                assert_eq!(**key_pattern, doc! { "email": 1_i32 });
                assert_eq!(**key_value, doc! { "email": "a@x.io" });
            }
            other => panic!("expected a duplicate-key error, got {other:?}"),
        }
    }

    #[test]
    fn a_unique_index_rejects_a_duplicate_of_a_stored_document() {
        let engine = Engine::new();
        unique_email(&engine, "c");
        engine
            .insert_documents_reporting(
                "t",
                "c",
                stored(vec![doc! { "_id": 1_i32, "email": "a@x.io" }]),
                true,
            )
            .expect("first insert");
        let outcome = engine
            .insert_documents_reporting(
                "t",
                "c",
                stored(vec![doc! { "_id": 2_i32, "email": "a@x.io" }]),
                true,
            )
            .expect("second insert");
        assert_eq!(outcome.inserted, 0, "{outcome:?}");
        assert_eq!(outcome.errors.len(), 1, "{outcome:?}");
        match &outcome.errors[0].1 {
            EngineError::DuplicateKeyIndex { index, key, .. } => {
                assert_eq!(index, "email_1");
                assert_eq!(key, r#"{ email: "a@x.io" }"#);
            }
            other => panic!("expected a duplicate-key error, got {other:?}"),
        }
    }

    #[test]
    fn a_document_nested_past_the_parse_limit_fails_the_whole_command() {
        let engine = Engine::new();
        let err = engine
            .insert_documents_reporting("t", "c", stored(vec![nested(250)]), true)
            .expect_err("a document past the parse limit fails the command");
        assert!(
            matches!(err, EngineError::BsonDepthInsert { index: 0, .. }),
            "expected the parse-limit error, got {err:?}"
        );
    }

    #[test]
    fn a_document_nested_past_the_storage_limit_fails_the_document() {
        let engine = Engine::new();
        let outcome = engine
            .insert_documents_reporting("t", "c", stored(vec![nested(190)]), true)
            .expect("the command succeeds");
        // The storage limit fails the DOCUMENT, not the command.
        assert_eq!(outcome.inserted, 0, "{outcome:?}");
        assert_eq!(outcome.errors.len(), 1, "{outcome:?}");
        assert!(
            matches!(outcome.errors[0].1, EngineError::BsonDepthUserStorage),
            "expected the storage-limit error, got {:?}",
            outcome.errors[0].1
        );
    }

    #[test]
    fn a_document_inside_the_limits_is_written() {
        let engine = Engine::new();
        let outcome = engine
            .insert_documents_reporting(
                "t",
                "c",
                stored(vec![doc! { "_id": 1_i32, "v": "a" }, nested(150)]),
                true,
            )
            .expect("batch");
        assert_eq!(outcome.inserted, 2, "{outcome:?}");
        assert!(outcome.errors.is_empty(), "{outcome:?}");
    }
}
