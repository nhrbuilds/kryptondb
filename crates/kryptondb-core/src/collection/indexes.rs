//! Collection index creation and lookup.

use super::*;

/// `(branch_plans: (index_name, index_key, branch_filter), deduped_rids, raw_keys_examined)`.
pub(super) type OrUnionResult = (Vec<(String, Document, Document)>, Vec<u64>, usize);

/// Result of an off-lock CoW index build over a point-in-time collection
/// snapshot, ready to catch up concurrent writes and install under a brief
/// write lock.
pub(crate) struct BuiltIndexArtifact {
    pub(crate) entry: IndexEntry,
    pub(crate) spec: IndexSpec,
    pub(crate) complete: bool,
    pub(crate) text_postings: Option<OrdMap<String, OrdMap<Vec<u8>, f64>>>,
    pub(crate) snap_dup_rids: Vec<u64>,
    pub(crate) snap_hashed_err_rids: Vec<(u64, i32, String)>,
}

impl CollectionState {
    /// Create a single-field secondary index (built from current docs).
    pub fn create_index(&mut self, field: &str, ascending: bool) {
        let mut key = Document::new();
        key.insert(field, if ascending { 1 } else { -1 });
        if let Some(spec) = IndexSpec::new(&key, None, None) {
            self.create_index_with_options(&spec);
        }
    }

    /// Build an index artifact from a point-in-time read-only snapshot of this
    /// collection, completely outside any database write lock.
    pub(crate) fn build_index_artifact(&self, spec: &IndexSpec) -> BuiltIndexArtifact {
        let mut complete = true;
        let mut multikey = spec.multikey;
        let mut multikey_paths = spec.multikey_paths.clone();
        let mut fallback_keys = spec.fallback_keys;
        let mut numeric_types = spec.numeric_types;
        let mut snap_dup_rids: Vec<u64> = Vec::new();
        let mut snap_hashed_err_rids: Vec<(u64, i32, String)> = Vec::new();
        let check_hashed = spec.hashed_field.is_some();
        let single = index_entry_is_flat(spec);
        let entry = if single {
            let mut pairs: Vec<(Vec<u8>, u64)> = Vec::with_capacity(self.documents.len());
            for (rid, doc) in self.documents.iter() {
                if check_hashed {
                    if let Err((code, message)) = index_paths_checked_raw(spec, doc.as_bytes()) {
                        snap_hashed_err_rids.push((*rid, code, message));
                        continue;
                    }
                }
                numeric_types |= crate::collection::index_numeric_type_bit(spec, doc.as_bytes());
                match index_paths_raw(spec, doc.as_bytes()) {
                    Some(paths) => {
                        if paths.len() > 1 || doc_holds_indexed_array_raw(spec, doc.as_bytes()) {
                            multikey = true;
                            if let Some(field) = multikey_field_raw(spec, doc.as_bytes()) {
                                if !multikey_paths.contains(&field) {
                                    multikey_paths.push(field);
                                }
                            }
                        }
                        if paths.iter().flatten().any(|k| !has_simple_tag(k)) {
                            fallback_keys = true;
                        }
                        for path in paths {
                            debug_assert_eq!(path.len(), 1);
                            if let Some(key) = path.into_iter().next() {
                                pairs.push((key, *rid));
                            }
                        }
                    }
                    None => complete = false,
                }
            }
            pairs.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let mut leaves: Vec<(Vec<u8>, LeafIds)> = Vec::with_capacity(pairs.len());
            let mut i = 0;
            while i < pairs.len() {
                let mut j = i + 1;
                while j < pairs.len() && pairs[j].0 == pairs[i].0 {
                    j += 1;
                }
                let rids: Vec<u64> = pairs[i..j].iter().map(|(_, r)| *r).collect();
                if spec.unique && rids.len() > 1 {
                    snap_dup_rids.push(rids[0]);
                }
                let key = std::mem::take(&mut pairs[i].0);
                leaves.push((key, LeafIds::from_sorted_rids(&rids)));
                i = j;
            }
            IndexEntry::Flat(FlatIndex::from_sorted(leaves))
        } else {
            let mut tree = IndexTree::default();
            let mut arena: Vec<Vec<Vec<u8>>> = Vec::with_capacity(self.documents.len());
            let mut flat: Vec<(u32, u64)> = Vec::with_capacity(self.documents.len());
            for (rid, doc) in self.documents.iter() {
                if check_hashed {
                    if let Err((code, message)) = index_paths_checked_raw(spec, doc.as_bytes()) {
                        snap_hashed_err_rids.push((*rid, code, message));
                        continue;
                    }
                }
                numeric_types |= crate::collection::index_numeric_type_bit(spec, doc.as_bytes());
                match index_paths_raw(spec, doc.as_bytes()) {
                    Some(paths) => {
                        if paths.len() > 1 || doc_holds_indexed_array_raw(spec, doc.as_bytes()) {
                            multikey = true;
                            if let Some(field) = multikey_field_raw(spec, doc.as_bytes()) {
                                if !multikey_paths.contains(&field) {
                                    multikey_paths.push(field);
                                }
                            }
                        }
                        if paths.iter().flatten().any(|k| !has_simple_tag(k)) {
                            fallback_keys = true;
                        }
                        for path in paths {
                            flat.push((arena.len() as u32, *rid));
                            arena.push(path);
                        }
                    }
                    None => complete = false,
                }
            }
            flat.sort_by(|a, b| arena[a.0 as usize].cmp(&arena[b.0 as usize]));
            let mut i = 0;
            while i < flat.len() {
                let mut j = i + 1;
                while j < flat.len() && arena[flat[j].0 as usize] == arena[flat[i].0 as usize] {
                    j += 1;
                }
                let mut leaf = LeafIds::default();
                for &(_, rid) in &flat[i..j] {
                    leaf.insert(rid);
                }
                if spec.unique && leaf.len() > 1 {
                    if let Some(first_rid) = leaf.keys().next() {
                        snap_dup_rids.push(first_rid);
                    }
                }
                tree.insert_path_bulk(&arena[flat[i].0 as usize], leaf);
                i = j;
            }
            IndexEntry::Tree(tree)
        };
        let mut built_spec = spec.clone();
        built_spec.multikey = multikey;
        built_spec.multikey_paths = multikey_paths;
        built_spec.fallback_keys = fallback_keys;
        built_spec.numeric_types = numeric_types;
        let text_postings = built_spec.text.as_ref().map(|tspec| {
            let mut terms: OrdMap<String, OrdMap<Vec<u8>, f64>> = Default::default();
            for (_, doc) in self.documents.iter() {
                let dk = id_key(
                    &doc.id_element()
                        .and_then(|e| e.to_bson())
                        .unwrap_or(Bson::Null),
                );
                for (term, score) in Self::text_term_scores(tspec, doc.parse()) {
                    let mut posting = terms.get(&term).cloned().unwrap_or_default();
                    posting.insert(dk.clone(), score);
                    terms.insert(term, posting);
                }
            }
            terms
        });
        BuiltIndexArtifact {
            entry,
            spec: built_spec,
            complete,
            text_postings,
            snap_dup_rids,
            snap_hashed_err_rids,
        }
    }

