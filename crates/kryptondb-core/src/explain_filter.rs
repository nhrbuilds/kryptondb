//! mongod's normalized explain filter.
//!
//! `explain` does not echo the query's filter document: it serializes the
//! parsed filter, which normalizes shorthand equality to `$eq`,
//! rewrites `$ne`/`$nin`/`$exists: false` as negations, sorts an `$and`'s
//! children by path and operator, expands `$all`, and so on. The FETCH stage
//! carries the part the index does not answer; a COLLSCAN carries the whole
//! predicate. Everything here is probed on mongod 8.3.9 (see
//! `<probe-workspace>/probes/fetch_filter*.py`).

use std::cmp::Ordering;

use bson::{doc, Bson, Document};

/// The kind of match a node of a normalized filter stands for, in the order
/// a normalized `$and` lists its children.
///
/// # Provenance
///
/// The order is **measured**, not copied. It was read off the filter a live
/// mongod 8.3.9 prints for a COLLSCAN `explain`: one operator per path,
/// so the only thing that can decide the order of the `$and` children is
/// the kind of match each child is (the probes are
/// `scripts/provenance/filter/probe_match_order*.py`).
///
/// What mongod prints was compared for every pair that can be put side by
/// side; the order it prints is the order below. Two pairs cannot be put
/// side by side at all and were settled by the pairs around them: an
/// `$and` node and an `$or` node are compared inside a `$nor`'s branches
/// (the `$and` comes first), and a `$nor` node beside an `$or` node
/// puts the `$or` first.
///
/// Only the *relative* order is observable. The numbers below are this
/// crate's own, and the two gaps carry no meaning at all.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[repr(u8)]
enum MatchKind {
    And = 0,
    Or = 1,
    ElemMatchObject = 2,
    ElemMatchValue = 3,
    Size = 4,
    Eq = 5,
    Lte = 6,
    Lt = 7,
    Gt = 8,
    Gte = 9,
    Regex = 10,
    Mod = 11,
    Exists = 12,
    In = 13,
    BitsAllSet = 14,
    BitsAllClear = 15,
    BitsAnySet = 16,
    BitsAnyClear = 17,
    Not = 19,
    Nor = 20,
    Type = 21,
    Where = 23,
    Expr = 24,
    /// An operator this module keeps verbatim (`$text`, `$jsonSchema`, geo, …).
    ///
    /// mongod answers `$text` from a text index, so that operator never
    /// reaches a COLLSCAN filter and where it sorts cannot be observed at
    /// all: this rank is this crate's own.
    Other = 100,
}

/// One child of a normalized filter tree.
#[derive(Clone, Debug)]
enum Node {
    /// `{path: {op: value}}`, a path-bearing leaf. `$elemMatch` and
    /// `$regex` (with `$options`) live here too; `ops` is the serialized
    /// operator document.
    Field {
        /// The path's sort key: empty when the node sorts as a logical one
        /// (a negation sorts before its field's leaves).
        sort_path: String,
        path: String,
        ops: Document,
        rank: MatchKind,
    },
    /// `{path: {$not: {...}}}`, `$ne`, `$nin`, `$exists: false`, and `$not`.
    NotField {
        path: String,
        inner: Document,
    },
    And(Vec<Node>),
    Or(Vec<Node>),
    Nor(Vec<Node>),
    Expr(Bson),
    Where(String),
    /// An operator this module does not normalize.
    Other(Document),
}

impl Node {
    fn serialize(&self) -> Document {
        match self {
            Node::Field { path, ops, .. } => {
                let mut out = Document::new();
                out.insert(path.clone(), Bson::Document(ops.clone()));
                out
            }
            Node::NotField { path, inner } => {
                let mut out = Document::new();
                out.insert(
                    path.clone(),
                    Bson::Document(doc! { "$not": Bson::Document(inner.clone()) }),
                );
                out
            }
            Node::And(children) => list_doc("$and", children),
            Node::Or(children) => list_doc("$or", children),
            Node::Nor(children) => list_doc("$nor", children),
            Node::Expr(expr) => doc! { "$expr": expr.clone() },
            Node::Where(code) => doc! { "$where": code.clone() },
            Node::Other(d) => d.clone(),
        }
    }

