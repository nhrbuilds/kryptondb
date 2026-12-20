//! Index selection and sort planning.

use super::*;

impl CollectionState {
    /// The plan `find` would follow for this filter, without executing it.
    ///
    /// Mirrors the decision `find_filtered` makes, so an
    /// explain never disagrees with what a query actually does.
    pub fn find_plan(&self, filter: Option<&Document>) -> FindPlan {
        self.find_plan_hinted(filter, None)
    }

    /// The plan `find` would follow for this filter under an optional explicit
    /// `IndexHint`, without executing the query.
    pub fn find_plan_hinted(
        &self,
        filter: Option<&Document>,
        hint: Option<&IndexHint>,
    ) -> FindPlan {
        let total = self.documents.len();
        let mut plan = FindPlan {
            index_name: None,
            index_key: None,
            index_bounds: None,
            index_shape: None,
            or_branches: None,
            direction: "forward",
            keys_examined: total,
            docs_examined: total,
            n_returned: 0,
            total_docs: total,
            residual_filter: None,
        };
        let populate_single_index =
            |plan: &mut FindPlan, name: String, key: Document, ids: Vec<u64>| {
                let spec = self.index_specs.get(&name);
                let wildcard = filter.and_then(|f| {
                    spec.filter(|s| s.wildcard_prefix.is_some())
                        .and_then(|s| self.wildcard_plan_parts(s, f))
                });
                plan.index_bounds = match (&wildcard, filter) {
                    (Some((_key, bounds, _shape)), _) => Some(bounds.clone()),
                    (None, Some(f)) if name == "_id_" => id_index_explain_bounds(f).or_else(|| {
                        let mut b = Document::new();
                        b.insert(
                            "_id",
                            Bson::Array(vec![Bson::String("[MinKey, MaxKey]".into())]),
                        );
                        Some(b)
                    }),
                    (None, None) if name == "_id_" => {
                        let mut b = Document::new();
                        b.insert(
                            "_id",
                            Bson::Array(vec![Bson::String("[MinKey, MaxKey]".into())]),
                        );
                        Some(b)
                    }
                    (None, Some(f)) => spec.and_then(|s| {
                        hashed_explain_bounds(s, f)
                            .or_else(|| self.explain_index_bounds(s, f))
                            .or_else(|| self.explain_walk_bounds(None, s, false))
                    }),
                    (None, None) => spec.and_then(|s| self.explain_walk_bounds(None, s, false)),
                };
                let mut seen: HashSet<u64> = HashSet::new();
                let mut docs_examined = 0usize;
                let mut n_returned = 0usize;
                for rid in &ids {
                    if !seen.insert(*rid) {
                        continue;
                    }
                    if let Some(doc) = self.documents.get(rid) {
                        docs_examined += 1;
                        let matched = match filter {
                            Some(f) => filter_matches_bytes(doc.as_bytes(), f, None, None),
                            None => true,
                        };
                        if matched {
                            n_returned += 1;
                        }
                    }
                }
                plan.index_name = Some(name.clone());
                plan.index_key = Some(match &wildcard {
                    Some((key, _bounds, _shape)) => key.clone(),
                    None => key,
                });
                plan.index_shape = match (&wildcard, spec) {
                    (Some((_key, _bounds, shape)), _) => Some(shape.clone()),
                    (None, Some(s)) => Some(s.shape()),
                    (None, None) => Some(IndexShape {
                        multikey: false,
                        multikey_paths: {
                            let mut paths = Document::new();
                            paths.insert("_id", Bson::Array(Vec::new()));
                            paths
                        },
                        unique: true,
                        sparse: false,
                        partial: false,
                    }),
                };
                plan.keys_examined = ids.len();
                plan.docs_examined = docs_examined;
                plan.n_returned = n_returned;
                if let Some(f) = filter {
                    let answered = match (name.as_str(), spec) {
                        ("_id_", _) => match f.get("_id") {
                            Some(v) if predicate_fully_answered(v) => vec!["_id".to_string()],
                            _ => Vec::new(),
                        },
                        (_, Some(spec)) => self.explained_answered_fields(spec, f),
                        _ => Vec::new(),
                    };
                    plan.residual_filter = crate::explain_filter::residual_filter(
                        f,
                        &answered,
                        spec.and_then(|s| s.hashed_field.as_deref()),
                    );
                }
            };

        if let Some(h) = hint {
            match h {
                IndexHint::Natural { descending } => {
                    plan.direction = if *descending { "backward" } else { "forward" };
                    plan.keys_examined = 0;
                    plan.docs_examined = total;
                    if let Some(f) = filter {
                        plan.n_returned = self
                            .documents
                            .values()
                            .filter(|doc| filter_matches_bytes(doc.as_bytes(), f, None, None))
                            .count();
                        plan.residual_filter = crate::explain_filter::normalize_filter(f);
                    } else {
                        plan.n_returned = total;
                    }
                    return plan;
                }
                IndexHint::Id | IndexHint::Named(_) => {
                    if let Some((name, key, ids)) = self.plan_with_hint(filter, None, h) {
                        populate_single_index(&mut plan, name, key, ids);
                        return plan;
                    }
                }
            }
        }

        if let Some(f) = filter {
            // Plans describe collation-less queries: a collated index is
            // invisible to `explain` unless it also answers the simple query.
            if let Some((name, key, ids)) = self.plan_best(f, None) {
                populate_single_index(&mut plan, name, key, ids);
                return plan;
            }
            if let Some((branch_specs, ids, raw_keys)) = self.plan_or_union(f, None) {
                let mut branches = Vec::with_capacity(branch_specs.len());
                let mut all_answered = f.len() == 1 && f.contains_key("$or");
                for (name, key, bdoc) in branch_specs {
                    let spec = self.index_specs.get(&name);
                    let wildcard = spec
                        .filter(|s| s.wildcard_prefix.is_some())
                        .and_then(|s| self.wildcard_plan_parts(s, &bdoc));
                    let bounds = match &wildcard {
                        Some((_, bounds, _)) => Some(bounds.clone()),
                        None if name == "_id_" => id_index_explain_bounds(&bdoc),
                        None => spec.and_then(|s| {
                            hashed_explain_bounds(s, &bdoc)
                                .or_else(|| self.explain_index_bounds(s, &bdoc))
                        }),
                    };
                    let shape = match (&wildcard, spec) {
                        (Some((_, _, shape)), _) => Some(shape.clone()),
                        (None, Some(s)) => Some(s.shape()),
                        (None, None) => Some(IndexShape {
                            multikey: false,
                            multikey_paths: {
                                let mut paths = Document::new();
                                paths.insert("_id", Bson::Array(Vec::new()));
                                paths
                            },
                            unique: true,
                            sparse: false,
                            partial: false,
                        }),
                    };
                    let answered = match (name.as_str(), spec) {
                        ("_id_", _) => match bdoc.get("_id") {
                            Some(v) if predicate_fully_answered(v) => vec!["_id".to_string()],
                            _ => Vec::new(),
                        },
                        (_, Some(s)) => self.explained_answered_fields(s, &bdoc),
                        _ => Vec::new(),
                    };
                    if crate::explain_filter::residual_filter(
                        &bdoc,
                        &answered,
                        spec.and_then(|s| s.hashed_field.as_deref()),
                    )
                    .is_some()
                    {
                        all_answered = false;
                    }
                    branches.push(OrBranchPlan {
                        index_name: name,
                        index_key: match wildcard {
                            Some((k, _, _)) => k,
                            None => key,
                        },
                        index_bounds: bounds,
                        index_shape: shape,
                    });
                }
                let mut docs_examined = 0usize;
                let mut n_returned = 0usize;
                for rid in &ids {
                    if let Some(doc) = self.documents.get(rid) {
                        docs_examined += 1;
                        if filter_matches_bytes(doc.as_bytes(), f, None, None) {
                            n_returned += 1;
                        }
                    }
                }
                plan.or_branches = Some(branches);
                plan.keys_examined = raw_keys;
                plan.docs_examined = docs_examined;
                plan.n_returned = n_returned;
                plan.residual_filter = if all_answered {
                    None
                } else {
                    crate::explain_filter::normalize_filter(f)
                };
                return plan;
            }
            plan.n_returned = self
                .documents
                .values()
                .filter(|doc| filter_matches_bytes(doc.as_bytes(), f, None, None))
                .count();
            // A collection scan runs the whole predicate as its filter.
            plan.residual_filter = crate::explain_filter::normalize_filter(f);
        } else {
            plan.n_returned = total;
        }
        plan
    }