    /// Catch up an off-lock built index artifact with mutations committed to
    /// `self` since `snap` was taken, walking only changed `im::OrdMap`
    /// subtrees via `OrdMap::diff`. Returns the list of added/updated record
    /// ids that must be checked for unique conflicts after installation.
    pub(crate) fn catch_up_built_index(
        &self,
        snap: &CollectionState,
        artifact: &mut BuiltIndexArtifact,
    ) -> Result<Vec<u64>, (i32, String)> {
        let mut touched_rids: Vec<u64> = Vec::new();
        let check_hashed = artifact.spec.hashed_field.is_some();

        let remove_doc =
            |artifact: &mut BuiltIndexArtifact, rid: u64, old_doc: &crate::raw::StoredDoc| {
                if let Some(paths) = index_paths_raw(&artifact.spec, old_doc.as_bytes()) {
                    for path in &paths {
                        artifact.entry.remove_path(path, rid);
                    }
                }
                if let (Some(tspec), Some(terms_map)) =
                    (&artifact.spec.text, artifact.text_postings.as_mut())
                {
                    if let Some(id) = old_doc.id_element().and_then(|e| e.to_bson()) {
                        let dk = id_key(&id);
                        let scores = Self::text_term_scores(tspec, old_doc.parse());
                        for term in scores.into_keys() {
                            let empty = match terms_map.get_mut(&term) {
                                Some(posting) => {
                                    posting.remove(&dk);
                                    posting.is_empty()
                                }
                                None => false,
                            };
                            if empty {
                                terms_map.remove(&term);
                            }
                        }
                    }
                }
            };

        let add_doc = |artifact: &mut BuiltIndexArtifact,
                       rid: u64,
                       new_doc: &crate::raw::StoredDoc|
         -> Result<(), (i32, String)> {
            if check_hashed {
                index_paths_checked_raw(&artifact.spec, new_doc.as_bytes())?;
            }
            artifact.spec.numeric_types |=
                crate::collection::index_numeric_type_bit(&artifact.spec, new_doc.as_bytes());
            match index_paths_raw(&artifact.spec, new_doc.as_bytes()) {
                Some(paths) => {
                    if paths.len() > 1
                        || doc_holds_indexed_array_raw(&artifact.spec, new_doc.as_bytes())
                    {
                        artifact.spec.multikey = true;
                        if let Some(field) = multikey_field_raw(&artifact.spec, new_doc.as_bytes())
                        {
                            if !artifact.spec.multikey_paths.contains(&field) {
                                artifact.spec.multikey_paths.push(field);
                            }
                        }
                    }
                    if paths.iter().flatten().any(|k| !has_simple_tag(k)) {
                        artifact.spec.fallback_keys = true;
                    }
                    for path in &paths {
                        artifact.entry.insert_path(path, rid);
                    }
                }
                None => artifact.complete = false,
            }
            if let (Some(tspec), Some(terms_map)) =
                (&artifact.spec.text, artifact.text_postings.as_mut())
            {
                let dk = id_key(
                    &new_doc
                        .id_element()
                        .and_then(|e| e.to_bson())
                        .unwrap_or(Bson::Null),
                );
                for (term, score) in Self::text_term_scores(tspec, new_doc.parse()) {
                    match terms_map.get_mut(&term) {
                        Some(posting) => {
                            posting.insert(dk.clone(), score);
                        }
                        None => {
                            let mut posting = OrdMap::new();
                            posting.insert(dk.clone(), score);
                            terms_map.insert(term, posting);
                        }
                    }
                }
            }
            Ok(())
        };

        for item in snap.documents.diff(&self.documents) {
            match item {
                im::ordmap::DiffItem::Remove(rid, old_doc) => {
                    remove_doc(artifact, *rid, old_doc);
                }
                im::ordmap::DiffItem::Add(rid, new_doc) => {
                    add_doc(artifact, *rid, new_doc)?;
                    touched_rids.push(*rid);
                }
                im::ordmap::DiffItem::Update {
                    old: (rid, old_doc),
                    new: (_, new_doc),
                } => {
                    if !Arc::ptr_eq(old_doc, new_doc) {
                        remove_doc(artifact, *rid, old_doc);
                        add_doc(artifact, *rid, new_doc)?;
                        touched_rids.push(*rid);
                    }
                }
            }
        }
        // Re-check any snapshot hashed errors whose documents survived.
        for (rid, code, message) in &artifact.snap_hashed_err_rids {
            if let (Some(old_doc), Some(live_doc)) =
                (snap.documents.get(rid), self.documents.get(rid))
            {
                if Arc::ptr_eq(old_doc, live_doc) {
                    return Err((*code, message.clone()));
                }
            }
        }
        Ok(touched_rids)
    }