    fn sort_path(&self) -> &str {
        match self {
            Node::Field { sort_path, .. } => sort_path,
            Node::NotField { path, .. } => path,
            _ => "",
        }
    }

    fn rank(&self) -> MatchKind {
        match self {
            Node::Field { rank, .. } => *rank,
            Node::NotField { .. } => MatchKind::Not,
            Node::And(_) => MatchKind::And,
            Node::Or(_) => MatchKind::Or,
            Node::Nor(_) => MatchKind::Nor,
            Node::Expr(_) => MatchKind::Expr,
            Node::Where(_) => MatchKind::Where,
            Node::Other(_) => MatchKind::Other,
        }
    }
}

fn list_doc(name: &str, children: &[Node]) -> Document {
    let arr = children
        .iter()
        .map(|c| Bson::Document(c.serialize()))
        .collect();
    let mut out = Document::new();
    out.insert(name.to_string(), Bson::Array(arr));
    out
}

/// The normalized form of a whole filter: what mongod's COLLSCAN names.
pub fn normalize_filter(filter: &Document) -> Option<Document> {
    build(nodes_from_filter(filter), false, None)
}

/// The part of `filter` the chosen index does not answer, mongod's FETCH
/// `filter`. `answered` names the fields whose predicates the index's bounds
/// cover. A hashed index answers none of them (hash collisions force the
/// matcher to re-check), so callers leave its field out of `answered` and
/// pass it as `pinned`: mongod re-adds that predicate at the front of the
/// residual `$and` (probed 8.3.9).
pub fn residual_filter(
    filter: &Document,
    answered: &[String],
    pinned: Option<&str>,
) -> Option<Document> {
    let mut nodes = nodes_from_filter(filter);
    nodes.retain(|node| match node {
        Node::Field { path, .. } => !answered.iter().any(|a| a == path),
        _ => true,
    });
    build(nodes, true, pinned)
}

fn build(mut nodes: Vec<Node>, expand_nor: bool, pinned: Option<&str>) -> Option<Document> {
    if nodes.is_empty() {
        return None;
    }
    sort_nodes(&mut nodes);
    if expand_nor {
        nodes = expand_nors(nodes);
        // The query planner's two-child FETCH residual puts an $expr ahead
        // of a sibling equality, even though the COLLSCAN form and larger
        // logical residuals retain match-type order. This is a narrow rule
        // for that observed pair, not a change to the general comparator.
        if nodes.len() == 2 {
            let expr = nodes.iter().position(|n| matches!(n, Node::Expr(_)));
            let equality = nodes.iter().position(|n| {
                matches!(
                    n,
                    Node::Field {
                        rank: MatchKind::Eq,
                        ..
                    }
                )
            });
            if let (Some(expr), Some(equality)) = (expr, equality) {
                if expr > equality {
                    nodes.swap(expr, equality);
                }
            }
        }
        // A residual whose every leaf rides one path reports the path's
        // negations before its comparisons (probed 8.3.9: the residual of
        // `{g: {$ne: 2, $gt: 1}}` lists the `$not` first, the same filter
        // on a COLLSCAN lists `$gt` first, by match type).
        if let Some(path) = single_path(&nodes) {
            nodes = negations_first(nodes, path);
        }
    }
    if let Some(path) = pinned {
        // mongod puts the hashed predicate first; the rest keep their order.
        if let Some(i) = nodes
            .iter()
            .position(|n| matches!(n, Node::Field { path: p, .. } if p == path))
        {
            let node = nodes.remove(i);
            nodes.insert(0, node);
        }
    }
    if nodes.is_empty() {
        return None;
    }
    // A lone expression still serializes inside an `$and` (probed 8.3.9).
    if nodes.len() == 1 && !matches!(nodes[0], Node::Expr(_)) {
        return Some(nodes[0].serialize());
    }
    Some(list_doc("$and", &nodes))
}