    /// The fields whose predicates the winning index answers exactly, the
    /// ones mongod leaves out of the plan's `filter`.
    ///
    /// A hashed component never answers its predicate (the hash collides, so
    /// the matcher re-checks); a plain component answers one while the
    /// predicate is exactly what the bounds express, an equality, a range,
    /// or an `$in` of scalars. A null, an array or an operator the bounds
    /// only approximate keeps the predicate in the filter (probed 9.0.9).
    pub(crate) fn explained_answered_fields(
        &self,
        spec: &IndexSpec,
        filter: &Document,
    ) -> Vec<String> {
        if spec.wildcard_prefix.is_some() {
            // A wildcard index answers the ONE path it walked; every other
            // path stays in the residual filter (probed 9.0.9).
            let Some(path) = self.wildcard_query_path(spec, filter) else {
                return Vec::new();
            };
            return match filter.get(&path) {
                Some(predicate) if predicate_fully_answered(predicate) => vec![path],
                _ => Vec::new(),
            };
        }
        let coll = spec.collation.as_deref();
        let mut out = Vec::new();
        for (field, _) in &spec.fields {
            let Some(predicate) = filter.get(field) else {
                break;
            };
            let hashed = spec.hashed_field.as_deref() == Some(field.as_str());
            let constraint = if hashed {
                component_constraint_hashed(predicate, coll)
            } else {
                component_constraint_collated(predicate, coll)
            };
            // The walk stops at the first component the filter cannot
            // constrain; nothing after it is answered either.
            if constraint.is_none() {
                break;
            }
            if !hashed && predicate_fully_answered(predicate) {
                out.push(field.clone());
            }
        }
        out
    }