    /// Install a finished [`BuiltIndexArtifact`] into this collection state.
    pub(crate) fn install_built_index(&mut self, artifact: BuiltIndexArtifact) {
        let name = artifact.spec.name.clone();
        if !artifact.complete {
            self.incomplete_indexes.insert(name.clone(), ());
        } else {
            self.incomplete_indexes.remove(&name);
        }
        let added_idx = artifact.entry.estimated_bytes() as u64;
        if let Some(old_entry) = self.indexes.insert(name.clone(), artifact.entry) {
            self.index_bytes = self
                .index_bytes
                .saturating_sub(old_entry.estimated_bytes() as u64);
        }
        self.index_bytes = self.index_bytes.saturating_add(added_idx);
        self.index_specs.insert(name.clone(), artifact.spec);
        if let Some(postings) = artifact.text_postings {
            let added_text = Self::text_postings_entry_bytes(&postings) as u64;
            if let Some(old_postings) = self.text_postings.insert(name, postings) {
                self.text_postings_bytes = self
                    .text_postings_bytes
                    .saturating_sub(Self::text_postings_entry_bytes(&old_postings) as u64);
            }
            self.text_postings_bytes = self.text_postings_bytes.saturating_add(added_text);
        }
    }

    /// Create an index from its key specification (built from current docs).
    ///
    /// Rebuilding an existing index with the same name is a no-op, matching
    /// mongod. A different key under an existing name is rejected by the
    /// caller before it gets here.
    pub fn create_index_with_options(&mut self, spec: &IndexSpec) {
        if self.index_specs.contains_key(&spec.name) {
            return;
        }
        let artifact = self.build_index_artifact(spec);
        self.install_built_index(artifact);
    }

    /// Register an index definition whose entries arrived from a checkpoint
    /// instead of from a build.
    pub fn register_index_spec(&mut self, spec: &IndexSpec) {
        if !self.index_specs.contains_key(&spec.name) {
            self.index_specs.insert(spec.name.clone(), spec.clone());
        }
    }

