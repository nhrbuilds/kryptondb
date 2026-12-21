//! Collection scans, reads, counts, and distinct queries.

use super::index_scan::{Bounded, IndexScan};
use super::*;

/// What a `$regex` predicate asks an index for: mongod's two intervals, the
/// string range over the literal prefix and the regex-VALUE range.
struct RegexBounds {
    /// The literal prefix after `^`.
    prefix: String,
    /// The pattern ends in `$`, so the string interval is a point, not a range.
    anchored_end: bool,
    /// True when the pattern is nothing but `^` plus the literal (and at most
    /// a closing `$`), so the intervals answer exactly and no document has to
    /// be read.
    exact: bool,
    /// The query regex itself, for the regex-value interval.
    regex: Bson,
}

/// The literal prefix of a regex pattern, and the byte offset where the rest
/// begins.
///
/// Stops at the first unescaped metacharacter. An escaped metacharacter IS a
/// literal (probed 9.0.9: `/^v\.1/` bounds `["v.1", "v.2")`), while any other
/// escape — a class like `\d`, an assertion like `\b`, a backreference — is
/// not, so the prefix ends before the backslash.
fn literal_prefix(pattern: &str) -> (String, usize) {
    let mut out = String::new();
    let mut it = pattern.char_indices();
    while let Some((i, c)) = it.next() {
        if c == '\\' {
            match it.next() {
                Some((_, esc)) if is_regex_meta(esc) || esc == '\\' => out.push(esc),
                _ => return (out, i),
            }
            continue;
        }
        if is_regex_meta(c) {
            return (out, i);
        }
        out.push(c);
    }
    (out, pattern.len())
}

/// The regex metacharacters that end a literal prefix.
fn is_regex_meta(c: char) -> bool {
    matches!(
        c,
        '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '^' | '$'
    )
}

/// The smallest string greater than every string that has `prefix` as a
/// prefix: `prefix` with its last CODE POINT incremented.
///
/// mongod's bound is over code points, not bytes — probed 9.0.9: `/^é/` gives
/// `["é", "ê")`. Carrying into the previous code point is sound because the
/// comparison is decided inside the prefix: every string with the prefix
/// shares it up to the incremented position.
///
/// `None` when no such string exists (the prefix is empty, or every code
/// point is the maximum), so the caller declines rather than guessing.
fn string_successor(prefix: &str) -> Option<String> {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(last) = chars.pop() {
        let mut next = last as u32 + 1;
        // A surrogate is not a scalar value and cannot appear in valid UTF-8,
        // so skip the range rather than producing a string that could not be
        // stored.
        if (0xD800..=0xDFFF).contains(&next) {
            next = 0xE000;
        }
        if next > 0x10FFFF {
            // No successor for this code point: carry into the previous one.
            continue;
        }
        if let Some(c) = char::from_u32(next) {
            chars.push(c);
            return Some(chars.into_iter().collect());
        }
    }
    None
}

/// The part of the primary key's order a find's `_id` predicate admits, the
/// span the `_id` walk reads.
enum IdSpan {
    /// Every key in the store.
    All,
    /// The keys of one value kind between two bounds, each naming whether it
    /// is included.
    Range {
        lower: Option<(Vec<u8>, bool)>,
        upper: Option<(Vec<u8>, bool)>,
    },
    /// A set of exact keys, in the order the index sorts them.
    Points(Vec<Vec<u8>>),
}

/// The `_id` span a filter names, and whether every key in it is a match.
///
/// A comparison is bracketed by type, so a range covers one kind's keys and
/// nothing else: the bounds `crate::id_range` derives already carry that
/// bracket, and a bare bound (one side of the comparison unnamed) is closed
/// with the kind's own tag. Anything the range parser does not answer — a
/// `$ne`, a `$not`, a filter that only mentions other fields — walks the
/// whole store and lets the matcher decide.
fn id_span(filter: Option<&Document>, coll: Option<&Arc<MongodCollator>>) -> (IdSpan, bool) {
    let Some(f) = filter.filter(|f| !f.is_empty()) else {
        return (IdSpan::All, true);
    };
    let Some(predicate) = f.get("_id") else {
        return (IdSpan::All, false);
    };
    // The predicate IS the whole filter and the index answers it outright:
    // then a key the walk reads is a match, and the skip's entries are read
    // and never fetched.
    let exact = f.len() == 1 && predicate_fully_answered(predicate);
    match predicate {
        Bson::Document(ops) => {
            if let Some(range) = crate::id_range::parse_collated(ops, coll) {
                if crate::id_range::is_empty(&range) {
                    return (IdSpan::Points(Vec::new()), exact);
                }
                let keys = crate::id_range::key_bounds(&range);
                let tag_lo = keys.tag.map(|t| vec![t]);
                let tag_hi = keys.tag.and_then(|t| t.checked_add(1)).map(|t| vec![t]);
                let lower = keys.lower.or_else(|| tag_lo.map(|key| (key, true)));
                let upper = keys.upper.or_else(|| tag_hi.map(|key| (key, false)));
                return (IdSpan::Range { lower, upper }, exact);
            }
            let values: Vec<&Bson> = match ops.len() {
                1 if ops.contains_key("$eq") => ops.get("$eq").into_iter().collect(),
                1 if ops.contains_key("$in") => match ops.get("$in") {
                    Some(Bson::Array(items)) => items.iter().collect(),
                    _ => return (IdSpan::All, false),
                },
                _ => return (IdSpan::All, false),
            };
            let mut keys: Vec<Vec<u8>> = values
                .iter()
                .map(|v| crate::collection::encoded_key_collated(v, coll.map(|c| c.as_ref())))
                .collect();
            keys.sort();
            keys.dedup();
            (IdSpan::Points(keys), exact)
        }
        // A plain value is an equality: one exact key.
        value => (
            IdSpan::Points(vec![crate::collection::encoded_key_collated(
                value,
                coll.map(|c| c.as_ref()),
            )]),
            exact,
        ),
    }
}

