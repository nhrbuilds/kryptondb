//! mongod's always-false predicate.
//!
//! When the query can never match a document, mongod's planner folds it
//! into an always-false expression and answers an explain with the EOF
//! stage (`predicateEvalsToFalse`) instead of a scan. The fold is
//! syntactic: a path's canonical predicate holds an expression and its
//! own negation (probed 8.3.9).
//!
//! The canonical forms, per path:
//!
//! | operator         | canonical form        |
//! |------------------|-----------------------|
//! | `$eq: v`         | `Eq(v)`               |
//! | `$ne: v`         | `Ne(v)`               |
//! | `$in: [v]`       | `Eq(v)` (one element) |
//! | `$in: [v, ...]`  | `In(S)`               |
//! | `$nin: [v]`      | `Ne(v)` (one element) |
//! | `$nin: [v, ...]` | `Nin(S)`              |
//! | `$all: [v, ...]` | `All(S)`              |
//! | `$in: []`        | always false          |
//! | `$all: []`       | always false          |
//! | `$nin: []`       | always true           |
//!
//! A path is always false when it holds `Eq(v)` and `Ne(v)` for the same
//! value, `In(S)` and `Nin(S)` for the same set, or `All(S)` and `Ne(v)`
//! for a `v` in `S` — the array would have to hold `v` and not hold it.
//!
//! A conjunction is always false when one of its clauses is. A
//! disjunction is always false when every branch is. `$nor` is the
//! negation of a disjunction. A branch of a disjunction is judged
//! against the constraints the enclosing conjunction has already
//! collected — which is how mongod's planner splits a query into its OR
//! branches with the rest of the query attached to each.
//!
//! The fold is deliberately conservative: where mongod does not fold,
//! neither does this. A `$not` over more than one operator has no
//! canonical negation, and an `$elemMatch` only folds on an empty
//! `$in`/`$all` — both probed 8.3.9.

use std::collections::BTreeMap;

use bson::{Bson, Document};

use crate::document::bson_equal;
use crate::document::is_operator_doc;

/// The truth of a predicate: three-valued, because a predicate can be
/// always false, always true, or either.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Verdict {
    /// The predicate holds for no document.
    False,
    /// The predicate holds for every document.
    True,
    /// The predicate holds for some documents.
    Either,
}

/// One canonical predicate atom.
#[derive(Clone, Debug)]
enum Atom {
    /// The value equals this.
    Eq(Bson),
    /// The value differs from this.
    Ne(Bson),
    /// The value is one of these.
    In(Vec<Bson>),
    /// The value is none of these.
    Nin(Vec<Bson>),
    /// The array holds all of these.
    All(Vec<Bson>),
    /// The operator itself can never hold.
    Never,
    /// The operator always holds.
    Always,
}

/// One path's canonical atoms.
#[derive(Clone, Default, Debug)]
struct PathPredicate {
    atoms: Vec<Atom>,
}

impl PathPredicate {
    /// Whether the path's own constraints contradict each other.
    fn contradicts(&self) -> bool {
        atoms_conflict_any(&self.atoms)
    }

    /// The path's truth.
    fn verdict(&self) -> Verdict {
        if self.atoms.iter().any(|a| matches!(a, Atom::Never)) || self.contradicts() {
            return Verdict::False;
        }
        if self.atoms.is_empty() {
            // The path constrains the value without saying which one —
            // `$gt` and friends. It holds for some documents and not for
            // others, so it cannot decide anything.
            return Verdict::Either;
        }
        if self.atoms.iter().all(|a| matches!(a, Atom::Always)) {
            return Verdict::True;
        }
        Verdict::Either
    }
}

/// Two atoms contradict when one is the other's negation.
fn atoms_conflict(a: &Atom, b: &Atom) -> bool {
    match (a, b) {
        (Atom::Eq(x), Atom::Ne(y)) | (Atom::Ne(y), Atom::Eq(x)) => values_equal(x, y),
        (Atom::In(s), Atom::Nin(t)) | (Atom::Nin(t), Atom::In(s)) => same_set(s, t),
        (Atom::All(s), Atom::Ne(v)) | (Atom::Ne(v), Atom::All(s)) => {
            s.iter().any(|x| values_equal(x, v))
        }
        _ => false,
    }
}