/// The one path every field leaf rides, when there is exactly one.
fn single_path(nodes: &[Node]) -> Option<String> {
    let mut path: Option<&str> = None;
    for node in nodes {
        let p = match node {
            Node::Field { path, .. } => path,
            Node::NotField { path, .. } => path,
            _ => return None,
        };
        match path {
            Some(prev) if prev == p => {}
            _ if path.is_none() => path = Some(p),
            _ => return None,
        }
    }
    path.map(|p| p.to_string())
}

/// Stable partition: the path's negations before its comparisons.
fn negations_first(nodes: Vec<Node>, path: String) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::with_capacity(nodes.len());
    let mut tail: Vec<Node> = Vec::new();
    for node in nodes {
        match node {
            Node::NotField { .. } => out.push(node),
            n @ Node::Field { .. } if n.sort_path() == path => tail.push(n),
            n => out.push(n),
        }
    }
    out.append(&mut tail);
    out
}

/// The canonical query's optimizer rewrites a `$nor` as the smaller
/// conjunction it is, an AND of the branches' negations, and appends them
/// after the other conjuncts (probed 8.3.9). Its branch children are already
/// sorted, and the appended children keep that order.
fn expand_nors(mut nodes: Vec<Node>) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::with_capacity(nodes.len());
    let mut expanded: Vec<Node> = Vec::new();
    for node in nodes.drain(..) {
        match node {
            Node::Nor(children) => {
                for child in children {
                    expanded.push(negate(child));
                }
            }
            other => out.push(expand_inside(other)),
        }
    }
    out.append(&mut expanded);
    out
}

/// Expand `$nor` nodes nested inside a logical child (a top-level one is
/// handled by [`expand_nors`]).
fn expand_inside(node: Node) -> Node {
    match node {
        Node::And(children) => {
            let children: Vec<Node> = children
                .into_iter()
                .flat_map(|c| match c {
                    Node::Nor(inner) => inner.into_iter().map(negate).collect(),
                    other => vec![expand_inside(other)],
                })
                .collect();
            Node::And(children)
        }
        Node::Or(children) => Node::Or(children.into_iter().map(expand_inside).collect()),
        other => other,
    }
}

// ---------------------------------------------------------------- parsing

fn nodes_from_filter(filter: &Document) -> Vec<Node> {
    let mut out = Vec::new();
    collect_nodes(filter, &mut out);
    out
}

fn collect_nodes(filter: &Document, out: &mut Vec<Node>) {
    for (key, value) in filter {
        match key.as_str() {
            "$and" => {
                if let Bson::Array(clauses) = value {
                    for clause in clauses {
                        if let Bson::Document(d) = clause {
                            // mongod flattens nested `$and`s.
                            collect_nodes(d, out);
                        }
                    }
                }
            }
            "$or" => {
                if let Bson::Array(clauses) = value {
                    let mut children: Vec<Node> = clauses
                        .iter()
                        .filter_map(|c| c.as_document())
                        .map(node_from_filter)
                        .collect();
                    sort_nodes(&mut children);
                    match children.len() {
                        0 => {}
                        // A one-branch `$or` unwraps (probed 8.3.9).
                        1 => out.push(children.pop().expect("one child")),
                        _ => out.push(Node::Or(children)),
                    }
                }
            }
            "$nor" => {
                if let Bson::Array(clauses) = value {
                    // COLLSCAN keeps `$nor`; the FETCH residual expands it.
                    // Either way its branches are Matcher subtrees, sorted.
                    let mut children: Vec<Node> = clauses
                        .iter()
                        .filter_map(|c| c.as_document())
                        .map(node_from_filter)
                        .collect();
                    sort_nodes(&mut children);
                    match children.len() {
                        0 => {}
                        // A one-branch `$nor` unwraps to its negation (probed).
                        1 => out.push(negate(children.pop().expect("one child"))),
                        _ => out.push(Node::Nor(children)),
                    }
                }
            }
            "$expr" => out.push(Node::Expr(expr_form(value))),
            "$where" => {
                if let Bson::String(code) = value {
                    out.push(Node::Where(code.clone()));
                }
            }
            // mongod strips the comment from the serialized expression.
            "$comment" => {}
            _ if key.starts_with('$') => out.push(Node::Other(doc! { key.clone(): value.clone() })),
            field => field_nodes(field, value, out),
        }
    }
}

