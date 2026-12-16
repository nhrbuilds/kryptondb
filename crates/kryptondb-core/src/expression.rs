//! Aggregation expression evaluation.
//!
//! An expression is one of:
//!
//! * a field reference, `"$name"`, `"$a.b"`, `"$arr.0"`;
//! * a variable reference, `$$ROOT`, `$$CURRENT`, `$$NOW`, `$$REMOVE`,
//!   `$$this`, or a `let`/`$map`-bound variable, optionally followed by a
//!   field path (`$$var.sub.path`);
//! * an operator expression, a document whose first key starts with `$`;
//! * a literal, anything else (numbers, strings not starting with `$`,
//!   booleans, null), with array and document literals evaluated
//!   recursively.
//!
//! The operator namespace is **closed**: an operator kryptondb does not implement
//! is an error, never a value. Storing `{"$toUpper": "alice"}` as the result
//! of a field would be silent corruption, the caller believes it computed a
//! string and got a document instead.
//!
//! `$$REMOVE` evaluates to a `Bson::MinKey` marker that this module strips
//! from document and array literals it builds, so a removed field never
//! leaks into a result.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use bson::{doc, Bson, DateTime, Document};
use sha2::Digest as _;

use crate::dec128::{decode as dec_decode, encode as dec_encode};
use crate::document::{as_f64, as_i64_exact, bson_equal_ordered, cmp_values_total};

// ---------------------------------------------------------------------------
// Evaluation context
// ---------------------------------------------------------------------------

/// Everything an expression may reference besides its arguments: the pipeline
/// document (`$$ROOT`/`$$CURRENT`), `let` variables, and the command's `$$NOW`.
pub struct EvalContext<'a> {
    root: &'a Document,
    current: &'a Document,
    /// `let` bindings, keyed without the leading `$$`. `None` = no bindings.
    vars: Option<Rc<Document>>,
    now: DateTime,
}

impl<'a> EvalContext<'a> {
    /// A context for evaluating expressions against one document.
    pub fn for_doc(doc: &'a Document) -> Self {
        Self {
            root: doc,
            current: doc,
            vars: None,
            now: DateTime::now(),
        }
    }

    /// A context with explicit `let` bindings and the current clock.
    pub fn with_vars(doc: &'a Document, vars: Option<Rc<Document>>) -> Self {
        Self {
            root: doc,
            current: doc,
            vars,
            now: DateTime::now(),
        }
    }

    /// A context with explicit `let` bindings and a fixed `$$NOW`.
    pub fn new(doc: &'a Document, vars: Option<Rc<Document>>, now: DateTime) -> Self {
        Self {
            root: doc,
            current: doc,
            vars,
            now,
        }
    }

    /// The same context, with a different `$$CURRENT` (used by `$map`-family
    /// operators? No, they bind variables; this exists for `$expr`, where a
    /// sub-document element becomes the evaluation root).
    pub fn rooted_at<'b>(&'b self, doc: &'b Document) -> EvalContext<'b>
    where
        'a: 'b,
    {
        EvalContext {
            root: doc,
            current: doc,
            vars: self.vars.clone(),
            now: self.now,
        }
    }

    /// The same context with one extra variable binding. The new binding
    /// shadows an outer one of the same name. Owned `Rc` bindings let the
    /// child outlive this borrow.
    pub fn with_var(&self, name: &str, value: Bson) -> EvalContext<'a> {
        let mut merged = Document::new();
        if let Some(vars) = &self.vars {
            for (k, v) in vars.iter() {
                merged.insert(k.clone(), v.clone());
            }
        }
        merged.insert(name.to_string(), value);
        EvalContext {
            root: self.root,
            current: self.current,
            vars: Some(Rc::new(merged)),
            now: self.now,
        }
    }
}

/// Evaluate an expression against a document (no `let` variables).
pub fn eval_expression(doc: &Document, expr: &Bson) -> Result<Bson, String> {
    let ctx = EvalContext::for_doc(doc);
    eval_expression_ctx(&ctx, expr)
}

/// Evaluate one `$lookup` `let` expression against a local document.
///
/// `Ok(None)` means the expression is a field path that resolved to nothing on
/// `doc` — mongod binds that to **missing**, not to `null`. Probed 9.0.9: with
/// `let:{v:"$k"}` and `k` absent, `{$expr:{$eq:["$k","$$v"]}}` matches only a
/// foreign document whose `k` is also absent, and `{$type:"$$v"}` is
/// `"missing"`. Every other expression yields a value, an explicit `null`
/// included. See
/// `scripts/perf-campaign/probe_let_and_distinct.js`.
///
/// This must not reuse [`eval_expression`]'s `unwrap_or(Bson::Null)` collapse,
/// which is exactly the distinction the caller needs.
pub fn eval_let_binding(doc: &Document, expr: &Bson) -> Result<Option<Bson>, String> {
    let Bson::String(s) = expr else {
        return eval_expression(doc, expr).map(Some);
    };
    let Some(path) = s.strip_prefix('$') else {
        return Ok(Some(expr.clone()));
    };
    if path.is_empty() {
        return Err("empty field path".into());
    }
    // `$$ROOT.path` and `$$CURRENT.path` resolve against the same document a
    // `$lookup` `let` sees, so they carry the same missing-ness. A system
    // variable with no sub-path is an ordinary value.
    let path = match path.strip_prefix('$') {
        Some(var) => match var.split_once('.') {
            Some(("ROOT" | "CURRENT", sub)) => sub,
            _ => return eval_expression(doc, expr).map(Some),
        },
        None => path,
    };
    Ok(resolve_doc_path_value(doc, path))
}

/// Evaluate an expression with a full context (`$$ROOT`, `let` vars, `$$NOW`).
pub fn eval_expression_ctx(ctx: &EvalContext<'_>, expr: &Bson) -> Result<Bson, String> {
    match expr {
        Bson::String(s) => {
            if let Some(path) = s.strip_prefix('$') {
                if path.is_empty() {
                    return Err("empty field path".into());
                }
                if let Some(var) = path.strip_prefix('$') {
                    return resolve_variable(ctx, var);
                }
                Ok(resolve_doc_path_value(ctx.current, path).unwrap_or(Bson::Null))
            } else {
                Ok(expr.clone())
            }
        }
        Bson::Document(d) => {
            let Some((op, arg)) = d.iter().next() else {
                // An empty document is an empty literal.
                return Ok(Bson::Document(Document::new()));
            };
            if !op.starts_with('$') {
                // A document literal: evaluate each value, dropping fields
                // removed with `$$REMOVE`.
                let mut out = Document::new();
                for (k, v) in d {
                    let value = eval_expression_ctx(ctx, v)?;
                    if value == Bson::MinKey {
                        continue;
                    }
                    out.insert(k.clone(), value);
                }
                return Ok(Bson::Document(out));
            }
            if !is_known_operator(op) {
                return Err(format!("unknown operator: {op}"));
            }
            apply_operator(ctx, op, arg)
        }
        Bson::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let value = eval_expression_ctx(ctx, item)?;
                if value == Bson::MinKey {
                    continue;
                }
                out.push(value);
            }
            Ok(Bson::Array(out))
        }
        other => Ok(other.clone()),
    }
}

/// Resolve `$$name` / `$$name.path`, collapsing a sub-path that resolves to
/// nothing to `null` — what every operator except the comparison family and
/// `$type` expects.
///
/// The body lives in [`resolve_variable_opt`] so the two cannot drift.
fn resolve_variable(ctx: &EvalContext<'_>, var: &str) -> Result<Bson, String> {
    resolve_variable_opt(ctx, var).map(|v| v.unwrap_or(Bson::Null))
}

/// Resolve `$$name` / `$$name.path` for a caller that must distinguish a path
/// that resolved to nothing from `null`.
fn resolve_variable_opt(ctx: &EvalContext<'_>, var: &str) -> Result<Option<Bson>, String> {
    let (name, sub) = match var.split_once('.') {
        Some((n, s)) => (n, Some(s)),
        None => (var, None),
    };
    let value = match name {
        "ROOT" => Bson::Document(ctx.root.clone()),
        "CURRENT" => Bson::Document(ctx.current.clone()),
        "NOW" => Bson::DateTime(ctx.now),
        // $redact's system variables: literal verdict strings (mongod
        // defines them only in $redact scope; defining them here is
        // harmless elsewhere since they are plain strings).
        "DESCEND" | "PRUNE" | "KEEP" => {
            return Ok(match sub {
                None => Some(Bson::String(format!("$${}", name))),
                // A sub-path on a system verdict resolves to nothing.
                Some(_) => None,
            });
        }
        // Marker: the caller strips it from literals. A bare `$$REMOVE`
        // outside a literal becomes null.
        "REMOVE" => {
            return Ok(match sub {
                None => Some(Bson::MinKey),
                Some(_) => None,
            })
        }
        other => ctx
            .vars
            .as_ref()
            .and_then(|vars| vars.get(other))
            .cloned()
            .ok_or_else(|| format!("Use of undefined variable: {other}"))?,
    };
    match sub {
        None => Ok(Some(value)),
        // `None` here is a sub-path that resolved to nothing, which the
        // comparison family must see as missing rather than as `null`.
        Some(path) => Ok(resolve_path_on(&value, path).cloned()),
    }
}

/// Resolve a dotted path against a document (the `"$a.b"` form), with
/// mongod's ARRAY TRAVERSAL.
///
/// Public because the aggregation stages need the same answer the expression
/// evaluator gives: a path that reaches an array and resolves nothing is an
/// empty array, not a missing field.
///
/// When the path reaches an ARRAY, the rest of the path is applied to every
/// element of that array, and the values that resolve are collected into an
/// array. An element that does not resolve contributes nothing. A path that
/// reaches an array and resolves nothing yields an EMPTY ARRAY, not a
/// missing field -- and a path segment never indexes into an array the way
/// a JavaScript property would.
///
/// Probed on mongod 9.0.9 (2026-12-07):
/// `"$items.price"` over `[{price: 10}, {price: 20}, {qty: 3}]` is
/// `[10, 20]`; `"$items.missing"` is `[]`; `"$nums.0"` over
/// `[1, 2, 3]` is `[]`.
pub fn resolve_doc_path_value(doc: &Document, path: &str) -> Option<Bson> {
    if path.is_empty() {
        return None;
    }
    let parts: Vec<&str> = path.split('.').collect();
    resolve_parts(doc, &parts)
}

/// The walk itself: the first part against the document, the rest against
/// whatever the walk reached.
fn resolve_parts(doc: &Document, parts: &[&str]) -> Option<Bson> {
    let (first, rest) = parts.split_first()?;
    let value = doc.get(*first)?.clone();
    if rest.is_empty() {
        return Some(value);
    }
    match value {
        Bson::Document(inner) => resolve_parts(&inner, rest),
        Bson::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                let Bson::Document(element) = item else {
                    continue;
                };
                if let Some(value) = resolve_parts(&element, rest) {
                    out.push(value);
                }
            }
            Some(Bson::Array(out))
        }
        _ => None,
    }
}

/// Resolve a dotted path against any value, traversing documents and numeric
/// array indices.
fn resolve_path_on<'a>(value: &'a Bson, path: &str) -> Option<&'a Bson> {
    if path.is_empty() {
        return Some(value);
    }
    if path.split('.').count() > 32 {
        return None;
    }
    let mut cur = value;
    for part in path.split('.') {
        cur = match cur {
            Bson::Document(inner) => inner.get(part)?,
            Bson::Array(items) => part.parse::<usize>().ok().and_then(|idx| items.get(idx))?,
            _ => return None,
        };
    }
    Some(cur)
}

// ---------------------------------------------------------------------------
// Operator tables
// ---------------------------------------------------------------------------

/// Operators that take exactly one argument.
const UNARY: &[&str] = &[
    "$abs",
    "$acos",
    "$acosh",
    "$asin",
    "$asinh",
    "$atan",
    "$atanh",
    "$binarySize",
    "$bitNot",
    "$bsonSize",
    "$ceil",
    "$cos",
    "$cosh",
    "$degreesToRadians",
    "$exp",
    "$floor",
    "$isArray",
    "$isNumber",
    "$last",
    "$first",
    "$ln",
    "$log10",
    "$not",
    "$objectToArray",
    "$radiansToDegrees",
    "$reverseArray",
    "$sin",
    "$sinh",
    "$size",
    "$sqrt",
    "$tan",
    "$tanh",
    "$strLenBytes",
    "$strLenCP",
    "$toBool",
    "$toDate",
    "$toDecimal",
    "$toDouble",
    "$toInt",
    "$toLong",
    "$toLower",
    "$toObjectId",
    "$toString",
    "$toUpper",
    "$type",
    "$subtype",
];

/// Operators that take exactly two arguments.
const BINARY: &[&str] = &[
    "$arrayElemAt",
    "$atan2",
    "$cmp",
    "$divide",
    "$pow",
    "$eq",
    "$gt",
    "$gte",
    "$lt",
    "$lte",
    "$in",
    "$setIsSubset",
    "$mod",
    "$ne",
    "$split",
    "$strcasecmp",
    "$subtract",
];

/// Operators that take exactly three arguments.
///
/// These used to sit in `VARIADIC`, which skips the arity check entirely, so a
/// short argument list reached the body and indexed `args[1]` / `args[2]` out of
/// bounds — a panic on malformed input, not an error reply. Found by fuzzing
/// every operator's arity.
const TERNARY: &[&str] = &["$substr", "$substrBytes", "$substrCP"];

/// Operators that take one or more arguments.
const VARIADIC: &[&str] = &[
    "$add",
    "$allElementsTrue",
    "$and",
    "$anyElementTrue",
    "$avg",
    "$bitAnd",
    "$bitOr",
    "$bitXor",
    "$concat",
    "$concatArrays",
    "$max",
    "$mergeObjects",
    "$min",
    "$multiply",
    "$or",
    "$median",
    "$percentile",
    "$setDifference",
    "$setEquals",
    "$setIntersection",
    "$setUnion",
    "$round",
    "$sum",
    "$trunc",
];

/// Special forms whose argument is consumed raw (sub-expressions, option
/// documents, `onError` handlers).
const SPECIAL: &[&str] = &[
    "$cond",
    "$currentDate",
    "$rand",
    "$similarityCosine",
    "$similarityDotProduct",
    "$similarityEuclidean",
    "$sigmoid",
    "$toArray",
    "$toObject",
    "$toUUID",
    "$tsSecond",
    "$tsIncrement",
    "$createObjectId",
    "$hash",
    "$hexHash",
    "$toHashedIndexKey",
    "$indexOfBytes",
    "$indexOfCP",
    "$replaceOne",
    "$arrayToObject",
    "$convert",
    "$serializeEJSON",
    "$deserializeEJSON",
    "$dateAdd",
    "$dateDiff",
    "$dateFromParts",
    "$dateFromString",
    "$dateToString",
    "$dateTrunc",
    "$dateSubtract",
    "$dateToParts",
    "$hour",
    "$year",
    "$week",
    "$isoWeek",
    "$isoWeekYear",
    "$isoDayOfWeek",
    "$second",
    "$month",
    "$minute",
    "$millisecond",
    "$dayOfYear",
    "$dayOfWeek",
    "$dayOfMonth",
    "$filter",
    "$getField",
    "$firstN",
    "$ifNull",
    "$indexOfArray",
    "$lastN",
    "$let",
    "$literal",
    "$log",
    "$meta",
    "$function",
    "$ltrim",
    "$map",
    "$maxN",
    "$minN",
    "$range",
    "$reduce",
    "$regexFind",
    "$regexFindAll",
    "$regexMatch",
    "$replaceAll",
    "$rtrim",
    "$setField",
    "$slice",
    "$sortArray",
    "$switch",
    "$trim",
    "$unsetField",
    "$zip",
];

/// Every operator this engine implements, the union of the tables
/// above. The namespace stays closed: anything not in one of them is an
/// error, never a value.
pub const EXPRESSION_OPERATORS: &[&str] = &[
    // Generated from the tables: keep this list aligned with them.
];

/// True when `op` is an operator this engine implements.
pub fn is_known_operator(op: &str) -> bool {
    SPECIAL.contains(&op)
        || UNARY.contains(&op)
        || BINARY.contains(&op)
        || TERNARY.contains(&op)
        || VARIADIC.contains(&op)
}

/// Variadic operators that own their zero-argument behavior instead of the
/// generic guard's message: `$round`/`$trunc` report mongod's "takes at
/// least 1 arguments, and at most N" (probed 9.0.9); `$sum`/`$avg` of an
/// empty array are legal, 0 and null (probed).
const OWNS_ZERO_ARG_ARITY: &[&str] = &["$round", "$trunc", "$sum", "$avg"];

/// The comparison operators. Every one of them is `BINARY`, and every one of
/// them must distinguish a path that resolved to nothing from `null`.
const COMPARISON_OPS: &[&str] = &["$eq", "$ne", "$gt", "$gte", "$lt", "$lte", "$cmp", "$in"];

/// An operand of a comparison operator.
///
/// mongod treats a path that resolves to nothing as a value of its own: it
/// equals only another missing path, sorts STRICTLY BELOW `null`, and is never
/// `$in` an array. Probed against 9.0.9 — see
/// `scripts/perf-campaign/probe_introspection_and_null_missing.js`.
///
/// `null` and `undefined` are NOT one value: an explicit `undefined` and an
/// explicit `null` compare unequal, and `undefined` sorts strictly BELOW
/// `null`. An explicit `undefined` DOES equal a missing path, though, and
/// mongod's `$type` reports `"undefined"`, `"null"` and `"missing"` for the
/// three. Probed 9.0.9 with a raw OP_MSG client on 2026-12-04.
///
/// Every OTHER operator still collapses a missing path to `null`: this is
/// scoped to comparisons so `$toDecimal: "$missing"` → `null`, a bare missing
/// path is omitted from a `$project`, and a missing path stays falsy.
#[derive(Debug, Clone)]
pub(crate) enum CmpOperand {
    Value(Bson),
    Missing,
}

/// Equality with mongod's missing semantics.
///
/// A path that resolved to nothing compares as **`undefined`**, not as
/// `null`. Probed 9.0.9 with a raw OP_MSG client (mongosh serialises
/// JavaScript `undefined` as BSON null, so no shell probe reaches this): on a
/// corpus holding an explicit undefined, an explicit null and a missing
/// field, `{$eq: ["$s", undefined]}` was TRUE for both the undefined document
/// and the missing one, while `{$eq: ["$s", null]}` was true only for the null
/// one — a missing field does NOT match `null` in an aggregation expression,
/// even though the QUERY `{s: null}` does match a missing field.
pub(crate) fn cmp_equal(a: &CmpOperand, b: &CmpOperand) -> bool {
    match (a, b) {
        (CmpOperand::Missing, CmpOperand::Missing) => true,
        (CmpOperand::Missing, CmpOperand::Value(Bson::Undefined))
        | (CmpOperand::Value(Bson::Undefined), CmpOperand::Missing) => true,
        (CmpOperand::Missing, _) | (_, CmpOperand::Missing) => false,
        (CmpOperand::Value(x), CmpOperand::Value(y)) => bson_equal_ordered(x, y),
    }
}

/// mongod's total order, with missing placed where `undefined` sits —
/// strictly below `null` (probed 9.0.9, same raw client).
pub(crate) fn cmp_ordering(a: &CmpOperand, b: &CmpOperand) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    match (a, b) {
        (CmpOperand::Missing, CmpOperand::Missing) => Equal,
        (CmpOperand::Missing, CmpOperand::Value(Bson::Undefined))
        | (CmpOperand::Value(Bson::Undefined), CmpOperand::Missing) => Equal,
        (CmpOperand::Missing, CmpOperand::Value(_)) => Less,
        (CmpOperand::Value(_), CmpOperand::Missing) => Greater,
        (CmpOperand::Value(x), CmpOperand::Value(y)) => cmp_values_total(x, y),
    }
}

/// The comparison operators, as values.
///
/// The compiled evaluator (crate::compiled_expr) and the reference
/// evaluator share this table and compare_operands, so the two cannot
/// drift apart.
#[derive(Clone, Copy, Debug)]
pub(crate) enum CmpOp {
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
    Cmp,
}

/// The comparison operator an operator name stands for.
pub(crate) fn cmp_op(op: &str) -> Option<CmpOp> {
    Some(match op {
        "$eq" => CmpOp::Eq,
        "$ne" => CmpOp::Ne,
        "$gt" => CmpOp::Gt,
        "$gte" => CmpOp::Gte,
        "$lt" => CmpOp::Lt,
        "$lte" => CmpOp::Lte,
        "$cmp" => CmpOp::Cmp,
        _ => return None,
    })
}

/// The comparison family's answer, given its two operands.
///
/// Shared with the compiled evaluator: one implementation, one answer.
pub(crate) fn compare_operands(op: CmpOp, lhs: &CmpOperand, rhs: &CmpOperand) -> Bson {
    let ord = cmp_ordering(lhs, rhs);
    match op {
        CmpOp::Eq => Bson::Boolean(cmp_equal(lhs, rhs)),
        CmpOp::Ne => Bson::Boolean(!cmp_equal(lhs, rhs)),
        CmpOp::Gt => Bson::Boolean(ord.is_gt()),
        CmpOp::Gte => Bson::Boolean(ord.is_ge()),
        CmpOp::Lt => Bson::Boolean(ord.is_lt()),
        CmpOp::Lte => Bson::Boolean(ord.is_le()),
        CmpOp::Cmp => Bson::Int32(match ord {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }),
    }
}

/// Evaluate one comparison operand, preserving "the path resolved to nothing".
///
/// Anything that is not a field path or a variable is an ordinary expression
/// and cannot be missing.
fn eval_cmp_operand(ctx: &EvalContext<'_>, expr: &Bson) -> Result<CmpOperand, String> {
    let Bson::String(s) = expr else {
        return eval_expression_ctx(ctx, expr).map(CmpOperand::Value);
    };
    let Some(path) = s.strip_prefix('$') else {
        return Ok(CmpOperand::Value(expr.clone()));
    };
    if path.is_empty() {
        return Err("empty field path".into());
    }
    if let Some(var) = path.strip_prefix('$') {
        // `$$REMOVE` is mongod's MISSING, not `MinKey`. Probed 9.0.9:
        // `{$eq:["$$REMOVE",MinKey()]}` is false and `{$type:"$$REMOVE"}` is
        // `"missing"`, while a real `MinKey()` literal stays `"minKey"` and
        // `{$eq:[MinKey(),null]}` stays false. Detecting the REFERENCE rather
        // than the resolved `Bson::MinKey` value is what keeps a real `MinKey`
        // literal correct — see
        // `scripts/perf-campaign/probe_let_and_distinct.js`.
        //
        // A sub-path on `$$REMOVE` resolves to nothing, so it is missing too.
        if var == "REMOVE" || var.starts_with("REMOVE.") {
            return Ok(CmpOperand::Missing);
        }
        return Ok(match resolve_variable_opt(ctx, var)? {
            Some(v) => CmpOperand::Value(v),
            None => CmpOperand::Missing,
        });
    }
    Ok(match resolve_doc_path_value(ctx.current, path) {
        Some(v) => CmpOperand::Value(v),
        None => CmpOperand::Missing,
    })
}

/// `$in`'s haystack, with mongod's missing handling.
///
/// An array literal drops `$$REMOVE` elements the way every array literal does,
/// but `$in` is asymmetric: the NEEDLE keeps missing (a missing needle is in
/// nothing) while a missing HAYSTACK element counts as `null`. Probed 9.0.9 —
/// `{$in:["$k",["$$v"]]}` with a missing `$$v` matches a foreign `null` and
/// `undefined`, and `{$in:[null,["$k"]]}` matches a foreign field that is
/// absent. So the elements are evaluated directly, letting the `MinKey` marker
/// survive the literal's drop, and then folded to `null`.
///
/// Only a literal array can carry the marker (a stored value never holds
/// `$$REMOVE`), so anything else delegates to the ordinary evaluator.
fn eval_in_haystack(ctx: &EvalContext<'_>, expr: &Bson) -> Result<Bson, String> {
    let Bson::Array(items) = expr else {
        return eval_expression_ctx(ctx, expr);
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let v = eval_expression_ctx(ctx, item)?;
        out.push(if v == Bson::MinKey { Bson::Null } else { v });
    }
    Ok(Bson::Array(out))
}