/// Whether two atoms contradict each other.
fn atoms_conflict_any(atoms: &[Atom]) -> bool {
    atoms
        .iter()
        .any(|a| atoms.iter().any(|b| atoms_conflict(a, b)))
}

/// Two value sets hold the same values.
fn same_set(a: &[Bson], b: &[Bson]) -> bool {
    a.len() == b.len() && a.iter().all(|x| b.iter().any(|y| values_equal(x, y)))
}

/// Value equality as mongod's planner sees it: an embedded document
/// compares field by field **in order** (probed 8.3.9: `$eq` against a
/// reordered document does not contradict `$ne`), while numbers compare
/// across their types.
fn values_equal(a: &Bson, b: &Bson) -> bool {
    match (a, b) {
        (Bson::Document(x), Bson::Document(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|((ka, va), (kb, vb))| ka == kb && values_equal(va, vb))
        }
        (Bson::Array(x), Bson::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(va, vb)| values_equal(va, vb))
        }
        _ => bson_equal(a, b),
    }
}

/// The constraints a conjunction has collected, path by path.
type Collected = BTreeMap<String, PathPredicate>;

/// A clause of a conjunction.
enum Clause<'a> {
    /// A path and its operator document.
    Path(&'a str, &'a Bson),
    /// `$and` — a nested conjunction.
    And(Vec<Clause<'a>>),
    /// `$or` — a disjunction.
    Or(Vec<Vec<Clause<'a>>>),
    /// `$nor` — the negation of a disjunction.
    Nor(Vec<Vec<Clause<'a>>>),
}

/// Whether the filter can never match a document — mongod's
/// `predicateEvalsToFalse`.
pub fn filter_is_always_false(filter: &Document) -> bool {
    let clauses = split_clauses(filter);
    let collected = Collected::new();
    eval_conjunction(&clauses, &collected) == Verdict::False
}

/// Split a filter document into its clauses.
fn split_clauses(filter: &Document) -> Vec<Clause<'_>> {
    let mut out = Vec::new();
    for (key, value) in filter.iter() {
        match key.as_str() {
            "$and" => {
                if let Bson::Array(items) = value {
                    out.push(Clause::And(
                        items
                            .iter()
                            .filter_map(|i| i.as_document())
                            .flat_map(split_clauses)
                            .collect(),
                    ));
                }
            }
            "$or" => {
                if let Bson::Array(items) = value {
                    out.push(Clause::Or(
                        items
                            .iter()
                            .filter_map(|i| i.as_document())
                            .map(split_clauses)
                            .collect(),
                    ));
                }
            }
            "$nor" => {
                if let Bson::Array(items) = value {
                    out.push(Clause::Nor(
                        items
                            .iter()
                            .filter_map(|i| i.as_document())
                            .map(split_clauses)
                            .collect(),
                    ));
                }
            }
            // A top-level `$not` is mongod's "unknown top level operator";
            // the validator rejects it before the planner sees it.
            "$not" => {}
            _ => out.push(Clause::Path(key, value)),
        }
    }
    out
}

/// The truth of a conjunction. The paths it collects constrain every
/// disjunction nested in it — that is how mongod's planner splits a query
/// into its OR branches with the rest of the query attached to each.
fn eval_conjunction(clauses: &[Clause<'_>], outer: &Collected) -> Verdict {
    let mut collected = outer.clone();
    collect_paths(clauses, &mut collected);
    let mut verdict = Verdict::True;
    for clause in clauses {
        let v = match clause {
            Clause::Path(path, _) => collected
                .get(*path)
                .map(|p| p.verdict())
                .unwrap_or(Verdict::True),
            Clause::And(subs) => eval_conjunction(subs, &collected),
            Clause::Or(branches) => eval_disjunction(branches, &collected),
            Clause::Nor(branches) => negate(eval_disjunction(branches, &collected)),
        };
        // A conjunction is false when one clause is, and true only when
        // every clause is — so an always-true clause is the identity.
        verdict = match (verdict, v) {
            (Verdict::False, _) | (_, Verdict::False) => Verdict::False,
            (Verdict::True, x) => x,
            (x, Verdict::True) => x,
            _ => Verdict::Either,
        };
        if verdict == Verdict::False {
            return Verdict::False;
        }
    }
    verdict
}

/// Collect the paths a conjunction constrains. A disjunction's branches
/// are alternatives, so their paths are not collected here.
fn collect_paths(clauses: &[Clause<'_>], collected: &mut Collected) {
    for clause in clauses {
        match clause {
            Clause::Path(path, value) => {
                let entry = collected.entry(path.to_string()).or_default();
                entry.atoms.extend(path_atoms(value));
            }
            Clause::And(subs) => collect_paths(subs, collected),
            Clause::Or(_) | Clause::Nor(_) => {}
        }
    }
}

/// The truth of a disjunction: false only when every branch is.
fn eval_disjunction(branches: &[Vec<Clause<'_>>], outer: &Collected) -> Verdict {
    let mut verdict = Verdict::False;
    for branch in branches {
        let v = eval_conjunction(branch, outer);
        // A disjunction is true when one branch is, and false only when
        // every branch is — so an always-false branch is the identity.
        verdict = match (verdict, v) {
            (Verdict::True, _) | (_, Verdict::True) => Verdict::True,
            (Verdict::False, x) => x,
            _ => Verdict::Either,
        };
        if verdict == Verdict::True {
            return Verdict::True;
        }
    }
    verdict
}

/// The negation of a verdict.
fn negate(v: Verdict) -> Verdict {
    match v {
        Verdict::False => Verdict::True,
        Verdict::True => Verdict::False,
        Verdict::Either => Verdict::Either,
    }
}

/// The canonical atoms of one path's predicate.
fn path_atoms(value: &Bson) -> Vec<Atom> {
    let Bson::Document(ops) = value else {
        // A plain value is an equality.
        return vec![Atom::Eq(value.clone())];
    };
    let mut out = Vec::new();
    for (op, arg) in ops.iter() {
        match op.as_str() {
            "$eq" => out.push(Atom::Eq(arg.clone())),
            "$ne" => out.push(Atom::Ne(arg.clone())),
            "$in" => match arg.as_array() {
                Some(items) if items.is_empty() => out.push(Atom::Never),
                Some(items) if items.len() == 1 => out.push(Atom::Eq(items[0].clone())),
                Some(items) => out.push(Atom::In(items.clone())),
                None => {}
            },
            "$nin" => match arg.as_array() {
                Some(items) if items.is_empty() => out.push(Atom::Always),
                Some(items) if items.len() == 1 => out.push(Atom::Ne(items[0].clone())),
                Some(items) => out.push(Atom::Nin(items.clone())),
                None => {}
            },
            "$all" => match arg.as_array() {
                Some(items) if items.is_empty() => out.push(Atom::Never),
                Some(items) => out.push(Atom::All(items.clone())),
                None => {}
            },
            "$not" => {
                if let Bson::Document(inner) = arg {
                    out.extend(negated_atoms(inner));
                }
            }
            "$elemMatch" => {
                // An $elemMatch whose own predicate can never hold leaves
                // the array with no matching element.
                if let Bson::Document(inner) = arg {
                    if elem_match_never_holds(inner) {
                        out.push(Atom::Never);
                    }
                }
            }
            // Every other operator constrains the value without saying
            // which one: it cannot contradict an equality.
            _ => {}
        }
    }
    out
}

/// Whether an `$elemMatch` predicate can never hold. mongod folds only
/// an empty `$in` or `$all` — a contradiction between two operators
/// inside the match is not folded (probed 8.3.9).
fn elem_match_never_holds(ops: &Document) -> bool {
    if is_operator_doc(ops) {
        // The operator form: the operators apply to the element itself.
        return ops.iter().any(|(op, arg)| {
            matches!(op.as_str(), "$in" | "$all")
                && arg.as_array().is_some_and(|items| items.is_empty())
        });
    }
    // The field form: a field whose own predicate is empty is enough.
    ops.iter()
        .any(|(_, value)| value.as_document().is_some_and(elem_match_never_holds))
}

/// The atoms of a negated operator document: the negation of its
/// predicate. A contradiction inside the negation holds always, and a
/// vacuous one holds never. A negation of more than one operator has no
/// canonical form — mongod does not fold it (probed 8.3.9).
fn negated_atoms(ops: &Document) -> Vec<Atom> {
    let atoms = path_atoms(&Bson::Document(ops.clone()));
    if atoms.iter().any(|a| matches!(a, Atom::Never)) || atoms_conflict_any(&atoms) {
        return vec![Atom::Always];
    }
    if ops.len() != 1 {
        return Vec::new();
    }
    match atoms.first() {
        Some(Atom::Always) => vec![Atom::Never],
        Some(Atom::Eq(v)) => vec![Atom::Ne(v.clone())],
        Some(Atom::Ne(v)) => vec![Atom::Eq(v.clone())],
        Some(Atom::In(s)) => vec![Atom::Nin(s.clone())],
        Some(Atom::Nin(s)) => vec![Atom::In(s.clone())],
        // "not all" has no canonical form.
        Some(Atom::All(_)) | Some(Atom::Never) | None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    fn is_false(filter: Document) -> bool {
        filter_is_always_false(&filter)
    }

    /// The truth table probed from mongod 8.3.9: every case here is a
    /// filter mongod's own planner answered with the EOF stage, or with
    /// a scan.
    #[test]
    fn matches_mongods_fold() {
        let folded = [
            doc! { "a": { "$eq": 1, "$ne": 1 } },
            doc! { "a": { "$in": [1, 2], "$nin": [1, 2] } },
            doc! { "a": { "$in": [1, 2], "$nin": [2, 1] } },
            doc! { "a": { "$in": [1], "$ne": 1 } },
            doc! { "a": { "$all": [1], "$ne": 1 } },
            doc! { "a": { "$all": [1, 2], "$ne": 2 } },
            doc! { "a": { "$all": [1], "$ne": 1.0 } },
            doc! { "a": { "$in": [] } },
            doc! { "a": { "$all": [] } },
            doc! { "a.b": { "$in": [] } },
            doc! { "a": { "$not": { "$nin": [] } } },
            doc! { "a": { "$elemMatch": { "$in": [] } } },
            doc! { "a": { "$elemMatch": { "$all": [] } } },
            doc! { "a": { "$elemMatch": { "b": { "$in": [] } } } },
            doc! { "a": { "$eq": { "x": 1 }, "$ne": { "x": 1 } } },
            doc! { "a": { "$eq": [1, 2], "$ne": [1, 2] } },
            doc! { "a": { "$eq": 1.0, "$ne": 1 } },
            doc! { "a": { "$eq": 1, "$ne": 1.0 } },
            doc! { "a": { "$eq": true, "$ne": true } },
            doc! { "a": { "$eq": null, "$ne": null } },
            doc! { "a": { "$in": [1], "$nin": [1.0] } },
            doc! { "a": { "$eq": 1, "$ne": 1, "$gt": 0 } },
            doc! { "a": { "$in": [] }, "b": 1 },
            doc! { "$and": [{ "a": { "$in": [] } }, { "b": 1 }] },
            doc! { "$and": [{ "a": { "$eq": 1, "$ne": 1 } }] },
            doc! { "$and": [{ "a": { "$eq": 1 } }, { "a": { "$ne": 1 } }] },
            doc! { "$and": [{ "a": { "$ne": 1 } }, { "a": { "$eq": 1 } }] },
            doc! { "$and": [{ "a": { "$not": { "$eq": 1 } } }, { "a": { "$eq": 1 } }] },
            doc! { "$and": [{ "a": { "$nin": [] } }, { "b": { "$in": [] } }] },
            doc! { "$and": [{ "$or": [{ "a": { "$in": [] } }] }] },
            doc! { "$and": [{ "$nor": [{ "a": { "$nin": [] } }] }] },
            doc! { "$or": [{ "a": { "$in": [] } }, { "b": { "$in": [] } }] },
            doc! { "$or": [{ "a": { "$eq": 1, "$ne": 1 } }, { "b": { "$in": [] } }] },
            doc! { "$or": [{ "a": { "$in": [] } }] },
            doc! { "$or": [{ "$and": [{ "a": { "$in": [] } }] }] },
            doc! { "$nor": [{ "a": { "$nin": [] } }] },
            doc! { "$nor": [{ "a": { "$nin": [] } }, { "b": 1 }] },
            doc! { "$nor": [{ "$and": [{ "a": { "$nin": [] } }] }] },
            doc! { "$nor": [{ "$or": [{ "a": { "$nin": [] } }] }] },
            doc! { "a": { "$eq": 1 }, "$or": [{ "a": { "$ne": 1 } }] },
        ];
        for filter in folded {
            assert!(is_false(filter.clone()), "expected EOF: {filter:?}");
        }

        let scanned = [
            doc! { "a": { "$eq": 1, "$ne": 2 } },
            doc! { "a": { "$in": [1, 2], "$nin": [1, 3] } },
            doc! { "a": { "$nin": [1], "$ne": 1 } },
            doc! { "a": { "$all": [1], "$ne": 2 } },
            doc! { "a": { "$nin": [] } },
            doc! { "a": { "$not": { "$in": [] } } },
            doc! { "a": { "$not": { "$eq": 1, "$ne": 1 } } },
            doc! { "a": { "$not": { "$gt": 5 } } },
            doc! { "a": { "$not": { "$eq": 1 } } },
            doc! { "a": { "$not": { "$ne": 1 } } },
            doc! { "a": { "$not": { "$all": [1] } } },
            doc! { "a": { "$not": { "$eq": 1, "$gt": 5 } } },
            doc! { "a": { "$eq": { "x": 1, "y": 2 }, "$ne": { "y": 2, "x": 1 } } },
            doc! { "a": { "$exists": false, "$eq": 1 } },
            doc! { "a": { "$exists": false, "$ne": 1 } },
            doc! { "a": { "$gt": 5, "$lt": 1 } },
            doc! { "a": { "$gte": 5, "$lt": 5 } },
            doc! { "a": { "$size": 0, "$ne": 1 } },
            doc! { "a": { "$type": "string", "$ne": "x" } },
            doc! { "a": { "$elemMatch": { "$eq": 1, "$ne": 1 } } },
            doc! { "a": { "$elemMatch": { "b": { "$eq": 1, "$ne": 1 } } } },
            doc! { "a": { "$elemMatch": { "b": { "$gt": 5 } } } },
            doc! { "a": { "$eq": 1 }, "b": { "$eq": 2 } },
            doc! { "$and": [{ "a": { "$eq": 1 } }, { "b": { "$eq": 2 } }] },
            doc! { "$or": [{ "a": 1 }, { "b": { "$in": [] } }] },
            doc! { "$or": [{ "a": { "$eq": 1 } }] },
            doc! { "$nor": [{ "a": { "$in": [] } }] },
            doc! { "$nor": [{ "a": 1 }, { "b": 2 }] },
            doc! { "$nor": [{ "a": { "$not": { "$all": [1] } } }] },
            doc! { "a": { "$eq": 1 }, "$or": [{ "a": { "$eq": 1 } }] },
            doc! { "a": { "$eq": 1 }, "$or": [{ "b": 2 }] },
        ];
        for filter in scanned {
            assert!(!is_false(filter.clone()), "expected a scan: {filter:?}");
        }
    }
}