/// One filter document as a single node: a lone clause stays itself, several
/// become an `$and` (mongod's parser).
fn node_from_filter(filter: &Document) -> Node {
    let mut nodes = nodes_from_filter(filter);
    sort_nodes(&mut nodes);
    match nodes.len() {
        0 => Node::Other(Document::new()),
        1 => nodes.pop().expect("one node"),
        _ => Node::And(nodes),
    }
}

fn field_nodes(field: &str, predicate: &Bson, out: &mut Vec<Node>) {
    let Bson::Document(ops) = predicate else {
        match predicate {
            // A bare BSON regex is an operator, not an equality (probed).
            Bson::RegularExpression(r) => {
                out.push(regex_node(field, r.pattern.clone(), r.options.clone()))
            }
            // Everything else is shorthand equality.
            value => out.push(eq_node(field, value.clone())),
        }
        return;
    };
    if !ops.keys().any(|k| k.starts_with('$')) {
        // An embedded document compared for equality.
        out.push(eq_node(field, predicate.clone()));
        return;
    }
    let mut rest = Document::new();
    let mut regex: Option<(String, String)> = None;
    let mut not: Option<Bson> = None;
    for (op, value) in ops {
        match op.as_str() {
            // mongod parses `$not` into its own expression: a lone `$not` is
            // still a node (probed 8.3.9), beside the predicate's other
            // operators rather than instead of them.
            "$not" => not = Some(value.clone()),
            "$all" => all_nodes(field, value, out),
            "$in" => in_nodes(field, value, out),
            "$nin" => nin_nodes(field, value, out),
            "$regex" => {
                regex = Some(match value {
                    Bson::RegularExpression(r) => (r.pattern.clone(), r.options.clone()),
                    Bson::String(s) => (
                        s.clone(),
                        ops.get("$options")
                            .and_then(|o| o.as_str())
                            .unwrap_or_default()
                            .to_string(),
                    ),
                    _ => (String::new(), String::new()),
                });
            }
            "$options" => {}
            _ => {
                rest.insert(op.clone(), value.clone());
            }
        }
    }
    if let Some(Bson::Document(inner)) = not {
        out.push(Node::NotField {
            path: field.to_string(),
            inner: normalized_op_doc(&inner),
        });
    }
    if let Some((pattern, options)) = regex {
        out.push(regex_node(field, pattern, options));
    }
    if !rest.is_empty() {
        op_doc_nodes(field, &rest, out);
    }
}

fn op_doc_nodes(field: &str, ops: &Document, out: &mut Vec<Node>) {
    for (op, value) in ops {
        match op.as_str() {
            "$exists" if matches!(value, Bson::Boolean(false)) => out.push(Node::NotField {
                path: field.to_string(),
                inner: doc! { "$exists": true },
            }),
            "$ne" => out.push(Node::NotField {
                path: field.to_string(),
                inner: doc! { "$eq": value.clone() },
            }),
            "$options" => {}
            "$type" => out.push(Node::Field {
                sort_path: field.to_string(),
                path: field.to_string(),
                ops: doc! { "$type": type_codes(value) },
                rank: MatchKind::Type,
            }),
            _ if is_bits(op) => out.push(Node::Field {
                sort_path: field.to_string(),
                path: field.to_string(),
                ops: doc! { op.clone(): bits_form(value) },
                rank: op_rank(op),
            }),
            "$elemMatch" => {
                let (inner, rank) = match value {
                    Bson::Document(d) if d.keys().any(|k| k.starts_with('$')) => (
                        Bson::Document(normalized_op_doc(d)),
                        MatchKind::ElemMatchValue,
                    ),
                    // Field conditions are the object form, which sorts first.
                    Bson::Document(d) => {
                        let mut out_doc = Document::new();
                        for (k, v) in d {
                            out_doc.insert(k.clone(), v.clone());
                        }
                        (Bson::Document(out_doc), MatchKind::ElemMatchObject)
                    }
                    other => (other.clone(), MatchKind::ElemMatchValue),
                };
                out.push(Node::Field {
                    sort_path: field.to_string(),
                    path: field.to_string(),
                    ops: doc! { "$elemMatch": inner },
                    rank,
                });
            }
            _ => out.push(Node::Field {
                sort_path: field.to_string(),
                path: field.to_string(),
                ops: doc! { op.clone(): value.clone() },
                rank: op_rank(op),
            }),
        }
    }
}

