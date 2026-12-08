//! The shape of an expression failure, and WHEN mongod raises it.
//!
//! mongod words an expression failure according to the moment it raised it
//! (probed on mongod 8.3.9 and mongod 9.0.8, 2026-12-07):
//!
//! * a SPEC failure -- the stage's specification is invalid -- is refused in
//!   the stage's own shape, *"Invalid $project :: caused by :: <reason>"*,
//!   and bare in the stages mongod does not validate ("$match"'s "$expr",
//!   "$replaceWith");
//! * an OPTIMIZE failure -- the expression reads nothing from the document,
//!   so mongod's optimizer folds it before the pipeline runs -- is reported
//!   as *"Failed to optimize pipeline :: caused by :: <reason>"*;
//! * a RUNTIME failure is the executor's: *"Executor error during aggregate
//!   command on namespace: <ns> :: caused by :: <reason>"*;
//! * a missing metadata is bare.
//!
//! The measurement that fixes every shape is in
//! `scripts/perf-campaign/results/2026-12-06/expression-errors.md`.

use bson::{doc, Bson, Document};

use crate::commands::aggregation::expression_error_code;

/// When mongod raises the failure.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum When {
    /// The stage's specification is invalid: mongod refuses it before the
    /// pipeline runs.
    Spec,
    /// The expression reads nothing from the document, so mongod's optimizer
    /// folds it before the pipeline runs.
    Optimize,
    /// The expression failed while it ran.
    Runtime,
    /// The reason is a metadata the query cannot have.
    Bare,
}

/// How a stage words its failures.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StageKind {
    /// "$project", "$addFields" and "$set": mongod validates the
    /// specification and words the failure in the stage's own shape.
    Spec,
    /// "$match"'s "$expr" and "$replaceWith": mongod words the failure bare.
    Runtime,
}

/// The stage kinds that mongod validates.
pub fn stage_kind(stage: &str) -> StageKind {
    match stage {
        "$project" | "$addFields" | "$set" => StageKind::Spec,
        _ => StageKind::Runtime,
    }
}

/// The messages mongod raises while it PARSES a specification (probed
/// 8.3.9 and 9.0.8). Every one of them is refused before the pipeline runs.
const SPEC_MESSAGES: &[&str] = &[
    "unknown operator: ",
    "Unsupported $meta field: ",
    "$hash expects an object of named arguments",
    "$hexHash expects an object of named arguments",
    "$serializeEJSON expects an object of named arguments",
    "$deserializeEJSON expects an object of named arguments",
    "$convert expects an object of named arguments",
    "Missing 'input' parameter to $hash",
    "Missing 'input' parameter to $hexHash",
    "The body function must be specified.",
    "The body function must be a constant expression",
    "The body function must evaluate to type string or code",
    "The args field must be specified.",
    "The args field must be of type array",
    "The lang field must be specified.",
    "Currently the only supported language specifier is 'js'.",
    "$function requires an object as an argument, found: ",
    "$sigmoid only supports numeric types, not ",
    "$dateFromString only supports an object as an argument",
    "invalid parameter: expected an object ($currentDate)",
    "$currentDate does not currently accept arguments",
    "$replaceOne requires an object as an argument, found: ",
    "$replaceAll requires an object as an argument, found: ",
    "$ifNull needs at least two arguments",
    "$log takes exactly",
    "Consider using $getField or $setField for a field path",
];

/// The refusals of the date-string parser.
///
/// They are not specification failures: mongod folds the operator that
/// carries them, so the failure is the optimizer's and keeps its shape
/// ("Failed to optimize pipeline :: caused by :: ...").
const DATE_MESSAGES: &[&str] = &[
    "Error parsing date string ",
    "an incomplete date/time string has been found, with elements missing: ",
];

/// The kind of failure a message is.
pub fn classify(message: &str) -> When {
    if message.starts_with("query requires ")
        && message.ends_with("metadata, but it is not available")
    {
        return When::Bare;
    }
    if SPEC_MESSAGES.iter().any(|p| message.starts_with(p)) {
        return When::Spec;
    }
    if DATE_MESSAGES.iter().any(|p| message.starts_with(p)) {
        return When::Runtime;
    }
    When::Runtime
}

/// mongod words an unknown operator its own way, per stage: "$project" says
/// "Unknown expression $X" (the code 31325), every other stage says
/// "Unrecognized expression '$X'" (the code 168).
pub fn unknown_operator(stage: &str, op: &str) -> String {
    if stage == "$project" {
        format!("Unknown expression {op}")
    } else {
        format!("Unrecognized expression '{op}'")
    }
}

/// The message the failure carries, in mongod's own words.
pub fn normalize(stage: &str, message: &str) -> String {
    match message.strip_prefix("unknown operator: ") {
        Some(op) => unknown_operator(stage, op),
        None => message.to_string(),
    }
}