/// `$type` with mongod's missing handling: a path that resolved to nothing is
/// `"missing"`, distinct from `"null"`. Probed against 9.0.9 — see
/// `scripts/perf-campaign/probe_introspection_and_null_missing.js`.
///
/// `$type` takes exactly one argument, so an array argument is an arity error
/// exactly as it is for every other unary operator here.
fn apply_type(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let items: Vec<&Bson> = match arg {
        Bson::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    if items.len() != 1 {
        return Err(format!(
            "Expression $type takes exactly 1 arguments. {} were passed in.",
            items.len()
        ));
    }
    Ok(Bson::String(match eval_cmp_operand(ctx, items[0])? {
        CmpOperand::Missing => "missing".to_string(),
        // An explicit `undefined` reports `"undefined"`, not `"null"`.
        // Probed 9.0.9 with a raw OP_MSG client — mongosh serialises
        // JavaScript `undefined` as BSON null, so no shell probe reaches this:
        // `$type` over a corpus holding undefined / null / missing answered
        // `"undefined"` / `"null"` / `"missing"`. An earlier comment here had
        // it report `"null"`.
        CmpOperand::Value(v) => type_name(&v).to_string(),
    }))
}

/// The comparison family. All eight take exactly two arguments.
fn apply_comparison(ctx: &EvalContext<'_>, op: &str, arg: &Bson) -> Result<Bson, String> {
    let items: Vec<&Bson> = match arg {
        Bson::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    if items.len() != 2 {
        // mongod's phrasing (probed): "Expression $sin takes exactly 1
        // arguments. 2 were passed in."
        return Err(format!(
            "Expression {op} takes exactly 2 arguments. {} were passed in.",
            items.len()
        ));
    }
    let lhs = eval_cmp_operand(ctx, items[0])?;
    if op == "$in" {
        // $in(value, array): a missing value is in nothing, and the haystack
        // elements are ordinary values (probed: a missing needle is never in
        // `[null]`, nor in `[]`).
        let hay = match eval_in_haystack(ctx, items[1])? {
            Bson::Array(items) => items,
            _ => return Err("$in requires an array as its second argument".into()),
        };
        let needle = &lhs;
        return Ok(Bson::Boolean(
            hay.iter()
                .any(|v| cmp_equal(needle, &CmpOperand::Value(v.clone()))),
        ));
    }
    let rhs = eval_cmp_operand(ctx, items[1])?;
    let cmp = cmp_op(op).ok_or_else(|| format!("unknown comparison operator: {op}"))?;
    Ok(compare_operands(cmp, &lhs, &rhs))
}

// ---------------------------------------------------------------------------
// Evaluation
// ---------------------------------------------------------------------------

/// Evaluate `expr` with a context.
fn apply_operator(ctx: &EvalContext<'_>, op: &str, arg: &Bson) -> Result<Bson, String> {
    // Special forms need the raw (unevaluated) argument.
    if SPECIAL.contains(&op) {
        return apply_special(ctx, op, arg);
    }
    // The comparison family is the only one that must see a path which
    // resolved to nothing as a value of its own rather than as `null`.
    if COMPARISON_OPS.contains(&op) {
        return apply_comparison(ctx, op, arg);
    }
    // `$type` is the one unary operator with the same need: mongod reports
    // `"missing"` for a path that resolved to nothing, not `"null"` (probed
    // 9.0.9).
    if op == "$type" {
        return apply_type(ctx, arg);
    }

    let args = eval_args(ctx, arg)?;
    // `None` means "one or more" (variadic). Otherwise the exact arity.
    //
    // Every operator that indexes `args[N]` must be in a table whose arity
    // covers `N`, or a short argument list reaches the body and panics. The
    // tables are the guard; `VARIADIC` and `SPECIAL` skip the exact-arity
    // check, so an operator that needs a fixed count must not live there
    // unless it checks `args.len()` itself.
    let expected: Option<usize> = if UNARY.contains(&op) {
        Some(1)
    } else if BINARY.contains(&op) {
        Some(2)
    } else if TERNARY.contains(&op) {
        Some(3)
    } else if VARIADIC.contains(&op) {
        None
    } else {
        return Err(format!("unknown operator: {op}"));
    };
    match expected {
        Some(n) if args.len() != n => {
            // mongod's phrasing (probed): "Expression $sin takes exactly 1
            // arguments. 2 were passed in."
            return Err(format!(
                "Expression {op} takes exactly {n} arguments. {} were passed in.",
                args.len()
            ));
        }
        None if args.is_empty() && !OWNS_ZERO_ARG_ARITY.contains(&op) => {
            return Err(format!("Expression {op} takes at least 1 argument"));
        }
        _ => {}
    }

    match op {
        // ---- comparison ----
        // The eight comparison operators are answered by `apply_comparison`
        // before the arguments are evaluated: they must see a path that
        // resolved to nothing as distinct from `null`. Reaching here would mean
        // an operator was dropped from `COMPARISON_OPS` and silently reverted
        // to collapsing missing to null.
        "$eq" | "$ne" | "$gt" | "$gte" | "$lt" | "$lte" | "$cmp" | "$in" => {
            unreachable!("{op} is intercepted by apply_comparison")
        }

        // ---- arithmetic ----
        // mongod date arithmetic: $add accepts exactly one Date among numbers
        // (Date + n millis → Date), $subtract supports Date − number → Date and
        // Date − Date → millis. number − Date is an error.
        "$add" | "$multiply" | "$subtract" | "$divide" | "$mod" => apply_arith(op, &args),
        "$abs" => match &args[0] {
            Bson::Null => Ok(Bson::Null),
            Bson::Int32(i) => match i.checked_abs() {
                Some(a) => Ok(Bson::Int32(a)),
                // mongod promotes Int32 min to a Long (probed 9.0.9).
                None => Ok(Bson::Int64(-(*i as i64))),
            },
            Bson::Int64(i) => match i.checked_abs() {
                Some(a) => Ok(Bson::Int64(a)),
                None => Err("can't take $abs of long long min".into()),
            },
            // NaN and ±Infinity flow through as doubles (probed 9.0.9).
            Bson::Double(d) => Ok(Bson::Double(d.abs())),
            Bson::Decimal128(d) => {
                // NaN canonicalizes unsigned; ±Infinity flips; -0 → 0.
                let mut view = dec_decode(d);
                view.neg = false;
                dec_encode(&view)
                    .map(Bson::Decimal128)
                    .ok_or_else(|| "$abs requires a representable decimal".to_string())
            }
            _ => Err(format!(
                "$abs only supports numeric types, not {}",
                bson_type_word(&args[0])
            )),
        },
        "$ceil" => round_family(&args[0], None, "$ceil", RoundOp::Ceil),
        "$floor" => round_family(&args[0], None, "$floor", RoundOp::Floor),
        "$round" => round_family_args(&args, "$round", RoundOp::Round),
        "$trunc" => round_family_args(&args, "$trunc", RoundOp::Trunc),
        "$sqrt" => match as_f64(&args[0]) {
            Some(f) => Ok(Bson::Double(f.sqrt())),
            None => Err(format!(
                "$sqrt only supports numeric types, not {}",
                bson_type_word(&args[0])
            )),
        },
        "$exp" => numeric_math(&args[0], "$exp", f64::exp),

        // ---- trigonometry (probed on mongod 9.0.9) ----
        "$sin" => trig_unary(&args[0], "$sin", f64::sin, None),
        "$cos" => trig_unary(&args[0], "$cos", f64::cos, None),
        "$tan" => trig_unary(&args[0], "$tan", f64::tan, None),
        "$asin" => trig_unary(
            &args[0],
            "$asin",
            f64::asin,
            Some(Domain::Closed(-1.0, 1.0)),
        ),
        "$acos" => trig_unary(
            &args[0],
            "$acos",
            f64::acos,
            Some(Domain::Closed(-1.0, 1.0)),
        ),
        "$atan" => trig_unary(&args[0], "$atan", f64::atan, None),
        "$sinh" => trig_unary(&args[0], "$sinh", f64::sinh, None),
        "$cosh" => trig_unary(&args[0], "$cosh", f64::cosh, None),
        "$tanh" => trig_unary(&args[0], "$tanh", f64::tanh, None),
        "$asinh" => trig_unary(&args[0], "$asinh", f64::asinh, None),
        "$acosh" => trig_unary(
            &args[0],
            "$acosh",
            f64::acosh,
            Some(Domain::Closed(1.0, f64::INFINITY)),
        ),
        // glibc's atanh (what mongod's std::atanh computes), Rust's own
        // atanh differs by 1 ulp, so the same formula is used here.
        "$atanh" => trig_unary(
            &args[0],
            "$atanh",
            glibc_atanh,
            Some(Domain::Closed(-1.0, 1.0)),
        ),
        "$degreesToRadians" => trig_unary(&args[0], "$degreesToRadians", |v| v.to_radians(), None),
        "$radiansToDegrees" => trig_unary(&args[0], "$radiansToDegrees", |v| v.to_degrees(), None),
        "$sigmoid" => eval_sigmoid(ctx, arg),
        "$atan2" => {
            let (Some(y), Some(x)) = (as_f64(&args[0]), as_f64(&args[1])) else {
                return Err(format!(
                    "$atan2 only supports numeric types, not {}",
                    bson_type_word(&args[0])
                ));
            };
            if !matches!(args[0], Bson::Null) && !is_numeric_bson(&args[0]) {
                return Err(format!(
                    "$atan2 only supports numeric types, not {}",
                    bson_type_word(&args[0])
                ));
            }
            if !matches!(args[1], Bson::Null) && !is_numeric_bson(&args[1]) {
                return Err(format!(
                    "$atan2 only supports numeric types, not {}",
                    bson_type_word(&args[1])
                ));
            }
            if matches!(args[0], Bson::Null) || matches!(args[1], Bson::Null) {
                return Ok(Bson::Null);
            }
            let r = y.atan2(x);
            Ok(numeric_result_type(&args[0], &args[1], r))
        }
        "$ln" => numeric_math(&args[0], "$ln", f64::ln),
        "$log10" => numeric_math(&args[0], "$log10", f64::log10),
        "$pow" => {
            let (Some(a), Some(b)) = (as_f64(&args[0]), as_f64(&args[1])) else {
                return Err(format!(
                    "$pow's base must be numeric, not {}",
                    bson_type_word(&args[0])
                ));
            };
            Ok(Bson::Double(a.powf(b)))
        }

        // ---- bitwise (integer only) ----
        "$bitAnd" => bitwise_fold(&args, |a, b| a & b, "$bitAnd"),
        "$bitOr" => bitwise_fold(&args, |a, b| a | b, "$bitOr"),
        "$bitXor" => bitwise_fold(&args, |a, b| a ^ b, "$bitXor"),
        "$bitNot" => match (&args[0], as_i64_exact(&args[0])) {
            (Bson::Int32(_), Some(i)) => Ok(Bson::Int32(!i as i32)),
            (_, Some(i)) => Ok(Bson::Int64(!i)),
            _ => Err(format!(
                "$bitNot only supports numeric types, not {}",
                bson_type_word(&args[0])
            )),
        },

        // ---- string ----
        "$toUpper" => match &args[0] {
            Bson::String(s) => Ok(Bson::String(s.to_uppercase())),
            Bson::Null => Ok(Bson::String(String::new())),
            _ => Err(format!(
                "can't convert from BSON type {} to String",
                bson_type_word(&args[0])
            )),
        },
        "$toLower" => match &args[0] {
            Bson::String(s) => Ok(Bson::String(s.to_lowercase())),
            Bson::Null => Ok(Bson::String(String::new())),
            _ => Err(format!(
                "can't convert from BSON type {} to String",
                bson_type_word(&args[0])
            )),
        },
        "$concat" => {
            let mut out = String::new();
            for a in &args {
                match a {
                    Bson::String(s) => out.push_str(s),
                    // mongod: any null/missing argument makes the result null.
                    Bson::Null => return Ok(Bson::Null),
                    _ => {
                        return Err(format!(
                            "$concat only supports strings, not {}",
                            bson_type_word(a)
                        ));
                    }
                }
            }
            Ok(Bson::String(out))
        }
        "$strLenCP" => match &args[0] {
            Bson::String(s) => Ok(Bson::Int32(s.chars().count() as i32)),
            _ => Err(format!(
                "$strLenCP requires a string argument, found: {}",
                bson_type_word(&args[0])
            )),
        },
        "$strLenBytes" => match &args[0] {
            Bson::String(s) => Ok(Bson::Int32(s.len() as i32)),
            _ => Err(format!(
                "$strLenBytes requires a string argument, found: {}",
                bson_type_word(&args[0])
            )),
        },
        "$strcasecmp" => {
            let (Bson::String(a), Bson::String(b)) = (&args[0], &args[1]) else {
                return Err("$strcasecmp requires string arguments".into());
            };
            let (al, bl) = (a.to_lowercase(), b.to_lowercase());
            Ok(Bson::Int32(match al.cmp(&bl) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            }))
        }
        "$substr" | "$substrBytes" | "$substrCP" => {
            let Bson::String(s) = &args[0] else {
                return Err(format!("{op} requires a string argument"));
            };
            let Some(start) = as_i64_exact(&args[1]) else {
                return Err(format!("{op} requires an integer start"));
            };
            let Some(len) = as_i64_exact(&args[2]) else {
                return Err(format!("{op} requires an integer length"));
            };
            Ok(Bson::String(substr(s, start, len, op)))
        }
        "$split" => {
            let (Bson::String(s), Bson::String(delim)) = (&args[0], &args[1]) else {
                return Err(format!(                    "$split requires an expression that evaluates to a string as a first argument, found: {}",                    bson_type_word(&args[0])                ));
            };
            if delim.is_empty() {
                return Err("$split requires a non-empty delimiter".into());
            }
            Ok(Bson::Array(
                s.split(delim.as_str())
                    .map(|p| Bson::String(p.to_string()))
                    .collect(),
            ))
        }

        // ---- boolean ----
        "$and" => apply_and(&args),
        "$or" => apply_or(&args),
        "$not" => apply_not(&args),
        // mongod takes exactly one array argument; anything else is an error.
        "$allElementsTrue" | "$anyElementTrue" => {
            if args.len() != 1 {
                return Err(format!(
                    "{op} takes exactly 1 argument(s), got {}",
                    args.len()
                ));
            }
            let Bson::Array(items) = &args[0] else {
                return Err(format!("{op} requires an array argument"));
            };
            let result = if op == "$allElementsTrue" {
                items.iter().all(truthy)
            } else {
                items.iter().any(truthy)
            };
            Ok(Bson::Boolean(result))
        }

        // ---- element / type ----
        "$size" => match &args[0] {
            Bson::Array(items) => Ok(Bson::Int32(items.len() as i32)),
            _ => Err(format!(
                "The argument to $size must be an array, but was of type: {}",
                bson_type_word(&args[0])
            )),
        },
        "$arrayElemAt" => {
            let items = match &args[0] {
                Bson::Array(items) => items.clone(),
                _ => {
                    return Err(format!(
                        "$arrayElemAt's first argument must be an array, but is {}",
                        bson_type_word(&args[0])
                    ));
                }
            };
            let idx = match as_i64_exact(&args[1]) {
                Some(i) => i,
                None => return Err("$arrayElemAt requires an integer index".into()),
            };
            let len = items.len() as i64;
            let idx = if idx < 0 { len + idx } else { idx };
            if idx < 0 || idx >= len {
                Ok(Bson::Null)
            } else {
                Ok(items[idx as usize].clone())
            }
        }
        // `$type` is answered by `apply_type` before the arguments are
        // evaluated: it needs to see a missing path as distinct from `null`.
        "$isNumber" => Ok(Bson::Boolean(matches!(
            args[0],
            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
        ))),
        "$toString" => to_string_expr(&args[0]),
        "$toDecimal" => decimal_from_convert(&args[0]),
        "$subtype" => match &args[0] {
            Bson::Binary(b) => Ok(Bson::Int32(u8::from(b.subtype) as i32)),
            other => Err(format!(
                "Provided value: {}, does not have a subtype, but $subtype was used.",
                describe_value_quoted(other)
            )),
        },
        "$toInt" => to_integer(&args[0], "$toInt").and_then(|v| {
            i32::try_from(v)
                .map(Bson::Int32)
                .map_err(|_| "$toInt value is out of range".to_string())
        }),
        "$toLong" => to_integer(&args[0], "$toLong").map(Bson::Int64),
        "$toDouble" => match &args[0] {
            Bson::Int32(i) => Ok(Bson::Double(*i as f64)),
            Bson::Int64(i) => Ok(Bson::Double(*i as f64)),
            Bson::Double(f) => Ok(Bson::Double(*f)),
            Bson::Decimal128(d) => Ok(Bson::Double(d.to_string().parse::<f64>().unwrap_or(f64::NAN))),
            Bson::String(s) => Err(format!(
                "Failed to parse number '{s}' in $convert with no onError value: Invalid number"
            )),
            other => Err(format!(
                "Failed to parse number '{}' in $convert with no onError value: Invalid number",
                bson_type_word(other)
            )),
        },
        "$toBool" => Ok(Bson::Boolean(match &args[0] {
            Bson::Boolean(b) => *b,
            Bson::Null => false,
            Bson::Int32(i) => *i != 0,
            Bson::Int64(i) => *i != 0,
            Bson::Double(d) => *d != 0.0,
            _ => true,
        })),
        "$toObjectId" => match &args[0] {
            Bson::ObjectId(o) => Ok(Bson::ObjectId(*o)),
            Bson::String(s) => bson::oid::ObjectId::parse_str(s)
                .map(Bson::ObjectId)
                .map_err(|_| {
                    format!(
                        "Failed to parse objectId '{s}' in $convert with no onError value: Invalid string length for parsing to OID, expected 24 but found {}",
                        s.len()
                    )
                }),
            _ => Err("$toObjectId requires a string or objectId".into()),
        },
        "$toDate" => match &args[0] {
            Bson::DateTime(d) => Ok(Bson::DateTime(*d)),
            Bson::ObjectId(o) => Ok(Bson::DateTime(o.timestamp())),
            Bson::Int32(millis) => Ok(Bson::DateTime(bson::DateTime::from_millis(*millis as i64))),
            Bson::Int64(millis) => Ok(Bson::DateTime(bson::DateTime::from_millis(*millis))),
            Bson::Double(millis) => Ok(Bson::DateTime(bson::DateTime::from_millis(*millis as i64))),
            Bson::String(s) => crate::dateparse::parse_date_string(s)
                .map(|millis| Bson::DateTime(DateTime::from_millis(millis)))
                .map_err(|e| e.message),
            _ => Err("$toDate requires a string, number, objectId or date".into()),
        },

        // ---- numeric fold expressions (same names as accumulators) ----
        "$percentile" | "$median" => {
            // mongod's expression form of the accumulator (probed 9.0.9):
            // the spec carries `method: "approximate"` and the `input`
            // expression's value is the accumulator's input, an array is
            // expanded into its elements, a scalar is one value.
            use crate::percentile::{parse_spec, PercentileOp};
            let pop = if op == "$median" {
                PercentileOp::Median
            } else {
                PercentileOp::Percentile
            };
            let spec = parse_spec(pop, arg).map_err(|e| e.message)?;
            let value = eval_expression_ctx(ctx, &spec.input)?;
            let values: Vec<Bson> = match &value {
                Bson::Array(items) => items
                    .iter()
                    .filter(|v| is_numeric_bson(v))
                    .cloned()
                    .collect(),
                v if is_numeric_bson(v) => vec![v.clone()],
                _ => Vec::new(),
            };
            if pop == PercentileOp::Median {
                Ok(crate::percentile::median(&values))
            } else {
                Ok(Bson::Array(crate::percentile::compute(&values, &spec.ps)))
            }
        }
        "$sum" => {
            // The $sum of the elements: the same two-lane total a $group
            // $sum uses, with the type ladder.
            let mut total = crate::mongo_sum::MongoSum::default();
            for v in flatten_numeric_input(&args) {
                total.add(&v);
            }
            Ok(total.get_value())
        }
        "$avg" => {
            // The $avg of the elements: the two-lane total of a $group
            // $sum, divided by the count of the numeric inputs, a
            // Decimal128 when a decimal was seen, else a Double.
            let mut total = crate::mongo_sum::MongoSum::default();
            let mut count = 0u64;
            for v in flatten_numeric_input(&args) {
                if !is_numeric_bson(&v) {
                    continue;
                }
                count += 1;
                total.add(&v);
            }
            if count == 0 {
                return Ok(Bson::Null);
            }
            Ok(total.avg_value(count))
        }
        "$min" | "$max" => {
            let values = flatten_numeric_input(&args);
            let mut best: Option<&Bson> = None;
            for v in &values {
                best = Some(match best {
                    None => v,
                    Some(b) => {
                        let ord = cmp_values_total(v, b);
                        if (op == "$min" && ord.is_lt()) || (op == "$max" && ord.is_gt()) {
                            v
                        } else {
                            b
                        }
                    }
                });
            }
            Ok(best.cloned().unwrap_or(Bson::Null))
        }

        // ---- array ----
        "$isArray" => Ok(Bson::Boolean(matches!(args[0], Bson::Array(_)))),
        "$first" => match &args[0] {
            Bson::Array(items) => Ok(items.first().cloned().unwrap_or(Bson::Null)),
            Bson::Null => Ok(Bson::Null),
            _ => Err(format!(
                "$first's argument must be an array, but is {}",
                bson_type_word(&args[0])
            )),
        },
        "$last" => match &args[0] {
            Bson::Array(items) => Ok(items.last().cloned().unwrap_or(Bson::Null)),
            Bson::Null => Ok(Bson::Null),
            _ => Err(format!(
                "$last's argument must be an array, but is {}",
                bson_type_word(&args[0])
            )),
        },
        "$reverseArray" => match &args[0] {
            Bson::Array(items) => {
                let mut out = items.clone();
                out.reverse();
                Ok(Bson::Array(out))
            }
            Bson::Null => Ok(Bson::Null),
            _ => Err(format!(
                "The argument to $reverseArray must be an array, but was of type: {}",
                bson_type_word(&args[0])
            )),
        },
        "$concatArrays" => {
            // mongod: any null/missing operand makes the result null.
            let mut out: Vec<Bson> = Vec::new();
            for a in &args {
                match a {
                    Bson::Array(items) => out.extend(items.clone()),
                    Bson::Null => return Ok(Bson::Null),
                    _ => {
                        return Err(format!(
                            "$concatArrays only supports arrays, not {}",
                            bson_type_word(a)
                        ));
                    }
                }
            }
            Ok(Bson::Array(out))
        }

        // ---- sets (a null operand makes the whole result null) ----
        "$setUnion" => {
            if args.iter().any(|a| matches!(a, Bson::Null)) {
                return Ok(Bson::Null);
            }
            let arrays = as_array_args(&args, "$setUnion")?;
            let mut out: Vec<Bson> = Vec::new();
            for a in arrays.iter().flatten() {
                if !out.iter().any(|v| bson_equal_ordered(v, a)) {
                    out.push(a.clone());
                }
            }
            sort_values(&mut out);
            Ok(Bson::Array(out))
        }
        "$setIntersection" => {
            if args.iter().any(|a| matches!(a, Bson::Null)) {
                return Ok(Bson::Null);
            }
            let arrays = as_array_args(&args, "$setIntersection")?;
            let mut out: Vec<Bson> = Vec::new();
            if let Some(first) = arrays.first() {
                for v in first {
                    if arrays[1..]
                        .iter()
                        .all(|a| a.iter().any(|w| bson_equal_ordered(w, v)))
                        && !out.iter().any(|x| bson_equal_ordered(x, v))
                    {
                        out.push(v.clone());
                    }
                }
            }
            sort_values(&mut out);
            Ok(Bson::Array(out))
        }
        "$setIsSubset" => {
            if args.iter().any(|a| matches!(a, Bson::Null)) {
                return Ok(Bson::Null);
            }
            let arrays = as_array_args(&args, "$setIsSubset")?;
            let subset = arrays[0].iter().all(|left| {
                arrays[1]
                    .iter()
                    .any(|right| bson_equal_ordered(left, right))
            });
            Ok(Bson::Boolean(subset))
        }
        "$setDifference" => {
            let (Some(a), Some(b)) = (args.first(), args.get(1)) else {
                return Err("$setDifference takes exactly 2 argument(s)".into());
            };
            if matches!(a, Bson::Null) || matches!(b, Bson::Null) {
                return Ok(Bson::Null);
            }
            let (Bson::Array(left), Bson::Array(right)) = (a, b) else {
                return Err(format!(
                    "both operands of $setDifference must be arrays. First argument is of type: {}",
                    bson_type_word(a)
                ));
            };
            let mut out: Vec<Bson> = left
                .iter()
                .filter(|v| !right.iter().any(|w| bson_equal_ordered(w, v)))
                .cloned()
                .collect();
            sort_values(&mut out);
            Ok(Bson::Array(out))
        }
        "$setEquals" => {
            if args.iter().any(|a| matches!(a, Bson::Null)) {
                return Ok(Bson::Null);
            }
            let arrays = as_array_args(&args, "$setEquals")?;
            let first = arrays.first().cloned().unwrap_or_default();
            let same = arrays.iter().all(|a| {
                a.len() == first.len()
                    && a.iter()
                        .all(|v| first.iter().any(|w| bson_equal_ordered(w, v)))
            });
            Ok(Bson::Boolean(same))
        }

        // ---- objects ----
        "$objectToArray" => match &args[0] {
            Bson::Document(d) => Ok(Bson::Array(
                d.iter()
                    .map(|(k, v)| doc! { "k": k, "v": v }.into())
                    .collect(),
            )),
            Bson::Null => Ok(Bson::Null),
            _ => Err(format!(
                "$objectToArray requires a document input, found: {}",
                bson_type_word(&args[0])
            )),
        },
        "$mergeObjects" => {
            let mut out = Document::new();
            for a in &args {
                match a {
                    Bson::Document(d) => {
                        for (k, v) in d {
                            out.insert(k.clone(), v.clone());
                        }
                    }
                    Bson::Null => {}
                    _ => {
                        return Err(format!(
                            "$mergeObjects requires object inputs, but input {} is of type {}",
                            match a {
                                Bson::String(s) => format!("\"{s}\""),
                                other => format!("{other:?}"),
                            },
                            bson_type_word(a)
                        ))
                    }
                }
            }
            Ok(Bson::Document(out))
        }

        // ---- sizes ----
        "$binarySize" => match &args[0] {
            Bson::Binary(b) => Ok(Bson::Int32(b.bytes.len() as i32)),
            Bson::Null => Ok(Bson::Null),
            _ => Err(format!(
                "$binarySize requires a string or BinData argument, found: {}",
                bson_type_word(&args[0])
            )),
        },
        "$bsonSize" => match &args[0] {
            Bson::Document(d) => Ok(Bson::Int32(
                bson::to_vec(d).map(|v| v.len()).unwrap_or(0) as i32
            )),
            Bson::Null => Ok(Bson::Null),
            _ => Err(format!(
                "$bsonSize requires a document input, found: {}",
                bson_type_word(&args[0])
            )),
        },

        other => Err(format!("unknown operator: {other}")),
    }
}

/// `$currentDate`: the current date, as an expression.
///
/// mongod's EXPRESSION form takes an empty object (probed on mongod 9.0.9
/// and mongod 9.0.9): a non-object argument is refused with the code
/// 10065 ("invalid parameter: expected an object ($currentDate)") and a
/// non-empty object with the code 9428201 ("$currentDate does not
/// currently accept arguments"). The UPDATE form -- a boolean -- is a
/// different operator and lives in the update path.
fn eval_current_date(arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("invalid parameter: expected an object ($currentDate)".to_string());
    };
    if !spec.is_empty() {
        return Err("$currentDate does not currently accept arguments".to_string());
    }
    Ok(Bson::DateTime(bson::DateTime::now()))
}

/// `$function`: a JavaScript function body called with arguments. mongod's
/// parse order (probed 9.0.9): the object check,
/// then `body`, then its constness and type, then `args`, then `lang` and
/// its value; the args ARRAY itself is required only at evaluation time.
fn eval_function(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err(format!(
            "$function requires an object as an argument, found: {}",
            type_name(arg)
        ));
    };
    let body = spec
        .get("body")
        .ok_or("The body function must be specified.")?;
    // mongod parses the body as an operand: a string starting with '$' is a
    // field path and not a constant (31432); anything else that parses as a
    // constant but is not a string or code fails the type check (31262).
    let body_src = match body {
        Bson::String(s) if s.starts_with('$') => {
            return Err("The body function must be a constant expression".to_string());
        }
        Bson::String(s) => s.clone(),
        Bson::JavaScriptCode(code) => code.clone(),
        Bson::JavaScriptCodeWithScope(code) => code.code.clone(),
        Bson::Document(d)
            if d.len() == 1 && d.iter().next().is_some_and(|(k, _)| k.starts_with('$')) =>
        {
            return Err("The body function must be a constant expression".to_string());
        }
        _ => {
            return Err("The body function must evaluate to type string or code".to_string());
        }
    };
    let args_expr = spec
        .get("args")
        .ok_or("The args field must be specified.")?;
    let lang = spec
        .get("lang")
        .ok_or("The lang field must be specified.")?;
    match lang {
        Bson::String(s) if s == "js" => {}
        _ => {
            return Err("Currently the only supported language specifier is 'js'.".to_string());
        }
    }
    // mongod evaluates the args operand per document and requires an array.
    let args_value = eval_expression_ctx(ctx, args_expr)?;
    let Bson::Array(items) = args_value else {
        return Err("The args field must be of type array".to_string());
    };
    crate::js::call_function(&body_src, &items)
}

// ---------------------------------------------------------------------------
// 8.x conversion / timestamp / hash operators
// ---------------------------------------------------------------------------

