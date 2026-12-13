//! Collection index creation and lookup.

use super::*;

impl CollectionState {
    /// Create a single-field secondary index (built from current docs).
    pub fn create_index(&mut self, field: &str, ascending: bool) {
        let mut key = Document::new();
        key.insert(field, if ascending { 1 } else { -1 });
        if let Some(spec) = IndexSpec::new(&key, None, None) {
            self.create_index_with_options(&spec);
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
        // mongod's build shape: generate every (key, record id) pair, SORT
        // the pairs (the Sorter stage), then bulk-load: each maximal run of
        // equal keys becomes ONE tree insertion with a bulk-built leaf. One
        // walk per distinct key, never the lookup-then-insert double walk
        // the incremental path pays on every unique key.
        let mut complete = true;
        let mut multikey = spec.multikey;
        let mut multikey_paths = spec.multikey_paths.clone();
        let mut fallback_keys = spec.fallback_keys;
        // The numeric types this build keys, for the covered lane's mask.
        let mut numeric_types = spec.numeric_types;
        let single = index_entry_is_flat(spec);
        let entry = if single {
            // The overwhelmingly common shape (and the _id index): keys are
            // the whole path, so pairs collect FLAT, one allocation per
            // key, and the sort compares keys directly instead of chasing
            // an arena of nested paths.
            let mut pairs: Vec<(Vec<u8>, u64)> = Vec::with_capacity(self.documents.len());
            for (rid, doc) in self.documents.iter() {
                numeric_types |= crate::collection::index_numeric_type_bit(spec, doc.as_bytes());
                match index_paths_raw(spec, doc.as_bytes()) {
                    Some(paths) => {
                        if paths.len() > 1 || doc_holds_indexed_array_raw(spec, doc.as_bytes()) {
                            multikey = true;
                            // mongod names the component that expanded.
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
            // The runs of equal keys are already in key order, so the leaves
            // land in one ascending array as they are grouped: the level is
            // built by writing it out, not by one map insertion per key.
            let mut leaves: Vec<(Vec<u8>, LeafIds)> = Vec::with_capacity(pairs.len());
            let mut i = 0;
            while i < pairs.len() {
                let mut j = i + 1;
                while j < pairs.len() && pairs[j].0 == pairs[i].0 {
                    j += 1;
                }
                let rids: Vec<u64> = pairs[i..j].iter().map(|(_, r)| *r).collect();
                let key = std::mem::take(&mut pairs[i].0);
                leaves.push((key, LeafIds::from_sorted_rids(&rids)));
                i = j;
            }
            IndexEntry::Flat(FlatIndex::from_sorted(leaves))
        } else {
            // Compound / wildcard / text builds: the generated key paths
            // live in one arena Vec so the sort borrows them, no per-pair
            // clone.
            let mut tree = IndexTree::default();
            let mut arena: Vec<Vec<Vec<u8>>> = Vec::with_capacity(self.documents.len());
            let mut flat: Vec<(u32, u64)> = Vec::with_capacity(self.documents.len());
            for (rid, doc) in self.documents.iter() {
                numeric_types |= crate::collection::index_numeric_type_bit(spec, doc.as_bytes());
                match index_paths_raw(spec, doc.as_bytes()) {
                    Some(paths) => {
                        if paths.len() > 1 || doc_holds_indexed_array_raw(spec, doc.as_bytes()) {
                            multikey = true;
                            // mongod names the component that expanded.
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
                tree.insert_path_bulk(&arena[flat[i].0 as usize], leaf);
                i = j;
            }
            IndexEntry::Tree(tree)
        };
        if !complete {
            // The initial build could not hold every document: the planner
            // must not narrow queries with it until it is rebuilt whole.
            self.incomplete_indexes.insert(spec.name.clone(), ());
        } else {
            self.incomplete_indexes.remove(&spec.name);
        }
        self.indexes.insert(spec.name.clone(), entry);
        let mut spec = spec.clone();
        spec.multikey = multikey;
        spec.multikey_paths = multikey_paths;
        spec.fallback_keys = fallback_keys;
        spec.numeric_types = numeric_types;
        let tspec = spec.text.clone();
        let spec_name = spec.name.clone();
        self.index_specs.insert(spec.name.clone(), spec);
        // Text postings: the inverted term index the `$text` queries ride.
        if let Some(tspec) = &tspec {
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
            self.text_postings.insert(spec_name, terms);
        }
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
        self.indexes.insert(
            name.to_string(),
            IndexEntry::Flat(FlatIndex::from_sorted(entries)),
        );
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
        if !spec.unique {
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
    /// bytes. The conflict document materializes only on the error path.
    pub fn unique_conflict_raw(
        &self,
        spec: &IndexSpec,
        bytes: &[u8],
        exclude: Option<u64>,
    ) -> Option<Document> {
        if !spec.unique {
            return None;
        }
        let paths = index_paths_raw(spec, bytes)?;
        let entry = self.indexes.get(&spec.name)?;
        for path in &paths {
            for rid in entry.ids_at_path(path) {
                if Some(rid) == exclude {
                    continue;
                }
                let doc = crate::raw::materialize_document(bytes).unwrap_or_default();
                return Some(dup_key_document(spec, &doc));
            }
        }
        None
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
        self.plan_best(filter, collation).map(|(_, _, ids)| ids)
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
        fn collation_safe(v: &Bson) -> bool {
            !matches!(v, Bson::String(_))
        }
        match filter.get("_id")? {
            v @ (Bson::String(_)
            | Bson::Int32(_)
            | Bson::Int64(_)
            | Bson::Double(_)
            | Bson::ObjectId(_)
            | Bson::Boolean(_)
            | Bson::DateTime(_)
            | Bson::Null) => {
                if collation.is_some() && !collation_safe(v) {
                    return None;
                }
                let key = IdKey::of(v);
                Some(
                    self.id_index
                        .get(&key)
                        .map(|r| vec![*r])
                        .unwrap_or_default(),
                )
            }
            Bson::Document(d) if d.len() == 1 && d.contains_key("$in") => {
                let Bson::Array(items) = d.get("$in")? else {
                    return None;
                };
                if collation.is_some() && items.iter().any(|v| !collation_safe(v)) {
                    return None;
                }
                let mut keys = items.iter().map(IdKey::of).collect::<Vec<_>>();
                keys.sort();
                keys.dedup();
                // Walk in index order: MongoDB's `$in` IXSCAN returns keys
                // in `_id` order regardless of the order of the input list.
                let out = self
                    .id_index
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
                if collation.is_some() && !collation_safe(v) {
                    return None;
                }
                let key = IdKey::of(v);
                Some(
                    self.id_index
                        .get(&key)
                        .map(|r| vec![*r])
                        .unwrap_or_default(),
                )
            }
            // A range over the `_id`: mongod rides the `_id_` index for it
            // (probed 9.0.9), and the walk's order is the `_id` order.
            Bson::Document(d) => {
                if collation.is_some() {
                    // A collated comparison is the collator's, not the
                    // encoding's: the `_id_` index cannot answer it.
                    return None;
                }
                if d.len() == 1 && (d.contains_key("$ne") || d.contains_key("$nin")) {
                    let excluded = match d.iter().next()? {
                        (op, value) if op == "$ne" => vec![value],
                        (op, Bson::Array(values)) if op == "$nin" => values.iter().collect(),
                        _ => return None,
                    };
                    let mut keys = excluded.iter().map(|v| IdKey::of(v)).collect::<Vec<_>>();
                    keys.sort();
                    keys.dedup();
                    Some(
                        self.id_index
                            .iter()
                            .filter(|(key, _)| keys.binary_search(key).is_err())
                            .map(|(_, rid)| *rid)
                            .collect(),
                    )
                } else {
                    self.id_range_candidates(d)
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
    fn id_range_candidates(&self, ops: &Document) -> Option<Vec<u64>> {
        let range = crate::id_range::parse(ops)?;
        // A range that holds no value has no bounds and no keys.
        if crate::id_range::is_empty(&range) {
            return Some(Vec::new());
        }
        let keys = crate::id_range::key_bounds(&range);
        let start: Bound<&[u8]> = match &keys.lower {
            Some((key, true)) => Bound::Included(key),
            Some((key, false)) => Bound::Excluded(key),
            None => Bound::Unbounded,
        };
        let end: Bound<&[u8]> = match &keys.upper {
            Some((key, true)) => Bound::Included(key),
            Some((key, false)) => Bound::Excluded(key),
            None => Bound::Unbounded,
        };
        let mut out = Vec::new();
        for (key, rid) in self
            .id_index
            .range::<(Bound<&[u8]>, Bound<&[u8]>), [u8]>((start, end))
        {
            // A comparison is bracketed by type: the range covers one
            // type's keys only.
            if let Some(tag) = keys.tag {
                if key.as_bytes().first() != Some(&tag) {
                    continue;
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
    ) -> Option<Vec<Arc<crate::raw::StoredDoc>>> {
        if !self.id_keys_simple {
            return None;
        }
        let Bson::Document(ops) = filter.get("_id")? else {
            return None;
        };
        let range = crate::id_range::parse(ops)?;
        let mut out = Vec::new();
        if crate::id_range::is_empty(&range) {
            return Some(out);
        }
        let keys = crate::id_range::key_bounds(&range);
        let start: Bound<&[u8]> = match &keys.lower {
            Some((key, true)) => Bound::Included(key),
            Some((key, false)) => Bound::Excluded(key),
            None => Bound::Unbounded,
        };
        let end: Bound<&[u8]> = match &keys.upper {
            Some((key, true)) => Bound::Included(key),
            Some((key, false)) => Bound::Excluded(key),
            None => Bound::Unbounded,
        };
        let skip = skip_n(skip);
        let limit = want_count(limit);
        let mut matched = 0usize;
        for (key, rid) in self.id_index.range::<_, [u8]>((start, end)) {
            if crate::deadline::exceeded() {
                break;
            }
            if keys
                .tag
                .is_some_and(|tag| key.as_bytes().first() != Some(&tag))
            {
                break;
            }
            let Some(doc) = self.documents.get(rid) else {
                continue;
            };
            if !filter_matches_bytes(doc.as_bytes(), filter, None, None) {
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
}