/// The code the failure carries. The unknown operator's code depends on the
/// stage (31325 in "$project", 168 everywhere else).
pub fn code_for(stage: &str, message: &str) -> Option<(i32, &'static str)> {
    if message.starts_with("unknown operator: ") {
        return Some(if stage == "$project" {
            (31325, "Location31325")
        } else {
            (168, "Location168")
        });
    }
    expression_error_code(message)
}

/// The message mongod answers with, in its own shape.
pub fn errmsg(when: When, stage: &str, ns: &str, message: &str) -> String {
    match when {
        When::Bare => message.to_string(),
        When::Runtime => format!(
            "Executor error during aggregate command on namespace: {ns} :: caused by :: {message}"
        ),
        When::Optimize => {
            if stage == "$match" {
                // mongod optimizes a match's "$expr" on its own, so its
                // failure carries one more "caused by" (probed 8.3.9).
                format!(
                    "Failed to optimize pipeline :: caused by :: Failed to optimize expression :: caused by :: {message}"
                )
            } else {
                format!("Failed to optimize pipeline :: caused by :: {message}")
            }
        }
        When::Spec => match stage_kind(stage) {
            StageKind::Spec => format!("Invalid {stage} :: caused by :: {message}"),
            StageKind::Runtime => message.to_string(),
        },
    }
}

/// The reply mongod answers with.
pub fn failure(when: When, stage: &str, ns: &str, message: &str) -> Document {
    let message = normalize(stage, message);
    let (code, code_name) = code_for(stage, &message).unwrap_or((168, "Location168"));
    doc! {
        "ok": 0.0,
        "errmsg": errmsg(when, stage, ns, &message),
        "code": code,
        "codeName": code_name,
    }
}

/// The operators mongod's optimizer folds at optimize time.
///
/// The list is MEASURED, not guessed: every operator was probed on mongod
/// 8.3.9 and mongod 9.0.8 with a constant argument that fails, and the
/// answer's shape told whether mongod folded it ("Failed to optimize
/// pipeline") or ran it ("Executor error"). The record and its checker are
/// `scripts/perf-campaign/results/2026-12-06/expression-errors.md` and
/// `scripts/perf-campaign/check_expression_errors.py`.
pub const FOLDABLE: &[&str] = &[
    "$abs",
    "$acos",
    "$acosh",
    "$add",
    "$arrayElemAt",
    "$arrayToObject",
    "$asin",
    "$asinh",
    "$atan",
    "$atan2",
    "$atanh",
    "$binarySize",
    "$bitAnd",
    "$bitNot",
    "$bitOr",
    "$bitXor",
    "$bsonSize",
    "$ceil",
    "$concat",
    "$concatArrays",
    "$convert",
    "$cos",
    "$cosh",
    "$dateAdd",
    "$dateDiff",
    "$dateFromString",
    "$dateToString",
    "$dayOfMonth",
    "$dayOfWeek",
    "$dayOfYear",
    "$degreesToRadians",
    "$divide",
    "$exp",
    "$first",
    "$floor",
    "$hour",
    "$indexOfArray",
    "$indexOfBytes",
    "$indexOfCP",
    "$isoWeek",
    "$isoWeekYear",
    "$last",
    "$let",
    "$ln",
    "$log10",
    "$ltrim",
    "$mergeObjects",
    "$millisecond",
    "$minute",
    "$mod",
    "$month",
    "$multiply",
    "$objectToArray",
    "$pow",
    "$radiansToDegrees",
    "$reverseArray",
    "$round",
    "$rtrim",
    "$second",
    "$setDifference",
    "$setEquals",
    "$setIntersection",
    "$setIsSubset",
    "$setUnion",
    "$sigmoid",
    "$sin",
    "$sinh",
    "$size",
    "$slice",
    "$split",
    "$sqrt",
    "$strLenBytes",
    "$strLenCP",
    "$subtract",
    "$subtype",
    "$tan",
    "$tanh",
    "$toArray",
    "$toDate",
    "$toDecimal",
    "$toDouble",
    "$toInt",
    "$toLong",
    "$toLower",
    "$toObject",
    "$toObjectId",
    "$toUpper",
    "$toUUID",
    "$trim",
    "$trunc",
    "$tsIncrement",
    "$tsSecond",
    "$week",
    "$year",
];

fn is_foldable(op: &str) -> bool {
    FOLDABLE.contains(&op)
}

/// The operator node of an expression document, if it is one.
fn operator_node(d: &Document) -> Option<(&str, &Bson)> {
    if d.len() != 1 {
        return None;
    }
    let (k, v) = d.iter().next()?;
    if !k.starts_with('$') {
        return None;
    }
    Some((k.as_str(), v))
}

/// The arguments of an operator node: the array's items, or the named
/// arguments of an object argument.
fn arguments(arg: &Bson) -> Vec<&Bson> {
    match arg {
        Bson::Array(a) => a.iter().collect(),
        Bson::Document(d) => d.values().collect(),
        other => vec![other],
    }
}

