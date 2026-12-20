//! Collection record storage and document mutation.

use super::*;

impl CollectionState {
    pub fn new() -> Self {
        Self::default()
    }

    // ---------------------------------------------------------------------
    // The durable log
    //
    // The three helpers below are the ONLY place a write is recorded. Every
    // mutation of the record store funnels through one of them, so the log
    // is a mirror of the store: it can only ever contain writes the store
    // really performed. That is why each helper records AFTER the store
    // write, the store write cannot fail (the `_id` duplicate check runs
    // before it), so "recorded" always means "really happened".
    //
    // With no log attached, the disposable mode, and every transaction's
    // private engine, each helper is ONE branch and nothing else: no
    // allocation, no copy, no call. The in-memory write path stays
    // byte-identical to what it was before the durable mode existed.
    // ---------------------------------------------------------------------

    /// A record was written into the store under a new record id.
    ///
    /// The `_id` key rides along because the `_id` index maps that key to
    /// the record id, and a replay has to rebuild it.
    pub(crate) fn record_insert(&self, rid: u64, id_key: &[u8], bytes: &[u8]) {
        let Some(log) = &self.log else {
            return;
        };
        log.append(&crate::journal::JournalOp::Insert {
            rid,
            id_key: id_key.to_vec(),
            bytes: bytes.to_vec(),
        });
    }

    /// A record was replaced in place: the same record id, new bytes.
    ///
    /// The `_id` is immutable, so the `_id` index entry did not change and
    /// the key does not ride along.
    fn record_replace(&self, rid: u64, bytes: &[u8]) {
        let Some(log) = &self.log else {
            return;
        };
        log.append(&crate::journal::JournalOp::Replace {
            rid,
            bytes: bytes.to_vec(),
        });
    }

    /// A record was removed. The `_id` key rides along so the replay can
    /// drop the `_id` index entry too.
    fn record_delete(&self, rid: u64, id_key: &[u8]) {
        let Some(log) = &self.log else {
            return;
        };
        log.append(&crate::journal::JournalOp::Delete {
            rid,
            id_key: id_key.to_vec(),
        });
    }

    #[inline]
    fn note_txn_write(&self, dk: &IdKey) {
        if let Some(ws) = &self.txn_write_set {
            ws.lock().insert(dk.clone());
        }
    }

    #[inline]
    fn note_txn_write_bytes(&self, dk: &[u8]) {
        if let Some(ws) = &self.txn_write_set {
            ws.lock().insert(IdKey::from_bytes(dk));
        }
    }

    pub fn len(&self) -> usize {
        self.documents.len()
    }

    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    /// Exact live bytes for this collection. O(1).
    pub fn estimated_bytes(&self) -> usize {
        self.total_bytes as usize
    }

    // ---------------------------------------------------------------------
    // The replay
    //
    // The recovery puts the records back exactly where they were: the
    // record id the log holds is the record id the store uses, so a
    // restored collection is the same collection, not merely a collection
    // with the same documents in a different order.
    //
    // Only the record store and the `_id` index are maintained here. The
    // secondary indexes are rebuilt in bulk when the recovery is done (a
    // bulk load is far faster than indexing every document as it arrives),
    // and the log does not carry the catalog that would say which indexes
    // exist.
    // ---------------------------------------------------------------------