/// The in-memory sort's page over record handles: every candidate's sort keys
/// encode once, a page smaller than the top-k cut keeps a heap of the
/// survivors, and only the page's own handles return. `None` when a sort value
/// cannot be encoded (a `$meta` term, which stays on the parsed lane).
fn sorted_page<'a, I>(
    docs: I,
    sort: &Document,
    skip_count: usize,
    want: Option<usize>,
) -> Option<Vec<Arc<crate::raw::StoredDoc>>>
where
    I: Iterator<Item = &'a Arc<crate::raw::StoredDoc>>,
{
    // Every sort value must be a plain direction: anything else (a `$meta`
    // term above all) stays on the parsed lane.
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
    // ONE key buffer for the whole scan: the keys of a candidate are
    // computed into it, and copied only for the entries that are kept.
    // A scan of 500k candidates that keeps a hundred entries would
    // otherwise allocate and drop 500k key buffers.
    let mut scratch: Vec<Vec<u8>> = Vec::with_capacity(sort.len());
    let mut cand: Vec<u8> = Vec::new();
    // `seq` is the candidate's place in the stream: ties keep the earlier
    // one, the stable sort's order.
    for (my_seq, doc) in (0_u64..).zip(docs) {
        if crate::deadline::exceeded() {
            break;
        }
        crate::collection::sort_keys_bytes_into(
            doc.as_bytes(),
            sort,
            &dirs,
            &mut scratch,
            &mut cand,
        )?;
        if let Some(k) = topk {
            if heap.len() == k {
                // The root is the worst kept entry, the one a stable
                // sort would place last (largest in sort order, and
                // among equals the latest inserted). Anything that does
                // not strictly beat it is dropped, so ties keep the
                // earlier document, like the stable sort.
                //
                // The comparison reads the SCRATCH keys, so a candidate
                // that is dropped never pays for a copy of them.
                let root = heap.peek().expect("full");
                let worse = crate::collection::SortKeys::Owned(scratch.clone())
                    .cmp_with(doc.as_bytes(), &root.keys, root.doc.as_bytes(), &dirs)
                    .then(my_seq.cmp(&root.seq));
                if worse != std::cmp::Ordering::Less {
                    continue;
                }
                heap.pop();
            }
            heap.push(TopKEntry {
                keys: SortKeys::Owned(scratch.clone()),
                doc: doc.clone(),
                seq: my_seq,
                dirs: dirs.clone(),
            });
        } else {
            let entry = TopKEntry {
                keys: SortKeys::Owned(scratch.clone()),
                doc: doc.clone(),
                seq: my_seq,
                dirs: dirs.clone(),
            };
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
        // The primary key's own walk: `{_id: 1|-1}` IS the order the record
        // store's key map keeps, and no `IndexSpec` is ever asked about it.
        if let Some(ascending) = self.id_sort_walk(filter, sort, collation) {
            return self
                .find_via_id_walk_arcs(filter, !ascending, None, skip, collation)
                .map(|(arcs, _)| arcs.iter().map(|a| materialize_stored(a, None)).collect());
        }
        let spec = self.sort_choice(filter, sort, collation)?.spec;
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
    pub(crate) fn find_via_ordered_index_arcs(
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
        // A sparse or partial index holds only a subset of the collection's
        // documents, so a sorted walk may ride it only when the query asks
        // about that same subset. Otherwise the walk answers from fewer
        // documents than the query ranges over, which is how a sorted read
        // lost rows the unsorted read returned.
        let empty = Document::new();
        let filter_doc = filter.unwrap_or(&empty);
        if spec.sparse
            && !spec
                .fields
                .iter()
                .all(|(f, _)| super::requires_field(filter_doc, f))
        {
            return None;
        }
        if let Some(pf) = &spec.partial_filter {
            if !super::query_implies(filter_doc, pf) {
                return None;
            }
        }
        // A multikey index serves a SORTED walk only while the query does
        // not constrain the indexed field: mongod's planner then rides the
        // index (probed 9.0.9, `sort {a: 1}` over a multikey index plans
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
        // Walk in the requested sort order: `sort_ride` admitted this index
        // only when the sort is the key after the components the filter pins,
        // so the whole key is read the index's way or wholly inverted. A
        // filter-only range walks the index in its own stored order, the
        // candidates lane's enumeration order.
        let (dirs, ride_backward): (Vec<bool>, bool) = match sort {
            Some(s) => {
                let ride = self.sort_ride(spec, filter, s, collation)?;
                (ride.dirs(spec), ride.backward)
            }
            None => (vec![true; spec.fields.len()], false),
        };
        let mut constraints: Vec<ComponentConstraint> = Vec::new();
        if let Some(f) = filter {
            for (field, _) in &spec.fields {
                let Some(predicate) = f.get(field) else {
                    break;
                };
                // The component's bounds, widened to candidates when the
                // predicate is one they only approximate (a multikey range, a
                // nullish equality on a dotted path).
                let Some(constraint) =
                    super::component_constraint(spec, field, predicate, spec.collation.as_deref())
                else {
                    break;
                };
                constraints.push(constraint);
            }
        }
        let mut bounded = Bounded::new(skip, limit);
        // The walk reads the index until the PAGE is full, mongod's plan
        // for a sorted find: the limit caps the documents the walk
        // returns, not the entries it reads (probed 9.0.9: a find with a
        // filter on another field reads 9997 index entries to return 100
        // documents). The scan's first round reads skip+limit entries and
        // reads on with a bigger round while the page is not full.
        let mut scan = IndexScan::new(
            entry,
            &constraints,
            &dirs,
            ride_backward,
            bounded.first_cap(),
        );
        let reserve = limit
            .filter(|&l| l > 0)
            .map(|l| (l as usize).min(16_384))
            .unwrap_or(0);
        let mut out: Vec<Arc<crate::raw::StoredDoc>> = Vec::with_capacity(reserve);
        // Non-multikey indexes without `$in` (`OneOf`) visit every record id at
        // most once, so we skip allocating and hashing into a `HashSet<u64>`.
        let needs_dedupe = spec.multikey
            || constraints
                .iter()
                .any(|c| matches!(c, ComponentConstraint::OneOf(_)));
        let mut seen: HashSet<u64> = HashSet::new();
        let mut keys_examined = 0usize;
        let mut fetched = 0usize;
        // When the index's bounds answer the WHOLE predicate, a key IS a
        // match and the walk never has to fetch a document to decide one.
        // mongod's SKIP stage sits BELOW the FETCH for exactly that plan
        // (probed 9.0.9: `{i: {$gte: 10}}` with skip 3 and limit 5 reads 8
        // keys and fetches 5 documents), so the entries a skip drops are
        // read and never fetched.
        let exact = match filter {
            Some(f) if !spec.multikey => {
                let answered = self.explained_answered_fields(spec, f);
                crate::explain_filter::residual_filter(f, &answered, spec.hashed_field.as_deref())
                    .is_none()
            }
            _ => false,
        };
        // Skip per-document `filter_matches_bytes` re-check when the index
        // bounds are 100% lossless (no fallback keys, no hash collisions, no
        // collation, no unbounded lower numeric bracket that could admit NaN).
        let exact_no_recheck = exact
            && !spec.fallback_keys
            && spec.hashed_field.is_none()
            && spec.collation.is_none()
            && spec.wildcard_prefix.is_none()
            && !constraints.is_empty()
            && constraints.iter().all(|c| match c {
                ComponentConstraint::Exact(_) => true,
                ComponentConstraint::Range { lower, .. } => match lower {
                    Bound::Included(k) | Bound::Excluded(k) => {
                        !(k.len() == 1 && k[0] == crate::document::TAG_NUMBER)
                    }
                    Bound::Unbounded => false,
                },
                ComponentConstraint::OneOf(_) => false,
            });
        while !bounded.is_full() {
            let Some((_key, rid)) = scan.next() else {
                break;
            };
            if needs_dedupe && !seen.insert(rid) {
                continue;
            }
            keys_examined += 1;
            if exact && bounded.skips_next() {
                // The key answers the predicate, so this entry is a match the
                // skip drops: read, never fetched.
                bounded.drop_skipped();
                continue;
            }
            let Some(doc) = self.documents.get(&rid) else {
                continue;
            };
            fetched += 1;
            if !exact_no_recheck {
                if let Some(f) = filter {
                    if !filter_matches_bytes(doc.as_bytes(), f, spec.collation.as_deref(), None) {
                        continue;
                    }
                }
            }
            if bounded.keep() {
                out.push(doc.clone());
            }
        }
        // The order the walk read is not the canonical one: the caller must
        // sort in memory instead, and nothing this walk produced counts.
        if scan.ended() == Some(WalkEnd::Incomplete) {
            return None;
        }
        // The index ended or the page is full: the result is what matched,
        // mongod returns what matched, too.
        let counts = WalkCounts {
            keys_examined,
            docs_examined: fetched,
            n_returned: out.len(),
        };
        Some((out, counts))
    }

    pub fn find(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
    ) -> Vec<Document> {
        self.find_with_opts(filter, limit, skip, None, None, None)
    }

    /// The primary key's ordered walk: the record store's key map read in
    /// `_id` order, or the reverse, each record fetched and re-checked with
    /// the full matcher, stopping once the page is full.
    ///
    /// This is mongod's plan for a find sorted on `_id` (an `IXSCAN` over
    /// `_id_`, backwards for a descending sort), which the blocking sort
    /// used to stand in for: 37 ms of scan-and-sort against 0.2 ms of walk
    /// at 200,000 documents. `None` when the map's order is NOT the `_id`
    /// order (a fallback-encoded key sorts by its bytes, see
    /// `id_keys_simple`), and the caller sorts in memory instead.
    pub(crate) fn find_via_id_walk_arcs(
        &self,
        filter: Option<&Document>,
        backward: bool,
        limit: Option<i64>,
        skip: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<(Vec<Arc<crate::raw::StoredDoc>>, WalkCounts)> {
        if !self.id_keys_simple {
            return None;
        }
        let skip_count = skip_n(skip);
        let want = want_count(limit);
        let mut out: Vec<Arc<crate::raw::StoredDoc>> = Vec::new();
        if want == Some(0) {
            return Some((out, WalkCounts::default()));
        }
        // The map whose order IS the walk's order. The collated map is only
        // keyed by the collection's own collation, so it is the walk's map
        // exactly when the effective collation is that one; a default-
        // collated collection with no string `_id` yet has no collated map,
        // and its plain map is already in the collator's order.
        let collator = self.id_collation_for(collation);
        let collated = collator.is_some() && self.id_index_collated.is_some();
        let map = if collated {
            self.id_index_collated.as_ref().expect("checked above")
        } else {
            &self.id_index
        };
        let key_coll = if collated { collator } else { None };
        // The span the filter's `_id` predicate names, and whether every key
        // in it is a match: then the skip's entries are read and never
        // fetched, mongod's SKIP below the FETCH.
        let (span, exact) = id_span(filter, key_coll);
        let mut keys_examined = 0usize;
        let mut fetched = 0usize;
        match span {
            IdSpan::Points(keys) => {
                let found: Vec<u64> = if backward {
                    keys.iter()
                        .rev()
                        .filter_map(|key| map.get(key.as_slice()).copied())
                        .collect()
                } else {
                    keys.iter()
                        .filter_map(|key| map.get(key.as_slice()).copied())
                        .collect()
                };
                self.id_walk_collect(
                    found.into_iter(),
                    filter,
                    exact,
                    skip_count,
                    want,
                    collation,
                    &mut out,
                    &mut keys_examined,
                    &mut fetched,
                );
            }
            IdSpan::All | IdSpan::Range { .. } => {
                let (start, end): (Bound<&[u8]>, Bound<&[u8]>) = match &span {
                    IdSpan::Range { lower, upper } => (
                        match lower {
                            Some((key, true)) => Bound::Included(key),
                            Some((key, false)) => Bound::Excluded(key),
                            None => Bound::Unbounded,
                        },
                        match upper {
                            Some((key, true)) => Bound::Included(key),
                            Some((key, false)) => Bound::Excluded(key),
                            None => Bound::Unbounded,
                        },
                    ),
                    _ => (Bound::Unbounded, Bound::Unbounded),
                };
                let range = map.range::<(Bound<&[u8]>, Bound<&[u8]>), [u8]>((start, end));
                if backward {
                    self.id_walk_collect(
                        range.rev().map(|(_, rid)| *rid),
                        filter,
                        exact,
                        skip_count,
                        want,
                        collation,
                        &mut out,
                        &mut keys_examined,
                        &mut fetched,
                    );
                } else {
                    self.id_walk_collect(
                        range.map(|(_, rid)| *rid),
                        filter,
                        exact,
                        skip_count,
                        want,
                        collation,
                        &mut out,
                        &mut keys_examined,
                        &mut fetched,
                    );
                }
            }
        }
        let counts = WalkCounts {
            keys_examined,
            docs_examined: fetched,
            n_returned: out.len(),
        };
        Some((out, counts))
    }

    /// One `_id` walk over record ids already in `_id` order: fetch, re-check,
    /// drop the skip's matches without fetching them when the bounds answer
    /// the whole predicate, and stop once the page is full.
    #[allow(clippy::too_many_arguments)]
    fn id_walk_collect(
        &self,
        rids: impl Iterator<Item = u64>,
        filter: Option<&Document>,
        exact: bool,
        skip_count: usize,
        want: Option<usize>,
        collation: Option<&Arc<MongodCollator>>,
        out: &mut Vec<Arc<crate::raw::StoredDoc>>,
        keys_examined: &mut usize,
        fetched: &mut usize,
    ) {
        let mut dropped = 0usize;
        for rid in rids {
            if crate::deadline::exceeded() {
                break;
            }
            *keys_examined += 1;
            // The key answers the predicate, so this entry is a match a skip
            // drops: read, never fetched.
            if exact && dropped < skip_count {
                dropped += 1;
                continue;
            }
            let Some(doc) = self.documents.get(&rid) else {
                continue;
            };
            *fetched += 1;
            if !exact {
                if let Some(f) = filter {
                    if !filter_matches_bytes(doc.as_bytes(), f, collation.map(|c| c.as_ref()), None)
                    {
                        continue;
                    }
                }
                if dropped < skip_count {
                    dropped += 1;
                    continue;
                }
            }
            out.push(Arc::clone(doc));
            if want.is_some_and(|n| out.len() >= n) {
                break;
            }
        }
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
        self.find_with_opts_extras_hinted(
            filter, limit, skip, sort, projection, collation, extras, None,
        )
    }

    pub fn find_with_opts_extras_hinted(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        projection: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
        extras: &QueryExtras,
        hint: Option<&IndexHint>,
    ) -> Vec<Document> {
        // A pure include/exclude projection lifts the kept paths off the
        // record bytes as each lane materializes, so a document the
        // projection trims never parses whole. A `$slice`/`$elemMatch`/
        // positional/`$meta` term keeps the parsed lane below.
        let parsed_proj = projection.map(parse_projection);
        let pure = parsed_proj
            .as_ref()
            .filter(|p| p.specials.is_empty() && !p.has_positional);
        let mut out =
            self.find_filtered_hinted(filter, limit, skip, sort, collation, extras, pure, hint);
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
            if let Some(spec) = self.sort_choice(filter, sort, collation) {
                return Some(spec.spec.key_document());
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
    /// The covered / index-only find: the projected documents built from the
    /// index's OWN KEYS, with no record fetched at all (mongod's
    /// `PROJECTION_COVERED`, which reports `totalDocsExamined: 0`).
    ///
    /// The gates are the ones that make the answer the fetch lane's answer:
    /// the index must hold every document (not sparse, not partial), one
    /// entry per document (not multikey), and its keys must be the field's
    /// own encoded values (not hashed, wildcard, text, geo or collated); the
    /// predicate must be one the bounds answer EXACTLY (mongod's plan then
    /// carries no residual filter); the projection must keep one top-level
    /// field with `_id` out; and every key walked must decode back to the
    /// value it was written from.
    ///
    /// A NUMERIC field is covered only when this index has keyed exactly one
    /// numeric type and that type is an integer: the numeric key is
    /// type-erased by design (`Int32(5)`, `Int64(5)`, `Double(5.0)` and
    /// `Decimal128("5")` share one key), and mongod returns the STORED type
    /// (probed). The index's own sticky type mask says which type that is; a
    /// mixed index, a double or a decimal declines and the fetch lane answers.
    /// The decode itself is self-checking: a candidate value is accepted only
    /// when re-encoding it reproduces the key byte for byte.
    pub(crate) fn find_covered(
        &self,
        filter: &Document,
        projection: &ParsedProjection,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
    ) -> Option<(Vec<Document>, WalkCounts)> {
        let (bytes, counts) = self.find_covered_bytes(filter, projection, limit, skip, sort)?;
        let mut docs = Vec::with_capacity(bytes.len());
        for b in &bytes {
            docs.push(bson::from_slice::<Document>(b).ok()?);
        }
        Some((docs, counts))
    }

    /// [`Self::find_covered`] answering with each result document's own BYTES.
    ///
    /// The lane used to materialize a `Document` per result and the reply
    /// encoded it again; the bytes are built once, so a covered numeric find
    /// no longer pays for two encodes per document.
    pub(crate) fn find_covered_bytes(
        &self,
        filter: &Document,
        projection: &ParsedProjection,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
    ) -> Option<(Vec<Vec<u8>>, WalkCounts)> {
        self.find_covered_bytes_hinted(filter, projection, limit, skip, sort, None)
    }

    pub(crate) fn find_covered_bytes_hinted(
        &self,
        filter: &Document,
        projection: &ParsedProjection,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        hint: Option<&IndexHint>,
    ) -> Option<(Vec<Vec<u8>>, WalkCounts)> {
        // An explicit $natural or _id hint never rides a secondary covered index.
        if matches!(hint, Some(IndexHint::Natural { .. }) | Some(IndexHint::Id)) {
            return None;
        }
        // One field, one predicate: a second field's predicate is not this
        // index's business.
        if filter.len() != 1 {
            return None;
        }
        let (field, predicate) = filter.iter().next()?;
        // The projection must keep exactly this field, `_id` out.
        if projection.covered_field()? != field {
            return None;
        }
        // The planner's own winner, chosen the way the planner chooses it:
        // a sorted query rides the index that serves its sort, an unsorted
        // one the planner's own choice. When hinted to a named index, only
        // that exact index may cover the query.
        let mut backward = false;
        let spec = match (hint, sort) {
            (Some(IndexHint::Named(name)), Some(s)) => {
                let spec = self.index_specs.get(name)?;
                if !self.spec_serves_sort(spec, s, None) || spec.fields.len() != 1 {
                    return None;
                }
                backward = !is_ascending(s.get(&spec.fields[0].0).unwrap_or(&Bson::Int32(1)));
                spec
            }
            (Some(IndexHint::Named(name)), None) => {
                let spec = self.index_specs.get(name)?;
                self.plan_depth(spec, filter)?;
                spec
            }
            (None, Some(s)) => {
                let spec = self.index_matching_sort(s, None)?;
                if spec.fields.len() != 1 {
                    return None;
                }
                backward = !is_ascending(s.get(&spec.fields[0].0).unwrap_or(&Bson::Int32(1)));
                spec
            }
            (None, None) => self.best_spec_depth(filter, None)?.1,
            _ => return None,
        };
        if spec.fields.len() != 1 || spec.fields[0].0 != *field {
            return None;
        }
        if spec.multikey
            || spec.sparse
            || spec.partial_filter.is_some()
            || spec.collation.is_some()
            || spec.hashed_field.is_some()
            || spec.wildcard_prefix.is_some()
            || spec.geo.is_some()
            || spec.text.is_some()
            || spec.fallback_keys
        {
            return None;
        }
        // The bounds must answer the WHOLE predicate: mongod's plan then
        // carries no residual filter, which is the same condition the
        // explain reports.
        let answered = self.explained_answered_fields(spec, filter);
        if crate::explain_filter::residual_filter(filter, &answered, None).is_some() {
            return None;
        }
        let constraint = component_constraint_collated(predicate, None)?;
        let entry = self.indexes.get(&spec.name)?;
        if !matches!(entry, IndexEntry::Flat(_)) {
            return None;
        }

        // One scan, one bounded stage: this lane's own walk is gone. A limit
        // now stops the scan, so a covered `limit(100)` over half a collection
        // reads the hundred keys it answers from instead of every key in the
        // range (measured at ~10.5 ms against mongod's 0.6 ms on a 500k
        // corpus), and an `$in` answers in the index's canonical order -- the
        // order the fetch lane and mongod answer in.
        let constraints = [constraint];
        // The scan's direction is "ascending", this lane's `backward` flag is
        // "descending": the same bit, inverted.
        let dirs = [!backward];
        let mut bounded = Bounded::new(skip, limit);
        let mut scan = IndexScan::new(entry, &constraints, &dirs, backward, bounded.first_cap());
        let mut out: Vec<Vec<u8>> = Vec::new();
        // The key decodes once per key, not once per record id: an equal-key
        // leaf's ids all share it.
        let mut decoded: Option<(&Vec<u8>, Bson)> = None;
        while !bounded.is_full() {
            let Some((key, _rid)) = scan.next() else {
                break;
            };
            // A key that cannot be read back as its value declines the WHOLE
            // lane: a partial covered answer would be a different answer.
            //
            // A NUMERIC key is type-erased, so it answers only when this
            // index has keyed exactly one numeric type and that type is an
            // integer: the mask is sticky, so a type that was ever indexed
            // keeps the lane from guessing which entries hold it. A mixed
            // index, a double, a decimal or an index whose history this
            // build did not see all decline, and the fetch lane answers.
            if decoded
                .as_ref()
                .map(|(k, _)| !std::ptr::eq(*k, key))
                .unwrap_or(true)
            {
                let value = if key.first() == Some(&crate::document::TAG_NUMBER) {
                    match spec.numeric_types {
                        crate::collection::NUMERIC_INT32 => {
                            crate::document::decode_numeric_key_int(key)
                                .and_then(|v| i32::try_from(v).ok())
                                .map(Bson::Int32)
                        }
                        crate::collection::NUMERIC_INT64 => {
                            crate::document::decode_numeric_key_int(key).map(Bson::Int64)
                        }
                        _ => None,
                    }
                } else {
                    crate::document::decode_key_component(key)
                }?;
                decoded = Some((key, value));
            }
            let (_, value) = decoded.as_ref()?;
            if !bounded.keep() {
                continue;
            }
            // The result document's own bytes, built without a
            // `Document`: the lane used to materialize one per result and
            // the reply encoded it again, which is what made a covered
            // numeric find slower than mongod's.
            let element = crate::raw::encode_element_fast(field, value)?;
            let mut doc = Vec::with_capacity(element.len() + 5);
            doc.extend_from_slice(&((element.len() + 5) as i32).to_le_bytes());
            doc.extend_from_slice(&element);
            doc.push(0);
            out.push(doc);
        }
        let n_returned = out.len();
        Some((
            out,
            WalkCounts {
                // mongod's IXSCAN produces one key per (key, record id), so the
                // keys examined count the entries the scan produced.
                keys_examined: scan.entries_examined(),
                // A covered find fetches no record at all.
                docs_examined: 0,
                n_returned,
            },
        ))
    }

    /// The byte lane for finds, with the walk's own counts: the index entries
    /// it read, the documents it fetched and the documents it returned.
    ///
    /// `Some` when the query is served without materializing a single match;
    /// `None` sends the caller to the parsed lanes (collated queries,
    /// `$natural` order, in-memory sorts, text/geo predicates).
    ///
    /// `explain`'s `executionStats` reports what the query ACTUALLY did, so
    /// the counts have to come from the bounded walk -- a limit of 5 reads 5
    /// keys and returns 5 documents, and a skip reads `skip + limit` keys
    /// while fetching only the ones it returns.
    pub(crate) fn find_arcs_counted(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<(Vec<Arc<crate::raw::StoredDoc>>, WalkCounts)> {
        self.find_arcs_counted_hinted(filter, limit, skip, sort, collation, None)
    }

    pub(crate) fn find_arcs_counted_hinted(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
        hint: Option<&IndexHint>,
    ) -> Option<(Vec<Arc<crate::raw::StoredDoc>>, WalkCounts)> {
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
        // The filter's `$expr` predicates, compiled once for this scan.
        let compiled_exprs = filter.and_then(crate::compiled_expr::CompiledExprs::for_filter);

        let skip_count = skip_n(skip);
        let want = match limit {
            Some(l) if l > 0 => Some(l as usize),
            _ => None,
        };

        // Explicit hint lane: enforce the caller's exact index choice before
        // running the default planner.
        if let Some(h) = hint {
            match h {
                IndexHint::Natural { descending } => {
                    if let Some(sort_doc) = sort {
                        return self
                            .page_sorted_handles(filter, sort_doc, &extras, skip_count, want)
                            .map(|arcs| {
                                let n = arcs.len();
                                (
                                    arcs,
                                    WalkCounts {
                                        keys_examined: 0,
                                        docs_examined: self.documents.len(),
                                        n_returned: n,
                                    },
                                )
                            });
                    }
                    let mut out: Vec<Arc<crate::raw::StoredDoc>> = Vec::new();
                    let mut skipped = 0usize;
                    let mut docs_examined = 0usize;
                    let iter: Box<dyn Iterator<Item = &Arc<crate::raw::StoredDoc>> + '_> =
                        if *descending {
                            Box::new(self.documents.values().rev())
                        } else {
                            Box::new(self.documents.values())
                        };
                    for doc in iter {
                        if crate::deadline::exceeded() {
                            break;
                        }
                        docs_examined += 1;
                        if let Some(f) = filter {
                            if !filter_matches_extras_bytes(
                                doc.as_bytes(),
                                f,
                                None,
                                &extras,
                                compiled_exprs.as_ref(),
                            ) {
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
                    let n_returned = out.len();
                    return Some((
                        out,
                        WalkCounts {
                            keys_examined: 0,
                            docs_examined,
                            n_returned,
                        },
                    ));
                }
                IndexHint::Id => {
                    // A sort on `_id` beside an explicit `{_id: 1}` hint IS
                    // the primary key's walk, not a materialize-and-sort of
                    // every match.
                    if let Some(sort_doc) = sort {
                        if let Some(ascending) = self.id_sort_walk(filter, sort_doc, None) {
                            if let Some(hit) =
                                self.find_via_id_walk_arcs(filter, !ascending, limit, skip, None)
                            {
                                return Some(hit);
                            }
                        }
                    }
                    if sort.is_none() {
                        if let Some(f) = filter {
                            if let Some(arcs) = self.find_id_range_arcs(f, limit, skip, None) {
                                let n = arcs.len();
                                return Some((
                                    arcs,
                                    WalkCounts {
                                        keys_examined: n + skip_count,
                                        docs_examined: n,
                                        n_returned: n,
                                    },
                                ));
                            }
                        }
                    }
                    let (_, _, mut ids) = self.plan_with_hint(filter, None, h)?;
                    let mut seen: HashSet<u64> = HashSet::new();
                    ids.retain(|k| seen.insert(*k));
                    let mut matched_arcs: Vec<Arc<crate::raw::StoredDoc>> = Vec::new();
                    let mut matched = 0usize;
                    let mut keys_examined = 0usize;
                    let mut docs_examined = 0usize;
                    for rid in ids {
                        if crate::deadline::exceeded() {
                            break;
                        }
                        keys_examined += 1;
                        let Some(doc) = self.documents.get(&rid) else {
                            continue;
                        };
                        docs_examined += 1;
                        if let Some(f) = filter {
                            if !filter_matches_bytes(
                                doc.as_bytes(),
                                f,
                                None,
                                compiled_exprs.as_ref(),
                            ) {
                                continue;
                            }
                        }
                        if sort.is_some() {
                            matched_arcs.push(doc.clone());
                        } else {
                            matched += 1;
                            if matched > skip_count {
                                matched_arcs.push(doc.clone());
                                if let Some(w) = want {
                                    if matched_arcs.len() >= w {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    let out = match sort {
                        Some(sort_doc) => {
                            sorted_page(matched_arcs.iter(), sort_doc, skip_count, want)?
                        }
                        None => matched_arcs,
                    };
                    let n_returned = out.len();
                    return Some((
                        out,
                        WalkCounts {
                            keys_examined,
                            docs_examined,
                            n_returned,
                        },
                    ));
                }
                IndexHint::Named(name) => {
                    let spec = self.index_specs.get(name)?;
                    if let Some(sort_doc) = sort {
                        if self.sort_ride(spec, filter, sort_doc, None).is_some()
                            && !self.incomplete_indexes.contains_key(&spec.name)
                        {
                            if let Some(hit) = self.find_via_ordered_index_arcs(
                                filter,
                                spec,
                                Some(sort_doc),
                                limit,
                                skip,
                                None,
                            ) {
                                return Some(hit);
                            }
                        }
                    } else if let Some(f) = filter {
                        if !self.incomplete_indexes.contains_key(&spec.name)
                            && self.plan_depth(spec, f).is_some()
                        {
                            if let Some(hit) = self.find_via_ordered_index_arcs(
                                Some(f),
                                spec,
                                None,
                                limit,
                                skip,
                                None,
                            ) {
                                return Some(hit);
                            }
                        }
                    }
                    let (_, _, mut ids) = self.plan_with_hint(filter, None, h)?;
                    let mut seen: HashSet<u64> = HashSet::new();
                    ids.retain(|k| seen.insert(*k));
                    let mut matched_arcs: Vec<Arc<crate::raw::StoredDoc>> = Vec::new();
                    let mut matched = 0usize;
                    let mut keys_examined = 0usize;
                    let mut docs_examined = 0usize;
                    for rid in ids {
                        if crate::deadline::exceeded() {
                            break;
                        }
                        keys_examined += 1;
                        let Some(doc) = self.documents.get(&rid) else {
                            continue;
                        };
                        docs_examined += 1;
                        if let Some(f) = filter {
                            if !filter_matches_bytes(
                                doc.as_bytes(),
                                f,
                                None,
                                compiled_exprs.as_ref(),
                            ) {
                                continue;
                            }
                        }
                        if sort.is_some() {
                            matched_arcs.push(doc.clone());
                        } else {
                            matched += 1;
                            if matched > skip_count {
                                matched_arcs.push(doc.clone());
                                if let Some(w) = want {
                                    if matched_arcs.len() >= w {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    let out = match sort {
                        Some(sort_doc) => {
                            sorted_page(matched_arcs.iter(), sort_doc, skip_count, want)?
                        }
                        None => matched_arcs,
                    };
                    let n_returned = out.len();
                    return Some((
                        out,
                        WalkCounts {
                            keys_examined,
                            docs_examined,
                            n_returned,
                        },
                    ));
                }
            }
        }

        if sort.is_none() {
            if let Some(f) = filter {
                if let Some(arcs) = self.find_id_range_arcs(f, limit, skip, None) {
                    // An `_id` range walks the primary index: every key it
                    // reads is one document, and the skip's keys are read
                    // and dropped before the fetch.
                    let n = arcs.len();
                    return Some((
                        arcs,
                        WalkCounts {
                            keys_examined: n + skip_count,
                            docs_examined: n,
                            n_returned: n,
                        },
                    ));
                }
            }
        }
        // 1) A sort a selective filter leaves alone orders the matches by
        // their encoded keys; a sort an index serves IS that walk
        // (`find_filtered`'s first gate). Whichever the planner weighs
        // cheaper answers here; a sort nothing serves orders the record
        // handles by their encoded keys, the cursor pages the ordered
        // handles, so a no-limit sort never materializes the whole result
        // set before paging.
        if let Some(sort_doc) = sort {
            if let Some(hit) = self.find_sorted_arcs_planned(filter, sort_doc, skip, limit, None) {
                return Some(hit);
            }
            return self
                .page_sorted_handles(filter, sort_doc, &extras, skip_count, want)
                .map(|arcs| {
                    let n = arcs.len();
                    (
                        arcs,
                        WalkCounts {
                            keys_examined: 0,
                            docs_examined: n + skip_count,
                            n_returned: n,
                        },
                    )
                });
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
                if let Some((arcs, counts)) =
                    self.find_via_ordered_index_arcs(Some(f), &spec, None, limit, skip, None)
                {
                    return Some((arcs, counts));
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
                let mut keys_examined = 0usize;
                let mut docs_examined = 0usize;
                for rid in ids {
                    if crate::deadline::exceeded() {
                        break;
                    }
                    keys_examined += 1;
                    let Some(doc) = self.documents.get(&rid) else {
                        continue;
                    };
                    docs_examined += 1;
                    if !filter_matches_bytes(doc.as_bytes(), f, None, compiled_exprs.as_ref()) {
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
                let n_returned = out.len();
                return Some((
                    out,
                    WalkCounts {
                        keys_examined,
                        docs_examined,
                        n_returned,
                    },
                ));
            }
        }
        // 3) The plain collection scan, in record order.
        let mut out: Vec<Arc<crate::raw::StoredDoc>> = Vec::new();
        let mut skipped = 0usize;
        let mut docs_examined = 0usize;
        for doc in self.documents.values() {
            if crate::deadline::exceeded() {
                break;
            }
            docs_examined += 1;
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(
                    doc.as_bytes(),
                    f,
                    None,
                    &extras,
                    compiled_exprs.as_ref(),
                ) {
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
        // A collection scan reads no index keys at all: mongod reports
        // `totalKeysExamined: 0` for a COLLSCAN, whatever it fetched.
        let n_returned = out.len();
        Some((
            out,
            WalkCounts {
                keys_examined: 0,
                docs_examined,
                n_returned,
            },
        ))
    }

    fn find_filtered_hinted(
        &self,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
        extras: &QueryExtras,
        proj: Option<&ParsedProjection>,
        hint: Option<&IndexHint>,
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
        // The filter's `$expr` predicates, compiled once for this scan.
        let compiled_exprs = filter.and_then(crate::compiled_expr::CompiledExprs::for_filter);

        // Index-ordered top-N: when the requested sort is exactly an index's
        // key pattern and the filter is not selective enough to sort its own
        // matches, the index walk IS the sort, stop at skip+limit instead of
        // materializing and sorting every match. A collated query sorts in
        // memory instead: the walk order is the index's collation, and
        // staying off the path keeps every collated sort in one place.
        // Full-text and geospatial predicates are not btree predicates, so
        // they never take the index paths.
        let plain = extras.text.is_none() && extras.geo.is_none();
        // Explicit hint overrides default planner selection on the parsed lane too.
        let hint_natural_desc = match hint {
            Some(IndexHint::Natural { descending }) => Some(*descending),
            _ => None,
        };
        if let Some(h @ (IndexHint::Id | IndexHint::Named(_))) = hint {
            if plain {
                // An explicit `{_id: 1}` hint beside a sort on `_id` is the
                // primary key's walk, the plan mongod takes for it.
                if let IndexHint::Id = h {
                    if let Some(sort_doc) = sort {
                        if let Some(ascending) = self.id_sort_walk(filter, sort_doc, collation) {
                            if let Some((arcs, _)) = self
                                .find_via_id_walk_arcs(filter, !ascending, limit, skip, collation)
                            {
                                return arcs.iter().map(|a| materialize_stored(a, proj)).collect();
                            }
                        }
                    }
                }
                if let Some((_, _, mut ids)) = self.plan_with_hint(filter, collation, h) {
                    let mut seen: HashSet<u64> = HashSet::new();
                    ids.retain(|k| seen.insert(*k));
                    let mut docs = Vec::with_capacity(ids.len());
                    for rid in ids {
                        if crate::deadline::exceeded() {
                            break;
                        }
                        if let Some(doc) = self.documents.get(&rid) {
                            let matched = match filter {
                                Some(f) => filter_matches_bytes(
                                    doc.as_bytes(),
                                    f,
                                    coll,
                                    compiled_exprs.as_ref(),
                                ),
                                None => true,
                            };
                            if matched {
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
        if hint.is_none() {
            // The sort index's walk: the plain one for a simple effective
            // collation, and the collated `_id_`/collated secondary index
            // when the query carries the collection's own collation.
            let sorted_walk_collation = if self.id_collation_for(collation).is_some() {
                collation
            } else {
                None
            };
            if plain && (collation.is_none() || sorted_walk_collation.is_some()) {
                if let Some(sort) = sort {
                    if let Some((arcs, _)) = self.find_sorted_arcs_planned(
                        filter,
                        sort,
                        skip,
                        limit,
                        sorted_walk_collation,
                    ) {
                        return arcs.iter().map(|a| materialize_stored(a, proj)).collect();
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
            let range_collation = if self.id_collation_for(collation).is_some() {
                collation
            } else {
                None
            };
            if plain
                && (coll.is_none() || range_collation.is_some())
                && sort.is_none()
                && !near
                && natural.is_none()
            {
                if let Some(f) = filter {
                    if let Some(arcs) = self.find_id_range_arcs(f, limit, skip, range_collation) {
                        return arcs.iter().map(|a| materialize_stored(a, proj)).collect();
                    }
                    if let Some((_depth, spec)) = self.best_spec_depth(f, collation) {
                        if let Some((arcs, _)) = self
                            .find_via_ordered_index_arcs(filter, spec, None, limit, skip, collation)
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
                                if filter_matches_bytes(
                                    doc.as_bytes(),
                                    f,
                                    coll,
                                    compiled_exprs.as_ref(),
                                ) {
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
            _ if hint_natural_desc == Some(true) => Box::new(self.documents.values().rev()),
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
        let mut topk: Vec<(Vec<(crate::collection::KeyShape, Bson)>, Document)> = Vec::new();
        let mut out = Vec::new();
        // The distance of every collected document, measured on the STORED
        // document: a projection that drops the geo field cannot lose the
        // order.
        let mut near_dists: Vec<f64> = Vec::new();
        let mut skipped = 0usize;
        for doc in scan {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(
                    doc.as_bytes(),
                    f,
                    coll,
                    extras,
                    compiled_exprs.as_ref(),
                ) {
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
            let materialized = materialize_stored(doc, proj);
            if near {
                if let Some(plan) = &extras.geo {
                    // The distance is measured on the materialized document
                    // (the stored one when a projection dropped the geo
                    // field), so the order survives every projection.
                    let distance = geo_distance(&materialized, plan).unwrap_or_else(|| {
                        geo_distance(doc.parse(), plan).unwrap_or(f64::INFINITY)
                    });
                    near_dists.push(distance);
                }
            }
            out.push(materialized);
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
            // A requested sort wins over the distance order: mongod sorts a
            // `$near` query by the requested sort when one is given
            // (probed against mongod 9.0.9).
            if sort.is_none() {
                if extras.geo.is_some() {
                    let mut pairs: Vec<(f64, Document)> = near_dists.into_iter().zip(out).collect();
                    pairs
                        .sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                    out = pairs.into_iter().map(|(_, doc)| doc).collect();
                }
                return page_docs(out, limit, skip, None, coll);
            }
            return page_docs(out, limit, skip, sort, coll);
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
        self.find_all_extras_hinted(filter, collation, extras, None)
    }

    pub fn find_all_extras_hinted(
        &self,
        filter: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
        extras: &QueryExtras,
        hint: Option<&IndexHint>,
    ) -> Vec<Document> {
        // The index-candidates lane filters with the ORIGINAL filter, so
        // its `$expr` predicates are compiled from it.
        let compiled_original = filter.and_then(crate::compiled_expr::CompiledExprs::for_filter);
        // The no-limit find path shares `find_filtered`'s indexed fast
        // path, an equality query rides the best index (a hashed index's
        // empty bounds then return nothing, exactly like mongod), but it
        // is NOT capped at one batch: aggregation sources and distinct read
        // everything. Only text/geo queries keep the full scan.
        if extras.text.is_none() && extras.geo.is_none() {
            let hinted_ids = match hint {
                Some(IndexHint::Natural { .. }) => None,
                Some(h @ (IndexHint::Id | IndexHint::Named(_))) => self
                    .plan_with_hint(filter, collation, h)
                    .map(|(_, _, ids)| ids),
                None => filter.and_then(|f| self.index_candidates(f, collation)),
            };
            if let Some(mut ids) = hinted_ids {
                let mut seen: HashSet<u64> = HashSet::new();
                ids.retain(|k| seen.insert(*k));
                let coll = collation.map(|c| c.as_ref());
                let mut out = Vec::with_capacity(ids.len());
                for rid in ids {
                    if crate::deadline::exceeded() {
                        break;
                    }
                    if let Some(doc) = self.documents.get(&rid) {
                        let matched = match filter {
                            Some(f) => filter_matches_extras_bytes(
                                doc.as_bytes(),
                                f,
                                coll,
                                extras,
                                compiled_original.as_ref(),
                            ),
                            None => true,
                        };
                        if matched {
                            out.push(doc.parse().clone());
                        }
                    }
                }
                return out;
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
        // The filter's `$expr` predicates, compiled once for this scan.
        let compiled_exprs = filter.and_then(crate::compiled_expr::CompiledExprs::for_filter);

        let mut out = Vec::new();
        // Same byte-lane shape as `count_matching_extras`: the filter is
        // answered over the record's bytes, so only a MATCH is materialized.
        // A non-matching record costs one byte scan instead of a full BSON
        // decode plus a `OnceLock` entry retained for the record's lifetime.
        let scan: Box<dyn Iterator<Item = &Arc<crate::raw::StoredDoc>> + '_> = match &extras.text {
            Some(plan) if plan.candidates.is_some() => {
                let cands = plan.candidates.as_ref().expect("candidates");
                Box::new(cands.iter().filter_map(|dk| {
                    self.id_index
                        .get(dk.as_slice())
                        .and_then(|rid| self.documents.get(rid))
                }))
            }
            _ if matches!(hint, Some(IndexHint::Natural { descending: true })) => {
                Box::new(self.documents.values().rev())
            }
            _ => Box::new(self.documents.values()),
        };
        for doc in scan {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(
                    doc.as_bytes(),
                    f,
                    coll,
                    extras,
                    compiled_exprs.as_ref(),
                ) {
                    continue;
                }
            }
            out.push(doc.parse().clone());
        }
        if let Some(plan) = &extras.text {
            for doc in out.iter_mut() {
                let score = score_for(plan, doc);
                doc.insert(TEXT_SCORE_FIELD, Bson::Double(score));
            }
        }
        // A `$near` query orders its results by distance, mongod's
        // rule. The documents here are whole (the projection is applied
        // later), so the distance is always measurable.
        if let Some(plan) = &extras.geo {
            if matches!(plan.op, GeoOp::Near { .. }) {
                out.sort_by(|a, b| {
                    let da = geo_distance(a, plan).unwrap_or(f64::INFINITY);
                    let db = geo_distance(b, plan).unwrap_or(f64::INFINITY);
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                });
            }
        }
        out
    }

    /// The records a filter matches, as STORED records: the caller's read
    /// path answers over the bytes and materializes a document only for the
    /// shapes that need one.
    ///
    /// The INDEX lane comes first: when an index can narrow the filter, only
    /// its candidates are read and each of them is re-checked with the byte
    /// matcher, exactly like [`Self::find_all_extras`]. A collection scan
    /// answers when no index applies.
    ///
    /// `index_collation` is the collation the INDEX carries and
    /// `match_collation` the one the COMPARISON uses. The index lane runs
    /// only when the two agree: a simple index under a collated comparison
    /// would miss the documents the collation matches, and a collated index
    /// under a simple comparison would match the wrong ones. A caller that
    /// cannot name the index's collation (a pipeline carries only the
    /// command's) therefore scans.
    ///
    /// The records come back as `Arc` handles, so the caller pays a
    /// refcount bump per record and never copies the document bytes.
    pub fn matching_records(
        &self,
        filter: Option<&Document>,
        index_collation: Option<&Arc<MongodCollator>>,
        match_collation: Option<&MongodCollator>,
        extras: &QueryExtras,
    ) -> Vec<std::sync::Arc<crate::raw::StoredDoc>> {
        self.matching_records_hinted(filter, index_collation, match_collation, extras, None)
    }

    pub fn matching_records_hinted(
        &self,
        filter: Option<&Document>,
        index_collation: Option<&Arc<MongodCollator>>,
        match_collation: Option<&MongodCollator>,
        extras: &QueryExtras,
        hint: Option<&IndexHint>,
    ) -> Vec<std::sync::Arc<crate::raw::StoredDoc>> {
        // The index-candidates lane filters with the ORIGINAL filter, so
        // its `$expr` predicates are compiled from it.
        let compiled_original = filter.and_then(crate::compiled_expr::CompiledExprs::for_filter);
        let coll = match_collation;
        let index_ok = match (index_collation, match_collation) {
            (None, None) => true,
            (Some(i), Some(m)) => i.as_ref() == m,
            _ => false,
        };
        // A text or geo plan has its own candidate set, and the planner's
        // index lane does not carry it: the scan below answers those.
        if index_ok && extras.text.is_none() && extras.geo.is_none() {
            let hinted_ids = match hint {
                Some(IndexHint::Natural { .. }) => None,
                Some(h @ (IndexHint::Id | IndexHint::Named(_))) => self
                    .plan_with_hint(filter, index_collation, h)
                    .map(|(_, _, ids)| ids),
                None => {
                    if let Some(f) = filter {
                        if let Some(out) =
                            self.matching_records_by_exact_index(f, index_collation, coll)
                        {
                            return out;
                        }
                        self.index_candidates(f, index_collation)
                    } else {
                        None
                    }
                }
            };
            if let Some(mut ids) = hinted_ids {
                let mut seen: HashSet<u64> = HashSet::new();
                ids.retain(|k| seen.insert(*k));
                let mut out = Vec::with_capacity(ids.len());
                for rid in ids {
                    if crate::deadline::exceeded() {
                        break;
                    }
                    if let Some(doc) = self.documents.get(&rid) {
                        let matched = match filter {
                            Some(f) => filter_matches_extras_bytes(
                                doc.as_bytes(),
                                f,
                                coll,
                                extras,
                                compiled_original.as_ref(),
                            ),
                            None => true,
                        };
                        if matched {
                            out.push(doc.clone());
                        }
                    }
                }
                return out;
            }
        }
        let mut out = Vec::new();
        let scan: Box<dyn Iterator<Item = &Arc<crate::raw::StoredDoc>> + '_> = match &extras.text {
            Some(plan) if plan.candidates.is_some() => {
                let cands = plan.candidates.as_ref().expect("candidates");
                Box::new(cands.iter().filter_map(|dk| {
                    self.id_index
                        .get(dk.as_slice())
                        .and_then(|rid| self.documents.get(rid))
                }))
            }
            _ if matches!(hint, Some(IndexHint::Natural { descending: true })) => {
                Box::new(self.documents.values().rev())
            }
            _ => Box::new(self.documents.values()),
        };
        for doc in scan {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(
                    doc.as_bytes(),
                    f,
                    coll,
                    extras,
                    compiled_original.as_ref(),
                ) {
                    continue;
                }
            }
            out.push(doc.clone());
        }
        out
    }

    /// The records a filter matches, fetched through the winning index's
    /// keys, when those keys answer the predicate.
    ///
    /// mongod's IXSCAN over a field whose bounds cover the predicate needs
    /// NO residual filter: probed 9.0.9, `explain` for `{i: {$gte: 10000}}`
    /// over an indexed `i` shows a FETCH with no filter, and the residual
    /// filter comes back as soon as the query carries a predicate the
    /// bounds do not answer (`{i: {$gte: 10000}, s: 'x'}` keeps `s`).
    ///
    /// This lane is the COUNT_SCAN's exactness contract applied to a fetch:
    /// the same [`Self::count_constraint`] bounds (type-bracketed, so no
    /// other type leaks in) over the same index conditions (a clean,
    /// non-sparse, non-partial, uncollated, unhashed index that holds every
    /// document). The records under those keys are the records the matcher
    /// would return, so the predicate is decided on the INDEX KEY and the
    /// record's bytes are never read to answer it — the fetch becomes a
    /// pointer copy per match.
    ///
    /// The lane never chooses a different index than the planner does: it
    /// asks [`Self::best_spec_depth`] for the winner (the planner's own
    /// choice, without the candidate enumeration) and stands down when that
    /// winner cannot answer the predicate exactly. The key set it walks is a
    /// SUBSET of the planner's candidate range (the same bounds, bracketed),
    /// so the records come back in the same order the planner's lane gives
    /// them.
    fn matching_records_by_exact_index(
        &self,
        filter: &Document,
        index_collation: Option<&Arc<MongodCollator>>,
        match_collation: Option<&MongodCollator>,
    ) -> Option<Vec<std::sync::Arc<crate::raw::StoredDoc>>> {
        // One field, one predicate: a second field's predicate is not the
        // index's business, and the bounds would answer only part of it.
        if filter.len() != 1 {
            return None;
        }
        // A collated comparison is the collator's, not the encoding's.
        if match_collation.is_some() {
            return None;
        }
        // The planner's winner, chosen the way the planner chooses it.
        let (_, spec) = self.best_spec_depth(filter, index_collation)?;
        // The index must hold every document, one entry per document, and
        // its keys must be the encoded values (a hashed, wildcard, text or
        // geospatial index keys something else).
        if spec.fields.len() != 1
            || spec.multikey
            || spec.sparse
            || spec.partial_filter.is_some()
            || spec.collation.is_some()
            || spec.hashed_field.is_some()
            || spec.wildcard_prefix.is_some()
            || spec.geo.is_some()
            || spec.text.is_some()
        {
            return None;
        }
        let (field, predicate) = filter.iter().next()?;
        if spec.fields[0].0 != *field {
            return None;
        }
        let constraint = Self::count_constraint(predicate)?;
        // A range over an index that ever held a fallback-encoded key is
        // not entry-exact: the fallback's raw BSON bytes can begin with any
        // byte, so a byte range over them answers a different question.
        if matches!(constraint, ComponentConstraint::Range { .. }) && spec.fallback_keys {
            return None;
        }
        let entry = self.indexes.get(&spec.name)?;
        let ids = match entry {
            IndexEntry::Tree(tree) => walk_index(tree, &[constraint]),
            IndexEntry::Flat(map) => walk_flat_index(map, &[constraint]),
        };
        let mut out = Vec::with_capacity(ids.len());
        for rid in ids {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(doc) = self.documents.get(&rid) {
                out.push(doc.clone());
            }
        }
        Some(out)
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
        // The filter's `$expr` predicates, compiled once for this scan.
        let compiled_exprs = filter.and_then(crate::compiled_expr::CompiledExprs::for_filter);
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
                if !filter_matches_extras_bytes(
                    doc.as_bytes(),
                    f,
                    None,
                    extras,
                    compiled_exprs.as_ref(),
                ) {
                    continue;
                }
            }
            let keys = sort_keys_bytes(doc.as_bytes(), sort, &dirs)?;
            all.push(TopKEntry {
                keys: SortKeys::Owned(keys),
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
    pub(crate) fn page_sorted_handles(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        extras: &QueryExtras,
        skip_count: usize,
        want: Option<usize>,
    ) -> Option<Vec<Arc<crate::raw::StoredDoc>>> {
        // The filter's `$expr` predicates, compiled once for this scan.
        let compiled_exprs = filter.and_then(crate::compiled_expr::CompiledExprs::for_filter);
        let docs = self.documents.values().filter(|doc| match filter {
            Some(f) => filter_matches_extras_bytes(
                doc.as_bytes(),
                f,
                None,
                extras,
                compiled_exprs.as_ref(),
            ),
            None => true,
        });
        sorted_page(docs, sort, skip_count, want)
    }

    /// The page a sorted, filtered, limited read takes when the filter's own
    /// index wins the planner's weighing ([`CollectionState::sort_walk_wins`]):
    /// the index's candidates are fetched in its own order, and the page is
    /// sorted in memory. This is mongod's blocking-sort plan, `SORT` over the
    /// filter's `IXSCAN`, which reads the matches and nothing else where the
    /// sort index's walk reads its way across the whole collection.
    pub(crate) fn find_via_filter_index_sorted(
        &self,
        filter: &Document,
        sort: &Document,
        skip: Option<i64>,
        limit: Option<i64>,
    ) -> Option<(Vec<Arc<crate::raw::StoredDoc>>, WalkCounts)> {
        if let Some((_depth, spec)) = self.best_spec_depth(filter, None) {
            // Every candidate the filter's index admits, in its own order: the
            // blocking sort needs them all before it can name a page.
            let (candidates, counts) =
                self.find_via_ordered_index_arcs(Some(filter), spec, None, None, None, None)?;
            let arcs = sorted_page(candidates.iter(), sort, skip_n(skip), want_count(limit))?;
            let n_returned = arcs.len();
            return Some((
                arcs,
                WalkCounts {
                    keys_examined: counts.keys_examined,
                    docs_examined: counts.docs_examined,
                    n_returned,
                },
            ));
        }
        // Multi-branch `$or` index union followed by an in-memory sort over
        // only the union's deduplicated matches.
        let (_, ids, raw_keys) = self.plan_or_union(filter, None)?;
        let compiled = crate::compiled_expr::CompiledExprs::for_filter(filter);
        let mut candidates: Vec<Arc<crate::raw::StoredDoc>> = Vec::with_capacity(ids.len());
        let mut docs_examined = 0usize;
        for rid in ids {
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(doc) = self.documents.get(&rid) {
                docs_examined += 1;
                if filter_matches_bytes(doc.as_bytes(), filter, None, compiled.as_ref()) {
                    candidates.push(doc.clone());
                }
            }
        }
        let arcs = sorted_page(candidates.iter(), sort, skip_n(skip), want_count(limit))?;
        let n_returned = arcs.len();
        Some((
            arcs,
            WalkCounts {
                keys_examined: raw_keys,
                docs_examined,
                n_returned,
            },
        ))
    }

    /// A sorted page's record handles, planned: the sort index's own walk when
    /// that is the cheaper plan, the filter's index and an in-memory sort when
    /// it is. `None` when neither serves the query, and the caller scans.
    pub(crate) fn find_sorted_arcs_planned(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<(Vec<Arc<crate::raw::StoredDoc>>, WalkCounts)> {
        // A collated query takes the walk whenever its collation is the
        // index's: the filter's own index lane is byte-keyed, so there is
        // nothing to weigh the walk against, and the memory sort it replaces
        // is the collator's.
        let collated = collation.is_some();
        // The primary key's own walk, weighed against the filter's index the
        // same way a secondary sort index is: a selective filter still takes
        // its own index and a blocking sort.
        if let Some(ascending) = self.id_sort_walk(filter, sort, collation) {
            if !self.id_walk_wins(filter, skip, limit, collation) {
                if collated {
                    // The filter's own index is the cheaper plan, and a
                    // collated sort belongs to the caller's candidates lane:
                    // hand the query back so it sorts the few matches with
                    // the collator instead of walking the whole key space.
                    return None;
                }
                if let Some(f) = filter.filter(|f| !f.is_empty()) {
                    if let Some(hit) = self.find_via_filter_index_sorted(f, sort, skip, limit) {
                        return Some(hit);
                    }
                }
            }
            return self.find_via_id_walk_arcs(filter, !ascending, limit, skip, collation);
        }
        let walk = |spec: &IndexSpec| {
            self.find_via_ordered_index_arcs(filter, spec, Some(sort), limit, skip, collation)
        };
        if let Some(choice) = self.sort_choice(filter, sort, collation) {
            let spec = choice.spec;
            // An index that narrows the filter AND orders the sort needs no
            // weighing: its walk applies the filter's bounds and stops at the
            // page, so the filter's-index-plus-sort plan can only read more.
            if !collated && !choice.bounds_filter && !self.sort_walk_wins(filter, spec, skip, limit)
            {
                if let Some(f) = filter {
                    if let Some(hit) = self.find_via_filter_index_sorted(f, sort, skip, limit) {
                        return Some(hit);
                    }
                }
                return walk(spec);
            }
            if let Some(hit) = walk(spec) {
                return Some(hit);
            }
        }
        if !collated {
            if let Some(f) = filter {
                if let Some(hit) = self.find_via_filter_index_sorted(f, sort, skip, limit) {
                    return Some(hit);
                }
            }
        }
        None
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
        // The filter's `$expr` predicates, compiled once for this scan.
        let compiled_exprs = filter.and_then(crate::compiled_expr::CompiledExprs::for_filter);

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
                if !filter_matches_extras_bytes(
                    doc.as_bytes(),
                    f,
                    None,
                    extras,
                    compiled_exprs.as_ref(),
                ) {
                    continue;
                }
            }
            // The BORROWED key: a sort over one string field reads the
            // key out of the record's own bytes, so a candidate costs no
            // allocation at all and the keys the heap keeps are the
            // records' own bytes. Every other shape computes the owned
            // key, which answers the same order.
            let keys = match Self::single_string_field(sort) {
                Some(field) => match SortKeys::borrowed_string(doc.as_bytes(), field) {
                    Some(k) => k,
                    None => SortKeys::Owned(sort_keys_bytes(doc.as_bytes(), sort, &dirs)?),
                },
                None => SortKeys::Owned(sort_keys_bytes(doc.as_bytes(), sort, &dirs)?),
            };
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

    /// The single field a sort orders by, when the sort is exactly one field.
    ///
    /// The borrowed key names ONE field's value, so a sort over several
    /// fields (or over a field the sort does not name) has no borrowed key.
    fn single_string_field(sort: &Document) -> Option<&str> {
        if sort.len() != 1 {
            return None;
        }
        sort.iter().next().map(|(field, _)| field.as_str())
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
    fn count_via_index_hinted(&self, filter: &Document, hint: Option<&IndexHint>) -> Option<usize> {
        if matches!(hint, Some(IndexHint::Natural { .. })) {
            return None;
        }
        // The implicit `_id_` index, the store itself. Never multikey
        // (mongod rejects an array `_id`); ranges stand down once a
        // fallback-encoded `_id` entered the store.
        if !matches!(hint, Some(IndexHint::Named(_))) && filter.len() == 1 {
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
        if matches!(hint, Some(IndexHint::Id)) {
            return None;
        }
        let mut best: Option<(usize, usize)> = None;
        for spec in self.index_specs.values() {
            let explicit_named = matches!(hint, Some(IndexHint::Named(n)) if n == &spec.name);
            if matches!(hint, Some(IndexHint::Named(_))) && !explicit_named {
                continue;
            }
            if self.incomplete_indexes.contains_key(&spec.name)
                || (spec.hidden && !explicit_named)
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
            // A PREFIX `$regex` (or a bare regex) over a clean single-field
            // index: mongod's two intervals — the string range plus the
            // regex-VALUE range — counted from entries, no document read.
            // Probed 9.0.9: `count({s:{$regex:/^v1/}})` plans as
            // `COUNT > IXSCAN bounds=["[\"v1\", \"v2\")", "[/^v1/, /^v1/]"]`
            // with no FETCH and no residual.
            //
            // Only an EXACT pattern is claimed (`^` plus a literal, at most a
            // closing `$`): anything with more pattern after the literal makes
            // the range a superset the matcher must re-check. Only a CLEAN
            // index (one entry per document) and only when no key was ever
            // fallback-encoded — a range over raw BSON bytes can start with
            // any byte and would leak other types in.
            if filter.len() == 1 && spec.fields.len() == 1 && !spec.multikey && !spec.fallback_keys
            {
                if let Some(predicate) = filter.get(&spec.fields[0].0) {
                    if let Some(bounds) = Self::count_regex_bounds(predicate) {
                        if bounds.exact {
                            let lower =
                                crate::document::encoded_key(&Bson::String(bounds.prefix.clone()));
                            let string_constraint = if bounds.anchored_end {
                                ComponentConstraint::Exact(lower)
                            } else {
                                let Some(succ) = string_successor(&bounds.prefix) else {
                                    continue;
                                };
                                ComponentConstraint::Range {
                                    lower: Bound::Included(lower),
                                    upper: Bound::Excluded(crate::document::encoded_key(
                                        &Bson::String(succ),
                                    )),
                                }
                            };
                            let regex_constraint = ComponentConstraint::Exact(
                                crate::document::encoded_key(&bounds.regex),
                            );
                            let n = match entry {
                                IndexEntry::Tree(tree) => {
                                    count_entries_at(tree, std::slice::from_ref(&string_constraint))
                                        + count_entries_at(
                                            tree,
                                            std::slice::from_ref(&regex_constraint),
                                        )
                                }
                                IndexEntry::Flat(map) => {
                                    count_entries_flat(map, &[string_constraint])
                                        + count_entries_flat(map, &[regex_constraint])
                                }
                            };
                            if best.as_ref().map(|(d, _)| 1 > *d).unwrap_or(true) {
                                best = Some((1, n));
                            }
                            continue;
                        }
                    }
                }
            }
            // A COMPLEMENT (`$ne`/`$nin`) over a clean single-field index:
            // every entry under the index minus the entries at the excluded
            // keys. Probed 9.0.9 — mongod answers `count({f:{$ne:v}})` with
            // `COUNT > IXSCAN` on the two-interval bounds `[MinKey, v) ∪
            // (v, MaxKey]` and NO fetch, and `$nin` of n values with n+1
            // intervals, so the entry count is the answer.
            //
            // Only a CLEAN index: a multikey index holds one entry per array
            // element, so "all entries minus the excluded keys" would
            // over-count a document that holds the excluded value alongside
            // others. Only a SINGLE-FIELD index, for the same reason a
            // multi-component complement is left alone — the subtraction is
            // exact at the root of the tree and nowhere else.
            if filter.len() == 1 && spec.fields.len() == 1 && !spec.multikey {
                if let Some(predicate) = filter.get(&spec.fields[0].0) {
                    if let Some(exclude) = Self::count_complement(predicate) {
                        let excluded = |key: &Vec<u8>| {
                            let one = [ComponentConstraint::Exact(key.clone())];
                            match entry {
                                IndexEntry::Tree(tree) => count_entries_at(tree, &one),
                                IndexEntry::Flat(map) => count_entries_flat(map, &one),
                            }
                        };
                        let total = match entry {
                            IndexEntry::Tree(tree) => count_entries_at(tree, &[]),
                            IndexEntry::Flat(map) => count_entries_flat(map, &[]),
                        };
                        let excluded_total: usize = exclude.iter().map(excluded).sum();
                        // `exclude` is sorted and deduplicated, so no key is
                        // subtracted twice and the sum cannot exceed `total`.
                        let n = total.saturating_sub(excluded_total);
                        if best.as_ref().map(|(d, _)| 1 > *d).unwrap_or(true) {
                            best = Some((1, n));
                        }
                        continue;
                    }
                }
            }
            let mut constraints: Vec<ComponentConstraint> = Vec::new();
            for (field, _) in &spec.fields {
                let Some(predicate) = filter.get(field) else {
                    break;
                };
                let Some(constraint) = Self::count_constraint(predicate) else {
                    break;
                };
                // A multikey index's entries cannot decide a mixed range
                // exactly, and this lane never fetches a document to
                // re-check: leave it to the candidates lane.
                if spec.multikey && !super::multikey_bounds_safe(predicate) {
                    break;
                }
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

    /// What a `$regex` (or bare-regex) predicate asks an index for, or `None`
    /// when the pattern has no usable literal prefix.
    ///
    /// mongod's bounds for a prefix regex are **two** intervals (probed 9.0.9
    /// for `{$regex: /^v1/}`): the string range `["v1", "v2")` **and** a
    /// regex-VALUE range `[/^v1/, /^v1/]`. The second is what lets a field
    /// holding a regex value match, which `regex_query_matches` requires.
    ///
    /// `exact` is true when the pattern is nothing but `^` and a literal (with
    /// at most a closing `$`), so the string interval IS the answer and no
    /// document has to be read. A pattern with anything after the literal
    /// (`/^v1[0-9]/`) makes the interval a superset, so the caller must
    /// re-check with the matcher and this lane declines it.
    fn count_regex_bounds(predicate: &Bson) -> Option<RegexBounds> {
        let (pattern, options) = match predicate {
            Bson::RegularExpression(r) => (r.pattern.as_str(), r.options.as_str()),
            Bson::Document(d) => {
                // `$options` beside `$regex` would change what the pattern
                // means; this lane claims only the plain form.
                if d.len() != 1 {
                    return None;
                }
                match d.get("$regex")? {
                    Bson::String(p) => (p.as_str(), ""),
                    Bson::RegularExpression(r) => (r.pattern.as_str(), r.options.as_str()),
                    _ => return None,
                }
            }
            _ => return None,
        };
        // mongod keeps the tight range under `$options: "s"` and `"x"` and
        // loses it under `"i"` and `"m"` (probed 9.0.9). This lane claims only
        // the no-options case: `x` ignores whitespace inside the pattern, so
        // the literal prefix would have to be extracted differently, and `m`
        // changes what `^` means. Everything else falls back to the scan.
        if !options.is_empty() {
            return None;
        }
        let rest = pattern.strip_prefix('^')?;
        let (prefix, tail_at) = literal_prefix(rest);
        if prefix.is_empty() {
            return None;
        }
        let tail = &rest[tail_at..];
        Some(RegexBounds {
            anchored_end: tail == "$",
            exact: tail.is_empty() || tail == "$",
            prefix,
            // The regex-VALUE interval is keyed by the REGEX, whichever
            // spelling the query used: `{$regex: "^v1"}` and `{$regex: /^v1/}`
            // and a bare `/^v1/` all have to reach a field holding `/^v1/`.
            // Keying a string pattern as a string would look up the literal
            // text "^v1" instead and silently drop the stored regex.
            regex: Bson::RegularExpression(bson::Regex {
                pattern: pattern.to_string(),
                options: options.to_string(),
            }),
        })
    }

    /// The keys a `$ne`/`$nin` predicate excludes, or `None` when the
    /// predicate is not a complement over count-safe scalars.
    ///
    /// mongod's `$ne`/`$nin` index bounds are the GAPS between the sorted
    /// excluded keys — `[MinKey, v) ∪ (v, MaxKey]` for `$ne`, n+1 intervals
    /// for `$nin` of n values — so on an index holding one entry per document
    /// the answer is "every entry minus the entries at these keys".
    ///
    /// **A `null` operand excludes the null KEY and nothing else.** Probed
    /// 9.0.9 on a corpus holding an explicit `undefined`, an explicit `null`
    /// and a missing field: `{s:{$ne:null}}` returned the undefined document
    /// and the string, excluding only the null and the missing one. This
    /// engine keys a missing field as `encoded_key(Null)`
    /// (`index_paths_checked_raw`), so excluding the null key covers both —
    /// and it must NOT also exclude the undefined key, or the count would be
    /// one short.
    ///
    /// An `undefined` OPERAND is refused by mongod outright (code 2,
    /// "cannot compare to undefined"), so `validate_filter` rejects it before
    /// it reaches here; declining keeps the planner honest if it ever does.
    ///
    /// Arrays and documents stay off the path: a whole-array equality is not
    /// a multikey lookup (mongod COLLSCANs `{$ne:["v0"]}`), and document
    /// equality ignores field order while the encoded key does not. A regex
    /// operand is refused by `validate_filter` too.
    fn count_complement(predicate: &Bson) -> Option<Vec<Vec<u8>>> {
        fn count_safe(v: &Bson) -> bool {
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
                    | Bson::Null
            )
        }
        let Bson::Document(d) = predicate else {
            return None;
        };
        // Only the bare single-operator forms. A complement ANDed with
        // another operator on the same field would need an intersection the
        // subtraction cannot express.
        if d.len() != 1 {
            return None;
        }
        let values: Vec<&Bson> = if let Some(v) = d.get("$ne") {
            vec![v]
        } else if let Some(Bson::Array(items)) = d.get("$nin") {
            items.iter().collect()
        } else {
            return None;
        };
        let mut keys: Vec<Vec<u8>> = Vec::with_capacity(values.len());
        for v in values {
            if !count_safe(v) {
                return None;
            }
            keys.push(crate::document::encoded_key(v));
        }
        // Deduplicated so no key is subtracted twice; an empty `$nin: []`
        // excludes nothing, which is mongod's own fast-count answer.
        keys.sort();
        keys.dedup();
        Some(keys)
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
        // The tag a range bound brackets to comes from the shared
        // constructor: one definition of mongod's type bracketing, so the
        // count lane, the planner and the covered lane cannot drift apart.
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
                                let t = super::range_type_tag(v)?;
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
                    let (lower, upper) = super::bracketed_range(lo, hi, tag);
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
        // A collection scan's distinct keeps `undefined` and `null` APART.
        // Probed 9.0.9 with a raw OP_MSG client — mongosh serialises
        // JavaScript `undefined` as BSON null, so no shell probe reaches
        // this: over a corpus holding an explicit undefined and an explicit
        // null, `distinct` returned both. An earlier comment here folded
        // undefined into null; that was wrong, and it made the unindexed lane
        // disagree with the indexed one, which already keyed them apart.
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
        self.distinct_scan_borrowed_hinted(key, filter, None, coll, extras, want_reads, None)
    }

    pub fn distinct_scan_borrowed_hinted(
        &self,
        key: &str,
        filter: Option<&Document>,
        index_collation: Option<&Arc<MongodCollator>>,
        coll: Option<&MongodCollator>,
        extras: &QueryExtras,
        want_reads: bool,
        hint: Option<&IndexHint>,
    ) -> (Vec<Bson>, Vec<u64>) {
        // The filter's `$expr` predicates, compiled once for this scan.
        let compiled_exprs = filter.and_then(crate::compiled_expr::CompiledExprs::for_filter);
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
        let index_ok = match (index_collation, coll) {
            (None, None) => true,
            (Some(i), Some(m)) => i.as_ref() == m,
            _ => false,
        };
        let candidate_ids: Option<Vec<u64>> =
            if index_ok && extras.text.is_none() && extras.geo.is_none() {
                match hint {
                    Some(IndexHint::Natural { .. }) => None,
                    Some(h @ (IndexHint::Id | IndexHint::Named(_))) => self
                        .plan_with_hint(filter, index_collation, h)
                        .map(|(_, _, mut ids)| {
                            let mut dedup: HashSet<u64> = HashSet::new();
                            ids.retain(|k| dedup.insert(*k));
                            ids
                        }),
                    None => filter.and_then(|f| {
                        self.index_candidates(f, index_collation).map(|mut ids| {
                            let mut dedup: HashSet<u64> = HashSet::new();
                            ids.retain(|k| dedup.insert(*k));
                            ids
                        })
                    }),
                }
            } else {
                None
            };
        let iter: Box<dyn Iterator<Item = (u64, &Arc<crate::raw::StoredDoc>)> + '_> =
            if let Some(ids) = candidate_ids {
                Box::new(
                    ids.into_iter()
                        .filter_map(|rid| self.documents.get(&rid).map(|d| (rid, d))),
                )
            } else if matches!(hint, Some(IndexHint::Natural { descending: true })) {
                Box::new(self.documents.iter().rev().map(|(rid, d)| (*rid, d)))
            } else {
                Box::new(self.documents.iter().map(|(rid, d)| (*rid, d)))
            };
        for (rid, doc) in iter {
            let rid = &rid;
            if crate::deadline::exceeded() {
                break;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(
                    doc.as_bytes(),
                    f,
                    coll,
                    extras,
                    compiled_exprs.as_ref(),
                ) {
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
        self.count_matching_extras_hinted(filter, skip, limit, collation, extras, None)
    }

    pub fn count_matching_extras_hinted(
        &self,
        filter: Option<&Document>,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
        extras: &QueryExtras,
        hint: Option<&IndexHint>,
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
        // The filter's `$expr` predicates, compiled once for this scan.
        let compiled_exprs = filter.and_then(crate::compiled_expr::CompiledExprs::for_filter);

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
                if let Some(n) = self.count_via_index_hinted(f, hint) {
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
            let hinted_ids = match hint {
                Some(IndexHint::Natural { .. }) => None,
                Some(h @ (IndexHint::Id | IndexHint::Named(_))) => self
                    .plan_with_hint(filter, collation, h)
                    .map(|(_, _, ids)| ids),
                None => filter.and_then(|f| self.index_candidates(f, collation)),
            };
            if let Some(ids) = hinted_ids {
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
                    if let Some(f) = filter {
                        if !filter_matches_bytes(doc.as_bytes(), f, coll, compiled_exprs.as_ref()) {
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
                            return count;
                        }
                    }
                }
                return count;
            }
        }
        // The full-scan fallback. This used to parse every record and run the
        // parsed matcher, which on a collection with no usable index cost a
        // full BSON decode per document AND pinned a parsed copy of every one
        // of them for the record's lifetime (`StoredDoc::parse` caches into a
        // `OnceLock<Box<Document>>`). The byte matcher answers the same
        // question over the record's bytes and materializes only when the
        // filter actually needs the document (`$text`, a geo predicate).
        //
        // The parsed and byte matchers carry identical guards (`depth > 32`,
        // `filter.len() > 64`, `key.len() > 256`), so the answers agree; see
        // `tests/scan_bytes_match.rs`.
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
        for doc in scan {
            if crate::deadline::exceeded() {
                return count;
            }
            if let Some(f) = filter {
                if !filter_matches_extras_bytes(
                    doc.as_bytes(),
                    f,
                    coll,
                    extras,
                    compiled_exprs.as_ref(),
                ) {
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