fn eq_node(field: &str, value: Bson) -> Node {
    Node::Field {
        sort_path: field.to_string(),
        path: field.to_string(),
        ops: doc! { "$eq": value },
        rank: MatchKind::Eq,
    }
}

fn regex_node(field: &str, pattern: String, options: String) -> Node {
    let mut ops = doc! { "$regex": pattern };
    if !options.is_empty() {
        ops.insert("$options", options);
    }
    Node::Field {
        sort_path: field.to_string(),
        path: field.to_string(),
        ops,
        rank: MatchKind::Regex,
    }
}

fn all_nodes(field: &str, all: &Bson, out: &mut Vec<Node>) {
    let Bson::Array(items) = all else { return };
    let mut values: Vec<Bson> = Vec::new();
    for item in items {
        if !values
            .iter()
            .any(|v| bson_order(v, item) == Ordering::Equal)
        {
            values.push(item.clone());
        }
    }
    for value in values {
        match value {
            Bson::RegularExpression(r) => {
                out.push(regex_node(field, r.pattern, r.options));
            }
            value => out.push(eq_node(field, value)),
        }
    }
}

fn in_nodes(field: &str, value: &Bson, out: &mut Vec<Node>) {
    let Bson::Array(items) = value else { return };
    let mut values: Vec<Bson> = Vec::new();
    for item in items {
        if !values
            .iter()
            .any(|v| bson_order(v, item) == Ordering::Equal)
        {
            values.push(item.clone());
        }
    }
    values.sort_by(bson_order);
    match values.len() {
        0 => {}
        1 => out.push(eq_node(field, values.pop().expect("one value"))),
        _ => out.push(Node::Field {
            sort_path: field.to_string(),
            path: field.to_string(),
            ops: doc! { "$in": values },
            rank: MatchKind::In,
        }),
    }
}

fn nin_nodes(field: &str, value: &Bson, out: &mut Vec<Node>) {
    let Bson::Array(items) = value else { return };
    let mut values: Vec<Bson> = Vec::new();
    for item in items {
        if !values
            .iter()
            .any(|v| bson_order(v, item) == Ordering::Equal)
        {
            values.push(item.clone());
        }
    }
    values.sort_by(bson_order);
    let inner = match values.len() {
        // `$nin: []` cannot fail: mongod drops the predicate.
        0 => return,
        1 => doc! { "$eq": values.pop().expect("one value") },
        _ => doc! { "$in": values },
    };
    out.push(Node::NotField {
        path: field.to_string(),
        inner,
    });
}

/// De Morgan, as mongod's optimizer rewrites a `$nor` branch.
fn negate(node: Node) -> Node {
    match node {
        Node::Field { path, ops, .. } => Node::NotField { path, inner: ops },
        Node::NotField { path, inner } => {
            let rank = ops_rank(&inner);
            Node::Field {
                sort_path: path.clone(),
                path,
                ops: inner,
                rank,
            }
        }
        Node::And(children) => {
            let mut out: Vec<Node> = children.into_iter().map(negate).collect();
            sort_nodes(&mut out);
            Node::Or(out)
        }
        Node::Or(children) => {
            let mut out: Vec<Node> = children.into_iter().map(negate).collect();
            sort_nodes(&mut out);
            Node::And(out)
        }
        // NOT of a `$nor` is the OR of its branches.
        Node::Nor(children) => Node::Or(children),
        other => Node::Other(doc! { "$nor": [Bson::Document(other.serialize())] }),
    }
}

