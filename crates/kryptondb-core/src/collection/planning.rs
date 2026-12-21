//! Index selection and sort planning.

use super::*;

/// How an index's own key order answers a sort: the sort's fields are the
/// index's key components after the ones the filter pins to a single value
/// ([`CollectionState::sort_ride`]), so one scan of the index yields the
/// requested order and no blocking sort is needed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SortRide {
    /// The walk reads the index backwards (a fully inverted sort).
    pub(crate) backward: bool,
}

impl SortRide {
    /// The direction the walk reads every key component in: the index's own,
    /// reversed for a backward walk.
    pub(crate) fn dirs(&self, spec: &IndexSpec) -> Vec<bool> {
        spec.fields
            .iter()
            .map(|(_, ascending)| *ascending != self.backward)
            .collect()
    }
}

/// The index a sorted find rides, and whether that index also narrows the
/// filter: when it does, the walk applies the filter's bounds AND stops at
/// the page, which the filter's-index-plus-blocking-sort plan cannot beat.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SortChoice<'a> {
    pub(crate) spec: &'a IndexSpec,
    pub(crate) bounds_filter: bool,
}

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
                    (None, None) => Some(id_index_shape()),
                };
                plan.keys_examined = ids.len();
                plan.docs_examined = docs_examined;
                plan.n_returned = n_returned;
                if let Some(f) = filter {
                    plan.residual_filter = match (name.as_str(), spec) {
                        // The `_id_` bounds answer an `_id` predicate outright
                        // when the index can name every value it admits.
                        ("_id_", _) => self.id_index_residual(f),
                        (_, Some(spec)) => crate::explain_filter::residual_filter(
                            f,
                            &self.explained_answered_fields(spec, f),
                            spec.hashed_field.as_deref(),
                        ),
                        _ => crate::explain_filter::residual_filter(f, &[], None),
                    };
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
            // A multikey index's per-element entries answer a mixed range
            // only as candidates, and a dotted path can cross an array even
            // when no document is multikey yet (see
            // [`super::component_constraint`]); both land here.
            let constraint = match super::component_constraint(spec, field, predicate, coll) {
                Some(constraint) => constraint,
                None => break,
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
        if let Some(value_bounds) = self.explain_field_bounds(Some(filter), &path, false, None) {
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

    /// How an index's own order answers a sort, when it does.
    ///
    /// The rule is the one a btree walk follows: a key is `(prefix, rest)`,
    /// and when the filter pins every component of `prefix` to a single
    /// value, the walk's order inside those entries is the order of `rest`.
    /// So the sort's fields must be `rest`'s leading components, in the
    /// index's own order, and within one walk direction: every component
    /// either runs the sort's way or every component runs against it (a
    /// fully inverted sort is served by walking backwards).
    ///
    /// A sort field the filter pins to a single value is skipped: it holds
    /// the same value in every row the walk yields, so it constrains
    /// nothing (`{g: G}` beside `sort({s: 1, g: 1})` is served by `(g, s)`,
    /// probed 9.0.9). A sort field before the pinned prefix is not: the
    /// walk is not ordered by it. Nor is one that sits after an
    /// unconstrained key (`(g, s, t)` does not answer `sort({t: 1})`
    /// under `{g: G}`; probed 9.0.9 plans `SORT` there).
    ///
    /// The pinning is a POINT bound only: a range leaves the walk free to
    /// move along that component, so a sort on the next key is not ordered.
    pub(crate) fn sort_ride(
        &self,
        spec: &IndexSpec,
        filter: Option<&Document>,
        sort: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<SortRide> {
        if spec.collation.as_ref() != collation {
            return None;
        }
        // A multikey index's entries are per element, so its key order is
        // not the document's value order once the query reaches into the
        // indexed field: the walk keeps out, as it does for a sort on the
        // whole key.
        if spec.multikey
            && filter.is_some_and(|f| spec.fields.iter().any(|(field, _)| f.contains_key(field)))
        {
            return None;
        }
        let pinned = self.pinned_prefix(spec, filter);
        let mut next = pinned;
        let mut matched = 0usize;
        let mut inverted = 0usize;
        for (field, direction) in sort.iter() {
            if self.field_is_pinned(spec, filter, field) {
                continue;
            }
            let (key_field, key_ascending) = spec.fields.get(next)?;
            // A hashed component's key order is the hash space, not the
            // value space: it can never serve a sort.
            if key_field != field || spec.hashed_field.as_deref() == Some(key_field.as_str()) {
                return None;
            }
            if *key_ascending == is_ascending(direction) {
                matched += 1;
            } else {
                inverted += 1;
            }
            next += 1;
        }
        // One walk direction: a mixed sort needs components running
        // different ways, which no single scan reproduces.
        if matched > 0 && inverted > 0 {
            return None;
        }
        Some(SortRide {
            backward: inverted > 0,
        })
    }

    /// The leading components of an index the filter pins to a single
    /// value, the bound the walk's order survives behind.
    fn pinned_prefix(&self, spec: &IndexSpec, filter: Option<&Document>) -> usize {
        let Some(f) = filter.filter(|f| !f.is_empty()) else {
            return 0;
        };
        let Some(constraints) = self.walk_constraints(spec, f) else {
            return 0;
        };
        constraints
            .iter()
            .take_while(|c| constraint_is_point(c))
            .count()
    }

    /// Whether the filter pins this field to one key on this index: the
    /// constraint the walk would build for it covers a single value.
    fn field_is_pinned(&self, spec: &IndexSpec, filter: Option<&Document>, field: &str) -> bool {
        let Some(f) = filter.filter(|f| !f.is_empty()) else {
            return false;
        };
        let Some(predicate) = f.get(field) else {
            return false;
        };
        super::component_constraint(spec, field, predicate, spec.collation.as_deref())
            .is_some_and(|c| constraint_is_point(&c))
    }

    /// The index that both narrows this filter and whose own order answers
    /// this sort, the deepest such index (fewest keys to read ties, then
    /// the planner's own order). `None` when no index does both.
    fn bounding_sort_spec(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<(usize, &IndexSpec)> {
        let f = filter.filter(|f| !f.is_empty())?;
        let mut best: Option<(usize, &IndexSpec)> = None;
        for spec in self.index_specs.values() {
            if self.incomplete_indexes.contains_key(&spec.name) || spec.hidden {
                continue;
            }
            let Some(depth) = self.plan_depth(spec, f) else {
                continue;
            };
            if self.sort_ride(spec, Some(f), sort, collation).is_none() {
                continue;
            }
            let better = match &best {
                None => true,
                Some((d, s)) => depth > *d || (depth == *d && spec.fields.len() < s.fields.len()),
            };
            if better {
                best = Some((depth, spec));
            }
        }
        best
    }

    /// The index a sorted find rides, and whether that index also narrows
    /// the filter. When it does, the walk already applies the filter's
    /// bounds and stops at the page, which no blocking sort can beat, so
    /// the weighing is skipped.
    pub(crate) fn sort_choice(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<SortChoice<'_>> {
        if let Some((_, spec)) = self.bounding_sort_spec(filter, sort, collation) {
            return Some(SortChoice {
                spec,
                bounds_filter: true,
            });
        }
        // No index both narrows the filter and orders the sort: ride the
        // best index that only orders it — the key that IS the sort when
        // there is one, else the shortest key the sort is a prefix of
        // (probed 9.0.9: `sort({a: 1})` rides `(a, b)` as readily as it
        // does `a_1`).
        let mut best: Option<&IndexSpec> = None;
        for spec in self.index_specs.values() {
            if spec.hidden || self.incomplete_indexes.contains_key(&spec.name) {
                continue;
            }
            if self.sort_ride(spec, filter, sort, collation).is_none() {
                continue;
            }
            best = match best {
                None => Some(spec),
                Some(current) => {
                    let exact = self.spec_serves_sort(spec, sort, collation);
                    let current_exact = self.spec_serves_sort(current, sort, collation);
                    let better = match (exact, current_exact) {
                        (true, false) => true,
                        (false, true) => false,
                        _ => spec.fields.len() < current.fields.len(),
                    };
                    Some(if better { spec } else { current })
                }
            };
        }
        best.map(|spec| SortChoice {
            spec,
            bounds_filter: false,
        })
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

    /// The direction an `_id` walk would read, when the primary key's own
    /// order answers this sort.
    ///
    /// The primary key is not an `IndexSpec`: it is the record store's own
    /// key map, so `index_specs` is never asked about `_id` and a sort on it
    /// used to fall through to a blocking sort. The map's order IS the `_id`
    /// order only while every key in it is a plain one (`id_keys_simple`):
    /// a fallback-encoded key sorts by its bytes, not by its value, so the
    /// walk refuses that state rather than returning the wrong order.
    ///
    /// mongod's `_id_` index carries the collection's own collation (probed
    /// 9.0.9: a collection created with `{locale: "en", strength: 1}` walks
    /// `_id_` and answers in the collator's order, and its duplicate-key
    /// check is the collator's too), which a byte-ordered map cannot
    /// reproduce, so a collated query sorts in memory instead.
    ///
    /// Distance and full-text predicates order their own results; mongod
    /// serves those from geo/text plans, never a btree walk.
    pub(crate) fn id_sort_walk(
        &self,
        filter: Option<&Document>,
        sort: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<bool> {
        if !self.id_keys_simple || sort.len() != 1 {
            return None;
        }
        // A query rides the `_id_` walk only when the index's order IS the
        // query's order: the index carries the collection's collation, so a
        // different collation sorts in memory, and so does BYTE order against
        // a collated index (an explicit `simple`, probed 9.0.9: the reference
        // plans SORT over COLLSCAN there). On a simple collection the index
        // is byte-ordered, and its walk serves both.
        if self.default_collation.is_none() {
            if collation.is_some() {
                return None;
            }
        } else if self.id_collation_for(collation).is_none() {
            return None;
        }
        // Distance and full-text predicates order results themselves, mongod
        // serves those from geo/text plans, never a btree walk.
        if filter.is_some_and(orders_its_own_results) {
            return None;
        }
        let (field, direction) = sort.iter().next()?;
        if field != "_id" {
            return None;
        }
        match direction {
            Bson::Int32(v) if *v == 1 || *v == -1 => Some(*v == 1),
            Bson::Int64(v) if *v == 1 || *v == -1 => Some(*v == 1),
            Bson::Double(v) if *v == 1.0 || *v == -1.0 => Some(*v == 1.0),
            _ => None,
        }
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
        // The primary key's own walk comes first: `{_id: 1|-1}` is the one
        // sort the `_id_` index answers, and the index is not an `IndexSpec`,
        // so nothing below would ever be asked about it. A hint that names
        // another index keeps that index's plan.
        let id_walk = match hint {
            Some(IndexHint::Named(_)) | Some(IndexHint::Natural { .. }) => None,
            Some(IndexHint::Id) | None => self.id_sort_walk(filter, sort, collation),
        };
        if let Some(ascending) = id_walk {
            // An explicit `{_id: 1}` hint IS the choice; otherwise the walk
            // is weighed against the filter's own index the same way a
            // secondary sort index is.
            let chosen = matches!(hint, Some(IndexHint::Id))
                || self.id_walk_wins(filter, skip, limit, collation);
            if chosen {
                return Some(self.id_sort_plan(filter, ascending, skip, limit, collation));
            }
        }
        let spec = match hint {
            Some(IndexHint::Natural { .. }) | Some(IndexHint::Id) => return None,
            Some(IndexHint::Named(name)) => {
                let s = self.index_specs.get(name)?;
                // The hint names the index, but the index must still answer
                // this sort for this filter.
                self.sort_ride(s, filter, sort, collation)?;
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
                let choice = self.ordered_walk_spec(filter, sort, collation)?;
                // The index that narrows the filter also orders the sort:
                // the walk applies the filter's bounds and stops at the
                // page, so nothing better exists to weigh against. Any
                // other index serving the sort is weighed against the
                // filter's own index and a blocking sort.
                if !choice.bounds_filter && !self.sort_walk_wins(filter, choice.spec, skip, limit) {
                    return None;
                }
                choice.spec
            }
        };
        // The walk reads the index backwards when every component of the
        // sort is the index's reverse (mongod's plan says `backward` and
        // renders the bounds from the top down). A component the filter
        // pins to one value contributes no direction (`sort_ride` skips
        // it), which is why an equality on the whole key scans forwards.
        let backward = self.sort_ride(spec, filter, sort, collation)?.backward;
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

    /// The plan mongod reports for a find sorted on the primary key: the
    /// `_id_` index walked in the sort's direction, backwards for a
    /// descending sort, its bounds the filter's when the filter names an
    /// `_id` range.
    ///
    /// A filter that pins `_id` to one value is scanned forwards whatever
    /// the sort asked for (probed 9.0.9: `{_id: 7, k: 3}` with
    /// `sort({_id: -1})` plans a forward `_id_` scan), the same rule the
    /// secondary walk follows.
    fn id_sort_plan(
        &self,
        filter: Option<&Document>,
        ascending: bool,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> SortPlan {
        let backward = !ascending && !Self::id_walk_is_point(filter);
        let counts = self
            .find_via_id_walk_arcs(filter, backward, limit, skip, collation)
            .map(|(_, c)| c);
        // The bounds are rendered in the key order the walk reads: the
        // collated one only when the walk itself is the collated index.
        let walk_collation = if self.id_index_collated.is_some() {
            self.id_collation_for(collation)
        } else {
            None
        };
        let mut key = Document::new();
        key.insert("_id", Bson::Int32(1));
        SortPlan {
            name: "_id_".to_string(),
            key,
            backward,
            bounds: self
                .explain_field_bounds(filter, "_id", backward, walk_collation)
                .map(|b| {
                    let mut out = Document::new();
                    out.insert("_id", Bson::Array(b));
                    out
                }),
            shape: Some(id_index_shape()),
            keys_examined: counts.map(|c| c.keys_examined),
            docs_examined: counts.map(|c| c.docs_examined),
            n_returned: counts.map(|c| c.n_returned),
            residual_filter: filter.and_then(|f| self.id_index_residual(f)),
        }
    }

    /// mongod's FETCH filter for a plan whose `_id_` bounds answer the
    /// filter's `_id` predicate: the other fields only (probed 9.0.9: an
    /// `_id` walk of `{_id: {$ne: 5}}` carries no fetch filter at all, and
    /// one of `{_id: {$ne: 5}, k: 1}` carries `{k: {$eq: 1}}`).
    fn id_index_residual(&self, filter: &Document) -> Option<Document> {
        let answered = filter.get("_id").is_some_and(predicate_fully_answered);
        if answered {
            // The bounds name every value the predicate admits, so the fetch
            // has only the other fields left to check.
            let mut rest = filter.clone();
            rest.remove("_id");
            if rest.is_empty() {
                None
            } else {
                crate::explain_filter::residual_filter(&rest, &[], None)
            }
        } else {
            crate::explain_filter::residual_filter(filter, &[], None)
        }
    }

    /// Whether the primary key's walk wins against the filter's own index
    /// followed by a blocking sort, the weighing
    /// [`Self::sort_walk_wins`] applies to a secondary sort index.
    pub(crate) fn id_walk_wins(
        &self,
        filter: Option<&Document>,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> bool {
        self.sort_walk_wins_over(filter, None, skip, limit, collation)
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
        self.sort_walk_wins_over(
            filter,
            Some(&sort_spec.name),
            skip,
            limit,
            sort_spec.collation.as_ref(),
        )
    }

    /// [`Self::sort_walk_wins`] for a walk of `sort_index`, named, or of the
    /// primary key when the name is `None`. The primary key's own plan is the
    /// same shape as a secondary index's: the walk reads `skip + limit`
    /// matches scattered across the collection, the filter's index reads only
    /// its matches and sorts them.
    fn sort_walk_wins_over(
        &self,
        filter: Option<&Document>,
        sort_index: Option<&str>,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> bool {
        // Without a page nothing bounds the walk, and its order is what an
        // unlimited sorted find has always returned.
        let Some(page) = want_count(limit) else {
            return true;
        };
        let Some(f) = filter.filter(|f| !f.is_empty()) else {
            return true;
        };
        // No index narrows the filter: only the walk can serve the sort.
        let Some((_, filter_spec)) = self.best_spec_depth(f, collation) else {
            return true;
        };
        // The sort's index IS the filter's: the walk already applies the
        // filter's bounds, so enumerating the same candidates to sort them
        // would read the same entries twice.
        if Some(filter_spec.name.as_str()) == sort_index {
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
        walk_index_ordered(entry, &constraints, &dirs, false, at_least, &mut entries);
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
    ) -> Option<SortChoice<'_>> {
        // Distance and full-text predicates order results themselves, mongod
        // serves those from geo/text plans, never a btree walk.
        if filter.is_some_and(orders_its_own_results) {
            return None;
        }
        let choice = self.sort_choice(filter, sort, collation)?;
        let spec = choice.spec;
        if self.incomplete_indexes.contains_key(&spec.name) {
            return None;
        }
        Some(choice)
    }

    /// True when the filter pins `_id` to one value: mongod then scans the
    /// primary key forwards whatever direction the sort asked for (probed
    /// 9.0.9: `{_id: 7, k: 3}` with `sort({_id: -1})` plans a forward
    /// `_id_` scan over the point bound).
    fn id_walk_is_point(filter: Option<&Document>) -> bool {
        let Some(f) = filter else { return false };
        match f.get("_id") {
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
        let bounds = self.explain_field_bounds(filter, field, backward, None)?;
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
        let bounds = self.explain_field_bounds(Some(filter), field, false, None)?;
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
        collation: Option<&Arc<MongodCollator>>,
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
                // `$ne`/`$nin` are the gaps around the excluded points,
                // written from the scan's own end (probed 9.0.9: a forward
                // walk of `{_id: {$ne: 5}}` is `["[MinKey, 5)", "(5,
                // MaxKey]"]` and a backward one `["[MaxKey, 5)", "(5,
                // MinKey]"]`).
                if let Some(excluded) = excluded_points(ops, collation) {
                    return Some(
                        if backward {
                            // From the top down: the highest point closes the
                            // first gap, the lowest opens the last.
                            let mut bounds = Vec::with_capacity(excluded.len() + 1);
                            let mut higher: Option<String> = None;
                            for point in excluded.iter().rev() {
                                match &higher {
                                    Some(top) => {
                                        bounds.push(Bson::String(format!("({top}, {point})")))
                                    }
                                    None => bounds.push(Bson::String(format!("[MaxKey, {point})"))),
                                }
                                higher = Some(point.clone());
                            }
                            let bottom = higher.unwrap_or_else(|| "MaxKey".to_string());
                            bounds.push(Bson::String(format!("({bottom}, MinKey]")));
                            bounds
                        } else {
                            let mut bounds = Vec::with_capacity(excluded.len() + 1);
                            let mut lower: Option<String> = None;
                            for point in &excluded {
                                match &lower {
                                    Some(bottom) => {
                                        bounds.push(Bson::String(format!("({bottom}, {point})")))
                                    }
                                    None => bounds.push(Bson::String(format!("[MinKey, {point})"))),
                                }
                                lower = Some(point.clone());
                            }
                            let top = lower.unwrap_or_else(|| "MinKey".to_string());
                            bounds.push(Bson::String(format!("({top}, MaxKey]")));
                            bounds
                        }
                        .into_iter()
                        .collect(),
                    );
                }
                // A pure range — one bound or two — renders through the
                // range parser: it knows the kind's own sentinels (a
                // string's upper end is `{}`, not `inf`) and picks the
                // tighter bound by the index's comparison.
                if ops
                    .keys()
                    .all(|k| matches!(k.as_str(), "$gt" | "$gte" | "$lt" | "$lte"))
                {
                    let range = crate::id_range::parse_collated(ops, collation)?;
                    if crate::id_range::is_empty(&range) {
                        return Some(Vec::new());
                    }
                    let kind = range
                        .lower
                        .as_ref()
                        .or(range.upper.as_ref())
                        .and_then(|b| crate::id_range::kind_of(&b.value))?;
                    let (min_text, max_text) = kind.sentinel_text();
                    let (lo_text, lo_incl) = match &range.lower {
                        Some(b) => (render_bound_value_checked(&b.value)?, b.inclusive),
                        None => (min_text.to_string(), true),
                    };
                    let (hi_text, hi_incl) = match &range.upper {
                        Some(b) => (render_bound_value_checked(&b.value)?, b.inclusive),
                        None => (max_text.to_string(), kind.unbounded_end_inclusive()),
                    };
                    let bracket = |incl: bool| if incl { '[' } else { '(' };
                    let closing = |incl: bool| if incl { ']' } else { ')' };
                    let text = if backward {
                        format!(
                            "{}{hi_text}, {lo_text}{}",
                            bracket(hi_incl),
                            closing(lo_incl)
                        )
                    } else {
                        format!(
                            "{}{lo_text}, {hi_text}{}",
                            bracket(lo_incl),
                            closing(hi_incl)
                        )
                    };
                    return one(text);
                }
                if ops.len() != 1 {
                    return None;
                }
                let (op, value) = ops.iter().next()?;
                // `$in` is a set of point intervals, and its value is an
                // array, which no bound text names: it renders before the
                // scalar path below.
                if op == "$in" {
                    let Bson::Array(items) = value else {
                        return None;
                    };
                    // The scan visits the points in the index's order, not
                    // the list's (mongod answers an `$in` `$sort`-free walk
                    // in key order).
                    let mut items: Vec<&Bson> = items.iter().collect();
                    if let Some(c) = collation {
                        items.sort_by_key(|v| crate::idkey::IdKey::of_collated(v, Some(c)));
                    }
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
                    return Some(points.into_iter().map(Bson::String).collect());
                }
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

/// The points a `$ne`/`$nin` predicate excludes, rendered the way mongod
/// renders a bound and in the order the index sorts them (probed 9.0.9: an
/// `_id` walk of `{_id: {$nin: [5, 9]}}` is `["[MinKey, 5)", "(5, 9)", "(9,
/// MaxKey]"]`). `None` when the predicate is not an exclusion, or holds a
/// value mongod's bound text cannot name.
fn excluded_points(ops: &Document, collation: Option<&Arc<MongodCollator>>) -> Option<Vec<String>> {
    if ops.len() != 1 {
        return None;
    }
    let mut values: Vec<&Bson> = match ops.iter().next()? {
        (op, value) if op == "$ne" => vec![value],
        (op, Bson::Array(values)) if op == "$nin" => values.iter().collect(),
        _ => return None,
    };
    values.sort_by_key(|v| match collation {
        Some(c) => crate::idkey::IdKey::of_collated(v, Some(c)),
        None => crate::idkey::IdKey::of(v),
    });
    values.dedup_by(|a, b| match collation {
        Some(c) => {
            crate::idkey::IdKey::of_collated(a, Some(c))
                == crate::idkey::IdKey::of_collated(b, Some(c))
        }
        None => crate::idkey::IdKey::of(a) == crate::idkey::IdKey::of(b),
    });
    values
        .iter()
        .map(|v| render_bound_value_checked(v))
        .collect()
}

/// Whether the filter holds a predicate that orders its own results or is
/// served by a plan of its own: a distance search, a geo containment or a
/// full-text search. A btree walk never answers one of those.
///
/// The operators sit at field level (`{loc: {$near: [0, 0]}}`) as well as at
/// the top level (`{$text: {...}}`), so the scan walks the whole predicate
/// tree rather than its top-level keys: a shallow check misses the field-level
/// form, and the walk then sorts by its index where the query asked for
/// distance or score.
fn orders_its_own_results(filter: &Document) -> bool {
    fn walk(doc: &Document) -> bool {
        doc.iter().any(|(key, value)| match key.as_str() {
            "$near" | "$nearSphere" | "$geoWithin" | "$geoIntersects" | "$text" => true,
            "$and" | "$or" | "$nor" => match value {
                Bson::Array(items) => items
                    .iter()
                    .any(|item| matches!(item, Bson::Document(d) if walk(d))),
                _ => false,
            },
            _ => matches!(value, Bson::Document(d) if walk(d)),
        })
    }
    walk(filter)
}