    /// The built levels a checkpoint can write down: every single-field
    /// index whose entries are a sorted run of keys, with the facts the
    /// build derived from the documents.
    ///
    /// A compound or text index is left out and rebuilt from the documents
    /// on the way back in, so a level is here only when reading it back is
    /// the same thing as having built it.
    pub fn snapshot_indexes(&self) -> Vec<crate::snapshot::IndexSnapshot> {
        let mut out = Vec::with_capacity(self.indexes.len());
        for (name, spec) in self.index_specs.iter() {
            if spec.text.is_some() {
                continue;
            }
            let Some(entry) = self.indexes.get(name) else {
                continue;
            };
            let IndexEntry::Flat(level) = entry else {
                continue;
            };
            let entries: Vec<(Vec<u8>, Vec<u64>)> = level
                .iter()
                .map(|(key, leaf)| (key.to_vec(), leaf.keys().collect()))
                .collect();
            out.push(crate::snapshot::IndexSnapshot {
                name: name.clone(),
                numeric_types: spec.numeric_types,
                complete: !self.incomplete_indexes.contains_key(name),
                entries,
            });
        }
        out
    }

    /// Rebuild a single-field index level from the entries a checkpoint
    /// wrote down, instead of walking the documents to produce them.
    ///
    /// The facts the build derives from the documents come back with the
    /// level: the numeric-type mask and whether the level is whole. The
    /// `multikey` flag and its paths ride in the catalog, which is applied
    /// beside this.
    pub fn restore_index_level(
        &mut self,
        name: &str,
        numeric_types: u8,
        complete: bool,
        entries: Vec<(Vec<u8>, LeafIds)>,
    ) {
        let entry = IndexEntry::Flat(FlatIndex::from_sorted(entries));
        let added = entry.estimated_bytes() as u64;
        if let Some(old) = self.indexes.insert(name.to_string(), entry) {
            self.index_bytes = self
                .index_bytes
                .saturating_sub(old.estimated_bytes() as u64);
        }
        self.index_bytes = self.index_bytes.saturating_add(added);
        if let Some(spec) = self.index_specs.get_mut(name) {
            spec.numeric_types = numeric_types;
        }
        if complete {
            self.incomplete_indexes.remove(name);
        } else {
            self.incomplete_indexes.insert(name.to_string(), ());
        }
    }

    /// The unique-index conflict a document would cause, if any.
    ///
    /// `exclude` is the encoded `_id` of the document being replaced (an
    /// update re-indexes the same document, which must not conflict with
    /// itself). `None` for a fresh insert.
    ///
    /// The returned document is the mongod `dup key` payload: the index key
    /// of the offending entry.
    pub fn unique_conflict(
        &self,
        spec: &IndexSpec,
        doc: &Document,
        exclude: Option<u64>,
    ) -> Option<Document> {
        if !spec.enforces_unique() {
            return None;
        }
        let paths = index_paths(spec, doc)?;
        let entry = self.indexes.get(&spec.name)?;
        for path in &paths {
            for rid in entry.ids_at_path(path) {
                if Some(rid) == exclude {
                    continue;
                }
                // The conflicting entry's key, as mongod reports it.
                return Some(dup_key_document(spec, doc));
            }
        }
        None
    }

    /// The raw twin of `unique_conflict`: key paths read off the record's
    /// bytes, answering the RECORD ID of the entry that holds the key. This
    /// is the primitive every duplicate check resolves through: a caller that
    /// has to know whether the holder is about to go away (a commit that
    /// deletes it in the same statement) asks this one.
    pub fn unique_conflict_rid(
        &self,
        spec: &IndexSpec,
        bytes: &[u8],
        exclude: Option<u64>,
    ) -> Option<u64> {
        if !spec.enforces_unique() {
            return None;
        }
        let paths = index_paths_raw(spec, bytes)?;
        let entry = self.indexes.get(&spec.name)?;
        for path in &paths {
            for rid in entry.ids_at_path(path) {
                if Some(rid) == exclude {
                    continue;
                }
                return Some(rid);
            }
        }
        None
    }

    /// [`Self::unique_conflict_rid`] with the conflict's key document, the
    /// payload mongod's E11000 reports. The document materializes only on
    /// the error path.
    pub fn unique_conflict_raw(
        &self,
        spec: &IndexSpec,
        bytes: &[u8],
        exclude: Option<u64>,
    ) -> Option<Document> {
        self.unique_conflict_rid(spec, bytes, exclude)?;
        let doc = crate::raw::materialize_document(bytes).unwrap_or_default();
        Some(dup_key_document(spec, &doc))
    }

    /// True when an index exists whose key starts with this field.
    pub fn has_index(&self, field: &str) -> bool {
        self.index_specs
            .values()
            .any(|s| s.fields.first().map(|(f, _)| f == field).unwrap_or(false))
    }