    /// The candidate ids a single index yields for a filter, and how many key
    /// components the plan constrains.
    ///
    /// `None` means this index cannot be used. `Some((depth, ids))` means it
    /// can: `ids` is every document the constrained prefix admits.
    pub(super) fn plan_for_spec(
        &self,
        spec: &IndexSpec,
        filter: &Document,
    ) -> Option<(usize, Vec<u64>)> {
        let entry = self.indexes.get(&spec.name)?;
        let coll = spec.collation.as_deref();
        // A wildcard index is keyed by (path, value): the query's field name
        // selects the path, the predicate the value. Wildcards are always
        // stored as trees (their entries are two-component).
        if spec.wildcard_prefix.is_some() {
            return match entry {
                IndexEntry::Tree(tree) => self.plan_for_wildcard(spec, tree, filter, coll),
                IndexEntry::Flat(_) => None,
            };
        }
        let depth = self.plan_depth(spec, filter)?;
        let constraints = self.walk_constraints(spec, filter)?;
        let ids = match entry {
            IndexEntry::Tree(tree) => walk_index(tree, &constraints),
            IndexEntry::Flat(map) => walk_flat_index(map, &constraints),
        };
        Some((depth, ids))
    }

    /// Whether an index may answer this filter at all, and how many key
    /// components the filter constrains, the planner's choice, made
    /// WITHOUT enumerating candidates (the enumeration is the byproduct
    /// [`Self::plan_for_spec`] carries for the lanes that want it).
    pub(super) fn plan_depth(&self, spec: &IndexSpec, filter: &Document) -> Option<usize> {
        self.indexes.get(&spec.name)?;
        // Wildcards keep the candidates lane (their two-component keys walk
        // differently); the depth question only concerns plain indexes.
        if spec.wildcard_prefix.is_some() {
            return None;
        }
        // A sparse index holds only documents that HAVE the indexed field, so
        // it may only answer a query that requires the field to exist.
        if spec.sparse && !spec.fields.iter().all(|(f, _)| requires_field(filter, f)) {
            return None;
        }
        // A partial index holds only documents matching its filter, so it may
        // only answer a query that implies that filter.
        if let Some(pf) = &spec.partial_filter {
            if !query_implies(filter, pf) {
                return None;
            }
        }
        Some(self.walk_constraints(spec, filter)?.len())
    }

