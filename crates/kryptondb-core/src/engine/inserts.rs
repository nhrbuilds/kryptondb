//! Document insert and replacement operations.

use super::*;

impl Engine {
    pub fn insert_documents(
        &self,
        db_name: &str,
        coll_name: &str,
        docs: Vec<Document>,
    ) -> Result<usize, EngineError> {
        self.insert_documents_checked(db_name, coll_name, docs)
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
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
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
            let unique_specs: Vec<crate::collection::IndexSpec> = view
                .index_specs
                .values()
                .filter(|s| s.unique)
                .cloned()
                .collect();
            let mut outcome = InsertOutcome::default();
            let mut whole_command_error: Option<EngineError> = None;
            let mut batch_unique_keys: std::collections::HashSet<(String, Vec<Vec<u8>>)> =
                std::collections::HashSet::new();
            let mut accepted: Vec<(usize, IdKey, Bson, crate::raw::StoredDoc, u64)> = Vec::new();
            for (index, mut stored) in docs.into_iter().enumerate() {
                match self.prepare_stored(
                    view,
                    &mut stored,
                    db_name,
                    coll_name,
                    &unique_specs,
                    &mut batch_unique_keys,
                    ordered,
                    index,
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
                self.record_catalog(db_name, coll_name, new_state);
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
            // STORED document's `_id` as the key value (probed 8.3.9:
            // inserting 1.0 against a stored 1 prints `{ _id: 1 }`).
            for (batch_index, existing_rid) in conflicts {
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
            None => Ok(outcome),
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
        db_name: &str,
        coll_name: &str,
        unique_specs: &[crate::collection::IndexSpec],
        batch_unique_keys: &mut std::collections::HashSet<(String, Vec<Vec<u8>>)>,
        ordered: bool,
        insert_index: usize,
    ) -> Result<(IdKey, Bson, u64), EngineError> {
        let bytes = stored.wire_len() as u64;
        if bytes > MAX_DOCUMENT_BYTES as u64 {
            return Err(EngineError::DocTooLargeInsert { size: bytes });
        }
        // mongod's FTSSpec reads a text index's language override on EVERY
        // document (probed 15c), the same check, off the bytes.
        for spec in state.index_specs.values() {
            let Some(text) = &spec.text else {
                continue;
            };
            let Some(field) = &text.language_override else {
                continue;
            };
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
        // A record without `_id` takes a generated ObjectId, prepended,
        // mongod's stored field order. The bytes were accepted at the
        // boundary already and the generated element is a plain ObjectId,
        // so the shape takes no second validation: a legal depth past the
        // fast decoder's parse ceiling still stores, its parsed image (the
        // same record with `_id` in front) riding in pre-computed, the
        // same contract `from_wire_parse` serves at the wire.
        if stored.id_element().is_none() {
            let id = Bson::ObjectId(crate::document::fast_object_id());
            let with_id = crate::raw::prepend_id(stored.as_bytes(), &id)
                .ok_or(EngineError::DocTooLargeUpsert)?;
            if with_id.len() > MAX_DOCUMENT_BYTES {
                return Err(EngineError::DocTooLargeInsert {
                    size: with_id.len() as u64,
                });
            }
            let mut parsed = Document::new();
            parsed.insert("_id", id);
            for (k, v) in stored.parse().clone() {
                parsed.insert(k, v);
            }
            *stored = crate::raw::StoredDoc::from_wire_parse(with_id, parsed);
        }
        // The `_id` is read ONCE: mongod decodes the record into its slots
        // once and every use of the `_id` reads that slot. kryptondb walked the
        // record's bytes twice, once for the `_id` value and once more
        // inside `id_key_of_stored`, which decoded the same element a
        // second time to build the key.
        let id = stored
            .id_element()
            .and_then(|e| e.to_bson())
            .unwrap_or(Bson::Null);
        let key = IdKey::of(&id);
        // A unique index rejects a second document with the same key,
        // including a second document inside this same batch. Key
        // extraction reads the record's bytes; the conflict document is
        // only built on the error path.
        for spec in unique_specs {
            let stored_bytes = stored.as_bytes();
            let paths = crate::collection::index_paths_raw(spec, stored_bytes);
            let mut dup = state.unique_conflict_raw(spec, stored_bytes, None);
            if dup.is_none() {
                if let Some(paths) = &paths {
                    for path in paths {
                        if batch_unique_keys.contains(&(spec.name.clone(), path.clone())) {
                            dup = Some(crate::collection::dup_key_document(spec, stored.parse()));
                            break;
                        }
                    }
                }
            }
            if let Some(dup) = dup {
                if let Some(paths) = paths {
                    for path in paths {
                        batch_unique_keys.insert((spec.name.clone(), path));
                    }
                }
                return Err(EngineError::DuplicateKeyIndex {
                    collection: format!("{db_name}.{coll_name}"),
                    index: spec.name.clone(),
                    key: crate::collection::render_dup_key(&dup),
                    key_pattern: Box::new(crate::collection::spec_key_pattern(&spec.fields)),
                    key_value: Box::new(dup.clone()),
                });
            }
            if let Some(paths) = paths {
                for path in paths {
                    batch_unique_keys.insert((spec.name.clone(), path));
                }
            }
        }
        // The collection validator and the depth limits apply per document,
        // off the bytes.
        Self::check_write_doc_raw(state, stored.as_bytes(), insert_index)?;
        // A hashed index cannot key array values: mongod fails the whole
        // ordered write (16766), while an unordered batch inserts the
        // document but leaves the hashed entry out (probed on 8.3.9).
        for spec in state.index_specs.values() {
            if spec.hashed_field.is_some() {
                if let Err((code, message)) =
                    crate::collection::index_paths_checked_raw(spec, stored.as_bytes())
                {
                    if ordered {
                        return Err(EngineError::QueryPlan { code, message });
                    }
                    break;
                }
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
        insert_index: usize,
    ) -> Result<(), EngineError> {
        let depth = crate::raw::max_depth(bytes);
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
        let opts = &state.options;
        if opts.validation_level == crate::collection::ValidationLevel::Off {
            return Ok(());
        }
        let Some(v) = &opts.validator else {
            return Ok(());
        };
        if crate::document::matches_raw(bytes, v) {
            return Ok(());
        }
        if opts.validation_action == crate::collection::ValidationAction::Warn {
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
    /// view catalog rejects writes with 73 (both probed on 8.3.9).
    pub(crate) fn check_writable(&self, db_name: &str, coll_name: &str) -> Result<(), EngineError> {
        if coll_name == crate::views::VIEW_CATALOG {
            return Err(EngineError::QueryPlan {
                code: 73,
                message: format!("cannot write to {}.{}", db_name, coll_name),
            });
        }
        if self.is_view(db_name, coll_name) {
            return Err(Self::view_write_error(db_name, coll_name));
        }
        Ok(())
    }

    /// mongod's duplicate-`_id` error (probed 8.3.9): the same shape as any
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
    pub(super) fn check_write_doc(
        state: &CollectionState,
        original: &Document,
        updated: &Document,
        is_update: bool,
        insert_index: usize,
        server_built: bool,
    ) -> Result<(), EngineError> {
        // mongod has two nesting limits (probed 8.3.9). A document carried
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
        let opts = &state.options;
        if opts.validation_level == crate::collection::ValidationLevel::Off {
            return Ok(());
        }
        let Some(v) = &opts.validator else {
            return Ok(());
        };
        if crate::document::matches(updated, v) {
            return Ok(());
        }
        if opts.validation_action == crate::collection::ValidationAction::Warn {
            return Ok(());
        }
        // validationLevel moderate exempts ONLY updates of documents that
        // were already invalid, inserts always validate.
        if is_update
            && opts.validation_level == crate::collection::ValidationLevel::Moderate
            && !crate::document::matches(original, v)
        {
            return Ok(());
        }
        Err(Self::document_validation_error(
            state,
            None,
            Some(updated),
            // mongod names the plan executor on the update path (probed
            // 8.3.9): "Plan executor error during update :: caused by ::".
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
            .filter(|s| s.unique)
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
    ) -> Result<(), EngineError> {
        let depth = crate::raw::max_depth(updated);
        if depth > crate::document::MAX_USER_DOC_DEPTH {
            return Err(EngineError::BsonDepth(crate::document::MAX_USER_DOC_DEPTH));
        }
        let opts = &state.options;
        if opts.validation_level == crate::collection::ValidationLevel::Off {
            return Ok(());
        }
        let Some(v) = &opts.validator else {
            return Ok(());
        };
        if crate::document::matches_raw(updated, v) {
            return Ok(());
        }
        if opts.validation_action == crate::collection::ValidationAction::Warn {
            return Ok(());
        }
        // validationLevel moderate exempts ONLY updates of documents that
        // were already invalid, inserts always validate.
        if opts.validation_level == crate::collection::ValidationLevel::Moderate
            && !crate::document::matches_raw(original, v)
        {
            return Ok(());
        }
        Err(Self::document_validation_error(
            state,
            Some(updated),
            None,
            // The update path names the plan executor (probed 8.3.9).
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
        let mut prepared: Vec<(IdKey, Document, bool)> = Vec::with_capacity(docs.len());
        for mut doc in docs {
            ensure_doc_size_as(&doc, |_| EngineError::DocTooLargeUpsert)?;
            let generated = !doc.contains_key("_id");
            let id = ensure_id(&mut doc);
            let key = IdKey::of(&id);
            prepared.push((key, doc, generated));
        }
        // Hard RSS backstop: real RSS ceiling, checked with a ~75% watermark
        // so estimator slack cannot false-trip.
        if self.rss_limit > 0 {
            let add = prepared
                .iter()
                .map(|(_, d, _)| Self::estimate_docs_bytes(std::slice::from_ref(d)))
                .sum::<usize>();
            let rss = Self::rss_bytes();
            let watermark = self.rss_limit * 3 / 4;
            if rss > 0 && rss.saturating_add(add) > watermark {
                return Err(EngineError::OutOfMemory(format!(
                    "RSS limit exceeded ({} + {} > {} @75% watermark of {})",
                    rss, add, watermark, self.rss_limit
                )));
            }
        }
        // Memory cap pre-check: fail with an error instead of letting the
        // kernel OOM-kill the process.
        let has_db_override = !self.db_limits.read().is_empty();
        if self.mem_limit_db > 0 || self.mem_limit_runtime > 0 || has_db_override {
            // Per-collection hard cap: estimated collection size beyond this is
            // rejected as a soft in-process guard.
            let cur_coll = self
                .get_handle(db_name)
                .and_then(|h| {
                    h.read()
                        .get_collection(coll_name)
                        .map(|c| c.estimated_bytes())
                })
                .unwrap_or(0);
            let add = prepared
                .iter()
                .map(|(_, d, _)| Self::estimate_docs_bytes(std::slice::from_ref(d)))
                .sum::<usize>();
            if cur_coll + add > 100_000_000 {
                // 100MB hard ceiling per collection unless capped collection enforces lower FIFO cap.
                let capped_lower = self
                    .get_handle(db_name)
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
                        cur_coll, add
                    )));
                }
            }

            let add = prepared
                .iter()
                .map(|(_, d, _)| Self::estimate_docs_bytes(std::slice::from_ref(d)))
                .sum::<usize>();
            let cur_db = self.estimate_db_bytes(db_name);
            let db_limit = self.db_memory_limit(db_name);
            if db_limit > 0 && cur_db + add > db_limit {
                return Err(EngineError::OutOfMemory(format!(
                    "database {} memory limit exceeded ({} + {} > {})",
                    db_name, cur_db, add, db_limit
                )));
            }
            if self.mem_limit_runtime > 0 {
                let cur_rt = self.estimate_runtime_bytes();
                if cur_rt + add > self.mem_limit_runtime {
                    return Err(EngineError::OutOfMemory(format!(
                        "runtime memory limit exceeded ({} + {} > {})",
                        cur_rt, add, self.mem_limit_runtime
                    )));
                }
            }
        }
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
                .filter(|s| s.unique)
                .cloned()
                .collect();
            let mut batch = Vec::with_capacity(prepared.len());
            let mut batch_ids: std::collections::HashSet<IdKey> = std::collections::HashSet::new();
            // Keys already claimed inside this batch, per unique index.
            let mut batch_unique_keys: std::collections::HashSet<(String, Vec<Vec<u8>>)> =
                std::collections::HashSet::new();
            for (key, doc, _generated) in prepared {
                // Duplicate detection covers the collection and the batch
                // itself, so a batch is all-or-nothing.
                if !batch_ids.insert(key.clone()) || view.id_index.contains_key(&key) {
                    // The stored document's `_id` is what mongod prints.
                    let stored_id = view
                        .id_index
                        .get(&key)
                        .and_then(|rid| view.documents.get(rid))
                        .and_then(|d| d.id_element())
                        .and_then(|e| e.to_bson())
                        .or_else(|| doc.get("_id").cloned())
                        .unwrap_or(Bson::Null);
                    return Err(Self::duplicate_id_error(db_name, coll_name, stored_id));
                }
                // A unique index rejects a second document with the same key,
                // including a second document inside this same batch.
                for spec in &unique_specs {
                    let mut dup = view.unique_conflict(spec, &doc, None);
                    if dup.is_none() {
                        if let Some(paths) = crate::collection::index_paths(spec, &doc) {
                            for path in &paths {
                                if batch_unique_keys.contains(&(spec.name.clone(), path.clone())) {
                                    dup = Some(crate::collection::dup_key_document(spec, &doc));
                                    break;
                                }
                            }
                        }
                    }
                    if let Some(dup) = dup {
                        if let Some(paths) = crate::collection::index_paths(spec, &doc) {
                            for path in paths {
                                batch_unique_keys.insert((spec.name.clone(), path));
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
                    if let Some(paths) = crate::collection::index_paths(spec, &doc) {
                        for path in paths {
                            batch_unique_keys.insert((spec.name.clone(), path));
                        }
                    }
                }
                let id = doc.get("_id").cloned().unwrap_or(Bson::Null);
                Self::check_write_doc(view, &doc, &doc, false, 0, true)?;
                let bytes = crate::collection::doc_bytes(&doc);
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
            self.record_catalog(db_name, coll_name, new_state);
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