fn json_to_bson(v: serde_json::Value) -> Bson {
    match v {
        serde_json::Value::Null => Bson::Null,
        serde_json::Value::Bool(b) => Bson::Boolean(b),
        serde_json::Value::String(s) => Bson::String(s),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if i32::try_from(i).is_ok() {
                    Bson::Int32(i as i32)
                } else {
                    Bson::Int64(i)
                }
            } else if let Some(f) = n.as_f64() {
                Bson::Double(f)
            } else {
                Bson::Null
            }
        }
        serde_json::Value::Array(items) => {
            Bson::Array(items.into_iter().map(json_to_bson).collect())
        }
        serde_json::Value::Object(map) => {
            let mut d = Document::new();
            for (k, v) in map {
                d.insert(k, json_to_bson(v));
            }
            Bson::Document(d)
        }
    }
}

/// `$toArray` and `$toObject`: parse a JSON string into the requested type.
fn eval_to_json_type(ctx: &EvalContext<'_>, arg: &Bson, want_array: bool) -> Result<Bson, String> {
    let value = eval_expression_ctx(ctx, arg)?;
    let target = if want_array { "array" } else { "object" };
    let s = match value {
        Bson::Null => return Ok(Bson::Null),
        Bson::String(s) => s,
        other => {
            return Err(format!(
                "Unsupported conversion from {} to {target} in $convert with no onError value",
                bson_type_word(&other)
            ))
        }
    };
    let parsed: serde_json::Value =
        serde_json::from_str(&s).map_err(|_| "Input doesn't represent valid JSON".to_string())?;
    match (want_array, parsed) {
        (true, serde_json::Value::Array(items)) => {
            Ok(Bson::Array(items.into_iter().map(json_to_bson).collect()))
        }
        (false, serde_json::Value::Object(map)) => {
            let mut d = Document::new();
            for (k, v) in map {
                d.insert(k, json_to_bson(v));
            }
            Ok(Bson::Document(d))
        }
        (true, serde_json::Value::Object(_)) => {
            Err("Input doesn't match expected type 'array'".into())
        }
        (false, serde_json::Value::Array(_)) => {
            Err("Input doesn't match expected type 'object'".into())
        }
        _ => Err("Input doesn't represent valid JSON".into()),
    }
}

fn eval_to_uuid(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let value = eval_expression_ctx(ctx, arg)?;
    match value {
        Bson::Null => Ok(Bson::Null),
        Bson::Binary(b) if b.subtype == bson::spec::BinarySubtype::Uuid => Ok(Bson::Binary(b)),
        Bson::String(s) => {
            let compact: String = s.chars().filter(|c| *c != '-').collect();
            if compact.len() != 32 || !compact.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!(
                    "Failed to parse BinData '{s}' in $convert with no onError value: Invalid UUID string: {s}"
                ));
            }
            let mut bytes = Vec::with_capacity(16);
            for i in (0..32).step_by(2) {
                bytes.push(u8::from_str_radix(&compact[i..i + 2], 16).unwrap_or(0));
            }
            Ok(Bson::Binary(bson::Binary {
                subtype: bson::spec::BinarySubtype::Uuid,
                bytes,
            }))
        }
        other => Err(format!(
            "Unsupported conversion from {} to binData in $convert with no onError value",
            bson_type_word(&other)
        )),
    }
}

fn eval_timestamp_part(ctx: &EvalContext<'_>, arg: &Bson, seconds: bool) -> Result<Bson, String> {
    let value = eval_expression_ctx(ctx, arg)?;
    match value {
        Bson::Null => Ok(Bson::Null),
        Bson::Timestamp(ts) => Ok(Bson::Int64(if seconds {
            ts.time as i64
        } else {
            ts.increment as i64
        })),
        other => Err(format!(
            " Argument to {} must be a timestamp, but is {}",
            if seconds { "$tsSecond" } else { "$tsIncrement" },
            bson_type_word(&other)
        )),
    }
}

fn eval_create_object_id(_ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    match arg {
        Bson::Document(d) if d.is_empty() => Ok(Bson::ObjectId(bson::oid::ObjectId::new())),
        _ => Err("$createObjectId only accepts the empty object as argument. To convert a value to an ObjectId, use $toObjectId.".into()),
    }
}

fn eval_to_hashed_index_key(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let value = eval_expression_ctx(ctx, arg)?;
    Ok(Bson::Int64(crate::hashed::hash_value(&value)))
}

fn bson_value_desc(v: &Bson) -> String {
    match v {
        Bson::Int32(i) => format!("int with value {i}"),
        Bson::Int64(i) => format!("long with value {i}"),
        Bson::Double(d) => format!("double with value {d}"),
        Bson::String(s) => format!("string with value {s}"),
        Bson::Boolean(b) => format!("bool with value {b}"),
        Bson::Null => "null".into(),
        Bson::Document(d) => format!("object with value {}", bson_doc_debug(d)),
        Bson::Array(a) => format!("array with value {}", bson_array_debug(a)),
        other => format!("{} with value {other:?}", bson_type_word(other)),
    }
}

fn bson_doc_debug(d: &Document) -> String {
    let parts: Vec<String> = d
        .iter()
        .map(|(k, v)| format!("{k}: {}", bson_scalar_debug(v)))
        .collect();
    format!("{{{}}}", parts.join(", "))
}

fn bson_array_debug(a: &[Bson]) -> String {
    let parts: Vec<String> = a.iter().map(bson_scalar_debug).collect();
    format!("[{}]", parts.join(", "))
}

fn bson_scalar_debug(v: &Bson) -> String {
    match v {
        Bson::String(s) => s.clone(),
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        Bson::Double(d) => d.to_string(),
        Bson::Boolean(b) => b.to_string(),
        Bson::Null => "null".into(),
        Bson::Document(d) => bson_doc_debug(d),
        Bson::Array(a) => bson_array_debug(a),
        other => format!("{other:?}"),
    }
}

fn hex_upper(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{:02X}", b);
    }
    s
}

fn eval_hash(ctx: &EvalContext<'_>, arg: &Bson, hex: bool) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err(format!(
            "{} expects an object of named arguments but found: {}",
            if hex { "$hexHash" } else { "$hash" },
            bson_type_word(arg)
        ));
    };
    let name = if hex { "$hexHash" } else { "$hash" };
    for k in spec.keys() {
        if k != "input" && k != "algorithm" {
            return Err(format!("{name} found an unknown argument: {k}"));
        }
    }
    let Some(input_expr) = spec.get("input") else {
        return Err(format!("Missing 'input' parameter to {name}"));
    };
    let input = eval_expression_ctx(ctx, input_expr)?;
    if input == Bson::Null {
        return Ok(Bson::Null);
    }
    let bytes = match &input {
        Bson::String(s) => s.as_bytes().to_vec(),
        Bson::Binary(b) => b.bytes.clone(),
        other => {
            return Err(format!(
                "{name} requires that 'input' be a valid UTF-8 string or binData, found: {}",
                bson_value_desc(other)
            ))
        }
    };
    let algorithm = match spec.get("algorithm") {
        None => return Err(format!("Missing 'algorithm' parameter to {name}")),
        Some(Bson::String(s)) => s.clone(),
        Some(other) => bson_type_word(other).to_string(),
    };
    let digest: Vec<u8> = match algorithm.as_str() {
        "md5" => {
            use md5::Digest as _;
            md5::Md5::digest(&bytes).to_vec()
        }
        "sha256" => sha2::Sha256::digest(&bytes).to_vec(),
        "xxh64" => xxh64(&bytes, 0).to_be_bytes().to_vec(),
        other => {
            return Err(format!(
                "Currently, the only supported algorithms for $hash are 'md5', 'sha256' and 'xxh64', found: {other}"
            ))
        }
    };
    if hex {
        Ok(Bson::String(hex_upper(&digest)))
    } else {
        Ok(Bson::Binary(bson::Binary {
            subtype: bson::spec::BinarySubtype::Generic,
            bytes: digest,
        }))
    }
}

/// xxHash64 (seed 0), matching MongoDB's xxh64 algorithm.
fn xxh64(data: &[u8], seed: u64) -> u64 {
    const P1: u64 = 11_400_714_785_074_694_791;
    const P2: u64 = 14_029_467_366_897_019_727;
    const P3: u64 = 1_609_587_929_392_839_161;
    const P4: u64 = 9_650_029_242_287_828_579;
    const P5: u64 = 2_870_177_450_012_600_261;
    let mut h: u64 = seed.wrapping_add(P5);
    let mut i = 0usize;
    while i + 32 <= data.len() {
        let mut v1 = seed
            .wrapping_add(P1)
            .wrapping_add(P2)
            .wrapping_add(read_u64(&data[i..i + 8]));
        let mut v2 = seed
            .wrapping_add(P2)
            .wrapping_add(read_u64(&data[i + 8..i + 16]));
        let mut v3 = seed.wrapping_add(read_u64(&data[i + 16..i + 24]));
        let mut v4 = seed.wrapping_sub(read_u64(&data[i + 24..i + 32]));
        v1 = round(v1, v2);
        v2 = round(v2, v3);
        v3 = round(v3, v4);
        v4 = round(v4, v1);
        h = h
            .wrapping_add(v1.rotate_left(1))
            .wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12))
            .wrapping_add(v4.rotate_left(18));
        h = merge(h, v1);
        h = merge(h, v2);
        h = merge(h, v3);
        h = merge(h, v4);
        i += 32;
    }
    h = h.wrapping_add(data.len() as u64);
    while i + 8 <= data.len() {
        h ^= round(0, read_u64(&data[i..i + 8]));
        h = h.rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
        i += 8;
    }
    if i + 4 <= data.len() {
        h ^= (read_u32(&data[i..i + 4]) as u64).wrapping_mul(P1);
        h = h.rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
        i += 4;
    }
    while i < data.len() {
        h ^= (data[i] as u64).wrapping_mul(P5);
        h = h.rotate_left(11).wrapping_mul(P1);
        i += 1;
    }
    h ^= h >> 33;
    h = h.wrapping_mul(P2);
    h ^= h >> 29;
    h = h.wrapping_mul(P3);
    h ^= h >> 32;
    h
}

fn read_u64(b: &[u8]) -> u64 {
    u64::from_le_bytes(b[..8].try_into().unwrap())
}

fn read_u32(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}

fn round(acc: u64, input: u64) -> u64 {
    const P1: u64 = 11_400_714_785_074_694_791;
    const P2: u64 = 14_029_467_366_897_019_727;
    let mut acc = acc.wrapping_add(input.wrapping_mul(P2));
    acc = acc.rotate_left(31);
    acc.wrapping_mul(P1)
}

fn merge(acc: u64, val: u64) -> u64 {
    const P1: u64 = 11_400_714_785_074_694_791;
    const P4: u64 = 9_650_029_242_287_828_579;
    let mut acc = acc ^ round(0, val);
    acc = acc.wrapping_mul(P1).wrapping_add(P4);
    acc
}

/// `$meta`: the document's metadata. Only the text score is available: the
/// other metadata fields need internals kryptondb does not have.
fn eval_meta(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::String(field) = arg else {
        return Err("$meta requires a string field name".to_string());
    };
    match field.as_str() {
        // mongod fails loudly when the query has no text score to read
        // (probed 9.0.9: 40218 "query requires text score metadata, but it
        // is not available"), never a silent 0.
        "textScore" => ctx
            .current
            .get(crate::collection::TEXT_SCORE_FIELD)
            .cloned()
            .ok_or_else(|| {
                "query requires text score metadata, but it is not available".to_string()
            }),
        // An aggregation has no chosen index; mongod omits the field.
        "indexKey" => Ok(Bson::MinKey),
        // A find's sort key is injected into the source document before the
        // projection; an aggregation without a preceding sort cannot have
        // one (mongod's own error).
        "sortKey" => Err("cannot use sortKey $meta projection without a sort".into()),
        // mongod knows the field; the metadata is what it needs, and a
        // standalone has none (probed 9.0.9: 40218).
        "searchRootDocumentId" => Err(
            "query requires $search root document id metadata, but it is not available".to_string(),
        ),
        other => Err(format!("Unsupported $meta field: {other}")),
    }
}

/// Special forms: their argument is consumed raw so sub-expressions can be
/// evaluated lazily or with extra variable bindings.
fn apply_special(ctx: &EvalContext<'_>, op: &str, arg: &Bson) -> Result<Bson, String> {
    match op {
        "$similarityCosine" | "$similarityDotProduct" | "$similarityEuclidean" => {
            eval_vector_similarity(ctx, op, arg)
        }
        "$literal" => Ok(arg.clone()),
        "$currentDate" => eval_current_date(arg),
        "$sigmoid" => eval_sigmoid(ctx, arg),
        "$toArray" => eval_to_json_type(ctx, arg, true),
        "$toObject" => eval_to_json_type(ctx, arg, false),
        "$toUUID" => eval_to_uuid(ctx, arg),
        "$tsSecond" => eval_timestamp_part(ctx, arg, true),
        "$tsIncrement" => eval_timestamp_part(ctx, arg, false),
        "$createObjectId" => eval_create_object_id(ctx, arg),
        "$hash" => eval_hash(ctx, arg, false),
        "$hexHash" => eval_hash(ctx, arg, true),
        "$toHashedIndexKey" => eval_to_hashed_index_key(ctx, arg),
        "$meta" => eval_meta(ctx, arg),
        "$function" => eval_function(ctx, arg),
        "$cond" => eval_cond(ctx, arg),
        "$ifNull" => eval_if_null(ctx, arg),
        "$switch" => eval_switch(ctx, arg),
        "$let" => eval_let(ctx, arg),
        "$map" => eval_map(ctx, arg),
        "$filter" => eval_filter(ctx, arg),
        "$reduce" => eval_reduce(ctx, arg),
        "$zip" => eval_zip(ctx, arg),
        "$sortArray" => eval_sort_array(ctx, arg),
        "$firstN" | "$lastN" | "$maxN" | "$minN" => eval_n_elements(ctx, op, arg),
        "$getField" => eval_get_field(ctx, arg),
        "$setField" => eval_set_field(ctx, arg, true),
        "$unsetField" => eval_set_field(ctx, arg, false),
        "$convert" => eval_convert(ctx, arg),
        "$serializeEJSON" => eval_serialize_ejson(ctx, arg),
        "$deserializeEJSON" => eval_deserialize_ejson(ctx, arg),
        "$dateToString" => eval_date_to_string(ctx, arg),
        "$dateFromString" => eval_date_from_string(ctx, arg),
        "$dateAdd" => eval_date_shift(ctx, arg, 1),
        "$dateSubtract" => eval_date_shift(ctx, arg, -1),
        "$dateDiff" => eval_date_diff(ctx, arg),
        "$dateTrunc" => eval_date_trunc(ctx, arg),
        "$dateFromParts" => eval_date_from_parts(ctx, arg),
        "$dateToParts" => eval_date_to_parts(ctx, arg),
        "$replaceAll" => eval_replace_all(ctx, arg),
        "$replaceOne" => eval_replace_one(ctx, arg),
        "$indexOfBytes" => eval_index_of(ctx, arg, false),
        "$indexOfCP" => eval_index_of(ctx, arg, true),
        "$regexMatch" => eval_regex_match(ctx, arg, false),
        "$regexFind" => eval_regex_match(ctx, arg, true),
        "$regexFindAll" => eval_regex_find_all(ctx, arg),
        // $trim/$ltrim/$rtrim: {input, chars?}, mongod has no array form.
        "$trim" => eval_trim(ctx, arg, TrimSide::Both),
        "$ltrim" => eval_trim(ctx, arg, TrimSide::Left),
        "$rtrim" => eval_trim(ctx, arg, TrimSide::Right),
        "$slice" => eval_slice(ctx, arg),
        "$indexOfArray" => eval_index_of_array(ctx, arg),
        "$range" => eval_range(ctx, arg),
        "$rand" => Ok(Bson::Double(rand_unit())),
        "$arrayToObject" => {
            // The array IS the argument (mongod's single-arg array op).
            let input = eval_expression_ctx(ctx, arg)?;
            match input {
                Bson::Array(pairs) => array_to_object(pairs),
                Bson::Null => Ok(Bson::Null),
                _ => Err(format!(
                    "$arrayToObject requires an array input, found: {}",
                    bson_type_word(&input)
                )),
            }
        }
        // Date part extractors: {date: expr, timezone?} or a bare date expr.
        // All operate on the local wall clock under `timezone` (UTC default).
        "$year" | "$month" | "$dayOfMonth" | "$dayOfWeek" | "$dayOfYear" | "$week" | "$hour"
        | "$minute" | "$second" | "$millisecond" | "$isoWeek" | "$isoWeekYear"
        | "$isoDayOfWeek" => {
            let (date_val, tz) = match arg {
                Bson::Document(spec) if spec.contains_key("date") => {
                    let tz = optional_timezone(ctx, spec, op)?;
                    (eval_expression_ctx(ctx, spec.get("date").unwrap())?, tz)
                }
                Bson::Document(_) => (eval_expression_ctx(ctx, arg)?, None),
                other => (eval_expression_ctx(ctx, other)?, None),
            };
            let date = as_date(&date_val, op)?;
            let nd = local_parts(&date, tz.as_ref());
            match op {
                "$year" => Ok(Bson::Int32(nd.year())),
                "$month" => Ok(Bson::Int32(nd.month() as i32)),
                "$dayOfMonth" => Ok(Bson::Int32(nd.day() as i32)),
                "$dayOfWeek" => Ok(Bson::Int32(nd.weekday().num_days_from_sunday() as i32 + 1)),
                "$dayOfYear" => Ok(Bson::Int32(nd.ordinal() as i32)),
                "$week" => Ok(Bson::Int32(week_of_year(nd))),
                "$hour" => Ok(Bson::Int32(nd.hour() as i32)),
                "$minute" => Ok(Bson::Int32(nd.minute() as i32)),
                "$second" => Ok(Bson::Int32(nd.second() as i32)),
                "$millisecond" => Ok(Bson::Int32(nd.and_utc().timestamp_subsec_millis() as i32)),
                "$isoWeek" => Ok(Bson::Int32(nd.iso_week().week() as i32)),
                "$isoWeekYear" => Ok(Bson::Int32(nd.iso_week().year())),
                _ => Ok(Bson::Int32(nd.weekday().number_from_monday() as i32)),
            }
        }
        // $log(value, base), two evaluated arguments.
        "$log" => {
            let args = eval_args(ctx, arg)?;
            if args.len() != 2 {
                return Err(format!(
                    "$log takes exactly 2 argument(s), got {}",
                    args.len()
                ));
            }
            let (Some(a), Some(b)) = (as_f64(&args[0]), as_f64(&args[1])) else {
                return Err("$log requires numeric arguments".into());
            };
            if a <= 0.0 || b <= 0.0 || b == 1.0 {
                return Err("$log arguments must be positive, and base must not be 1".into());
            }
            Ok(Bson::Double(a.log(b)))
        }
        other => Err(format!("unknown operator: {other}")),
    }
}

/// The decimal128 operand view of any numeric BSON value: integers and
/// decimals are exact, and a double is quantized to 15 digits (the way a
/// double is read as a decimal).
fn dec_view(v: &Bson) -> crate::dec128::Dec128 {
    match v {
        Bson::Int32(i) => crate::dec128::view_of_int(*i as i64),
        Bson::Int64(i) => crate::dec128::view_of_int(*i),
        Bson::Double(d) => crate::dec128::double_view_15(*d),
        Bson::Decimal128(d) => dec_decode(d),
        _ => crate::dec128::view_of_int(0),
    }
}

/// The numeric ladder: Int < Long < Double < Decimal.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum NumKind {
    Int,
    Long,
    Double,
    Decimal,
}

fn num_kind(v: &Bson) -> Option<NumKind> {
    match v {
        Bson::Int32(_) => Some(NumKind::Int),
        Bson::Int64(_) => Some(NumKind::Long),
        Bson::Double(_) => Some(NumKind::Double),
        Bson::Decimal128(_) => Some(NumKind::Decimal),
        _ => None,
    }
}

/// An Int32 while the value still fits one, a Long otherwise.
fn create_int_or_long(v: i64) -> Bson {
    match i32::try_from(v) {
        Ok(i) => Bson::Int32(i),
        Err(_) => Bson::Int64(v),
    }
}

/// How a run of leading integer operands ended.
///
/// The run is the operands at the front of a list that are all integers;
/// they are added (or multiplied) exactly, for as long as they fit an
/// i64.
enum IntegerRun {
    /// The run covered every operand and its result fits an i64.
    Whole(i64),
    /// The run stopped at an operand that is not an integer; the result of
    /// the run is exact.
    Stopped {
        /// The exact result of the run.
        result: i64,
        /// Where the run stopped.
        at: usize,
    },
    /// The run stopped at an integer that does not fit an i64 any more;
    /// the result before it is exact.
    Overflowed {
        /// The exact result of the run before the operand that did not fit.
        result: i64,
        /// Where the run stopped.
        at: usize,
    },
}

/// The run of leading integer operands of a list, and its exact result.
///
/// The run stops at the first operand that is not an integer, or at the
/// first integer whose addition or multiplication does not fit an i64.
fn integer_run(args: &[Bson], product: bool) -> IntegerRun {
    let mut result: i64 = if product { 1 } else { 0 };
    for (at, a) in args.iter().enumerate() {
        let v = match a {
            Bson::Int32(i) => *i as i64,
            Bson::Int64(i) => *i,
            _ => {
                return IntegerRun::Stopped { result, at };
            }
        };
        let next = if product {
            result.checked_mul(v)
        } else {
            result.checked_add(v)
        };
        match next {
            Some(r) => result = r,
            None => {
                return IntegerRun::Overflowed { result, at };
            }
        }
    }
    IntegerRun::Whole(result)
}

/// The first decimal operand at or after `from`, if there is one.
fn decimal_at(args: &[Bson], from: usize) -> Option<usize> {
    args[from..]
        .iter()
        .position(|a| matches!(a, Bson::Decimal128(_)))
        .map(|at| at + from)
}

/// Did the list hold an int64 operand?
///
/// A list of integers that held an int64 answers an int64, and a list of
/// int32s answers an int32 while the result still fits one.
fn held_an_int64(args: &[Bson]) -> bool {
    args.iter().any(|a| matches!(a, Bson::Int64(_)))
}

/// The sum of `$add`'s operands, in the shape the operands call for.
///
/// The operands are read left to right and the sum changes shape only when
/// it has to:
///
/// * a run of integer operands is added exactly, for as long as it fits an
///   i64;
/// * the first operand that is not an integer, or the first integer that
///   does not fit an i64 any more, moves the sum into a shape that can
///   hold it -- a double for a floating-point operand, a decimal128 for a
///   decimal one;
/// * a sum that saw a decimal answers a decimal128, and a sum that stayed
///   an integer answers an int32 while it fits one and an int64
///   otherwise.
///
/// A decimal operand takes the sum over from the point it appears: the
/// sum it takes over is the exact one the integer run had reached, or the
/// floating-point sum when the run had already been given up on.
///
/// Probed 9.0.9: `$add [IntMax, IntMax, IntMax]` is the Long 6442450941,
/// `$add [LongMax, LongMax, LongMax]` is the double
/// 27670116110564327000. The rule a decimal operand follows shows in
/// `$add [1.5, D("1.5")]`: the sum is the decimal 3.0.
enum AddSum {
    /// The operands were all integers and their sum fits an i64.
    Integer {
        /// The exact sum.
        sum: i64,
        /// Whether an int64 operand was among them.
        wide: bool,
    },
    /// The sum is a floating-point one.
    Floating(f64),
    /// The sum is an exact decimal128.
    Decimal(crate::dec128::Dec128),
}

/// The sum of the operands of an `$add`.
fn add_sum(args: &[Bson]) -> AddSum {
    match integer_run(args, false) {
        // Every operand was an integer and the sum fits an i64.
        IntegerRun::Whole(sum) => AddSum::Integer {
            sum,
            wide: held_an_int64(args),
        },
        // The sum outgrew an i64: it becomes a floating-point one, and it
        // starts from the exact sum it had reached.
        IntegerRun::Overflowed { result, at } => {
            let mut total = result as f64 + as_f64(&args[at]).unwrap_or(0.0);
            match decimal_at(args, at + 1) {
                Some(k) => {
                    for a in &args[at + 1..k] {
                        total += as_f64(a).unwrap_or(0.0);
                    }
                    let mut exact = crate::dec128::double_view_15(total);
                    for a in &args[k..] {
                        exact = crate::dec128::dec_add(&exact, &dec_view(a));
                    }
                    AddSum::Decimal(exact)
                }
                None => {
                    for a in &args[at + 1..] {
                        total += as_f64(a).unwrap_or(0.0);
                    }
                    AddSum::Floating(total)
                }
            }
        }
        // The run stopped at an operand that is not an integer.
        IntegerRun::Stopped { result, at } => {
            if matches!(args[at], Bson::Decimal128(_)) {
                // A decimal takes the sum over at the exact value the
                // integer run had reached.
                let mut exact = crate::dec128::view_of_int(result);
                for a in &args[at..] {
                    exact = crate::dec128::dec_add(&exact, &dec_view(a));
                }
                AddSum::Decimal(exact)
            } else {
                let mut total = result as f64;
                match decimal_at(args, at + 1) {
                    Some(k) => {
                        for a in &args[at..k] {
                            total += as_f64(a).unwrap_or(0.0);
                        }
                        let mut exact = crate::dec128::double_view_15(total);
                        for a in &args[k..] {
                            exact = crate::dec128::dec_add(&exact, &dec_view(a));
                        }
                        AddSum::Decimal(exact)
                    }
                    None => {
                        for a in &args[at..] {
                            total += as_f64(a).unwrap_or(0.0);
                        }
                        AddSum::Floating(total)
                    }
                }
            }
        }
    }
}

/// The sum of the operands of an `$add`, as a value.
///
/// The operands are read left to right: a null operand makes the whole
/// expression null, a non-numeric one is a type error.
fn mongod_add_fold(args: &[Bson]) -> Result<Bson, String> {
    for a in args {
        if matches!(a, Bson::Null) {
            return Ok(Bson::Null);
        }
        if num_kind(a).is_none() {
            return Err(format!(
                "$add only supports numeric or date types, not {}",
                bson_type_word(a)
            ));
        }
    }

    Ok(match add_sum(args) {
        AddSum::Integer { sum, wide } => {
            if wide {
                Bson::Int64(sum)
            } else {
                create_int_or_long(sum)
            }
        }
        AddSum::Floating(total) => Bson::Double(total),
        AddSum::Decimal(exact) => crate::dec128::encode(&exact)
            .map(Bson::Decimal128)
            .ok_or_else(|| "decimal arithmetic overflowed".to_string())?,
    })
}

/// The product of `$multiply`'s operands, in the shape the operands call
/// for.
///
/// The operands are read left to right and the product changes shape only
/// when it has to:
///
/// * a run of integer operands is multiplied exactly, for as long as it
///   fits an i64;
/// * a decimal operand takes the product over: the operands before it are
///   the seed it starts from, and every operand from it on is multiplied
///   in as a decimal;
/// * a product that could not be held exactly -- because an operand was a
///   double, or because the exact product outgrew an i64 -- is a
///   floating-point one.
///
/// The floating-point product is the product of the operands taken from
/// the left, so it starts at one and takes every operand in turn.
///
/// Probed 9.0.9: `$multiply [LongMax, LongMax]` is the double
/// 8.507059173023462e+37 and `$multiply [IntMax, IntMax]` is the Long
/// 4611686014132420609.
enum MulProduct {
    /// The operands were all integers and their product fits an i64.
    Integer {
        /// The exact product.
        product: i64,
        /// Whether an int64 operand was among them.
        wide: bool,
    },
    /// The product is a floating-point one.
    Floating(f64),
    /// The product is an exact decimal128.
    Decimal(crate::dec128::Dec128),
}

