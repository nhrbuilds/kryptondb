//! The filter an `explain` reply prints for a `find`.
//!
//! mongod does not echo the query's filter. It prints the parse tree it
//! built: shorthand equality grows an `$eq`, `$ne`/`$nin`/`$exists: false`
//! become `$not`, `$all` splits into its equalities, `$in` loses its
//! duplicates and picks up canonical value order, a bit mask is written as
//! the positions of its set bits, a type name is written as its type code,
//! and the children of every logical node are ordered by the kind of match
//! each one is. A COLLSCAN carries the whole predicate; a FETCH carries only
//! the part the index did not answer.
//!
//! Every rule here is a measurement, not a reading of anybody's source. The
//! probes under `scripts/provenance/filter/` ask a running server to explain
//! a filter and print what it answers; the rules below were written from
//! those answers, taken on mongod 8.3.9. `check_filter_order.py` in the same
//! directory replays a corpus against a live server and compares the printed
//! filter as **BSON bytes**, so a child in the wrong place fails even when
//! the document reads the same; its header records the shapes it cannot pin
//! and this module therefore does not promise.
//!
//! This file is a second implementation of those rules in this repository's
//! own form -- the clause tree, the sort key each clause carries and the
//! way a leaf is rendered are all written from the measured answers. It is
//! not a clean-room reimplementation; `NOTICE` records the provenance of
//! both the earlier and the present form.

use std::cmp::Ordering;

use bson::{doc, Bson, Document};

/// The kinds of match a clause can be, declared in the order a logical node
/// lists them.
///
/// The order is the measured one: the probes put every kind of match side by
/// side with every other kind it can be put beside, and this is the sequence
/// the server prints. Only the *relative* order is observable; the
/// declarations below carry no other meaning.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Kind {
    /// `$and`.
    All,
    /// `$or`.
    Any,
    /// `$nor`.
    Nor,
    /// `$elemMatch` over an embedded document.
    ElemMatchObject,
    /// `$elemMatch` over an operator document.
    ElemMatchValue,
    Size,
    Eq,
    Lte,
    Lt,
    Gt,
    Gte,
    Regex,
    Mod,
    Exists,
    In,
    BitsAllSet,
    BitsAllClear,
    BitsAnySet,
    BitsAnyClear,
    /// A `$not` clause. Its own position is late, and among `$not` clauses
    /// the server orders by the kind of match *inside* the `$not` first.
    Negated,
    Type,
    Where,
    Expression,
    /// An operator this module keeps as written: `$jsonSchema`, the geo
    /// operators, anything it has no rule for.
    ///
    /// `$text` never reaches a COLLSCAN filter -- the server answers it from
    /// a text index -- so where it sorts cannot be measured at all. This
    /// position is this module's own.
    Verbatim,
}

/// One child of a normalized filter.
#[derive(Clone, Debug)]
enum Clause {
    /// `{path: {op: value}}`, a path-bearing leaf.
    Test(Test),
    /// `{path: {$not: {op: value}}}`, which is also how `$ne`, `$nin` and
    /// `$exists: false` are printed.
    Denial(Denial),
    /// `$and`, `$or` or `$nor` over its members.
    Group(Group),
    /// `$expr`, every literal inside it wrapped in `$const`.
    Expression(Bson),
    /// `$where`, printed as a script.
    Script(Bson),
    /// An operator kept as written.
    Verbatim(Document),
}

/// A leaf that asserts one operator over one path.
#[derive(Clone, Debug)]
struct Test {
    path: String,
    kind: Kind,
    ops: Document,
}

/// A leaf that denies its path's predicate.
#[derive(Clone, Debug)]
struct Denial {
    path: String,
    ops: Document,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Connective {
    All,
    Any,
    Nor,
}

impl Connective {
    fn name(self) -> &'static str {
        match self {
            Connective::All => "$and",
            Connective::Any => "$or",
            Connective::Nor => "$nor",
        }
    }
}

/// A logical node: a connective over its members.
#[derive(Clone, Debug)]
struct Group {
    connective: Connective,
    members: Vec<Clause>,
}

impl Group {
    fn new(connective: Connective, members: Vec<Clause>) -> Group {
        Group {
            connective,
            members,
        }
    }

    /// A group whose members are put in the order a server prints them.
    fn sorted(connective: Connective, mut members: Vec<Clause>) -> Group {
        order(&mut members);
        Group::new(connective, members)
    }
}

// ------------------------------------------------------------------ rendering

impl Clause {
    /// The document this clause prints as.
    fn render(&self) -> Document {
        match self {
            Clause::Test(Test { path, ops, .. }) => one(path, Bson::Document(ops.clone())),
            Clause::Denial(Denial { path, ops }) => one(
                path,
                Bson::Document(doc! { "$not": Bson::Document(ops.clone()) }),
            ),
            Clause::Group(group) => list(group.connective.name(), &group.members),
            Clause::Expression(expr) => doc! { "$expr": expr.clone() },
            Clause::Script(code) => doc! { "$where": code.clone() },
            Clause::Verbatim(document) => document.clone(),
        }
    }

    /// The kind of match this clause is. A denial's own kind is [`Kind::Negated`];
    /// what it denies is listed by [`Clause::denied_kind`].
    fn kind(&self) -> Kind {
        match self {
            Clause::Test(test) => test.kind,
            Clause::Denial(_) => Kind::Negated,
            Clause::Group(group) => match group.connective {
                Connective::All => Kind::All,
                Connective::Any => Kind::Any,
                Connective::Nor => Kind::Nor,
            },
            Clause::Expression(_) => Kind::Expression,
            Clause::Script(_) => Kind::Where,
            Clause::Verbatim(_) => Kind::Verbatim,
        }
    }

    /// The kind of match inside a denial -- the tie-break a server applies
    /// before the path when it orders two `$not` clauses.
    fn denied_kind(&self) -> Kind {
        match self {
            Clause::Denial(Denial { ops, .. }) => strongest(ops),
            other => other.kind(),
        }
    }

    /// The path this clause sorts under: empty for a logical node, which
    /// therefore sorts ahead of any path.
    fn path(&self) -> &str {
        match self {
            Clause::Test(test) => &test.path,
            Clause::Denial(denial) => &denial.path,
            _ => "",
        }
    }

