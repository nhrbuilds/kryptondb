//! Collection scans, reads, counts, and distinct queries.

use super::*;

impl CollectionState {
    /// A sorted find served entirely by the sort-matching index's own order
    /// (mongod's index scan, backward for a descending sort, the tie order
    /// is the walk's, not a stable sort's). Unlimited: the walk re-verifies
    /// every candidate, so the result is complete, not a capped first batch.
    /// `None` when no index can serve this sort, the caller materializes
    /// and sorts instead.
    pub fn find_via_sort_index(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        skip: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Vec<Document>> {
        // Distance and full-text predicates order results themselves,
        // mongod serves those from geo/text plans, never a btree walk.
        if let Some(f) = filter {
            if f.keys()
                .any(|k| matches!(k.as_str(), "$near" | "$nearSphere" | "$text" | "$geoWithin"))
            {
                return None;
            }
        }
        let spec = self.index_matching_sort(sort, collation)?;
        self.find_via_ordered_index(filter, spec, sort, None, skip, collation, None)
    }

    /// Index-ordered top-N: walk the sort-matching index in its joint key
    /// order, re-verify each candidate with the full matcher, and stop once
    /// skip+limit matches are collected, no materializing or sorting of the
    /// remaining matches.
    ///
    /// Returns `None` to signal the caller must fall back to the generic path:
    /// a candidate sorts on an array field, where the index's per-element
    /// entries and the canonical sort of the array value itself disagree.
    fn find_via_ordered_index(
        &self,
        filter: Option<&Document>,
        spec: &IndexSpec,
        sort: &Document,
        limit: Option<i64>,
        skip: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
        proj: Option<&ParsedProjection>,
    ) -> Option<Vec<Document>> {
        // One walk, two materializations: the parsed lane clones each match's
        // parse out of the record arc, exactly as it did when it collected
        // parsed documents directly. A pure projection lifts the kept
        // paths off the bytes instead.
        self.find_via_ordered_index_arcs(filter, spec, Some(sort), limit, skip, collation)
            .map(|(arcs, _)| arcs.iter().map(|a| materialize_stored(a, proj)).collect())
    }

    /// [`Self::find_via_ordered_index`] handing back record arcs, the byte
    /// lane's ordered walk. Same admission gates, same order, same cap.
    /// The counts are what the walk read, fetched and returned, the numbers
    /// mongod's `executionStats` report for the plan.
    pub(super) fn find_via_ordered_index_arcs(
        &self,
        filter: Option<&Document>,
        spec: &IndexSpec,
        sort: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<(Vec<Arc<crate::raw::StoredDoc>>, WalkCounts)> {
        if self.incomplete_indexes.contains_key(&spec.name) {
            return None;
        }
        // A multikey index serves a SORTED walk only while the query does
        // not constrain the indexed field: mongod's planner then rides the
        // index (probed 8.3.9, `sort {a: 1}` over a multikey index plans
        // as a backward or forward IXSCAN with no SORT stage), and the walk
        // reproduces mongod's order because the first key a document is met
        // under IS its extreme element: the smallest for ascending, the
        // largest for descending. Once the query constrains the indexed
        // field, mongod plans a SORT stage over the index (probed: a filter
        // on `a` turns it into a SORT + IXSCAN), because the per-element
        // entries and the canonical sort of the array value itself
        // disagree. An UNSORTED walk has no canonical order to disagree
        // with: the entries stream in the index's own order and the
        // matcher re-checks every fetch.
        if spec.multikey && sort.is_some() {
            let constrained = filter
                .map(|f| spec.fields.iter().any(|(field, _)| f.contains_key(field)))
                .unwrap_or(false);
            if constrained {
                return None;
            }
        }
        // Collation gating: only a query whose collation equals the index's
        // may ride it (find_filtered skips this whole path for collated
        // queries anyway; the check keeps the contract local and exact).
        if spec.collation.as_ref() != collation {
            return None;
        }
        let entry = self.indexes.get(&spec.name)?;
        // Walk in the requested sort order; `index_matching_sort` already
        // admitted the index only when its components all match or all
        // invert. A filter-only range walks the index in its own stored
        // order, the candidates lane's enumeration order.
        let dirs: Vec<bool> = match sort {
            Some(s) => s.iter().map(|(_, v)| is_ascending(v)).collect(),
            None => vec![true; spec.fields.len()],
        };
        let mut constraints: Vec<ComponentConstraint> = Vec::new();
        if let Some(f) = filter {
            for (field, _) in &spec.fields {
                let Some(predicate) = f.get(field) else {
                    break;
                };
                let constraint = if spec.hashed_field.as_deref() == Some(field.as_str()) {
                    component_constraint_hashed(predicate, spec.collation.as_deref())
                } else {
                    component_constraint_collated(predicate, spec.collation.as_deref())
                };
                let Some(constraint) = constraint else {
                    break;
                };
                constraints.push(constraint);
            }
        }
        let mut ids: Vec<u64> = Vec::new();
        let skip_n = skip_n(skip);
        let want = want_count(limit);
        // The walk reads the index until the PAGE is full, mongod's plan
        // for a sorted find: the limit caps the documents the walk
        // returns, not the entries it reads (probed 8.3.9: a find with a
        // filter on another field reads 9997 index entries to return 100
        // documents). So the walk's cap is on the entries read, and when
        // the page is not full the walk reads on.
        let mut cap = match want {
            Some(w) => skip_n.saturating_add(w),
            None => usize::MAX,
        };
        let mut out: Vec<Arc<crate::raw::StoredDoc>> = Vec::new();
        let mut seen: HashSet<u64> = HashSet::new();
        let mut matched = 0usize;
        let mut fetched = 0usize;
        let mut checked = 0usize;
        loop {
            ids.clear();
            let end = walk_index_ordered(entry, &constraints, &dirs, cap, &mut ids);
            // Only the entries this round adds are checked: the walk always
            // starts at the top of the index, so the ones before are the
            // ones already checked.
            for rid in ids[checked.min(ids.len())..].iter().copied() {
                if !seen.insert(rid) {
                    continue;
                }
                let Some(doc) = self.documents.get(&rid) else {
                    continue;
                };
                fetched += 1;
                if let Some(f) = filter {
                    if !filter_matches_bytes(doc.as_bytes(), f, spec.collation.as_deref()) {
                        continue;
                    }
                }
                if matched >= skip_n {
                    out.push(doc.clone());
                    if let Some(w) = want {
                        if out.len() >= w {
                            let counts = WalkCounts {
                                keys_examined: seen.len(),
                                docs_examined: fetched,
                                n_returned: out.len(),
                            };
                            return Some((out, counts));
                        }
                    }
                }
                matched += 1;
            }
            checked = ids.len();
            match end {
                // The index ended: the result is complete, not a short
                // page, mongod returns what matched, too.
                WalkEnd::Complete => {
                    let counts = WalkCounts {
                        keys_examined: seen.len(),
                        docs_examined: fetched,
                        n_returned: out.len(),
                    };
                    return Some((out, counts));
                }
                // The order the walk read is not the canonical one: the
                // caller must sort in memory instead.
                WalkEnd::Incomplete => return None,
                // The cap stopped the walk: read on.
                WalkEnd::Stopped => {
                    cap = cap.saturating_mul(4).max(skip_n.saturating_add(1));
                }
            }
        }
    }

    pub fn find(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
    ) -> Vec<Document> {
        self.find_with_opts(filter, limit, skip, None, None, None)
    }

    /// Find with sort/projection and the query's collation. When `collation`
    /// is `Some`, matching and in-memory sorting are locale-aware: string
    /// comparisons go through the collator, the index-ordered top-N path is
    /// skipped, and only indexes whose collation equals the query's may
    /// narrow or order the result.
    pub fn find_with_opts(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        projection: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Vec<Document> {
        self.find_with_opts_extras(
            filter,
            limit,
            skip,
            sort,
            projection,
            collation,
            &QueryExtras::default(),
        )
    }

    /// [`CollectionState::find_with_opts`] with the collection's full-text and
    /// geospatial predicates.
    #[allow(clippy::too_many_arguments)]
    pub fn find_with_opts_extras(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        projection: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
        extras: &QueryExtras,
    ) -> Vec<Document> {
        // A pure include/exclude projection lifts the kept paths off the
        // record bytes as each lane materializes, so a document the
        // projection trims never parses whole. A `$slice`/`$elemMatch`/
        // positional/`$meta` term keeps the parsed lane below.
        let parsed_proj = projection.map(parse_projection);
        let pure = parsed_proj
            .as_ref()
            .filter(|p| p.specials.is_empty() && !p.has_positional);
        let mut out = self.find_filtered(filter, limit, skip, sort, collation, extras, pure);
        if let Some(p) = projection {
            let metas = projection_metas(p);
            if metas.has_sort_key {
                let fields: Vec<String> = sort
                    .map(|s| s.keys().cloned().collect())
                    .unwrap_or_default();
                for doc in out.iter_mut() {
                    let key: Vec<Bson> = fields
                        .iter()
                        .map(|f| doc.get(f).cloned().unwrap_or(Bson::Null))
                        .collect();
                    doc.insert(SORT_KEY_FIELD, Bson::Array(key));
                }
            }
            if metas.has_index_key {
                if let Some(key) = self.meta_index_key(filter, sort, collation) {
                    for doc in out.iter_mut() {
                        let mut ik = Document::new();
                        for (field, _) in &key {
                            ik.insert(field.clone(), doc.get(field).cloned().unwrap_or(Bson::Null));
                        }
                        doc.insert(INDEX_KEY_FIELD, Bson::Document(ik));
                    }
                }
            }
            if pure.is_none() {
                out = project_docs_with_filter(out, p, filter);
            }
        }
        out
    }

    /// The index key document a find would have used, for `$meta: "indexKey"`.
    fn meta_index_key(
        &self,
        filter: Option<&Document>,
        sort: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Document> {
        if let Some(sort) = sort {
            if let Some(spec) = self.index_matching_sort(sort, collation) {
                return Some(spec.key_document());
            }
        }
        if collation.is_none() {
            if let Some(f) = filter {
                if let Some((name, key, _)) = self.plan_best(f, None) {
                    let _ = name;
                    return Some(key);
                }
            }
        }
        None
    }

    /// The byte lane for finds: `Some(arcs)` when the query is served
    /// without materializing a single match, the index-ordered walk, index
    /// candidates, or a plain collection scan, each handing back the record
    /// store's own arcs (mongod's FETCH stage passes `BSONObj`s straight to
    /// the reply). `None` sends the caller to the parsed lanes: collated
    /// queries, `$natural` order, in-memory sorts (the top-k keys are parsed
    /// values), text/geo predicates, anything the byte views don't cover.
    /// An absent limit means every match, the materialized lane's contract.
    pub(crate) fn find_arcs(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<Vec<Arc<crate::raw::StoredDoc>>> {
        if collation.is_some() {
            return None;
        }
        let natural = sort.and_then(|s| {
            (s.len() == 1 && s.contains_key("$natural"))
                .then(|| natural_dir_is_negative(s.get("$natural")))
        });
        if natural.is_some() {
            return None;
        }
        // Text and geo predicates plan against indexes and score parsed
        // documents, their lanes stay parsed.
        let extras = self.plan_extras(filter).ok()?;
        if extras.text.is_some() || extras.geo.is_some() {
            return None;
        }
        if sort.is_none() {
            if let Some(f) = filter {
                if let Some(arcs) = self.find_id_range_arcs(f, limit, skip) {
                    return Some(arcs);
                }
            }
        }
        let skip_count = skip_n(skip);
        let want = match limit {
            Some(l) if l > 0 => Some(l as usize),
            _ => None,
        };
        // 1) A sort an index can serve IS the walk (find_filtered's first
        // gate). A sort nothing serves orders the record handles by their
        // encoded keys, the cursor pages the ordered handles, so a no-limit
        // sort never materializes the whole result set before paging.
        if let Some(sort_doc) = sort {
            return match self.index_matching_sort(sort_doc, None) {
                Some(spec) => self
                    .find_via_ordered_index_arcs(filter, &spec, Some(sort_doc), limit, skip, None)
                    .map(|(arcs, _)| arcs),
                None => self.page_sorted_handles(filter, sort_doc, &extras, skip_count, want),
            };
        }
        // 2) The streaming range lane: a filter an index constrains,
        // without a sort, reads the index in its own order and fetches as
        // it goes, stopping once the page is full, so a range over 250k
        // keys that wants 10k documents reads 10k entries, not the whole
        // index (the candidates lane below enumerates every candidate
        // before the first document materializes). Same re-verify
        // contract: the matcher answers every fetch, so the result set is
        // the candidates lane's.
        if let Some(f) = filter {
            if let Some((_depth, spec)) = self.best_spec_depth(f, None) {
                if let Some((arcs, _)) =
                    self.find_via_ordered_index_arcs(Some(f), &spec, None, limit, skip, None)
                {
                    return Some(arcs);
                }
            }
        }
        // 3) Index candidates: every candidate is re-checked with the full
        // matcher, exactly like the parsed lane, but a match pushes the
        // record's arc instead of a clone.
        if let Some(f) = filter {
            if let Some(mut ids) = self.index_candidates(f, None) {
                let mut seen: HashSet<u64> = HashSet::new();
                ids.retain(|k| seen.insert(*k));
                let mut out: Vec<Arc<crate::raw::StoredDoc>> = Vec::new();
                let mut matched = 0usize;
                for rid in ids {
                    if crate::deadline::exceeded() {
                        break;
                    }
                    let Some(doc) = self.documents.get(&rid) else {
                        continue;
                    };
                    if !filter_matches_bytes(doc.as_bytes(), f, None) {
                        continue;
                    }
                    matched += 1;
                    if matched > skip_count {
                        out.push(doc.clone());
                        if let Some(w) = want {
                            if out.len() >= w {
                                break;
                            }
                        }
                    }
                }
                return Some(out);
            }
        }
        // 3) The plain collection scan, in record order.
        let mut out: Vec<Arc<crate::raw::StoredDoc>> = Vec::new();
        let mut skipped = 0usize;
        for doc in self.documents.values() {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(doc.as_bytes(), f, None, &extras) {
                    continue;
                }
            }
            if skipped < skip_count {
                skipped += 1;
                continue;
            }
            out.push(doc.clone());
            if let Some(w) = want {
                if out.len() >= w {
                    break;
                }
            }
        }
        Some(out)
    }

    fn find_filtered(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
        extras: &QueryExtras,
        proj: Option<&ParsedProjection>,
    ) -> Vec<Document> {
        // `{$natural: 1|-1}` orders by the insertion sequence (or its
        // reverse). No index can serve it, so it is resolved from sequence
        // numbers after filtering; the command layer rejects it combined
        // with other sort fields, like mongod.
        let natural = sort.and_then(|s| {
            if s.len() == 1 && s.contains_key("$natural") {
                Some(natural_dir_is_negative(s.get("$natural")))
            } else {
                None
            }
        });
        // The byte projector answers plain queries only: a `$natural` sort
        // keys off the record's `_id` (a projection may drop it), and
        // text/geo carry score fields beside the parsed document.
        let proj = if natural.is_some() || extras.text.is_some() || extras.geo.is_some() {
            None
        } else {
            proj
        };
        let sort = match natural {
            Some(_) => None,
            None => sort,
        };
        // `$near` orders the results by distance; a requested sort cannot
        // override it (mongod sorts a `$near` query by distance).
        let near = match &extras.geo {
            Some(plan) => matches!(plan.op, GeoOp::Near { .. }),
            None => false,
        };
        let coll = collation.map(|c| c.as_ref());
        // One collation normalization per query, not per document.
        let normalized;
        let filter = match (filter, coll) {
            (Some(f), Some(_)) => {
                normalized = collated_filter_form(f);
                Some(&normalized)
            }
            (f, _) => f,
        };
        // Index-ordered top-N: when the requested sort is exactly an index's
        // key pattern, the index walk IS the sort, stop at skip+limit
        // instead of materializing and sorting every match. A collated query
        // sorts in memory instead: the walk order is the index's collation,
        // and staying off the path keeps every collated sort in one place.
        // Full-text and geospatial predicates are not btree predicates, so
        // they never take the index paths.
        let plain = extras.text.is_none() && extras.geo.is_none();
        if collation.is_none() && plain {
            if let Some(sort) = sort {
                if let Some(spec) = self.index_matching_sort(sort, None) {
                    if let Some(ordered) =
                        self.find_via_ordered_index(filter, spec, sort, limit, skip, None, proj)
                    {
                        return ordered;
                    }
                }
            }
        }
        // The streaming range lane: a filter an index constrains, without a
        // sort, reads the index in its own order and fetches as it goes,
        // stopping once the page is full, so a range over 250k keys that
        // wants 10k documents reads 10k entries, not the whole index (the
        // candidates lane below enumerates every candidate before the first
        // document materializes). Same re-verify contract: the matcher
        // answers every fetch, so the result set is the candidates lane's.
        if plain && coll.is_none() && sort.is_none() && !near && natural.is_none() {
            if let Some(f) = filter {
                if let Some(arcs) = self.find_id_range_arcs(f, limit, skip) {
                    return arcs.iter().map(|a| materialize_stored(a, proj)).collect();
                }
                if let Some((_depth, spec)) = self.best_spec_depth(f, collation) {
                    if let Some((arcs, _)) =
                        self.find_via_ordered_index_arcs(filter, spec, None, limit, skip, None)
                    {
                        return arcs.iter().map(|a| materialize_stored(a, proj)).collect();
                    }
                }
            }
        }
        // Index fast path: candidate generation only. Every candidate is
        // re-checked with the full matcher so indexed and non-indexed results
        // are identical (arrays, missing fields, cross-type numbers).
        if plain {
            if let Some(f) = filter {
                if let Some(mut ids) = self.index_candidates(f, collation) {
                    // De-duplicate multikey/$in candidates.
                    let mut seen: HashSet<u64> = HashSet::new();
                    ids.retain(|k| seen.insert(*k));
                    let mut docs = Vec::with_capacity(ids.len());
                    for rid in ids {
                        if crate::deadline::exceeded() {
                            break;
                        }
                        if let Some(doc) = self.documents.get(&rid) {
                            if filter_matches_bytes(doc.as_bytes(), f, coll) {
                                docs.push(materialize_stored(doc, proj));
                            }
                        }
                    }
                    if let Some(desc) = natural {
                        let ordered = natural_order(self, docs, desc);
                        return page_docs(ordered, limit, skip, None, coll);
                    }
                    return page_docs(docs, limit, skip, sort, coll);
                }
            }
        }
        // Collection scan. A `$text` query with postings touches only the
        // candidate documents (a superset of the matches; the matcher
        // re-checks each one), the whole-collection tokenization ran per
        // query before. The scan rides the stored records: a candidate the
        // filter rejects (or a pure projection drops) never parses.
        let scan: Box<dyn Iterator<Item = &Arc<crate::raw::StoredDoc>> + '_> = match &extras.text {
            Some(plan) if plan.candidates.is_some() => {
                let cands = plan.candidates.as_ref().expect("candidates");
                Box::new(cands.iter().filter_map(|dk| {
                    self.id_index
                        .get(dk.as_slice())
                        .and_then(|rid| self.documents.get(rid))
                }))
            }
            _ => Box::new(self.documents.values()),
        };
        let sorting = sort.is_some() || natural.is_some() || near;
        let skip_n = skip_n(skip);
        let want = want_n(limit);
        // The byte-lane sort: a collection scan that sorts rides the stored
        // bytes, the filter matches raw, every candidate's sort keys encode
        // once, and only the returned page materializes. Collated, `$meta`,
        // `$near` and `$natural` sorts keep the parsed lane (the collator
        // orders strings; the score and the distance live beside the parsed
        // document).
        if plain && coll.is_none() && !near {
            if let Some(s) = sort {
                let meta_sort = s
                    .iter()
                    .any(|(_, d)| matches!(d, Bson::Document(m) if m.contains_key("$meta")));
                if !meta_sort {
                    if let Some(docs) =
                        self.find_sorted_bytes(filter, s, extras, skip_n, want, proj)
                    {
                        return docs;
                    }
                }
                // A `$meta` term or a record the byte reader could not
                // encode falls through.
            }
        }
        // Top-k: with a sort and a small limit only skip+limit documents can
        // be returned, keep the k best by the sort key instead of
        // materializing and sorting every match (mongod's top-k sort; the
        // audit's 8x full-sort gap). `$near` orders by distance and a huge
        // k is just the full sort, so both stay on the old path.
        let topk_limit = if sorting && !near && limit.map(|l| l > 0).unwrap_or(false) {
            let k = skip_n + want;
            (k <= 4096).then_some(k)
        } else {
            None
        };
        let dirs: Vec<bool> = sort
            .map(|s| {
                s.iter()
                    .map(|(_, dir)| {
                        !matches!(dir, Bson::Document(meta) if meta.contains_key("$meta"))
                            && match dir {
                                Bson::Int32(v) => *v < 0,
                                Bson::Int64(v) => *v < 0,
                                Bson::Double(v) => *v < 0.0,
                                _ => false,
                            }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut topk: Vec<(Vec<(bool, Bson)>, Document)> = Vec::new();
        let mut out = Vec::new();
        let mut skipped = 0usize;
        for doc in scan {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(doc.as_bytes(), f, coll, extras) {
                    continue;
                }
            }
            if !sorting {
                if skipped < skip_n {
                    skipped += 1;
                    continue;
                }
            }
            if let Some(k) = topk_limit {
                // Key the BORROWED document, a clone is paid only for the
                // k survivors, never for a document the heap evicts.
                let held = doc.parse();
                let score = extras.text.as_ref().map(|plan| score_for(plan, held));
                let key = topk_key(held, sort.expect("sorting"), coll, score);
                if topk.len() == k {
                    // Drop the LAST occurrence of the maximum: a stable sort
                    // would place it beyond the cut.
                    let mut worst = topk.len() - 1;
                    for i in (0..worst).rev() {
                        if topk_cmp(
                            coll,
                            &dirs,
                            (&topk[i].0, &topk[i].1),
                            (&topk[worst].0, &topk[worst].1),
                        ) == std::cmp::Ordering::Greater
                        {
                            worst = i;
                        }
                    }
                    let (wk, wd) = &topk[worst];
                    if topk_cmp(coll, &dirs, (&key, held), (wk, wd)) != std::cmp::Ordering::Less {
                        // Not better than the worst kept entry: dropped.
                        // ("Better" always sorts before it; ties keep the
                        // earlier document, like the stable sort.)
                        continue;
                    }
                    topk.remove(worst);
                }
                let mut owned = held.clone();
                if let Some(score) = score {
                    owned.insert(TEXT_SCORE_FIELD, Bson::Double(score));
                }
                topk.push((key, owned));
                continue;
            }
            out.push(materialize_stored(doc, proj));
            if !sorting && out.len() >= want {
                break;
            }
        }
        if topk_limit.is_some() {
            topk.sort_by(|a, b| topk_cmp(coll, &dirs, (&a.0, &a.1), (&b.0, &b.1)));
            let docs: Vec<Document> = topk.into_iter().map(|(_, d)| d).collect();
            return page_docs(docs, limit, skip, None, None);
        }
        // The text score travels with the document so the projection and the
        // sort can use it (`$meta: "textScore"`).
        if let Some(plan) = &extras.text {
            for doc in out.iter_mut() {
                let score = score_for(plan, doc);
                doc.insert(TEXT_SCORE_FIELD, Bson::Double(score));
            }
        }
        if near {
            if let Some(plan) = &extras.geo {
                out.sort_by(|a, b| {
                    let da = geo_distance(a, plan).unwrap_or(f64::INFINITY);
                    let db = geo_distance(b, plan).unwrap_or(f64::INFINITY);
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            return page_docs(out, limit, skip, None, coll);
        }
        if let Some(desc) = natural {
            let ordered = natural_order(self, out, desc);
            page_docs(ordered, limit, skip, None, coll)
        } else if sort.is_some() {
            page_docs(out, limit, skip, sort, coll)
        } else {
            out
        }
    }

    /// Return all matching documents without the find batch cap (aggregation).
    pub fn find_all(
        &self,
        filter: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Vec<Document> {
        self.find_all_extras(filter, collation, &QueryExtras::default())
    }

    /// [`CollectionState::find_all`] with the collection's full-text and
    /// geospatial predicates.
    pub fn find_all_extras(
        &self,
        filter: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
        extras: &QueryExtras,
    ) -> Vec<Document> {
        // The no-limit find path shares `find_filtered`'s indexed fast
        // path, an equality query rides the best index (a hashed index's
        // empty bounds then return nothing, exactly like mongod), but it
        // is NOT capped at one batch: aggregation sources and distinct read
        // everything. Only text/geo queries keep the full scan.
        if extras.text.is_none() && extras.geo.is_none() {
            if let Some(f) = filter {
                if let Some(mut ids) = self.index_candidates(f, collation) {
                    let mut seen: HashSet<u64> = HashSet::new();
                    ids.retain(|k| seen.insert(*k));
                    let coll = collation.map(|c| c.as_ref());
                    let mut out = Vec::with_capacity(ids.len());
                    for rid in ids {
                        if crate::deadline::exceeded() {
                            break;
                        }
                        if let Some(doc) = self.documents.get(&rid) {
                            if filter_matches_extras_bytes(doc.as_bytes(), f, coll, extras) {
                                out.push(doc.parse().clone());
                            }
                        }
                    }
                    return out;
                }
            }
        }
        let coll = collation.map(|c| c.as_ref());
        let normalized;
        let filter = match (filter, coll) {
            (Some(f), Some(_)) => {
                normalized = collated_filter_form(f);
                Some(&normalized)
            }
            (f, _) => f,
        };
        let mut out = Vec::new();
        let scan: Box<dyn Iterator<Item = &Document> + '_> = match &extras.text {
            Some(plan) if plan.candidates.is_some() => {
                let cands = plan.candidates.as_ref().expect("candidates");
                Box::new(cands.iter().filter_map(|dk| self.get_by_dk(dk)))
            }
            _ => Box::new(self.documents.values().map(|d| d.parse())),
        };
        for doc in scan {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras(doc, f, coll, extras) {
                    continue;
                }
            }
            out.push(doc.clone());
        }
        if let Some(plan) = &extras.text {
            for doc in out.iter_mut() {
                let score = score_for(plan, doc);
                doc.insert(TEXT_SCORE_FIELD, Bson::Double(score));
            }
        }
        out
    }

    /// The no-limit sorted scan over stored bytes: every match as a record
    /// handle, ordered by the encoded sort keys, the caller materializes
    /// (and pages) afterwards. `None` falls back to the parsed lane (a
    /// `$meta` term the encoded keys cannot carry, or a value the byte
    /// reader could not encode). Collation-free by construction, like
    /// [`Self::find_sorted_bytes`].
    pub(crate) fn scan_sorted_bytes(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        extras: &QueryExtras,
    ) -> Option<Vec<std::sync::Arc<crate::raw::StoredDoc>>> {
        let dirs: std::sync::Arc<[bool]> = sort
            .iter()
            .map(|(_, dir)| match dir {
                Bson::Int32(v) => Some(*v < 0),
                Bson::Int64(v) => Some(*v < 0),
                Bson::Double(v) => Some(*v < 0.0),
                _ => None, // a `$meta` term: the score lives beside the parsed document
            })
            .collect::<Option<Vec<bool>>>()?
            .into();
        let mut all: Vec<TopKEntry> = Vec::new();
        for doc in self.documents.values() {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(doc.as_bytes(), f, None, extras) {
                    continue;
                }
            }
            let keys = sort_keys_bytes(doc.as_bytes(), sort, &dirs)?;
            all.push(TopKEntry {
                keys,
                doc: doc.clone(),
                seq: 0,
                dirs: dirs.clone(),
            });
        }
        all.sort();
        Some(all.into_iter().map(|e| e.doc).collect())
    }

    /// The collection scan's sort, as ordered record handles: candidates
    /// filtered raw, keyed once, and, when the caller wants a small page,
    /// a top-k of handles kept (keeping one is an `Arc` bump; the survivors
    /// are the only candidates a page can still name). A page past the top-k
    /// cut orders every match and trims afterwards, and the streaming cursor
    /// drains the ordered handles without a parse, so a no-limit sort never
    /// materializes the whole result set before paging. `None` falls back to
    /// the parsed lane, for a `$meta` term (the score lives beside the parsed
    /// document) or a value the byte reader could not encode.
    ///
    /// Collation-free by construction, like [`Self::find_sorted_bytes`].
    fn page_sorted_handles(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        extras: &QueryExtras,
        skip_count: usize,
        want: Option<usize>,
    ) -> Option<Vec<Arc<crate::raw::StoredDoc>>> {
        // Every sort value must be a plain direction: anything else (a
        // `$meta` term above all) stays on the parsed lane.
        let dirs: std::sync::Arc<[bool]> = sort
            .iter()
            .map(|(_, dir)| match dir {
                Bson::Int32(v) => Some(*v < 0),
                Bson::Int64(v) => Some(*v < 0),
                Bson::Double(v) => Some(*v < 0.0),
                _ => None,
            })
            .collect::<Option<Vec<bool>>>()?
            .into();
        let topk = want.map(|w| skip_count + w).filter(|k| *k <= 4096);
        let mut heap: std::collections::BinaryHeap<TopKEntry> = std::collections::BinaryHeap::new();
        let mut all: Vec<TopKEntry> = Vec::new();
        let mut seq: u64 = 0;
        for doc in self.documents.values() {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(doc.as_bytes(), f, None, extras) {
                    continue;
                }
            }
            let keys = sort_keys_bytes(doc.as_bytes(), sort, &dirs)?;
            let entry = TopKEntry {
                keys,
                doc: doc.clone(),
                seq,
                dirs: dirs.clone(),
            };
            seq += 1;
            if let Some(k) = topk {
                if heap.len() == k {
                    // The root is the worst kept entry, the one a stable
                    // sort would place last (largest in sort order, and
                    // among equals the latest inserted). Anything that does
                    // not strictly beat it is dropped, so ties keep the
                    // earlier document, like the stable sort.
                    let worse = entry.cmp(heap.peek().expect("full"));
                    if worse != std::cmp::Ordering::Less {
                        continue;
                    }
                    heap.pop();
                }
                heap.push(entry);
            } else {
                all.push(entry);
            }
        }
        let mut ordered = if topk.is_some() {
            // Ascending in sort order, ties in insertion order, the
            // stable sort's output, straight out of the heap.
            heap.into_sorted_vec()
        } else {
            all.sort();
            all
        };
        Some(
            ordered
                .drain(..)
                .skip(skip_count)
                .take(want.unwrap_or(usize::MAX))
                .map(|e| e.doc)
                .collect(),
        )
    }

    /// The collection scan's sort, over stored bytes: candidates filtered
    /// raw, keyed once, ordered by the encoded keys, and only the returned
    /// page materialized, so a document the sort drops never becomes a
    /// `Document` at all. With a bounded limit the scan keeps a top-k of
    /// record handles (keeping one is an `Arc` bump; the survivors are the
    /// only parses). `None` falls back to the parsed lane, for a value the
    /// byte reader could not encode.
    ///
    /// Collation-free by construction (the collator orders strings the
    /// encoded keys cannot): the caller routes collated, `$meta`, `$near`
    /// and `$natural` sorts to the parsed lane.
    fn find_sorted_bytes(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        extras: &QueryExtras,
        skip_count: usize,
        want: usize,
        proj: Option<&ParsedProjection>,
    ) -> Option<Vec<Document>> {
        let dirs: std::sync::Arc<[bool]> = sort
            .iter()
            .map(|(_, dir)| match dir {
                Bson::Int32(v) => *v < 0,
                Bson::Int64(v) => *v < 0,
                Bson::Double(v) => *v < 0.0,
                _ => false,
            })
            .collect();
        let topk = (skip_count + want <= 4096).then_some(skip_count + want);
        let mut heap: std::collections::BinaryHeap<TopKEntry> = std::collections::BinaryHeap::new();
        let mut all: Vec<TopKEntry> = Vec::new();
        let mut seq: u64 = 0;
        for doc in self.documents.values() {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(doc.as_bytes(), f, None, extras) {
                    continue;
                }
            }
            let keys = sort_keys_bytes(doc.as_bytes(), sort, &dirs)?;
            let entry = TopKEntry {
                keys,
                doc: doc.clone(),
                seq,
                dirs: dirs.clone(),
            };
            seq += 1;
            if let Some(k) = topk {
                if heap.len() == k {
                    // The root is the worst kept entry, the one a stable
                    // sort would place last (largest in sort order, and
                    // among equals the latest inserted). Anything that does
                    // not strictly beat it is dropped, so ties keep the
                    // earlier document, like the stable sort.
                    let worse = entry.cmp(heap.peek().expect("full"));
                    if worse != std::cmp::Ordering::Less {
                        continue;
                    }
                    heap.pop();
                }
                heap.push(entry);
            } else {
                all.push(entry);
            }
        }
        let mut ordered = if topk.is_some() {
            // Ascending in sort order, ties in insertion order, the
            // stable sort's output, straight out of the heap.
            heap.into_sorted_vec()
        } else {
            all.sort();
            all
        };
        ordered.shrink_to_fit();
        Some(
            ordered
                .into_iter()
                .skip(skip_count)
                .take(want)
                .map(|e| materialize_stored(&e.doc, proj))
                .collect(),
        )
    }

    /// mongod's COUNT_SCAN: the number of documents matching `filter` when
    /// one index's leading components fully cover it, or `None` when no
    /// index gives an entry-exact answer.
    ///
    /// Exactness contract, tighter than the find planner's, because a count
    /// cannot re-check candidates with the matcher without paying the very
    /// cost the scan avoids:
    /// - every filter field resolves to a count-safe constraint (scalar
    ///   equality, `$in` or a type-bracketed range, see
    ///   [`Self::count_constraint`]);
    /// - no filter field is left unconstrained, or a document could match
    ///   the remainder without sitting under the prefix;
    /// - sparse, partial, collated, hashed, wildcard, geo and text indexes
    ///   stay off the path: their entry sets answer a narrower question
    ///   than the filter asks (a sparse compound index drops documents
    ///   missing an unconstrained component; a partial index drops
    ///   non-matching ones);
    /// - a multikey index deduplicates entries per record id (mongod's
    ///   COUNT_SCAN RecordId dedupe); a clean index trusts one entry per
    ///   document;
    /// - range constraints stand down once the index ever held a
    ///   fallback-encoded key (raw BSON bytes that can start with any byte).
    fn count_via_index(&self, filter: &Document) -> Option<usize> {
        // The implicit `_id_` index, the store itself. Never multikey
        // (mongod rejects an array `_id`); ranges stand down once a
        // fallback-encoded `_id` entered the store.
        if filter.len() == 1 {
            if let Some(predicate) = filter.get("_id") {
                if let Some(constraint) = Self::count_constraint(predicate) {
                    match constraint {
                        ComponentConstraint::Exact(key) => {
                            return Some(usize::from(self.id_index.contains_key(key.as_slice())));
                        }
                        ComponentConstraint::OneOf(keys) => {
                            return Some(
                                keys.iter()
                                    .filter(|k| self.id_index.contains_key(k.as_slice()))
                                    .count(),
                            );
                        }
                        ComponentConstraint::Range { lower, upper } => {
                            if self.id_keys_simple {
                                let lo: Bound<&[u8]> = bound_ref(&lower);
                                let hi: Bound<&[u8]> = bound_ref(&upper);
                                return Some(self.id_index.range::<_, [u8]>((lo, hi)).count());
                            }
                        }
                    }
                }
            }
        }
        let mut best: Option<(usize, usize)> = None;
        for spec in self.index_specs.values() {
            if self.incomplete_indexes.contains_key(&spec.name)
                || spec.hidden
                || spec.collation.is_some()
                || spec.sparse
                || spec.partial_filter.is_some()
                || spec.wildcard_prefix.is_some()
                || spec.geo.is_some()
                || spec.text.is_some()
                || spec.hashed_field.is_some()
            {
                continue;
            }
            let Some(entry) = self.indexes.get(&spec.name) else {
                continue;
            };
            let mut constraints: Vec<ComponentConstraint> = Vec::new();
            for (field, _) in &spec.fields {
                let Some(predicate) = filter.get(field) else {
                    break;
                };
                let Some(constraint) = Self::count_constraint(predicate) else {
                    break;
                };
                constraints.push(constraint);
            }
            // Full coverage: every filter field must be a constrained
            // component, or a document could match the unconstrained
            // remainder without sitting under the prefix.
            if constraints.is_empty() || constraints.len() != filter.len() {
                continue;
            }
            if constraints
                .iter()
                .any(|c| matches!(c, ComponentConstraint::Range { .. }))
                && spec.fallback_keys
            {
                continue;
            }
            let n = if spec.multikey {
                // Repeated entries need the per-record-id dedupe, and dedupe
                // needs to see every id: materialize (mongod's COUNT_SCAN
                // RecordId dedupe), but never fetch a document.
                let ids = match entry {
                    IndexEntry::Tree(tree) => walk_index(tree, &constraints),
                    IndexEntry::Flat(map) => walk_flat_index(map, &constraints),
                };
                let mut seen: HashSet<u64> = HashSet::with_capacity(ids.len());
                ids.iter().filter(|k| seen.insert(**k)).count()
            } else {
                match entry {
                    IndexEntry::Tree(tree) => count_entries_at(tree, &constraints),
                    IndexEntry::Flat(map) => count_entries_flat(map, &constraints),
                }
            };
            if best
                .as_ref()
                .map(|(d, _)| constraints.len() > *d)
                .unwrap_or(true)
            {
                best = Some((constraints.len(), n));
            }
        }
        best.map(|(_, n)| n)
    }

    /// The COUNT_SCAN constraint for one filter predicate, or `None` when
    /// entry semantics could differ from matcher semantics.
    ///
    /// Exact shapes:
    /// - bare scalar equality, numeric (all numeric types encode to one
    ///   order-preserving key, cross-type equal), string, ObjectId, boolean,
    ///   date, in bare or `$eq` form;
    /// - `$in` over such scalars (keys deduplicated: equal values of
    ///   different numeric types encode identically);
    /// - `$gt`/`$gte`/`$lt`/`$lte` (and a mix, ANDed like the matcher) over
    ///   numeric/string/ObjectId/boolean/date bounds, byte-bracketed to the
    ///   bound's type tag so no other type leaks in, mongod's type
    ///   bracketing.
    ///
    /// `$exists`, null (a missing field and an explicit null are different
    /// questions through entries and the matcher), arrays and documents
    /// (whole-array/document equality has no entry), `$ne`/`$nin`, `$not`,
    /// regexes and type operators all return `None`, and the count falls
    /// back to candidates plus the matcher.
    fn count_constraint(predicate: &Bson) -> Option<ComponentConstraint> {
        fn count_scalar(v: &Bson) -> bool {
            matches!(
                v,
                Bson::Int32(_)
                    | Bson::Int64(_)
                    | Bson::Double(_)
                    | Bson::Decimal128(_)
                    | Bson::String(_)
                    | Bson::ObjectId(_)
                    | Bson::Boolean(_)
                    | Bson::DateTime(_)
            )
        }
        // The tag a range bound brackets to. NaN and Decimal128 bounds stay
        // off ranges (a NaN bound matches nothing in the matcher but would
        // bracket every numeric here; decimal NaN is not worth detecting).
        fn range_tag(v: &Bson) -> Option<u8> {
            match v {
                Bson::Double(d) if d.is_nan() => None,
                Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) => {
                    Some(crate::document::TAG_NUMBER)
                }
                Bson::String(_) => Some(crate::document::TAG_STRING),
                Bson::ObjectId(_) => Some(crate::document::TAG_OBJECT_ID),
                Bson::Boolean(_) => Some(crate::document::TAG_BOOLEAN),
                Bson::DateTime(_) => Some(crate::document::TAG_DATE),
                _ => None,
            }
        }
        match predicate {
            Bson::Document(d) => {
                if d.len() == 1 && d.contains_key("$in") {
                    let Some(Bson::Array(items)) = d.get("$in") else {
                        return None;
                    };
                    let mut keys: Vec<Vec<u8>> = items
                        .iter()
                        .filter(|v| count_scalar(v))
                        .map(crate::document::encoded_key)
                        .collect();
                    if keys.len() != items.len() {
                        return None;
                    }
                    keys.sort();
                    keys.dedup();
                    return Some(ComponentConstraint::OneOf(keys));
                }
                if !d.is_empty() && d.iter().all(|(k, _)| k.starts_with('$')) {
                    let mut lo: Option<(Vec<u8>, bool)> = None; // (key, inclusive)
                    let mut hi: Option<(Vec<u8>, bool)> = None;
                    let mut tag: Option<u8> = None;
                    for (op, v) in d.iter() {
                        match op.as_str() {
                            "$eq" => {
                                // Equality ANDed with anything else would
                                // need an intersection; the plain form is exact.
                                if d.len() == 1 && count_scalar(v) {
                                    return Some(ComponentConstraint::Exact(
                                        crate::document::encoded_key(v),
                                    ));
                                }
                                return None;
                            }
                            "$gt" | "$gte" | "$lt" | "$lte" => {
                                let t = range_tag(v)?;
                                // Bounds of different types AND to an empty
                                // match in the matcher (type bracketing);
                                // fall back rather than reason about it.
                                if let Some(prev) = tag {
                                    if prev != t {
                                        return None;
                                    }
                                } else {
                                    tag = Some(t);
                                }
                                let key = crate::document::encoded_key(v);
                                let inclusive = matches!(op.as_str(), "$gte" | "$lte");
                                let bound = (key, inclusive);
                                if matches!(op.as_str(), "$gt" | "$gte") {
                                    // Tighter lower = larger key; a tie is
                                    // won by Excluded.
                                    lo = Some(match lo {
                                        Some((k, inc)) if k > bound.0 || (k == bound.0 && inc) => {
                                            (k, inc)
                                        }
                                        _ => bound,
                                    });
                                } else {
                                    // Tighter upper = smaller key; a tie is
                                    // won by Excluded.
                                    hi = Some(match hi {
                                        Some((k, inc)) if k < bound.0 || (k == bound.0 && !inc) => {
                                            (k, inc)
                                        }
                                        _ => bound,
                                    });
                                }
                            }
                            _ => return None,
                        }
                    }
                    let tag = tag?;
                    // Any key of this tag sorts before `vec![tag + 1]` and
                    // after `vec![tag]`, so the tag itself brackets the
                    // unbounded side.
                    let lower = match lo {
                        Some((k, true)) => Bound::Included(k),
                        Some((k, false)) => Bound::Excluded(k),
                        None => Bound::Included(vec![tag]),
                    };
                    let upper = match hi {
                        Some((k, true)) => Bound::Included(k),
                        Some((k, false)) => Bound::Excluded(k),
                        None => Bound::Excluded(vec![tag + 1]),
                    };
                    return Some(ComponentConstraint::Range { lower, upper });
                }
                None
            }
            v if count_scalar(v) => {
                Some(ComponentConstraint::Exact(crate::document::encoded_key(v)))
            }
            _ => None,
        }
    }

    /// One candidate value of a distinct scan: under a collation, strings the
    /// collator considers equal merge into one entry (compared against the
    /// entries kept so far); numerics bucket by their encoded f64 window,
    /// mongod's SBE value-hash shape, with an exact comparison against the
    /// bucket's representatives (equal numbers share the window; different
    /// numbers that share one, a decimal against its double, are kept apart);
    /// everything else dedupes by encoded key.
    fn push_distinct(
        item: &Bson,
        coll: Option<&MongodCollator>,
        seen: &mut Vec<Bson>,
        seen_keys: &mut HashSet<Vec<u8>>,
        numeric_reps: &mut std::collections::HashMap<u64, Vec<Bson>>,
    ) {
        // A collection scan's distinct folds undefined into null (probed
        // 8.3.9: distinct over a field holding `undefined` yields null),
        // while the INDEXED distinct keeps undefined and null apart, the
        // index holds them under two different keys.
        let folded;
        let item = if matches!(item, Bson::Undefined) {
            folded = Bson::Null;
            &folded
        } else {
            item
        };
        if let (Some(c), Bson::String(s)) = (coll, item) {
            let dup = seen.iter().any(|prev| match prev {
                Bson::String(p) => c.compare_strs(p, s) == std::cmp::Ordering::Equal,
                _ => false,
            });
            if !dup {
                seen.push(item.clone());
            }
            return;
        }
        if matches!(
            item,
            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
        ) {
            let bucket = crate::document::numeric_window(item);
            match numeric_reps.entry(bucket) {
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(vec![item.clone()]);
                    seen.push(item.clone());
                }
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    let reps = e.get_mut();
                    if reps.iter().any(|rep| {
                        // Same-representation duplicates (the overwhelmingly
                        // common shape) short-circuit; cross-type equal values
                        // fall to the exact numeric comparison.
                        rep == item
                            || crate::document::cmp_values(rep, item)
                                == Some(std::cmp::Ordering::Equal)
                    }) {
                        return;
                    }
                    reps.push(item.clone());
                    seen.push(item.clone());
                }
            }
            return;
        }
        if seen_keys.insert(crate::document::encoded_key(item)) {
            seen.push(item.clone());
        }
    }

    /// mongod's distinct stage over a collection scan: documents stream
    /// through the value extractor WITHOUT being copied, only the distinct
    /// values themselves are allocated. (The engine used to fetch a cloned
    /// `Vec<Document>` of every match first: 500k document clones before the
    /// first value was looked at.)
    ///
    /// The extractor reads the RAW document: mongod's distinct stage pulls
    /// the value out of the stored bytes, so a document is never
    /// materialized to read one field out of it.
    ///
    /// Arrays resolve per element (distinct on an array field yields its
    /// elements), dedupe is by encoded key, and under a collation strings the
    /// collator considers equal merge into one entry, the same semantics the
    /// engine's fetch-then-dedupe path had. `want_reads` collects the
    /// document ids seen, for transactional read tracking.
    pub fn distinct_scan_borrowed(
        &self,
        key: &str,
        filter: Option<&Document>,
        coll: Option<&MongodCollator>,
        extras: &QueryExtras,
        want_reads: bool,
    ) -> (Vec<Bson>, Vec<u64>) {
        let mut seen_keys: HashSet<Vec<u8>> = HashSet::new();
        let mut numeric_reps: std::collections::HashMap<u64, Vec<Bson>> =
            std::collections::HashMap::new();
        let mut seen: Vec<Bson> = Vec::new();
        let mut reads: Vec<u64> = Vec::new();
        // A top-level key resolves straight off the document, no per-doc
        // frontier Vec the dotted-path walker builds.
        let top_level = !key.contains('.');
        // The values of one document, read out of the stored bytes.
        let mut buf: Vec<Bson> = Vec::new();
        for (rid, doc) in self.documents.iter() {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(doc.as_bytes(), f, coll, extras) {
                    continue;
                }
            }
            if want_reads {
                reads.push(*rid);
            }
            // The value is read out of the stored bytes: a top-level field
            // is one element scan, a dotted path resolves the same way the
            // parsed path does, the byte view and the parsed view agree
            // (the `raw_equiv` contract).
            buf.clear();
            let mut unreadable = false;
            if top_level {
                if let Some(el) = doc.get(key) {
                    match el.to_bson() {
                        Some(v) => buf.push(v),
                        None => unreadable = true,
                    }
                }
            } else {
                for el in crate::raw::get_path_values_raw(doc.as_bytes(), key) {
                    match el.to_bson() {
                        Some(v) => buf.push(v),
                        None => {
                            unreadable = true;
                            break;
                        }
                    }
                }
            }
            // A shape the byte decoder refuses falls back to the parsed
            // document, the same value, read the other way.
            if unreadable {
                buf.clear();
                buf.extend(get_path_values(doc.parse(), key).into_iter().cloned());
            }
            let values: &[Bson] = &buf;
            for v in values {
                match v {
                    Bson::Array(items) => {
                        // Elements borrow the array; the empty-array case
                        // contributes nothing (as the fetch path did).
                        for item in items.iter() {
                            Self::push_distinct(
                                item,
                                coll,
                                &mut seen,
                                &mut seen_keys,
                                &mut numeric_reps,
                            );
                        }
                    }
                    other => Self::push_distinct(
                        other,
                        coll,
                        &mut seen,
                        &mut seen_keys,
                        &mut numeric_reps,
                    ),
                }
            }
        }
        seen.sort_by(|a, b| cmp_values_collated(coll, a, b));
        (seen, reads)
    }

    pub fn count_matching(
        &self,
        filter: Option<&Document>,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> usize {
        self.count_matching_extras(filter, skip, limit, collation, &QueryExtras::default())
    }

    /// [`CollectionState::count_matching`] with the collection's full-text and
    /// geospatial predicates.
    pub fn count_matching_extras(
        &self,
        filter: Option<&Document>,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
        extras: &QueryExtras,
    ) -> usize {
        let coll = collation.map(|c| c.as_ref());
        let normalized;
        let filter = match (filter, coll) {
            (Some(f), Some(_)) => {
                normalized = collated_filter_form(f);
                Some(&normalized)
            }
            (f, _) => f,
        };
        let skip_n = skip_n(skip);
        let want = want_count(limit);
        // mongod's COUNT_SCAN: a filter fully covered by one index's leading
        // components counts INDEX entries, no document fetches, no matcher
        // (the COUNT_SCAN stage of `count`). Entry semantics equal matcher
        // semantics only for the predicate shapes [`Self::count_constraint`]
        // accepts; a multikey index's repeated entries deduplicate per
        // record id.
        if collation.is_none() && extras.text.is_none() && extras.geo.is_none() {
            if let Some(f) = filter {
                if let Some(n) = self.count_via_index(f) {
                    let n = n.saturating_sub(skip_n);
                    return want.map_or(n, |l| n.min(l));
                }
            }
        }
        let mut count = 0usize;
        let mut skipped = 0usize;
        // Same candidate set as find; verify with the matcher so `$ne`, arrays
        // and multikey buckets cannot inflate or deflate the count.
        if extras.text.is_none() && extras.geo.is_none() {
            if let Some(f) = filter {
                if let Some(ids) = self.index_candidates(f, collation) {
                    let mut seen: HashSet<u64> = HashSet::new();
                    for rid in ids {
                        if crate::deadline::exceeded() {
                            return count;
                        }
                        if !seen.insert(rid) {
                            continue;
                        }
                        let Some(doc) = self.documents.get(&rid) else {
                            continue;
                        };
                        if !filter_matches_bytes(doc.as_bytes(), f, coll) {
                            continue;
                        }
                        if skipped < skip_n {
                            skipped += 1;
                            continue;
                        }
                        count += 1;
                        if let Some(l) = want {
                            if count >= l {
                                return count;
                            }
                        }
                    }
                    return count;
                }
            }
        }
        let scan: Box<dyn Iterator<Item = &Document> + '_> = match &extras.text {
            Some(plan) if plan.candidates.is_some() => {
                let cands = plan.candidates.as_ref().expect("candidates");
                Box::new(cands.iter().filter_map(|dk| self.get_by_dk(dk)))
            }
            _ => Box::new(self.documents.values().map(|d| d.parse())),
        };
        for doc in scan {
            if crate::deadline::exceeded() {
                return count;
            }
            if let Some(f) = filter {
                if !filter_matches_extras(doc, f, coll, extras) {
                    continue;
                }
            }
            if skipped < skip_n {
                skipped += 1;
                continue;
            }
            count += 1;
            if let Some(l) = want {
                if count >= l {
                    break;
                }
            }
        }
        count
    }

    /// Record id + document, in RecordId (insertion) order.
    pub fn iter(&self) -> impl Iterator<Item = (u64, &Document)> {
        self.documents.iter().map(|(rid, d)| (*rid, d.parse()))
    }

    pub fn values(&self) -> impl Iterator<Item = &Document> {
        self.documents.values().map(|d| d.parse())
    }
}