/// The product of the operands of a `$multiply`.
fn mul_product(args: &[Bson]) -> MulProduct {
    // A decimal operand takes the product over: the operands before it are
    // the seed, and every operand from it on is multiplied in as a
    // decimal.
    if let Some(at) = decimal_at(args, 0) {
        let prefix = &args[..at];
        let mut product = match integer_run(prefix, true) {
            // The seed is the exact product of the operands before the
            // decimal, when they were all integers and it still fit.
            IntegerRun::Whole(exact) => crate::dec128::view_of_int(exact),
            // Otherwise the seed is the floating-point product of them.
            _ => crate::dec128::double_view_15(float_product(prefix)),
        };
        for a in &args[at..] {
            product = crate::dec128::dec_mul(&product, &dec_view(a));
        }
        return MulProduct::Decimal(product);
    }

    // Without a decimal, the product is exact while it fits an i64.
    match integer_run(args, true) {
        IntegerRun::Whole(product) => MulProduct::Integer {
            product,
            wide: held_an_int64(args),
        },
        _ => MulProduct::Floating(float_product(args)),
    }
}

/// The floating-point product of the operands, taken from the left.
fn float_product(args: &[Bson]) -> f64 {
    let mut product = 1.0f64;
    for a in args {
        product *= as_f64(a).unwrap_or(0.0);
    }
    product
}

/// The product of the operands of a `$multiply`, as a value.
///
/// The operands are read left to right: a null operand makes the whole
/// expression null, a non-numeric one is a type error.
fn mongod_mul_fold(args: &[Bson]) -> Result<Bson, String> {
    for a in args {
        if matches!(a, Bson::Null) {
            return Ok(Bson::Null);
        }
        if num_kind(a).is_none() {
            return Err(format!(
                "$multiply only supports numeric types, not {}",
                bson_type_word(a)
            ));
        }
    }

    Ok(match mul_product(args) {
        MulProduct::Integer { product, wide } => {
            if wide {
                Bson::Int64(product)
            } else {
                create_int_or_long(product)
            }
        }
        MulProduct::Floating(product) => Bson::Double(product),
        MulProduct::Decimal(product) => crate::dec128::encode(&product)
            .map(Bson::Decimal128)
            .ok_or_else(|| "decimal arithmetic overflowed".to_string())?,
    })
}

/// Is either operand a null? A null poisons an arithmetic expression: the
/// answer is null and the other operand is never looked at.
fn poisons(a: &Bson, b: &Bson) -> bool {
    matches!(a, Bson::Null) || matches!(b, Bson::Null)
}

/// The lane a pair of operands is computed in: the wider of the two, or
/// `None` when either of them is not a number at all.
fn wider_lane(a: &Bson, b: &Bson) -> Option<NumKind> {
    Some(num_kind(a)?.max(num_kind(b)?))
}

/// The integer a number stands for, in a lane already known to hold nothing
/// but integers.
fn integer_operand(v: &Bson) -> i64 {
    as_i64_exact(v).unwrap_or(0)
}

/// The double a number stands for, for the lanes that work in doubles.
fn double_operand(v: &Bson) -> f64 {
    as_f64(v).unwrap_or(0.0)
}

/// An exact decimal answer, or the refusal for a result that does not fit the
/// format.
fn decimal_answer(d: crate::dec128::Dec128) -> Result<Bson, String> {
    crate::dec128::encode(&d)
        .map(Bson::Decimal128)
        .ok_or_else(|| "decimal arithmetic overflowed".to_string())
}

/// The numeric `$subtract`.
///
/// A null operand poisons the expression. Otherwise the wider operand's type
/// decides how the difference is computed: a decimal difference is exact, a
/// pair of int32s answers an int32 while it fits one, a pair that holds an
/// int64 answers an int64 until the difference runs past an int64 (and then a
/// double), and every other pair answers a double.
fn mongod_subtract(a: &Bson, b: &Bson) -> Result<Bson, String> {
    if poisons(a, b) {
        return Ok(Bson::Null);
    }
    let Some(lane) = wider_lane(a, b) else {
        return Err(format!(
            "can't $subtract {} from {}",
            bson_type_word(b),
            bson_type_word(a)
        ));
    };
    match lane {
        NumKind::Decimal => decimal_answer(crate::dec128::dec_sub(&dec_view(a), &dec_view(b))),
        NumKind::Double => Ok(Bson::Double(double_operand(a) - double_operand(b))),
        NumKind::Long => Ok(match integer_operand(a).checked_sub(integer_operand(b)) {
            Some(difference) => Bson::Int64(difference),
            None => Bson::Double(double_operand(a) - double_operand(b)),
        }),
        NumKind::Int => Ok(create_int_or_long(integer_operand(a) - integer_operand(b))),
    }
}

/// The numeric `$divide`.
///
/// A division is a double whenever it is not a decimal one, even when it comes
/// out exact: `$divide [4, 2]` is the double `2.0`, not an integer. A decimal
/// operand makes the division exact instead, and a zero divisor is refused
/// (the caller's message, not IEEE's infinity).
fn mongod_divide(a: &Bson, b: &Bson) -> Result<Bson, String> {
    if poisons(a, b) {
        return Ok(Bson::Null);
    }
    let Some(lane) = wider_lane(a, b) else {
        return Err(format!(
            "$divide only supports numeric types, not {} and {}",
            bson_type_word(a),
            bson_type_word(b)
        ));
    };
    if lane == NumKind::Decimal {
        let divisor = dec_view(b);
        if divisor.is_zero() {
            return Err("can't $divide by zero".into());
        }
        return decimal_answer(crate::dec128::dec_div(&dec_view(a), &divisor));
    }
    let divisor = double_operand(b);
    if divisor == 0.0 {
        return Err("can't $divide by zero".into());
    }
    Ok(Bson::Double(double_operand(a) / divisor))
}

/// The numeric `$mod`: the remainder of a truncating division, with the sign
/// of the dividend.
///
/// A decimal operand makes it exact. Any double makes it a floating-point
/// remainder, even a double that holds a whole number: `$mod [7, 3.0]` is the
/// double `1.0`, not the int32 `1`. A pair of integers keeps its width — an
/// int64 operand answers an int64 — and the one overflowing pair, an int64
/// minimum modulo -1, answers zero.
fn mongod_mod(a: &Bson, b: &Bson) -> Result<Bson, String> {
    if poisons(a, b) {
        return Ok(Bson::Null);
    }
    let Some(lane) = wider_lane(a, b) else {
        return Err(format!(
            "$mod only supports numeric types, not {} and {}",
            bson_type_word(a),
            bson_type_word(b)
        ));
    };
    if lane == NumKind::Decimal {
        let divisor = dec_view(b);
        if divisor.is_zero() {
            return Err("can't $mod by zero".into());
        }
        return decimal_answer(crate::dec128::dec_mod(&dec_view(a), &divisor));
    }
    if lane == NumKind::Double {
        let divisor = double_operand(b);
        if divisor == 0.0 {
            return Err("can't $mod by zero".into());
        }
        return Ok(Bson::Double(double_operand(a) % divisor));
    }
    let (dividend, divisor) = (integer_operand(a), integer_operand(b));
    if divisor == 0 {
        return Err("can't $mod by zero".into());
    }
    // `i64::MIN % -1` overflows in Rust; the mathematical remainder is zero.
    let remainder = if divisor == -1 { 0 } else { dividend % divisor };
    Ok(if lane == NumKind::Long {
        Bson::Int64(remainder)
    } else {
        Bson::Int32(remainder as i32)
    })
}

/// Binary/fold arithmetic with the promotion and overflow rules measured on a
/// live server: the wider operand's lane decides, and `$add` and `$multiply`
/// read a whole list of operands rather than a pair.
pub fn arith_binop(a: &Bson, b: &Bson, op: ArithOp) -> Result<Bson, String> {
    match op {
        ArithOp::Sub => mongod_subtract(a, b),
        ArithOp::Div => mongod_divide(a, b),
        ArithOp::Mod => mongod_mod(a, b),
        // The list operators answer a two-element list the same way they
        // answer a longer one, so a pair goes through their fold.
        ArithOp::Add | ArithOp::Mul => arith_fold(&[a.clone(), b.clone()], op),
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

/// The numeric fold over a whole list: `$add`'s sum or `$multiply`'s product.
///
/// The two list operators are the only folds there are; a binary operator
/// asked for here is a caller's mistake, not an operand's.
pub fn arith_fold(args: &[Bson], op: ArithOp) -> Result<Bson, String> {
    let fold: fn(&[Bson]) -> Result<Bson, String> = match op {
        ArithOp::Add => mongod_add_fold,
        ArithOp::Mul => mongod_mul_fold,
        ArithOp::Sub | ArithOp::Div | ArithOp::Mod => {
            return Err("unsupported numeric fold".to_string())
        }
    };
    fold(args)
}

fn is_numeric_bson(v: &Bson) -> bool {
    matches!(
        v,
        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
    )
}

/// Split an operator's argument into a list of evaluated arguments.
///
/// An array argument is the argument list; anything else is a one-argument
/// list, because a single-argument operator takes its operand either way.
fn eval_args(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Vec<Bson>, String> {
    match arg {
        Bson::Array(items) => items
            .iter()
            .map(|item| eval_expression_ctx(ctx, item))
            .collect(),
        single => Ok(vec![eval_expression_ctx(ctx, single)?]),
    }
}

/// The arithmetic operators, over already evaluated arguments.
///
/// Shared with the compiled evaluator, so the two cannot drift.
pub(crate) fn apply_arith(op: &str, args: &[Bson]) -> Result<Bson, String> {
    match op {
        "$add" => add_answer(args),
        "$multiply" => arith_fold(args, ArithOp::Mul),
        "$subtract" => match date_subtract(&args[0], &args[1])? {
            Some(answer) => Ok(answer),
            None => arith_binop(&args[0], &args[1], ArithOp::Sub),
        },
        "$divide" => arith_binop(&args[0], &args[1], ArithOp::Div),
        "$mod" => arith_binop(&args[0], &args[1], ArithOp::Mod),
        _ => Err(format!("unknown arithmetic operator: {op}")),
    }
}

/// `$add`: one date at most, and otherwise the numeric sum.
fn add_answer(args: &[Bson]) -> Result<Bson, String> {
    if let Some(answer) = date_add(args)? {
        return Ok(answer);
    }
    // A null operand makes the whole expression null and a non-numeric one is
    // a type error, read left to right.
    for v in args {
        if matches!(v, Bson::Null) {
            return Ok(Bson::Null);
        }
        if !is_numeric_bson(v) {
            return Err(format!(
                "$add only supports numeric or date types, not {}",
                bson_type_word(v)
            ));
        }
    }
    mongod_add_fold(args)
}

/// `$add` over exactly one date: the date plus the milliseconds the other
/// operands stand for, as a date. Two dates in one `$add` are refused, and so
/// is a non-numeric operand beside the date.
fn date_add(args: &[Bson]) -> Result<Option<Bson>, String> {
    let mut dates = args.iter().filter(|a| matches!(a, Bson::DateTime(_)));
    let Some(date) = dates.next() else {
        return Ok(None);
    };
    if dates.next().is_some() {
        return Err("only one date allowed in an $add expression".into());
    }
    let mut millis = date
        .as_datetime()
        .map(|d| d.timestamp_millis())
        .unwrap_or(0);
    for a in args {
        if matches!(a, Bson::DateTime(_)) {
            continue;
        }
        let Some(v) = as_f64(a) else {
            return Err("expression requires numeric or date arguments".into());
        };
        millis += v as i64;
    }
    Ok(Some(Bson::DateTime(bson::DateTime::from_millis(millis))))
}

/// `$subtract` with a date on one side: two dates answer their distance in
/// milliseconds, a date and a number answer a date, and a date under a
/// non-date is refused.
fn date_subtract(a: &Bson, b: &Bson) -> Result<Option<Bson>, String> {
    match (a, b) {
        (Bson::DateTime(later), Bson::DateTime(earlier)) => Ok(Some(Bson::Int64(
            later.timestamp_millis() - earlier.timestamp_millis(),
        ))),
        (Bson::DateTime(date), number) => {
            let Some(shift) = as_f64(number) else {
                return Err("cant subtract a non-numeric value from a date".into());
            };
            Ok(Some(Bson::DateTime(bson::DateTime::from_millis(
                date.timestamp_millis() - shift as i64,
            ))))
        }
        (_, Bson::DateTime(_)) => Err("cant subtract a date from a non-date value".into()),
        _ => Ok(None),
    }
}
/// MongoDB truthiness: false, 0, null and missing are false; everything else
/// (including empty strings, arrays and documents) is true.
fn truthy(v: &Bson) -> bool {
    match v {
        Bson::Boolean(b) => *b,
        Bson::Null => false,
        Bson::Int32(i) => *i != 0,
        Bson::Int64(i) => *i != 0,
        Bson::Double(d) => *d != 0.0,
        _ => true,
    }
}
/// `$and`: every argument must be `true`.
///
/// Shared with the compiled evaluator, so the two cannot drift.
pub(crate) fn apply_and(args: &[Bson]) -> Result<Bson, String> {
    for a in args {
        match a {
            Bson::Boolean(b) => {
                if !b {
                    return Ok(Bson::Boolean(false));
                }
            }
            _ => return Err("$and requires boolean arguments".into()),
        }
    }
    Ok(Bson::Boolean(true))
}

/// `$or`: at least one argument must be `true`.
///
/// Shared with the compiled evaluator, so the two cannot drift.
pub(crate) fn apply_or(args: &[Bson]) -> Result<Bson, String> {
    for a in args {
        match a {
            Bson::Boolean(b) => {
                if *b {
                    return Ok(Bson::Boolean(true));
                }
            }
            _ => return Err("$or requires boolean arguments".into()),
        }
    }
    Ok(Bson::Boolean(false))
}

/// `$not`: the argument must be falsy.
///
/// Shared with the compiled evaluator, so the two cannot drift.
pub(crate) fn apply_not(args: &[Bson]) -> Result<Bson, String> {
    Ok(Bson::Boolean(!truthy(&args[0])))
}

fn as_array_args(args: &[Bson], op: &str) -> Result<Vec<Vec<Bson>>, String> {
    let mut out = Vec::with_capacity(args.len());
    for a in args {
        match a {
            Bson::Array(items) => out.push(items.clone()),
            Bson::Null => {}
            _ => {
                return Err(match op {
                    "$setDifference" => format!(
                    "both operands of $setDifference must be arrays. First argument is of type: {}",
                    bson_type_word(a)
                ),
                    "$setIsSubset" => format!(
                    "both operands of $setIsSubset must be arrays. First argument is of type: {}",
                    bson_type_word(a)
                ),
                    "$setEquals" => format!(
                        "All operands of $setEquals must be arrays. 1-th argument is of type: {}",
                        bson_type_word(a)
                    ),
                    "$setIntersection" => format!(
                    "All operands of $setIntersection must be arrays. One argument is of type: {}",
                    bson_type_word(a)
                ),
                    "$setUnion" => format!(
                        "All operands of $setUnion must be arrays. One argument is of type: {}",
                        bson_type_word(a)
                    ),
                    other => format!("{other} requires array arguments"),
                })
            }
        }
    }
    Ok(out)
}

fn sort_values(values: &mut [Bson]) {
    values.sort_by(cmp_values_total);
}

fn flatten_numeric_input(args: &[Bson]) -> Vec<Bson> {
    // $sum/$avg/$min/$max take either one array or several arguments; a null
    // argument is ignored either way.
    if args.len() == 1 {
        if let Bson::Array(items) = &args[0] {
            return items
                .iter()
                .filter(|v| !matches!(v, Bson::Null))
                .cloned()
                .collect();
        }
    }
    args.iter()
        .filter(|v| !matches!(v, Bson::Null))
        .cloned()
        .collect()
}

/// mongod's rounding operators.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RoundOp {
    /// `$round`: nearest, ties to even.
    Round,
    /// `$floor`: toward negative infinity.
    Floor,
    /// `$ceil`: toward positive infinity.
    Ceil,
    /// `$trunc`: toward zero.
    Trunc,
}

fn round_family_args(args: &[Bson], op: &str, mode: RoundOp) -> Result<Bson, String> {
    match args.len() {
        1 => round_family(&args[0], None, op, mode),
        2 => round_family(&args[0], Some(&args[1]), op, mode),
        n => Err(format!(
            "Expression {op} takes at least 1 arguments, and at most 2, but {n} were passed in."
        )),
    }
}

/// mongod's rounding family (probed 9.0.9). Ties go half-to-even, the result
/// keeps the argument's numeric type, and doubles and integers go through
/// exact decimal arithmetic, so `$round` of the double 0.35 at place 1 is
/// 0.3, not 0.4. The `place` argument spans [-20, 100) and is validated
/// before the value; `$floor`/`$ceil` take no place and yield Decimal NaN
/// where quantize is invalid, while `$round`/`$trunc` return the value
/// unchanged in that case and decimal Infinity flows through them.
fn round_family(
    arg: &Bson,
    place_arg: Option<&Bson>,
    op: &str,
    mode: RoundOp,
) -> Result<Bson, String> {
    let place = match place_arg {
        None => 0_i64,
        Some(Bson::Null) => return Ok(Bson::Null),
        Some(p) => {
            let integral = match p {
                Bson::Int32(_) | Bson::Int64(_) => true,
                Bson::Double(f) => f.is_finite() && f.fract() == 0.0,
                Bson::Decimal128(d) => {
                    let v = dec_decode(d).canonical();
                    !v.nan && !v.inf && v.exp >= 0
                }
                _ => {
                    return Err(format!(
                        "can't convert from BSON type {} to long",
                        bson_type_word(p)
                    ))
                }
            };
            if !integral {
                // mongod's message has a double space after "to" (probed).
                return Err(format!(
                    "precision argument to  {op} must be a integral value"
                ));
            }
            let place = match p {
                Bson::Int32(i) => *i as i64,
                Bson::Int64(i) => *i,
                Bson::Double(f) => *f as i64,
                Bson::Decimal128(d) => {
                    crate::dec128::dec_to_int_exact(&dec_decode(d).canonical()).unwrap_or(i64::MAX)
                }
                _ => unreachable!(),
            };
            if !(-20..=100).contains(&place) {
                return Err(format!(
                    "cannot apply {op} with precision value {place} value must be in [-20, 100]"
                ));
            }
            place
        }
    };
    match arg {
        Bson::Null => Ok(Bson::Null),
        // $floor/$ceil take no place argument and run plain f64 math:
        // floor of 1e300 is 1e300, and NaN/±Infinity flow through as
        // doubles (probed 9.0.9, mongod's decimal quantize NaNs only on
        // the Decimal128 path).
        Bson::Double(d) if matches!(mode, RoundOp::Floor | RoundOp::Ceil) => {
            Ok(Bson::Double(if matches!(mode, RoundOp::Floor) {
                d.floor()
            } else {
                d.ceil()
            }))
        }
        Bson::Double(d) => {
            // $round/$trunc go through the double's exact decimal expansion
            // (0.35, really 0.349999..., rounds to 0.3 at place 1, and
            // 0.45, really 0.4500000...0111, rounds to 0.5).
            let dv = crate::dec128::view_of_double(*d);
            let r = round_decimal_view(dv, place, mode)?;
            Ok(Bson::Double(crate::dec128::dec_to_f64(&r)))
        }
        Bson::Int32(_) if place == 0 => Ok(arg.clone()),
        Bson::Int64(_) if place == 0 => Ok(arg.clone()),
        Bson::Int32(i) => {
            let dv = crate::dec128::view_of_int(*i as i64);
            let r = round_decimal_view(dv, place, mode)?;
            match crate::dec128::dec_to_int_exact(&r) {
                Some(v) => Ok(Bson::Int32(v as i32)),
                None => Err(round_conversion_error(op, arg, place)),
            }
        }
        Bson::Int64(i) => {
            let dv = crate::dec128::view_of_int(*i);
            let r = round_decimal_view(dv, place, mode)?;
            match crate::dec128::dec_to_int_exact(&r) {
                Some(v) => Ok(Bson::Int64(v)),
                None => Err(round_conversion_error(op, arg, place)),
            }
        }
        Bson::Decimal128(d) => {
            let dv = dec_decode(d);
            let r = round_decimal_view(dv, place, mode)?;
            dec_encode(&r)
                .map(Bson::Decimal128)
                .ok_or_else(|| round_conversion_error(op, arg, place))
        }
        _ => Err(format!(
            "{op} only supports numeric types, not {}",
            bson_type_word(arg)
        )),
    }
}

/// The decimal result of one rounding operation. `RoundOp::Round`/`Trunc`
/// never fail on finite input (quantize falls back to the unchanged value,
/// padded to 34 digits); `Floor`/`Ceil` yield NaN where quantize is invalid.
fn round_decimal_view(
    d: crate::dec128::Dec128,
    place: i64,
    mode: RoundOp,
) -> Result<crate::dec128::Dec128, String> {
    use crate::dec128::{pad34, quantize, Dec128, QuantizeMode};
    if d.nan {
        return Ok(Dec128 {
            neg: false,
            nan: true,
            inf: false,
            coeff: 0,
            exp: 0,
        });
    }
    if d.inf {
        // Probed: round/trunc keep Infinity, floor/ceil yield NaN.
        return match mode {
            RoundOp::Round | RoundOp::Trunc => Ok(d),
            RoundOp::Floor | RoundOp::Ceil => Ok(Dec128 {
                neg: false,
                nan: true,
                inf: false,
                coeff: 0,
                exp: 0,
            }),
        };
    }
    let qmode = match mode {
        RoundOp::Round => QuantizeMode::HalfEven,
        RoundOp::Floor => QuantizeMode::Floor,
        RoundOp::Ceil => QuantizeMode::Ceiling,
        RoundOp::Trunc => QuantizeMode::Down,
    };
    match quantize(&d, -(place as i32), qmode) {
        Some(r) => Ok(r),
        None => match mode {
            RoundOp::Round | RoundOp::Trunc => Ok(pad34(&d)),
            RoundOp::Floor | RoundOp::Ceil => Ok(Dec128 {
                neg: false,
                nan: true,
                inf: false,
                coeff: 0,
                exp: 0,
            }),
        },
    }
}

/// mongod's 51080: the rounded value no longer fits the integer argument's
/// type, with the original arguments rendered (probed 9.0.9).
fn round_conversion_error(op: &str, arg: &Bson, place: i64) -> String {
    format!(
        "invalid conversion from Decimal128 result in {op} resulting from arguments: [{}, {}]",
        render_int_arg(arg),
        place
    )
}

fn render_int_arg(arg: &Bson) -> String {
    match arg {
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        other => format!("{other:?}"),
    }
}

fn numeric_math(arg: &Bson, op: &str, f: impl Fn(f64) -> f64) -> Result<Bson, String> {
    match as_f64(arg) {
        Some(v) => Ok(Bson::Double(f(v))),
        None => Err(format!(
            "{op} only supports numeric types, not {}",
            bson_type_word(arg)
        )),
    }
}

/// The BSON type name mongod uses in operator errors.
fn bson_type_word(v: &Bson) -> &'static str {
    match v {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::Binary(_) => "binData",
        Bson::ObjectId(_) => "objectId",
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        Bson::Null => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::Symbol(_) => "symbol",
        Bson::JavaScriptCode(_) => "javascript",
        Bson::JavaScriptCodeWithScope(_) => "javascriptWithScope",
        Bson::DbPointer(_) => "dbPointer",
        Bson::Undefined => "undefined",
        Bson::Timestamp(_) => "timestamp",
        Bson::Decimal128(_) => "decimal",
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::MinKey => "minKey",
        Bson::MaxKey => "maxKey",
    }
}

/// A closed argument domain for the trig operators.
enum Domain {
    Closed(f64, f64),
}

/// mongod's domain-error text: "cannot apply $asin to 2, value must be in
/// [-1,1]" / "… must be in [1,inf]" / "… must be in (-inf,inf)".
fn domain_text(lo: f64, hi: f64) -> String {
    let range = if lo.is_infinite() && lo.is_sign_negative() && hi.is_infinite() {
        "(-inf,inf)".to_string()
    } else if hi.is_infinite() {
        format!("[{},inf]", fmt_num(lo))
    } else {
        format!("[{},{}]", fmt_num(lo), fmt_num(hi))
    };
    range
}

/// mongod renders the offending value in the domain message.
fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// `$sigmoid`, mongod takes ONE argument: an array literal is the value
/// itself, so `{$sigmoid: [1,2]}` is a type error ("not array"), not an
/// arity error (probed).
fn eval_vector_similarity(ctx: &EvalContext<'_>, op: &str, arg: &Bson) -> Result<Bson, String> {
    let (raw_vectors, score) = if let Bson::Document(options) = arg {
        let Some(vectors) = options.get("vectors") else {
            return Err(format!("{op} requires 'vectors'"));
        };
        let score = match options.get("score") {
            None => false,
            Some(Bson::Boolean(value)) => *value,
            Some(_) => return Err(format!("{op} 'score' must be a boolean")),
        };
        (eval_expression_ctx(ctx, vectors)?, score)
    } else {
        (eval_expression_ctx(ctx, arg)?, false)
    };
    let Bson::Array(vectors) = raw_vectors else {
        return Err(format!("{op} requires an array of two vectors"));
    };
    if vectors.len() != 2 {
        return Err(format!("{op} requires exactly two vectors"));
    }
    if vectors.iter().any(|v| matches!(v, Bson::Null)) {
        return Ok(Bson::Null);
    }
    let to_nums = |v: &Bson| -> Result<Vec<f64>, String> {
        match v {
            Bson::Array(items) => items
                .iter()
                .map(|v| {
                    crate::document::as_f64(v)
                        .ok_or_else(|| format!("{op} arrays must contain only numbers"))
                })
                .collect(),
            Bson::Binary(binary) if binary.subtype == bson::spec::BinarySubtype::Vector => {
                match bson::binary::Vector::from_bytes(&binary.bytes).map_err(|e| e.to_string())? {
                    bson::binary::Vector::Int8(items) => {
                        Ok(items.into_iter().map(f64::from).collect())
                    }
                    bson::binary::Vector::Float32(items) => {
                        Ok(items.into_iter().map(f64::from).collect())
                    }
                    bson::binary::Vector::PackedBit(_) => {
                        let bytes = &binary.bytes;
                        let padding = bytes[1] as usize;
                        let bit_count = (bytes.len() - 2) * 8 - padding;
                        Ok((0..bit_count)
                            .map(|i| f64::from((bytes[2 + i / 8] >> (i % 8)) & 1))
                            .collect())
                    }
                }
            }
            _ => Err(format!(
                "{op} arguments must resolve to arrays or vector BinData"
            )),
        }
    };
    let a = to_nums(&vectors[0])?;
    let b = to_nums(&vectors[1])?;
    if a.len() != b.len() {
        return Err(format!("{op} vectors must have the same length"));
    }
    let dot: f64 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
    let result = match op {
        "$similarityCosine" => {
            let aa: f64 = a.iter().map(|x| x * x).sum();
            let bb: f64 = b.iter().map(|x| x * x).sum();
            if aa == 0.0 || bb == 0.0 {
                0.0
            } else {
                dot / (aa.sqrt() * bb.sqrt())
            }
        }
        "$similarityDotProduct" => dot,
        "$similarityEuclidean" => a
            .iter()
            .zip(&b)
            .map(|(x, y)| (x - y) * (x - y))
            .sum::<f64>()
            .sqrt(),
        _ => unreachable!(),
    };
    let normalized = if score {
        match op {
            "$similarityCosine" => (1.0 + result) / 2.0,
            "$similarityDotProduct" => (1.0 + result) / 2.0,
            "$similarityEuclidean" => 1.0 / (1.0 + result),
            _ => unreachable!(),
        }
    } else {
        result
    };
    Ok(Bson::Double(normalized))
}

fn eval_sigmoid(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let value = match arg {
        Bson::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(eval_expression_ctx(ctx, item)?);
            }
            Bson::Array(out)
        }
        other => eval_expression_ctx(ctx, other)?,
    };
    if matches!(value, Bson::Null) {
        return Ok(Bson::Null);
    }
    if !is_numeric_bson(&value) {
        return Err(format!(
            "$multiply only supports numeric types, not {}",
            bson_type_word(&value)
        ));
    }
    let v = as_f64(&value).ok_or_else(|| {
        format!(
            "$multiply only supports numeric types, not {}",
            bson_type_word(&value)
        )
    })?;
    if v.is_infinite() {
        return Ok(Bson::Double(if v.is_sign_negative() { 0.0 } else { 1.0 }));
    }
    Ok(numeric_result_type(&value, &value, sigmoid_f64(v)))
}