    /// The single-field index on `field`, if there is one.
    ///
    /// A compound index is not a substitute: `distinct` over a compound key
    /// cannot read one component out of the joint ordering, so it falls back
    /// to a scan, exactly like mongod.
    pub fn single_field_index(&self, field: &str) -> Option<&IndexSpec> {
        self.index_specs
            .values()
            .find(|s| s.fields.len() == 1 && s.fields[0].0 == field)
    }

    /// Candidate encoded `_id` keys for a filter, using the best available
    /// index.
    ///
    /// Returns `None` when no index can narrow the result without changing
    /// semantics, the caller then falls back to a collection scan.
    ///
    /// An index is usable when the filter constrains a *prefix* of its key:
    /// equality (or a range) on the leading components. The prefix must be
    /// contiguous, a filter on the second component alone cannot use an
    /// index whose first component is unconstrained, because the index is
    /// ordered by the first component.
    pub(super) fn index_candidates(
        &self,
        filter: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Vec<u64>> {
        if let Some((_, _, ids)) = self.plan_best(filter, collation) {
            return Some(ids);
        }
        self.plan_or_union(filter, collation).map(|(_, ids, _)| ids)
    }

    /// De-duplicated candidate document keys for a filter, when an index can
    /// narrow it. `None` means the caller must scan. Used by the update and
    /// delete paths, which would otherwise walk every document per statement.
    pub(crate) fn candidate_keys(
        &self,
        filter: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Vec<u64>> {
        let mut ids = self.index_candidates(filter, collation)?;
        let mut seen: HashSet<u64> = HashSet::new();
        ids.retain(|k| seen.insert(*k));
        Some(ids)
    }

    /// The index that would win this filter, chosen by constrained depth
    /// alone, [`Self::plan_best`]'s decision WITHOUT enumerating any
    /// candidate (the enumeration is the expensive byproduct the streaming
    /// range lane exists to avoid). Same admission rules, same preference:
    /// the deepest constraining index, an exact-path index over a wildcard
    /// fallback at equal depth.
    pub(super) fn best_spec_depth(
        &self,
        filter: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<(usize, &IndexSpec)> {
        let mut best: Option<(usize, &IndexSpec)> = None;
        for spec in self.index_specs.values() {
            // An index that could not hold every document is never used to
            // narrow a query: a missing entry would silently drop a match.
            if self.incomplete_indexes.contains_key(&spec.name) {
                continue;
            }
            // A hidden index is invisible to the planner (mongod's rule).
            if spec.hidden {
                continue;
            }
            // A collated index only serves a query carrying the SAME collation
            // (and a simple index only a collation-less query).
            if spec.collation.as_ref() != collation {
                continue;
            }
            let Some(depth) = self.plan_depth(spec, filter) else {
                continue;
            };
            let better = match &best {
                None => true,
                Some((d, s)) => {
                    depth > *d
                        || (depth == *d
                            && s.wildcard_prefix.is_some()
                            && spec.wildcard_prefix.is_none())
                }
            };
            if better {
                best = Some((depth, spec));
            }
        }
        best
    }

    /// The winning index for a filter: `(name, key document, candidate rids)`.
    ///
    /// `None` means no index can narrow the result. Among usable indexes the
    /// one constraining the most key components wins. An index whose collation
    /// differs from the query's is never usable, mongod's rule.
    /// Candidates from the implicit `_id` primary key: top-level `_id`
    /// equality or `$in`, over the scalar types (sub-document equality is
    /// order-sensitive and the matcher owns it, no fast path for those).
    fn primary_key_candidates(
        &self,
        filter: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Vec<u64>> {
        // The map whose keys the index holds, and the collator they are keyed
        // with. A collated map exists only for the collection's own
        // collation; with it absent every stored key is collation-neutral, so
        // the plain map stays the answer and a value whose collated key would
        // differ is left to the scan.
        let collator = self.id_collation_for(collation);
        let collated_map = self.id_index_collated.as_ref().zip(collator);
        let map = match collated_map {
            Some((m, _)) => m,
            None => &self.id_index,
        };
        // A value the map can key: a document `_id` is compared through its
        // leaves and this encoding keeps its bytes, so it is never a key
        // here; a string under a collation the index does not carry is not
        // one either.
        let key = |v: &Bson| -> Option<IdKey> {
            match collated_map {
                Some((_, c)) => match v {
                    Bson::Document(_) => None,
                    _ => Some(IdKey::of_collated(v, Some(c))),
                },
                None => {
                    if collation.is_some() && super::id_collated::id_is_collation_sensitive(v) {
                        None
                    } else {
                        Some(IdKey::of(v))
                    }
                }
            }
        };
        match filter.get("_id")? {
            v @ (Bson::String(_)
            | Bson::Int32(_)
            | Bson::Int64(_)
            | Bson::Double(_)
            | Bson::ObjectId(_)
            | Bson::Boolean(_)
            | Bson::DateTime(_)
            | Bson::Null) => {
                let key = key(v)?;
                Some(map.get(&key).map(|r| vec![*r]).unwrap_or_default())
            }
            Bson::Document(d) if d.len() == 1 && d.contains_key("$in") => {
                let Bson::Array(items) = d.get("$in")? else {
                    return None;
                };
                let mut keys = items.iter().map(&key).collect::<Option<Vec<_>>>()?;
                keys.sort();
                keys.dedup();
                // Walk in index order: MongoDB's `$in` IXSCAN returns keys
                // in `_id` order regardless of the order of the input list.
                let out = map
                    .iter()
                    .filter(|(key, _)| keys.binary_search(key).is_ok())
                    .map(|(_, rid)| *rid)
                    .collect();
                Some(out)
            }
            // `{$eq: v}` is an equality, and the `_id_` index serves it
            // like the bare value (mongod's express plan, probed 9.0.9).
            Bson::Document(d) if d.len() == 1 && d.contains_key("$eq") => {
                let v = d.get("$eq")?;
                let key = key(v)?;
                Some(map.get(&key).map(|r| vec![*r]).unwrap_or_default())
            }
            // A range over the `_id`: mongod rides the `_id_` index for it
            // (probed 9.0.9), and the walk's order is the `_id` order.
            Bson::Document(d) => {
                if d.len() == 1 && (d.contains_key("$ne") || d.contains_key("$nin")) {
                    let excluded = match d.iter().next()? {
                        (op, value) if op == "$ne" => vec![value],
                        (op, Bson::Array(values)) if op == "$nin" => values.iter().collect(),
                        _ => return None,
                    };
                    let mut keys = excluded
                        .iter()
                        .map(|v| key(v))
                        .collect::<Option<Vec<_>>>()?;
                    keys.sort();
                    keys.dedup();
                    Some(
                        map.iter()
                            .filter(|(key, _)| keys.binary_search(key).is_err())
                            .map(|(_, rid)| *rid)
                            .collect(),
                    )
                } else {
                    // A string range under a collation the index does not
                    // carry is a scan: the comparison is the collator's.
                    let probe = crate::id_range::parse(d)?;
                    let string_range = probe
                        .lower
                        .as_ref()
                        .or(probe.upper.as_ref())
                        .is_some_and(|b| matches!(b.value, Bson::String(_)));
                    if string_range && collation.is_some() && collated_map.is_none() {
                        return None;
                    }
                    let range = match collated_map {
                        Some((_, c)) => crate::id_range::parse_collated(d, Some(c))?,
                        None => probe,
                    };
                    self.id_range_candidates(&range, map)
                }
            }
            _ => None,
        }
    }

    /// The `_id` index's answer to a range predicate: the record ids of the
    /// documents whose `_id` falls in the range, in the `_id` order.
    ///
    /// The walk is over the ordered key store, so it reads the range and
    /// nothing else, a range over a large collection costs a seek and the
    /// keys in the range, not a scan of the collection (probed 9.0.9: the
    /// plan is an IXSCAN over the range's bounds).
    fn id_range_candidates(
        &self,
        range: &crate::id_range::IdRange,
        map: &im::OrdMap<IdKey, u64>,
    ) -> Option<Vec<u64>> {
        // A range that holds no value has no bounds and no keys.
        if crate::id_range::is_empty(range) {
            return Some(Vec::new());
        }
        let keys = crate::id_range::key_bounds(range);
        let tag_lo = keys.tag.map(|t| [t]);
        let tag_hi = keys.tag.and_then(|t| t.checked_add(1).map(|n| [n]));
        let start: Bound<&[u8]> = match (&keys.lower, &tag_lo) {
            (Some((key, true)), _) => Bound::Included(key),
            (Some((key, false)), _) => Bound::Excluded(key),
            (None, Some(t)) => Bound::Included(&t[..]),
            (None, None) => Bound::Unbounded,
        };
        let end: Bound<&[u8]> = match (&keys.upper, &tag_hi) {
            (Some((key, true)), _) => Bound::Included(key),
            (Some((key, false)), _) => Bound::Excluded(key),
            (None, Some(t)) => Bound::Excluded(&t[..]),
            (None, None) => Bound::Unbounded,
        };
        let mut out = Vec::new();
        for (key, rid) in map.range::<(Bound<&[u8]>, Bound<&[u8]>), [u8]>((start, end)) {
            // A comparison is bracketed by type: the range covers one
            // type's keys only.
            if let Some(tag) = keys.tag {
                match key.as_bytes().first().copied() {
                    Some(k) if k < tag => continue,
                    Some(k) if k > tag => break,
                    Some(_) => {}
                    None => continue,
                }
            }
            out.push(*rid);
        }
        Some(out)
    }

    /// Stream an `_id` range directly from the primary index, stopping once
    /// skip and limit have been satisfied. A residual predicate is checked
    /// on each fetched record, as it is for a secondary-index scan.
    pub(super) fn find_id_range_arcs(
        &self,
        filter: &Document,
        limit: Option<i64>,
        skip: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Vec<Arc<crate::raw::StoredDoc>>> {
        if !self.id_keys_simple {
            return None;
        }
        let Bson::Document(ops) = filter.get("_id")? else {
            return None;
        };
        // The map and the key space the range covers: the collated map when
        // the query carries the collection's own collation (and one exists),
        // the plain map otherwise.
        let collator = self.id_collation_for(collation);
        let collated = collator.is_some() && self.id_index_collated.is_some();
        let map = if collated {
            self.id_index_collated.as_ref().expect("checked above")
        } else {
            &self.id_index
        };
        let key_coll = if collated { collator } else { None };
        let range = crate::id_range::parse_collated(ops, key_coll)?;
        let mut out = Vec::new();
        if crate::id_range::is_empty(&range) {
            return Some(out);
        }
        let keys = crate::id_range::key_bounds(&range);
        let tag_lo = keys.tag.map(|t| [t]);
        let tag_hi = keys.tag.and_then(|t| t.checked_add(1).map(|n| [n]));
        let start: Bound<&[u8]> = match (&keys.lower, &tag_lo) {
            (Some((key, true)), _) => Bound::Included(key),
            (Some((key, false)), _) => Bound::Excluded(key),
            (None, Some(t)) => Bound::Included(&t[..]),
            (None, None) => Bound::Unbounded,
        };
        let end: Bound<&[u8]> = match (&keys.upper, &tag_hi) {
            (Some((key, true)), _) => Bound::Included(key),
            (Some((key, false)), _) => Bound::Excluded(key),
            (None, Some(t)) => Bound::Excluded(&t[..]),
            (None, None) => Bound::Unbounded,
        };
        let skip = skip_n(skip);
        let limit = want_count(limit);
        let mut matched = 0usize;
        for (key, rid) in map.range::<_, [u8]>((start, end)) {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(tag) = keys.tag {
                match key.as_bytes().first().copied() {
                    Some(k) if k < tag => continue,
                    Some(k) if k > tag => break,
                    Some(_) => {}
                    None => continue,
                }
            }
            let Some(doc) = self.documents.get(rid) else {
                continue;
            };
            if !filter_matches_bytes(doc.as_bytes(), filter, collation.map(|c| c.as_ref()), None) {
                continue;
            }
            if matched >= skip {
                out.push(Arc::clone(doc));
                if limit.is_some_and(|n| out.len() >= n) {
                    break;
                }
            }
            matched += 1;
        }
        Some(out)
    }

    pub(super) fn plan_best(
        &self,
        filter: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<(String, Document, Vec<u64>)> {
        // The implicit primary key: the store IS the `_id` index (mongod's
        // auto-created `_id_`), so `_id` equality/`$in` rides it directly,
        // an O(log n) point lookup where a full scan stood before. The
        // candidates are a superset of the matches (the caller re-checks
        // every candidate with the full matcher). Collation-affecting string
        // values stay off the fast path: their equality is the collator's,
        // not the encoding's.
        if let Some(ids) = self.primary_key_candidates(filter, collation) {
            let mut key_doc = Document::new();
            key_doc.insert("_id", Bson::Int32(1));
            return Some(("_id_".to_string(), key_doc, ids));
        }
        let mut best: Option<(usize, &IndexSpec, Vec<u64>)> = None;
        for spec in self.index_specs.values() {
            // An index that could not hold every document is never used to
            // narrow a query: a missing entry would silently drop a match.
            if self.incomplete_indexes.contains_key(&spec.name) {
                continue;
            }
            // A hidden index is invisible to the planner (mongod's rule).
            if spec.hidden {
                continue;
            }
            // A collated index only serves a query carrying the SAME collation
            // (and a simple index only a collation-less query).
            if spec.collation.as_ref() != collation {
                continue;
            }
            let Some((depth, ids)) = self.plan_for_spec(spec, filter) else {
                continue;
            };
            // mongod prefers an exact-path index over the wildcard fallback
            // when both can answer the query equally well.
            let better = match &best {
                None => true,
                Some((d, s, _)) => {
                    depth > *d
                        || (depth == *d
                            && s.wildcard_prefix.is_some()
                            && spec.wildcard_prefix.is_none())
                }
            };
            if better {
                best = Some((depth, spec, ids));
            }
        }
        best.map(|(_, spec, ids)| (spec.name.clone(), spec.key_document(), ids))
    }

    /// Multi-branch `$or` index union: when every branch of a `$or` clause can
    /// be served by an index, evaluate each branch independently and union the
    /// candidate record ids with deduplication.
    ///
    /// Returns `Some((branch_plans, deduped_rids, raw_keys_examined))` where each
    /// branch plan is `(index_name, index_key, branch_filter_doc)`. Returns
    /// `None` if any branch lacks a usable index (so the caller falls back to a
    /// collection scan).
    pub(super) fn plan_or_union(
        &self,
        filter: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<OrUnionResult> {
        self.plan_or_union_depth(filter, collation, 0)
    }

    fn plan_or_union_depth(
        &self,
        filter: &Document,
        collation: Option<&Arc<MongodCollator>>,
        depth: usize,
    ) -> Option<OrUnionResult> {
        if depth >= 8 {
            return None;
        }
        let branches = match filter.get("$or") {
            Some(Bson::Array(arr)) if !arr.is_empty() => arr,
            _ => {
                // Also inspect top-level `$and` clauses: any `$or` clause inside
                // `$and` yields a valid superset for the whole conjunction.
                if let Some(Bson::Array(and_clauses)) = filter.get("$and") {
                    for clause in and_clauses {
                        if let Bson::Document(cdoc) = clause {
                            if let Some(hit) = self.plan_or_union_depth(cdoc, collation, depth + 1)
                            {
                                return Some(hit);
                            }
                        }
                    }
                }
                return None;
            }
        };
        let mut branch_plans: Vec<(String, Document, Document)> =
            Vec::with_capacity(branches.len());
        let mut deduped: Vec<u64> = Vec::new();
        let mut seen: HashSet<u64> = HashSet::new();
        let mut raw_keys = 0usize;
        for b in branches {
            let Bson::Document(bdoc) = b else {
                return None;
            };
            if let Some((name, key, ids)) = self.plan_best(bdoc, collation) {
                raw_keys += ids.len();
                for rid in ids {
                    if seen.insert(rid) {
                        deduped.push(rid);
                    }
                }
                branch_plans.push((name, key, bdoc.clone()));
            } else if let Some((nested_plans, ids, nested_keys)) =
                self.plan_or_union_depth(bdoc, collation, depth + 1)
            {
                raw_keys += nested_keys;
                for rid in ids {
                    if seen.insert(rid) {
                        deduped.push(rid);
                    }
                }
                branch_plans.extend(nested_plans);
            } else {
                return None;
            }
        }
        Some((branch_plans, deduped, raw_keys))
    }

    /// Resolve candidate record ids by honoring an explicit `IndexHint`.
    ///
    /// - `IndexHint::Natural` returns `None` (forcing a collection scan).
    /// - `IndexHint::Id` uses the `_id_` index (bounded by `filter` if it
    ///   constrains `_id`, otherwise a full scan of `id_index` in `_id` order).
    /// - `IndexHint::Named(name)` uses that exact secondary index (bounded by
    ///   `filter` when compatible, otherwise a full scan of that index in its
    ///   own key order; hidden indexes ARE usable when explicitly hinted).
    pub(super) fn plan_with_hint(
        &self,
        filter: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
        hint: &IndexHint,
    ) -> Option<(String, Document, Vec<u64>)> {
        match hint {
            IndexHint::Natural { .. } => None,
            IndexHint::Id => {
                let mut key_doc = Document::new();
                key_doc.insert("_id", Bson::Int32(1));
                let ids = filter
                    .and_then(|f| self.primary_key_candidates(f, collation))
                    .unwrap_or_else(|| self.id_index.values().copied().collect());
                Some(("_id_".to_string(), key_doc, ids))
            }
            IndexHint::Named(name) => {
                let spec = self.index_specs.get(name)?;
                let incomplete = self.incomplete_indexes.contains_key(&spec.name);
                if !incomplete && spec.collation.as_ref() == collation {
                    if let Some(f) = filter {
                        if let Some((_, ids)) = self.plan_for_spec(spec, f) {
                            return Some((spec.name.clone(), spec.key_document(), ids));
                        }
                    }
                }
                // Unconstrained walk of the hinted index in its key order.
                let ids = if !incomplete {
                    if let Some(entry) = self.indexes.get(&spec.name) {
                        let mut all = match entry {
                            IndexEntry::Tree(tree) => walk_index(tree, &[]),
                            IndexEntry::Flat(map) => walk_flat_index(map, &[]),
                        };
                        if spec.fields.len() == 1 && !spec.fields[0].1 {
                            all.reverse();
                        }
                        all
                    } else {
                        self.documents.keys().copied().collect()
                    }
                } else {
                    self.documents.keys().copied().collect()
                };
                Some((spec.name.clone(), spec.key_document(), ids))
            }
        }
    }
}