    /// One constraint per key component, up to the first component the
    /// filter does not constrain (or cannot constrain), the bounds the
    /// index walks ride.
    fn walk_constraints(
        &self,
        spec: &IndexSpec,
        filter: &Document,
    ) -> Option<Vec<ComponentConstraint>> {
        let coll = spec.collation.as_deref();
        let mut constraints: Vec<ComponentConstraint> = Vec::new();
        for (field, _) in &spec.fields {
            let Some(predicate) = filter.get(field) else {
                break;
            };
            let constraint = if spec.hashed_field.as_deref() == Some(field.as_str()) {
                component_constraint_hashed(predicate, coll)
            } else {
                component_constraint_collated(predicate, coll)
            };
            let Some(constraint) = constraint else {
                break;
            };
            // A multikey index's per-element entries answer a mixed range
            // only as candidates; walking the intersected bounds would drop
            // documents whose operators different elements satisfy.
            let constraint = if spec.multikey {
                super::multikey_constraint(predicate, constraint)
            } else {
                constraint
            };
            constraints.push(constraint);
        }
        if constraints.is_empty() {
            return None;
        }
        Some(constraints)
    }

    /// Plan for a wildcard index: the filter's field name is the indexed
    /// path, its predicate the indexed value.
    ///
    /// The wildcard index holds every leaf path of every document, so a
    /// query on one path can be answered exactly, but only when the query
    /// constrains that path alone (a second, unrelated predicate would need
    /// its own index entry to be answered from the wildcard tree).
    fn plan_for_wildcard(
        &self,
        spec: &IndexSpec,
        tree: &IndexTree,
        filter: &Document,
        coll: Option<&MongodCollator>,
    ) -> Option<(usize, Vec<u64>)> {
        let field = self.wildcard_query_path(spec, filter)?;
        let predicate = filter.get(&field)?;
        let constraint = component_constraint_collated(predicate, coll)?;
        let path_key = encoded_key_collated(&Bson::String(field.clone()), coll);
        let ids = walk_index(tree, &[ComponentConstraint::Exact(path_key), constraint]);
        Some((1, ids))
    }

    /// The path a wildcard index answers for this filter: the first field
    /// the filter constrains on a path the wildcard covers. A query with
    /// a logical operator beside it is not answered from a wildcard index
    /// (probed 9.0.9).
    fn wildcard_query_path(&self, spec: &IndexSpec, filter: &Document) -> Option<String> {
        let prefix = spec.wildcard_prefix.as_deref().unwrap_or("");
        for (field, _predicate) in filter {
            if field.starts_with('$') {
                // $and/$or/$nor trees are not answered from a wildcard index.
                return None;
            }
            if path_covered_by_wildcard(prefix, field) {
                return Some(field.clone());
            }
        }
        None
    }

    /// mongod's wildcard plan (probed 9.0.9): the index is keyed by
    /// (path, value), so the key pattern names `$_path` beside the
    /// queried path, the bounds name the path's point interval and the
    /// value's interval, and the index is never multikey.
    fn wildcard_plan_parts(
        &self,
        spec: &IndexSpec,
        filter: &Document,
    ) -> Option<(Document, Document, IndexShape)> {
        let path = self.wildcard_query_path(spec, filter)?;
        let mut key = Document::new();
        key.insert("$_path", Bson::Int32(1));
        key.insert(path.clone(), Bson::Int32(1));
        let mut bounds = Document::new();
        bounds.insert(
            "$_path",
            Bson::Array(vec![Bson::String(format!("[\"{path}\", \"{path}\"]"))]),
        );
        if let Some(value_bounds) = self.explain_field_bounds(Some(filter), &path, false) {
            bounds.insert(path.clone(), Bson::Array(value_bounds));
        }
        let mut multikey_paths = Document::new();
        multikey_paths.insert("$_path", Bson::Array(Vec::new()));
        multikey_paths.insert(path.clone(), Bson::Array(Vec::new()));
        let shape = IndexShape {
            multikey: false,
            multikey_paths,
            unique: false,
            sparse: false,
            partial: false,
        };
        Some((key, bounds, shape))
    }