/// glibc's `atanh`: 0.5·log((1+x)/(1−x)). Rust's `f64::atanh` is a
/// separate implementation that lands 1 ulp away from glibc (and therefore
/// from mongod) for values like 0.5.
fn glibc_atanh(x: f64) -> f64 {
    0.5 * ((1.0 + x) / (1.0 - x)).ln()
}

/// `1 / (1 + e^-x)`, mongod's `$sigmoid`.
fn sigmoid_f64(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

/// The result type of a numeric operator: a decimal input yields a decimal
/// result (mongod computes in decimal precision), everything else a double.
fn numeric_result_type(a: &Bson, b: &Bson, v: f64) -> Bson {
    let decimal = matches!(a, Bson::Decimal128(_)) || matches!(b, Bson::Decimal128(_));
    if decimal {
        let view = crate::dec128::view_of_double(v);
        if let Some(enc) = crate::dec128::encode(&view) {
            return Bson::Decimal128(enc);
        }
    }
    Bson::Double(v)
}

/// The trigonometry family. mongod's rules (probed):
/// * null and missing → null;
/// * a non-numeric argument → "$sin only supports numeric types, not string";
/// * an out-of-domain argument → "cannot apply $asin to 2, value must be in
///   [-1,1]" (code 50989);
/// * a decimal argument yields a decimal result.
fn trig_unary(
    arg: &Bson,
    op: &str,
    f: impl Fn(f64) -> f64,
    domain: Option<Domain>,
) -> Result<Bson, String> {
    if matches!(arg, Bson::Null) {
        return Ok(Bson::Null);
    }
    if !is_numeric_bson(arg) {
        return Err(format!(
            "{op} only supports numeric types, not {}",
            bson_type_word(arg)
        ));
    }
    let v = as_f64(arg).ok_or_else(|| {
        format!(
            "{op} only supports numeric types, not {}",
            bson_type_word(arg)
        )
    })?;
    if v.is_infinite() {
        // mongod rejects ±Infinity for the bounded-range operators.
        return Err(format!(
            "cannot apply {op} to {}, value must be in (-inf,inf)",
            if v.is_sign_negative() {
                "-Infinity"
            } else {
                "Infinity"
            }
        ));
    }
    if let Some(Domain::Closed(lo, hi)) = domain {
        if v < lo || v > hi {
            return Err(format!(
                "cannot apply {op} to {}, value must be in {}",
                fmt_num(v),
                domain_text(lo, hi)
            ));
        }
    }
    let r = f(v);
    if r.is_nan() {
        // mongod: an infinite result of a bounded operator is null.
        return Ok(Bson::Null);
    }
    if r.is_infinite() {
        // Overflow to ±Infinity (e.g. sinh(1000)) → null (probed).
        return Ok(Bson::Null);
    }
    Ok(numeric_result_type(arg, arg, r))
}

fn bitwise_fold(args: &[Bson], f: impl Fn(i64, i64) -> i64, op: &str) -> Result<Bson, String> {
    let mut acc: Option<i64> = None;
    let mut all_int32 = true;
    for a in args {
        let Some(i) = as_i64_exact(a) else {
            return Err(format!("{op} only supports int and long operands."));
        };
        if !matches!(a, Bson::Int32(_)) {
            all_int32 = false;
        }
        acc = Some(match acc {
            None => i,
            Some(prev) => f(prev, i),
        });
    }
    match acc {
        Some(v) if all_int32 && v >= i32::MIN as i64 && v <= i32::MAX as i64 => {
            Ok(Bson::Int32(v as i32))
        }
        Some(v) => Ok(Bson::Int64(v)),
        None => Err("bitwise operators require at least one argument".into()),
    }
}

/// Convert an integer-ish value to i64, erroring when it does not fit.
fn to_integer(arg: &Bson, op: &str) -> Result<i64, String> {
    let value = match arg {
        Bson::Boolean(b) => {
            if *b {
                1
            } else {
                0
            }
        }
        Bson::DateTime(d) => d.timestamp_millis(),
        // mongod converts canonical numeric strings.
        Bson::String(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| {
                format!(
                    "Failed to parse number '{s}' in $convert with no onError value: Did not consume whole string."
                )
            })?,
        Bson::Decimal128(d) => {
            // mongod truncates toward zero when converting decimal → int.
            let view = dec_decode(d);
            if view.nan || view.inf {
                return Err(format!("{op} could not convert decimal to integer"));
            }
            let f = crate::dec128::dec_to_f64(&view);
            if !f.is_finite() || f.abs() >= 9.3e18 {
                return Err(format!("{op} value is out of range"));
            }
            f.trunc() as i64
        }
        other => match as_i64_exact(other) {
            Some(i) => i,
            None => match as_f64(other) {
                Some(f) => {
                    if !f.is_finite() || f < i64::MIN as f64 || f >= i64::MAX as f64 {
                        return Err(format!("{op} value is out of range"));
                    }
                    f.trunc() as i64
                }
                None => return Err(format!("{op} requires a numeric or boolean argument")),
            },
        },
    };
    Ok(value)
}

fn substr(s: &str, start: i64, len: i64, op: &str) -> String {
    if start < 0 || len < 0 {
        return String::new();
    }
    if op == "$substrCP" {
        return s.chars().skip(start as usize).take(len as usize).collect();
    }
    // Byte-based: mongod operates on UTF-8 bytes and may split multibyte
    // sequences; take bytes then lossy-render so nothing panics.
    let bytes = s.as_bytes();
    let start = (start as usize).min(bytes.len());
    let end = (start + len as usize).min(bytes.len());
    String::from_utf8_lossy(&bytes[start..end]).into_owned()
}

/// Deterministic-enough unit random for `$rand` (mongod's is nondeterministic).
fn rand_unit() -> f64 {
    static STATE: AtomicU64 = AtomicU64::new(0);
    let mut s = STATE.fetch_add(1, Ordering::Relaxed);
    s ^= SystemNanos::get().wrapping_mul(0x9E37_79B9_7F4A_7C15);
    s ^= s >> 33;
    s = s.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    s ^= s >> 33;
    // 53 random mantissa bits in [0, 1).
    ((s >> 11) as f64) / (1u64 << 53) as f64
}

struct SystemNanos;

impl SystemNanos {
    fn get() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64 ^ d.as_secs())
            .unwrap_or(0)
    }
}

// ---------------------------------------------------------------------------
// Special-form implementations
// ---------------------------------------------------------------------------

/// `$cond` accepts both the array form `[if, then, else]` and the document
/// form `{if: ..., then: ..., else: ...}`.
fn eval_cond(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let (if_expr, then_expr, else_expr) = match arg {
        Bson::Array(items) if items.len() == 3 => (&items[0], &items[1], &items[2]),
        Bson::Document(d) => {
            let (Some(i), Some(t), Some(e)) = (d.get("if"), d.get("then"), d.get("else")) else {
                return Err("$cond requires if, then and else".into());
            };
            (i, t, e)
        }
        _ => return Err("$cond requires three arguments".into()),
    };
    let cond = eval_expression_ctx(ctx, if_expr)?;
    if truthy(&cond) {
        eval_expression_ctx(ctx, then_expr)
    } else {
        eval_expression_ctx(ctx, else_expr)
    }
}

/// `$ifNull` returns its first non-null argument, or the last expression.
fn eval_if_null(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Array(items) = arg else {
        return Err("$ifNull requires an array of arguments".into());
    };
    if items.len() < 2 {
        return Err("$ifNull requires at least two arguments".into());
    }
    for item in &items[..items.len() - 1] {
        let value = eval_expression_ctx(ctx, item)?;
        // `$$REMOVE` resolves to the `MinKey` marker, which is mongod's
        // MISSING; `$ifNull` treats missing as nullish (probed 9.0.9:
        // `{$ifNull:["$$REMOVE","dflt"]}` is `"dflt"`). A missing field path
        // already arrives here as `null`.
        if value != Bson::Null && value != Bson::MinKey {
            return Ok(value);
        }
    }
    eval_expression_ctx(ctx, items.last().unwrap())
}

/// `$switch` evaluates `branches` in order and falls back to `default`.
fn eval_switch(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$switch requires a document argument".into());
    };
    let branches = match spec.get("branches") {
        Some(Bson::Array(items)) => items.clone(),
        _ => return Err("$switch requires a branches array".into()),
    };
    for branch in &branches {
        let Bson::Document(b) = branch else {
            return Err("$switch branches must be documents".into());
        };
        let (Some(case), Some(then)) = (b.get("case"), b.get("then")) else {
            return Err("$switch branches require case and then".into());
        };
        let cond = eval_expression_ctx(ctx, case)?;
        if truthy(&cond) {
            return eval_expression_ctx(ctx, then);
        }
    }
    match spec.get("default") {
        Some(d) => eval_expression_ctx(ctx, d),
        None => Err(
            "$switch could not find a matching branch for an input, and no default was specified."
                .into(),
        ),
    }
}

/// `$let: {vars: {name: expr}, in: expr}`.
fn eval_let(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$let requires a document argument".into());
    };
    let vars = match spec.get("vars") {
        Some(Bson::Document(d)) => d.clone(),
        None => Document::new(),
        _ => return Err("$let vars must be a document".into()),
    };
    let Some(body) = spec.get("in") else {
        return Err("$let requires an 'in' expression".into());
    };
    // Evaluate the bindings in the outer scope first.
    let mut bound = Document::new();
    if let Some(outer) = &ctx.vars {
        for (k, v) in outer.iter() {
            bound.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in &vars {
        bound.insert(k.clone(), eval_expression_ctx(ctx, v)?);
    }
    let child = EvalContext {
        root: ctx.root,
        current: ctx.current,
        vars: Some(Rc::new(bound)),
        now: ctx.now,
    };
    eval_expression_ctx(&child, body)
}

/// Shared shape for `$map` and `$filter`: `{input, as?, in|cond}`.
fn array_input(
    ctx: &EvalContext<'_>,
    spec: &Document,
    op: &str,
) -> Result<(Vec<Bson>, String, Option<String>, Bson), String> {
    let input = match spec.get("input") {
        Some(v) => eval_expression_ctx(ctx, v)?,
        None => return Err(format!("{op} requires an input array")),
    };
    let items = match input {
        Bson::Array(items) => items,
        Bson::Null => Vec::new(),
        _ => return Err(format!("{op} input must resolve to an array")),
    };
    let as_name = match spec.get("as") {
        Some(Bson::String(s)) => s.clone(),
        None => "this".to_string(),
        _ => return Err(format!("{op} 'as' must be a string")),
    };
    // 8.3: `arrayIndexAs` names a variable bound to the element index; when
    // absent, the built-in `$$IDX` still carries it.
    let index_name = match spec.get("arrayIndexAs") {
        None => None,
        Some(Bson::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(_) => return Err("empty variable names are not allowed".into()),
    };
    let body = match op {
        "$map" => spec.get("in"),
        _ => spec.get("cond"),
    }
    .cloned()
    .ok_or_else(|| {
        format!(
            "{op} requires '{}'",
            if op == "$map" { "in" } else { "cond" }
        )
    })?;
    Ok((items, as_name, index_name, body))
}

/// `$map: {input, as, in}`.
fn eval_map(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$map requires a document argument".into());
    };
    let (items, as_name, index_name, body) = array_input(ctx, spec, "$map")?;
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.into_iter().enumerate() {
        let mut child = ctx
            .with_var(&as_name, item)
            .with_var("IDX", Bson::Int32(i as i32));
        if let Some(name) = &index_name {
            child = child.with_var(name, Bson::Int32(i as i32));
        }
        out.push(eval_expression_ctx(&child, &body)?);
    }
    Ok(Bson::Array(strip_min_key(out)))
}

/// `$filter: {input, cond, as, limit?}`.
fn eval_filter(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$filter requires a document argument".into());
    };
    let (items, as_name, index_name, body) = array_input(ctx, spec, "$filter")?;
    let limit = match spec.get("limit") {
        None => None,
        Some(v) => match as_i64_exact(&eval_expression_ctx(ctx, v)?) {
            Some(n) if n >= 0 => Some(n as usize),
            _ => return Err("$filter limit must be a non-negative integer".into()),
        },
    };
    let mut out = Vec::new();
    for (i, item) in items.into_iter().enumerate() {
        let mut child = ctx
            .with_var(&as_name, item.clone())
            .with_var("IDX", Bson::Int32(i as i32));
        if let Some(name) = &index_name {
            child = child.with_var(name, Bson::Int32(i as i32));
        }
        let keep = eval_expression_ctx(&child, &body)?;
        if truthy(&keep) {
            out.push(item);
            if let Some(l) = limit {
                if out.len() >= l {
                    break;
                }
            }
        }
    }
    Ok(Bson::Array(out))
}

/// `$reduce: {input, initialValue, in}`, `$$value` accumulates, `$$this` is
/// the element.
fn eval_reduce(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$reduce requires a document argument".into());
    };
    let (Some(init_expr), Some(body)) = (spec.get("initialValue"), spec.get("in")) else {
        return Err("$reduce requires initialValue and in".into());
    };
    let index_name = match spec.get("arrayIndexAs") {
        None => None,
        Some(Bson::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(_) => return Err("empty variable names are not allowed".into()),
    };
    let input = match spec.get("input") {
        Some(v) => eval_expression_ctx(ctx, v)?,
        None => return Err("$reduce requires an input array".into()),
    };
    let items = match input {
        Bson::Array(items) => items,
        Bson::Null => Vec::new(),
        _ => return Err("$reduce input must resolve to an array".into()),
    };
    let mut value = eval_expression_ctx(ctx, init_expr)?;
    for (i, item) in items.into_iter().enumerate() {
        let mut merged = Document::new();
        if let Some(vars) = &ctx.vars {
            for (k, v) in vars.iter() {
                merged.insert(k.clone(), v.clone());
            }
        }
        merged.insert("value", value);
        merged.insert("this", item.clone());
        merged.insert("IDX", Bson::Int32(i as i32));
        if let Some(name) = &index_name {
            merged.insert(name.clone(), Bson::Int32(i as i32));
        }
        let child = EvalContext {
            root: ctx.root,
            current: ctx.current,
            vars: Some(Rc::new(merged)),
            now: ctx.now,
        };
        value = eval_expression_ctx(&child, body)?;
        if value == Bson::MinKey {
            value = Bson::Null;
        }
    }
    Ok(value)
}

/// `$zip: {inputs: [...], useLongestLength?, defaults?}`.
fn eval_zip(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$zip requires a document argument".into());
    };
    let inputs = match spec.get("inputs") {
        Some(v) => eval_expression_ctx(ctx, v)?,
        None => return Err("$zip requires inputs".into()),
    };
    let Bson::Array(arrays) = inputs else {
        return Err("$zip inputs must be an array of arrays".into());
    };
    let mut arrays: Vec<Vec<Bson>> = arrays
        .into_iter()
        .map(|a| match a {
            Bson::Array(items) => Ok(items),
            Bson::Null => Ok(Vec::new()),
            _ => Err("$zip inputs must be an array of arrays".to_string()),
        })
        .collect::<Result<Vec<_>, String>>()?;
    let use_longest = matches!(spec.get("useLongestLength"), Some(Bson::Boolean(true)));
    let defaults = match spec.get("defaults") {
        Some(v) => match eval_expression_ctx(ctx, v)? {
            Bson::Array(items) => Some(items),
            _ => return Err("$zip defaults must be an array".into()),
        },
        None => None,
    };
    if defaults.is_some() && !use_longest {
        return Err("$zip defaults requires useLongestLength".into());
    }
    let len = if use_longest {
        arrays.iter().map(|a| a.len()).max().unwrap_or(0)
    } else {
        arrays.iter().map(|a| a.len()).min().unwrap_or(0)
    };
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let mut row = Vec::with_capacity(arrays.len());
        for (idx, a) in arrays.iter_mut().enumerate() {
            let value = a.get(i).cloned().or_else(|| {
                defaults
                    .as_ref()
                    .and_then(|d| d.get(idx).cloned())
                    .or_else(|| if use_longest { Some(Bson::Null) } else { None })
            });
            match value {
                Some(v) => row.push(v),
                None => return Ok(Bson::Array(Vec::new())),
            }
        }
        out.push(Bson::Array(row));
    }
    Ok(Bson::Array(out))
}

/// `$sortArray: {input, sortBy}`, sortBy is `{field: 1|-1}` or `1|-1`.
fn eval_sort_array(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$sortArray requires a document argument".into());
    };
    let input = match spec.get("input") {
        Some(v) => eval_expression_ctx(ctx, v)?,
        None => return Err("$sortArray requires input".into()),
    };
    let items = match input {
        Bson::Array(items) => items,
        _ => return Err("$sortArray input must resolve to an array".into()),
    };
    let sort_by = spec.get("sortBy").cloned().unwrap_or(Bson::Int32(1));
    let mut out = items;
    match &sort_by {
        Bson::Int32(dir) => sort_array_by_dir(&mut out, *dir >= 0),
        Bson::Int64(dir) => sort_array_by_dir(&mut out, *dir >= 0),
        Bson::Document(pattern) => {
            let mut fields: Vec<(&String, bool)> = pattern
                .iter()
                .map(|(k, v)| (k, !is_ascending_sort(v)))
                .collect();
            fields.reverse();
            out.sort_by(|a, b| {
                for (field, desc) in &fields {
                    let av = get_by_field(a, field);
                    let bv = get_by_field(b, field);
                    let ord = cmp_values_total(&av, &bv);
                    if ord.is_ne() {
                        return if *desc { ord.reverse() } else { ord };
                    }
                }
                std::cmp::Ordering::Equal
            });
        }
        _ => return Err("$sortArray sortBy must be a document or 1/-1".into()),
    }
    Ok(Bson::Array(out))
}

fn sort_array_by_dir(items: &mut [Bson], ascending: bool) {
    if ascending {
        items.sort_by(cmp_values_total);
    } else {
        items.sort_by(|a, b| cmp_values_total(b, a));
    }
}

fn is_ascending_sort(v: &Bson) -> bool {
    match v {
        Bson::Int32(i) => *i >= 0,
        Bson::Int64(i) => *i >= 0,
        Bson::Double(d) => *d >= 0.0,
        _ => true,
    }
}

fn get_by_field(v: &Bson, field: &str) -> Bson {
    match v {
        Bson::Document(d) => d.get(field).cloned().unwrap_or(Bson::Null),
        _ => Bson::Null,
    }
}

/// `$firstN`/`$lastN`/`$maxN`/`$minN: {input, n}`.
fn eval_n_elements(ctx: &EvalContext<'_>, op: &str, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err(format!("{op} requires a document argument"));
    };
    let (Some(input_expr), Some(n_expr)) = (spec.get("input"), spec.get("n")) else {
        return Err(format!("{op} requires input and n"));
    };
    let input = eval_expression_ctx(ctx, input_expr)?;
    let n = as_i64_exact(&eval_expression_ctx(ctx, n_expr)?)
        .filter(|n| *n >= 0)
        .ok_or_else(|| format!("{op} n must be a non-negative integer"))? as usize;
    let mut items = match input {
        Bson::Array(items) => items,
        Bson::Null => return Ok(Bson::Array(Vec::new())),
        _ => return Err(format!("{op} input must resolve to an array")),
    };
    if op == "$maxN" || op == "$minN" {
        items.sort_by(cmp_values_total);
        if op == "$maxN" {
            items.reverse();
        }
        items.truncate(n);
        return Ok(Bson::Array(items));
    }
    // $firstN/$lastN preserve the array's order.
    if op == "$lastN" {
        let skip = items.len().saturating_sub(n);
        return Ok(Bson::Array(items.into_iter().skip(skip).collect()));
    }
    items.truncate(n);
    Ok(Bson::Array(items))
}

/// `$getField: {field, input?}`, `field` may be a string expression or
/// `{k: expr}` (in a `$groupBy` context).
fn eval_get_field(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let (field, input) = match arg {
        // $getField: "fieldName" (input defaults to $$CURRENT)
        Bson::String(s) => (s.clone(), Bson::Document(ctx.current.clone())),
        Bson::Document(spec) => {
            let field = match spec.get("field") {
                Some(v) => eval_expression_ctx(ctx, v)?,
                None => return Err("$getField requires a field".into()),
            };
            let input = match spec.get("input") {
                Some(v) => eval_expression_ctx(ctx, v)?,
                None => Bson::Document(ctx.current.clone()),
            };
            (value_to_string(&field), input)
        }
        _ => return Err("$getField requires a string or document argument".into()),
    };
    match input {
        Bson::Document(d) => Ok(d.get(field).cloned().unwrap_or(Bson::Null)),
        Bson::Null => Ok(Bson::Null),
        _ => Err("$getField input must be an object".into()),
    }
}

/// `$setField: {field, input, value?}` / `$unsetField: {field, input}`.
/// `value` is None for `$unsetField` (field removal).
fn eval_set_field(ctx: &EvalContext<'_>, arg: &Bson, set: bool) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$setField requires a document argument".into());
    };
    let field = match spec.get("field") {
        Some(Bson::String(s)) => s.clone(),
        Some(v) => value_to_string(&eval_expression_ctx(ctx, v)?),
        None => return Err("$setField requires a field".into()),
    };
    let input = match spec.get("input") {
        Some(v) => eval_expression_ctx(ctx, v)?,
        None => return Err("$setField requires input".into()),
    };
    let mut doc = match input {
        Bson::Document(d) => d,
        Bson::Null => Document::new(),
        _ => return Err("$setField input must be an object".into()),
    };
    if set {
        let Some(value_expr) = spec.get("value") else {
            return Err("$setField requires a value".into());
        };
        let value = eval_expression_ctx(ctx, value_expr)?;
        if value == Bson::MinKey {
            doc.remove(&field);
        } else {
            doc.insert(field, value);
        }
    } else {
        doc.remove(&field);
    }
    Ok(Bson::Document(doc))
}

/// `$convert: {input, to, onError?, onNull?}`.
fn eval_convert(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$convert requires a document argument".into());
    };
    let Some(input_expr) = spec.get("input") else {
        return Err("$convert requires input".into());
    };
    let Some(to_expr) = spec.get("to") else {
        return Err("$convert requires to".into());
    };
    let input = eval_expression_ctx(ctx, input_expr)?;
    let to = eval_expression_ctx(ctx, to_expr)?;
    let type_name = match &to {
        Bson::String(s) => s.clone(),
        Bson::Int32(code) => type_code_to_name(*code).to_string(),
        Bson::Int64(code) => type_code_to_name(*code as i32).to_string(),
        _ => return Err("$convert 'to' must be a string or numeric type code".into()),
    };
    if input == Bson::Null {
        return match spec.get("onNull") {
            Some(on_null) => eval_expression_ctx(ctx, on_null),
            None => Ok(Bson::Null),
        };
    }
    // 8.3 `base`: string<->integer conversion in radix 2, 8, 10 or 16.
    let base = match spec.get("base") {
        None => None,
        Some(expr) => {
            let v = eval_expression_ctx(ctx, expr)?;
            let n = match &v {
                Bson::Int32(n) => *n as i64,
                Bson::Int64(n) => *n,
                _ => return Err("In $convert, 'base' argument is not an integer".into()),
            };
            if !matches!(n, 2 | 8 | 10 | 16) {
                return Err("In $convert, 'base' argument is not a valid base".into());
            }
            Some(n as u32)
        }
    };
    match convert_value_with_base(&input, &type_name, base) {
        Ok(v) => Ok(v),
        Err(e) => match spec.get("onError") {
            Some(on_error) => eval_expression_ctx(ctx, on_error),
            None => Err(e),
        },
    }
}

fn type_code_to_name(code: i32) -> &'static str {
    match code {
        1 => "double",
        2 => "string",
        3 => "object",
        4 => "array",
        5 => "binData",
        7 => "objectId",
        8 => "bool",
        9 => "date",
        10 => "null",
        12 => "string", // regex stays a regex string
        16 => "int",
        18 => "long",
        19 => "decimal",
        _ => "missing",
    }
}

