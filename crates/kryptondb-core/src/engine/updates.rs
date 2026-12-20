//! Document updates, deletes, and find-and-modify operations.

use super::*;

impl Engine {
    pub fn update_documents(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: &Document,
        multi: bool,
        upsert: bool,
    ) -> Result<(usize, usize), EngineError> {
        let (matched, modified, upserted) = self.update_documents_with_pipeline_sorted(
            db_name,
            coll_name,
            filter,
            update,
            None,
            multi,
            upsert,
            &Document::new(),
            None,
            None,
            false,
        )?;
        // Preserve the historical engine contract where an inserted upsert
        // counted as one modified document; the wire handler uses the explicit
        // upserted id below to report MongoDB's n/nModified split.
        Ok((matched, modified + if upserted.is_some() { 1 } else { 0 }))
    }

    /// Update documents and report the `_id` created by an upsert, if any.
    /// `(matched, modified, upserted_id)` follows wire-command semantics: an
    /// inserted upsert has `matched == 0`, `modified == 0`, and a Some(id).
    /// `collation` makes the per-document filter match locale-aware (the
    /// positional `$` resolution and arrayFilters stay simple, like mongod
    /// v1 parity for this engine).
    pub fn update_documents_reporting_upsert(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: &Document,
        multi: bool,
        upsert: bool,
        array_filters: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<(usize, usize, Option<Bson>), EngineError> {
        self.update_documents_with_pipeline(
            db_name,
            coll_name,
            filter,
            update,
            None,
            multi,
            upsert,
            array_filters,
            collation,
        )
    }

    /// [`Self::update_documents_with_pipeline_sorted`] with mongod's
    /// `bypassDocumentValidation`: the collection's validator does not apply
    /// to the documents this statement writes.
    #[allow(clippy::too_many_arguments)]
    pub fn update_documents_bypassing_validation(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: &Document,
        pipeline: Option<&[Document]>,
        multi: bool,
        upsert: bool,
        array_filters: &Document,
        collation: Option<&Arc<MongodCollator>>,
        sort: Option<&Document>,
        bypass_document_validation: bool,
    ) -> Result<(usize, usize, Option<Bson>), EngineError> {
        self.update_documents_with_pipeline_sorted(
            db_name,
            coll_name,
            filter,
            update,
            pipeline,
            multi,
            upsert,
            array_filters,
            collation,
            sort,
            bypass_document_validation,
        )
    }

    /// Update with either an update document or an update pipeline.
    ///
    /// mongod accepts `u: [stages]`; the pipeline runs per matched document
    /// (and over the synthesized upsert document).
    #[allow(clippy::too_many_arguments)]
    pub fn update_documents_with_pipeline(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: &Document,
        pipeline: Option<&[Document]>,
        multi: bool,
        upsert: bool,
        array_filters: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<(usize, usize, Option<Bson>), EngineError> {
        self.update_documents_with_pipeline_sorted(
            db_name,
            coll_name,
            filter,
            update,
            pipeline,
            multi,
            upsert,
            array_filters,
            collation,
            None,
            false,
        )
    }

    /// `update_documents_with_pipeline` with mongod 8.0's update `sort`:
    /// the first matching document in sort order is the one updated.
    #[allow(clippy::too_many_arguments)]
    pub fn update_documents_with_pipeline_sorted(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: &Document,
        pipeline: Option<&[Document]>,
        multi: bool,
        upsert: bool,
        array_filters: &Document,
        collation: Option<&Arc<MongodCollator>>,
        sort: Option<&Document>,
        bypass_document_validation: bool,
    ) -> Result<(usize, usize, Option<Bson>), EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        self.check_writable(db_name, coll_name)?;
        validate_filter(filter).map_err(EngineError::InvalidQuery)?;
        if pipeline.is_none() {
            validate_update(update)?;
        }
        if let Some(spec) = self.timeseries_options(db_name, coll_name) {
            return self.update_timeseries(
                db_name, coll_name, &spec, filter, update, pipeline, multi, upsert, collation,
            );
        }
        // mongod runs a direct bucket update through bucket validation, which
        // rejects it (probed 14b: 121 "Plan executor error during update").
        // Bucket mutation happens through the time-series write paths only.
        if crate::timeseries::is_buckets_coll(coll_name) {
            return Err(EngineError::QueryPlan {
                code: 121,
                message: "Plan executor error during update :: caused by :: BadValue: direct bucket updates are rejected by bucket validation".into(),
            });
        }
        // Upsert onto a missing DB must create it (mirrors insert semantics).
        if self.get_handle(db_name).is_none() {
            if upsert {
                let id = match pipeline {
                    Some(stages) => {
                        self.insert_upsert_with_pipeline(db_name, coll_name, filter, stages)?
                    }
                    None => self.insert_upsert(db_name, coll_name, filter, update)?,
                };
                return Ok((0, 0, Some(id)));
            }
            // mongod answers a plain write to a database that was never
            // created with a zero-count success; it never creates it.
            return Ok((0, 0, None));
        }
        let handle = self
            .get_handle(db_name)
            .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
        let mut db = handle.write();
        let old_coll = match db.get_collection(coll_name) {
            Some(c) => c,
            None => {
                drop(db);
                if upsert {
                    let id = match pipeline {
                        Some(stages) => {
                            self.insert_upsert_with_pipeline(db_name, coll_name, filter, stages)?
                        }
                        None => self.insert_upsert(db_name, coll_name, filter, update)?,
                    };
                    return Ok((0, 0, Some(id)));
                }
                // Same for a collection that was never created: mongod
                // answers a zero-count success and creates nothing.
                return Ok((0, 0, None));
            }
        };
        let coll = collation.map(|c| c.as_ref());
        // One collation normalization per query, not per document. Positional
        // `$` resolution below keeps the caller's original filter.
        let normalized;
        let match_filter = match (filter, coll) {
            (_, Some(_)) => {
                normalized = crate::collection::collated_filter_form(filter);
                &normalized
            }
            _ => filter,
        };
        // Updates must not need a full scan. `_id` equality rides the implicit
        // primary key; anything else uses the same index candidates as find.
        // The candidate set is whatever the filter matches, NOT trimmed to one
        // here: a multi update writes every match and a single-document update
        // trims the set once, after every lane has produced it (below), so no
        // lane can hand a multi-match filter more writes than it may make.
        // Candidates are RECORD
        // IDS: the store is rid-keyed, so matching borrows each record
        // instead of cloning every candidate document, mongod's update
        // executor plans RecordIds the same way.
        // The `_id` equality shortcut rides the index only when the index
        // answers the collation; otherwise (`None` below) the general lanes
        // take over, and a `_id` string under another collation is found by
        // the scan instead of being silently missed.
        let id_hit: Option<Option<u64>> = match id_equality(filter) {
            Some(id) => old_coll.id_lookup(id, collation),
            None => None,
        };
        let mut matching_rids: Vec<u64> = match id_hit {
            Some(Some(rid)) => old_coll
                .documents
                .get(&rid)
                .is_some_and(|doc| filter_matches_bytes(doc.as_bytes(), match_filter, coll))
                .then_some(rid)
                .into_iter()
                .collect(),
            Some(None) => Vec::new(),
            None if sort.is_none() => {
                match old_coll
                    .candidate_keys(match_filter, collation)
                    .filter(|k| multi || k.len() == 1)
                {
                    Some(keys) => keys
                        .into_iter()
                        .filter(|rid| {
                            old_coll.documents.get(rid).is_some_and(|doc| {
                                filter_matches_bytes(doc.as_bytes(), match_filter, coll)
                            })
                        })
                        .collect(),
                    None => old_coll
                        .documents
                        .iter()
                        .filter(|(_, doc)| filter_matches_bytes(doc.as_bytes(), match_filter, coll))
                        .map(|(rid, _)| *rid)
                        .collect(),
                }
            }
            None => {
                // A sorted update orders by document (the rare path): sort the
                // matching documents, then read each winner's record id, only
                // the first for a single-document update.
                let mut candidates: Vec<Document> = old_coll
                    .documents
                    .values()
                    .map(|d| d.parse().clone())
                    .filter(|doc| filter_matches(doc, match_filter, coll))
                    .collect();
                candidates = crate::collection::apply_sort_public(candidates, sort);
                let rids: Vec<u64> = candidates
                    .iter()
                    .filter_map(|d| d.get("_id"))
                    .filter_map(|id| old_coll.id_index.get(&IdKey::of(id)).copied())
                    .collect();
                if multi {
                    rids
                } else {
                    rids.into_iter().take(1).collect()
                }
            }
        };
        // A single-document update writes exactly one record, whichever lane
        // produced the candidates. The sorted lane below already trims its
        // own list; the primary-key and index/scan lanes can each produce a
        // set of ANY size (a filter with no sort is not a unique lookup), so
        // the single-document rule is applied here, once, to the record ids
        // the statement decided to write. `n` then reports the one document
        // the write touched, mongod's `updateOne` contract.
        if !multi {
            matching_rids.truncate(1);
        }
        // An `$expr` runtime error is mongod's error, not a non-match:
        // the statement must fail with it, not update nothing.
        if let Some((code, message)) = crate::document::take_expr_error() {
            drop(db);
            return Err(EngineError::QueryPlan { code, message });
        }
        let matched = matching_rids.len();
        if matched == 0 {
            drop(db);
            if upsert {
                let id = match pipeline {
                    Some(stages) => {
                        self.insert_upsert_with_pipeline(db_name, coll_name, filter, stages)?
                    }
                    None => self.insert_upsert(db_name, coll_name, filter, update)?,
                };
                return Ok((0, 0, Some(id)));
            }
            return Ok((0, 0, None));
        }
        // Mongod's write path: the statement computes and validates every
        // updated document FIRST (a quota failure applies nothing), then
        // applies them to the live collection in place, no clone-and-swap,
        // so no replaced forest is ever freed on the write path.
        //
        // Phase A: compute every updated document and validate the sizes and
        // the memory growth, against the pre-statement view. The old record
        // is borrowed, cloned ONCE to apply the update, and its Arc rides
        // into phase B for the change-stream pre-image.
        //
        // A record the byte lane can patch is NOT parsed at all: mongod's
        // mutable BSON rewrites the one element that changed and copies the
        // rest of the record verbatim.
        let mut planned: Vec<(u64, std::sync::Arc<crate::raw::StoredDoc>, Planned)> = Vec::new();
        let mut growth: i64 = 0;
        // The writes that touch the `_id`, collected ONCE: the list does
        // not depend on the document, and the statement checks it for
        // every document it touches.
        let id_writes = idguard::writes(update);
        // Whether the update reads the positional operator at all: the
        // matched-element map is built per document only when it does.
        let needs_positional = update_uses_positional(update);
        for rid in matching_rids {
            let Some(existing) = old_coll.documents.get(&rid) else {
                continue;
            };
            // The byte patch: the record's bytes with the changed element
            // rewritten. It applies to a plain operator update on top-level
            // fields, everything else is the parsed path's.
            if pipeline.is_none() {
                if let Some(patched) = patch_record(existing.as_bytes(), update) {
                    let size = patched.len() as u64;
                    if size > MAX_DOCUMENT_BYTES as u64 {
                        return Err(EngineError::DocTooLargeUpdate);
                    }
                    growth += size as i64 - existing.wire_len() as i64;
                    planned.push((
                        rid,
                        std::sync::Arc::clone(existing),
                        Planned::Patched(patched),
                    ));
                    continue;
                }
            }
            // The record is parsed ONCE: the update runs on a copy of it,
            // and the result is compared with it (mongod counts a write
            // that changed nothing as no modification).
            let original_doc = existing.parse();
            let mut updated = original_doc.clone();
            // A pipeline update is never a replacement: the stages run
            // over the existing document.
            let is_replacement = pipeline.is_none() && !update.keys().any(|k| k.starts_with('$'));
            let changed = if is_replacement {
                // The `_id` a replacement stores, and mongod's refusal
                // of a replacement that carries another key (probed
                // 9.0.9: a replacement whose `_id` is a long
                // 1 over a stored int 1 is accepted and stores the long).
                let new_id = idguard::check_replacement(original_doc.get("_id"), update)?;
                updated = update.clone();
                match new_id {
                    Some(id) => {
                        updated.insert("_id", id);
                    }
                    None => {
                        ensure_id(&mut updated);
                    }
                }
                !crate::document::documents_equal_ordered(original_doc, &updated)
            } else {
                match pipeline {
                    Some(stages) => {
                        apply_update_pipeline(&mut updated, Some(original_doc), stages)?
                    }
                    None => {
                        // A path that cannot traverse the `_id` is
                        // refused before the write runs (mongod, code 28).
                        idguard::check_id_paths(&original_doc, &id_writes)?;
                        // The positional element is resolved only when the
                        // update reads it.
                        let matched_idx = if needs_positional {
                            crate::document::first_matched_indices(original_doc, filter)
                        } else {
                            std::collections::HashMap::new()
                        };
                        apply_update_doc(
                            &mut updated,
                            Some(original_doc),
                            update,
                            &matched_idx,
                            array_filters,
                        )
                        .map_err(EngineError::from)?;
                        // A write that changed the `_id` is refused
                        // (mongod, code 66).
                        idguard::check_id_unchanged(&original_doc, &updated, &id_writes)?;
                        !crate::document::documents_equal_ordered(original_doc, &updated)
                    }
                }
            };
            // The document's size is measured once: mongod measures the
            // record it is about to store, not the tree it came from.
            let size = crate::collection::doc_bytes(&updated);
            if size > MAX_DOCUMENT_BYTES as u64 {
                return Err(EngineError::DocTooLargeUpdate);
            }
            growth += size as i64 - existing.wire_len() as i64;
            // The stored record carries its `_id` FIRST, mongod's record
            // layout (probed 9.0.9: a record written as
            // `{z, _id, a}` is stored as `{_id, z, a}`). The COMPARISON
            // above used the record as it was written (mongod compares the
            // replacement as submitted against the stored record), so the
            // canonical form is applied here, after the comparison.
            let updated = crate::document::id_first(updated);
            planned.push((
                rid,
                std::sync::Arc::clone(existing),
                Planned::Parsed(updated, changed),
            ));
        }
        let pre_bytes = old_coll.estimated_bytes();
        // `old_coll` drops here: the live state must be uniquely owned when
        // phase B mutates it, or every chunk the statement touches pays
        // copy-on-write (measured 130µs -> 4µs per insert at 500k docs).
        drop(old_coll);
        // Charged against what this database added beyond its fork base, so a
        // branch of a large template is not rejected for the template's size.
        let growth = growth.max(0) as usize;
        let projected_own = self.own_enforced_bytes_locked(
            db_name,
            &db,
            Some((coll_name, pre_bytes.saturating_add(growth))),
            0,
        );
        self.check_db_memory(db_name, projected_own)?;
        self.check_runtime_memory(growth)?;
        // Phase B: apply to the live collection, re-checking each document
        // against the CURRENT state (prior updates of this statement are
        // visible, exactly like the sequential apply mongod runs). The
        // checks passed in phase A against identical inputs, so a failure
        // here is the mongod partial-apply case only. Each record is
        // REPLACED at its record id, the `_id` is immutable, so `id_index`
        // never moves. The same Arc that lands in the store rides into the
        // change-stream post-image: zero extra clones.
        let new_state = db.collection_mut(coll_name).expect("collection exists");
        self.attach_log(new_state, db_name, coll_name);
        // The statement's index specs are read once: they cannot change
        // while the statement holds the collection, and mongod's update
        // executor plans its index work once for the whole statement.
        let specs: Vec<crate::collection::IndexSpec> =
            new_state.index_specs.values().cloned().collect();
        // The geospatial indexes, in catalog order: mongod checks them in
        // that order and the first refusal is the one it reports.
        let geo_specs: Vec<super::geowrite::GeoSpec> = Self::geo_specs(new_state);
        // The `_id` is immutable, so an update never re-keys the `_id` index:
        // the record keeps the key it was stored under. The key is computed
        // only when an index needs it, a text index's postings are keyed by
        // the record's `_id`, and the `_id` VALUE only when a unique index
        // needs to exclude the record from its own conflict check.
        let needs_dk = specs.iter().any(|s| s.text.is_some());
        let unique_specs: Vec<crate::collection::IndexSpec> = specs
            .iter()
            .filter(|s| s.enforces_unique())
            .cloned()
            .collect();
        let mut modified = 0usize;
        let mut events: Vec<(
            std::sync::Arc<crate::raw::StoredDoc>,
            std::sync::Arc<crate::raw::StoredDoc>,
        )> = Vec::new();
        for (rid, existing, planned) in planned {
            // A write that leaves the document exactly as it was is not a
            // modification: mongod counts no modification and writes no
            // record (probed 9.0.9: a $set of the value the field
            // already holds answers nModified 0, and the record keeps the
            // fields it had).
            let changed = match &planned {
                Planned::Patched(bytes) => bytes.as_slice() != existing.as_bytes(),
                Planned::Parsed(_, changed) => *changed,
            };
            if !changed {
                continue;
            }
            // The record is encoded FIRST: the write checks read the bytes
            // the store is about to hold, mongod validates the record it
            // stores, not the tree it came from. A patched record already
            // has its bytes; a parsed one is encoded here.
            let stored = match planned {
                Planned::Patched(bytes) => crate::raw::StoredDoc::from_patched_bytes(bytes)
                    .ok_or(EngineError::DocTooLargeUpdate)?,
                Planned::Parsed(updated, _) => crate::raw::StoredDoc::from_document(updated)
                    .ok_or(EngineError::DocTooLargeUpdate)?,
            };
            let post = std::sync::Arc::new(stored);
            Self::check_write_doc_raw_update(
                new_state,
                existing.as_bytes(),
                post.as_bytes(),
                bypass_document_validation,
            )?;
            // The record being rewritten is excluded from its own conflict
            // check, the record id says which one it is, so the `_id` does
            // not have to be decoded for it.
            Self::check_unique_raw_with(
                new_state,
                db_name,
                coll_name,
                post.as_bytes(),
                if unique_specs.is_empty() {
                    None
                } else {
                    Some(rid)
                },
                &unique_specs,
            )?;
            // A geospatial index refuses a document it cannot key, and
            // mongod names the plan executor that ran the update (probed
            // 9.0.9). The unique conflict comes first: mongod checks the
            // key before it re-keys the index (probed 9.0.9: 11000 wins
            // over 510).
            if !geo_specs.is_empty() {
                if let Some(doc) = crate::raw::materialize_document(post.as_bytes()) {
                    let id = doc.get("_id").cloned().unwrap_or(Bson::Null);
                    Self::check_geo_write(&geo_specs, &doc, &id, false, Some("update"))?;
                }
            }
            let dk = if needs_dk {
                crate::document::id_key(
                    &existing
                        .id_element()
                        .and_then(|e| e.to_bson())
                        .unwrap_or(Bson::Null),
                )
            } else {
                Vec::new()
            };
            // The stored record's own length, exact, and no second walk of
            // the tree.
            let bytes = post.as_bytes().len() as u64;
            new_state.store_arc_at_rid(rid, &dk, std::sync::Arc::clone(&post), bytes, &specs);
            events.push((existing, post));
            if changed {
                modified += 1;
            }
        }
        let images = new_state.options.change_stream_pre_and_post_images;
        let update_uuid = new_state.uuid.clone();
        for (before, after) in events {
            self.emit_update(db_name, coll_name, &before, &after, images, &update_uuid);
        }
        // The replaced records are in the store; the log has to have them
        // too, or a restart brings back the old documents.
        self.check_log(db_name)?;
        Ok((matched, modified, None))
    }

    /// Build, id-stamp, and insert the document created by an upsert. The id is
    /// returned so the wire reply can include MongoDB's `upserted` entry.
    fn insert_upsert(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: &Document,
    ) -> Result<Bson, EngineError> {
        let mut new_doc = upsert_document(filter, update)?;
        ensure_id(&mut new_doc);
        let id = new_doc.get("_id").cloned().unwrap_or(Bson::Null);
        // mongod runs an upsert through the update executor, so a geo
        // refusal names that executor (probed 9.0.9).
        self.check_geo_write_executor(db_name, coll_name, &new_doc, &id, "update")?;
        self.insert_documents(db_name, coll_name, vec![new_doc])?;
        Ok(id)
    }

    /// The upsert of a pipeline update: the document is synthesized from the
    /// filter's equality fields, then the pipeline runs over it.
    fn insert_upsert_with_pipeline(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        stages: &[Document],
    ) -> Result<Bson, EngineError> {
        let mut new_doc = upsert_base_document(filter);
        let _ = apply_update_pipeline(&mut new_doc, None, stages)?;
        ensure_id(&mut new_doc);
        let id = new_doc.get("_id").cloned().unwrap_or(Bson::Null);
        // mongod runs an upsert through the update executor, so a geo
        // refusal names that executor (probed 9.0.9).
        self.check_geo_write_executor(db_name, coll_name, &new_doc, &id, "update")?;
        self.insert_documents(db_name, coll_name, vec![new_doc])?;
        Ok(id)
    }

    pub fn delete_documents(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        limit: Option<i64>,
    ) -> Result<usize, EngineError> {
        self.delete_documents_collated(db_name, coll_name, filter, limit, None)
    }

    /// [`Engine::delete_documents`] with a query collation: the per-document
    /// filter match is locale-aware when one applies.
    pub fn delete_documents_collated(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<usize, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        self.check_writable(db_name, coll_name)?;
        validate_filter(filter).map_err(EngineError::InvalidQuery)?;
        // mongod's delete limit is 0 (all matches) or 1 (one document). A
        // value outside that set is refused, never read as "all": the wire
        // handler already refuses it per statement, and the engine refuses
        // it too so no caller can turn `{limit: 2}` into a mass delete.
        if let Some(l) = limit {
            if l != 0 && l != 1 {
                return Err(EngineError::UpdateRejected {
                    code: 9,
                    message: format!("delete limit must be 0 or 1, got {l}"),
                });
            }
        }
        if let Some(spec) = self.timeseries_options(db_name, coll_name) {
            return self.delete_timeseries(db_name, coll_name, &spec, filter, limit, collation);
        }
        // mongod answers a plain delete against a database or collection
        // that was never created with n: 0, creating nothing.
        let Some(handle) = self.get_handle(db_name) else {
            return Ok(0);
        };
        let mut db = handle.write();
        let Some(old_coll) = db.get_collection(coll_name) else {
            return Ok(0);
        };
        let lim = limit.unwrap_or(0);
        // The victims are planned as RECORD IDS, mongod's delete executor
        // plans the addresses it will free, not the keys it would have to
        // look up again.
        let mut to_delete: Vec<u64> = Vec::new();
        let coll = collation.map(|c| c.as_ref());
        // One collation normalization per query, not per document.
        let normalized;
        let match_filter = match (filter, coll) {
            (_, Some(_)) => {
                normalized = crate::collection::collated_filter_form(filter);
                &normalized
            }
            _ => filter,
        };
        // `_id` equality rides the implicit primary key; otherwise index
        // candidates (see the update path). delete_one takes only a unique
        // candidate set; delete_many has no observable order.
        let id_hit: Option<Option<u64>> = match id_equality(filter) {
            Some(id) => old_coll.id_lookup(id, collation),
            None => None,
        };
        let mut general = false;
        match id_hit {
            Some(Some(rid)) => {
                if let Some(doc) = old_coll.documents.get(&rid) {
                    if filter_matches_bytes(doc.as_bytes(), match_filter, coll) {
                        to_delete.push(rid);
                    }
                }
            }
            Some(None) => {}
            // No `_id` equality, or one the index cannot answer under this
            // collation: the general lanes find it.
            None => general = true,
        }
        if general {
            let indexed = old_coll.candidate_keys(match_filter, collation);
            match indexed.filter(|k| lim != 1 || k.len() == 1) {
                Some(keys) => {
                    for key in keys {
                        if let Some(doc) = old_coll.documents.get(&key) {
                            if filter_matches_bytes(doc.as_bytes(), match_filter, coll) {
                                to_delete.push(key);
                                if lim == 1 {
                                    break;
                                }
                            }
                        }
                    }
                }
                None => {
                    for (rid, doc) in old_coll.documents.iter() {
                        if filter_matches_bytes(doc.as_bytes(), match_filter, coll) {
                            to_delete.push(*rid);
                            if lim == 1 {
                                break;
                            }
                        }
                    }
                }
            }
        }
        // An `$expr` runtime error is mongod's error, not a non-match:
        // the statement must fail with it, not delete nothing.
        if let Some((code, message)) = crate::document::take_expr_error() {
            drop(old_coll);
            return Err(EngineError::QueryPlan { code, message });
        }
        let n = to_delete.len();
        if n == 0 {
            return Ok(0);
        }
        // Mongod deletes in place once the victim set is planned, no error
        // paths remain, so the live collection mutates directly. `old_coll`
        // drops first: the state must be uniquely owned at mutation time or
        // every touched chunk pays copy-on-write.
        drop(old_coll);
        let new_state = db.collection_mut(coll_name).expect("collection exists");
        self.attach_log(new_state, db_name, coll_name);
        // The statement's index catalogue is read once: it cannot change
        // while the statement holds the collection.
        let specs: Vec<crate::collection::IndexSpec> =
            new_state.index_specs.values().cloned().collect();
        let mut deleted: Vec<std::sync::Arc<crate::raw::StoredDoc>> = Vec::new();
        for rid in &to_delete {
            if let Some(stored) = new_state.documents.get(rid) {
                deleted.push(std::sync::Arc::clone(stored));
            }
            new_state.remove_by_rid_with(*rid, &specs);
        }
        let images = new_state.options.change_stream_pre_and_post_images;
        let delete_uuid = std::sync::Arc::<str>::from(new_state.uuid.as_str());
        let ns = std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name));
        for d in deleted {
            let _ = self.watch.push(
                "delete",
                &ns,
                Some(std::sync::Arc::clone(&delete_uuid)),
                None,
                crate::watch::DocumentKey::Id(
                    d.id_element()
                        .and_then(|e| e.to_bson())
                        .unwrap_or(Bson::Null),
                ),
                None,
                if images { Some(d) } else { None },
                None,
            );
        }
        // The removals are in the store; the log has to have them too, or a
        // restart brings the documents back.
        self.check_log(db_name)?;
        Ok(n)
    }

    /// Atomic single-document find/update/delete/upsert (`findAndModify`).
    /// `value` is the pre-image unless `return_new`, matching MongoDB. The
    /// `collation` makes the filter match locale-aware when present.
    #[allow(clippy::too_many_arguments)]
    pub fn find_and_modify(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: Option<&Document>,
        remove: bool,
        sort: Option<&Document>,
        upsert: bool,
        return_new: bool,
        array_filters: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<(Option<Document>, bool, Option<Bson>), EngineError> {
        self.find_and_modify_with_pipeline(
            db_name,
            coll_name,
            filter,
            update,
            None,
            remove,
            sort,
            upsert,
            return_new,
            array_filters,
            collation,
            false,
        )
    }

    /// [`Engine::find_and_modify`] with an update pipeline.
    #[allow(clippy::too_many_arguments)]
    pub fn find_and_modify_with_pipeline(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: Option<&Document>,
        pipeline: Option<&[Document]>,
        remove: bool,
        sort: Option<&Document>,
        upsert: bool,
        return_new: bool,
        array_filters: &Document,
        collation: Option<&Arc<MongodCollator>>,
        bypass_document_validation: bool,
    ) -> Result<(Option<Document>, bool, Option<Bson>), EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        // A view namespace cannot take findAndModify (mongod 166), checked
        // before existence so a view in a missing/empty database still gets
        // 166, not CollectionNotFound.
        if self.is_view(db_name, coll_name) {
            return Err(Self::view_write_error(db_name, coll_name));
        }
        if self.timeseries_options(db_name, coll_name).is_some() {
            return Err(EngineError::QueryPlan {
                code: 72,
                message: "Cannot perform findAndModify on a time-series collection".into(),
            });
        }
        validate_filter(filter).map_err(EngineError::InvalidQuery)?;
        if let Some(u) = update {
            validate_update(u)?;
        }
        if let Some(s) = sort {
            validate_sort(s).map_err(EngineError::InvalidQuery)?;
        }
        let Some(handle) = self.get_handle(db_name) else {
            if upsert && !remove {
                let mut new_doc = match pipeline {
                    Some(stages) => {
                        let mut base = upsert_base_document(filter);
                        let _ = apply_update_pipeline(&mut base, None, stages)?;
                        base
                    }
                    None => upsert_document(filter, update.unwrap_or(&Document::new()))?,
                };
                ensure_id(&mut new_doc);
                let id = new_doc.get("_id").cloned();
                let value = if return_new {
                    Some(new_doc.clone())
                } else {
                    None
                };
                // mongod runs a findAndModify upsert through the
                // findAndModify executor, so a geo refusal names it
                // (probed 9.0.9).
                let id_value = id.clone().unwrap_or(Bson::Null);
                self.check_geo_write_executor(
                    db_name,
                    coll_name,
                    &new_doc,
                    &id_value,
                    "findAndModify",
                )?;
                self.insert_documents(db_name, coll_name, vec![new_doc])?;
                return Ok((value, false, id));
            }
            return Err(EngineError::DatabaseNotFound(db_name.to_string()));
        };
        let mut db = handle.write();
        let Some(old_coll) = db.get_collection(coll_name) else {
            drop(db);
            if upsert && !remove {
                let mut new_doc = match pipeline {
                    Some(stages) => {
                        let mut base = upsert_base_document(filter);
                        let _ = apply_update_pipeline(&mut base, None, stages)?;
                        base
                    }
                    None => upsert_document(filter, update.unwrap_or(&Document::new()))?,
                };
                ensure_id(&mut new_doc);
                let id = new_doc.get("_id").cloned();
                let value = if return_new {
                    Some(new_doc.clone())
                } else {
                    None
                };
                // mongod runs a findAndModify upsert through the
                // findAndModify executor, so a geo refusal names it
                // (probed 9.0.9).
                let id_value = id.clone().unwrap_or(Bson::Null);
                self.check_geo_write_executor(
                    db_name,
                    coll_name,
                    &new_doc,
                    &id_value,
                    "findAndModify",
                )?;
                self.insert_documents(db_name, coll_name, vec![new_doc])?;
                return Ok((value, false, id));
            }
            return Err(EngineError::CollectionNotFound(
                db_name.to_string(),
                coll_name.to_string(),
            ));
        };
        let candidates: Vec<Document> = {
            let coll = collation.map(|c| c.as_ref());
            // One collation normalization for the whole scan; the positional
            // `$` resolution below keeps the caller's original filter.
            let normalized;
            let match_filter = match (filter, coll) {
                (_, Some(_)) => {
                    normalized = crate::collection::collated_filter_form(filter);
                    &normalized
                }
                _ => filter,
            };
            old_coll
                .values()
                .filter(|d| filter_matches(d, match_filter, coll))
                .cloned()
                .collect()
        };
        // `{$natural: 1|-1}` orders by the insertion sequence, resolved
        // through the state's sequence map, like every find path.
        let natural = match sort {
            Some(s) if s.len() == 1 && s.contains_key("$natural") => Some(
                crate::collection::natural_dir_is_negative(s.get("$natural")),
            ),
            _ => None,
        };
        let candidates = match natural {
            Some(desc) => crate::collection::natural_order(&old_coll, candidates, desc),
            None => crate::collection::apply_sort_public(candidates, sort),
        };
        // findAndModify decides what to write from the documents it matched.
        if self.read_log.is_some() {
            let dks = candidates
                .iter()
                .map(|d| crate::document::id_key(d.get("_id").unwrap_or(&Bson::Null)));
            self.record_read_ids(db_name, coll_name, dks);
        }
        if let Some(target) = candidates.into_iter().next() {
            let old = target.clone();
            let pre_enforced = old_coll.total_enforced_bytes();
            // In-place mutation: every failure mode above precedes the insert
            // and the quota check moved before it, so the statement is still
            // atomic without a clone-and-swap. `old_coll` drops first so the
            // mutation happens on a uniquely-owned state (no copy-on-write).
            drop(old_coll);
            // The database total minus this collection, read before the mutable
            // borrow below: `new_state` borrows `db` for the rest of the block.
            let other_own_enforced = self.own_enforced_bytes_excluding(db_name, &db, coll_name);
            let new_state = db.collection_mut(coll_name).expect("collection exists");
            self.attach_log(new_state, db_name, coll_name);
            let id = old.get("_id").cloned().unwrap_or(Bson::Null);
            let old_stored = std::sync::Arc::new(
                crate::raw::StoredDoc::from_document(old.clone())
                    .ok_or(EngineError::DocTooLargeUpdate)?,
            );
            let mut value = Some(old.clone());
            if remove {
                new_state.remove(&id);
                let images = new_state.options.change_stream_pre_and_post_images;
                let _ = self.watch.push(
                    "delete",
                    &std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name)),
                    Some(std::sync::Arc::<str>::from(new_state.uuid.as_str())),
                    None,
                    crate::watch::DocumentKey::Id(id),
                    None,
                    if images { Some(old_stored) } else { None },
                    None,
                );
            } else if update.is_some() || pipeline.is_some() {
                let mut updated = old.clone();
                // mongod counts a write that changed nothing as no
                // modification (probed 9.0.9).
                let changed = match pipeline {
                    Some(stages) => apply_update_pipeline(&mut updated, Some(&old), stages)?,
                    None => {
                        let update = update.expect("update present when no pipeline");
                        let is_replacement = !update.keys().any(|k| k.starts_with('$'));
                        if is_replacement {
                            // The `_id` a replacement stores, and mongod's
                            // refusal of a replacement that carries another
                            // key.
                            let new_id = idguard::check_replacement(Some(&id), update)?;
                            updated = update.clone();
                            updated.insert("_id", new_id.unwrap_or_else(|| id.clone()));
                        } else {
                            // A path that cannot traverse the `_id` is
                            // refused before the write runs, and a write
                            // that changed the `_id` is refused after it
                            // ran (mongod, codes 28 and 66).
                            let id_writes = idguard::writes(update);
                            idguard::check_id_paths(&old, &id_writes)?;
                            let matched_idx = if update_uses_positional(update) {
                                crate::document::first_matched_indices(&old, filter)
                            } else {
                                std::collections::HashMap::new()
                            };
                            apply_update_doc(
                                &mut updated,
                                Some(&old),
                                update,
                                &matched_idx,
                                array_filters,
                            )
                            .map_err(EngineError::from)?;
                            idguard::check_id_unchanged(&old, &updated, &id_writes)?;
                        }
                        !crate::document::documents_equal_ordered(&old, &updated)
                    }
                };
                // The stored record carries its `_id` FIRST, mongod's record
                // layout (probed 9.0.9), and the reply carries
                // the record as it is stored. The COMPARISON above used the
                // record as it was written (mongod compares the replacement
                // as submitted against the stored record), so the canonical
                // form is applied here, after the comparison.
                let updated = crate::document::id_first(updated);
                ensure_doc_size_as(&updated, |_| EngineError::DocTooLargeUpdate)?;
                // The statement is atomic: check the quota growth before the
                // mutation lands (mongod frees nothing on the write path).
                // Charged against what this database added beyond its fork base.
                let growth = (crate::collection::doc_bytes(&updated) as i64
                    - crate::collection::doc_bytes(&old) as i64)
                    .max(0) as usize;
                let projected_own = other_own_enforced
                    + pre_enforced
                        .saturating_add(growth)
                        .saturating_sub(self.fork_enforced_base_of(db_name, coll_name));
                self.check_db_memory(db_name, projected_own)?;
                self.check_runtime_memory(growth)?;
                Self::check_write_doc(
                    &new_state,
                    &old,
                    &updated,
                    true,
                    0,
                    false,
                    bypass_document_validation,
                )?;
                Self::check_unique(&new_state, db_name, coll_name, &updated, Some(&id))?;
                // A geospatial index refuses a document it cannot key, and
                // mongod names the findAndModify plan executor (probed
                // 9.0.9).
                let geo_specs = Self::geo_specs(new_state);
                if !geo_specs.is_empty() {
                    Self::check_geo_write(&geo_specs, &updated, &id, false, Some("findAndModify"))?;
                }
                // A write that left the document as it was writes no record
                // and publishes no change event (mongod does the same).
                if changed {
                    let post = std::sync::Arc::new(
                        crate::raw::StoredDoc::from_document(updated.clone())
                            .ok_or(EngineError::DocTooLargeUpdate)?,
                    );
                    new_state.insert(id.clone(), updated.clone());
                    self.emit_update(
                        db_name,
                        coll_name,
                        &old_stored,
                        &post,
                        new_state.options.change_stream_pre_and_post_images,
                        &new_state.uuid,
                    );
                }
                if return_new {
                    value = Some(updated);
                }
            }
            return Ok((value, true, None));
        }
        drop(db);
        if upsert && !remove {
            let mut new_doc = match pipeline {
                Some(stages) => {
                    let mut base = upsert_base_document(filter);
                    let _ = apply_update_pipeline(&mut base, None, stages)?;
                    base
                }
                None => upsert_document(filter, update.unwrap_or(&Document::new()))?,
            };
            ensure_id(&mut new_doc);
            let id = new_doc.get("_id").cloned();
            let value = if return_new {
                Some(new_doc.clone())
            } else {
                None
            };
            // mongod runs a findAndModify upsert through the
            // findAndModify executor, so a geo refusal names it
            // (probed 9.0.9).
            let id_value = id.clone().unwrap_or(Bson::Null);
            self.check_geo_write_executor(
                db_name,
                coll_name,
                &new_doc,
                &id_value,
                "findAndModify",
            )?;
            self.insert_documents(db_name, coll_name, vec![new_doc])?;
            return Ok((value, false, id));
        }
        Ok((None, false, None))
    }

    /// The `create` event mongod publishes when a write implicitly creates a
    /// collection (`showExpandedEvents` streams only).
    pub(super) fn push_implicit_create(&self, db_name: &str, coll_name: &str, uuid: &str) {
        self.watch.push_expanded(
            "create",
            &std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name)),
            Some(std::sync::Arc::<str>::from(uuid)),
            Some(doc! {
                "idIndex": { "v": 2_i32, "key": { "_id": 1_i32 }, "name": "_id_" }
            }),
            None,
            Some("collection".to_string()),
        );
    }

    /// Emit an `update` change event.
    ///
    /// The writer records the change and nothing else: the document key
    /// comes off the record's own bytes, and the images ride the event as
    /// the Arcs the store holds. mongod's writer does the same, the
    /// change description (the dotted-path diff) is built by the change
    /// stream, when a reader asks for one, not by the write.
    fn emit_update(
        &self,
        db_name: &str,
        coll_name: &str,
        before: &std::sync::Arc<crate::raw::StoredDoc>,
        after: &std::sync::Arc<crate::raw::StoredDoc>,
        images: bool,
        collection_uuid: &str,
    ) {
        // Pre/post images ride the event when the collection records them,
        // the very Arcs the store holds, so an image costs a refcount.
        let (pre, post) = if images {
            (
                Some(std::sync::Arc::clone(before)),
                Some(std::sync::Arc::clone(after)),
            )
        } else {
            (None, None)
        };
        // The key is read off the record's bytes: the `_id` is where the
        // record already keeps it.
        let key = crate::watch::DocumentKey::Id(
            after
                .id_element()
                .and_then(|e| e.to_bson())
                .unwrap_or(Bson::Null),
        );
        // `full_document` stays unset here: the change-stream delivery layer
        // decides per the stream's fullDocument mode (mongod's default update
        // event carries no fullDocument).
        let _ = self.watch.push(
            "update",
            &std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name)),
            Some(std::sync::Arc::<str>::from(collection_uuid)),
            None,
            key,
            Some((std::sync::Arc::clone(before), std::sync::Arc::clone(after))),
            pre,
            post,
        );
    }

    // ---------------------------------------------------------------------
    // The replay
    //
    // The recovery puts the store back from the log. The record id is the
    // one the log holds, so the restored collection IS the collection,
    // the same records, in the same order, under the same ids.
    //
    // Nothing is logged here: the log is what is being replayed, and a
    // replay that wrote to the log would double every record.
    // ---------------------------------------------------------------------
}