/// True when the expression reads nothing from the document.
fn is_constant(node: &Bson) -> bool {
    match node {
        Bson::String(s) => !s.starts_with('$'),
        Bson::Array(a) => a.iter().all(is_constant),
        Bson::Document(d) => match operator_node(d) {
            // "$literal" is a literal, whatever it holds.
            Some(("$literal", _)) => true,
            Some((_op, arg)) => arguments(arg).iter().all(|v| is_constant(v)),
            None => d.values().all(is_constant),
        },
        _ => true,
    }
}

/// Fold one node: an expression that reads nothing from the document is
/// evaluated once, the way mongod's optimizer evaluates it, and a failure is
/// the failure of the whole command.
fn fold_node(node: &Bson) -> Result<(), String> {
    match node {
        Bson::Document(d) => {
            let Some((op, arg)) = operator_node(d) else {
                for v in d.values() {
                    fold_node(v)?;
                }
                return Ok(());
            };
            // "$literal" holds a literal and "$function" holds code: neither
            // is an expression mongod folds.
            if op == "$literal" || op == "$function" {
                return Ok(());
            }
            if is_foldable(op) && arguments(arg).iter().all(|v| is_constant(v)) {
                return kryptondb_core::expression::eval_expression(&Document::new(), node)
                    .map(|_| ());
            }
            // The argument of a single-expression operator ("$sum") is an
            // expression itself, so it is walked as well as the named
            // arguments of the others.
            fold_node(arg)?;
            for v in arguments(arg) {
                fold_node(v)?;
            }
            Ok(())
        }
        Bson::Array(a) => {
            for v in a {
                fold_node(v)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The expressions a stage's specification holds.
pub fn stage_expressions(stage: &str, spec: &Bson) -> Vec<Bson> {
    let mut out = Vec::new();
    let doc_of = |d: &Document| d.values().cloned().collect::<Vec<Bson>>();
    match stage {
        "$project" | "$addFields" | "$set" => {
            if let Some(d) = spec.as_document() {
                out.extend(doc_of(d));
            }
        }
        "$match" => {
            if let Some(e) = spec.as_document().and_then(|d| d.get("$expr")) {
                out.push(e.clone());
            }
        }
        "$replaceWith" => out.push(spec.clone()),
        "$replaceRoot" => {
            if let Some(e) = spec.as_document().and_then(|d| d.get("newRoot")) {
                out.push(e.clone());
            }
        }
        "$group" => {
            if let Some(d) = spec.as_document() {
                out.extend(doc_of(d));
            }
        }
        "$sortByCount" => out.push(spec.clone()),
        "$bucket" | "$bucketAuto" => {
            if let Some(d) = spec.as_document() {
                if let Some(g) = d.get("groupBy") {
                    out.push(g.clone());
                }
                if let Some(o) = d.get("output").and_then(|v| v.as_document()) {
                    out.extend(doc_of(o));
                }
            }
        }
        "$setWindowFields" => {
            if let Some(d) = spec.as_document() {
                if let Some(p) = d.get("partitionBy") {
                    out.push(p.clone());
                }
                if let Some(s) = d.get("sortBy").and_then(|v| v.as_document()) {
                    out.extend(doc_of(s));
                }
                if let Some(o) = d.get("output").and_then(|v| v.as_document()) {
                    out.extend(doc_of(o));
                }
            }
        }
        _ => {}
    }
    out
}

/// The operators whose ARGUMENT mongod validates while it parses the
/// stage, not while it runs it (probed on mongod 8.3.9 and mongod 9.0.8).
/// `$currentDate` takes an empty object: a non-object is the code 10065
/// and a non-empty object the code 9428201, and both are refused before
/// the pipeline reads a document.
fn check_parse_time_arguments(node: &Bson) -> Result<(), String> {
    match node {
        Bson::Document(d) => {
            let Some((op, arg)) = operator_node(d) else {
                for v in d.values() {
                    check_parse_time_arguments(v)?;
                }
                return Ok(());
            };
            if op == "$currentDate" {
                let Bson::Document(spec) = arg else {
                    return Err("invalid parameter: expected an object ($currentDate)".to_string());
                };
                if !spec.is_empty() {
                    return Err("$currentDate does not currently accept arguments".to_string());
                }
            }
            for v in arguments(arg) {
                check_parse_time_arguments(v)?;
            }
            Ok(())
        }
        Bson::Array(a) => {
            for v in a {
                check_parse_time_arguments(v)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Fold every stage's constant expressions, the way mongod's optimizer
/// does. The failure is the failure of the whole command, and it is raised
/// before the pipeline reads a document: mongod refuses a constant failure
/// even when the collection is empty (probed 8.3.9).
pub fn fold_pipeline(pipeline: &[Document]) -> Result<(), (String, String)> {
    for stage in pipeline {
        let Some((name, spec)) = stage.iter().next() else {
            continue;
        };
        for expr in stage_expressions(name, spec) {
            if let Err(e) = check_parse_time_arguments(&expr) {
                return Err((name.clone(), e));
            }
            if let Err(e) = fold_node(&expr) {
                return Err((name.clone(), e));
            }
        }
    }
    Ok(())
}