/// Parse an integer in `base`, allowing a leading sign.
fn parse_radix(s: &str, base: u32) -> Option<i64> {
    let (neg, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    if digits.is_empty() {
        return None;
    }
    let n = i64::from_str_radix(digits, base).ok()?;
    Some(if neg { -n } else { n })
}

/// Format an integer in `base` (mongod uppercases digits above 9).
fn format_radix(n: i64, base: u32) -> String {
    let digits = match base {
        16 => format!("{:X}", n.unsigned_abs()),
        8 => format!("{:o}", n.unsigned_abs()),
        2 => format!("{:b}", n.unsigned_abs()),
        _ => n.unsigned_abs().to_string(),
    };
    if n < 0 {
        format!("-{digits}")
    } else {
        digits
    }
}

fn convert_value_with_base(v: &Bson, to: &str, base: Option<u32>) -> Result<Bson, String> {
    if let Some(base) = base {
        match (v, to) {
            (Bson::String(s), "int" | "long" | "double" | "decimal") => {
                let n = parse_radix(s, base)
                    .ok_or_else(|| "could not convert string to number".to_string())?;
                return match to {
                    "int" => i32::try_from(n)
                        .map(Bson::Int32)
                        .map_err(|_| "conversion to int is out of range".to_string()),
                    "long" => Ok(Bson::Int64(n)),
                    "double" => Ok(Bson::Double(n as f64)),
                    _ => decimal_from_convert(&Bson::Int64(n)),
                };
            }
            (Bson::Int32(n), "string") => return Ok(Bson::String(format_radix(*n as i64, base))),
            (Bson::Int64(n), "string") => return Ok(Bson::String(format_radix(*n, base))),
            (Bson::Double(d), "string") => {
                if d.fract() != 0.0 || d.abs() > i64::MAX as f64 {
                    return Err(
                        "Base conversion is not supported for non-integers in $convert".into(),
                    );
                }
                return Ok(Bson::String(format_radix(*d as i64, base)));
            }
            _ => {}
        }
    }
    match to {
        "double" => match as_f64(v) {
            Some(f) => Ok(Bson::Double(f)),
            None => match v {
                Bson::Boolean(b) => Ok(Bson::Double(if *b { 1.0 } else { 0.0 })),
                Bson::String(s) => s
                    .parse::<f64>()
                    .map(Bson::Double)
                    .map_err(|_| "could not convert string to double".into()),
                Bson::DateTime(d) => Ok(Bson::Double(d.timestamp_millis() as f64)),
                _ => Err("unsupported conversion to double".into()),
            },
        },
        "int" => to_integer(v, "$convert").and_then(|i| {
            i32::try_from(i)
                .map(Bson::Int32)
                .map_err(|_| "conversion to int is out of range".to_string())
        }),
        "long" => to_integer(v, "$convert").map(Bson::Int64),
        "bool" => Ok(Bson::Boolean(truthy(v))),
        "string" => Ok(Bson::String(render_to_string(v))),
        "date" => match v {
            Bson::DateTime(d) => Ok(Bson::DateTime(*d)),
            Bson::ObjectId(o) => Ok(Bson::DateTime(o.timestamp())),
            Bson::Int64(m) => Ok(Bson::DateTime(bson::DateTime::from_millis(*m))),
            Bson::Int32(m) => Ok(Bson::DateTime(bson::DateTime::from_millis(*m as i64))),
            Bson::String(s) => parse_rfc3339_date_string(s, None)
                .map(Bson::DateTime)
                .ok_or_else(|| "could not convert string to date".into()),
            _ => Err("unsupported conversion to date".into()),
        },
        "objectId" => match v {
            Bson::ObjectId(o) => Ok(Bson::ObjectId(*o)),
            Bson::String(s) => bson::oid::ObjectId::parse_str(s)
                .map(Bson::ObjectId)
                .map_err(|_| "could not convert string to objectId".into()),
            _ => Err("unsupported conversion to objectId".into()),
        },
        "binData" => match v {
            Bson::Binary(b) => Ok(Bson::Binary(b.clone())),
            Bson::String(s) => Ok(Bson::Binary(bson::Binary {
                subtype: bson::spec::BinarySubtype::Generic,
                bytes: s.as_bytes().to_vec(),
            })),
            _ => Err("unsupported conversion to binData".into()),
        },
        "decimal" => match v {
            Bson::Decimal128(d) => Ok(Bson::Decimal128(*d)),
            Bson::Int32(_) | Bson::Int64(_) | Bson::String(_) | Bson::Boolean(_) | Bson::Null => {
                decimal_from_convert(v)
            }
            Bson::Double(_) => decimal_from_convert(v),
            _ => Err("unsupported conversion to decimal".into()),
        },
        "null" => Ok(Bson::Null),
        "missing" => Ok(Bson::Null),
        other => Err(format!("unknown type name: {other}")),
    }
}

// ---------------------------------------------------------------------------
// Date operators (UTC only, no timezone database)
//

use chrono::{Datelike, Timelike};
// ---------------------------------------------------------------------------

fn as_date(v: &Bson, op: &str) -> Result<DateTime, String> {
    match v {
        Bson::DateTime(d) => Ok(*d),
        Bson::ObjectId(o) => Ok(o.timestamp()),
        Bson::String(s) => parse_rfc3339_date_string(s, None).ok_or_else(|| match op {
            "$dateDiff" => format!(
                "$dateDiff requires 'startDate' to be a date, but got {}",
                bson_type_word(v)
            ),
            "$dateAdd" => "$dateAdd requires startDate to be convertible to a date".to_string(),
            _ => format!("can't convert from BSON type {} to Date", bson_type_word(v)),
        }),
        Bson::Int64(m) => Ok(bson::DateTime::from_millis(*m)),
        Bson::Int32(m) => Ok(bson::DateTime::from_millis(*m as i64)),
        _ => Err(format!("{op} requires a date")),
    }
}

/// Parse a date string the RFC 3339 way: the shapes that carry their own
/// offset win over `tz`, the shapes without one are interpreted in `tz`
/// (UTC when absent).
///
/// `$convert`, `$dateDiff` and `$dateAdd` keep this parser: mongod
/// answers those with their own words, which are outside the date-string
/// parser this module adds.
fn parse_rfc3339_date_string(s: &str, tz: Option<&TzSpec>) -> Option<DateTime> {
    if let Ok(d) = DateTime::parse_rfc3339_str(s) {
        return Some(d);
    }
    for fmt in ["%Y-%m-%d", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(s, fmt) {
            return Some(date_from_local(dt, tz));
        }
        if let Ok(d) = chrono::NaiveDate::parse_from_str(s, fmt) {
            let local = d.and_hms_opt(0, 0, 0)?;
            return Some(date_from_local(local, tz));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Timezones, mongod accepts Olson identifiers ("America/New_York", DST-aware)
// and UTC offsets ("+04:45", "-0530", "+03").
// ---------------------------------------------------------------------------

enum TzSpec {
    Named(chrono_tz::Tz),
    Fixed(chrono::FixedOffset),
}

impl TzSpec {
    /// The wall-clock offset in effect at a UTC instant (DST-correct).
    fn offset_at(&self, utc: &chrono::DateTime<chrono::Utc>) -> chrono::FixedOffset {
        use chrono::{Offset, TimeZone};
        match self {
            TzSpec::Named(tz) => tz.from_utc_datetime(&utc.naive_utc()).offset().fix(),
            TzSpec::Fixed(off) => *off,
        }
    }

    /// The UTC instant a local wall-clock time refers to. Two passes handle
    /// DST transitions: the first guesses with the offset treated as UTC, the
    /// second recomputes with the real offset at that instant.
    fn resolve_local(&self, local: chrono::NaiveDateTime) -> chrono::DateTime<chrono::Utc> {
        let guess = local.and_utc();
        let refined = local.and_utc() - self.offset_at(&guess);
        local.and_utc() - self.offset_at(&refined)
    }
}

/// Parse the `timezone` operand of a date expression. Null/absent = UTC, so
/// callers treat `None` as the default zone.
fn resolve_timezone(op: &str, v: &Bson) -> Result<TzSpec, String> {
    let Bson::String(s) = v else {
        return Err(format!("{} timezone must be a string", op));
    };
    if let Ok(tz) = s.parse::<chrono_tz::Tz>() {
        return Ok(TzSpec::Named(tz));
    }
    if let Some(off) = parse_utc_offset(s) {
        return Ok(TzSpec::Fixed(off));
    }
    Err(format!("unrecognized time zone identifier: {}", s))
}

/// `timezone: expr`, evaluate when present, None when absent or null.
fn optional_timezone(
    ctx: &EvalContext<'_>,
    spec: &Document,
    op: &str,
) -> Result<Option<TzSpec>, String> {
    match spec.get("timezone") {
        None | Some(Bson::Null) => Ok(None),
        Some(v) => {
            let v = eval_expression_ctx(ctx, v)?;
            match v {
                Bson::Null => Ok(None),
                v => Ok(Some(resolve_timezone(op, &v)?)),
            }
        }
    }
}

/// Parse mongod's documented UTC-offset forms: `±[hh]:[mm]`, `±[hh][mm]`,
/// `±[hh]`. Returns None for anything that is not an offset string.
fn parse_utc_offset(s: &str) -> Option<chrono::FixedOffset> {
    let rest = s.strip_prefix('+').or_else(|| s.strip_prefix('-'))?;
    let sign: i32 = if s.starts_with('-') { -1 } else { 1 };
    let (h, m) = match rest.split_once(':') {
        Some((h, m)) => (h.parse::<i32>().ok()?, m.parse::<i32>().ok()?),
        None if rest.len() == 4 => (rest[..2].parse().ok()?, rest[2..].parse().ok()?),
        None if rest.len() == 2 => (rest.parse().ok()?, 0),
        None => return None,
    };
    if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
        return None;
    }
    chrono::FixedOffset::east_opt(sign * (h * 3600 + m * 60))
}

/// The local wall-clock view of a BSON date under `tz` (UTC when absent).
fn local_parts(date: &DateTime, tz: Option<&TzSpec>) -> chrono::NaiveDateTime {
    let dt = date.to_chrono();
    match tz {
        None => dt.naive_utc(),
        Some(tz) => dt.naive_utc() + tz.offset_at(&dt),
    }
}

/// Convert a local wall-clock time back to a BSON date under `tz`.
fn date_from_local(local: chrono::NaiveDateTime, tz: Option<&TzSpec>) -> DateTime {
    match tz {
        None => DateTime::from_chrono(local.and_utc()),
        Some(tz) => DateTime::from_chrono(tz.resolve_local(local)),
    }
}

/// mongod's `$week`: weeks start Sunday, week 1 begins with the first Sunday
/// of the year, days before it are week 0.
fn week_of_year(nd: chrono::NaiveDateTime) -> i32 {
    let jan1 = chrono::NaiveDate::from_ymd_opt(nd.year(), 1, 1).unwrap_or(nd.date());
    let jan1_from_sunday = jan1.weekday().num_days_from_sunday() as i64;
    ((nd.ordinal() as i64 + jan1_from_sunday - 1) / 7) as i32
}

/// `$dateTrunc`'s reference point per unit (mongod: 2000-01-01 for every unit
/// except week, whose reference is the earliest first-day-of-week on or after
/// 2000-01-01).
fn trunc_reference(unit: &str, start_of_week: u64) -> chrono::NaiveDateTime {
    if unit == "week" {
        // 2000-01-01 was a Saturday (weekday 6 from Sunday).
        let offset_to_weekday = (7 + start_of_week as i64 - 6) % 7;
        let days = if offset_to_weekday == 0 {
            0
        } else {
            offset_to_weekday as u64
        };
        return chrono::NaiveDate::from_ymd_opt(2000, 1, 1)
            .unwrap()
            .checked_add_days(chrono::Days::new(days))
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
    }
    chrono::NaiveDate::from_ymd_opt(2000, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap()
}

/// `startOfWeek` operand: 0 = Sunday … 6 = Saturday (mongod accepts full and
/// 3-letter day names, case-insensitive).
fn parse_start_of_week(ctx: &EvalContext<'_>, spec: &Document, op: &str) -> Result<u64, String> {
    match spec.get("startOfWeek") {
        None | Some(Bson::Null) => Ok(0),
        Some(v) => {
            let v = eval_expression_ctx(ctx, v)?;
            let Bson::String(s) = v else {
                return Err(format!("{} startOfWeek must be a string", op));
            };
            let lowered = s.to_lowercase();
            let names = [
                "sunday",
                "monday",
                "tuesday",
                "wednesday",
                "thursday",
                "friday",
                "saturday",
            ];
            for (i, name) in names.iter().enumerate() {
                if lowered == *name || lowered == (*name)[..3] {
                    return Ok(i as u64);
                }
            }
            Err(format!(
                "{} startOfWeek must be a valid day of the week",
                op
            ))
        }
    }
}

/// `$dateToString: {date, format?, onNull?, timezone?}`.
fn eval_date_to_string(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$dateToString requires a document argument".into());
    };
    let date = match spec.get("date") {
        Some(expr) => match eval_expression_ctx(ctx, expr)? {
            Bson::Null => match spec.get("onNull") {
                Some(on_null) => return eval_expression_ctx(ctx, on_null),
                None => return Ok(Bson::Null),
            },
            v => as_date(&v, "$dateToString")?,
        },
        None => return Err("$dateToString requires a date".into()),
    };
    let tz = optional_timezone(ctx, spec, "$dateToString")?;
    // No `format` means mongod's own default string, which carries the
    // MILLISECONDS and a trailing `Z`: a bare RFC 3339 stamp (whole seconds,
    // no millis) lost the sub-second part of every date it rendered.
    let format = match spec.get("format") {
        Some(Bson::String(f)) => f.clone(),
        Some(Bson::Null) => "%Y-%m-%dT%H:%M:%S.%LZ".to_string(),
        None => "%Y-%m-%dT%H:%M:%S.%LZ".to_string(),
        _ => return Err("$dateToString format must be a string".into()),
    };
    let nd = local_parts(&date, tz.as_ref());
    let iso = nd.iso_week();
    // Offset rendering uses the zone's offset at this instant.
    let offset_secs = match &tz {
        None => 0,
        Some(tz) => {
            let dt = date.to_chrono();
            tz.offset_at(&dt).local_minus_utc()
        }
    };
    let mut out = String::new();
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let spec_char = chars.next().ok_or("$dateToString format ends with '%'")?;
        let piece = match spec_char {
            'Y' => format!("{:04}", nd.year()),
            'm' => format!("{:02}", nd.month()),
            'd' => format!("{:02}", nd.day()),
            'H' => format!("{:02}", nd.hour()),
            'M' => format!("{:02}", nd.minute()),
            'S' => format!("{:02}", nd.second()),
            'L' => format!("{:03}", nd.and_utc().timestamp_subsec_millis()),
            'j' => format!("{:03}", nd.ordinal()),
            'w' => format!("{}", nd.weekday().num_days_from_sunday() + 1),
            'u' => format!("{}", nd.weekday().number_from_monday()),
            'U' => format!("{:02}", week_of_year(nd)),
            'G' => format!("{:04}", iso.year()),
            'V' => format!("{:02}", iso.week()),
            'z' => {
                let sign = if offset_secs < 0 { '-' } else { '+' };
                let abs = offset_secs.abs();
                format!("{}{:02}{:02}", sign, abs / 3600, (abs % 3600) / 60)
            }
            'Z' => format!("{}", offset_secs / 60),
            '%' => "%".to_string(),
            other => {
                return Err(format!(
                    "$dateToString: invalid date format specifier '%{other}'"
                ))
            }
        };
        out.push_str(&piece);
    }
    Ok(Bson::String(out))
}

/// `$dateFromString: {dateString, onNull?, onError?, timezone?}` (no `format`
/// yet). A string that carries its own offset ignores `timezone`, matching
/// mongod; offset-less strings are interpreted in the timezone (default UTC).
fn eval_date_from_string(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        // mongod's own words (probed 9.0.9): the code 40540,
        // "only supports an object as an argument, found: <type>".
        return Err(format!(
            "$dateFromString only supports an object as an argument, found: {}",
            type_name(arg)
        ));
    };
    let tz = optional_timezone(ctx, spec, "$dateFromString")?;
    let Some(s_expr) = spec.get("dateString") else {
        return Err("$dateFromString requires dateString".into());
    };
    let parsed = match eval_expression_ctx(ctx, s_expr)? {
        Bson::Null => {
            return match spec.get("onNull") {
                Some(on_null) => eval_expression_ctx(ctx, on_null),
                None => Ok(Bson::Null),
            }
        }
        Bson::DateTime(d) => Some(Ok(d)),
        Bson::String(s) => {
            // `format` switches the reading to the format's own specifiers;
            // without one the string is read the way the date-string parser
            // reads it.
            let formatted = match spec.get("format") {
                None | Some(Bson::Null) => None,
                Some(expr) => match eval_expression_ctx(ctx, expr)? {
                    Bson::Null => None,
                    Bson::String(f) => Some(parse_date_with_format(&s, &f, tz.as_ref())),
                    other => Some(Err(format!(
                        "$dateFromString format must be a string, found: {}",
                        type_name(&other)
                    ))),
                },
            };
            Some(match formatted {
                Some(Ok(d)) => Ok(d),
                Some(Err(message)) => Err(message),
                None => match crate::dateparse::parse_date_string_fields(&s) {
                    Ok(parsed) => Ok(date_from_parsed(parsed, tz.as_ref())),
                    Err(e) => Err(e.message),
                },
            })
        }
        _ => None,
    };
    match parsed {
        Some(Ok(d)) => Ok(Bson::DateTime(d)),
        // A string mongod refuses is the onError case, and the refusal is
        // the message mongod words it in.
        Some(Err(message)) => match spec.get("onError") {
            Some(on_error) => eval_expression_ctx(ctx, on_error),
            None => Err(message),
        },
        None => match spec.get("onError") {
            Some(on_error) => eval_expression_ctx(ctx, on_error),
            None => Err("$dateFromString could not parse the date string".into()),
        },
    }
}

/// The date a parsed string carries: a string with a zone of its own wins,
/// and a string without one is read in the timezone (UTC when absent).
/// Read `input` against an explicit `format`, mongod's `$dateFromString`
/// contract: the format's specifiers say which field each run of characters
/// is, literal text must match exactly, and every field the format leaves
/// out falls back to its default (1970-01-01T00:00:00.000Z).
///
/// The refusal is the date-string parser's own (code 241, "Error parsing
/// date string ..."), because that is the failure a caller sees either way.
fn parse_date_with_format(
    input: &str,
    format: &str,
    tz: Option<&TzSpec>,
) -> Result<DateTime, String> {
    #[derive(Default)]
    struct Fields {
        year: Option<i32>,
        month: Option<i32>,
        day: Option<i32>,
        hour: Option<i32>,
        minute: Option<i32>,
        second: Option<i32>,
        millis: Option<i32>,
        day_of_year: Option<i32>,
        iso_year: Option<i32>,
        iso_week: Option<i32>,
        iso_day: Option<i32>,
        offset_minutes: Option<i32>,
    }
    let refuse = |what: &str| -> String {
        format!(
            "Error parsing date string '{input}'; 0: {}: '{}'",
            what, input
        )
    };
    // Read a fixed-width run of digits, or as many as the input has when the
    // format has no fixed width (mongod reads %m/%d/%H as one or two).
    fn take_digits(input: &mut &str, width: usize) -> Option<i32> {
        let mut taken = 0usize;
        for c in input.chars() {
            if c.is_ascii_digit() && (width == 0 || taken < width) {
                taken += 1;
            } else {
                break;
            }
        }
        if taken == 0 {
            return None;
        }
        let (head, tail) = input.split_at(taken);
        *input = tail;
        head.parse::<i32>().ok()
    }
    let mut rest = input;
    let mut f = Fields::default();
    let mut fmt = format.chars().peekable();
    while let Some(c) = fmt.next() {
        if c != '%' {
            // Literal text: one character of the input, or a mismatch.
            let Some(next) = rest.chars().next() else {
                return Err(refuse("input ran out"));
            };
            if next != c {
                return Err(refuse("literal mismatch"));
            }
            rest = &rest[next.len_utf8()..];
            continue;
        }
        let Some(spec) = fmt.next() else {
            return Err("$dateFromString format ends with '%'".to_string());
        };
        match spec {
            'Y' => f.year = Some(take_digits(&mut rest, 0).ok_or_else(|| refuse("%Y"))?),
            'm' => f.month = Some(take_digits(&mut rest, 0).ok_or_else(|| refuse("%m"))?),
            'd' => f.day = Some(take_digits(&mut rest, 0).ok_or_else(|| refuse("%d"))?),
            'H' => f.hour = Some(take_digits(&mut rest, 0).ok_or_else(|| refuse("%H"))?),
            'M' => f.minute = Some(take_digits(&mut rest, 0).ok_or_else(|| refuse("%M"))?),
            'S' => f.second = Some(take_digits(&mut rest, 0).ok_or_else(|| refuse("%S"))?),
            'L' => f.millis = Some(take_digits(&mut rest, 3).ok_or_else(|| refuse("%L"))?),
            'j' => f.day_of_year = Some(take_digits(&mut rest, 3).ok_or_else(|| refuse("%j"))?),
            'G' => f.iso_year = Some(take_digits(&mut rest, 0).ok_or_else(|| refuse("%G"))?),
            'V' => f.iso_week = Some(take_digits(&mut rest, 0).ok_or_else(|| refuse("%V"))?),
            'u' => f.iso_day = Some(take_digits(&mut rest, 0).ok_or_else(|| refuse("%u"))?),
            'z' => {
                // ±[hh][mm] or ±[hh]: the offset the string carries wins
                // over the `timezone` operand.
                let sign = match rest.chars().next() {
                    Some('+') => 1,
                    Some('-') => -1,
                    _ => return Err(refuse("%z")),
                };
                rest = &rest[1..];
                let hour = take_digits(&mut rest, 2).ok_or_else(|| refuse("%z"))?;
                let minute = if rest.starts_with(':') {
                    rest = &rest[1..];
                    take_digits(&mut rest, 2).unwrap_or(0)
                } else {
                    take_digits(&mut rest, 2).unwrap_or(0)
                };
                f.offset_minutes = Some(sign * (hour * 60 + minute));
            }
            'Z' => {
                // A zone abbreviation: the longest known one that matches.
                let zone = crate::zone_abbreviations::ZONE_ABBREVIATIONS
                    .iter()
                    .filter(|(name, _)| rest.starts_with(*name))
                    .max_by_key(|(name, _)| name.len())
                    .map(|(name, minutes)| {
                        rest = &rest[name.len()..];
                        *minutes
                    })
                    .ok_or_else(|| refuse("%Z"))?;
                f.offset_minutes = Some(zone);
            }
            '%' => {
                if !rest.starts_with('%') {
                    return Err(refuse("%"));
                }
                rest = &rest[1..];
            }
            other => {
                return Err(format!(
                    "$dateFromString does not support the format specifier '%{other}'"
                ))
            }
        }
    }
    impl FieldsView for Fields {
        fn hour(&self) -> Option<i32> {
            self.hour
        }
        fn minute(&self) -> Option<i32> {
            self.minute
        }
        fn second(&self) -> Option<i32> {
            self.second
        }
        fn millis(&self) -> Option<i32> {
            self.millis
        }
        fn offset(&self) -> Option<i32> {
            self.offset_minutes
        }
    }
    if !rest.is_empty() {
        // mongod refuses trailing characters rather than ignoring them.
        return Err(refuse("trailing characters"));
    }
    let base = match (f.iso_year, f.iso_week, f.iso_day) {
        (None, None, None) => {
            let year = f.year.unwrap_or(1970);
            let month = f.month.unwrap_or(1);
            let day = match (f.day_of_year, f.day) {
                (Some(n), _) => {
                    let jan1 = chrono::NaiveDate::from_ymd_opt(year, 1, 1)
                        .ok_or_else(|| refuse("day of year"))?;
                    let date = jan1
                        .checked_add_days(chrono::Days::new((n.max(1) - 1) as u64))
                        .ok_or_else(|| refuse("day of year"))?;
                    return finish(date, &f, tz, refuse);
                }
                (None, Some(d)) => d,
                (None, None) => 1,
            };
            chrono::NaiveDate::from_ymd_opt(
                year,
                month.clamp(1, 12) as u32,
                day.clamp(1, 31) as u32,
            )
            .ok_or_else(|| refuse("calendar date"))?
        }
        (iso_year, iso_week, iso_day) => {
            let year = iso_year.unwrap_or(1970);
            let jan4 =
                chrono::NaiveDate::from_ymd_opt(year, 1, 4).ok_or_else(|| refuse("iso year"))?;
            let week1_monday =
                jan4 - chrono::Days::new(jan4.weekday().num_days_from_monday() as u64);
            week1_monday
                .checked_add_days(chrono::Days::new(
                    ((iso_week.unwrap_or(1) - 1).max(0) as u64) * 7
                        + (iso_day.unwrap_or(1) - 1).max(0) as u64,
                ))
                .ok_or_else(|| refuse("iso week"))?
        }
    };
    finish(base, &f, tz, refuse)
}

/// The wall-clock time a parsed date carries, resolved through the string's
/// own offset when it has one and through the `timezone` operand otherwise.
fn finish(
    date: chrono::NaiveDate,
    f: &impl FieldsView,
    tz: Option<&TzSpec>,
    refuse: impl Fn(&str) -> String,
) -> Result<DateTime, String> {
    let local = date
        .and_hms_milli_opt(
            f.hour().unwrap_or(0).clamp(0, 23) as u32,
            f.minute().unwrap_or(0).clamp(0, 59) as u32,
            f.second().unwrap_or(0).clamp(0, 59) as u32,
            f.millis().unwrap_or(0).clamp(0, 999) as u32,
        )
        .ok_or_else(|| refuse("time"))?;
    match f.offset() {
        // The string carried its own offset: it wins over `timezone`.
        Some(minutes) => {
            use chrono::TimeZone;
            let offset =
                chrono::FixedOffset::east_opt(minutes * 60).ok_or_else(|| refuse("offset"))?;
            Ok(DateTime::from_chrono(
                offset
                    .from_local_datetime(&local)
                    .single()
                    .ok_or_else(|| refuse("offset"))?
                    .with_timezone(&chrono::Utc),
            ))
        }
        None => Ok(date_from_local(local, tz)),
    }
}

/// The fields a format-driven read collected, as `finish` needs them.
trait FieldsView {
    fn hour(&self) -> Option<i32>;
    fn minute(&self) -> Option<i32>;
    fn second(&self) -> Option<i32>;
    fn millis(&self) -> Option<i32>;
    fn offset(&self) -> Option<i32>;
}

fn date_from_parsed(parsed: crate::dateparse::ParsedDate, tz: Option<&TzSpec>) -> DateTime {
    match (parsed.zone_minutes, tz) {
        (Some(_), _) => DateTime::from_millis(parsed.millis),
        (None, None) => DateTime::from_millis(parsed.millis),
        (None, Some(tz)) => {
            let local = DateTime::from_millis(parsed.local_millis)
                .to_chrono()
                .naive_utc();
            date_from_local(local, Some(tz))
        }
    }
}

fn date_unit_amount(
    ctx: &EvalContext<'_>,
    spec: &Document,
    op: &str,
) -> Result<(DateTime, String, i64), String> {
    let Some(start_expr) = spec.get("startDate") else {
        return Err(format!("{op} requires startDate"));
    };
    let start = as_date(&eval_expression_ctx(ctx, start_expr)?, op)?;
    let unit = match spec.get("unit") {
        Some(Bson::String(s)) => s.clone(),
        _ => return Err(format!("{op} requires a unit string")),
    };
    let amount = match spec.get("amount") {
        Some(v) => as_i64_exact(&eval_expression_ctx(ctx, v)?)
            .ok_or_else(|| format!("{op} amount must be an integer"))?,
        None => return Err(format!("{op} requires an amount")),
    };
    Ok((start, unit, amount))
}

fn shift_months(
    dt: chrono::DateTime<chrono::Utc>,
    months: i64,
) -> Result<chrono::DateTime<chrono::Utc>, String> {
    use chrono::Months;
    if months >= 0 {
        dt.checked_add_months(Months::new(months as u32))
    } else {
        dt.checked_sub_months(Months::new((-months) as u32))
    }
    .ok_or_else(|| "date out of range".to_string())
}

pub fn shift_chrono(
    dt: chrono::DateTime<chrono::Utc>,
    unit: &str,
    amount: i64,
) -> Result<chrono::DateTime<chrono::Utc>, String> {
    match unit {
        "year" => shift_months(dt, amount.saturating_mul(12)),
        "quarter" => shift_months(dt, amount.saturating_mul(3)),
        "month" => shift_months(dt, amount),
        "week" => shift_chrono(dt, "day", amount.saturating_mul(7)),
        "day" => Ok(dt + chrono::TimeDelta::try_days(amount).ok_or("date out of range")?),
        "hour" => Ok(dt + chrono::TimeDelta::try_hours(amount).ok_or("date out of range")?),
        "minute" => Ok(dt + chrono::TimeDelta::try_minutes(amount).ok_or("date out of range")?),
        "second" => Ok(dt + chrono::TimeDelta::try_seconds(amount).ok_or("date out of range")?),
        "millisecond" => {
            Ok(dt + chrono::TimeDelta::try_milliseconds(amount).ok_or("date out of range")?)
        }
        other => Err(format!("unknown date unit: {other}")),
    }
}

/// Shift a local wall-clock time by whole calendar units (day and larger):
/// month arithmetic on the local date, weeks/days as local days. mongod
/// shifts these units in local time so wall-clock alignment survives DST.
fn shift_local(
    local: chrono::NaiveDateTime,
    unit: &str,
    amount: i64,
) -> Result<chrono::NaiveDateTime, String> {
    let date = local.date();
    let time = local.time();
    let shifted = match unit {
        "year" => shift_months_local(date, amount.saturating_mul(12))?,
        "quarter" => shift_months_local(date, amount.saturating_mul(3))?,
        "month" => shift_months_local(date, amount)?,
        "week" => shift_days_local(date, amount.saturating_mul(7))?,
        "day" => shift_days_local(date, amount)?,
        other => return Err(format!("unknown date unit: {other}")),
    };
    Ok(shifted.and_time(time))
}

fn shift_months_local(date: chrono::NaiveDate, months: i64) -> Result<chrono::NaiveDate, String> {
    use chrono::Months;
    if months >= 0 {
        date.checked_add_months(Months::new(months as u32))
    } else {
        date.checked_sub_months(Months::new((-months) as u32))
    }
    .ok_or_else(|| "date out of range".to_string())
}

fn shift_days_local(date: chrono::NaiveDate, days: i64) -> Result<chrono::NaiveDate, String> {
    if days >= 0 {
        date.checked_add_days(chrono::Days::new(days as u64))
    } else {
        date.checked_sub_days(chrono::Days::new((-days) as u64))
    }
    .ok_or_else(|| "date out of range".to_string())
}

/// `$dateAdd` / `$dateSubtract: {startDate, unit, amount, timezone?}`, day
/// and larger shift in local time; hour and below are absolute durations.
fn eval_date_shift(ctx: &EvalContext<'_>, arg: &Bson, sign: i64) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("date shift requires a document argument".into());
    };
    let op = if sign == 1 {
        "$dateAdd"
    } else {
        "$dateSubtract"
    };
    let tz = optional_timezone(ctx, spec, op)?;
    let (start, unit, amount) = date_unit_amount(ctx, spec, op)?;
    let amount = amount * sign;
    let shifted = match unit.as_str() {
        "year" | "quarter" | "month" | "week" | "day" => {
            let local = local_parts(&start, tz.as_ref());
            date_from_local(shift_local(local, &unit, amount)?, tz.as_ref())
        }
        _ => {
            let dt = shift_chrono(start.to_chrono(), &unit, amount)?;
            DateTime::from_chrono(dt)
        }
    };
    Ok(Bson::DateTime(shifted))
}