    /// The index whose key is exactly this sort pattern (same fields in the
    /// same order with the same directions) and whose collation the query
    /// accepts. Walking that index yields the requested order directly.
    pub(crate) fn spec_serves_sort(
        &self,
        spec: &IndexSpec,
        sort: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> bool {
        if spec.collation.as_ref() != collation
            || spec.fields.len() != sort.len()
            || spec
                .fields
                .iter()
                .zip(sort.iter())
                .any(|((sf, _), (k, _))| {
                    // A hashed component's key order is the hash space, not the
                    // value space: it can never serve a sort.
                    sf != k || spec.hashed_field.as_deref() == Some(sf)
                })
        {
            return false;
        }
        // mongod walks an index backwards for a fully inverted sort
        // (`{i:-1}` over an `{i:1}` index); mixed directions need an index
        // whose components run that way. The walk direction is the sort's.
        let dirs: Vec<bool> = spec.fields.iter().map(|(_, a)| *a).collect();
        let want: Vec<bool> = sort.iter().map(|(_, v)| is_ascending(v)).collect();
        dirs.iter().zip(want.iter()).all(|(a, b)| a == b)
            || dirs.iter().zip(want.iter()).all(|(a, b)| a != b)
    }

    pub(crate) fn index_matching_sort(
        &self,
        sort: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<&IndexSpec> {
        self.index_specs
            .values()
            .find(|spec| !spec.hidden && self.spec_serves_sort(spec, sort, collation))
    }

    /// The index that answers `sort`, and the walk it would take: mongod
    /// plans a sorted find as the index's own order, so the plan IS the
    /// walk, backwards for a descending sort. `None` when no index can
    /// serve the sort (mongod then sorts in memory).
    ///
    /// The admission is the ordered walk's own, so the plan never names a
    /// walk the engine would not take.
    pub fn sort_plan(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<SortPlan> {
        self.sort_plan_hinted(filter, sort, skip, limit, collation, None)
    }

    /// Index-backed sort plan respecting an optional explicit `IndexHint`.
    pub fn sort_plan_hinted(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
        hint: Option<&IndexHint>,
    ) -> Option<SortPlan> {
        let spec = match hint {
            Some(IndexHint::Natural { .. }) | Some(IndexHint::Id) => return None,
            Some(IndexHint::Named(name)) => {
                let s = self.index_specs.get(name)?;
                if !self.spec_serves_sort(s, sort, collation) {
                    return None;
                }
                if self.incomplete_indexes.contains_key(&s.name) {
                    return None;
                }
                if s.multikey {
                    let constrained = filter
                        .map(|f| s.fields.iter().any(|(field, _)| f.contains_key(field)))
                        .unwrap_or(false);
                    if constrained {
                        return None;
                    }
                }
                s
            }
            None => {
                let s = self.ordered_walk_spec(filter, sort, collation)?;
                // A selective filter takes its own index and a blocking sort, so the
                // plan is that sort over the filter's scan, not this walk.
                if !self.sort_walk_wins(filter, s, skip, limit) {
                    return None;
                }
                s
            }
        };
        let dirs: Vec<bool> = sort.iter().map(|(_, v)| is_ascending(v)).collect();
        let index_dirs: Vec<bool> = spec.fields.iter().map(|(_, a)| *a).collect();
        // mongod walks the index backwards when the sort is the index's
        // reverse. A point bound is scanned forwards (probed 9.0.9: an
        // equality on the indexed field plans a forward scan even for a
        // descending sort).
        let inverted = index_dirs.iter().zip(dirs.iter()).all(|(a, b)| a != b);
        let point = self.walk_is_point_bound(filter, spec);
        let backward = inverted && !point;
        // The walk's own counts, what mongod's executionStats report for
        // the plan. A walk that cannot fill the page (it falls back to
        // sorting in memory) has no counts to report.
        let counts = self
            .find_via_ordered_index_arcs(filter, spec, Some(sort), limit, skip, collation)
            .map(|(_, c)| c);
        Some(SortPlan {
            name: spec.name.clone(),
            key: spec.key_document(),
            backward,
            bounds: self.explain_walk_bounds(filter, spec, backward),
            shape: Some(spec.shape()),
            keys_examined: counts.map(|c| c.keys_examined),
            docs_examined: counts.map(|c| c.docs_examined),
            n_returned: counts.map(|c| c.n_returned),
            residual_filter: filter.and_then(|f| {
                crate::explain_filter::residual_filter(
                    f,
                    &self.explained_answered_fields(spec, f),
                    spec.hashed_field.as_deref(),
                )
            }),
        })
    }

    /// Whether a filtered, sorted, limited read rides the sort index's own
    /// order.
    ///
    /// mongod's planner weighs two plans for a sorted find: the walk of the
    /// index that answers the sort, re-checking every document it fetches as
    /// it goes, and the filter's own index followed by a blocking sort of the
    /// matches (probed 9.0.9: `{user_id: X}` beside `sort({created_at: -1})`
    /// and `limit: 5` plans `SORT` over `IXSCAN user_id_1` when eight
    /// documents match, while a filter a quarter of the collection matches
    /// plans `LIMIT` over `IXSCAN created_at_-1`).
    ///
    /// The walk reads `skip + limit` matches scattered over the whole
    /// collection, so it examines about `(skip + limit) × total ÷ matches`
    /// entries and fetches that many documents; the filter's plan examines
    /// exactly the matches and sorts them. The two cost the same where the
    /// matches are the square root of that product, so a filter with fewer
    /// matches than that takes the filter's index.
    pub(crate) fn sort_walk_wins(
        &self,
        filter: Option<&Document>,
        sort_spec: &IndexSpec,
        skip: Option<i64>,
        limit: Option<i64>,
    ) -> bool {
        // A collated sort index is not weighed: a collated query sorts in
        // memory and the walk's bounds are the collator's, so the plan keeps
        // describing the walk it always did.
        if sort_spec.collation.is_some() {
            return true;
        }
        // Without a page nothing bounds the walk, and its order is what an
        // unlimited sorted find has always returned.
        let Some(page) = want_count(limit) else {
            return true;
        };
        let Some(f) = filter.filter(|f| !f.is_empty()) else {
            return true;
        };
        // No index narrows the filter: only the walk can serve the sort.
        let Some((_, filter_spec)) = self.best_spec_depth(f, None) else {
            return true;
        };
        // The sort's index IS the filter's: the walk already applies the
        // filter's bounds, so enumerating the same candidates to sort them
        // would read the same entries twice.
        if filter_spec.name == sort_spec.name {
            return true;
        }
        let want = skip_n(skip).saturating_add(page);
        // The break-even point: matches² = (skip + limit) × total.
        let break_even = ((want as f64) * (self.documents.len() as f64))
            .sqrt()
            .ceil() as usize;
        // An index whose candidates the planner cannot count cheaply keeps
        // the walk, the plan every sorted find had before this weighing.
        self.index_entries_at_least(f, filter_spec, break_even)
            .unwrap_or(true)
    }

    /// Whether an index admits at least `at_least` entries for a filter: the
    /// selectivity probe above, one bounded walk that fetches no document.
    /// `None` when this index's entries cannot be walked that way (a
    /// wildcard index keys them by path first).
    fn index_entries_at_least(
        &self,
        filter: &Document,
        spec: &IndexSpec,
        at_least: usize,
    ) -> Option<bool> {
        if spec.wildcard_prefix.is_some() {
            return None;
        }
        let entry = self.indexes.get(&spec.name)?;
        let constraints = self.walk_constraints(spec, filter)?;
        let dirs = vec![true; spec.fields.len()];
        let mut entries = Vec::new();
        walk_index_ordered(entry, &constraints, &dirs, at_least, &mut entries);
        Some(entries.len() >= at_least)
    }

    /// The index whose own order answers `sort`, with the same admission the
    /// ordered walk makes: an incomplete index, a multikey index whose
    /// indexed field the query constrains, and a collation the query does
    /// not share all keep the walk off the path.
    fn ordered_walk_spec(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<&IndexSpec> {
        // Distance and full-text predicates order results themselves, mongod
        // serves those from geo/text plans, never a btree walk.
        if let Some(f) = filter {
            if f.keys()
                .any(|k| matches!(k.as_str(), "$near" | "$nearSphere" | "$text" | "$geoWithin"))
            {
                return None;
            }
        }
        let spec = self.index_matching_sort(sort, collation)?;
        if self.incomplete_indexes.contains_key(&spec.name) {
            return None;
        }
        if spec.multikey {
            let constrained = filter
                .map(|f| spec.fields.iter().any(|(field, _)| f.contains_key(field)))
                .unwrap_or(false);
            if constrained {
                return None;
            }
        }
        Some(spec)
    }

    /// True when the filter pins the index's first component to one value:
    /// the walk then covers a single key, and mongod scans it forwards.
    fn walk_is_point_bound(&self, filter: Option<&Document>, spec: &IndexSpec) -> bool {
        let Some(f) = filter else { return false };
        let Some((field, _)) = spec.fields.first() else {
            return false;
        };
        match f.get(field) {
            Some(Bson::Document(ops)) => ops.contains_key("$eq"),
            Some(Bson::Array(_)) => false,
            Some(_) => true,
            None => false,
        }
    }

    /// mongod's index bounds for the walk, as its explain renders them: the
    /// scan's own order (a backwards scan starts at the top), with
    /// "MinKey"/"MaxKey" for an index nothing constrains and "inf"/"-inf"
    /// for the half-open end a filter asked for.
    ///
    /// Only a single-component index renders bounds here: a compound index's
    /// bounds are per component in the index's own order, which is not the
    /// walk's, so the engine leaves them out rather than guess.
    fn explain_walk_bounds(
        &self,
        filter: Option<&Document>,
        spec: &IndexSpec,
        backward: bool,
    ) -> Option<Document> {
        if spec.fields.len() != 1 {
            return None;
        }
        let (field, _) = &spec.fields[0];
        let bounds = self.explain_field_bounds(filter, field, backward)?;
        let mut out = Document::new();
        out.insert(field.clone(), Bson::Array(bounds));
        Some(out)
    }

    /// mongod's bounds for an index answering a filter: the range the
    /// filter asks for, in the scan's order. A compound index's bounds are
    /// per component in the index's own order, which the engine leaves out
    /// rather than guess.
    fn explain_index_bounds(&self, spec: &IndexSpec, filter: &Document) -> Option<Document> {
        if spec.fields.len() != 1 {
            return None;
        }
        let (field, _) = &spec.fields[0];
        let bounds = self.explain_field_bounds(Some(filter), field, false)?;
        let mut out = Document::new();
        out.insert(field.clone(), Bson::Array(bounds));
        Some(out)
    }

    /// mongod's bounds for one index field: one string per interval the
    /// filter asks for, in the scan's order.
    fn explain_field_bounds(
        &self,
        filter: Option<&Document>,
        field: &str,
        backward: bool,
    ) -> Option<Vec<Bson>> {
        let unbounded = || {
            let text = if backward {
                "[MaxKey, MinKey]"
            } else {
                "[MinKey, MaxKey]"
            };
            Some(vec![Bson::String(text.to_string())])
        };
        let Some(f) = filter else { return unbounded() };
        let Some(predicate) = f.get(field) else {
            return unbounded();
        };
        let one = |text: String| Some(vec![Bson::String(text)]);
        match predicate {
            // A plain value is an equality: mongod's bounds are the point.
            Bson::Document(ops) => {
                if ops.len() != 1 {
                    return None;
                }
                let (op, value) = ops.iter().next()?;
                let rendered = render_bound_value_checked(value)?;
                match op.as_str() {
                    "$eq" => one(format!("[{rendered}, {rendered}]")),
                    "$gte" => one(if backward {
                        format!("[inf, {rendered}]")
                    } else {
                        format!("[{rendered}, inf]")
                    }),
                    "$gt" => one(if backward {
                        format!("[inf, {rendered})")
                    } else {
                        format!("({rendered}, inf]")
                    }),
                    "$lte" => one(if backward {
                        format!("[{rendered}, -inf]")
                    } else {
                        format!("[-inf, {rendered}]")
                    }),
                    "$lt" => one(if backward {
                        format!("({rendered}, -inf]")
                    } else {
                        format!("[-inf, {rendered})")
                    }),
                    "$in" => {
                        let Bson::Array(items) = value else {
                            return None;
                        };
                        let mut points: Vec<String> = items
                            .iter()
                            .map(|v| {
                                let r = render_bound_value_checked(v)?;
                                Some(format!("[{r}, {r}]"))
                            })
                            .collect::<Option<Vec<String>>>()?;
                        // The scan visits the points in its own order.
                        if backward {
                            points.reverse();
                        }
                        Some(points.into_iter().map(Bson::String).collect())
                    }
                    _ => None,
                }
            }
            value => {
                let rendered = render_bound_value_checked(value)?;
                one(format!("[{rendered}, {rendered}]"))
            }
        }
    }
}