/// The normalized operator document for a `$not`/`$elemMatch`'s inner
/// predicate: one entry per operator, sorted by the kind of match it is.
fn normalized_op_doc(ops: &Document) -> Document {
    let mut entries: Vec<(MatchKind, String, Bson)> = ops
        .iter()
        .map(|(op, value)| (op_rank(op), op.clone(), value.clone()))
        .collect();
    entries.sort_by_key(|a| a.0);
    let mut out = Document::new();
    for (_, op, value) in entries {
        let value = match op.as_str() {
            "$type" => type_codes(&value),
            _ if is_bits(&op) => bits_form(&value),
            "$in" | "$nin" => {
                if let Bson::Array(items) = &value {
                    let mut vals = items.clone();
                    vals.sort_by(bson_order);
                    Bson::Array(vals)
                } else {
                    value
                }
            }
            _ => value,
        };
        out.insert(op, value);
    }
    out
}

// ------------------------------------------------------------- ordering

/// The `$and` children's order: by the match type each child parses into
/// (probed 8.3.9, an equality on `z` sorts before a `$ne` on `a`, and an
/// `$or` before both), then by path, then by the serialized form. Equal
/// field leaves keep their query order (a `$all`'s equalities arrive in
/// value order).
fn cmp_nodes(a: &Node, b: &Node) -> Ordering {
    a.rank()
        .cmp(&b.rank())
        .then_with(|| a.sort_path().cmp(b.sort_path()))
        .then_with(|| match (a, b) {
            (Node::And(x), Node::And(y))
            | (Node::Or(x), Node::Or(y))
            | (Node::Nor(x), Node::Nor(y)) => cmp_lists(x, y),
            (Node::NotField { path: x, inner: xi }, Node::NotField { path: y, inner: yi }) => {
                x.cmp(y).then_with(|| cmp_docs(xi, yi))
            }
            (Node::Where(x), Node::Where(y)) => x.cmp(y),
            (Node::Expr(x), Node::Expr(y)) => {
                cmp_docs(&doc! { "$expr": x.clone() }, &doc! { "$expr": y.clone() })
            }
            (Node::Other(x), Node::Other(y)) => cmp_docs(x, y),
            _ => Ordering::Equal,
        })
}