/// `$dateDiff: {startDate, endDate, unit, startOfWeek?, timezone?}`, local
/// calendar boundaries crossed.
fn eval_date_diff(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$dateDiff requires a document argument".into());
    };
    let tz = optional_timezone(ctx, spec, "$dateDiff")?;
    let start_of_week = parse_start_of_week(ctx, spec, "$dateDiff")?;
    let (Some(s_expr), Some(e_expr)) = (spec.get("startDate"), spec.get("endDate")) else {
        return Err("$dateDiff requires startDate and endDate".into());
    };
    let start = as_date(&eval_expression_ctx(ctx, s_expr)?, "$dateDiff")?;
    let end = as_date(&eval_expression_ctx(ctx, e_expr)?, "$dateDiff")?;
    let unit = match spec.get("unit") {
        Some(Bson::String(s)) => s.clone(),
        _ => return Err("$dateDiff requires a unit string".into()),
    };
    let (a, b) = (
        local_parts(&start, tz.as_ref()),
        local_parts(&end, tz.as_ref()),
    );
    let diff = match unit.as_str() {
        "millisecond" => (b - a).num_milliseconds(),
        "second" => (b - a).num_seconds(),
        "minute" => (b - a).num_minutes(),
        "hour" => (b - a).num_hours(),
        "day" => (b.date() - a.date()).num_days(),
        "week" => {
            // Boundaries are startOfWeek days; anchor both dates to the most
            // recent boundary and count the 7-day gaps between them.
            let anchor = |d: chrono::NaiveDateTime| -> chrono::NaiveDate {
                let back = (d.weekday().num_days_from_sunday() as i64 - start_of_week as i64)
                    .rem_euclid(7);
                d.date()
                    .checked_sub_days(chrono::Days::new(back as u64))
                    .unwrap_or(d.date())
            };
            (anchor(b) - anchor(a)).num_days() / 7
        }
        "month" => {
            let months =
                ((b.year() - a.year()) as i64) * 12 + (b.month() as i64) - (a.month() as i64);
            if b.day() < a.day() && months > 0 {
                months - 1
            } else {
                months
            }
        }
        "quarter" => {
            let months =
                ((b.year() - a.year()) as i64) * 12 + (b.month() as i64) - (a.month() as i64);
            months / 3
        }
        "year" => (b.year() - a.year()) as i64,
        other => return Err(format!("unknown date unit: {other}")),
    };
    Ok(Bson::Int64(diff))
}

/// `$dateTrunc: {date, unit, binSize?, startOfWeek?, timezone?}`, local
/// calendar truncation with mongod's reference points and null-on-missing
/// behavior.
fn eval_date_trunc(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$dateTrunc requires a document argument".into());
    };
    // mongod returns null when date, unit or binSize is missing or null.
    let date_val = match spec.get("date") {
        None => return Ok(Bson::Null),
        Some(v) => eval_expression_ctx(ctx, v)?,
    };
    if matches!(date_val, Bson::Null) {
        return Ok(Bson::Null);
    }
    let unit = match spec.get("unit") {
        None => return Ok(Bson::Null),
        Some(v) => match eval_expression_ctx(ctx, v)? {
            Bson::Null => return Ok(Bson::Null),
            Bson::String(s) => s,
            other => return Err(format!("$dateTrunc unit must be a string, got {other}")),
        },
    };
    let bin_size = match spec.get("binSize") {
        None => 1,
        Some(v) => match eval_expression_ctx(ctx, v)? {
            Bson::Null => return Ok(Bson::Null),
            other => as_i64_exact(&other)
                .filter(|n| *n > 0)
                .ok_or_else(|| "$dateTrunc binSize must be a positive integer".to_string())?,
        },
    };
    let start_of_week = parse_start_of_week(ctx, spec, "$dateTrunc")?;
    let tz = optional_timezone(ctx, spec, "$dateTrunc")?;
    let date = as_date(&date_val, "$dateTrunc")?;
    let nd = local_parts(&date, tz.as_ref());

    // Truncate to the unit start in local wall-clock time.
    let truncated = match unit.as_str() {
        "millisecond" => Some(nd),
        "second" => nd.with_nanosecond(0),
        "minute" => nd.with_second(0).and_then(|d| d.with_nanosecond(0)),
        "hour" => nd
            .with_minute(0)
            .and_then(|d| d.with_second(0))
            .and_then(|d| d.with_nanosecond(0)),
        "day" => Some(day_start(nd)),
        "week" => {
            let d = day_start(nd);
            let back =
                (d.weekday().num_days_from_sunday() as i64 - start_of_week as i64).rem_euclid(7);
            d.date()
                .checked_sub_days(chrono::Days::new(back as u64))
                .map(|d| d.and_time(chrono::NaiveTime::MIN))
        }
        "month" => Some(month_start(nd)),
        "quarter" => month_start(nd).with_month(((month_start(nd).month0() / 3) * 3) + 1),
        "year" => Some(
            chrono::NaiveDate::from_ymd_opt(nd.year(), 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap(),
        ),
        other => return Err(format!("unknown date unit: {other}")),
    }
    .ok_or_else(|| "date out of range".to_string())?;

    let binned = if bin_size > 1 {
        bin_truncated(truncated, &unit, bin_size, start_of_week)?
    } else {
        truncated
    };
    Ok(Bson::DateTime(date_from_local(binned, tz.as_ref())))
}

fn day_start(nd: chrono::NaiveDateTime) -> chrono::NaiveDateTime {
    nd.date().and_time(chrono::NaiveTime::MIN)
}

fn month_start(nd: chrono::NaiveDateTime) -> chrono::NaiveDateTime {
    nd.with_day(1)
        .and_then(|d| d.with_hour(0))
        .and_then(|d| d.with_minute(0))
        .and_then(|d| d.with_second(0))
        .and_then(|d| d.with_nanosecond(0))
        .unwrap_or(nd)
}

/// Floor an already-truncated local time onto the binSize grid. Calendar
/// units (week and larger) bin exactly on the calendar, month bins are real
/// months, not 30-day approximations.
fn bin_truncated(
    t: chrono::NaiveDateTime,
    unit: &str,
    bin: i64,
    start_of_week: u64,
) -> Result<chrono::NaiveDateTime, String> {
    let reference = trunc_reference(unit, start_of_week);
    let step_ms: i64 = match unit {
        "millisecond" => bin,
        "second" => bin.saturating_mul(1000),
        "minute" => bin.saturating_mul(60_000),
        "hour" => bin.saturating_mul(3_600_000),
        _ => 0,
    };
    let binned = if step_ms > 0 {
        // Duration units: floor the milliseconds since the reference. The
        // reference grid extends backwards before 2000 as well (rem_euclid).
        let delta = (t - reference).num_milliseconds();
        let back = delta.rem_euclid(step_ms);
        t - chrono::TimeDelta::try_milliseconds(back).ok_or("date out of range")?
    } else {
        match unit {
            "day" => {
                let delta = (t.date() - reference.date()).num_days();
                let back = delta.rem_euclid(bin);
                t.date()
                    .checked_sub_days(chrono::Days::new(back as u64))
                    .ok_or("date out of range")?
                    .and_time(chrono::NaiveTime::MIN)
            }
            "week" => {
                let delta = (t.date() - reference.date()).num_days();
                let back = delta.rem_euclid(bin.saturating_mul(7));
                t.date()
                    .checked_sub_days(chrono::Days::new(back as u64))
                    .ok_or("date out of range")?
                    .and_time(chrono::NaiveTime::MIN)
            }
            "month" | "quarter" => {
                let step = if unit == "quarter" {
                    bin.saturating_mul(3)
                } else {
                    bin
                };
                let months_index = (t.year() - reference.year()) as i64 * 12 + t.month() as i64
                    - reference.month() as i64;
                let back = months_index.rem_euclid(step);
                shift_months_local(t.date(), -back)?.and_time(chrono::NaiveTime::MIN)
            }
            "year" => {
                let back = (t.year() as i64 - reference.year() as i64).rem_euclid(bin);
                chrono::NaiveDate::from_ymd_opt(t.year() - back as i32, 1, 1)
                    .ok_or("date out of range")?
                    .and_time(chrono::NaiveTime::MIN)
            }
            other => return Err(format!("unknown date unit: {other}")),
        }
    };
    Ok(binned)
}

/// `$dateToParts: {date, iso8601?, timezone?}`, parts of the local wall clock.
fn eval_date_to_parts(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$dateToParts requires a document argument".into());
    };
    let Some(date_expr) = spec.get("date") else {
        return Err("$dateToParts requires a date".into());
    };
    let date = as_date(&eval_expression_ctx(ctx, date_expr)?, "$dateToParts")?;
    let tz = optional_timezone(ctx, spec, "$dateToParts")?;
    let iso = matches!(spec.get("iso8601"), Some(v) if truthy(&eval_expression_ctx(ctx, v)?));
    let nd = local_parts(&date, tz.as_ref());
    let mut out = Document::new();
    if iso {
        let week = nd.iso_week();
        out.insert("isoWeekYear", nd.iso_week().year());
        out.insert("isoWeek", week.week() as i32);
        out.insert("isoDayOfWeek", nd.weekday().number_from_monday() as i32);
        out.insert("hour", nd.hour() as i32);
        out.insert("minute", nd.minute() as i32);
        out.insert("second", nd.second() as i32);
        out.insert("millisecond", nd.and_utc().timestamp_subsec_millis() as i32);
    } else {
        out.insert("year", nd.year());
        out.insert("month", nd.month() as i32);
        out.insert("day", nd.day() as i32);
        out.insert("hour", nd.hour() as i32);
        out.insert("minute", nd.minute() as i32);
        out.insert("second", nd.second() as i32);
        out.insert("millisecond", nd.and_utc().timestamp_subsec_millis() as i32);
    }
    Ok(Bson::Document(out))
}

/// `$dateFromParts`, calendar or ISO fields, all optional with defaults,
/// interpreted in `timezone` (default UTC).
fn eval_date_from_parts(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$dateFromParts requires a document argument".into());
    };
    let tz = optional_timezone(ctx, spec, "$dateFromParts")?;
    let part = |name: &str, default: i32| -> Result<i32, String> {
        match spec.get(name) {
            Some(v) => as_i64_exact(&eval_expression_ctx(ctx, v)?)
                .map(|n| n as i32)
                .ok_or_else(|| format!("$dateFromParts {name} must be an integer")),
            None => Ok(default),
        }
    };
    let is_iso = spec.contains_key("isoWeek")
        || spec.contains_key("isoWeekYear")
        || spec.contains_key("isoDayOfWeek");
    // Every part CARRIES into the next one when it is out of range: month 13
    // is January of the next year, day 0 is the last day of the previous
    // month, hour 25 is the next day's 01:00. Clamping instead (which this
    // did) silently returned a date the caller did not ask for.
    let hour = part("hour", 0)?;
    let minute = part("minute", 0)?;
    let second = part("second", 0)?;
    let millis = part("millisecond", 0)?;
    let time = chrono::TimeDelta::try_milliseconds(
        (hour as i64) * 3_600_000
            + (minute as i64) * 60_000
            + (second as i64) * 1_000
            + millis as i64,
    )
    .ok_or_else(|| "date out of range".to_string())?;
    let local = if is_iso {
        // ISO week 1 contains January 4; week 1's Monday is the anchor, and
        // the time parts carry on top of the day the ISO fields name.
        let year = part("isoWeekYear", 1970)?;
        let week = part("isoWeek", 1)?;
        let day = part("isoDayOfWeek", 1)?;
        let jan4 = chrono::NaiveDate::from_ymd_opt(year, 1, 4)
            .ok_or_else(|| "date out of range".to_string())?;
        let week1_monday = jan4 - chrono::Days::new(jan4.weekday().num_days_from_monday() as u64);
        let day_offset = (week as i64 - 1) * 7 + (day as i64 - 1);
        let target = if day_offset >= 0 {
            week1_monday.checked_add_days(chrono::Days::new(day_offset as u64))
        } else {
            week1_monday.checked_sub_days(chrono::Days::new((-day_offset) as u64))
        }
        .ok_or_else(|| "date out of range".to_string())?;
        target
            .and_hms_opt(0, 0, 0)
            .ok_or_else(|| "date out of range".to_string())?
            .checked_add_signed(time)
            .ok_or_else(|| "date out of range".to_string())?
    } else {
        let year = part("year", 1970)?;
        let month = part("month", 1)?;
        let day = part("day", 1)?;
        // The month carries first: total months since year 0, normalised.
        let total_months = year as i64 * 12 + (month as i64 - 1);
        let norm_year = total_months.div_euclid(12);
        let norm_month = total_months.rem_euclid(12) + 1;
        let first = chrono::NaiveDate::from_ymd_opt(
            i32::try_from(norm_year).map_err(|_| "date out of range".to_string())?,
            norm_month as u32,
            1,
        )
        .ok_or_else(|| "date out of range".to_string())?;
        // Then the day, which carries through month and year boundaries in
        // both directions (day 0 is the day before the first).
        let day_offset = day as i64 - 1;
        let date = if day_offset >= 0 {
            first.checked_add_days(chrono::Days::new(day_offset as u64))
        } else {
            first.checked_sub_days(chrono::Days::new((-day_offset) as u64))
        }
        .ok_or_else(|| "date out of range".to_string())?;
        date.and_hms_opt(0, 0, 0)
            .ok_or_else(|| "date out of range".to_string())?
            .checked_add_signed(time)
            .ok_or_else(|| "date out of range".to_string())?
    };
    Ok(Bson::DateTime(date_from_local(local, tz.as_ref())))
}

// ---------------------------------------------------------------------------
// Regex operators (PCRE syntax via fancy-regex, like mongod's PCRE engine)
// ---------------------------------------------------------------------------

struct CompiledRegex(fancy_regex::Regex);

fn compile_regex(pattern: &str, options: Option<&str>) -> Result<CompiledRegex, String> {
    // fancy-regex's builder case_insensitive flag only feeds the "fancy"
    // syntax options and does not reach the delegated plain regex (0.14), so
    // all flags are applied as inline groups, which apply to the whole
    // pattern from the front, exactly how PCRE scopes them.
    let mut inline = String::new();
    if let Some(opts) = options {
        for c in opts.chars() {
            match c {
                'i' => inline.push('i'),
                'm' => inline.push('m'),
                's' => inline.push('s'),
                'x' => inline.push('x'),
                other => return Err(format!("unsupported regex flag: {other}")),
            }
        }
    }
    let pattern = if inline.is_empty() {
        pattern.to_string()
    } else {
        format!("(?{}){}", inline, pattern)
    };
    // mongod surfaces invalid patterns from both the matcher and the
    // aggregation expressions with the same 51091 message shape.
    fancy_regex::Regex::new(&pattern)
        .map(CompiledRegex)
        .map_err(|e| format!("Regular expression is invalid: {e}"))
}

/// The offset `$regexFind`/`$regexFindAll` reports for a match that starts
/// at UTF-8 byte offset `start`: the count of UTF-16 CODE UNITS before it,
/// which is what the reference server reports (its strings are UTF-16).
///
/// The byte offset agrees with that count only while the input is ASCII: an
/// accent is two UTF-8 bytes but one UTF-16 unit, so a match after it was
/// reported one position too far for every such character.
fn regex_index(input: &str, start: usize) -> i32 {
    let end = start.min(input.len());
    input[..end]
        .chars()
        .map(|c| c.len_utf16() as i32)
        .sum::<i32>()
}

fn eval_regex_match(ctx: &EvalContext<'_>, arg: &Bson, captures: bool) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$regexMatch requires a document argument".into());
    };
    let Some(input_expr) = spec.get("input") else {
        return Err("$regexMatch requires input".into());
    };
    let input = eval_expression_ctx(ctx, input_expr)?;
    let Bson::String(s) = &input else {
        return Err("$regexMatch input must be a string".into());
    };
    let pattern = match spec.get("regex") {
        Some(Bson::RegularExpression(r)) => (r.pattern.clone(), r.options.to_string()),
        Some(v) => match eval_expression_ctx(ctx, v)? {
            Bson::String(s) => (s, String::new()),
            _ => return Err("$regexMatch regex must be a string or regex".into()),
        },
        None => return Err("$regexMatch requires a regex".into()),
    };
    let options = match spec.get("options") {
        Some(Bson::String(o)) => Some(o.as_str()),
        Some(Bson::Null) | None => None,
        _ => return Err("$regexMatch options must be a string".into()),
    };
    let re = compile_regex(&pattern.0, options)?;
    if !captures {
        return match re.0.is_match(s) {
            Ok(b) => Ok(Bson::Boolean(b)),
            Err(e) => Err(format!("Regular expression is invalid: {e}")),
        };
    }
    match re
        .0
        .captures(s)
        .map_err(|e| format!("Regular expression is invalid: {e}"))?
    {
        None => Ok(Bson::Null),
        Some(caps) => {
            let whole = caps.get(0).unwrap();
            let groups: Vec<Bson> = (1..caps.len())
                .map(|i| {
                    caps.get(i)
                        .map(|m| Bson::String(m.as_str().to_string()))
                        .unwrap_or(Bson::Null)
                })
                .collect();
            Ok(doc! {
                "match": whole.as_str(),
                "idx": regex_index(s, whole.start()),
                "captures": Bson::Array(groups),
            }
            .into())
        }
    }
}

fn eval_regex_find_all(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$regexFindAll requires a document argument".into());
    };
    let Some(input_expr) = spec.get("input") else {
        return Err("$regexFindAll requires input".into());
    };
    let input = eval_expression_ctx(ctx, input_expr)?;
    let Bson::String(s) = &input else {
        return Err("$regexFindAll input must be a string".into());
    };
    let pattern = match spec.get("regex") {
        Some(Bson::RegularExpression(r)) => r.pattern.clone(),
        Some(v) => match eval_expression_ctx(ctx, v)? {
            Bson::String(s) => s,
            _ => return Err("$regexFindAll regex must be a string or regex".into()),
        },
        None => return Err("$regexFindAll requires a regex".into()),
    };
    let options = match spec.get("options") {
        Some(Bson::String(o)) => Some(o.as_str()),
        _ => None,
    };
    let re = compile_regex(&pattern, options)?;
    let mut out = Vec::new();
    for caps in re.0.captures_iter(s) {
        let caps = caps.map_err(|e| format!("Regular expression is invalid: {e}"))?;
        let whole = caps.get(0).unwrap();
        let groups: Vec<Bson> = (1..caps.len())
            .map(|i| {
                caps.get(i)
                    .map(|m| Bson::String(m.as_str().to_string()))
                    .unwrap_or(Bson::Null)
            })
            .collect();
        out.push(
            doc! {
                "match": whole.as_str(),
                "idx": regex_index(s, whole.start()),
                "captures": Bson::Array(groups),
            }
            .into(),
        );
    }
    Ok(Bson::Array(out))
}

/// `$replaceAll: {input, find, replacement}`.
fn eval_replace_all(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$replaceAll requires a document argument".into());
    };
    let (Some(i_expr), Some(f_expr), Some(r_expr)) =
        (spec.get("input"), spec.get("find"), spec.get("replacement"))
    else {
        return Err("$replaceAll requires input, find and replacement".into());
    };
    let input = eval_expression_ctx(ctx, i_expr)?;
    let find = eval_expression_ctx(ctx, f_expr)?;
    let replacement = eval_expression_ctx(ctx, r_expr)?;
    let (Bson::String(s), Bson::String(f), Bson::String(r)) = (input, find, replacement) else {
        return Err("$replaceAll requires string arguments".into());
    };
    if f.is_empty() {
        return Err("$replaceAll find must not be empty".into());
    }
    Ok(Bson::String(s.replace(&f, &r)))
}

/// `$replaceOne: {input, find, replacement}`, replaces the FIRST match only
/// (probed on mongod 9.0.9):
/// * `find` may be a string or a regular expression;
/// * a null input/find/replacement yields null;
/// * an unknown key in the spec is an error ("$replaceOne found an unknown
///   argument: junk"), a missing `replacement` is an error ("$replaceOne
///   requires 'replacement' to be specified");
/// * an empty `find` prepends the replacement (mongod's behaviour).
fn eval_replace_one(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("$replaceOne requires a document argument".into());
    };
    for key in spec.keys() {
        if !matches!(key.as_str(), "input" | "find" | "replacement") {
            return Err(format!("$replaceOne found an unknown argument: {key}"));
        }
    }
    let Some(i_expr) = spec.get("input") else {
        return Err("$replaceOne requires 'input' to be specified".into());
    };
    let Some(f_expr) = spec.get("find") else {
        return Err("$replaceOne requires 'find' to be specified".into());
    };
    let Some(r_expr) = spec.get("replacement") else {
        return Err("$replaceOne requires 'replacement' to be specified".into());
    };
    let input = eval_expression_ctx(ctx, i_expr)?;
    let find = eval_expression_ctx(ctx, f_expr)?;
    let replacement = eval_expression_ctx(ctx, r_expr)?;
    if matches!(input, Bson::Null)
        || matches!(find, Bson::Null)
        || matches!(replacement, Bson::Null)
    {
        return Ok(Bson::Null);
    }
    let Bson::String(s) = input else {
        return Err(format!(
            "$replaceOne requires that 'input' be a string, found: {}",
            describe_value(&input)
        ));
    };
    let replacement = match replacement {
        Bson::String(r) => r,
        other => {
            return Err(format!(
                "$replaceOne requires that 'replacement' be a string, found: {}",
                describe_value(&other)
            ))
        }
    };
    match find {
        Bson::String(f) => {
            // Rust's `replacen` with an empty pattern prepends, mongod's rule.
            Ok(Bson::String(s.replacen(&f, &replacement, 1)))
        }
        Bson::RegularExpression(re) => {
            let re = compile_regex(re.pattern.as_str(), Some(re.options.as_str()))?;
            match re.0.find(&s).map_err(|e| format!("$replaceOne: {e}"))? {
                Some(m) => {
                    let mut out = String::with_capacity(s.len());
                    out.push_str(&s[..m.start()]);
                    out.push_str(&replacement);
                    out.push_str(&s[m.end()..]);
                    Ok(Bson::String(out))
                }
                None => Ok(Bson::String(s)),
            }
        }
        other => Err(format!(
            "$replaceOne requires that 'find' be a string or regular expression, found: {}",
            describe_value(&other)
        )),
    }
}

/// mongod's "found: <value>" rendering in operator errors.
fn describe_value(v: &Bson) -> String {
    match v {
        Bson::String(s) => s.clone(),
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        Bson::Double(d) => d.to_string(),
        Bson::Decimal128(d) => d.to_string(),
        Bson::Boolean(b) => b.to_string(),
        Bson::Null => "null".to_string(),
        Bson::Array(items) => format!("[{}]", items.len()),
        Bson::Document(d) => format!("{{{} fields}}", d.len()),
        other => format!("{other:?}"),
    }
}