    /// Put a record into the store under the record id the log holds.
    pub(crate) fn replay_insert(&mut self, rid: u64, id_key: &[u8], stored: crate::raw::StoredDoc) {
        if !has_simple_tag(id_key) {
            // A fallback-encoded `_id`: byte ranges over the store stop
            // being entry-exact, so the flag is set the same way the
            // insert path sets it.
            self.id_keys_simple = false;
        }
        let bytes = stored.wire_len() as u64;
        if self
            .id_index
            .insert(IdKey::from_bytes(id_key), rid)
            .is_none()
        {
            self.index_bytes = self.index_bytes.saturating_add((id_key.len() + 8) as u64);
        }
        if let Some(old) = self.documents.insert(rid, Arc::new(stored)) {
            self.total_bytes = self.total_bytes.saturating_sub(old.wire_len() as u64);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        // The record ids are handed out in order, so the next one is
        // past the highest the log holds.
        self.next_rid = self.next_rid.max(rid);
    }

    /// Replace a record's bytes, at the record id the log holds.
    pub(crate) fn replay_replace(&mut self, rid: u64, stored: crate::raw::StoredDoc) {
        let bytes = stored.wire_len() as u64;
        if let Some(old) = self.documents.insert(rid, Arc::new(stored)) {
            self.total_bytes = self.total_bytes.saturating_sub(old.wire_len() as u64);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.next_rid = self.next_rid.max(rid);
    }

    /// Remove a record, at the record id and `_id` key the log holds.
    pub(crate) fn replay_delete(&mut self, rid: u64, id_key: &[u8]) {
        if let Some(old) = self.documents.remove(&rid) {
            self.total_bytes = self.total_bytes.saturating_sub(old.wire_len() as u64);
        }
        if self.id_index.remove(id_key).is_some() {
            self.index_bytes = self.index_bytes.saturating_sub((id_key.len() + 8) as u64);
        }
    }
    pub fn contains_id(&self, id: &Bson) -> bool {
        self.id_index.contains_key(&IdKey::of(id))
    }

    /// The text-term score map of one document for one text index: mongod's
    /// `score_field` over every indexed field value with the scoring options
    /// (case and diacritic insensitive, the document's language), summed per
    /// term. The same map `text::score` builds per query, here it is built
    /// once per write instead of per query per document.
    pub(crate) fn text_term_scores(
        tspec: &crate::text::TextIndexSpec,
        doc: &Document,
    ) -> std::collections::HashMap<String, f64> {
        let language = crate::text::document_language(doc, tspec);
        let scoring = crate::text::TextOptions {
            case_sensitive: false,
            diacritic_sensitive: false,
            language: None,
        };
        let mut scores: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
        for field in &tspec.fields {
            let weight = tspec.weight_for(field);
            for value in crate::text::field_values(doc, field) {
                for (term, contribution) in
                    crate::text::score_field(&value, &language, weight, scoring.clone())
                {
                    *scores.entry(term).or_insert(0.0) += contribution;
                }
            }
        }
        scores
    }

    /// Add one document's text postings under a text index.
    ///
    /// In-place mutation (`OrdMap::get_mut`), like `add_index_entry`, a
    /// cloned postings tree would pay copy-on-write on every chunk touched.
    pub(crate) fn add_text_postings(
        &mut self,
        name: &str,
        tspec: &crate::text::TextIndexSpec,
        dk: &[u8],
        doc: &Document,
    ) {
        let mut added: usize = 0;
        let posting_bytes = dk.len() + 16;
        match self.text_postings.get_mut(name) {
            Some(terms) => {
                for (term, score) in Self::text_term_scores(tspec, doc) {
                    match terms.get_mut(&term) {
                        Some(posting) => {
                            if posting.insert(dk.to_vec(), score).is_none() {
                                added += posting_bytes;
                            }
                        }
                        None => {
                            added += term.len() + 8 + posting_bytes;
                            let mut posting = OrdMap::new();
                            posting.insert(dk.to_vec(), score);
                            terms.insert(term, posting);
                        }
                    }
                }
            }
            None => {
                let mut terms = OrdMap::new();
                for (term, score) in Self::text_term_scores(tspec, doc) {
                    added += term.len() + 8 + posting_bytes;
                    let mut posting = OrdMap::new();
                    posting.insert(dk.to_vec(), score);
                    terms.insert(term, posting);
                }
                self.text_postings.insert(name.to_string(), terms);
            }
        }
        self.text_postings_bytes = self.text_postings_bytes.saturating_add(added as u64);
    }

    /// Remove one document's text postings from a text index (the OLD
    /// document's terms, its language at removal time).
    /// Remove one document's postings for the given terms, the diff path
    /// already computed the old scores, so no old-document read is needed.
    pub(crate) fn remove_text_posting_terms(
        &mut self,
        name: &str,
        terms: impl Iterator<Item = String>,
        dk: &[u8],
    ) {
        let Some(terms_map) = self.text_postings.get_mut(name) else {
            return;
        };
        let mut removed: usize = 0;
        let posting_bytes = dk.len() + 16;
        for term in terms {
            let empty = match terms_map.get_mut(&term) {
                Some(posting) => {
                    if posting.remove(dk).is_some() {
                        removed += posting_bytes;
                    }
                    posting.is_empty()
                }
                None => false,
            };
            if empty {
                removed += term.len() + 8;
                terms_map.remove(&term);
            }
        }
        self.text_postings_bytes = self.text_postings_bytes.saturating_sub(removed as u64);
    }

    /// Add a document to an index at the given path.
    ///
    /// Mutates the live tree in place (`OrdMap::get_mut`): cloning the tree
    /// first would share every chunk with the stored copy, and `insert_path`
    /// would pay copy-on-write on each chunk the path touches, measured
    /// ~36µs per document on batch inserts at 500k (mongod mutates its btree
    /// in place, touching only the affected pages).
    fn add_index_entry(&mut self, name: &str, path: &[Vec<u8>], rid: u64) {
        if self.indexes.contains_key(name) {
            let delta = self
                .indexes
                .get_mut(name)
                .map(|entry| entry.insert_path(path, rid))
                .unwrap_or(0);
            self.adjust_index_bytes(delta);
            return;
        }
        // A fresh index entry: the shape its spec dictates (an index exists
        // in the specs map before its tree exists, the build or a write
        // racing the build lands here).
        let mut entry = match self.index_specs.get(name).map(index_entry_is_flat) {
            Some(true) => IndexEntry::Flat(FlatIndex::empty()),
            _ => IndexEntry::Tree(IndexTree::default()),
        };
        let delta = entry.insert_path(path, rid);
        self.indexes.insert(name.to_string(), entry);
        self.adjust_index_bytes(delta);
    }

    /// Remove a document from an index at the given path.
    fn remove_index_entry(&mut self, name: &str, path: &[Vec<u8>], rid: u64) {
        let delta = self
            .indexes
            .get_mut(name)
            .map(|entry| entry.remove_path(path, rid))
            .unwrap_or(0);
        self.adjust_index_bytes(delta);
    }

    /// Insert or replace a document, maintaining indexes, FIFO order and size.
    pub fn insert(&mut self, id: Bson, doc: Document) {
        let dk = IdKey::of(&id);
        let bytes = doc_bytes(&doc);
        let Some(stored) = crate::raw::StoredDoc::from_document(doc) else {
            return;
        };
        let specs: Vec<IndexSpec> = self.index_specs.values().cloned().collect();
        self.insert_inner(dk, id, stored, bytes, &specs);
    }

    /// Bulk insert with precomputed encoded `_id` keys, BSON sizes and one
    /// index-field snapshot. This is the engine's hot path: the caller pays
    /// for each document's encoding and size ONCE (at parse time), the store
    /// never re-serializes or re-encodes, mongod's insert path works the
    /// same way off the parsed BSON buffer.
    pub fn insert_prepared_batch(
        &mut self,
        docs: Vec<(IdKey, Bson, crate::raw::StoredDoc, u64)>,
    ) -> usize {
        let n = docs.len();
        if n == 0 {
            return 0;
        }
        let specs: Vec<IndexSpec> = self.index_specs.values().cloned().collect();
        for (dk, id, stored, bytes) in docs {
            self.insert_inner(dk, id, stored, bytes, &specs);
        }
        n
    }

    /// The reporting bulk insert (mongod's write path): every document takes
    /// the NEXT record id and is written straight into the store, no
    /// `id_index` lookup, no old-record read.
    ///
    /// The insert into the `_id` index IS the duplicate check, the way
    /// mongod's unique index does it: ONE index operation per document, and
    /// the operation itself reports the conflict. `im::OrdMap::insert`
    /// returns the value the key already had, so a duplicate `_id` comes
    /// back as the record id that holds it. The mapping is put back and the
    /// document is not written.
    ///
    /// The documents carry their position in the batch, so the caller can
    /// report the conflict with the right index, mongod's writeErrors name
    /// the document that failed.
    ///
    /// The stored `(id, Arc)` pairs come back so the caller can emit watch
    /// events from the records themselves instead of re-walking `id_index`.
    ///
    /// The caller MUST filter evicted records before emitting: capped
    /// eviction after the batch can retire the front of the store, and an
    /// evicted record emits no event (the old path saw that as a missing
    /// `id_index` entry).
    pub(crate) fn insert_fresh_batch(&mut self, docs: Vec<FreshDoc>, ordered: bool) -> FreshBatch {
        let specs: Vec<IndexSpec> = self.index_specs.values().cloned().collect();
        let mut out = Vec::with_capacity(docs.len());
        let mut conflicts: Vec<(usize, BatchConflict)> = Vec::new();
        for (batch_index, dk, id, mut stored, bytes) in docs {
            // The stored record carries its `_id` FIRST, mongod's record
            // layout (probed 9.0.9): a record written as
            // `{z, _id, a}` is stored as `{_id, z, a}`.
            stored.id_first();
            // A collated collection's `_id_` index is the collator's: the
            // map is promoted on the first string `_id`, and the key of this
            // document is built once (only while the map is active).
            self.ensure_collated_id_index(&id);
            let collated_key = self.collated_id_key(&id);
            self.next_rid += 1;
            let rid = self.next_rid;
            // The unique index insert is the duplicate check (mongod). It
            // runs FIRST: a conflict must be known before anything else is
            // touched.
            if let Some(existing) = self.id_index.insert(dk.clone(), rid) {
                // The key is already in the index: put the mapping back and
                // leave the document unwritten.
                self.id_index.insert(dk, existing);
                conflicts.push((batch_index, BatchConflict::Id(existing)));
                if ordered {
                    // mongod stops at the first failure.
                    break;
                }
                continue;
            }
            // The collated `_id_` index is the same uniqueness rule: two
            // values the collator folds together are one key even when their
            // bytes differ. The insert IS the check, as above.
            if let Some(ck) = &collated_key {
                let map = self
                    .id_index_collated
                    .as_mut()
                    .expect("the collated key exists only while the map does");
                if let Some(existing) = map.insert(ck.clone(), rid) {
                    map.insert(ck.clone(), existing);
                    // The plain entry this document claimed is free again.
                    self.id_index.remove(&dk);
                    conflicts.push((batch_index, BatchConflict::Id(existing)));
                    if ordered {
                        break;
                    }
                    continue;
                }
            }
            if !has_simple_tag(dk.as_bytes()) {
                // Same fallback-key guard the incremental insert applies.
                self.id_keys_simple = false;
            }
            let arc = Arc::new(stored);
            // The secondary unique indexes are the duplicate check too
            // (mongod): the index insert IS the check. The keys are
            // extracted once, and the extraction answers both the check and
            // the entries.
            if let Err(conflict) = self.index_insert_fresh(rid, dk.as_bytes(), &arc, &specs) {
                // The document is not written, so the `_id` it claimed is
                // released: mongod keeps the `_id` free for the documents
                // that follow.
                self.id_index.remove(&dk);
                if let Some(ck) = &collated_key {
                    if let Some(map) = self.id_index_collated.as_mut() {
                        map.remove(ck);
                    }
                }
                conflicts.push((batch_index, conflict));
                if ordered {
                    // mongod stops at the first failure.
                    break;
                }
                continue;
            }
            self.index_bytes = self
                .index_bytes
                .saturating_add((dk.as_bytes().len() + 8) as u64);
            self.total_bytes = self.total_bytes.saturating_add(bytes);
            self.documents.insert(rid, Arc::clone(&arc));
            self.note_txn_write(&dk);
            // The log records the DOCUMENT, not the batch (mongod's journal is
            // per-document, probed). The bytes are the record's own, so a
            // replay restores exactly what the store holds.
            self.record_insert(rid, dk.as_bytes(), arc.as_bytes());
            out.push((id, rid, arc));
        }
        FreshBatch {
            written: out,
            conflicts,
        }
    }

    pub(crate) fn insert_inner(
        &mut self,
        dk: IdKey,
        _id: Bson,
        stored: crate::raw::StoredDoc,
        bytes: u64,
        specs: &[IndexSpec],
    ) {
        if !has_simple_tag(dk.as_bytes()) {
            // A fallback-encoded `_id`: byte ranges over the store stop being
            // entry-exact (the serialized key can start with any byte), so
            // COUNT_SCAN ranges over `_id` stand down from here on.
            self.id_keys_simple = false;
        }
        // The collated map is promoted by the first string `_id`; this
        // internal lane (fixtures, a transaction merge, a `$out` stage) keeps
        // the first document a collated value belongs to and does not install
        // a second one, which would leave two collation-equal keys in the
        // map. The checked wire path reports the duplicate before this point.
        self.ensure_collated_id_index(&_id);
        // mongod's record store: an existing `_id` re-uses its RecordId (an
        // update replaces in place); a new `_id` gets the next one. The
        // `_id_` index carries the encoded key; the record store only the
        // integer.
        let mut created = false;
        let rid = match self.id_index.get(&dk) {
            Some(&r) => r,
            None => {
                created = true;
                self.next_rid += 1;
                let r = self.next_rid;
                self.index_bytes = self
                    .index_bytes
                    .saturating_add((dk.as_bytes().len() + 8) as u64);
                self.id_index.insert(dk.clone(), r);
                r
            }
        };
        if let Some(ck) = self.collated_id_key(&_id) {
            let map = self
                .id_index_collated
                .as_mut()
                .expect("the collated key exists only while the map does");
            match map.get(&ck).copied() {
                Some(existing) if existing != rid => {
                    if created {
                        self.id_index.remove(&dk);
                        self.index_bytes = self
                            .index_bytes
                            .saturating_sub((dk.as_bytes().len() + 8) as u64);
                    }
                    return;
                }
                Some(_) => {}
                None => {
                    map.insert(ck, rid);
                }
            }
        }
        self.insert_at_rid(rid, dk.as_bytes(), stored, bytes, specs);
    }

    /// Write a document at a KNOWN record id, maintaining indexes, FIFO order
    /// and size. The record id is never changed and the FIFO position kept,
    /// mongod's update replaces a record in place. `dk` must be the encoded
    /// `_id` of `doc` (the `_id` is immutable, so it also matches the entry
    /// already in `id_index` for an existing `rid`).
    fn insert_at_rid(
        &mut self,
        rid: u64,
        dk: &[u8],
        mut stored: crate::raw::StoredDoc,
        bytes: u64,
        specs: &[IndexSpec],
    ) {
        // The stored record carries its `_id` FIRST, mongod's record
        // layout (probed 9.0.9): a record written as
        // `{z, _id, a}` is stored as `{_id, z, a}`. The move is
        // byte-wise, so the record's own encoding survives, and the cached
        // parse moves with it.
        stored.id_first();
        // Whether the record is new decides the log's shape: a new record is
        // an INSERT (it needs its `_id` key), a replaced one is a REPLACE
        // (the `_id` is immutable, so the key does not change).
        let existed = self.documents.contains_key(&rid);
        self.index_diff_at_rid(rid, dk, &stored, bytes, specs);
        let old_bytes = self.documents.get(&rid).map(|o| o.wire_len() as u64);
        if let Some(b) = old_bytes {
            self.total_bytes = self.total_bytes.saturating_sub(b);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        let arc = Arc::new(stored);
        self.documents.insert(rid, Arc::clone(&arc));
        self.note_txn_write_bytes(dk);
        if existed {
            self.record_replace(rid, arc.as_bytes());
        } else {
            self.record_insert(rid, dk, arc.as_bytes());
        }
    }

    /// [`Self::insert_at_rid`] for an already-shared record: the SAME `Arc`
    /// lands in the record store, so a watch event holding the updated
    /// document costs nothing extra (mongod's update points the record at
    /// the already-built doc).
    pub(crate) fn store_arc_at_rid(
        &mut self,
        rid: u64,
        dk: &[u8],
        stored: Arc<crate::raw::StoredDoc>,
        bytes: u64,
        specs: &[IndexSpec],
    ) {
        self.index_diff_at_rid(rid, dk, &stored, bytes, specs);
        let old_bytes = self.documents.get(&rid).map(|o| o.wire_len() as u64);
        if let Some(b) = old_bytes {
            self.total_bytes = self.total_bytes.saturating_sub(b);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        if let Some(ws) = &self.txn_write_set {
            let key = if !dk.is_empty() {
                IdKey::from_bytes(dk)
            } else if let Some(id) = stored.id_element().and_then(|e| e.to_bson()) {
                IdKey::of(&id)
            } else {
                IdKey::from_bytes(dk)
            };
            ws.lock().insert(key);
        }
        self.documents.insert(rid, stored);
        // The update path always replaces an existing record (the record id
        // came out of the store), so this is a REPLACE: the `_id` index entry
        // did not change, so the key does not ride along.
        if let Some(doc) = self.documents.get(&rid) {
            self.record_replace(rid, doc.as_bytes());
        }
    }

    /// The index half of a record-store write: diff the old and new key
    /// paths (mongod's setDifference) and touch only the entries that
    /// changed. The OLD document is read under one borrow, its key paths,
    /// text-term scores and byte size are computed against the borrowed
    /// record, and nothing clones it. `self.total_bytes` is NOT adjusted
    /// here; the callers do that around their own store.
    fn index_diff_at_rid(
        &mut self,
        rid: u64,
        dk: &[u8],
        stored: &crate::raw::StoredDoc,
        bytes: u64,
        specs: &[IndexSpec],
    ) {
        // Only a TEXT index needs the parsed document, its postings are
        // term scores, not key paths. Every other index keys off the
        // record's bytes, so a write never parses what it stores
        // (mongod's index insert reads the record's key fields, not a
        // parsed copy of it).
        let parsed = specs
            .iter()
            .any(|spec| spec.text.is_some())
            .then(|| stored.parse());
        struct OldState {
            paths: IndexKeyPaths,
            scores: Option<std::collections::HashMap<String, f64>>,
        }
        // One entry PER SPEC, `None` when the record is fresh, so the diff
        // loop below always runs for every index (a fresh insert's entries
        // are pure additions).
        let old_states: Vec<Option<OldState>> = match self.documents.get(&rid) {
            Some(o) => specs
                .iter()
                .map(|spec| {
                    Some(OldState {
                        paths: if spec.text.is_none() {
                            index_paths_raw(spec, o.as_bytes()).unwrap_or_default()
                        } else {
                            Vec::new()
                        },
                        scores: spec
                            .text
                            .as_ref()
                            .map(|ts| Self::text_term_scores(ts, o.parse())),
                    })
                })
                .collect(),
            None => specs.iter().map(|_| None).collect(),
        };
        let _ = bytes;
        for (spec, old) in specs.iter().zip(old_states) {
            // mongod's update key-diff (index_access_method's setDifference):
            // generate the old and new key paths, and touch ONLY the entries
            // that differ, an update that leaves an indexed field alone
            // costs the index nothing, where the rewrite-all pattern removed
            // and re-added every entry of every index on every write.
            let old_paths = old.as_ref().map(|o| o.paths.clone()).unwrap_or_default();
            if let Some(tspec) = &spec.text {
                // Text postings diff by their term/score map: an update that
                // leaves the indexed text unchanged rewrites nothing. The
                // old scores were computed under the borrow, no old clone.
                let doc = parsed.expect("a text index parses the document");
                let old_scores = old.and_then(|o| o.scores).unwrap_or_default();
                let new_scores = Self::text_term_scores(tspec, doc);
                if old_scores != new_scores {
                    self.remove_text_posting_terms(&spec.name, old_scores.into_keys(), dk);
                    self.add_text_postings(&spec.name, tspec, dk, doc);
                }
            }
            match index_paths_checked_raw(spec, stored.as_bytes()) {
                Ok(Some(new_paths)) => {
                    // mongod's multikey transition: a document contributing
                    // more than one key path flips the index's multikey bit,
                    // permanently. Same for the fallback-key guard, one
                    // document/array/binary value poisons byte ranges. Both
                    // flags are read by entry-exact operations (COUNT_SCAN),
                    // so they must be set before the next query can observe
                    // the new entries. (The old document's transitions were
                    // applied when it was written; only new paths can flip.)
                    let multikey =
                        new_paths.len() > 1 || doc_holds_indexed_array_raw(spec, stored.as_bytes());
                    let fallback = new_paths.iter().flatten().any(|k| !has_simple_tag(k));
                    // The numeric type this write keys, for the covered
                    // lane's type mask. Sticky, like the flags below.
                    let numeric_bit =
                        crate::collection::index_numeric_type_bit(spec, stored.as_bytes());
                    if multikey || fallback || numeric_bit != 0 {
                        if let Some(s) = self.index_specs.get_mut(&spec.name) {
                            s.numeric_types |= numeric_bit;
                            if multikey {
                                s.multikey = true;
                                // mongod names the component that expanded.
                                if let Some(field) = multikey_field_raw(spec, stored.as_bytes()) {
                                    if !s.multikey_paths.contains(&field) {
                                        s.multikey_paths.push(field);
                                    }
                                }
                            }
                            if fallback {
                                s.fallback_keys = true;
                            }
                        }
                    }
                    // Key paths are short (one per key combination); a linear
                    // membership test beats hashing them.
                    for path in &old_paths {
                        if !new_paths.contains(path) {
                            self.remove_index_entry(&spec.name, path, rid);
                        }
                    }
                    for path in &new_paths {
                        if !old_paths.contains(path) {
                            self.add_index_entry(&spec.name, path, rid);
                        }
                    }
                }
                // A hashed index cannot key array values: the document
                // simply holds no entry, which no hashed-equality query can
                // observe (an array query matches nothing regardless).
                Err(_) if spec.hashed_field.is_some() => {}
                _ => {
                    // This document cannot be fully represented in the index.
                    // The index may now be missing matching entries, so it
                    // must stop narrowing queries, and the old entries come
                    // out (they no longer belong to the stored document).
                    for path in &old_paths {
                        self.remove_index_entry(&spec.name, path, rid);
                    }
                    self.incomplete_indexes.insert(spec.name.clone(), ());
                }
            }
        }
    }

    /// The first unique-index conflict a record would create when written at
    /// `self_rid`, across every unique index the collection carries.
    ///
    /// This is THE duplicate check for a record about to be installed: the
    /// bulk insert's fresh batch, the transaction commit's merge and the
    /// other write paths all ask it, and it asks the one per-index primitive
    /// ([`CollectionState::unique_conflict_raw`]), so a unique index cannot
    /// end up holding two documents under one key whichever path wrote them.
    /// A record replacing itself (`self_rid`) is not its own conflict; a
    /// fresh insert passes `None`.
    pub(crate) fn first_unique_conflict(
        &self,
        self_rid: Option<u64>,
        stored: &crate::raw::StoredDoc,
        specs: &[IndexSpec],
    ) -> Option<BatchConflict> {
        for spec in specs.iter().filter(|spec| spec.enforces_unique()) {
            if let Some(key) = self.unique_conflict_raw(spec, stored.as_bytes(), self_rid) {
                return Some(BatchConflict::Unique {
                    index: spec.name.clone(),
                    key,
                });
            }
        }
        None
    }

    /// [`Self::first_unique_conflict`] answering the RECORD ID that holds the
    /// claimed key, for a caller that must know who holds it (the commit
    /// merge, which ignores a holder the same statement deletes).
    pub(crate) fn first_unique_conflict_rid(
        &self,
        self_rid: Option<u64>,
        stored: &crate::raw::StoredDoc,
        specs: &[IndexSpec],
    ) -> Option<u64> {
        specs
            .iter()
            .filter(|spec| spec.enforces_unique())
            .find_map(|spec| self.unique_conflict_rid(spec, stored.as_bytes(), self_rid))
    }

    /// Insert a fresh record's secondary index entries without constructing
    /// the old-state vector used by updates. A bulk insert always has a new
    /// RecordId, so there is no prior key set to diff against.
    ///
    /// The document's keys are extracted ONCE, and the extraction answers
    /// both the duplicate check and the entries: a unique index refuses a
    /// second document with the same key (mongod's model, the index insert
    /// IS the check), and the check runs before ANY entry is added, so a
    /// refused document leaves no entry behind.
    fn index_insert_fresh(
        &mut self,
        rid: u64,
        dk: &[u8],
        stored: &crate::raw::StoredDoc,
        specs: &[IndexSpec],
    ) -> Result<(), BatchConflict> {
        let parsed = specs
            .iter()
            .any(|spec| spec.text.is_some())
            .then(|| stored.parse());
        // The keys, once per index.
        let keys: Vec<_> = specs
            .iter()
            .map(|spec| index_paths_checked_raw(spec, stored.as_bytes()))
            .collect();
        // The duplicate check, before anything is written, through the one
        // shared primitive: the index's own entries are the answer, the
        // first document with the key put them there, whether it came from
        // an earlier batch or from this one.
        if let Some(conflict) = self.first_unique_conflict(None, stored, specs) {
            return Err(conflict);
        }
        for (spec, keys) in specs.iter().zip(keys.iter()) {
            if let Some(text) = &spec.text {
                let doc = parsed.expect("a text index parses the document");
                self.add_text_postings(&spec.name, text, dk, doc);
            }
            match keys {
                Ok(Some(new_paths)) => {
                    let multikey =
                        new_paths.len() > 1 || doc_holds_indexed_array_raw(spec, stored.as_bytes());
                    let fallback = new_paths.iter().flatten().any(|key| !has_simple_tag(key));
                    // The numeric type this write keys, for the covered
                    // lane's type mask. Sticky, like the flags below.
                    let numeric_bit =
                        crate::collection::index_numeric_type_bit(spec, stored.as_bytes());
                    if multikey || fallback || numeric_bit != 0 {
                        if let Some(index_spec) = self.index_specs.get_mut(&spec.name) {
                            index_spec.numeric_types |= numeric_bit;
                            if multikey {
                                index_spec.multikey = true;
                                if let Some(field) = multikey_field_raw(spec, stored.as_bytes()) {
                                    if !index_spec.multikey_paths.contains(&field) {
                                        index_spec.multikey_paths.push(field);
                                    }
                                }
                            }
                            if fallback {
                                index_spec.fallback_keys = true;
                            }
                        }
                    }
                    for path in new_paths.iter() {
                        self.add_index_entry(&spec.name, path, rid);
                    }
                }
                Err(_) if spec.hashed_field.is_some() => {}
                _ => {
                    self.incomplete_indexes.insert(spec.name.clone(), ());
                }
            }
        }
        Ok(())
    }

    /// Enforce capped limits after insert (synchronous). Returns number evicted.
    pub fn enforce_capped(&mut self) -> usize {
        let Some(capped) = self.options.capped.clone() else {
            return 0;
        };
        // Oldest-first is RecordId order, the record store IS the insertion
        // order (mongod's capped record stores evict from the front the same
        // way). No side FIFO, no scan of dead ids.
        //
        // The loop takes the smallest live record id as it goes: the old
        // form COLLECTED every record id into a `Vec` on every insert, so a
        // capped collection of 100k documents allocated and filled a 100k
        // element vector whenever one document arrived, in order to evict
        // one. The index catalogue is read once here instead of per eviction.
        let specs: Vec<IndexSpec> = self.index_specs.values().cloned().collect();
        let mut evicted = 0usize;
        loop {
            let over_bytes = self.total_bytes as usize > capped.max_bytes;
            let over_docs = capped
                .max_docs
                .map(|m| self.documents.len() > m)
                .unwrap_or(false);
            if !over_bytes && !over_docs {
                break;
            }
            let Some(oldest) = self.documents.keys().next().copied() else {
                break;
            };
            self.remove_by_rid_with(oldest, &specs);
            evicted += 1;
        }
        evicted
    }

    pub fn remove(&mut self, id: &Bson) {
        let dk = IdKey::of(id);
        let Some(&rid) = self.id_index.get(&dk) else {
            return;
        };
        self.remove_by_rid(rid);
    }

    /// Remove the document at one record id: its index entries, FIFO slot and
    /// byte accounting leave with it. Returns whether the record existed.
    pub(crate) fn remove_by_rid(&mut self, rid: u64) -> bool {
        let specs: Vec<IndexSpec> = self.index_specs.values().cloned().collect();
        self.remove_by_rid_with(rid, &specs)
    }

    /// Remove a document by its record id against the statement's index
    /// catalogue. The catalogue cannot change while a statement holds the
    /// collection, so a statement that removes many records reads it once
    ///, mongod's delete executor walks the catalogue it planned with,
    /// not a fresh copy per record.
    pub(crate) fn remove_by_rid_with(&mut self, rid: u64, specs: &[IndexSpec]) -> bool {
        let Some(stored) = self.documents.get(&rid).cloned() else {
            return false;
        };
        // The encoded `_id` key the text postings are keyed by, computed
        // before the record goes away.
        let id_key = stored
            .id_element()
            .and_then(|e| e.to_bson())
            .map(|id| IdKey::of(&id));
        for spec in specs {
            // A TEXT index keeps its entries as term -> {document key: score}
            // postings, which `index_paths_raw` does not describe: without
            // this a deleted document left every term it held behind, so a
            // `$text` search kept matching (and scoring) a document that no
            // longer existed.
            if let Some(tspec) = &spec.text {
                if let Some(dk) = id_key.as_ref() {
                    let scores = Self::text_term_scores(tspec, stored.parse());
                    self.remove_text_posting_terms(&spec.name, scores.into_keys(), dk.as_bytes());
                }
                continue;
            }
            if let Some(paths) = index_paths_raw(spec, stored.as_bytes()) {
                for path in &paths {
                    self.remove_index_entry(&spec.name, path, rid);
                }
            }
        }
        self.total_bytes = self.total_bytes.saturating_sub(stored.wire_len() as u64);
        self.documents.remove(&rid);
        if let Some(id) = stored.id_element().and_then(|e| e.to_bson()) {
            // The same key the `_id` index holds: it is computed the same
            // way the insert path computes it, so the replay drops exactly
            // the entry the insert added.
            let dk = IdKey::of(&id);
            if self.id_index.remove(&dk).is_some() {
                self.index_bytes = self
                    .index_bytes
                    .saturating_sub((dk.as_bytes().len() + 8) as u64);
            }
            // The collated key the value also lives under, when the
            // collection keeps one.
            if let Some(ck) = self.collated_id_key(&id) {
                if let Some(map) = self.id_index_collated.as_mut() {
                    map.remove(&ck);
                }
            }
            self.note_txn_write(&dk);
            self.record_delete(rid, dk.as_bytes());
        } else {
            // A stored document always carries an `_id` (kryptondb stamps one on
            // insert), so this is unreachable in practice. The delete is
            // still recorded: the record id alone is enough to remove the
            // record from the store on replay.
            self.record_delete(rid, &[]);
        }
        true
    }

    pub fn get(&self, id: &Bson) -> Option<&Document> {
        let rid = self.id_index.get(&IdKey::of(id))?;
        self.documents.get(rid).map(|d| d.parse())
    }

    /// A document by its encoded `_id` key, the `_id_` index's own lookup.
    pub(crate) fn get_by_dk(&self, dk: &[u8]) -> Option<&Document> {
        let rid = self.id_index.get(dk)?;
        self.documents.get(rid).map(|d| d.parse())
    }

    /// Remove a document by its encoded `_id` key. Returns true if it existed.
    pub(crate) fn remove_by_dk(&mut self, dk: &[u8]) -> bool {
        let Some(&rid) = self.id_index.get(dk) else {
            return false;
        };
        self.remove_by_rid(rid);
        true
    }

    /// Record ids of documents whose TTL-indexed field value expired before
    /// `cutoff_ms`, read straight off the TTL index: O(expired), not
    /// O(collection).
    ///
    /// Only DATE values expire: the walk spans the date tag's own bracket of
    /// the key space, `[TAG_DATE] .. cutoff`, because a key of another BSON
    /// type sorts outside it (every tag sorts before the next). An ObjectId,
    /// a boolean, a number or a string in the field therefore never enters
    /// the range, and a missing field (keyed as null) stays out too, so the
    /// index answers exactly what the scan fallback's `Bson::DateTime` test
    /// answers. `None` = no usable TTL index; the caller falls back to a scan.
    pub fn expired_ids_via_index(&self, spec: &IndexSpec, cutoff_ms: i64) -> Option<Vec<u64>> {
        if spec.fields.len() != 1 || self.incomplete_indexes.contains_key(&spec.name) {
            return None;
        }
        let entry = self.indexes.get(&spec.name)?;
        let cutoff = encoded_key(&Bson::DateTime(bson::DateTime::from_millis(cutoff_ms)));
        // The date tag alone is the lower bound: `[0x0B]` sorts below every
        // date key, and every other type's tag sorts below `[0x0B]`.
        let earliest: Vec<u8> = vec![crate::document::TAG_DATE];
        let mut ids = Vec::new();
        for (_ek, leaf) in entry.level_range(Bound::Included(earliest), Bound::Excluded(cutoff)) {
            ids.extend(leaf.keys());
        }
        Some(ids)
    }

    /// Set/change collection options (create, capped).
    pub fn set_capped(&mut self, max_bytes: usize, max_docs: Option<usize>) {
        self.options.capped = Some(CappedSpec {
            max_bytes,
            max_docs,
        });
    }

    /// Set the collection's default collation (the `create` command's
    /// `collation` document, parsed by the caller). Queries inherit it when
    /// they pass none of their own. The collated `_id` map is derived from
    /// the documents when they are already in the store (a catalog restore);
    /// at create the collection is empty and the map stays absent until the
    /// first string `_id` arrives.
    pub fn set_default_collation(&mut self, collation: Option<Arc<MongodCollator>>) {
        self.default_collation = collation;
        self.rebuild_id_index_collated(false);
    }
}