fn cmp_lists(a: &[Node], b: &[Node]) -> Ordering {
    for (x, y) in a.iter().zip(b.iter()) {
        let o = cmp_nodes(x, y);
        if o != Ordering::Equal {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

fn cmp_docs(a: &Document, b: &Document) -> Ordering {
    bson_bytes(&Bson::Document(a.clone())).cmp(&bson_bytes(&Bson::Document(b.clone())))
}

fn bson_bytes(v: &Bson) -> Vec<u8> {
    bson::to_vec(&doc! { "v": v.clone() }).unwrap_or_default()
}

fn sort_nodes(nodes: &mut [Node]) {
    nodes.sort_by(cmp_nodes);
}

fn op_rank(op: &str) -> MatchKind {
    match op {
        "$eq" => MatchKind::Eq,
        "$lte" => MatchKind::Lte,
        "$lt" => MatchKind::Lt,
        "$gt" => MatchKind::Gt,
        "$gte" => MatchKind::Gte,
        "$regex" => MatchKind::Regex,
        "$mod" => MatchKind::Mod,
        "$exists" => MatchKind::Exists,
        "$in" => MatchKind::In,
        "$bitsAllSet" => MatchKind::BitsAllSet,
        "$bitsAllClear" => MatchKind::BitsAllClear,
        "$bitsAnySet" => MatchKind::BitsAnySet,
        "$bitsAnyClear" => MatchKind::BitsAnyClear,
        "$elemMatch" => MatchKind::ElemMatchValue,
        "$size" => MatchKind::Size,
        "$type" => MatchKind::Type,
        _ => MatchKind::Other,
    }
}

fn ops_rank(ops: &Document) -> MatchKind {
    ops.keys()
        .map(|op| op_rank(op))
        .min()
        .unwrap_or(MatchKind::Other)
}

/// MongoDB's canonical value order, used to sort `$in` (and to dedupe it:
/// numeric forms of the same number are one value).
fn bson_order(a: &Bson, b: &Bson) -> Ordering {
    let ra = crate::hashed::canonical_type(a);
    let rb = crate::hashed::canonical_type(b);
    ra.cmp(&rb)
        .then_with(|| crate::document::cmp_values(a, b).unwrap_or(Ordering::Equal))
}

// ------------------------------------------------------------- conversions

fn is_bits(op: &str) -> bool {
    matches!(
        op,
        "$bitsAllSet" | "$bitsAllClear" | "$bitsAnySet" | "$bitsAnyClear"
    )
}

/// A bitmask argument serializes as the list of its set bit positions; an
/// array of positions is echoed unchanged (probed 8.3.9).
fn bits_form(v: &Bson) -> Bson {
    match v {
        Bson::Int32(n) => bit_positions(*n as u64),
        Bson::Int64(n) => bit_positions(*n as u64),
        Bson::Double(d) if d.is_finite() && *d >= 0.0 => bit_positions(*d as u64),
        other => other.clone(),
    }
}

fn bit_positions(mask: u64) -> Bson {
    let mut out = Vec::new();
    for bit in 0..64 {
        if mask & (1u64 << bit) != 0 {
            out.push(Bson::Int32(bit));
        }
    }
    Bson::Array(out)
}

/// `$type` names become numeric codes; `"number"` stays a string (probed).
fn type_codes(v: &Bson) -> Bson {
    match v {
        Bson::String(name) if name == "number" => Bson::Array(vec![Bson::String(name.clone())]),
        Bson::String(name) => Bson::Array(vec![Bson::Int32(type_code(name))]),
        Bson::Array(items) => {
            let mapped: Vec<Bson> = items
                .iter()
                .map(|item| match item {
                    Bson::String(name) if name == "number" => Bson::String(name.clone()),
                    Bson::String(name) => Bson::Int32(type_code(name)),
                    other => other.clone(),
                })
                .collect();
            if mapped
                .iter()
                .all(|v| matches!(v, Bson::Int32(_) | Bson::Int64(_)))
            {
                let mut sorted = mapped;
                sorted.sort_by_key(|v| match v {
                    Bson::Int32(n) => *n as i64,
                    Bson::Int64(n) => *n,
                    _ => 0,
                });
                Bson::Array(sorted)
            } else {
                Bson::Array(mapped)
            }
        }
        other => Bson::Array(vec![other.clone()]),
    }
}

fn type_code(name: &str) -> i32 {
    match name {
        "double" => 1,
        "string" => 2,
        "object" => 3,
        "array" => 4,
        "binData" => 5,
        "undefined" => 6,
        "objectId" => 7,
        "bool" => 8,
        "date" => 9,
        "null" => 10,
        "regex" => 11,
        "dbPointer" => 12,
        "javascript" => 13,
        "symbol" => 14,
        "javascriptWithScope" => 15,
        "int" => 16,
        "timestamp" => 17,
        "long" => 18,
        "decimal" => 19,
        "minKey" => -1,
        "maxKey" => 127,
        _ => 0,
    }
}

/// `$expr` wraps every literal in `$const`; field paths keep their `$`.
fn expr_form(v: &Bson) -> Bson {
    match v {
        Bson::String(s) if s.starts_with('$') => v.clone(),
        Bson::Document(d) => match d.keys().next() {
            Some(first) if first.starts_with('$') => {
                if first == "$literal" || first == "$const" {
                    return v.clone();
                }
                let mut out = Document::new();
                for (k, value) in d {
                    out.insert(k.clone(), expr_form(value));
                }
                Bson::Document(out)
            }
            // An object literal is a constant.
            _ => Bson::Document(doc! { "$const": v.clone() }),
        },
        Bson::Array(items) => Bson::Array(items.iter().map(expr_form).collect()),
        _ => Bson::Document(doc! { "$const": v.clone() }),
    }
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