/// `$indexOfBytes` / `$indexOfCP` (probed): returns the byte (or code point)
/// offset of the first occurrence of `search` in `input`, or −1. `start` and
/// `end` bound the search; a negative `start` is an error.
fn eval_index_of(ctx: &EvalContext<'_>, arg: &Bson, cp: bool) -> Result<Bson, String> {
    let op = if cp { "$indexOfCP" } else { "$indexOfBytes" };
    let Bson::Array(parts) = arg else {
        return Err(format!("{op} requires an array argument"));
    };
    if parts.len() < 2 || parts.len() > 4 {
        return Err(format!("{op} takes 2 to 4 arguments, got {}", parts.len()));
    }
    let input = eval_expression_ctx(ctx, &parts[0])?;
    let search = eval_expression_ctx(ctx, &parts[1])?;
    let start = match parts.get(2) {
        Some(e) => Some(eval_expression_ctx(ctx, e)?),
        None => None,
    };
    let end = match parts.get(3) {
        Some(e) => Some(eval_expression_ctx(ctx, e)?),
        None => None,
    };
    // The input must be a string (unless it is null → null result).
    if matches!(input, Bson::Null) {
        return Ok(Bson::Null);
    }
    let Bson::String(s) = input else {
        return Err(format!(
            "{op} requires a string as the first argument, found: {}",
            bson_type_word(&input)
        ));
    };
    let Bson::String(needle) = search else {
        return Err(format!(
            "{op} requires a string as the second argument, found: {}",
            bson_type_word(&search)
        ));
    };
    let start_idx = match start {
        None => 0usize,
        Some(Bson::Null) => 0usize,
        Some(v) => {
            let Some(i) = as_i64_exact(&v) else {
                return Err(format!(
                    "{op}requires an integral starting index, found a value of type: {}, with value: {}",
                    bson_type_word(&v),
                    describe_value(&v)
                ));
            };
            if i < 0 {
                return Err(format!(
                    "{op} requires a nonnegative starting index, found: {i}"
                ));
            }
            i as usize
        }
    };
    let end_idx = match end {
        None => None,
        Some(Bson::Null) => None,
        Some(v) => {
            let Some(i) = as_i64_exact(&v) else {
                return Err(format!(
                    "{op}requires an integral ending index, found a value of type: {}, with value: {}",
                    bson_type_word(&v),
                    describe_value(&v)
                ));
            };
            if i < 0 {
                return Err(format!(
                    "{op} requires a nonnegative ending index, found: {i}"
                ));
            }
            Some(i as usize)
        }
    };
    if cp {
        let chars: Vec<char> = s.chars().collect();
        let nchars: Vec<char> = needle.chars().collect();
        let start = start_idx.min(chars.len());
        let end = end_idx.unwrap_or(chars.len()).min(chars.len());
        if start > end || nchars.is_empty() {
            return Ok(Bson::Int32(if nchars.is_empty() && start <= end {
                start as i32
            } else {
                -1
            }));
        }
        let hay: String = chars[start..end].iter().collect();
        let pat: String = nchars.iter().collect();
        match hay.find(&pat) {
            Some(byte_off) => {
                let prefix_chars = hay[..byte_off].chars().count();
                Ok(Bson::Int32((start + prefix_chars) as i32))
            }
            None => Ok(Bson::Int32(-1)),
        }
    } else {
        let bytes = s.as_bytes();
        let start = start_idx.min(bytes.len());
        let end = end_idx.unwrap_or(bytes.len()).min(bytes.len());
        if start > end {
            return Ok(Bson::Int32(-1));
        }
        let hay = &bytes[start..end];
        if needle.is_empty() {
            return Ok(Bson::Int32(start as i32));
        }
        match hay
            .windows(needle.len())
            .position(|w| w == needle.as_bytes())
        {
            Some(off) => Ok(Bson::Int32((start + off) as i32)),
            None => Ok(Bson::Int32(-1)),
        }
    }
}

// ---------------------------------------------------------------------------
// Array slicing / search
// ---------------------------------------------------------------------------

/// `$slice: [array, n]` or `[array, skip, n]` (negative skip from the end).
fn eval_slice(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Array(parts) = arg else {
        return Err("$slice requires an array argument".into());
    };
    if parts.len() < 2 || parts.len() > 3 {
        return Err("$slice takes 2 or 3 arguments".into());
    }
    let array = match eval_expression_ctx(ctx, &parts[0])? {
        Bson::Array(items) => items,
        Bson::Null => return Ok(Bson::Array(Vec::new())),
        other => {
            return Err(format!(
                "First argument to $slice must be an array, but is of type: {}",
                bson_type_word(&other)
            ))
        }
    };
    let second = as_i64_exact(&eval_expression_ctx(ctx, &parts[1])?)
        .ok_or("$slice requires integer arguments")?;
    if parts.len() == 2 {
        let n = second.unsigned_abs() as usize;
        if second < 0 {
            let start = array.len().saturating_sub(n);
            return Ok(Bson::Array(array[start..].to_vec()));
        }
        return Ok(Bson::Array(array[..n.min(array.len())].to_vec()));
    }
    let third = as_i64_exact(&eval_expression_ctx(ctx, &parts[2])?)
        .ok_or("$slice requires integer arguments")?;
    if third < 0 {
        return Err("$slice: the final argument must be non-negative".into());
    }
    let len = array.len() as i64;
    let start = if second < 0 {
        (len + second).max(0)
    } else {
        second.min(len)
    };
    // `start + third` is a CLIENT-supplied addition: a third argument of
    // i64::MAX used to wrap it negative and panic in the slice. Saturating
    // math clamps the end at the array's own length, which is what mongod
    // answers.
    let end = start.saturating_add(third).min(len);
    Ok(Bson::Array(array[start as usize..end as usize].to_vec()))
}

/// `$indexOfArray: [array, needle, start?, end?]`, -1 when absent.
fn eval_index_of_array(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Array(parts) = arg else {
        return Err("$indexOfArray requires an array argument".into());
    };
    if parts.len() < 2 || parts.len() > 4 {
        return Err("$indexOfArray takes 2 to 4 arguments".into());
    }
    let array = match eval_expression_ctx(ctx, &parts[0])? {
        Bson::Array(items) => items,
        Bson::Null => return Ok(Bson::Int32(-1)),
        other => {
            return Err(format!(
                "$indexOfArray requires an array as a first argument, found: {}",
                bson_type_word(&other)
            ))
        }
    };
    let needle = eval_expression_ctx(ctx, &parts[1])?;
    let start = match parts.get(2) {
        Some(v) => as_i64_exact(&eval_expression_ctx(ctx, v)?).unwrap_or(0),
        None => 0,
    };
    let end = match parts.get(3) {
        Some(v) => as_i64_exact(&eval_expression_ctx(ctx, v)?).unwrap_or(array.len() as i64),
        None => array.len() as i64,
    };
    if start < 0 || start > array.len() as i64 {
        return Ok(Bson::Int32(-1));
    }
    let end = (end.min(array.len() as i64)).max(start);
    for (i, item) in array
        .iter()
        .enumerate()
        .take(end as usize)
        .skip(start as usize)
    {
        if bson_equal_ordered(item, &needle) {
            return Ok(Bson::Int32(i as i32));
        }
    }
    Ok(Bson::Int32(-1))
}

/// `$range: [start, end, step?]`, integers, step must not be zero.
fn eval_range(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    let Bson::Array(parts) = arg else {
        return Err("$range requires an array argument".into());
    };
    if parts.len() < 2 || parts.len() > 3 {
        return Err("$range takes 2 or 3 arguments".into());
    }
    let start = as_i64_exact(&eval_expression_ctx(ctx, &parts[0])?)
        .ok_or("$range requires integer arguments")?;
    let end = as_i64_exact(&eval_expression_ctx(ctx, &parts[1])?)
        .ok_or("$range requires integer arguments")?;
    let step = match parts.get(2) {
        Some(v) => as_i64_exact(&eval_expression_ctx(ctx, v)?)
            .ok_or("$range requires integer arguments")?,
        None => 1,
    };
    if step == 0 {
        return Err("$range requires a non-zero step".into());
    }
    let mut out = Vec::new();
    let mut cur = start;
    while (step > 0 && cur < end) || (step < 0 && cur > end) {
        out.push(Bson::Int32(cur as i32));
        cur += step;
        if out.len() > 100_000_000 {
            return Err("$range result is too large".into());
        }
    }
    Ok(Bson::Array(out))
}

/// `$arrayToObject` over the two documented shapes: `[{k,v}]` and `[[k,v]]`.
fn array_to_object(pairs: Vec<Bson>) -> Result<Bson, String> {
    let mut out = Document::new();
    for pair in pairs {
        match pair {
            Bson::Document(d) => {
                let (Some(Bson::String(k)), Some(v)) = (d.get("k"), d.get("v")) else {
                    return Err("$arrayToObject requires {k, v} documents".into());
                };
                out.insert(k.clone(), v.clone());
            }
            Bson::Array(pair) => {
                let [Bson::String(k), v] = pair.as_slice() else {
                    return Err("$arrayToObject requires [key, value] pairs".into());
                };
                out.insert(k.clone(), v.clone());
            }
            Bson::Null => {}
            _ => return Err("$arrayToObject requires {k, v} documents".into()),
        }
    }
    Ok(Bson::Document(out))
}

fn strip_min_key(items: Vec<Bson>) -> Vec<Bson> {
    items.into_iter().filter(|v| v != &Bson::MinKey).collect()
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// MongoDB's type name for a value.
fn type_name(v: &Bson) -> &'static str {
    match v {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::Binary(_) => "binData",
        Bson::ObjectId(_) => "objectId",
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        Bson::Null => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::Decimal128(_) => "decimal",
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::Timestamp(_) => "timestamp",
        Bson::MinKey => "minKey",
        Bson::MaxKey => "maxKey",
        // Probed 9.0.9 with a raw OP_MSG client: aggregation `$type` reports
        // an explicit `undefined` as `"undefined"`. mongosh cannot send one
        // (it serialises JavaScript `undefined` as null), so no shell probe
        // reaches this.
        Bson::Undefined => "undefined",
        _ => "unknown",
    }
}

/// Render a value as a string for `$toString`.
/// `$toDecimal` / `$convert to "decimal"`, mongod's exact conversions:
/// ints and strings exactly; doubles through `Decimal128(double)`'s default
/// 15-digit quantization (probed: `$toDecimal` of 0.1 is 0.100000000000000,
/// not the exact binary expansion).
fn decimal_from_convert(v: &Bson) -> Result<Bson, String> {
    let view = match v {
        Bson::Int32(i) => crate::dec128::view_of_int(*i as i64),
        Bson::Int64(i) => crate::dec128::view_of_int(*i),
        Bson::Double(d) => crate::dec128::double_view_15(*d),
        Bson::String(s) => {
            let parsed: bson::Decimal128 = s.parse().map_err(|_| {
                format!(
                    "Failed to parse number '{s}' in $convert with no onError value: Failed to parse string to decimal"
                )
            })?;
            return Ok(Bson::Decimal128(parsed));
        }
        Bson::Boolean(b) => crate::dec128::view_of_int(*b as i64),
        Bson::Null => return Ok(Bson::Null),
        _ => return Err("unsupported conversion to decimal".into()),
    };
    dec_encode(&view)
        .map(Bson::Decimal128)
        .ok_or_else(|| "could not convert value to decimal".into())
}

// ---------------------------------------------------------------------------
// 8.3 EJSON conversion + extended $toString
// ---------------------------------------------------------------------------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(B64[(b[0] >> 2) as usize] as char);
        out.push(B64[(((b[0] & 0x03) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64[(((b[1] & 0x0f) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[(b[2] & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::new();
    for c in s.bytes().filter(|c| *c != b'\n' && *c != b'\r') {
        match c {
            b'=' => break,
            _ => {
                let idx = B64.iter().position(|x| *x == c)?;
                vals.push(idx as u32);
            }
        }
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for chunk in vals.chunks(4) {
        let n = chunk.len();
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
            *chunk.get(3).unwrap_or(&0),
        ];
        out.push(((b[0] << 2) | (b[1] >> 4)) as u8);
        if n > 2 {
            out.push((((b[1] & 0x0f) << 4) | (b[2] >> 2)) as u8);
        }
        if n > 3 {
            out.push((((b[2] & 0x03) << 6) | b[3]) as u8);
        }
    }
    Some(out)
}

/// The canonical 8-4-4-4-12 rendering of a 16-byte UUID.
fn uuid_canonical(bytes: &[u8]) -> Option<String> {
    if bytes.len() != 16 {
        return None;
    }
    let h: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Some(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

/// `$serializeEJSON`: BSON value -> its EJSON representation. `relaxed`
/// (the default) keeps JSON-native scalars as-is; canonical mode wraps
/// every typed scalar.
fn serialize_ejson(v: &Bson, relaxed: bool) -> Bson {
    let wrap = |name: &str, value: Bson| Bson::Document(doc! { name: value });
    match v {
        Bson::Double(d) => {
            if relaxed && d.is_finite() {
                v.clone()
            } else {
                let s = if d.is_nan() {
                    "NaN".to_string()
                } else if *d == f64::INFINITY {
                    "Infinity".to_string()
                } else if *d == f64::NEG_INFINITY {
                    "-Infinity".to_string()
                } else {
                    d.to_string()
                };
                wrap("$numberDouble", Bson::String(s))
            }
        }
        Bson::Int32(i) if !relaxed => wrap("$numberInt", Bson::String(i.to_string())),
        Bson::Int64(i) if !relaxed => wrap("$numberLong", Bson::String(i.to_string())),
        Bson::Decimal128(d) => wrap("$numberDecimal", Bson::String(d.to_string())),
        Bson::ObjectId(o) => wrap("$oid", Bson::String(o.to_hex())),
        Bson::DateTime(d) => {
            if relaxed {
                wrap(
                    "$date",
                    Bson::String(
                        d.try_to_rfc3339_string()
                            .unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".into()),
                    ),
                )
            } else {
                wrap(
                    "$date",
                    Bson::Document(doc! { "$numberLong": d.timestamp_millis().to_string() }),
                )
            }
        }
        Bson::Binary(b) => match (b.subtype, uuid_canonical(&b.bytes)) {
            (bson::spec::BinarySubtype::Uuid, Some(uuid)) => wrap("$uuid", Bson::String(uuid)),
            _ => wrap(
                "$binary",
                Bson::Document(doc! {
                    "base64": b64_encode(&b.bytes),
                    "subType": format!("{:x}", u8::from(b.subtype)),
                }),
            ),
        },
        Bson::RegularExpression(r) => wrap(
            "$regularExpression",
            Bson::Document(doc! { "pattern": r.pattern.clone(), "options": r.options.clone() }),
        ),
        Bson::Timestamp(t) => wrap(
            "$timestamp",
            Bson::Document(doc! { "t": t.time as i64, "i": t.increment as i64 }),
        ),
        Bson::MinKey => wrap("$minKey", Bson::Int32(1)),
        Bson::MaxKey => wrap("$maxKey", Bson::Int32(1)),
        Bson::Array(items) => {
            Bson::Array(items.iter().map(|x| serialize_ejson(x, relaxed)).collect())
        }
        Bson::Document(d) => {
            let mut out = Document::new();
            for (k, val) in d {
                out.insert(k.clone(), serialize_ejson(val, relaxed));
            }
            Bson::Document(out)
        }
        _ => v.clone(),
    }
}

/// One EJSON wrapper (`{$oid: …}`, `{$numberLong: …}`, …) back to BSON.
fn deserialize_ejson_wrapper(key: &str, val: &Bson) -> Result<Bson, String> {
    Ok(match key {
        "$oid" => Bson::ObjectId(
            bson::oid::ObjectId::parse_str(val.as_str().unwrap_or_default())
                .map_err(|_| "$oid must be a 24-character hex string".to_string())?,
        ),
        "$numberInt" => Bson::Int32(
            val.as_str()
                .unwrap_or_default()
                .parse()
                .map_err(|_| "$numberInt is not an integer".to_string())?,
        ),
        "$numberLong" => Bson::Int64(
            val.as_str()
                .unwrap_or_default()
                .parse()
                .map_err(|_| "$numberLong is not an integer".to_string())?,
        ),
        "$numberDouble" => Bson::Double(
            val.as_str()
                .unwrap_or_default()
                .parse()
                .map_err(|_| "$numberDouble is not a number".to_string())?,
        ),
        "$numberDecimal" => Bson::Decimal128(
            val.as_str()
                .unwrap_or_default()
                .parse()
                .map_err(|_| "$numberDecimal is not a decimal".to_string())?,
        ),
        "$uuid" => {
            let hex: String = val
                .as_str()
                .unwrap_or_default()
                .chars()
                .filter(|c| *c != '-')
                .collect();
            if hex.len() != 32 {
                return Err("$uuid must be a 36-character UUID string".into());
            }
            let mut bytes = Vec::with_capacity(16);
            for i in (0..32).step_by(2) {
                bytes.push(
                    u8::from_str_radix(&hex[i..i + 2], 16)
                        .map_err(|_| "$uuid is not a valid UUID".to_string())?,
                );
            }
            Bson::Binary(bson::Binary {
                subtype: bson::spec::BinarySubtype::Uuid,
                bytes,
            })
        }
        "$binary" => {
            let spec = val
                .as_document()
                .ok_or_else(|| "$binary must be an object".to_string())?;
            let bytes = b64_decode(spec.get_str("base64").unwrap_or_default())
                .ok_or_else(|| "$binary.base64 is not valid base64".to_string())?;
            let subtype = u8::from_str_radix(spec.get_str("subType").unwrap_or("00"), 16)
                .map_err(|_| "$binary.subType is not a hex byte".to_string())?;
            Bson::Binary(bson::Binary {
                subtype: bson::spec::BinarySubtype::from(subtype),
                bytes,
            })
        }
        "$date" => match val {
            Bson::String(s) => Bson::DateTime(
                DateTime::parse_rfc3339_str(s)
                    .map_err(|_| "$date is not an ISO-8601 string".to_string())?,
            ),
            Bson::Document(d) => Bson::DateTime(bson::DateTime::from_millis(
                d.get_str("$numberLong")
                    .unwrap_or_default()
                    .parse()
                    .map_err(|_| "$date.$numberLong is not an integer".to_string())?,
            )),
            Bson::DateTime(d) => Bson::DateTime(*d),
            _ => return Err("$date must be a string or {$numberLong}".into()),
        },
        "$timestamp" => {
            let spec = val
                .as_document()
                .ok_or_else(|| "$timestamp must be an object".to_string())?;
            let t = as_i64_exact(spec.get("t").unwrap_or(&Bson::Null))
                .ok_or_else(|| "$timestamp.t is not an integer".to_string())?;
            let i = as_i64_exact(spec.get("i").unwrap_or(&Bson::Null))
                .ok_or_else(|| "$timestamp.i is not an integer".to_string())?;
            Bson::Timestamp(bson::Timestamp {
                time: t as u32,
                increment: i as u32,
            })
        }
        "$regularExpression" => {
            let spec = val
                .as_document()
                .ok_or_else(|| "$regularExpression must be an object".to_string())?;
            Bson::RegularExpression(bson::Regex {
                pattern: spec.get_str("pattern").unwrap_or_default().to_string(),
                options: spec.get_str("options").unwrap_or_default().to_string(),
            })
        }
        "$minKey" => Bson::MinKey,
        "$maxKey" => Bson::MaxKey,
        other => {
            return Err(format!(
                "$deserializeEJSON found an unknown argument: {other}"
            ));
        }
    })
}

fn deserialize_ejson(v: &Bson) -> Result<Bson, String> {
    match v {
        Bson::Array(items) => Ok(Bson::Array(
            items
                .iter()
                .map(deserialize_ejson)
                .collect::<Result<_, _>>()?,
        )),
        Bson::Document(d) => {
            if d.len() == 1 {
                let (key, val) = d.iter().next().expect("one key");
                if key.starts_with('$') {
                    return deserialize_ejson_wrapper(key, val);
                }
            }
            let mut out = Document::new();
            for (k, val) in d {
                out.insert(k.clone(), deserialize_ejson(val)?);
            }
            Ok(Bson::Document(out))
        }
        _ => Ok(v.clone()),
    }
}

fn check_ejson_args(op: &str, arg: &Bson, allowed: &[&str]) -> Result<(), String> {
    let Bson::Document(spec) = arg else {
        return Err(format!(
            "{op} expects an object of named arguments but found: {}",
            type_name(arg)
        ));
    };
    for key in spec.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("{op} found an unknown argument: {key}"));
        }
    }
    Ok(())
}

fn eval_serialize_ejson(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    check_ejson_args("$serializeEJSON", arg, &["input", "relaxed", "onError"])?;
    let spec = arg.as_document().expect("checked");
    let input_expr = spec
        .get("input")
        .ok_or_else(|| "$serializeEJSON requires input".to_string())?;
    let relaxed = match spec.get("relaxed") {
        None => true,
        Some(Bson::Boolean(b)) => *b,
        Some(other) => {
            return Err(format!(
                "Unexpected value for relaxed: {}",
                describe_value_quoted(other)
            ))
        }
    };
    let input = eval_expression_ctx(ctx, input_expr)?;
    if matches!(input, Bson::Null) {
        return Ok(Bson::Null);
    }
    Ok(serialize_ejson(&input, relaxed))
}

fn eval_deserialize_ejson(ctx: &EvalContext<'_>, arg: &Bson) -> Result<Bson, String> {
    check_ejson_args("$deserializeEJSON", arg, &["input", "onError"])?;
    let spec = arg.as_document().expect("checked");
    let input_expr = spec
        .get("input")
        .ok_or_else(|| "$deserializeEJSON requires input".to_string())?;
    let input = eval_expression_ctx(ctx, input_expr)?;
    if matches!(input, Bson::Null) {
        return Ok(Bson::Null);
    }
    match deserialize_ejson(&input) {
        Ok(v) => Ok(v),
        Err(e) => match spec.get("onError") {
            Some(on_error) => eval_expression_ctx(ctx, on_error),
            None => Err(e),
        },
    }
}

/// `$toString`, including 8.3's object/array/regex/timestamp/MinKey forms.
/// A missing or null value renders as null, like mongod.
fn to_string_expr(v: &Bson) -> Result<Bson, String> {
    match v {
        Bson::Null => Ok(Bson::Null),
        _ => Ok(Bson::String(render_to_string(v))),
    }
}

/// A value as mongod prints it inside an error message (`"x"`, `{ a: 1 }`).
fn describe_value_quoted(v: &Bson) -> String {
    match v {
        Bson::String(s) => format!("\"{s}\""),
        Bson::Null => "null".into(),
        _ => render_to_string(v),
    }
}

fn render_to_string(v: &Bson) -> String {
    match v {
        Bson::String(s) => s.clone(),
        Bson::Double(d) => d.to_string(),
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        Bson::Boolean(b) => b.to_string(),
        Bson::ObjectId(o) => o.to_hex(),
        Bson::DateTime(d) => d
            .try_to_rfc3339_string()
            .unwrap_or_else(|_| "invalid date".to_string()),
        Bson::Decimal128(d) => d.to_string(),
        Bson::Binary(b) => match (b.subtype, uuid_canonical(&b.bytes)) {
            (bson::spec::BinarySubtype::Uuid, Some(uuid)) => uuid,
            _ => b64_encode(&b.bytes),
        },
        Bson::RegularExpression(r) => format!("/{}/{}", r.pattern, r.options),
        Bson::Timestamp(t) => format!("Timestamp({}, {})", t.time, t.increment),
        Bson::MaxKey => "MaxKey".into(),
        Bson::MinKey => "MinKey".into(),
        Bson::Array(_) | Bson::Document(_) => {
            let mut out = String::new();
            render_json_like(v, &mut out);
            out
        }
        other => other.to_string(),
    }
}

fn render_json_like(v: &Bson, out: &mut String) {
    match v {
        Bson::Document(d) => {
            out.push('{');
            for (i, (k, val)) in d.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                render_json_string(k, out);
                out.push(':');
                render_json_like(val, out);
            }
            out.push('}');
        }
        Bson::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                render_json_like(item, out);
            }
            out.push(']');
        }
        Bson::String(s) => render_json_string(s, out),
        Bson::ObjectId(o) => render_json_string(&o.to_hex(), out),
        Bson::DateTime(d) => render_json_string(
            &d.try_to_rfc3339_string().unwrap_or_else(|_| String::new()),
            out,
        ),
        Bson::Decimal128(d) => render_json_string(&d.to_string(), out),
        Bson::Binary(b) => render_json_string(&b64_encode(&b.bytes), out),
        Bson::RegularExpression(r) => {
            render_json_string(&format!("/{}/{}", r.pattern, r.options), out)
        }
        Bson::Timestamp(t) => {
            render_json_string(&format!("Timestamp({}, {})", t.time, t.increment), out)
        }
        Bson::MinKey => render_json_string("MinKey", out),
        Bson::MaxKey => render_json_string("MaxKey", out),
        Bson::Null => out.push_str("null"),
        Bson::Boolean(b) => out.push_str(if *b { "true" } else { "false" }),
        Bson::Double(d) => out.push_str(&d.to_string()),
        Bson::Int32(i) => out.push_str(&i.to_string()),
        Bson::Int64(i) => out.push_str(&i.to_string()),
        other => render_json_string(&other.to_string(), out),
    }
}

fn render_json_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out.push('"');
}

fn value_to_string(v: &Bson) -> String {
    match v {
        Bson::String(s) => s.clone(),
        Bson::Double(d) => d.to_string(),
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        Bson::Boolean(b) => b.to_string(),
        Bson::Null => "null".into(),
        Bson::ObjectId(o) => o.to_hex(),
        Bson::DateTime(d) => d
            .try_to_rfc3339_string()
            .unwrap_or_else(|_| "invalid date".to_string()),
        other => other.to_string(),
    }
}

enum TrimSide {
    Left,
    Right,
    Both,
}

/// `$trim`/`$ltrim`/`$rtrim: {input, chars?}`.
fn eval_trim(ctx: &EvalContext<'_>, arg: &Bson, side: TrimSide) -> Result<Bson, String> {
    let Bson::Document(spec) = arg else {
        return Err("trim requires a document argument".into());
    };
    let Some(input_expr) = spec.get("input") else {
        return Err("trim requires input".into());
    };
    let input = match eval_expression_ctx(ctx, input_expr)? {
        Bson::String(s) => s,
        Bson::Null => return Ok(Bson::Null),
        _ => return Err("trim input must be a string".into()),
    };
    let chars = match spec.get("chars") {
        None => String::new(),
        Some(v) => match eval_expression_ctx(ctx, v)? {
            Bson::String(s) => s,
            Bson::Null => return Ok(Bson::Null),
            _ => return Err("trim chars must be a string".into()),
        },
    };
    // mongod refuses a `chars` set over 4096 BYTES (probed 9.0.9 and
    // 9.0.9: 2048 two-byte characters are 4096 bytes and are accepted,
    // 2049 are 4098 bytes and are refused). Accepting it and trimming
    // anyway answers with a wrong VALUE, which is worse than a refusal.
    if chars.len() > 4096 {
        let name = match side {
            TrimSide::Left => "$ltrim",
            TrimSide::Right => "$rtrim",
            TrimSide::Both => "$trim",
        };
        return Err(format!(
            "{name} requires 'chars' to be not greater than 4096 bytes, got {} bytes instead.",
            chars.len()
        ));
    }
    let set: Vec<char> = if chars.is_empty() {
        " \t\n\r\u{0b}\u{0c}".chars().collect()
    } else {
        chars.chars().collect()
    };
    let trimmed = match side {
        TrimSide::Left => input.trim_start_matches(|c| set.contains(&c)),
        TrimSide::Right => input.trim_end_matches(|c| set.contains(&c)),
        TrimSide::Both => input.trim_matches(|c| set.contains(&c)),
    };
    Ok(Bson::String(trimmed.to_string()))
}