    /// Everything a server's ordering looks at, in one comparable value.
    fn key(&self) -> Key {
        let rest = match self {
            Clause::Test(_) => Payload::Nothing,
            // Denials of one kind on one path keep the order they came in.
            Clause::Denial(_) => Payload::Nothing,
            Clause::Group(group) => {
                Payload::Members(group.members.iter().map(Clause::key).collect())
            }
            // Two expressions of one path keep the order the query gave
            // them, like two equalities.
            Clause::Expression(_) => Payload::Nothing,
            Clause::Script(code) => Payload::Bytes(encoded(code)),
            Clause::Verbatim(document) => {
                Payload::Bytes(encoded(&Bson::Document(document.clone())))
            }
        };
        Key {
            kind: self.kind(),
            denied: self.denied_kind(),
            path: self.path().to_string(),
            rest,
        }
    }

    /// The clause that asserts the opposite of this one.
    fn negated(self) -> Clause {
        match self {
            Clause::Test(Test { path, ops, .. }) => Clause::Denial(Denial { path, ops }),
            Clause::Denial(Denial { path, ops }) => {
                // Denying a denial prints as a `$nor` of it; the server does
                // not cancel the two.
                let inner = Clause::Denial(Denial { path, ops });
                Clause::Verbatim(doc! { "$nor": [Bson::Document(inner.render())] })
            }
            Clause::Group(Group {
                connective: Connective::All,
                members,
            }) => Clause::Group(Group::sorted(
                Connective::Any,
                members.into_iter().map(Clause::negated).collect(),
            )),
            Clause::Group(Group {
                connective: Connective::Any,
                members,
            }) => Clause::Group(Group::sorted(
                Connective::All,
                members.into_iter().map(Clause::negated).collect(),
            )),
            // The opposite of "none of these" is "any of these", and the
            // server prints the branches themselves.
            Clause::Group(Group {
                connective: Connective::Nor,
                members,
            }) => Clause::Group(Group::new(Connective::Any, members)),
            other => Clause::Verbatim(doc! { "$nor": [Bson::Document(other.render())] }),
        }
    }
}

/// `{name: value}`, the one-entry document every leaf prints as.
fn one(name: &str, value: Bson) -> Document {
    let mut out = Document::new();
    out.insert(name.to_string(), value);
    out
}

/// `{name: [child, child, …]}`.
fn list(name: &str, members: &[Clause]) -> Document {
    let rendered: Vec<Bson> = members
        .iter()
        .map(|member| Bson::Document(member.render()))
        .collect();
    one(name, Bson::Array(rendered))
}

// -------------------------------------------------------------------- ordering

/// What an ordering looks at after the kind of match and the path.
enum Payload {
    /// Nothing: two leaves of one kind on one path are equal, and the
    /// server keeps the order the query gave them.
    Nothing,
    Members(Vec<Key>),
    Bytes(Vec<u8>),
}

impl Payload {
    fn rank(&self) -> u8 {
        match self {
            Payload::Nothing => 0,
            Payload::Members(_) => 1,
            Payload::Bytes(_) => 2,
        }
    }
}

impl PartialEq for Payload {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Payload {}

impl PartialOrd for Payload {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Payload {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Payload::Nothing, Payload::Nothing) => Ordering::Equal,
            (Payload::Members(mine), Payload::Members(theirs)) => mine.cmp(theirs),
            (Payload::Bytes(mine), Payload::Bytes(theirs)) => mine.cmp(theirs),
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

/// The order a logical node's children are printed in: the kind of match,
/// then (for a denial) the kind inside the denial, then the path, then
/// whatever makes the two distinguishable at all.
struct Key {
    kind: Kind,
    denied: Kind,
    path: String,
    rest: Payload,
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Key {}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        self.kind
            .cmp(&other.kind)
            .then_with(|| {
                if self.kind == Kind::Negated {
                    self.denied.cmp(&other.denied)
                } else {
                    Ordering::Equal
                }
            })
            .then_with(|| self.path.cmp(&other.path))
            .then_with(|| self.rest.cmp(&other.rest))
    }
}

/// Put clauses in the order a server prints them. Equal keys keep the order
/// they arrived in.
fn order(clauses: &mut [Clause]) {
    clauses.sort_by_key(Clause::key);
}

/// A value as the bytes it serializes to; the tie-break of last resort.
fn encoded(value: &Bson) -> Vec<u8> {
    bson::to_vec(&doc! { "value": value.clone() }).unwrap_or_default()
}

/// The earliest kind of match an operator document holds.
fn strongest(ops: &Document) -> Kind {
    ops.keys()
        .map(|op| kind_of(op))
        .min()
        .unwrap_or(Kind::Verbatim)
}

/// The kind of match an operator name stands for.
fn kind_of(op: &str) -> Kind {
    match op {
        "$elemMatch" => Kind::ElemMatchValue,
        "$size" => Kind::Size,
        "$eq" => Kind::Eq,
        "$lte" => Kind::Lte,
        "$lt" => Kind::Lt,
        "$gt" => Kind::Gt,
        "$gte" => Kind::Gte,
        "$regex" => Kind::Regex,
        "$mod" => Kind::Mod,
        "$exists" => Kind::Exists,
        "$in" => Kind::In,
        "$bitsAllSet" => Kind::BitsAllSet,
        "$bitsAllClear" => Kind::BitsAllClear,
        "$bitsAnySet" => Kind::BitsAnySet,
        "$bitsAnyClear" => Kind::BitsAnyClear,
        "$not" => Kind::Negated,
        "$nor" => Kind::Nor,
        "$type" => Kind::Type,
        "$where" => Kind::Where,
        "$expr" => Kind::Expression,
        _ => Kind::Verbatim,
    }
}

// ----------------------------------------------------------------- the filter

/// The normalized form of a whole filter: what a COLLSCAN prints.
pub fn normalize_filter(filter: &Document) -> Option<Document> {
    assemble(clauses_of(filter), false, None)
}

/// The part of `filter` the chosen index does not answer: what a FETCH
/// prints as its `filter`.
///
/// `answered` names the fields whose predicates the index's bounds cover. A
/// hashed index answers nothing -- a hash collision still forces the matcher
/// to re-check -- so a caller leaves its field out of `answered` and passes
/// it as `pinned` instead, which puts that predicate at the front of the
/// residual `$and` where the server puts it.
pub fn residual_filter(
    filter: &Document,
    answered: &[String],
    pinned: Option<&str>,
) -> Option<Document> {
    let mut clauses = clauses_of(filter);
    clauses.retain(|clause| match clause {
        Clause::Test(test) => !answered.iter().any(|field| field == &test.path),
        _ => true,
    });
    assemble(clauses, true, pinned)
}

/// Serialize a clause list: one clause prints as itself, several print as an
/// `$and` (and a lone `$expr` prints inside one too, as a server does).
fn assemble(mut clauses: Vec<Clause>, residual: bool, pinned: Option<&str>) -> Option<Document> {
    if clauses.is_empty() {
        return None;
    }
    order(&mut clauses);
    if residual {
        clauses = open_up(clauses);
        expression_first(&mut clauses);
        if let Some(path) = one_path(&clauses) {
            clauses = denials_first(clauses, &path);
        }
    } else if splices(&clauses) {
        // Outside a residual the server keeps a `$nor` only when it is the
        // whole filter; beside any other clause, or with an `$or` branch, it
        // prints as the conjunction of denials it means.
        clauses = open_up(clauses);
        order(&mut clauses);
    }
    if let Some(path) = pinned {
        pin(&mut clauses, path);
    }
    match clauses.len() {
        0 => None,
        1 if !matches!(clauses[0], Clause::Expression(_)) => Some(clauses.remove(0).render()),
        _ => Some(list("$and", &clauses)),
    }
}

/// Whether a COLLSCAN view of this clause list rewrites its `$nor`s.
///
/// A `$nor` that is the entire filter prints as a `$nor`; one that keeps
/// company does not, and neither does one of whose branches is an `$or`.
fn splices(clauses: &[Clause]) -> bool {
    if clauses.len() > 1 {
        return true;
    }
    match &clauses[0] {
        Clause::Group(Group {
            connective: Connective::Nor,
            members,
        }) => members.iter().any(|member| {
            matches!(
                member,
                Clause::Group(Group {
                    connective: Connective::Any,
                    ..
                })
            )
        }),
        _ => false,
    }
}

/// A FETCH's residual puts a two-clause `$expr` ahead of its equality, while
/// a COLLSCAN of the same pair keeps the match-kind order. This is the
/// observed behaviour of that one pair, not a change to the ordering.
fn expression_first(clauses: &mut [Clause]) {
    if clauses.len() != 2 {
        return;
    }
    let expression = clauses
        .iter()
        .position(|clause| matches!(clause, Clause::Expression(_)));
    let equality = clauses
        .iter()
        .position(|clause| matches!(clause, Clause::Test(Test { kind: Kind::Eq, .. })));
    if let (Some(expression), Some(equality)) = (expression, equality) {
        if expression > equality {
            clauses.swap(expression, equality);
        }
    }
}

/// The one path every leaf rides, when there is exactly one.
fn one_path(clauses: &[Clause]) -> Option<String> {
    let mut path: Option<&str> = None;
    for clause in clauses {
        match clause {
            Clause::Test(test) => match path {
                Some(seen) if seen == test.path => {}
                None => path = Some(&test.path),
                Some(_) => return None,
            },
            Clause::Denial(denial) => match path {
                Some(seen) if seen == denial.path => {}
                None => path = Some(&denial.path),
                Some(_) => return None,
            },
            _ => return None,
        }
    }
    path.map(str::to_string)
}

/// A residual whose every leaf rides one path prints that path's denials
/// before its comparisons, where a COLLSCAN keeps match-kind order.
fn denials_first(clauses: Vec<Clause>, path: &str) -> Vec<Clause> {
    let mut front: Vec<Clause> = Vec::with_capacity(clauses.len());
    let mut tail: Vec<Clause> = Vec::new();
    for clause in clauses {
        match &clause {
            Clause::Denial(_) => front.push(clause),
            Clause::Test(test) if test.path == path => tail.push(clause),
            _ => front.push(clause),
        }
    }
    front.append(&mut tail);
    front
}

/// Put the first leaf riding `path` at the front -- what the server does
/// with a hashed index's predicate in a residual.
fn pin(clauses: &mut Vec<Clause>, path: &str) {
    let found = clauses
        .iter()
        .position(|clause| matches!(clause, Clause::Test(test) if test.path == path));
    if let Some(index) = found {
        let clause = clauses.remove(index);
        clauses.insert(0, clause);
    }
}

/// Rewrite each top-level `$nor` as the conjunction of denials it is, and
/// append those after the other clauses. A `$nor` nested inside a logical
/// clause is opened up in place. A residual always does this; a COLLSCAN
/// does it only when the `$nor` is not the whole filter (see [`splices`]).
fn open_up(mut clauses: Vec<Clause>) -> Vec<Clause> {
    let mut kept: Vec<Clause> = Vec::with_capacity(clauses.len());
    let mut moved: Vec<Clause> = Vec::new();
    for clause in clauses.drain(..) {
        match clause {
            Clause::Group(Group {
                connective: Connective::Nor,
                members,
            }) => {
                for member in members {
                    push_denial(member, &mut moved);
                }
            }
            other => kept.push(open_inside(other)),
        }
    }
    kept.append(&mut moved);
    kept
}

/// Append the denial of one `$nor` branch to a conjunction.
///
/// A branch that is an `$or` is denied as the conjunction of its members'
/// denials, and that conjunction joins its neighbours instead of nesting
/// inside them -- a server flattens nested `$and`s.
fn push_denial(branch: Clause, into: &mut Vec<Clause>) {
    match branch.negated() {
        Clause::Group(Group {
            connective: Connective::All,
            members,
        }) => into.extend(members),
        denial => into.push(denial),
    }
}

fn open_inside(clause: Clause) -> Clause {
    match clause {
        Clause::Group(Group {
            connective: Connective::All,
            members,
        }) => {
            let mut expanded: Vec<Clause> = Vec::with_capacity(members.len());
            for member in members {
                match member {
                    Clause::Group(Group {
                        connective: Connective::Nor,
                        members,
                    }) => {
                        for branch in members {
                            push_denial(branch, &mut expanded);
                        }
                    }
                    other => expanded.push(open_inside(other)),
                }
            }
            Clause::Group(Group::new(Connective::All, expanded))
        }
        Clause::Group(Group {
            connective: Connective::Any,
            members,
        }) => Clause::Group(Group::new(
            Connective::Any,
            members.into_iter().map(open_inside).collect(),
        )),
        other => other,
    }
}

// -------------------------------------------------------------------- parsing

/// One filter document as the clauses it asserts, with a nested `$and`
/// flattened into the same list (a server flattens it too).
fn clauses_of(filter: &Document) -> Vec<Clause> {
    let mut out: Vec<Clause> = Vec::new();
    for (key, value) in filter {
        match key.as_str() {
            "$and" => {
                for branch in documents(value) {
                    out.extend(clauses_of(branch));
                }
            }
            "$or" | "$nor" => {
                let mut members: Vec<Clause> =
                    documents(value).into_iter().filter_map(clause_of).collect();
                order(&mut members);
                let connective = if key == "$or" {
                    Connective::Any
                } else {
                    Connective::Nor
                };
                match members.len() {
                    0 => {}
                    // A one-branch `$or` unwraps to its branch; a
                    // one-branch `$nor` unwraps to that branch's denial.
                    1 => {
                        let only = members.remove(0);
                        out.push(if connective == Connective::Any {
                            only
                        } else {
                            only.negated()
                        });
                    }
                    _ => out.push(Clause::Group(Group::new(connective, members))),
                }
            }
            "$expr" => out.push(Clause::Expression(template(value))),
            "$where" => {
                if let Some(code) = as_script(value) {
                    out.push(Clause::Script(code));
                }
            }
            // The server strips a comment from what it prints.
            "$comment" => {}
            other if other.starts_with('$') => {
                out.push(Clause::Verbatim(one(other, value.clone())));
            }
            field => out.extend(field_clauses(field, value)),
        }
    }
    out
}

/// One document used where a single clause is wanted: a lone clause stays
/// itself, several become an `$and` of them, and a document that asserts
/// nothing asserts nothing.
fn clause_of(filter: &Document) -> Option<Clause> {
    let mut clauses = clauses_of(filter);
    order(&mut clauses);
    match clauses.len() {
        0 => None,
        1 => clauses.pop(),
        _ => Some(Clause::Group(Group::new(Connective::All, clauses))),
    }
}

/// The document children of a logical operator's value.
fn documents(value: &Bson) -> Vec<&Document> {
    match value {
        Bson::Array(items) => items.iter().filter_map(Bson::as_document).collect(),
        _ => Vec::new(),
    }
}

/// A `$where` value as the script the server prints.
fn as_script(value: &Bson) -> Option<Bson> {
    match value {
        Bson::String(code) => Some(Bson::JavaScriptCode(code.clone())),
        script @ (Bson::JavaScriptCode(_) | Bson::JavaScriptCodeWithScope(_)) => {
            Some(script.clone())
        }
        _ => None,
    }
}

/// The clauses one field's predicate asserts.
fn field_clauses(field: &str, predicate: &Bson) -> Vec<Clause> {
    let ops = match predicate {
        Bson::Document(ops) => ops,
        // A bare regular expression is a `$regex`, everything else is
        // shorthand equality.
        Bson::RegularExpression(regex) => {
            return vec![regex_test(
                field,
                regex.pattern.clone(),
                regex.options.clone(),
            )]
        }
        value => return vec![equality(field, value.clone())],
    };
    if !ops.keys().any(|op| op.starts_with('$')) {
        // An embedded document compared as a whole.
        return vec![equality(field, predicate.clone())];
    }
    let mut out: Vec<Clause> = Vec::new();
    let mut pattern: Option<(String, String)> = None;
    let mut denial: Option<Bson> = None;
    let mut rest = Document::new();
    for (op, value) in ops {
        match op.as_str() {
            // A `$not` is a clause of its own, beside the predicate's other
            // operators rather than instead of them.
            "$not" => denial = Some(value.clone()),
            "$all" => out.extend(all_clauses(field, value)),
            "$in" => out.extend(in_clauses(field, value)),
            "$nin" => out.extend(nin_clauses(field, value)),
            "$regex" => pattern = Some(regex_parts(value, ops)),
            "$options" => {}
            _ => {
                rest.insert(op.clone(), value.clone());
            }
        }
    }
    if let Some(Bson::Document(inner)) = denial {
        out.push(Clause::Denial(Denial {
            path: field.to_string(),
            ops: normalised_ops(&inner),
        }));
    }
    if let Some((pattern, options)) = pattern {
        out.push(regex_test(field, pattern, options));
    }
    for (op, value) in &rest {
        out.extend(operator_clauses(field, op, value));
    }
    out
}

/// The clauses one operator of an operator document asserts.
fn operator_clauses(field: &str, op: &str, value: &Bson) -> Vec<Clause> {
    match op {
        "$exists" if !truthy(value) => vec![Clause::Denial(Denial {
            path: field.to_string(),
            ops: doc! { "$exists": true },
        })],
        // Whatever was written, the server prints the boolean it read.
        "$exists" => vec![test(field, Kind::Exists, doc! { "$exists": true })],
        "$ne" => vec![Clause::Denial(Denial {
            path: field.to_string(),
            ops: doc! { "$eq": value.clone() },
        })],
        "$options" => Vec::new(),
        "$type" => vec![test(field, Kind::Type, doc! { "$type": type_set(value) })],
        "$elemMatch" => vec![elem_match_clause(field, value)],
        _ if is_bits(op) => vec![test(field, kind_of(op), doc! { op: bit_positions(value) })],
        _ => vec![test(field, kind_of(op), one(op, value.clone()))],
    }
}

/// Whether the server reads a value as "yes". An absent field is what
/// `$exists` asks about, so every value that is not false is true to it.
fn truthy(value: &Bson) -> bool {
    match value {
        Bson::Boolean(flag) => *flag,
        Bson::Int32(number) => *number != 0,
        Bson::Int64(number) => *number != 0,
        Bson::Double(number) => *number != 0.0,
        Bson::Null | Bson::Undefined => false,
        _ => true,
    }
}

/// A `$elemMatch` clause. An operator document is normalised the way a
/// `$not`'s inner predicate is; an embedded document is a filter of its own,
/// so its fields grow their `$eq`.
fn elem_match_clause(field: &str, value: &Bson) -> Clause {
    match value {
        Bson::Document(inner) if inner.keys().any(|op| op.starts_with('$')) => test(
            field,
            Kind::ElemMatchValue,
            doc! { "$elemMatch": Bson::Document(normalised_ops(inner)) },
        ),
        Bson::Document(inner) => {
            let clause = clause_of(inner).unwrap_or(Clause::Verbatim(Document::new()));
            test(
                field,
                Kind::ElemMatchObject,
                doc! { "$elemMatch": Bson::Document(clause.render()) },
            )
        }
        other => test(
            field,
            Kind::ElemMatchValue,
            doc! { "$elemMatch": other.clone() },
        ),
    }
}

/// `$all` splits into one clause per element: an element is an equality,
/// unless it is a regular expression. Duplicates collapse; the order of what
/// is left is the query's.
fn all_clauses(field: &str, value: &Bson) -> Vec<Clause> {
    let items = match value {
        Bson::Array(items) => items,
        _ => return Vec::new(),
    };
    let mut out: Vec<Clause> = Vec::new();
    let mut kept: Vec<Bson> = Vec::with_capacity(items.len());
    for item in items {
        if kept
            .iter()
            .any(|seen| bson_order(seen, item) == Ordering::Equal)
        {
            continue;
        }
        kept.push(item.clone());
        out.push(match item {
            Bson::RegularExpression(regex) => {
                regex_test(field, regex.pattern.clone(), regex.options.clone())
            }
            other => equality(field, other.clone()),
        });
    }
    out
}

/// `$in` loses its duplicates, sorts canonically, and an `$in` of one value
/// is printed as an equality.
fn in_clauses(field: &str, value: &Bson) -> Vec<Clause> {
    let mut values = canonical_values(value);
    match values.len() {
        0 => Vec::new(),
        1 => vec![equality(field, values.remove(0))],
        _ => vec![test(field, Kind::In, doc! { "$in": values })],
    }
}

/// `$nin` is the denial of `$in`, and an empty `$nin` cannot fail.
fn nin_clauses(field: &str, value: &Bson) -> Vec<Clause> {
    let mut values = canonical_values(value);
    let inner = match values.len() {
        0 => return Vec::new(),
        1 => doc! { "$eq": values.remove(0) },
        _ => doc! { "$in": values },
    };
    vec![Clause::Denial(Denial {
        path: field.to_string(),
        ops: inner,
    })]
}

/// An `$in`/`$nin`/`$all` value list: duplicates removed, in canonical value
/// order.
fn canonical_values(value: &Bson) -> Vec<Bson> {
    let items = match value {
        Bson::Array(items) => items,
        _ => return Vec::new(),
    };
    let mut values: Vec<Bson> = Vec::with_capacity(items.len());
    for item in items {
        if !values
            .iter()
            .any(|seen| bson_order(seen, item) == Ordering::Equal)
        {
            values.push(item.clone());
        }
    }
    values.sort_by(bson_order);
    values
}

/// The normalized operator document a `$not` or an operator-shaped
/// `$elemMatch` holds: one entry per operator, in match-kind order, with the
/// conversions a leaf would get.
fn normalised_ops(ops: &Document) -> Document {
    let mut entries: Vec<(Kind, &String, &Bson)> = ops
        .iter()
        .map(|(op, value)| (kind_of(op), op, value))
        .collect();
    entries.sort_by_key(|entry| entry.0);
    let mut out = Document::new();
    for (_, op, value) in entries {
        let value = match op.as_str() {
            "$type" => type_set(value),
            "$exists" => Bson::Boolean(truthy(value)),
            _ if is_bits(op) => bit_positions(value),
            "$in" | "$nin" => match value {
                Bson::Array(items) => {
                    let mut values = items.clone();
                    values.sort_by(bson_order);
                    Bson::Array(values)
                }
                other => other.clone(),
            },
            _ => value.clone(),
        };
        out.insert(op.clone(), value);
    }
    out
}

/// The pattern and options of a `$regex`, however it was written.
fn regex_parts(value: &Bson, ops: &Document) -> (String, String) {
    match value {
        Bson::RegularExpression(regex) => (regex.pattern.clone(), regex.options.clone()),
        Bson::String(pattern) => (
            pattern.clone(),
            ops.get("$options")
                .and_then(Bson::as_str)
                .unwrap_or_default()
                .to_string(),
        ),
        _ => (String::new(), String::new()),
    }
}

// ----------------------------------------------------------------- the leaves

fn test(path: &str, kind: Kind, ops: Document) -> Clause {
    Clause::Test(Test {
        path: path.to_string(),
        kind,
        ops,
    })
}

fn equality(path: &str, value: Bson) -> Clause {
    test(path, Kind::Eq, doc! { "$eq": value })
}

fn regex_test(path: &str, pattern: String, options: String) -> Clause {
    let mut ops = doc! { "$regex": pattern };
    if !options.is_empty() {
        ops.insert("$options", options);
    }
    test(path, Kind::Regex, ops)
}

fn is_bits(op: &str) -> bool {
    // `$bitsAllSet`, `$bitsAllClear`, `$bitsAnySet`, `$bitsAnyClear`.
    op.starts_with("$bits")
}

/// A bit mask is printed as the positions of its set bits; a list of
/// positions is already that, and anything else is left alone.
fn bit_positions(value: &Bson) -> Bson {
    let mask = match value {
        Bson::Int32(bits) => Some(*bits as u64),
        Bson::Int64(bits) => Some(*bits as u64),
        Bson::Double(bits) if bits.is_finite() && *bits >= 0.0 => Some(*bits as u64),
        _ => None,
    };
    match mask {
        Some(mask) => Bson::Array(
            (0..64)
                .filter(|bit| mask & (1u64 << bit) != 0)
                .map(Bson::Int32)
                .collect(),
        ),
        None => value.clone(),
    }
}

/// A `$type` argument is a set of type codes, printed as codes in ascending
/// order, with the pseudo-type `"number"` ahead of them all (it stands for
/// several codes at once, so the server cannot place it by number).
fn type_set(value: &Bson) -> Bson {
    let mut entries: Vec<(i64, Bson)> = match value {
        Bson::Array(items) => items.iter().map(type_entry).collect(),
        other => vec![type_entry(other)],
    };
    entries.sort_by_key(|entry| entry.0);
    entries.dedup_by_key(|entry| entry.0);
    Bson::Array(entries.into_iter().map(|entry| entry.1).collect())
}

fn type_entry(value: &Bson) -> (i64, Bson) {
    match value {
        Bson::String(name) if name == "number" => (i64::MIN, value.clone()),
        Bson::String(name) => (i64::from(type_code(name)), Bson::Int32(type_code(name))),
        Bson::Int32(code) => (i64::from(*code), value.clone()),
        Bson::Int64(code) => (*code, value.clone()),
        other => (i64::MAX, other.clone()),
    }
}

/// The numeric code a type name stands for. A name the server does not know
/// is the server's problem, not this module's: it reads as zero here.
fn type_code(name: &str) -> i32 {
    const CODES: &[(&str, i32)] = &[
        ("double", 1),
        ("string", 2),
        ("object", 3),
        ("array", 4),
        ("binData", 5),
        ("undefined", 6),
        ("objectId", 7),
        ("bool", 8),
        ("date", 9),
        ("null", 10),
        ("regex", 11),
        ("dbPointer", 12),
        ("javascript", 13),
        ("symbol", 14),
        ("javascriptWithScope", 15),
        ("int", 16),
        ("timestamp", 17),
        ("long", 18),
        ("decimal", 19),
        ("minKey", -1),
        ("maxKey", 127),
    ];
    // A name the server does not know is the server's refusal to make; here
    // it reads as zero.
    CODES
        .iter()
        .find(|(known, _)| *known == name)
        .map_or(0, |(_, code)| *code)
}

/// An `$expr` with every literal wrapped in `$const` and every field path
/// left as it is.
fn template(value: &Bson) -> Bson {
    match value {
        // A path is a reference, not a literal.
        Bson::String(text) if text.starts_with('$') => value.clone(),
        Bson::Document(inner) => match inner.keys().next() {
            Some(first) if first.starts_with('$') => {
                if first == "$literal" || first == "$const" {
                    return value.clone();
                }
                let mut out = Document::new();
                for (key, item) in inner {
                    out.insert(key.clone(), template(item));
                }
                Bson::Document(out)
            }
            // An embedded document that starts with no operator is a
            // literal, the whole of it.
            _ => Bson::Document(doc! { "$const": value.clone() }),
        },
        Bson::Array(items) => Bson::Array(items.iter().map(template).collect()),
        literal => Bson::Document(doc! { "$const": literal.clone() }),
    }
}

/// The server's canonical value order, which `$in`, `$nin` and `$all` are
/// put in, and which decides when two values are the same value (the numeric
/// forms of one number are one value).
fn bson_order(a: &Bson, b: &Bson) -> Ordering {
    crate::hashed::canonical_type(a)
        .cmp(&crate::hashed::canonical_type(b))
        .then_with(|| crate::document::cmp_values(a, b).unwrap_or(Ordering::Equal))
}
#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    fn norm(filter: Document) -> Option<Document> {
        normalize_filter(&filter)
    }

    #[test]
    fn equality_shorthand_is_eq() {
        assert_eq!(norm(doc! { "g": 3 }), Some(doc! { "g": { "$eq": 3 } }));
        assert_eq!(
            norm(doc! { "o": { "x": 1 } }),
            Some(doc! { "o": { "$eq": { "x": 1 } } })
        );
    }

    #[test]
    fn ranges_and_operators_keep_their_form() {
        assert_eq!(
            norm(doc! { "g": { "$gt": 3 } }),
            Some(doc! { "g": { "$gt": 3 } })
        );
        assert_eq!(
            norm(doc! { "g": { "$mod": [2, 0] } }),
            Some(doc! { "g": { "$mod": [2, 0] } })
        );
        assert_eq!(
            norm(doc! { "g": { "$regex": "^v1", "$options": "i" } }),
            Some(doc! { "g": { "$regex": "^v1", "$options": "i" } })
        );
    }

    #[test]
    fn negations_are_not() {
        assert_eq!(
            norm(doc! { "g": { "$ne": 3 } }),
            Some(doc! { "g": { "$not": { "$eq": 3 } } })
        );
        assert_eq!(
            norm(doc! { "g": { "$nin": [2, 3] } }),
            Some(doc! { "g": { "$not": { "$in": [2, 3] } } })
        );
        // A one-element `$nin` collapses to `$ne`.
        assert_eq!(
            norm(doc! { "g": { "$nin": [2] } }),
            Some(doc! { "g": { "$not": { "$eq": 2 } } })
        );
        assert_eq!(
            norm(doc! { "g": { "$exists": false } }),
            Some(doc! { "g": { "$not": { "$exists": true } } })
        );
    }

    /// A lone `$not` is a node of its own, the predicate survives the
    /// serialization, and beside its path's other operators it ranks after
    /// them (NOT's match type is late) (probed 8.3.9).
    #[test]
    fn a_lone_not_survives() {
        assert_eq!(
            norm(doc! { "g": { "$not": { "$gt": 3 } } }),
            Some(doc! { "g": { "$not": { "$gt": 3 } } })
        );
        assert_eq!(
            norm(doc! { "g": { "$not": { "$in": [2, 3] } } }),
            Some(doc! { "g": { "$not": { "$in": [2, 3] } } })
        );
        assert_eq!(
            norm(doc! { "g": { "$not": { "$exists": true } } }),
            Some(doc! { "g": { "$not": { "$exists": true } } })
        );
        assert_eq!(
            norm(doc! { "g": { "$gte": 1, "$not": { "$lt": 5 } } }),
            Some(doc! {
                "$and": [
                    { "g": { "$gte": 1 } },
                    { "g": { "$not": { "$lt": 5 } } },
                ],
            })
        );
    }

    #[test]
    fn in_is_sorted_and_deduped() {
        assert_eq!(
            norm(doc! { "g": { "$in": [4, 2, 6] } }),
            Some(doc! { "g": { "$in": [2, 4, 6] } })
        );
        assert_eq!(
            norm(doc! { "g": { "$in": [3, 2, 3] } }),
            Some(doc! { "g": { "$in": [2, 3] } })
        );
        // Numeric forms of one number are one value.
        assert_eq!(
            norm(doc! { "g": { "$in": [3.0, 3, 2] } }),
            Some(doc! { "g": { "$in": [2, 3.0] } })
        );
        // A one-element `$in` is an equality.
        assert_eq!(
            norm(doc! { "g": { "$in": [2] } }),
            Some(doc! { "g": { "$eq": 2 } })
        );
    }

    #[test]
    fn and_is_flattened_and_sorted_by_path() {
        assert_eq!(
            norm(doc! { "z": 1, "g": 2, "a": 3 }),
            Some(doc! {
                "$and": [
                    { "a": { "$eq": 3 } },
                    { "g": { "$eq": 2 } },
                    { "z": { "$eq": 1 } },
                ],
            })
        );
        assert_eq!(
            norm(doc! { "$and": [{ "z": 1 }, { "$and": [{ "g": 2 }, { "a": 3 }] }] }),
            Some(doc! {
                "$and": [
                    { "a": { "$eq": 3 } },
                    { "g": { "$eq": 2 } },
                    { "z": { "$eq": 1 } },
                ],
            })
        );
        // A one-child `$and` unwraps.
        assert_eq!(
            norm(doc! { "$and": [{ "g": 2 }] }),
            Some(doc! { "g": { "$eq": 2 } })
        );
    }

    /// Same-path operators sort by match type; a negation ranks late, so a
    /// COLLSCAN lists `$gt` before its `$not` (probed 8.3.9: `{g: {$ne: 2,
    /// $gt: 1}}` alone reports `[$gt, $not]`).
    #[test]
    fn same_path_operators_sort_by_match_type() {
        assert_eq!(
            norm(doc! { "g": { "$gte": 1, "$lt": 5 } }),
            Some(doc! {
                "$and": [
                    { "g": { "$lt": 5 } },
                    { "g": { "$gte": 1 } },
                ],
            })
        );
        assert_eq!(
            norm(doc! { "g": { "$gt": 1, "$ne": 2 } }),
            Some(doc! {
                "$and": [
                    { "g": { "$gt": 1 } },
                    { "g": { "$not": { "$eq": 2 } } },
                ],
            })
        );
    }

    /// Across paths the match type ranks first, path second: an equality on
    /// `z` sorts before a `$ne` on `a`, and a `$ne` on `a` before a `$nin`
    /// on `m` (both negations tie, path breaks the tie) (probed 8.3.9).
    #[test]
    fn cross_path_children_sort_by_match_type() {
        assert_eq!(
            norm(doc! { "a": { "$ne": 1 }, "z": 2 }),
            Some(doc! {
                "$and": [
                    { "z": { "$eq": 2 } },
                    { "a": { "$not": { "$eq": 1 } } },
                ],
            })
        );
        assert_eq!(
            norm(doc! { "a": 1, "b": { "$nin": [2] }, "c": 3 }),
            Some(doc! {
                "$and": [
                    { "a": { "$eq": 1 } },
                    { "c": { "$eq": 3 } },
                    { "b": { "$not": { "$eq": 2 } } },
                ],
            })
        );
        assert_eq!(
            norm(doc! { "g": { "$gt": 1 }, "z": { "$ne": 3 } }),
            Some(doc! {
                "$and": [
                    { "g": { "$gt": 1 } },
                    { "z": { "$not": { "$eq": 3 } } },
                ],
            })
        );
        // Same path, three leaves: the negation still ranks last.
        assert_eq!(
            norm(doc! { "a": { "$ne": 1, "$gt": 0 }, "z": 5 }),
            Some(doc! {
                "$and": [
                    { "z": { "$eq": 5 } },
                    { "a": { "$gt": 0 } },
                    { "a": { "$not": { "$eq": 1 } } },
                ],
            })
        );
    }

    #[test]
    fn all_expands_to_equalities() {
        assert_eq!(
            norm(doc! { "arr": { "$all": [2, 1] } }),
            Some(doc! {
                "$and": [
                    { "arr": { "$eq": 2 } },
                    { "arr": { "$eq": 1 } },
                ],
            })
        );
        // A duplicate element collapses; one element unwraps.
        assert_eq!(
            norm(doc! { "arr": { "$all": [2, 2] } }),
            Some(doc! { "arr": { "$eq": 2 } })
        );
        assert_eq!(norm(doc! { "arr": { "$all": [] } }), None);
    }

    #[test]
    fn type_names_become_codes() {
        assert_eq!(
            norm(doc! { "g": { "$type": "int" } }),
            Some(doc! { "g": { "$type": [16_i32] } })
        );
        assert_eq!(
            norm(doc! { "g": { "$type": ["int", "null"] } }),
            Some(doc! { "g": { "$type": [10_i32, 16_i32] } })
        );
        // "number" is a pseudo-type and stays a string.
        assert_eq!(
            norm(doc! { "g": { "$type": "number" } }),
            Some(doc! { "g": { "$type": ["number"] } })
        );
    }

    #[test]
    fn bit_masks_become_positions() {
        assert_eq!(
            norm(doc! { "g": { "$bitsAllSet": 1 } }),
            Some(doc! { "g": { "$bitsAllSet": [0_i32] } })
        );
        assert_eq!(
            norm(doc! { "g": { "$bitsAllSet": 5 } }),
            Some(doc! { "g": { "$bitsAllSet": [0_i32, 2_i32] } })
        );
        // An array is already a list of positions.
        assert_eq!(
            norm(doc! { "g": { "$bitsAllSet": [0, 2] } }),
            Some(doc! { "g": { "$bitsAllSet": [0_i32, 2_i32] } })
        );
    }

    #[test]
    fn or_sorts_and_unwraps() {
        assert_eq!(
            norm(doc! { "$or": [{ "s": "v1" }, { "g": 2 }] }),
            Some(doc! {
                "$or": [
                    { "g": { "$eq": 2 } },
                    { "s": { "$eq": "v1" } },
                ],
            })
        );
        assert_eq!(
            norm(doc! { "$or": [{ "g": 2 }] }),
            Some(doc! { "g": { "$eq": 2 } })
        );
    }

    /// A COLLSCAN keeps a `$nor` as the `$nor` it is, its branches
    /// normalized and sorted (probed 8.3.9).
    #[test]
    fn a_collscan_keeps_nor() {
        assert_eq!(
            norm(doc! { "$nor": [{ "s": "v1" }, { "g": 2 }] }),
            Some(doc! {
                "$nor": [
                    { "g": { "$eq": 2 } },
                    { "s": { "$eq": "v1" } },
                ],
            })
        );
        // An `$and` branch stays a child of its `$nor`, flattened.
        assert_eq!(
            norm(doc! { "$nor": [{ "$and": [{ "g": 2 }, { "s": "v1" }] }, { "z": 1 }] }),
            Some(doc! {
                "$nor": [
                    { "$and": [
                        { "g": { "$eq": 2 } },
                        { "s": { "$eq": "v1" } },
                    ] },
                    { "z": { "$eq": 1 } },
                ],
            })
        );
    }

    /// The residual expands a `$nor` as the conjunction of negations it is,
    /// the branches' negations appended after the other leaves, and NOT of
    /// an AND an OR of the negations (probed 8.3.9).
    #[test]
    fn a_residual_expands_nor() {
        let filter = doc! { "i": 5, "$nor": [{ "s": "v1" }, { "g": 2 }] };
        assert_eq!(
            residual_filter(&filter, &["i".to_string()], None),
            Some(doc! {
                "$and": [
                    { "g": { "$not": { "$eq": 2 } } },
                    { "s": { "$not": { "$eq": "v1" } } },
                ],
            })
        );
        let filter = doc! {
            "$nor": [{ "$and": [{ "g": 2 }, { "s": "v1" }] }, { "z": 1 }],
        };
        assert_eq!(
            residual_filter(&filter, &[], None),
            Some(doc! {
                "$and": [
                    { "$or": [
                        { "g": { "$not": { "$eq": 2 } } },
                        { "s": { "$not": { "$eq": "v1" } } },
                    ] },
                    { "z": { "$not": { "$eq": 1 } } },
                ],
            })
        );
    }

    #[test]
    fn expr_literals_are_const_wrapped() {
        assert_eq!(
            norm(doc! { "$expr": { "$eq": ["$g", 2] } }),
            Some(doc! {
                "$and": [
                    { "$expr": { "$eq": ["$g", { "$const": 2 }] } },
                ],
            })
        );
        // The equality ranks before the `$expr` (EQ 5 < EXPRESSION 24), as
        // match type orders every other pair (probed 8.3.9).
        assert_eq!(
            norm(doc! { "g": 2, "$expr": { "$eq": ["$o", { "x": 1 }] } }),
            Some(doc! {
                "$and": [
                    { "g": { "$eq": 2 } },
                    { "$expr": { "$eq": ["$o", { "$const": { "x": 1 } }] } },
                ],
            })
        );
    }

    #[test]
    fn a_two_child_residual_puts_expr_before_equality() {
        let filter = doc! {
            "i": { "$gt": 1 },
            "$and": [
                { "g": 3 },
                { "$expr": { "$gt": ["$g", 1] } },
            ],
        };
        assert_eq!(
            residual_filter(&filter, &["i".to_string()], None),
            Some(doc! {
                "$and": [
                    { "$expr": { "$gt": ["$g", { "$const": 1 }] } },
                    { "g": { "$eq": 3 } },
                ],
            })
        );

        // The same pair under a COLLSCAN keeps the match-kind order; mongod's
        // special ordering applies to the two-child FETCH residual.
        assert_eq!(
            normalize_filter(&doc! {
                "g": 3,
                "$expr": { "$gt": ["$g", 1] },
            }),
            Some(doc! {
                "$and": [
                    { "g": { "$eq": 3 } },
                    { "$expr": { "$gt": ["$g", { "$const": 1 }] } },
                ],
            })
        );
    }

    #[test]
    fn comment_is_stripped() {
        assert_eq!(
            norm(doc! { "g": 2, "$comment": "hi" }),
            Some(doc! { "g": { "$eq": 2 } })
        );
        assert_eq!(norm(doc! { "$comment": "hi" }), None);
    }

    #[test]
    fn residual_removes_answered_fields() {
        let filter = doc! { "i": { "$gt": 500 }, "g": 3 };
        assert_eq!(
            residual_filter(&filter, &["i".to_string()], None),
            Some(doc! { "g": { "$eq": 3 } })
        );
        assert_eq!(
            residual_filter(&filter, &["i".to_string(), "g".to_string()], None),
            None
        );
        // Nothing answered: the whole predicate.
        assert_eq!(
            residual_filter(&filter, &[], None),
            Some(doc! {
                "$and": [
                    { "g": { "$eq": 3 } },
                    { "i": { "$gt": 500 } },
                ],
            })
        );
    }

    /// A negated predicate is never "answered": even with the path's other
    /// clause answered, the `$not` stays in the residual (probed 8.3.9).
    #[test]
    fn a_not_predicate_stays_in_the_residual() {
        let filter = doc! { "i": { "$gt": 500 }, "g": { "$not": { "$gt": 3 } } };
        assert_eq!(
            residual_filter(&filter, &["i".to_string()], None),
            Some(doc! { "g": { "$not": { "$gt": 3 } } })
        );
        // The hashed index's predicate is pinned to the front of the
        // residual `$and`, a hash never answers its predicate, so both
        // leaves stay (probed 8.3.9).
        let hashed = doc! { "g": 2, "h": 5 };
        assert_eq!(
            residual_filter(&hashed, &[], Some("h")),
            Some(doc! {
                "$and": [
                    { "h": { "$eq": 5 } },
                    { "g": { "$eq": 2 } },
                ],
            })
        );
    }
}
