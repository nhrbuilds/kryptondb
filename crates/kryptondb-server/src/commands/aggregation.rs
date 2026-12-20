//! Aggregation pipeline execution.
//!
//! The executor is independent of command dispatch: it takes a collection and
//! pipeline, applies the supported stages, and returns the result docs. The
//! `aggregate` handler below turns that into the wire cursor reply.

use bson::{doc, Bson, Document};
use kryptondb_core::collation::MongodCollator;
use kryptondb_core::document::{as_f64, encoded_key};
use kryptondb_core::watch::uuid_to_bson;
use kryptondb_core::Engine;
use std::collections::HashMap;

use super::change_stream;
use super::common::{
    apply_projection, apply_sort, as_i64, get_batch_size, get_db_from_body, let_bindings,
};
use crate::cursors::CursorStore;
use crate::router::map_engine_error;
use crate::session::{session_id, snapshot_for};

fn stage_reply(ns: &str, docs: Vec<Document>) -> Document {
    let batch: Vec<Bson> = docs.into_iter().map(Bson::Document).collect();
    doc! { "cursor": { "id": 0_i64, "ns": ns, "firstBatch": Bson::Array(batch) }, "ok": 1.0 }
}

fn stage_error(code: i32, code_name: &str, msg: String) -> Document {
    doc! { "ok": 0.0, "errmsg": msg, "code": code, "codeName": code_name }
}

/// mongod's refusal for a `$geoNear` operand that is not a point (probed
/// 9.0.9): the offending value is named in mongod's own rendering -- a
/// legacy array as a document keyed by the element's index.
fn invalid_geo_near_point(value: &Bson) -> Document {
    let rendered = match value {
        Bson::Array(items) => kryptondb_core::document::render_index_document(items),
        other => kryptondb_core::document::render_json_value(other),
    };
    stage_error(
        2,
        "BadValue",
        format!("invalid point provided to geo near query: {}", rendered),
    )
}

/// mongod's refusal of a `$geoNear` no index can serve.
///
/// Its plan enumerator describes the query it could not plan -- the namespace,
/// the geo field, the distance bound and the sphere flag -- then prints the
/// stage's sort, projection and the aggregation's collation before the
/// planner's own sentence (probed 9.0.9).
fn geo_near_plan_refusal(
    db: &str,
    coll: &str,
    key: &str,
    spec: &Document,
    spherical: bool,
    collation: Option<&MongodCollator>,
) -> Document {
    let collation_spec = match collation {
        None => doc! { "locale": "simple" },
        Some(collator) => doc! { "locale": collator.spec.locale.clone() },
    };
    stage_error(
        291,
        "NoQueryExecutionPlans",
        kryptondb_core::geo::geo_near_plan_refusal(
            &format!("{db}.{coll}"),
            key,
            spec.get("maxDistance").and_then(|value| value.as_f64()),
            spherical,
            None,
            None,
            Some(&collation_spec),
        ),
    )
}

/// The metadata/introspection stage names, which are only ever valid as the
/// FIRST stage (probed 9.0.9: anything else is 40602).
///
/// `introspection_stage` is the source of truth for what these stages DO; this
/// list exists only so a position check does not have to run a stage to know it
/// is one. `the_position_list_and_the_dispatcher_agree` in
/// `tests/introspection_stages.rs` pins the two together, in BOTH directions.
pub(crate) const INTROSPECTION_STAGES: [&str; 11] = [
    "$collStats",
    "$indexStats",
    "$planCacheStats",
    "$listSessions",
    "$listLocalSessions",
    "$listCatalog",
    "$listClusterCatalog",
    "$listSampledQueries",
    "$querySettings",
    "$queryStats",
    "$currentOp",
];

/// Every stage name the executor recognizes: the stages it dispatches
/// itself, the introspection stages (handled before it), and `$changeStream`
/// (handled before the pipeline runs). A name outside this list is mongod's
/// 40324 whether the pipeline runs or is only explained.
const KNOWN_STAGES: &[&str] = &[
    "$addFields",
    "$bucket",
    "$bucketAuto",
    "$changeStream",
    "$changeStreamSplitLargeEvent",
    "$count",
    "$densify",
    "$documents",
    "$facet",
    "$fill",
    "$geoNear",
    "$graphLookup",
    "$group",
    "$hint",
    "$limit",
    "$lookup",
    "$match",
    "$merge",
    "$out",
    "$project",
    "$rankFusion",
    "$redact",
    "$replaceRoot",
    "$replaceWith",
    "$sample",
    "$score",
    "$scoreFusion",
    "$set",
    "$setWindowFields",
    "$skip",
    "$sort",
    "$sortByCount",
    "$unionWith",
    "$unset",
    "$unwind",
];

/// mongod's refusal for a stage that may only lead a pipeline.
fn not_first_stage_error(name: &str) -> Document {
    stage_error(
        40602,
        "Location40602",
        format!("{name} is only valid as the first stage in a pipeline"),
    )
}

/// mongod applies the REST of the pipeline to an introspection stage's output
/// (probed 9.0.9: `[{$indexStats:{}}, {$project:{name:1}}]` projects).
///
/// Position-sensitive stages are checked against the whole pipeline here,
/// because the tail slice would make a trailing `$geoNear` or `$documents` look
/// like a first stage.
///
/// `batchSize` is deliberately NOT honoured: mongod returns the whole result in
/// `firstBatch` with cursor id 0 for an introspection pipeline, with or without
/// a tail, and `stage_reply` already matches that.
fn apply_introspection_tail(
    engine: &Engine,
    db: &str,
    coll: &str,
    ns: &str,
    reply: Document,
    tail: &[Document],
    collation: Option<&MongodCollator>,
    snapshot: Option<&kryptondb_core::DatabaseState>,
) -> Document {
    // An error reply — a namespace refusal, `$listSampledQueries` — has no
    // cursor. mongod returns it before applying anything (probed:
    // `[{$listSessions:{}}, {$project:{_id:1}}]` answers 73, not a projection).
    let Some(batch) = reply
        .get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("firstBatch").ok())
    else {
        return reply;
    };
    let docs: Vec<Document> = batch
        .iter()
        .filter_map(|b| b.as_document().cloned())
        .collect();

    for stage in tail {
        let Some((name, _)) = stage.iter().next() else {
            continue;
        };
        match name.as_str() {
            "$documents" => return not_first_stage_error("$documents"),
            "$geoNear" => {
                return stage_error(
                    40603,
                    "Location40603",
                    "$geoNear was not the first stage in the pipeline after optimization. \
                     Is optimization disabled or inhibited?"
                        .into(),
                )
            }
            other if INTROSPECTION_STAGES.contains(&other) => return not_first_stage_error(other),
            _ => {}
        }
    }

    // An unknown trailing stage is left to `run_pipeline`, which answers
    // mongod's 40324 "Unrecognized pipeline stage name" rather than dropping it.
    match run_pipeline(engine, db, coll, tail, Some(docs), collation, snapshot) {
        Ok(out) => stage_reply(ns, out),
        Err(e) => e,
    }
}

/// mongod's BSON type name (the words mongod prints in its error messages).
pub(crate) fn bson_type_name(v: &Bson) -> &'static str {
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

/// mongod's shell-style rendering of a BSON value inside an error message
/// (`$limit: "x"`, `$limit: 1.5`, `$limit: 1e+30`).
fn bson_repr(v: &Bson) -> String {
    match v {
        Bson::String(s) => format!("\"{s}\""),
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        Bson::Double(d) => {
            if d.is_finite() && d.abs() >= 1e21 {
                // mongod prints a large double in the exponent form.
                let e = format!("{d:e}");
                match e.split_once('e') {
                    Some((mantissa, exp)) if !exp.starts_with('-') => {
                        format!("{mantissa}e+{exp}")
                    }
                    _ => e,
                }
            } else {
                format!("{d}")
            }
        }
        Bson::Boolean(b) => b.to_string(),
        Bson::Null => "null".to_string(),
        Bson::Document(d) => {
            let inner = d
                .iter()
                .map(|(k, val)| format!("{k}: {}", bson_repr(val)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{{inner}}}")
        }
        Bson::Array(a) => {
            let inner = a.iter().map(bson_repr).collect::<Vec<_>>().join(", ");
            format!("[{inner}]")
        }
        other => format!("{other:?}"),
    }
}

/// Does this match specification search text (a `$text` clause anywhere in
/// its boolean tree, like mongod's query matcher)?
fn match_spec_has_text(spec: &Document) -> bool {
    spec.iter().any(|(k, v)| match k.as_str() {
        "$text" => true,
        "$and" | "$or" | "$nor" => v
            .as_array()
            .map(|a| {
                a.iter()
                    .any(|c| c.as_document().map(match_spec_has_text).unwrap_or(false))
            })
            .unwrap_or(false),
        _ => false,
    })
}

/// A `{$meta: <field>}` clause anywhere inside a stage specification.
fn find_meta_use(v: &Bson, out: &mut Vec<String>) {
    match v {
        Bson::Document(d) => {
            if d.len() == 1 {
                if let Some(Bson::String(field)) = d.get("$meta") {
                    out.push(field.clone());
                }
            }
            for (_, x) in d {
                find_meta_use(x, out);
            }
        }
        Bson::Array(items) => {
            for x in items {
                find_meta_use(x, out);
            }
        }
        _ => {}
    }
}

/// mongod's 40218 when a `$meta` asks for metadata the query does not
/// produce (probed 9.0.9). The `$sort` stage carries the planner's prefix;
/// every other consumer sees the bare message.
fn meta_unavailable(what: &str, sort_stage: bool) -> Document {
    let cause = format!("query requires {what}, but it is not available");
    let msg = if sort_stage {
        format!(
            "Failed to determine whether query system can provide a \
             DISTINCT_SCAN grouping :: caused by :: {cause}"
        )
    } else {
        cause
    };
    stage_error(40218, "Location40218", msg)
}

/// mongod's IDL checks a `$percentile`/`$median` spec at PARSE time, so a
/// malformed spec is a parse error with its own code, never a runtime
/// surprise. This walks an expression tree for those operators and
/// validates their specs.
fn validate_percentile_specs(spec: &Bson) -> Result<(), Document> {
    fn walk(v: &Bson, out: &mut Vec<(kryptondb_core::percentile::PercentileOp, Bson)>) {
        match v {
            Bson::Document(d) => {
                if d.len() == 1 {
                    let (k, arg) = d.iter().next().expect("one field");
                    match k.as_str() {
                        "$percentile" => {
                            out.push((
                                kryptondb_core::percentile::PercentileOp::Percentile,
                                arg.clone(),
                            ));
                            return;
                        }
                        "$median" => {
                            out.push((
                                kryptondb_core::percentile::PercentileOp::Median,
                                arg.clone(),
                            ));
                            return;
                        }
                        // A literal is data, not an expression.
                        "$literal" => return,
                        _ => {}
                    }
                }
                for (_, x) in d {
                    walk(x, out);
                }
            }
            Bson::Array(items) => {
                for x in items {
                    walk(x, out);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    walk(spec, &mut found);
    for (op, argument) in found {
        validate_percentile_operator(op.name(), &argument)?;
    }
    Ok(())
}

/// What a `$setWindowFields` output field must satisfy before the stage runs.
///
/// Every rule is a measured refusal (mongod 9.0.9):
///
/// * the rank family needs a top-level `sortBy` of exactly one field
///   (`5371602`), because a rank is the row's place in one order;
/// * `$shift`, `$derivative` and `$integral` need a `sortBy` at all (code 9);
/// * `documents` bounds need a `sortBy` unless both ends are `unbounded`
///   (`5339901`), while a fully unbounded window needs none;
/// * `range` bounds always need a `sortBy` of exactly one field (`5339902`);
/// * a percentile specification is checked by the percentile's own rules,
///   which carry codes of their own.
fn validate_window_output(
    op: &str,
    argument: &Bson,
    field: &Document,
    sort_fields: usize,
) -> Result<(), Document> {
    if matches!(op, "$rank" | "$denseRank" | "$documentNumber") && sort_fields != 1 {
        return Err(stage_error(
            5371602,
            "Location5371602",
            format!(
                "{op} must be specified with a top level sortBy expression with exactly one element"
            ),
        ));
    }
    if matches!(op, "$shift" | "$derivative" | "$integral") && sort_fields == 0 {
        return Err(stage_error(
            9,
            "FailedToParse",
            if op == "$shift" {
                "'$shift' requires a sortBy".to_string()
            } else {
                format!("{op} requires a sortBy")
            },
        ));
    }
    if matches!(op, "$percentile" | "$median") {
        validate_percentile_operator(op, argument)?;
    }
    let Some(window) = field.get("window").and_then(|v| v.as_document()) else {
        return Ok(());
    };
    if let Some(bounds) = window.get("documents").and_then(|v| v.as_array()) {
        let anchored = bounds
            .iter()
            .any(|bound| !matches!(bound, Bson::String(word) if word == "unbounded"));
        if anchored && sort_fields == 0 {
            return Err(stage_error(
                5339901,
                "Location5339901",
                "Document-based bounds require a sortBy".to_string(),
            ));
        }
    }
    if window.contains_key("range") && sort_fields != 1 {
        return Err(stage_error(
            5339902,
            "Location5339902",
            "Range-based bounds require sortBy a single field".to_string(),
        ));
    }
    Ok(())
}

/// One `$percentile` or `$median`'s specification, checked by its own rules.
fn validate_percentile_operator(op: &str, argument: &Bson) -> Result<(), Document> {
    use kryptondb_core::percentile::{parse_spec, PercentileOp};
    if argument.as_array().is_some() {
        return Err(stage_error(
            40237,
            "Location40237",
            format!("The {op} accumulator is a unary operator"),
        ));
    }
    let which = if op == "$median" {
        PercentileOp::Median
    } else {
        PercentileOp::Percentile
    };
    parse_spec(which, argument)
        .map_err(|e| stage_error(e.code, &percentile_code_name(e.code), e.message))?;
    Ok(())
}

/// mongod's codeName for the codes kryptondb raises: the IDL and type errors
/// carry their own names, everything else is a location code.
fn percentile_code_name(code: i32) -> String {
    match code {
        40414 => "IDLFailedToParse".to_string(),
        14 => "TypeMismatch".to_string(),
        2 => "BadValue".to_string(),
        146 => "ExceededMemoryLimit".to_string(),
        292 => "QueryExceededMemoryLimitNoDiskUseAllowed".to_string(),
        other => format!("Location{other}"),
    }
}

/// The ident mongod gives an index: "index-<uuid>".
///
/// mongod keeps a UUID per index; kryptondb derives one from the
/// collection's UUID and the index's name, so it is stable for the life of
/// the index and unique inside the collection.
fn index_ident(collection_uuid: &str, index_name: &str) -> String {
    // FNV-1a over the two strings, mixed into 16 bytes.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in collection_uuid
        .bytes()
        .chain(std::iter::once(b'/'))
        .chain(index_name.bytes())
    {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut b = [0u8; 16];
    let mut x = h | 1;
    for byte in b.iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *byte = x as u8;
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "index-{}-{}-{}-{}-{}",
        hex[0..4].join(""),
        hex[4..6].join(""),
        hex[6..8].join(""),
        hex[8..10].join(""),
        hex[10..16].join("")
    )
}

/// The window operators mongod knows (probed on mongod 9.0.9,
/// 2026-12-08): every one of them is accepted in a `$setWindowFields`
/// output, and anything else is refused with the code 9 ("Unrecognized
/// window function, $X").
const WINDOW_OPERATORS: &[&str] = &[
    "$addToSet",
    "$avg",
    "$bottom",
    "$bottomN",
    "$concatArrays",
    "$count",
    "$covariancePop",
    "$covarianceSamp",
    "$denseRank",
    "$derivative",
    "$documentNumber",
    "$expMovingAvg",
    "$first",
    "$firstN",
    "$integral",
    "$last",
    "$lastN",
    "$linearFill",
    "$locf",
    "$max",
    "$maxN",
    "$median",
    "$mergeObjects",
    "$min",
    "$minN",
    "$minMaxScaler",
    "$percentile",
    "$push",
    "$rank",
    "$setUnion",
    "$shift",
    "$stdDevPop",
    "$stdDevSamp",
    "$sum",
    "$top",
    "$topN",
];

/// mongod validates every stage's specification before the pipeline runs
/// (probed 9.0.9): a malformed stage is a loud error carrying mongod's own
/// code and message, never a silently skipped stage.
/// mongod's answer for the near family inside an aggregation (probed 9.0.9,
/// code 5626500). The `operationfor` is mongod's own spelling.
const NEAR_IN_AGGREGATION_MESSAGE: &str = "$geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.";

/// Does the pipeline carry a `$match` with a near operator in it?
fn pipeline_has_near_match(pipeline: &[Document]) -> bool {
    for stage in pipeline {
        for (name, spec) in stage {
            if name == "$match" {
                if spec
                    .as_document()
                    .is_some_and(kryptondb_core::document::filter_has_near_operator)
                {
                    return true;
                }
            }
            // A nested pipeline: `$lookup`'s and `$unionWith`'s "pipeline".
            if let Some(nested) = spec
                .as_document()
                .and_then(|d| d.get("pipeline"))
                .and_then(|p| p.as_array())
            {
                let stages: Vec<Document> = nested
                    .iter()
                    .filter_map(|v| v.as_document().cloned())
                    .collect();
                if pipeline_has_near_match(&stages) {
                    return true;
                }
            }
            // `$facet`: a pipeline per bucket.
            if name == "$facet" {
                if let Some(buckets) = spec.as_document() {
                    for bucket in buckets.values() {
                        if let Some(arr) = bucket.as_array() {
                            let stages: Vec<Document> = arr
                                .iter()
                                .filter_map(|v| v.as_document().cloned())
                                .collect();
                            if pipeline_has_near_match(&stages) {
                                return true;
                            }
                        }
                    }
                }
            }
        }
    }
    false
}

/// Whether a filter holds a `$where` anywhere mongod's query parser would
/// read one as an operator: at the top level, inside `$and`/`$or`/`$nor`,
/// or inside a field's `$elemMatch`/`$not` sub-query. A `$`-prefixed key in
/// a plain literal value is data, not an operator, and is not flagged.
fn filter_has_where(filter: &Document) -> bool {
    for (key, value) in filter {
        if key == "$where" {
            return true;
        }
        match key.as_str() {
            "$and" | "$or" | "$nor" => {
                if let Bson::Array(clauses) = value {
                    if clauses
                        .iter()
                        .filter_map(|c| c.as_document())
                        .any(filter_has_where)
                    {
                        return true;
                    }
                }
            }
            _ => {
                // A field value is an operator document only when its first
                // key is `$`-prefixed; otherwise it is compared literally.
                let Some(ops) = value.as_document() else {
                    continue;
                };
                if !ops
                    .keys()
                    .next()
                    .map(|k| k.starts_with('$'))
                    .unwrap_or(false)
                {
                    continue;
                }
                if ops.contains_key("$where") {
                    return true;
                }
                for op in ["$elemMatch", "$not"] {
                    if let Some(Bson::Document(inner)) = ops.get(op) {
                        if filter_has_where(inner) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn validate_pipeline_stages(pipeline: &[Document]) -> Result<(), Document> {
    // mongod's plan-level metadata rules (probed 9.0.9): a `$text` match is
    // only legal as the first stage (17313), and the text-score metadata a
    // `$meta: "textScore"` reads exists only in a text query (40218).
    let text_query = pipeline
        .first()
        .map(|s| {
            s.iter()
                .next()
                .map(|(k, v)| {
                    k == "$match" && v.as_document().map(match_spec_has_text).unwrap_or(false)
                })
                .unwrap_or(false)
        })
        .unwrap_or(false);
    let geo_query = pipeline
        .first()
        .map(|s| s.contains_key("$geoNear"))
        .unwrap_or(false);
    let search_query = pipeline
        .first()
        .map(|s| s.contains_key("$search"))
        .unwrap_or(false);

    for (i, stage) in pipeline.iter().enumerate() {
        if stage.len() != 1 {
            return Err(stage_error(
                40323,
                "Location40323",
                "A pipeline stage specification object must contain exactly one field.".to_string(),
            ));
        }
        let (name, spec) = stage.iter().next().expect("one field");
        // Every expression outside `$sort` that reads the text score needs
        // the text query too (probed 9.0.9: 40218, bare message).
        if name.as_str() != "$sort" {
            let mut metas = Vec::new();
            find_meta_use(spec, &mut metas);
            if metas.iter().any(|m| m == "textScore") && !text_query {
                return Err(meta_unavailable("text score metadata", false));
            }
        }
        match name.as_str() {
            "$match" => {
                if spec.as_document().is_none() {
                    return Err(stage_error(
                        15959,
                        "Location15959",
                        "the match filter must be an expression in an object".to_string(),
                    ));
                }
                // `$where` is a find-only query operator: mongod refuses it
                // anywhere in an aggregation `$match` (code 2, BadValue).
                if spec.as_document().map(filter_has_where).unwrap_or(false) {
                    return Err(stage_error(
                        2,
                        "BadValue",
                        "$where is not allowed in this context".to_string(),
                    ));
                }
                // Only an `$expr` holds expressions in a match.
                if let Some(expr) = spec.as_document().and_then(|d| d.get("$expr")) {
                    validate_percentile_specs(expr)?;
                }
                if i > 0 && spec.as_document().map(match_spec_has_text).unwrap_or(false) {
                    return Err(stage_error(
                        17313,
                        "Location17313",
                        "$match with $text is only allowed as the first pipeline stage".to_string(),
                    ));
                }
            }
            "$sort" => validate_sort_spec(spec, text_query, geo_query, search_query)?,
            "$group" => {
                if spec.as_document().is_none() {
                    return Err(stage_error(
                        15947,
                        "Location15947",
                        "a group's fields must be specified in an object".to_string(),
                    ));
                }
                if !spec.as_document().expect("document").contains_key("_id") {
                    return Err(stage_error(
                        15955,
                        "Location15955",
                        "a group specification must include an _id".to_string(),
                    ));
                }
            }
            "$project" => {
                let Some(obj) = spec.as_document() else {
                    return Err(stage_error(
                        15969,
                        "Location15969",
                        "$project specification must be an object".to_string(),
                    ));
                };
                if obj.is_empty() {
                    return Err(stage_error(
                        51272,
                        "Location51272",
                        "projection specification must have at least one field".to_string(),
                    ));
                }
                validate_percentile_specs(spec)?;
                check_path_collisions("$project", obj)?;
            }
            "$set" | "$addFields" => {
                let Some(obj) = spec.as_document() else {
                    return Err(stage_error(
                        40272,
                        "Location40272",
                        format!(
                            "{name} specification stage must be an object, got {}",
                            bson_type_name(spec)
                        ),
                    ));
                };
                validate_percentile_specs(spec)?;
                check_path_collisions(name, obj)?;
            }
            "$replaceWith" | "$replaceRoot" | "$bucket" | "$bucketAuto" | "$sortByCount" => {
                validate_percentile_specs(spec)?;
            }
            "$limit" => validate_count_stage("$limit", spec, 5107201)?,
            "$skip" => validate_count_stage("$skip", spec, 5107200)?,
            "$count" => match spec {
                Bson::String(s) if s.is_empty() => {
                    return Err(stage_error(
                        40157,
                        "Location40157",
                        "the count field must be a non-empty string".to_string(),
                    ));
                }
                Bson::String(s) if s.starts_with('$') => {
                    return Err(stage_error(
                        40158,
                        "Location40158",
                        "the count field cannot be a $-prefixed path".to_string(),
                    ));
                }
                Bson::String(_) => {}
                _ => {
                    return Err(stage_error(
                        40156,
                        "Location40156",
                        "the count field must be a non-empty string".to_string(),
                    ));
                }
            },
            "$unwind" => validate_unwind_spec(spec)?,
            "$setWindowFields" => {
                // Every refusal here is made while the stage is PARSED, so it
                // fires before a document is read and with the server's own
                // code.
                let Some(stage) = spec.as_document() else {
                    return Ok(());
                };
                let Some(output) = stage.get("output").and_then(|v| v.as_document()) else {
                    return Ok(());
                };
                let sort_fields = stage
                    .get("sortBy")
                    .and_then(|v| v.as_document())
                    .map(|sort| sort.len())
                    .unwrap_or(0);
                for (_field, specification) in output {
                    let Some(field) = specification.as_document() else {
                        continue;
                    };
                    let Some((op, argument)) = field.iter().next() else {
                        continue;
                    };
                    if !WINDOW_OPERATORS.contains(&op.as_str()) {
                        return Err(stage_error(
                            9,
                            "FailedToParse",
                            format!("Unrecognized window function, {op}"),
                        ));
                    }
                    validate_window_output(op, argument, field, sort_fields)?;
                }
            }
            other if KNOWN_STAGES.contains(&other) || INTROSPECTION_STAGES.contains(&other) => {}
            other => {
                return Err(stage_error(
                    40324,
                    "Location40324",
                    format!("Unrecognized pipeline stage name: '{other}'"),
                ));
            }
        }
    }
    // mongod's optimizer folds every expression that reads nothing from the
    // document, and a failure in such an expression fails the command before
    // the pipeline reads a document -- even when the collection is empty
    // (probed 9.0.9).
    if let Err((stage, message)) = crate::commands::expr_errors::fold_pipeline(pipeline) {
        let when = crate::commands::expr_errors::classify(&message);
        let when = if when == crate::commands::expr_errors::When::Runtime {
            crate::commands::expr_errors::When::Optimize
        } else {
            when
        };
        return Err(crate::commands::expr_errors::failure(
            when, &stage, "", &message,
        ));
    }
    Ok(())
}

/// `$sort`'s key specification (probed 9.0.9): an object with at least one
/// key, every direction 1 or -1 (a `$meta` expression is the only other
/// shape mongod accepts). Sort keys may not be `$`-prefixed field paths
/// (16410), and a `$meta` sort needs its metadata (40218).
fn validate_sort_spec(
    spec: &Bson,
    text_query: bool,
    geo_query: bool,
    search_query: bool,
) -> Result<(), Document> {
    let Some(obj) = spec.as_document() else {
        return Err(stage_error(
            15973,
            "Location15973",
            "the $sort key specification must be an object".to_string(),
        ));
    };
    if obj.is_empty() {
        return Err(stage_error(
            15976,
            "Location15976",
            "$sort stage must have at least one sort key".to_string(),
        ));
    }
    if obj.len() > 32 {
        return Err(stage_error(
            13103,
            "Location13103",
            "too many compound keys".to_string(),
        ));
    }
    for (key, value) in obj {
        if key.starts_with('$') {
            return Err(stage_error(
                16410,
                "Location16410",
                format!(
                    "Consider using $getField or $setField for a field path with '.' or \
                     '$'. :: caused by :: FieldPath field names may not start with '$', \
                     given '{key}'."
                ),
            ));
        }
        match value {
            Bson::Document(d) => {
                if d.len() != 1 || !d.contains_key("$meta") {
                    return Err(stage_error(
                        17312,
                        "Location17312",
                        "$meta is the only expression supported by $sort right now".to_string(),
                    ));
                }
                // The sort metas mongod knows (probed 9.0.9): anything else
                // is 31138, and each metadata-backed one needs its query.
                let meta = d.get("$meta").and_then(|v| v.as_str()).unwrap_or("");
                match meta {
                    "randVal" => {}
                    "textScore" => {
                        if !text_query {
                            return Err(meta_unavailable("text score metadata", true));
                        }
                    }
                    "geoNearDistance" => {
                        if !geo_query {
                            return Err(meta_unavailable("$geoNear distance metadata", true));
                        }
                    }
                    "searchScore" => {
                        if !search_query {
                            return Err(meta_unavailable("$search score metadata", true));
                        }
                    }
                    other => {
                        return Err(stage_error(
                            31138,
                            "Location31138",
                            format!("Illegal $meta sort: $meta: \"{other}\""),
                        ));
                    }
                }
            }
            Bson::String(_) | Bson::Boolean(_) | Bson::Null => {
                return Err(stage_error(
                    15974,
                    "Location15974",
                    format!(
                        "Illegal key in $sort specification: {key}: {}",
                        bson_repr(value)
                    ),
                ));
            }
            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_) => {
                let direction = match value {
                    Bson::Int32(i) => *i,
                    Bson::Int64(i) => *i as i32,
                    Bson::Double(d) if *d == 1.0 => 1,
                    Bson::Double(d) if *d == -1.0 => -1,
                    _ => 0,
                };
                if direction != 1 && direction != -1 {
                    return Err(stage_error(
                        15975,
                        "Location15975",
                        "$sort key ordering must be 1 (for ascending) or -1 (for descending)"
                            .to_string(),
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// `$limit` / `$skip`: a non-negative 64-bit integer (probed 9.0.9).
fn validate_count_stage(stage: &str, spec: &Bson, code: i32) -> Result<(), Document> {
    let code_name = format!("Location{code}");
    let fail = |reason: &str, in_clause: bool| {
        Err(stage_error(
            code,
            &code_name,
            format!(
                "invalid argument to {stage} stage: {reason}{} {stage}: {}",
                if in_clause { " in:" } else { ":" },
                bson_repr(spec)
            ),
        ))
    };
    match spec {
        Bson::Int32(i) if *i >= 0 => Ok(()),
        Bson::Int64(i) if *i >= 0 => Ok(()),
        Bson::Double(d)
            if d.is_finite() && d.fract() == 0.0 && *d >= 0.0 && *d <= i64::MAX as f64 =>
        {
            Ok(())
        }
        Bson::Int32(_) | Bson::Int64(_) => fail("Expected a non-negative number", true),
        Bson::Double(d) if !d.is_finite() || *d > i64::MAX as f64 => {
            fail("Cannot represent as a 64-bit integer", false)
        }
        Bson::Double(_) => fail("Expected an integer", false),
        _ => fail("Expected a number", true),
    }
}

/// `$unwind`'s specification: "$path" or {path, ...} (probed 9.0.9).
/// Write one field of an unwound document, at a possibly dotted path. A path
/// that cannot be written (it would have to pass through an array) is the
/// executor's refusal: mongod reports the field it could not create.
fn write_unwind_field(doc: &mut Document, path: &str, val: Bson) -> Result<(), Document> {
    kryptondb_core::document::set_dotted(doc, path, val).map_err(|e| {
        doc! {
            "ok": 0.0,
            "errmsg": e,
            "code": 28_i32,
            "codeName": "PathNotViable",
        }
    })
}

/// Two paths in one specification may not collide: `a` and `a.b` cannot both
/// be written, because the second writes inside the first. mongod refuses the
/// specification before it runs (Location31310).
fn check_path_collisions(stage: &str, spec: &Document) -> Result<(), Document> {
    let keys: Vec<&str> = spec.keys().map(|k| k.as_str()).collect();
    for (i, a) in keys.iter().enumerate() {
        for b in keys.iter().skip(i + 1) {
            if is_dotted_prefix(a, b) || is_dotted_prefix(b, a) {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": format!(
                        "Invalid {stage} :: caused by :: the specification names two paths that \
                         cannot both be written, '{a}' and '{b}'"
                    ),
                    "code": 31310_i32,
                    "codeName": "Location31310",
                });
            }
        }
    }
    Ok(())
}

/// Is `a` a strict dot-prefix of `b` (`a` / `a.b`, not `ab` / `a.b`)?
fn is_dotted_prefix(a: &str, b: &str) -> bool {
    b.len() > a.len() && b.starts_with(a) && b.as_bytes()[a.len()] == b'.'
}

fn validate_unwind_spec(spec: &Bson) -> Result<(), Document> {
    let path = match spec {
        Bson::String(s) => s.clone(),
        Bson::Document(d) => match d.get("path") {
            None => {
                return Err(stage_error(
                    28812,
                    "Location28812",
                    "no path specified to $unwind stage".to_string(),
                ))
            }
            Some(Bson::String(s)) => s.clone(),
            Some(other) => {
                return Err(stage_error(
                    28808,
                    "Location28808",
                    format!(
                        "expected a string as the path for $unwind stage, got {}",
                        bson_type_name(other)
                    ),
                ))
            }
        },
        other => {
            return Err(stage_error(
                15981,
                "Location15981",
                format!(
                    "expected either a string or an object as specification for \
                     $unwind stage, got {}",
                    bson_type_name(other)
                ),
            ))
        }
    };
    if path.is_empty() {
        return Err(stage_error(
            28812,
            "Location28812",
            "no path specified to $unwind stage".to_string(),
        ));
    }
    if !path.starts_with('$') {
        return Err(stage_error(
            28818,
            "Location28818",
            format!("path option to $unwind stage should be prefixed with a '$': {path}"),
        ));
    }
    Ok(())
}

/// The counters mongod reports are plain numbers (probed 9.0.9 and
/// 9.0.9: an Int64), not the three-field document of an unsigned counter.
fn counter_zero() -> Bson {
    Bson::Int64(0)
}

fn latency_block() -> Bson {
    Bson::Document(doc! {
        "latency": counter_zero(),
        "ops": counter_zero(),
        "queryableEncryptionLatencyMicros": counter_zero(),
    })
}

fn uuid_with_dashes(id: &str) -> String {
    if id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit()) {
        format!(
            "{}-{}-{}-{}-{}",
            &id[0..8],
            &id[8..12],
            &id[12..16],
            &id[16..20],
            &id[20..32]
        )
    } else {
        id.to_string()
    }
}

fn session_docs(engine: &Engine) -> Vec<Document> {
    // SHA-256 of the empty user name, base64, mongod's uid for an
    // unauthenticated session.
    const EMPTY_UID: &str = "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
    let now = Bson::DateTime(bson::DateTime::now());
    engine
        .session_ids()
        .into_iter()
        .map(|id| {
            doc! {
                "_id": { "id": uuid_with_dashes(&id), "uid": EMPTY_UID },
                "lastUse": now.clone(),
            }
        })
        .collect()
}

fn rank_fusion_stage(
    engine: &Engine,
    db: &str,
    coll: &str,
    _input: Vec<Document>,
    spec: &Bson,
    collation: Option<&MongodCollator>,
    snapshot: Option<&kryptondb_core::DatabaseState>,
) -> Result<Vec<Document>, Document> {
    let Some(spec) = spec.as_document() else {
        return Err(stage_error(
            40324,
            "Location40324",
            "$rankFusion requires a document".into(),
        ));
    };
    for k in spec.keys() {
        if k != "input" {
            return Err(stage_error(
                40415,
                "IDLUnknownField",
                format!("BSON field '$rankFusion.{k}' is an unknown field."),
            ));
        }
    }
    let pipelines = spec
        .get_document("input")
        .ok()
        .and_then(|i| i.get_document("pipelines").ok());
    let Some(pipelines) = pipelines else {
        return Err(stage_error(
            14,
            "TypeMismatch",
            "BSON field '$rankFusion.input.pipelines' is missing or not an object".into(),
        ));
    };
    let mut scores: HashMap<Vec<u8>, f64> = HashMap::new();
    let mut order: Vec<Vec<u8>> = Vec::new();
    let mut by_key: HashMap<Vec<u8>, Document> = HashMap::new();
    for (name, sub) in pipelines {
        let Some(arr) = sub.as_array() else {
            return Err(stage_error(
                14,
                "TypeMismatch",
                format!("BSON field '$rankFusion.input.pipelines.{name}' is not an array"),
            ));
        };
        let sub: Vec<Document> = arr
            .iter()
            .filter_map(|v| v.as_document().cloned())
            .collect();
        let ranked_start = sub
            .first()
            .and_then(|s| s.keys().next())
            .is_some_and(|k| matches!(k.as_str(), "$search" | "$vectorSearch" | "$geoNear"));
        let has_sort = sub.iter().any(|s| s.contains_key("$sort"));
        if !ranked_start && !has_sort {
            return Err(stage_error(
                9191100,
                "Location9191100",
                "Pipeline did not begin with a ranked stage and did not contain an explicit $sort stage. All subpipelines to the $rankFusion stage must begin with one of $search, $vectorSearch, $geoNear, or have a custom $sort in the pipeline.".into(),
            ));
        }
        let out = run_pipeline(engine, db, coll, &sub, None, collation, snapshot)?;
        for (i, d) in out.into_iter().enumerate() {
            let key = d
                .get("_id")
                .map(encoded_key)
                .unwrap_or_else(|| encoded_key(&Bson::Document(d.clone())));
            if !by_key.contains_key(&key) {
                by_key.insert(key.clone(), d);
                order.push(key.clone());
            }
            *scores.entry(key).or_insert(0.0) += 1.0 / (60.0 + (i + 1) as f64);
        }
    }
    let mut keys: Vec<Vec<u8>> = order;
    keys.sort_by(|a, b| {
        let sa = scores.get(a).copied().unwrap_or(0.0);
        let sb = scores.get(b).copied().unwrap_or(0.0);
        sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(keys.into_iter().filter_map(|k| by_key.remove(&k)).collect())
}

/// The metadata/introspection stages. They are only valid as the first stage
/// and never read the collection's documents. `None` means "not one of mine".
fn introspection_stage(
    engine: &Engine,
    db: &str,
    coll: &str,
    stage: &Document,
    ns: &str,
) -> Option<Document> {
    let (name, spec) = stage.iter().next()?;
    let reply = match name.as_str() {
        "$collStats" => {
            if coll.is_empty() {
                return Some(stage_error(
                    73,
                    "InvalidNamespace",
                    "$collStats must be run against a collection".into(),
                ));
            }
            let Some(count) = engine.count_documents(db, coll) else {
                return Some(stage_error(
                    26,
                    "NamespaceNotFound",
                    format!(
                        "Executor error during aggregate command on namespace: {ns} :: caused by :: Unable to retrieve count in $collStats stage :: caused by :: Collection [{ns}] not found."
                    ),
                ));
            };
            let mut out = doc! {
                "ns": ns,
                "host": "localhost",
                "localTime": Bson::DateTime(bson::DateTime::now()),
            };
            let requested = spec.as_document();
            let wants = |k: &str| requested.is_some_and(|d| d.contains_key(k));
            if wants("latencyStats") {
                out.insert(
                    "latencyStats",
                    Bson::Document(doc! {
                        "commands": latency_block(),
                        "reads": latency_block(),
                        "writes": latency_block(),
                        "transactions": latency_block(),
                    }),
                );
            }
            if wants("storageStats") {
                // The size comes from the collection's O(1) byte counter,
                // mongod reads the same number from its storage engine's
                // cached stats. Materializing every document to measure it
                // cost 859 ms on 500k documents (mongod: 33 ms).
                let size = engine.estimate_coll_bytes(db, coll);
                let indexes = engine.list_indexes(db, coll);
                let mut index_sizes = Document::new();
                for i in &indexes {
                    index_sizes.insert(i.name.clone(), 0_i32);
                }
                out.insert(
                    "storageStats",
                    Bson::Document(doc! {
                        "size": size as i64,
                        "count": count as i64,
                        "avgObjSize": size.checked_div(count).unwrap_or(0) as i64,
                        "numOrphanDocs": 0_i64,
                        "storageSize": size as i64,
                        "freeStorageSize": 0_i64,
                        "capped": false,
                        "nindexes": indexes.len() as i32,
                        "indexBuilds": Bson::Array(vec![]),
                        "totalIndexSize": 0_i64,
                        "indexSizes": Bson::Document(index_sizes),
                        "totalSize": size as i64,
                        "scaleFactor": 1_i32,
                    }),
                );
            }
            if wants("count") {
                out.insert("count", count as i64);
            }
            if wants("queryExecStats") {
                out.insert(
                    "queryExecStats",
                    Bson::Document(doc! {
                        "collectionScans": {
                            "total": counter_zero(),
                            "nonTailable": counter_zero(),
                        }
                    }),
                );
            }
            stage_reply(ns, vec![out])
        }
        "$indexStats" => {
            if coll.is_empty() {
                return Some(stage_error(
                    73,
                    "InvalidNamespace",
                    "{aggregate: 1} is not valid for '$indexStats'; a collection is required."
                        .into(),
                ));
            }
            let now = Bson::DateTime(bson::DateTime::now());
            let docs = engine
                .list_indexes(db, coll)
                .into_iter()
                .map(|i| {
                    doc! {
                        "name": i.name.clone(),
                        "key": i.key.clone(),
                        "host": "localhost",
                        "accesses": {
                            "ops": counter_zero(),
                            "since": now.clone(),
                        },
                        "spec": { "v": 2_i32, "key": i.key, "name": i.name },
                    }
                })
                .collect();
            stage_reply(ns, docs)
        }
        "$planCacheStats" => {
            // mongod's own refusals, in its own order (probed 9.0.9 and
            // 9.0.9): the stage's FIELDS are checked first -- only
            // 'allHosts' is a field it knows, and that one needs a sharded
            // cluster -- and the NAMESPACE after them.
            if let Some(Bson::Document(opts)) = stage.get("$planCacheStats") {
                for field in opts.keys() {
                    if field != "allHosts" {
                        return Some(stage_error(
                            9,
                            "FailedToParse",
                            format!(
                                "$planCacheStats parameters object may contain only 'allHosts' field. Found: {field}"
                            ),
                        ));
                    }
                }
                if opts.contains_key("allHosts") {
                    return Some(stage_error(
                        4503200,
                        "Location4503200",
                        "$planCacheStats stage supports allHosts parameter only for sharded clusters"
                            .into(),
                    ));
                }
            }
            if coll.is_empty() {
                return Some(stage_error(
                    73,
                    "InvalidNamespace",
                    "{aggregate: 1} is not valid for '$planCacheStats'; a collection is required."
                        .into(),
                ));
            }
            // The stage reads the collection's plan cache, so the
            // collection must exist (mongod's own failure).
            if engine.count_documents(db, coll).is_none() {
                return Some(stage_error(
                    50933,
                    "Location50933",
                    format!(
                        "Executor error during aggregate command on namespace: {ns} :: caused by :: collection '{ns}' does not exist"
                    ),
                ));
            }
            stage_reply(ns, vec![])
        }
        "$listSessions" => {
            if db != "config" || coll != "system.sessions" {
                return Some(stage_error(
                    73,
                    "InvalidNamespace",
                    "$listSessions may only be run against config.system.sessions".into(),
                ));
            }
            stage_reply(ns, session_docs(engine))
        }
        "$listLocalSessions" => {
            if !coll.is_empty() {
                return Some(stage_error(
                    73,
                    "InvalidNamespace",
                    "$listLocalSessions must be run against the database with {aggregate: 1}, not a collection".into(),
                ));
            }
            stage_reply(ns, session_docs(engine))
        }
        "$listCatalog" => {
            // mongod's spec must be an empty object (probed 9.0.9 and
            // 9.0.9), and the refusal comes before the namespace.
            if let Some(Bson::Document(opts)) = stage.get("$listCatalog") {
                if !opts.is_empty() {
                    return Some(stage_error(
                        6200600,
                        "Location6200600",
                        "The $listCatalog stage specification must be an empty object".into(),
                    ));
                }
            }
            if !coll.is_empty() {
                let uuid_str = engine.collection_uuid(db, coll).unwrap_or_default();
                let uuid = uuid_to_bson(&uuid_str).unwrap_or(Bson::String(uuid_str.clone()));
                let index_list = engine.list_indexes(db, coll);
                let indexes: Vec<Bson> = index_list
                    .iter()
                    .map(|i| {
                        Bson::Document(doc! {
                            "spec": { "v": 2_i32, "key": i.key.clone(), "name": i.name.clone() },
                            "ready": true,
                            "multikey": false,
                        })
                    })
                    .collect();
                // mongod names every index with an ident of its own and
                // lists them in "idxIdent" (probed 9.0.9).
                let mut idx_ident = Document::new();
                for i in &index_list {
                    idx_ident.insert(i.name.clone(), index_ident(&uuid_str, &i.name));
                }
                let doc = doc! {
                    "db": db,
                    "name": coll,
                    "type": "collection",
                    "md": {
                        "ns": ns,
                        "options": { "uuid": uuid.clone() },
                        "indexes": Bson::Array(indexes),
                    },
                    "ident": uuid_str,
                    "idxIdent": Bson::Document(idx_ident),
                    "ns": ns,
                };
                return Some(stage_reply(ns, vec![doc]));
            }
            if db != "admin" {
                return Some(stage_error(
                    73,
                    "InvalidNamespace",
                    "Collectionless $listCatalog must be run against the 'admin' database with {aggregate: 1}".into(),
                ));
            }
            let mut docs = Vec::new();
            for d in engine.list_databases() {
                for c in engine.list_collections(&d).unwrap_or_default() {
                    let uuid_str = engine.collection_uuid(&d, &c).unwrap_or_default();
                    let uuid = uuid_to_bson(&uuid_str).unwrap_or(Bson::String(uuid_str.clone()));
                    docs.push(doc! {
                        "db": d.clone(),
                        "name": c.clone(),
                        "type": "collection",
                        "md": { "ns": format!("{d}.{c}"), "options": { "uuid": uuid } },
                        "ident": uuid_str,
                        "ns": format!("{d}.{c}"),
                    });
                }
            }
            stage_reply(ns, docs)
        }
        "$listClusterCatalog" => {
            // The stage takes no field at all (probed 9.0.9), and
            // the refusal comes before the namespace.
            if let Some(Bson::Document(opts)) = stage.get("$listClusterCatalog") {
                if let Some(field) = opts.keys().next() {
                    return Some(stage_error(
                        40415,
                        "IDLUnknownField",
                        format!("BSON field '$listClusterCatalog.{field}' is an unknown field."),
                    ));
                }
            }
            if !coll.is_empty() {
                return Some(stage_error(
                    9621301,
                    "Location9621301",
                    "The $listClusterCatalog stage must run on a database, not a collection."
                        .into(),
                ));
            }
            // mongod's $listClusterCatalog lists every collection of the
            // CLUSTER -- on a standalone, of the server (probed 9.0.9 and
            // 9.0.9: one document per collection of every database).
            let mut docs = Vec::new();
            for d in engine.list_databases() {
                for c in engine.list_collections(&d).unwrap_or_default() {
                    let uuid = engine
                        .collection_uuid(&d, &c)
                        .and_then(|u| uuid_to_bson(&u))
                        .unwrap_or(Bson::Null);
                    // The collection's own options, the way mongod echoes
                    // them.
                    let options = engine.collection_options_echo(&d, &c).unwrap_or_default();
                    docs.push(doc! {
                        "ns": format!("{d}.{c}"),
                        "db": d.clone(),
                        "type": "collection",
                        "options": options,
                        "info": { "readOnly": false, "uuid": uuid },
                        "idIndex": { "v": 2_i32, "key": { "_id": 1_i32 }, "name": "_id_" },
                        "sharded": false,
                    });
                }
            }
            stage_reply(ns, docs)
        }
        "$listSampledQueries" => stage_error(
            20,
            "IllegalOperation",
            "$listSampledQueries is not supported on a standalone mongod".into(),
        ),
        "$querySettings" => {
            if !coll.is_empty() {
                return Some(stage_error(
                    73,
                    "InvalidNamespace",
                    "'$querySettings' can only be run with database or cluster-level aggregation {aggregate: 1}".into(),
                ));
            }
            stage_reply(ns, vec![])
        }
        "$queryStats" => {
            // mongod 9.0's stage takes NO options: any field is refused
            // with the code 40415 and the field's own path (probed 9.0.9).
            // The field is checked BEFORE the namespace: a stage with an
            // unknown field is refused with 40415 even on the wrong
            // database.
            if let Some(Bson::Document(opts)) = stage.get("$queryStats") {
                if let Some(field) = opts.keys().next() {
                    return Some(stage_error(
                        40415,
                        "IDLUnknownField",
                        format!("BSON field '$queryStats.{field}' is an unknown field."),
                    ));
                }
            }
            if db != "admin" || !coll.is_empty() {
                return Some(stage_error(
                    73,
                    "InvalidNamespace",
                    "$queryStats must be run against the 'admin' database with {aggregate: 1}"
                        .into(),
                ));
            }
            // The analyzer's documents: one per query shape it kept.
            stage_reply(ns, engine.query_stats_documents())
        }
        "$currentOp" => {
            // mongod checks the NAMESPACE first here, and the stage's
            // fields after it (probed 9.0.9).
            if db != "admin" || !coll.is_empty() {
                return Some(stage_error(
                    73,
                    "InvalidNamespace",
                    "$currentOp must be run against the 'admin' database with {aggregate: 1}"
                        .into(),
                ));
            }
            // The fields mongod knows (probed 9.0.9): allUsers,
            // idleSessions, idleConnections and localOps.
            if let Some(Bson::Document(opts)) = stage.get("$currentOp") {
                for field in opts.keys() {
                    if !matches!(
                        field.as_str(),
                        "allUsers" | "idleSessions" | "idleConnections" | "localOps"
                    ) {
                        return Some(stage_error(
                            40415,
                            "IDLUnknownField",
                            format!("BSON field '$currentOp.{field}' is an unknown field."),
                        ));
                    }
                }
            }
            // The connections the server has and the commands they run,
            // in mongod's shape (probed on mongod 9.0.9,
            // 2026-12-08): one document per connection.
            let host = crate::commands::meta::hostname();
            let mut docs = Vec::new();
            for conn in engine.connections() {
                let mut entry = doc! {
                    "type": "op",
                    "host": host.clone(),
                    "desc": format!("conn{}", conn.connection_id),
                    "currentQueue": Bson::Null,
                    "flowControlStats": {},
                    "isFromPriorityPortConnection": false,
                    "isFromUserConnection": true,
                    "lockStats": {},
                    "locks": {},
                    "ns": "",
                    "numYields": 0_i32,
                    "op": "none",
                    "opid": conn.connection_id as i64,
                    "queues": { "ingress": { "admissions": 0, "totalTimeQueuedMicros": 0_i64 } },
                    "redacted": false,
                    "type": "op",
                    "waitingForFlowControl": false,
                    "waitingForLock": false,
                };
                match &conn.running {
                    Some(op) => {
                        let running = op.started.elapsed();
                        entry.insert("active", true);
                        entry.insert("client", conn.client.clone());
                        entry.insert("clientMetadata", Bson::Document(Document::new()));
                        entry.insert("connectionId", conn.connection_id as i64);
                        entry.insert(
                            "currentOpTime",
                            bson::DateTime::from_system_time(op.started_at).to_string(),
                        );
                        entry.insert("op", "command");
                        entry.insert("ns", op.ns.clone());
                        entry.insert("command", op.body.clone());
                        entry.insert("microsecs_running", running.as_micros() as i64);
                        entry.insert("secs_running", running.as_secs() as i64);
                        entry.insert("opid", op.opid as i64);
                        entry.insert("numInterruptChecks", 0_i64);
                        entry.insert("priorityLowered", false);
                        entry.insert("threaded", true);
                        entry.insert("wasMarkedNonDeprioritizable", false);
                        // The session the command runs in, the way mongod
                        // reports it, and the query engine it used.
                        if let Some(lsid) = op.body.get("lsid") {
                            entry.insert("lsid", lsid.clone());
                        }
                        entry.insert("queryFramework", "classic");
                        entry.insert("effectiveUsers", Bson::Array(Vec::new()));
                    }
                    None => {
                        // An idle connection: mongod's own shape (probed
                        // 9.0.9): op "none", an empty namespace
                        // and an empty command.
                        entry.insert("active", true);
                        entry.insert("command", Bson::Document(Document::new()));
                        entry.insert("currentOpTime", bson::DateTime::now().to_string());
                    }
                }
                docs.push(entry);
            }
            stage_reply(ns, docs)
        }
        _ => return None,
    };
    Some(reply)
}

pub fn handle_aggregate(engine: &Engine, store: &CursorStore, body: &Document) -> Document {
    let coll = match body.get("aggregate") {
        Some(Bson::String(s)) => s.clone(),
        // `aggregate: 1` is a database-level pipeline (change streams).
        Some(Bson::Int32(1)) | Some(Bson::Int64(1)) => String::new(),
        _ => return doc! { "ok": 0.0, "errmsg": "missing collection", "code": 2_i32 },
    };
    let db = get_db_from_body(body);
    let ns = if coll.is_empty() {
        format!("{}.$cmd.aggregate", db)
    } else {
        format!("{}.{}", db, coll)
    };
    // `hint` is validated and resolved like mongod: an unknown index is a BadValue.
    let mut hint = if !coll.is_empty() {
        match crate::commands::crud::resolve_hint(engine, &db, &coll, body) {
            Ok(h) => h,
            Err(reply) => return reply,
        }
    } else {
        None
    };
    // mongod parses the whole pipeline before it runs any stage: a
    // malformed pipeline or stage is a loud error, never a silently
    // dropped stage (probed 9.0.9: a non-array pipeline and a non-object
    // stage element are both code 14, "Each element of the 'pipeline' array
    // must be an object").
    let pipeline: Vec<Document> = match body.get("pipeline") {
        Some(Bson::Array(arr)) => {
            let mut stages = Vec::with_capacity(arr.len());
            for element in arr {
                match element {
                    Bson::Document(d) => stages.push(d.clone()),
                    _ => {
                        return doc! {
                            "ok": 0.0,
                            "errmsg": "Each element of the 'pipeline' array must be an object",
                            "code": 14_i32,
                            "codeName": "TypeMismatch",
                        };
                    }
                }
            }
            stages
        }
        Some(_) => {
            return doc! {
                "ok": 0.0,
                "errmsg": "Each element of the 'pipeline' array must be an object",
                "code": 14_i32,
                "codeName": "TypeMismatch",
            };
        }
        None => {
            // mongod's IDL requires the field (probed 9.0.9: 40414).
            return doc! {
                "ok": 0.0,
                "errmsg": "BSON field 'aggregate.pipeline' is missing but a required field",
                "code": 40414_i32,
                "codeName": "IDLFailedToParse",
            };
        }
    };
    // `let` binds variables for `$expr`/expressions across the whole pipeline.
    let vars = let_bindings(body);
    let pipeline: Vec<Document> = if vars.is_empty() {
        pipeline
    } else {
        pipeline
            .into_iter()
            .map(|stage| {
                match kryptondb_core::document::apply_let_variables(&Bson::Document(stage), &vars) {
                    Bson::Document(d) => d,
                    _ => Document::new(),
                }
            })
            .collect()
    };
    // A `$match` holding `$text` carries the placement rules it does in
    // `find`, and a hint beside it is one of them (probed: a first-stage text
    // `$match` with a hint answers "text and hint not allowed in same query").
    // Only the FIRST stage can hold it — a `$text` anywhere else is refused
    // with 17313, which the stage validation below answers, so a later stage
    // is not examined here.
    if !coll.is_empty() {
        if let Some(Bson::Document(filter)) = pipeline.first().and_then(|s| s.get("$match")) {
            let placement = kryptondb_core::text::TextPlacement {
                natural_sort: false,
                hint: body.contains_key("hint"),
            };
            if let Err(refusal) = kryptondb_core::text::check_query_shape(
                filter,
                placement,
                engine.has_text_index(&db, &coll),
            ) {
                return doc! {
                    "ok": 0.0,
                    "errmsg": refusal.message(),
                    "code": refusal.code(),
                    "codeName": refusal.code_name(),
                };
            }
        }
    }
    // `$documents` must lead the pipeline (probed 9.0.9: 40602), and on a
    // collection it is refused outright (73). Position is checked first: mongod
    // answers 40602 for `[{$match:{}}, {$documents:[…]}]` on a collection, not 73.
    for (i, stage) in pipeline.iter().enumerate() {
        if !stage.contains_key("$documents") {
            continue;
        }
        if i > 0 {
            return not_first_stage_error("$documents");
        }
        if !coll.is_empty() {
            return doc! {
                "ok": 0.0,
                "errmsg": "'$documents' can only be run with database or cluster-level aggregation {aggregate: 1}",
                "code": 73_i32,
                "codeName": "InvalidNamespace",
            };
        }
    }
    // An introspection stage after the first is refused with mongod's 40602 —
    // it used to fall through to `run_pipeline` and answer a misleading 40324
    // "Unrecognized pipeline stage name".
    for stage in pipeline.iter().skip(1) {
        if let Some((name, _)) = stage.iter().next() {
            if INTROSPECTION_STAGES.contains(&name.as_str()) {
                return not_first_stage_error(name);
            }
        }
    }
    // Every stage's specification is validated up front, with mongod's own
    // codes and messages.
    if let Err(reply) = validate_pipeline_stages(&pipeline) {
        return reply;
    }
    // The near family needs a sort, and an aggregation cannot sort: mongod
    // refuses a `$match` that carries `$near`/`$nearSphere`/`$geoNear`
    // (probed 9.0.9, code 5626500), wherever the `$match` sits -- at the
    // head, inside `$and`, inside `$facet`, inside a `$lookup`'s pipeline
    // and inside a `$unionWith`'s pipeline.
    if pipeline_has_near_match(&pipeline) {
        return doc! {
            "ok": 0.0,
            "errmsg": NEAR_IN_AGGREGATION_MESSAGE,
            "code": 5626500_i32,
            "codeName": "Location5626500",
        };
    }
    // The operation's collation (the view's default is swapped in by the
    // executor's head when the namespace is a view, mismatch is 167).
    // It is parsed BEFORE the count fast path: a collation changes what a
    // string matches, so a count under one cannot ride the plain planner.
    // It is also parsed before the introspection dispatch, because a trailing
    // stage runs under it.
    let collation_choice = match super::crud::parse_collation(body) {
        Ok(c) => c,
        Err(reply) => return reply,
    };
    // The collation that governs the pipeline: an explicit one, or the
    // collection's (a view's, when the namespace is a view). A statement that
    // names `simple` overrides, so a collated view refuses it with 167.
    let collation = match engine.view_spec_of(&db, &coll, None) {
        Some(v) => match super::views::view_read_collation(&v, &collation_choice) {
            Ok(c) => c,
            Err(reply) => return reply,
        },
        None => engine.effective_collation(&db, &coll, None, &collation_choice),
    };
    // An introspection stage produces its own output and reads no collection,
    // but mongod applies the REST of the pipeline to it (probed 9.0.9). A
    // single-stage pipeline keeps the fast return.
    if let Some(stage) = pipeline.first() {
        if let Some(reply) = introspection_stage(engine, &db, &coll, stage, &ns) {
            if pipeline.len() == 1 {
                return reply;
            }
            let snapshot = snapshot_for(engine, body, &db);
            return apply_introspection_tail(
                engine,
                &db,
                &coll,
                &ns,
                reply,
                &pipeline[1..],
                collation.as_deref(),
                snapshot.as_deref(),
            );
        }
    }
    if let Some(reply) = change_stream::start_change_stream(engine, store, body, &ns, &pipeline) {
        return reply;
    }
    let snapshot = snapshot_for(engine, body, &db);
    // Fast path ONLY for genuine driver `count_documents` pipelines:
    // `[{$match}? {$skip}? {$limit}? {$group: {_id: null|1, n: {$sum: 1}}} {$project}?]`
    // and for a `$match` in front of a `$count`, a count is a count, and
    // counting through the pipeline would clone every document that matches
    // to count it. So 500k-1M doc counts stay O(index) without cloning
    // every doc, while real `$group` pipelines (grouping by `$field`,
    // summing fields, multiple accumulators) run through the full group
    // executor below.
    if let Some(PureCountPipeline {
        filter,
        skip: skip_n,
        limit: limit_n,
        id_val: pipeline_id_val,
        out_field,
        project,
        count_stage,
    }) = detect_pure_count_pipeline(&pipeline)
    {
        // The index-count fast path reads a real collection. A VIEW has
        // no collection state, so it must run through the resolver.
        if !engine.is_view(&db, &coll) {
            // The count runs the collection's own planner, so it only
            // takes a filter the planner understands: an invalid filter
            // (mongod's BadValue), a geo one (which needs the
            // collection's indexes) and a collation (which changes what a
            // string matches) all fall through to the pipeline, which
            // answers them the way mongod does.
            //
            // A `$text` predicate IS taken: the engine's count plans it
            // against the collection's text index and answers it from the
            // postings' candidates, and the pipeline's matcher admits the
            // same set (collection::filter_matches_extras rejects a
            // document that is not a candidate), so the count is the
            // pipeline's count without the collection scan.
            //
            // A collection with a DEFAULT collation is not taken: the
            // planner inherits that collation and a pipeline carries only
            // the command's, so the two would answer a string comparison
            // differently.
            let planner_takes_it =
                match engine.plan_query_extras(&db, &coll, snapshot.as_deref(), filter.as_ref()) {
                    Ok(extras) => {
                        extras.geo.is_none()
                            && (extras.text.is_none()
                                || engine
                                    .collection_default_collation(&db, &coll, snapshot.as_deref())
                                    .is_none())
                    }
                    Err(_) => false,
                };
            if planner_takes_it && collation.is_none() {
                let n = match engine.count_matching_collated_hinted_in(
                    &db,
                    &coll,
                    filter.as_ref(),
                    skip_n,
                    limit_n,
                    snapshot.as_deref(),
                    &kryptondb_core::collation::CollationChoice::Inherit,
                    hint.as_ref(),
                ) {
                    Ok(n) => n.unwrap_or(0) as i64,
                    Err(e) => return map_engine_error(e),
                };
                let out = if n == 0 {
                    Vec::new()
                } else {
                    // mongod's $group emits the constant _id and the
                    // accumulator field as an Int32 count (probed: $sum:1
                    // and $count both); its $count stage writes the count
                    // alone, under the field the stage names.
                    let mut d = Document::new();
                    if !count_stage {
                        d.insert("_id", pipeline_id_val.clone());
                    }
                    d.insert(out_field, count_value(n));
                    super::common::apply_projection(vec![d], project.as_ref())
                        .into_iter()
                        .map(Bson::Document)
                        .collect()
                };
                return doc! { "cursor": { "id": 0_i64, "ns": ns, "firstBatch": Bson::Array(out) }, "ok": 1.0 };
            }
        }
    }

    // `explain: true` is mongod's INLINE form of explain: the pipeline is
    // parsed and validated exactly as usual (a bad stage is an error either
    // way), but no stage runs and the reply is the plan the executor would
    // have used. `explain: false` runs normally.
    if matches!(body.get("explain"), Some(Bson::Boolean(true))) {
        if let Err(reply) = validate_pipeline_stages(&pipeline) {
            return reply;
        }
        return super::crud::explain_aggregate(engine, body, &db, &coll, &pipeline);
    }
    // Check any `$hint` stage in the pipeline so it takes effect at initial scan.
    if !coll.is_empty() {
        for st in &pipeline {
            if let Some(spec) = st.get("$hint") {
                match crate::commands::crud::resolve_hint_value(engine, &db, &coll, spec) {
                    Ok(h) => {
                        if hint.is_none() {
                            hint = Some(h);
                        }
                    }
                    Err(reply) => return reply,
                }
            }
        }
    }
    // Full pipeline execution via the shared executor (sub-pipelines from
    // $lookup/$unionWith/$facet/$graphLookup call the same function).
    let mut docs = match run_pipeline_hinted(
        engine,
        &db,
        &coll,
        &pipeline,
        None,
        collation.as_deref(),
        snapshot.as_deref(),
        hint.as_ref(),
    ) {
        Ok(d) => d,
        Err(reply) => return reply,
    };
    // Large results page through a stored cursor via getMore, like find,
    // an unbounded firstBatch would break drivers and memory bounds.
    let batch_size = get_batch_size(body);
    // The first batch is bounded by bytes too: a document-count batch of
    // wide documents could compose a reply past the wire cap, which has no
    // frame at all.
    let take = super::common::batch_len_docs(&docs, batch_size);
    if docs.len() > take {
        let rest = docs.split_off(take);
        let Some(id) = store.store_in(&ns, rest) else {
            return super::common::cursor_limit_reply();
        };
        // Session expiry kills this cursor (mongod's contract).
        if let Some(sid) = session_id(body) {
            store.tag_lsid(id, &sid);
        }
        let batch: Vec<Bson> = docs.into_iter().map(Bson::Document).collect();
        return doc! {
            "cursor": { "id": id, "ns": ns, "firstBatch": Bson::Array(batch) },
            "ok": 1.0,
        };
    }
    let batch: Vec<Bson> = docs.into_iter().map(Bson::Document).collect();
    doc! { "cursor": { "id": 0_i64, "ns": ns, "firstBatch": Bson::Array(batch) }, "ok": 1.0 }
}

/// Execute one pipeline. `input: None` reads the collection (snapshot-aware);
/// `Some(docs)` runs the stages over the given documents, that is how
/// sub-pipelines ($lookup, $unionWith, $facet, $graphLookup) execute.
/// `collation` is the operation's collator (or the outermost view's default,
/// swapped in at the head below); every string-comparing stage honors it.
///
/// Errors are already mongod-shaped reply documents.
pub fn run_pipeline(
    engine: &Engine,
    db: &str,
    coll: &str,
    pipeline: &[Document],
    input: Option<Vec<Document>>,
    collation: Option<&MongodCollator>,
    snapshot: Option<&kryptondb_core::DatabaseState>,
) -> Result<Vec<Document>, Document> {
    run_pipeline_hinted(engine, db, coll, pipeline, input, collation, snapshot, None)
}

pub fn run_pipeline_hinted(
    engine: &Engine,
    db: &str,
    coll: &str,
    pipeline: &[Document],
    input: Option<Vec<Document>>,
    collation: Option<&MongodCollator>,
    snapshot: Option<&kryptondb_core::DatabaseState>,
    hint: Option<&kryptondb_core::collection::IndexHint>,
) -> Result<Vec<Document>, Document> {
    // Sub-pipelines ($lookup/$unionWith/$facet/$graphLookup and views) run
    // through here too: validate every stage's spec before anything runs,
    // exactly like the top-level aggregate command does.
    validate_pipeline_stages(pipeline)?;
    // The namespace the aggregate runs against, for the executor-shaped error
    // messages (probed 9.0.9: a database-level pipeline reports
    // "<db>.$cmd.aggregate").
    let ns = if coll.is_empty() {
        format!("{db}.$cmd.aggregate")
    } else {
        format!("{db}.{coll}")
    };
    // A pipeline headed by $documents supplies its own input, no collection
    // read (db-level aggregate passes an empty collection name).
    let starts_documents = pipeline
        .first()
        .and_then(|st| st.iter().next())
        .map(|(k, _)| k == "$documents")
        .unwrap_or(false);
    // The view's effective collation, when the read resolves through a view:
    // it governs the WHOLE operation (mongod), not only the view's own
    // pipeline stages.
    let mut view_collation: Option<std::sync::Arc<MongodCollator>> = None;
    // Stages consumed by the streaming head (see the plain-collection arm).
    let mut skip_head = 0usize;
    let mut docs = match input {
        Some(d) => d,
        None if starts_documents => Vec::new(),
        None => {
            // A VIEW resolves through its definition chain; the pipeline
            // runs against the chain's source collection. The view's default
            // collation becomes the pipeline's collation, and an explicit
            // different one is mongod's 167, for $lookup/$unionWith/
            // $graphLookup foreign reads just as for the top-level aggregate.
            if let Some((source, view_pipeline)) =
                super::views::resolve_view_chain(engine, db, coll, snapshot)?
            {
                // The caller's collator is re-wrapped from its spec (same
                // spec = same collator) so the shared collation rule applies
                // unchanged.
                let owned: Option<std::sync::Arc<MongodCollator>> = match collation {
                    Some(c) => {
                        let spec_doc = c.spec.to_document();
                        kryptondb_core::collation::parse_collation(Some(&spec_doc)).map_err(|e| {
                            doc! { "ok": 0.0, "errmsg": e, "code": 2_i32, "codeName": "BadValue" }
                        })?
                    }
                    None => None,
                };
                let effective = match engine.view_spec_of(db, coll, snapshot) {
                    Some(v) => super::views::view_read_collation(
                        &v,
                        &kryptondb_core::collation::CollationChoice::from_option(owned.as_ref()),
                    )?,
                    None => owned,
                };
                view_collation = effective;
                run_pipeline(
                    engine,
                    db,
                    &source,
                    &view_pipeline,
                    None,
                    view_collation.as_deref(),
                    snapshot,
                )?
            } else {
                // mongod's streaming head: a pipeline opening with
                // [$match]?$group over a plain collection read feeds the
                // collection scan STRAIGHT into the hashagg, SBE streams
                // the scan; materializing every source document first cost
                // ~1s at 500k inputs before the first accumulator ran.
                // Only the plain live-collection path takes this (views
                // recurse above; $documents/sub-pipelines pass input).
                let head = group_head(pipeline);
                if let (None, Some((match_filter, project, gspec, consumed))) = (snapshot, head) {
                    let coll_state = engine.get_handle(db).and_then(|h| {
                        let g = h.read();
                        g.get_collection(coll)
                    });
                    if let Some(c) = coll_state.filter(|c| c.options.timeseries.is_none()) {
                        // The streaming head reads the collection straight
                        // into the hashagg, so it must reject an invalid
                        // `$match` itself: the `$match` STAGE below validates,
                        // and every find/count lane validates, but this path
                        // never did. Probed 9.0.9 — mongod raises the query
                        // error for an unknown operator, a bad `$regex` flag,
                        // an invalid pattern, a non-integer `$size`, a zero
                        // `$mod` divisor and a regex `$ne` operand; this path
                        // answered each of them (usually 0 documents) instead.
                        // The driver's `countDocuments` is exactly this
                        // pipeline, so the gap was reachable from any client.
                        if let Some(f) = match_filter {
                            if let Err(e) = kryptondb_core::document::validate_filter(f) {
                                return Err(crate::commands::common::filter_error_reply(e));
                            }
                        }
                        let extras = c
                            .plan_extras(match_filter)
                            .map_err(|e| map_engine_error(e.into()))?;
                        if let Some(err) = kryptondb_core::js::take_where_error() {
                            return Err(map_engine_error(kryptondb_core::EngineError::QueryPlan {
                                code: 139,
                                message: err,
                            }));
                        }
                        // Bind each arm to a concrete iterator; a plain
                        // `match` cannot unify filter::Filter with Values.
                        //
                        // mongod's group reads the raw document: the scan
                        // hands the stored records to the compiled key and
                        // accumulators, which resolve their field paths out
                        // of the bytes. A document is materialized only for
                        // the expression shapes that need the whole thing.
                        let grouped = match (match_filter, project) {
                            // The filter reads the record's BYTES: the byte
                            // matcher answers it without building the
                            // document, and the group then reads the same
                            // bytes. A `$match` in front of a `$group` used
                            // to materialize every document in the
                            // collection, the whole collection, to read one
                            // field out of each.
                            (Some(f), None) => {
                                // The INDEX lane first: when an index can
                                // narrow the filter, only its candidates are
                                // read, and each of them is re-checked with
                                // the byte matcher. A collection scan answers
                                // when no index applies.
                                let records = c.matching_records_hinted(
                                    Some(f),
                                    None,
                                    collation,
                                    &extras,
                                    hint,
                                );
                                execute_group_stage_from(
                                    records.iter().map(|d| Src::Bytes(d.as_ref())),
                                    gspec,
                                    collation,
                                )
                            }
                            (None, None) if hint.is_some() => {
                                let records =
                                    c.matching_records_hinted(None, None, collation, &extras, hint);
                                execute_group_stage_from(
                                    records.iter().map(|d| Src::Bytes(d.as_ref())),
                                    gspec,
                                    collation,
                                )
                            }
                            (None, None) => execute_group_stage_from(
                                c.documents.values().map(|d| Src::Bytes(d.as_ref())),
                                gspec,
                                collation,
                            ),
                            // A `$project` in front of the `$group`: the
                            // projection is evaluated over the record's
                            // bytes, so the record is never materialized
                            // and the group reads the projected fields.
                            (mf, Some(plan)) => {
                                let records =
                                    c.matching_records_hinted(mf, None, collation, &extras, hint);
                                // The group's fields are resolved out of the
                                // record's bytes, one by one: the projection
                                // never builds a document. A group that needs
                                // the WHOLE document (a `$top`, a
                                // `$percentile`) gets the materialized
                                // projection instead.
                                if group_reads_only_fields(gspec) {
                                    execute_group_stage_from(
                                        records.iter().map(|d| Src::Projected {
                                            raw: d.as_bytes(),
                                            plan: &plan,
                                        }),
                                        gspec,
                                        collation,
                                    )
                                } else {
                                    let mut projected: Vec<Src> = Vec::new();
                                    for d in &records {
                                        if kryptondb_core::deadline::exceeded() {
                                            break;
                                        }
                                        match project_record(d.as_bytes(), &plan) {
                                            Ok(p) => projected.push(Src::Owned(p)),
                                            Err(e) => {
                                                return Err(expression_stage_error(
                                                    e, &ns, "$group",
                                                ))
                                            }
                                        }
                                    }
                                    execute_group_stage_from(
                                        projected.into_iter(),
                                        gspec,
                                        collation,
                                    )
                                }
                            }
                        };
                        skip_head = consumed;
                        // An `$expr` runtime error in the head's `$match`
                        // is mongod's error, not a non-match: the scan
                        // recorded it and the command fails with it.
                        if let Some((_code, message)) = kryptondb_core::document::take_expr_error()
                        {
                            // An `$expr` failure is mongod's error, in the
                            // shape mongod reports it in (probed 9.0.9 and
                            // 9.0.9: the executor's).
                            return Err(expression_stage_error(message, &ns, "$match"));
                        }
                        match grouped {
                            Ok(d) => d,
                            Err((code, e)) => {
                                return Err(group_stage_error(code, e, &ns));
                            }
                        }
                    } else {
                        match engine.find_all_documents_in(db, coll, None, snapshot) {
                            Ok(d) => d,
                            Err(
                                kryptondb_core::EngineError::DatabaseNotFound(_)
                                | kryptondb_core::EngineError::CollectionNotFound(_, _),
                            ) => Vec::new(),
                            Err(e) => return Err(map_engine_error(e)),
                        }
                    }
                } else {
                    // The same streaming idea for a top-N. `[$match]? $sort
                    // [$skip]? [$limit]? [$project]?` reads the sort keys off
                    // each record's BYTES and keeps only what a top-k heap
                    // retains, so the documents are materialized AFTER the
                    // limit rather than before the sort. This is the
                    // `sort s:-1 limit 100` benchmark row.
                    //
                    // The engine answers `None` for every shape the byte lane
                    // cannot serve (a collation, a `$meta` sort term, a
                    // text/geo predicate, a time-series collection), and the
                    // parsed lane below takes those.
                    let page = match sort_head(pipeline) {
                        Some((mf, sort, skip, limit, project, consumed)) => {
                            match engine.find_sorted_page_arcs_hinted_in(
                                db, coll, mf, sort, skip, limit, snapshot, collation, hint,
                            ) {
                                Ok(Some(arcs)) => {
                                    let mut out: Vec<Document> =
                                        arcs.iter().map(|d| d.parse().clone()).collect();
                                    // Mirror the `$project` stage exactly: a
                                    // pure include/exclude spec takes the
                                    // structured path, anything else is
                                    // evaluated per document. Using only the
                                    // structured path silently dropped every
                                    // COMPUTED field.
                                    if let Some(p) = project {
                                        out = if is_pure_include_exclude(p) {
                                            super::common::apply_projection(out, Some(p))
                                        } else {
                                            project_expression(out, p, &ns)?
                                        };
                                    }
                                    skip_head = consumed;
                                    Some(out)
                                }
                                _ => None,
                            }
                        }
                        None => None,
                    };
                    match page {
                        Some(d) => d,
                        None => {
                            // The `$match` head: the filter is answered by the
                            // collection's own planner, so only the matches
                            // are materialized.
                            match match_head(
                                engine, db, coll, pipeline, snapshot, collation, &ns, hint,
                            ) {
                                Ok(Some((d, consumed))) => {
                                    skip_head = consumed;
                                    d
                                }
                                Ok(None) => {
                                    match engine.find_all_documents_collated_hinted_in(
                                        db,
                                        coll,
                                        None,
                                        snapshot,
                                        &kryptondb_core::collation::CollationChoice::Inherit,
                                        hint,
                                    ) {
                                        Ok(d) => d,
                                        Err(
                                            kryptondb_core::EngineError::DatabaseNotFound(_)
                                            | kryptondb_core::EngineError::CollectionNotFound(_, _),
                                        ) => Vec::new(),
                                        Err(e) => return Err(map_engine_error(e)),
                                    }
                                }
                                Err(reply) => return Err(reply),
                            }
                        }
                    }
                }
            }
        }
    };
    // A view's default collation governs every stage of the operation.
    let collation = view_collation.as_deref().or(collation);
    // A `$lookup` immediately followed by `$count` cannot change the count:
    // the stage answers exactly one document per input document. Record where
    // that happens so the join itself can be skipped -- the spec is still
    // validated and the foreign collection still read, so every error the
    // stage would have raised still surfaces.
    let count_after_lookup: Option<usize> = {
        let stages: Vec<&Document> = pipeline.iter().skip(skip_head).collect();
        (0..stages.len().saturating_sub(1)).find(|&i| {
            stages[i].keys().next().map(String::as_str) == Some("$lookup")
                && stages[i + 1].keys().next().map(String::as_str) == Some("$count")
        })
    };
    let mut seen_input_stage = false;
    for (stage_idx, stage) in pipeline.iter().skip(skip_head).enumerate() {
        // maxTimeMS: a stage never starts with an expired deadline (mongod
        // aborts the operation with code 50; the router turns the flag into
        // the error reply).
        if kryptondb_core::deadline::exceeded() {
            break;
        }
        let (stage_name, spec) = match stage.iter().next() {
            Some((k, v)) => (k.as_str(), v),
            None => continue,
        };
        match stage_name {
            "$rankFusion" => {
                docs = rank_fusion_stage(engine, db, coll, docs, spec, collation, snapshot)?;
            }
            "$score" => {
                // `$score` exposes a score for a preceding `$search`; kryptondb has
                // no scored stage, so asking for the text score is mongod's
                // "metadata not available" error and a constant is a no-op.
                if let Bson::Document(s) = spec {
                    if let Some(Bson::Document(meta)) = s.get("score") {
                        if meta.get_str("$meta") == Ok("textScore")
                            && docs.iter().all(|d| {
                                !d.contains_key(kryptondb_core::collection::TEXT_SCORE_FIELD)
                            })
                        {
                            return Err(doc! {
                                "ok": 0.0,
                                "errmsg": "query requires text score metadata, but it is not available",
                                "code": 40218_i32,
                                "codeName": "Location40218",
                            });
                        }
                    }
                }
            }
            "$scoreFusion" => {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": "All subpipelines to the $scoreFusion stage must begin with one of $search, $vectorSearch, or have a custom $score in the pipeline. Pipeline did not begin with a scored stage and did not contain an explicit $score stage.",
                    "code": 9402500_i32,
                    "codeName": "Location9402500",
                });
            }
            "$changeStreamSplitLargeEvent" => {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": "$changeStreamSplitLargeEvent can only be used in a $changeStream pipeline",
                    "code": 20_i32,
                    "codeName": "IllegalOperation",
                });
            }
            "$match" => {
                if let Bson::Document(m) = spec {
                    if let Err(e) = kryptondb_core::document::validate_filter(m) {
                        // An expression failure inside the filter is mongod's
                        // error, in the shape mongod reports it in (probed
                        // 9.0.9: a "$match" "$expr" is bare).
                        // A QUERY operator that mongod does not know keeps
                        // its own code (2, BadValue).
                        if m.contains_key("$expr")
                            && crate::commands::expr_errors::code_for("$match", &e).is_some()
                        {
                            return Err(expression_stage_error(e, &ns, "$match"));
                        }
                        return Err(crate::commands::common::filter_error_reply(e));
                    }
                    // A `$text` or geospatial predicate needs the
                    // collection's indexes: mongod fails the stage when the
                    // index it needs is missing.
                    //
                    // A pipeline fed its input has no collection to plan
                    // against: a db-scope introspection stage (`$currentOp`,
                    // `$queryStats`, `$listClusterCatalog`, ...) runs with an
                    // empty collection name, which `plan_query_extras` rejects
                    // outright. Filter the supplied documents directly.
                    let extras = if coll.is_empty() {
                        None
                    } else {
                        match engine.plan_query_extras(db, coll, snapshot, Some(m)) {
                            Ok(e) => Some(e),
                            Err(e) => return Err(map_engine_error(e)),
                        }
                    };
                    let plain = extras
                        .as_ref()
                        .is_none_or(|e| e.text.is_none() && e.geo.is_none());
                    let coll_ref = collation;
                    if plain {
                        kryptondb_core::js::with_where_scope(|| {
                            docs.retain(|d| {
                                kryptondb_core::document::matches_collated(d, m, coll_ref)
                            });
                        });
                        if let Some(err) = kryptondb_core::js::take_where_error() {
                            return Err(doc! {
                                "ok": 0.0,
                                "errmsg": err,
                                "code": 139_i32,
                                "codeName": "JSInterpreterFailure",
                            });
                        }
                    } else {
                        let extras = extras
                            .as_ref()
                            .expect("extras are planned whenever the collection is named");
                        kryptondb_core::js::with_where_scope(|| {
                            docs.retain(|d| {
                                kryptondb_core::collection::filter_matches_extras(
                                    d, m, None, extras,
                                )
                            });
                        });
                        if let Some(err) = kryptondb_core::js::take_where_error() {
                            return Err(doc! {
                                "ok": 0.0,
                                "errmsg": err,
                                "code": 139_i32,
                                "codeName": "JSInterpreterFailure",
                            });
                        }
                        // The text score travels with the document so a
                        // later `$project` can use `$meta: "textScore"`.
                        if let Some(plan) = &extras.text {
                            for d in docs.iter_mut() {
                                let score = kryptondb_core::collection::score_for(plan, d);
                                d.insert(
                                    kryptondb_core::collection::TEXT_SCORE_FIELD,
                                    Bson::Double(score),
                                );
                            }
                        }
                    }
                    // An `$expr` failure is mongod's error, not a
                    // non-match: the scan recorded it and the command fails
                    // with it (probed 9.0.9: the executor's
                    // shape).
                    if let Some((_code, message)) = kryptondb_core::document::take_expr_error() {
                        return Err(expression_stage_error(message, &ns, "$match"));
                    }
                }
            }
            "$geoNear" => {
                // `$geoNear` must be the first stage of the pipeline.
                let is_first = pipeline
                    .first()
                    .and_then(|st| st.iter().next())
                    .map(|(k, _)| k == "$geoNear")
                    .unwrap_or(false);
                if !is_first {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "$geoNear was not the first stage in the pipeline after optimization. Is optimization disabled or inhibited?",
                        "code": 40603_i32,
                        "codeName": "Location40603",
                    });
                }
                let Bson::Document(spec) = spec else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "$geoNear requires an object",
                        "code": 2_i32,
                        "codeName": "BadValue",
                    });
                };
                // mongod's own order of refusals for the stage's spec
                // (probed 9.0.9): the collection, then a missing `near`,
                // then the types of `key`, `distanceField` and `includeLocs`,
                // then the numbers, then `query`, then `collation`, then an
                // unknown argument, then the shape of the `near` itself,
                // and only then the index.
                if !engine
                    .list_collections(db)
                    .map(|names| names.iter().any(|name| name == coll))
                    .unwrap_or(false)
                {
                    return Err(stage_error(
                        26,
                        "NamespaceNotFound",
                        format!(
                            "$geoNear needs a collection to run, but {}.{} does not exist",
                            db, coll
                        ),
                    ));
                }
                let Some(near) = spec.get("near").cloned() else {
                    return Err(stage_error(
                        5860400,
                        "Location5860400",
                        "$geoNear requires a 'near' argument".to_string(),
                    ));
                };
                // The indexed field: a string, or absent -- then mongod uses
                // the collection's only geospatial index (probe 19 ran
                // $geoNear without a key).
                let key = match spec.get("key") {
                    None => engine
                        .only_geo_index_field(db, coll, snapshot)
                        .unwrap_or_default(),
                    Some(Bson::String(name)) => name.clone(),
                    Some(other) => {
                        return Err(stage_error(
                            14,
                            "TypeMismatch",
                            format!(
                            "$geoNear parameter 'key' must be of type string but found type: {}",
                            bson_type_name(other)
                        ),
                        ))
                    }
                };
                // `distanceField` and `includeLocs` are strings.
                if let Some(value) = spec.get("distanceField") {
                    if !matches!(value, Bson::String(_)) {
                        return Err(stage_error(
                            16606,
                            "Location16606",
                            "$geoNear requires that the 'distanceField' option is a String"
                                .to_string(),
                        ));
                    }
                }
                if let Some(value) = spec.get("includeLocs") {
                    if !matches!(value, Bson::String(_)) {
                        return Err(stage_error(
                            16607,
                            "Location16607",
                            "$geoNear requires that 'includeLocs' option is a String".to_string(),
                        ));
                    }
                }
                // The distances are numbers.
                if let Some(value) = spec.get("distanceMultiplier") {
                    if !matches!(value, Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_)) {
                        return Err(stage_error(
                            14,
                            "TypeMismatch",
                            "distanceMultiplier must be a number".to_string(),
                        ));
                    }
                }
                for field in ["maxDistance", "minDistance"] {
                    if let Some(value) = spec.get(field) {
                        if !matches!(value, Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_)) {
                            return Err(stage_error(
                                14,
                                "TypeMismatch",
                                format!("$geoNear requires ${} to evaluate to a number", field),
                            ));
                        }
                    }
                }
                // `query` is a filter document.
                let extra_query = match spec.get("query") {
                    None => None,
                    Some(Bson::Document(filter)) => Some(filter.clone()),
                    Some(_) => {
                        return Err(stage_error(
                            14,
                            "TypeMismatch",
                            "query must be an object".to_string(),
                        ))
                    }
                };
                // `collation` belongs to the aggregation, not to the stage.
                if spec.contains_key("collation") {
                    return Err(stage_error(
                        40227,
                        "Location40227",
                        "$geoNear does not accept the 'collation' parameter. Instead, specify a collation for the entire aggregation command.".to_string(),
                    ));
                }
                // An argument mongod does not know.
                const KNOWN_ARGUMENTS: [&str; 10] = [
                    "near",
                    "key",
                    "distanceField",
                    "includeLocs",
                    "spherical",
                    "maxDistance",
                    "minDistance",
                    "distanceMultiplier",
                    "query",
                    "uniqueDocs",
                ];
                // A parameter mongod used to take and now refuses by name
                // (probed 9.0.9): the answer is its own code and sentence.
                if spec.contains_key("limit") {
                    return Err(stage_error(
                        50858,
                        "Location50858",
                        "$geoNear no longer supports the 'limit' parameter. Use a $limit stage instead."
                            .to_string(),
                    ));
                }
                for name in spec.keys() {
                    if !KNOWN_ARGUMENTS.contains(&name.as_str()) {
                        return Err(stage_error(
                            2,
                            "BadValue",
                            format!("Unknown argument to $geoNear: {}", name),
                        ));
                    }
                }
                // The `near` itself: a GeoJSON point, or a legacy point -- an
                // array of two or three numbers, or an {x, y} object. The bool
                // marks a LEGACY point, which decides the index the stage can
                // ride and the unit of the distance.
                let (near_point, legacy_operand) = match &near {
                    Bson::Document(shape) => {
                        if shape.contains_key("type") {
                            match kryptondb_core::geo::parse_geometry(&near) {
                                Ok(kryptondb_core::geo::Geometry::Point(point)) => (point, false),
                                _ => return Err(invalid_geo_near_point(&near)),
                            }
                        } else {
                            match kryptondb_core::geo::parse_point_with_altitude(&near) {
                                Ok(point) => (point, true),
                                Err(_) => return Err(invalid_geo_near_point(&near)),
                            }
                        }
                    }
                    Bson::Array(items) if items.len() == 2 || items.len() == 3 => {
                        match kryptondb_core::geo::parse_point_with_altitude(&near) {
                            Ok(point) => (point, true),
                            Err(_) => return Err(invalid_geo_near_point(&near)),
                        }
                    }
                    Bson::Array(_) => return Err(invalid_geo_near_point(&near)),
                    _ => {
                        return Err(stage_error(
                            5860401,
                            "Location5860401",
                            "$geoNear requires near argument to be a GeoJSON object or a legacy point(array)".to_string(),
                        ))
                    }
                };
                // `spherical` is mongod's truthiness, not a boolean: only
                // `false`, a zero and `null` measure on the plane (probed
                // 9.0.9) -- every other value measures on the sphere.
                let spherical = match spec.get("spherical") {
                    None => false,
                    Some(Bson::Boolean(flag)) => *flag,
                    Some(Bson::Int32(value)) => *value != 0,
                    Some(Bson::Int64(value)) => *value != 0,
                    Some(Bson::Double(value)) => *value != 0.0,
                    Some(Bson::Decimal128(value)) => value
                        .to_string()
                        .parse::<f64>()
                        .map(|v| v != 0.0)
                        .unwrap_or(true),
                    Some(Bson::Null) => false,
                    Some(_) => true,
                };
                // The index the stage rides.
                let index_type = match engine.geo_index_for(db, coll, snapshot, &key) {
                    Ok(Some(t)) => t,
                    Ok(None) => {
                        // Without a `key` the stage rides the collection's only
                        // geospatial index, and mongod answers code 27 when
                        // there is not exactly one -- before it ever gets to
                        // the plan enumerator (probed 9.0.9).
                        if spec.get("key").is_none() {
                            let geo = engine.geo_index_fields(db, coll, snapshot);
                            let reason = match geo.first().map(|(_, kind)| *kind) {
                                None => "$geoNear requires a 2d or 2dsphere index, but none were found"
                                    .to_string(),
                                Some(kind) => format!(
                                    "There is more than one {} index on {}.{}; unsure which to use for $geoNear",
                                    kind.as_str(),
                                    db,
                                    coll
                                ),
                            };
                            return Err(stage_error(27, "IndexNotFound", reason));
                        }
                        return Err(geo_near_plan_refusal(
                            db, coll, &key, spec, spherical, collation,
                        ));
                    }
                    Err(e) => return Err(map_engine_error(e)),
                };
                // The operand and the index go together (probed 9.0.9): a
                // legacy pair rides a `2d` index -- or a `2dsphere` one with
                // `spherical: true` -- and a GeoJSON point rides a `2dsphere`
                // index. Anything else has no plan.
                let index_serves = matches!(
                    (index_type, legacy_operand, spherical),
                    (kryptondb_core::geo::GeoIndexType::TwoD, true, _)
                        | (kryptondb_core::geo::GeoIndexType::TwoDSphere, true, true)
                        | (kryptondb_core::geo::GeoIndexType::TwoDSphere, false, _)
                );
                if !index_serves {
                    return Err(geo_near_plan_refusal(
                        db, coll, &key, spec, spherical, collation,
                    ));
                }
                let multiplier = spec
                    .get("distanceMultiplier")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(1.0);
                let max_distance = spec.get("maxDistance").and_then(|v| v.as_f64());
                let min_distance = spec.get("minDistance").and_then(|v| v.as_f64());
                let distance_field = spec.get_str("distanceField").ok().map(|s| s.to_string());
                let include_locs = spec.get_str("includeLocs").ok().map(|s| s.to_string());
                if let Some(q) = &extra_query {
                    if let Err(e) = kryptondb_core::document::validate_filter(q) {
                        return Err(crate::commands::common::filter_error_reply(e));
                    }
                }
                // The distances, in the unit the index type implies.
                let mut scored: Vec<(Document, f64)> = Vec::new();
                for doc in docs.into_iter() {
                    if let Some(q) = &extra_query {
                        if !kryptondb_core::document::matches(&doc, q) {
                            continue;
                        }
                    }
                    // The point fast path: no full-document clone per
                    // measured document (a $geoNear over 10k docs cloned the
                    // whole corpus per query through document_geometry).
                    let Some(point) = kryptondb_core::geo::document_point(&doc, &key) else {
                        continue;
                    };
                    // The distance UNIT follows the OPERAND and the index
                    // (probed 9.0.9): a planar `2d` index measures in
                    // coordinate units, a sphere in radians -- the S2 angle,
                    // precise for the tiny angles -- and a `2dsphere` index
                    // with a GeoJSON point measures in metres.
                    let distance = match (index_type, legacy_operand, spherical) {
                        (kryptondb_core::geo::GeoIndexType::TwoD, true, false) => {
                            kryptondb_core::geo::planar_distance(point, near_point)
                        }
                        (kryptondb_core::geo::GeoIndexType::TwoDSphere, false, _) => {
                            kryptondb_core::geo::s2_point_distance_rad(point, near_point)
                                * kryptondb_core::geo::EARTH_RADIUS_METERS
                        }
                        _ => {
                            // The legacy pair on the sphere measures in RADIANS,
                            // and mongod's value is the angle in metres divided
                            // back by the radius -- the round trip is what makes
                            // the last digits agree (probed 9.0.9: the bare
                            // angle is three ULP off on some points).
                            kryptondb_core::geo::legacy_point_distance_rad(point, near_point)
                        }
                    } * multiplier;
                    if let Some(max) = max_distance {
                        if distance > max {
                            continue;
                        }
                    }
                    if let Some(min) = min_distance {
                        if distance < min {
                            continue;
                        }
                    }
                    scored.push((doc, distance));
                }
                // Nearest first.
                scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                docs = scored
                    .into_iter()
                    .map(|(mut doc, distance)| {
                        if let Some(field) = &distance_field {
                            doc.insert(field.clone(), Bson::Double(distance));
                        }
                        if let Some(field) = &include_locs {
                            // The location as it is stored in the document.
                            let raw = kryptondb_core::document::get_path_values(&doc, &key)
                                .first()
                                .map(|v| (*v).clone());
                            if let Some(raw) = raw {
                                doc.insert(field.clone(), raw);
                            }
                        }
                        doc
                    })
                    .collect();
            }
            "$sort" => {
                // The spec shape is validated up front (validate_pipeline_
                // stages) with mongod's own codes; this arm only executes.
                if let Bson::Document(sd) = spec {
                    // `{$meta: "geoNearDistance"}` orders by the distance
                    // the first stage's $geoNear measured, mongod sorts the
                    // meta descending (probed 9.0.9). The distances already
                    // sit on the documents in $geoNear's distanceField.
                    let mut sort_spec = sd.clone();
                    if sort_spec.values().any(|v| {
                        v.as_document()
                            .and_then(|d| d.get("$meta"))
                            .and_then(|m| m.as_str())
                            == Some("geoNearDistance")
                    }) {
                        let distance_field = pipeline
                            .first()
                            .and_then(|st| st.get("$geoNear"))
                            .and_then(|g| g.as_document())
                            .and_then(|g| g.get("distanceField"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        sort_spec = Document::new();
                        for (key, value) in sd {
                            let is_geo = value
                                .as_document()
                                .and_then(|d| d.get("$meta"))
                                .and_then(|m| m.as_str())
                                == Some("geoNearDistance");
                            if is_geo {
                                sort_spec.insert(distance_field.clone(), -1_i32);
                            } else {
                                sort_spec.insert(key.clone(), value.clone());
                            }
                        }
                    }
                    // The per-operation budget: a full sort materializes its
                    // input; kryptondb never spills, so an over-budget sort fails
                    // with the sorter's 292 (mongod 8.3 spills instead, the
                    // designed difference, see stage_memory).
                    let budget = crate::stage_memory::limit();
                    if budget > 0 {
                        let mut bytes: i64 = 0;
                        for d in &docs {
                            bytes += crate::stage_memory::sbe_doc_size(d);
                            if bytes >= budget as i64 {
                                return Err(stage_error(
                                    292,
                                    "QueryExceededMemoryLimitNoDiskUseAllowed",
                                    crate::stage_memory::sort_budget_error(budget).1,
                                ));
                            }
                        }
                    }
                    docs = kryptondb_core::collection::apply_sort_collated(
                        docs,
                        Some(&sort_spec),
                        collation,
                    );
                }
            }
            "$project" => {
                if let Bson::Document(p) = spec {
                    // Aggregation $project carries computed fields, unlike
                    // find's 0/1 projections. A pure include/exclude spec
                    // takes the structured path; anything else is evaluated
                    // per document ($$REMOVE and missing field paths omit
                    // the field, exactly like mongod).
                    if is_pure_include_exclude(p) {
                        if let Err(e) = kryptondb_core::document::validate_projection(p) {
                            return Err(doc! {
                                "ok": 0.0,
                                "errmsg": e,
                                "code": 2_i32,
                                "codeName": "BadValue"
                            });
                        }
                        docs = apply_projection(docs, Some(p));
                    } else {
                        docs = project_expression(docs, p, &ns)?;
                    }
                }
            }
            "$skip" => {
                // MongoDB rejects non-numeric $skip/$limit instead of
                // silently skipping the stage (codes 15957/15958).
                let Some(n) = as_i64(spec) else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "invalid $skip stage value",
                        "code": 15957_i32,
                        "codeName": "Location15957",
                    });
                };
                docs = docs.into_iter().skip(n.max(0) as usize).collect();
            }
            "$limit" => {
                let Some(n) = as_i64(spec) else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "invalid $limit stage value",
                        "code": 15958_i32,
                        "codeName": "Location15958",
                    });
                };
                docs.truncate(n.max(0) as usize);
            }
            "$group" => {
                if let Bson::Document(gspec) = spec {
                    match execute_group_stage(docs, gspec, collation) {
                        Ok(d) => docs = d,
                        Err((code, e)) => {
                            return Err(group_stage_error(code, e, &ns));
                        }
                    }
                }
            }
            "$count" => {
                // MongoDB: the argument must be a non-empty string that does
                // not start with '$' (40156/40157), not a silent fallback.
                let name = match spec {
                    Bson::String(s) if !s.is_empty() && !s.starts_with('$') => s.clone(),
                    Bson::String(_) => {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": "the count field cannot be an empty string",
                            "code": 40157_i32,
                            "codeName": "Location40157",
                        });
                    }
                    other => {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": format!(
                                "$count requires a 'string' argument, but found: {:?}",
                                other
                            ),
                            "code": 40156_i32,
                            "codeName": "Location40156",
                        });
                    }
                };
                // mongod's $count answers an Int32 (probed 9.0.9).
                let n = docs.len() as i32;
                if n == 0 {
                    docs = Vec::new();
                } else {
                    docs = vec![doc! { name.clone(): n }];
                }
            }
            "$unwind" => {
                // Both forms: "$path" and {path, includeArrayIndex,
                // preserveNullAndEmptyArrays}. MongoDB drops missing/null/
                // scalar/empty-array documents unless the preserve flag is
                // set; includeArrayIndex names a field receiving the element
                // position (null when the doc was preserved unwound).
                let (field, index_field, preserve) = match spec {
                    Bson::String(s) => (s.trim_start_matches('$').to_string(), None, false),
                    Bson::Document(d) => {
                        let Some(Bson::String(p)) = d.get("path") else {
                            return Err(doc! {
                                "ok": 0.0,
                                "errmsg": "$unwind requires a path",
                                "code": 28812_i32,
                                "codeName": "Location28812",
                            });
                        };
                        let idx = match d.get("includeArrayIndex") {
                            Some(Bson::String(s)) => Some(s.clone()),
                            None => None,
                            Some(_) => {
                                return Err(doc! {
                                    "ok": 0.0,
                                    "errmsg": "includeArrayIndex must be a string",
                                    "code": 28810_i32,
                                    "codeName": "Location28810",
                                });
                            }
                        };
                        let preserve = matches!(
                            d.get("preserveNullAndEmptyArrays"),
                            Some(Bson::Boolean(true))
                        );
                        (p.trim_start_matches('$').to_string(), idx, preserve)
                    }
                    _ => {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": "$unwind requires a string path or a document",
                            "code": 15981_i32,
                            "codeName": "Location15981",
                        });
                    }
                };
                if field.is_empty() {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "$unwind requires a non-empty path",
                        "code": 28818_i32,
                        "codeName": "Location28818",
                    });
                }
                // The path may be DOTTED (`$unwind: "$a.b"`), so both the
                // read and every write go through the path helpers: a
                // literal `"a.b"` key is never what the caller meant.
                let mut out = Vec::new();
                for mut d in docs {
                    // Read first: a preserved null keeps its value.
                    let current = kryptondb_core::document::get_nested(&d, &field).cloned();
                    match current {
                        Some(Bson::Array(arr)) if !arr.is_empty() => {
                            kryptondb_core::document::take_dotted(&mut d, &field);
                            for (i, v) in arr.into_iter().enumerate() {
                                let mut nd = d.clone();
                                write_unwind_field(&mut nd, &field, v)?;
                                if let Some(idxf) = &index_field {
                                    write_unwind_field(&mut nd, idxf, Bson::Int64(i as i64))?;
                                }
                                out.push(nd);
                            }
                        }
                        Some(Bson::Array(_)) => {
                            // Empty array: dropped unless preserved (and an
                            // included index field reads null).
                            kryptondb_core::document::take_dotted(&mut d, &field);
                            if preserve {
                                if let Some(idxf) = &index_field {
                                    write_unwind_field(&mut d, idxf, Bson::Null)?;
                                }
                                out.push(d);
                            }
                        }
                        Some(Bson::Null) | None => {
                            // Missing and null unwind only when preserved.
                            kryptondb_core::document::take_dotted(&mut d, &field);
                            if preserve {
                                if let Some(idxf) = &index_field {
                                    write_unwind_field(&mut d, idxf, Bson::Null)?;
                                }
                                out.push(d);
                            }
                        }
                        Some(v) => {
                            // A non-array value behaves like a one-element
                            // array: mongod keeps the document, with the
                            // element written back as it was.
                            kryptondb_core::document::take_dotted(&mut d, &field);
                            write_unwind_field(&mut d, &field, v)?;
                            if let Some(idxf) = &index_field {
                                write_unwind_field(&mut d, idxf, Bson::Int64(0))?;
                            }
                            out.push(d);
                        }
                    }
                }
                docs = out;
            }
            "$addFields" | "$set" => {
                if let Bson::Document(add) = spec {
                    let mut out = Vec::with_capacity(docs.len());
                    for d in docs {
                        let mut nd = d;
                        for (k, expr) in add {
                            match eval_agg_expr(&nd, expr) {
                                Ok(Bson::MinKey) => {
                                    // $$REMOVE, at a path.
                                    kryptondb_core::document::take_dotted(&mut nd, k);
                                }
                                Ok(v) => {
                                    // A dotted key writes a NESTED field.
                                    write_unwind_field(&mut nd, k, v)?;
                                }
                                Err(e) => {
                                    // The failure is reported in the shape
                                    // mongod reports it in (see
                                    // `commands/expr_errors.rs`).
                                    return Err(expression_stage_error(e, &ns, stage_name));
                                }
                            }
                        }
                        out.push(nd);
                    }
                    docs = out;
                }
            }
            "$replaceRoot" => {
                let Some(d) = spec.as_document() else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": format!(
                            "expected an object as specification for $replaceRoot stage, got {}",
                            bson_type_name(spec)
                        ),
                        "code": 40229_i32,
                        "codeName": "Location40229",
                    });
                };
                let Some(new_root) = d.get("newRoot") else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "no newRoot specified for stage $replaceRoot",
                        "code": 40231_i32,
                        "codeName": "Location40231",
                    });
                };
                docs = replace_root(docs, new_root, &ns, "$replaceRoot")?;
            }
            "$replaceWith" => {
                // Sugar for {$replaceRoot: {newRoot: expr}}.
                docs = replace_root(docs, spec, &ns, "$replaceWith")?;
            }
            "$unset" => {
                // Stage form: a string or an array of strings (paths).
                let paths: Vec<String> = match spec {
                    Bson::String(s) => vec![s.clone()],
                    Bson::Array(arr) => arr
                        .iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect(),
                    _ => {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": "$unset stage must be a string or array of strings",
                            "code": 31119_i32,
                            "codeName": "Location31119",
                        });
                    }
                };
                for d in &mut docs {
                    for path in &paths {
                        let parts: Vec<&str> = path.split('.').collect();
                        if parts.len() == 1 {
                            d.remove(path.as_str());
                        } else if let Some(entry) = d.get_mut(parts[0]) {
                            unset_value_bson(entry, &parts[1..]);
                        }
                    }
                }
            }
            "$lookup" => {
                let Bson::Document(l) = spec else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": format!(
                            "the $lookup stage specification must be an object, but found {}",
                            bson_type_name(spec)
                        ),
                        "code": 9_i32,
                        "codeName": "FailedToParse",
                    });
                };
                if count_after_lookup == Some(stage_idx) && lookup_preserves_row_count(l) {
                    lookup_validate_only(engine, db, l, collation, snapshot)?;
                } else {
                    docs = lookup_stage(engine, db, docs, l, collation, snapshot, &ns)?;
                }
            }
            "$unionWith" => {
                let (foreign, sub) = match spec {
                    Bson::String(c) => (c.clone(), Vec::new()),
                    Bson::Document(d) => {
                        let Some(Bson::String(c)) = d.get("coll") else {
                            return Err(doc! {
                                "ok": 0.0,
                                "errmsg": "$unionWith requires a 'coll' string",
                                "code": 40324_i32,
                                "codeName": "Location40324",
                            });
                        };
                        let sub = d
                            .get("pipeline")
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_document().cloned())
                                    .collect::<Vec<Document>>()
                            })
                            .unwrap_or_default();
                        (c.clone(), sub)
                    }
                    _ => {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": "$unionWith requires a string or document",
                            "code": 40324_i32,
                            "codeName": "Location40324",
                        });
                    }
                };
                reject_writes_in_subpipeline(&sub, "$unionWith")?;
                let mut extra =
                    run_pipeline(engine, db, &foreign, &sub, None, collation, snapshot)?;
                docs.append(&mut extra);
            }
            "$graphLookup" => {
                let Bson::Document(g) = spec else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": format!(
                            "the $graphLookup stage specification must be an object, but found {}",
                            bson_type_name(spec)
                        ),
                        "code": 9_i32,
                        "codeName": "FailedToParse",
                    });
                };
                docs = graph_lookup_stage(engine, db, docs, g, collation, snapshot)?;
            }
            "$out" if is_last_stage(stage, pipeline) => {
                let (target_db, target_coll) = out_namespace(db, spec, "$out")?;
                let source_ns = format!("{}.{}", db, coll);
                out_write(
                    engine,
                    &target_db,
                    &target_coll,
                    std::mem::take(&mut docs),
                    &source_ns,
                )?;
                docs = Vec::new();
            }
            "$merge" if is_last_stage(stage, pipeline) => {
                let Bson::Document(m) = spec else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": format!(
                            "$merge requires a string or object argument, but found {}",
                            bson_type_name(spec)
                        ),
                        "code": 14_i32,
                        "codeName": "TypeMismatch",
                    });
                };
                let source_ns = format!("{}.{}", db, coll);
                merge_stage(engine, db, std::mem::take(&mut docs), m, &source_ns)?;
                docs = Vec::new();
            }
            "$facet" => {
                let Bson::Document(facets) = spec else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": format!(
                            "the $facet specification must be a non-empty object, but found: $facet: {}",
                            bson_repr(spec)
                        ),
                        "code": 40169_i32,
                        "codeName": "Location40169",
                    });
                };
                let mut out = Document::new();
                for (name, sub) in facets {
                    let Some(arr) = sub.as_array() else {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": format!("arguments to $facet must be arrays: {}", name),
                            "code": 40169_i32,
                            "codeName": "Location40169",
                        });
                    };
                    let sub_pipeline: Vec<Document> = arr
                        .iter()
                        .filter_map(|v| v.as_document().cloned())
                        .collect();
                    reject_writes_in_subpipeline(&sub_pipeline, "$facet")?;
                    let results = run_pipeline(
                        engine,
                        db,
                        coll,
                        &sub_pipeline,
                        Some(docs.clone()),
                        collation,
                        snapshot,
                    )?;
                    out.insert(
                        name.clone(),
                        Bson::Array(results.into_iter().map(Bson::Document).collect()),
                    );
                }
                docs = vec![out];
            }
            "$bucket" => {
                let Bson::Document(b) = spec else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": format!(
                            "Argument to $bucket stage must be an object, but found type: {}.",
                            bson_type_name(spec)
                        ),
                        "code": 40201_i32,
                        "codeName": "Location40201",
                    });
                };
                docs = bucket_stage(docs, b, collation)?;
            }
            "$bucketAuto" => {
                let Bson::Document(b) = spec else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "$bucketAuto requires a document",
                        "code": 40239_i32,
                        "codeName": "Location40239",
                    });
                };
                // $bucketAuto sorts its input through the same memory-tracked
                // sorter as $sort (292 on an over-budget input; kryptondb never
                // spills).
                let budget = crate::stage_memory::limit();
                if budget > 0 {
                    let mut bytes: i64 = 0;
                    for d in &docs {
                        bytes += crate::stage_memory::sbe_doc_size(d);
                        if bytes >= budget as i64 {
                            return Err(stage_error(
                                292,
                                "QueryExceededMemoryLimitNoDiskUseAllowed",
                                crate::stage_memory::sort_budget_error(budget).1,
                            ));
                        }
                    }
                }
                docs = bucket_auto_stage(docs, b, collation)?;
            }
            "$sortByCount" => {
                // Sugar: $group {_id: expr, count: {$sum: 1}} then $sort {count: -1}.
                let gspec = doc! { "_id": spec.clone(), "count": { "$sum": 1 } };
                docs = match execute_group_stage(docs, &gspec, collation) {
                    Ok(d) => d,
                    Err((code, e)) => {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": e,
                            "code": code,
                            "codeName": percentile_code_name(code),
                        })
                    }
                };
                docs = apply_sort(docs, Some(&doc! { "count": -1 }));
            }
            "$sample" => {
                // The `$sample` validation (probed 9.0.9): the spec must be
                // an object, must carry a numeric `size`, may not carry
                // anything else, and the size must be positive.
                let Some(obj) = spec.as_document() else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "the $sample stage specification must be an object",
                        "code": 28745_i32,
                        "codeName": "Location28745",
                    });
                };
                for field in obj.keys() {
                    if field != "size" {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": format!("unrecognized option to $sample: {field}"),
                            "code": 28748_i32,
                            "codeName": "Location28748",
                        });
                    }
                }
                let Some(size) = obj.get("size") else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "$sample stage must specify a size",
                        "code": 28749_i32,
                        "codeName": "Location28749",
                    });
                };
                let Some(size) = as_f64(size) else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "size argument to $sample must be a number",
                        "code": 28746_i32,
                        "codeName": "Location28746",
                    });
                };
                if size <= 0.0 {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "size argument to $sample must be a positive integer",
                        "code": 28747_i32,
                        "codeName": "Location28747",
                    });
                }
                // mongod implements `$sample` as a sort by a random value
                // with a limit, so the sampled documents come back in a
                // random order (probed 9.0.9). The seed is fresh per
                // invocation: a fixed seed would make every run return the
                // same ids.
                let n = (size as usize).min(docs.len());
                let mut rng = crate::rng::SplitMix64::new(crate::rng::entropy_seed());
                let mut indices: Vec<usize> = (0..docs.len()).collect();
                for i in (1..indices.len()).rev() {
                    let j = rng.below(i + 1);
                    indices.swap(i, j);
                }
                let mut picked = indices;
                picked.truncate(n);
                docs = picked.into_iter().map(|i| docs[i].clone()).collect();
            }
            "$setWindowFields" => {
                let Bson::Document(s) = spec else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "$setWindowFields requires a document",
                        "code": 40324_i32,
                        "codeName": "Location40324",
                    });
                };
                docs = set_window_fields_stage(docs, s, &ns)?;
            }
            "$fill" => {
                let Bson::Document(s) = spec else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "$fill requires a document",
                        "code": 40324_i32,
                        "codeName": "Location40324",
                    });
                };
                docs = fill_stage(docs, s)?;
            }
            "$densify" => {
                let Bson::Document(s) = spec else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "$densify requires a document",
                        "code": 40324_i32,
                        "codeName": "Location40324",
                    });
                };
                docs = densify_stage(docs, s)?;
            }
            "$redact" => {
                docs = redact_stage(docs, spec)?;
            }
            "$documents" => {
                // An input stage: literal documents or expressions evaluated
                // against an empty document. Only valid at the pipeline head.
                if !docs.is_empty() || seen_input_stage {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "$documents is only valid as the first stage in a pipeline",
                        "code": 40602_i32,
                        "codeName": "Location40602",
                    });
                }
                let Some(arr) = spec.as_array() else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "$documents requires an array",
                        "code": 40601_i32,
                        "codeName": "Location40601",
                    });
                };
                let empty = Document::new();
                let mut input_docs = Vec::with_capacity(arr.len());
                for v in arr {
                    match eval_agg_expr(&empty, v) {
                        Ok(Bson::Document(d)) => input_docs.push(d),
                        Ok(other) => {
                            return Err(doc! {
                                "ok": 0.0,
                                "errmsg": format!(
                                    "documents must be objects, found: {:?}",
                                    other
                                ),
                                "code": 51178_i32,
                                "codeName": "Location51178",
                            });
                        }
                        Err(e) => {
                            let (code, name) = if kryptondb_core::js::is_js_error(&e) {
                                (139_i32, "JSInterpreterFailure")
                            } else {
                                expression_error_code(&e).unwrap_or((168_i32, "Location168"))
                            };
                            return Err(doc! {
                                "ok": 0.0,
                                "errmsg": e,
                                "code": code,
                                "codeName": name,
                            });
                        }
                    }
                }
                docs = input_docs;
                seen_input_stage = true;
            }
            "$out" | "$merge" => {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": format!("{} can only be the final stage in the pipeline", stage_name),
                    "code": 40601_i32,
                    "codeName": "Location40601",
                });
            }
            "$hint" => {
                crate::commands::crud::resolve_hint_value(engine, db, coll, spec)?;
            }
            other => {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": format!("Unrecognized pipeline stage name: '{}'", other),
                    "code": 40324_i32,
                    "codeName": "Location40324"
                });
            }
        }
    }
    Ok(docs)
}

/// Reject $out/$merge inside sub-pipelines ($lookup, $unionWith, $facet),
/// MongoDB forbids writes from nested pipelines.
fn reject_writes_in_subpipeline(sub: &[Document], stage: &str) -> Result<(), Document> {
    for st in sub {
        if let Some((k, _)) = st.iter().next() {
            if k == "$out" || k == "$merge" {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": format!("{} is not allowed within a {}'s sub-pipeline", k, stage),
                    "code": 51047_i32,
                    "codeName": "Location51047",
                });
            }
        }
    }
    Ok(())
}

/// Is this stage the final one in its pipeline? $out/$merge must be.
fn is_last_stage(stage: &Document, pipeline: &[Document]) -> bool {
    pipeline
        .last()
        .map(|l| std::ptr::eq(l, stage))
        .unwrap_or(false)
}

/// mongod's probed error codes for the expression operators (probe20/20b):
/// the evaluator reports a message, and this maps the distinctive mongod
/// messages back to the codes mongod returns. Without it every expression
/// failure would answer with the generic location code.
pub(crate) fn expression_error_code(message: &str) -> Option<(i32, &'static str)> {
    // The expression error codes mongod answers with (probed 9.0.9 and
    // 9.0.9, 2026-12-07).
    if message.starts_with("Unknown expression ") {
        return Some((31325, "Location31325"));
    }
    if message.starts_with("Unsupported $meta field: ") {
        return Some((17308, "Location17308"));
    }
    if message
        == "$switch could not find a matching branch for an input, and no default was specified."
    {
        return Some((40066, "Location40066"));
    }
    if message == "query requires $search root document id metadata, but it is not available" {
        return Some((40218, "Location40218"));
    }
    if message.starts_with("Currently, the only supported algorithms for $hash are ") {
        return Some((10754002, "Location10754002"));
    }
    // The trim family's 4096-byte limit (probed 9.0.9): the
    // message is the executor's, so the code comes with it.
    for name in ["$trim", "$ltrim", "$rtrim"] {
        if message.starts_with(&format!(
            "{name} requires 'chars' to be not greater than 4096 bytes, got "
        )) {
            return Some((12066800, "Location12066800"));
        }
    }
    let m = message;
    // `$function`'s spec validation (probed 9.0.9, the order the parse
    // refuses in).
    if m == "The body function must be specified." {
        return Some((31261, "Location31261"));
    }
    if m == "The body function must be a constant expression" {
        return Some((31432, "Location31432"));
    }
    if m == "The body function must evaluate to type string or code" {
        return Some((31262, "Location31262"));
    }
    if m == "The args field must be specified." {
        return Some((31263, "Location31263"));
    }
    if m == "The args field must be of type array" {
        return Some((31266, "Location31266"));
    }
    if m == "The lang field must be specified." {
        return Some((31418, "Location31418"));
    }
    if m == "Currently the only supported language specifier is 'js'." {
        return Some((31419, "Location31419"));
    }
    if m.starts_with("$function requires an object as an argument, found: ") {
        return Some((31260, "Location31260"));
    }
    // The stage memory limits (probed 9.0.9 / mongod source).
    if m.starts_with("Used too much memory for a single array") {
        return Some((146, "ExceededMemoryLimit"));
    }
    if m.starts_with("Exceeded memory limit for $group") {
        return Some((292, "QueryExceededMemoryLimitNoDiskUseAllowed"));
    }
    if m.starts_with("Sort exceeded memory limit of ") {
        return Some((292, "QueryExceededMemoryLimitNoDiskUseAllowed"));
    }
    if m.starts_with("Exceeded memory limit in DocumentSourceSetWindowFields") {
        return Some((5414201, "Location5414201"));
    }
    // The rounding family reports its own location codes (probed 9.0.9);
    // these checks must precede the generic rules they would otherwise
    // fall into ("cannot apply $...value must be in" → 50989, "only
    // supports numeric types" → 28765).
    if m.contains("with precision value") && m.contains("value must be in [-20, 100]") {
        return Some((51083, "Location51083"));
    }
    if m.contains("precision argument to") && m.contains("must be a integral value") {
        return Some((51082, "Location51082"));
    }
    if m.starts_with("$round only supports numeric types")
        || m.starts_with("$trunc only supports numeric types")
    {
        return Some((51081, "Location51081"));
    }
    if m.starts_with("invalid conversion from Decimal128 result in $") {
        return Some((51080, "Location51080"));
    }
    if m.starts_with("can't convert from BSON type") && m.ends_with("to long") {
        return Some((16004, "Location16004"));
    }
    if m == "can't take $abs of long long min" {
        return Some((28680, "Location28680"));
    }
    if m.starts_with("cannot apply $") && m.contains("value must be in") {
        return Some((50989, "Location50989"));
    }
    if m.starts_with("Expression $") && m.contains("takes exactly") {
        return Some((16020, "Location16020"));
    }
    if m.starts_with("Expression $") && m.contains("takes at least") && m.contains("and at most") {
        return Some((28667, "Location28667"));
    }
    // The arithmetic family reports mongod's own codes: `$mod` has its
    // location code (probed 9.0.9: 16611), `$divide`/`$multiply`/`$add`
    // are TypeMismatches (14).
    if m.starts_with("$mod only supports numeric types") {
        return Some((16611, "Location16611"));
    }
    if m.starts_with("$divide only supports numeric types")
        || m.starts_with("$multiply only supports numeric types")
        || m.starts_with("$add only supports numeric or date types")
        || m.starts_with("can't $subtract ")
    {
        return Some((14, "TypeMismatch"));
    }
    if m == "can't $mod by zero" {
        return Some((16610, "Location16610"));
    }
    if m.contains("only supports numeric types") && !m.starts_with("$atan2") {
        // `$sigmoid` reports TypeMismatch; the trigonometry family uses its
        // own location code (probed).
        if m.starts_with("$sigmoid") {
            return Some((14, "TypeMismatch"));
        }
        return Some((28765, "Location28765"));
    }
    if m.starts_with("$indexOfBytes requires a string as the first argument") {
        return Some((40091, "Location40091"));
    }
    if m.starts_with("$indexOfBytes requires a string as the second argument") {
        return Some((40092, "Location40092"));
    }
    if m.starts_with("$indexOfCP requires a string as the first argument") {
        return Some((40093, "Location40093"));
    }
    if m.starts_with("$indexOfCP requires a string as the second argument") {
        return Some((40094, "Location40094"));
    }
    if m.contains("requires an integral starting index") {
        return Some((40096, "Location40096"));
    }
    if m.contains("requires a nonnegative starting index") {
        return Some((40097, "Location40097"));
    }
    if m.starts_with("$replaceOne requires that 'input' be a string") {
        return Some((10503904, "Location10503904"));
    }
    if m.starts_with("$replaceOne requires that 'find' be a string") {
        return Some((10503903, "Location10503903"));
    }
    if m.starts_with("$replaceOne requires that 'replacement' be a string") {
        return Some((10503902, "Location10503902"));
    }
    if m.starts_with("$replaceOne requires 'replacement' to be specified") {
        return Some((51747, "Location51747"));
    }
    if m.starts_with("$replaceOne found an unknown argument") {
        return Some((51750, "Location51750"));
    }
    // The percentile family's own codes (probed 9.0.9). The pipeline
    // validation catches a malformed spec before it runs; these are the
    // fallback for a spec reached another way.
    if m.starts_with("BSON field '$percentile.") || m.starts_with("BSON field '$median.") {
        if m.contains("is the wrong type") {
            return Some((14, "TypeMismatch"));
        }
        return Some((40414, "IDLFailedToParse"));
    }
    if m.starts_with("The $percentile 'p' field must be an array of numbers") {
        return Some((7750301, "Location7750301"));
    }
    // An accumulator's $mergeObjects given something that is not a document
    // (measured on 9.0.9: the executor's shape, the 5911200 code).
    if m.starts_with("$mergeObjects only supports objects") {
        return Some((5911200, "Location5911200"));
    }
    // The operators' own failure wording and code (probed 9.0.9 and
    // 9.0.9, 2026-12-08): every message mongod uses for an operator's
    // type failure, with the code it carries.
    const OP_CODES: &[(&str, i32, &str)] = &[
        (
            "$sqrt only supports numeric types, not ",
            28765,
            "Location28765",
        ),
        (
            "$atan2 only supports numeric types, not ",
            51044,
            "Location51044",
        ),
        (
            "$concat only supports strings, not ",
            16702,
            "Location16702",
        ),
        (
            "$strLenCP requires a string argument, found: ",
            34471,
            "Location34471",
        ),
        (
            "$strLenBytes requires a string argument, found: ",
            34473,
            "Location34473",
        ),
        (
            "$split requires an expression that evaluates to a string as a first argument, found: ",
            40085,
            "Location40085",
        ),
        (
            "The argument to $size must be an array, but was of type: ",
            17124,
            "Location17124",
        ),
        (
            "$arrayElemAt's first argument must be an array, but is ",
            28689,
            "Location28689",
        ),
        (
            "$first's argument must be an array, but is ",
            28689,
            "Location28689",
        ),
        (
            "$last's argument must be an array, but is ",
            28689,
            "Location28689",
        ),
        (
            "The argument to $reverseArray must be an array, but was of type: ",
            34435,
            "Location34435",
        ),
        (
            "$concatArrays only supports arrays, not ",
            28664,
            "Location28664",
        ),
        (
            "$objectToArray requires a document input, found: ",
            40390,
            "Location40390",
        ),
        (
            "$binarySize requires a string or BinData argument, found: ",
            51276,
            "Location51276",
        ),
        (
            "$bsonSize requires a document input, found: ",
            31393,
            "Location31393",
        ),
        (
            "$arrayToObject requires an array input, found: ",
            40386,
            "Location40386",
        ),
        ("$pow's base must be numeric, not ", 28762, "Location28762"),
        (
            "$mergeObjects requires object inputs, but input ",
            40400,
            "Location40400",
        ),
        (
            "$setUnion requires array inputs, but input ",
            14,
            "TypeMismatch",
        ),
        (
            "$concatArrays requires array inputs, but input ",
            14,
            "TypeMismatch",
        ),
        (
            "First argument to $slice must be an array, but is of type: ",
            28724,
            "Location28724",
        ),
        (
            "$indexOfArray requires an array as a first argument, found: ",
            40090,
            "Location40090",
        ),
        (
            "$bitAnd only supports int and long operands.",
            14,
            "TypeMismatch",
        ),
        (
            "$bitOr only supports int and long operands.",
            14,
            "TypeMismatch",
        ),
        (
            "$bitXor only supports int and long operands.",
            14,
            "TypeMismatch",
        ),
        (
            "both operands of $setDifference must be arrays.",
            17048,
            "Location17048",
        ),
        (
            "both operands of $setIsSubset must be arrays.",
            17046,
            "Location17046",
        ),
        (
            "All operands of $setEquals must be arrays.",
            5887502,
            "Location5887502",
        ),
        (
            "All operands of $setIntersection must be arrays.",
            17047,
            "Location17047",
        ),
        (
            "All operands of $setUnion must be arrays.",
            17043,
            "Location17043",
        ),
        ("Failed to parse objectId ", 241, "ConversionFailure"),
        (
            "Input doesn't represent valid JSON",
            241,
            "ConversionFailure",
        ),
        (
            "$dateDiff requires 'startDate' to be a date, but got ",
            5166307,
            "Location5166307",
        ),
        (
            "$dateAdd requires startDate to be convertible to a date",
            5166403,
            "Location5166403",
        ),
        (
            "$toDate could not parse the date string",
            241,
            "ConversionFailure",
        ),
        // The refusals of the date-string parser: the code mongod gives
        // them (measured on mongod 9.0.9).
        ("Error parsing date string ", 241, "ConversionFailure"),
        (
            "an incomplete date/time string has been found, with elements missing: ",
            241,
            "ConversionFailure",
        ),
        ("Provided value: ", 10389300, "Location10389300"),
        ("Failed to parse BinData ", 241, "ConversionFailure"),
        (
            " Argument to $tsIncrement must be a timestamp, but is ",
            5687302,
            "Location5687302",
        ),
        (
            " Argument to $tsSecond must be a timestamp, but is ",
            5687301,
            "Location5687301",
        ),
        (
            "$dateFromString could not parse the date string",
            241,
            "ConversionFailure",
        ),
    ];
    for (prefix, code, name) in OP_CODES {
        if m.starts_with(prefix) {
            return Some((*code, name));
        }
    }
    // "$sigmoid" is mongod's "$multiply" underneath, and the message and
    // the code are its own.
    if m.starts_with("$multiply only supports numeric types, not ") {
        return Some((14, "TypeMismatch"));
    }
    // The numeric family shares one code.
    if m.contains("only supports numeric types, not ") {
        return Some((28765, "Location28765"));
    }
    if m.starts_with("can't convert from BSON type ") && m.ends_with(" to String") {
        return Some((16007, "Location16007"));
    }
    // The date-part family and $dateToString.
    if m.starts_with("can't convert from BSON type ") && m.ends_with(" to Date") {
        return Some((16006, "Location16006"));
    }
    // The "$currentDate" expression's argument (probed 9.0.9).
    // A window output field that is not a document (probed 9.0.9 and
    // 9.0.9: the code 9, "The field 'o' must be an object").
    if m.starts_with("The field '") && m.ends_with("' must be an object") {
        return Some((9, "FailedToParse"));
    }
    // The "$dateFromString" argument (probed 9.0.9: the code
    // 40540).
    if m.starts_with("$dateFromString only supports an object as an argument") {
        return Some((40540, "Location40540"));
    }
    if m == "invalid parameter: expected an object ($currentDate)" {
        return Some((10065, "Location10065"));
    }
    if m == "$currentDate does not currently accept arguments" {
        return Some((9428201, "Location9428201"));
    }
    if m == "Currently only 'approximate' can be used as a percentile 'method'." {
        return Some((2, "BadValue"));
    }
    if m.starts_with("specification must be an object; found $percentile") {
        return Some((7429703, "Location7429703"));
    }
    if m.starts_with("specification must be an object; found $median") {
        return Some((7436100, "Location7436100"));
    }
    // The text score exists only in a text query (probed 9.0.9: 40218).
    if m == "query requires text score metadata, but it is not available" {
        return Some((40218, "Location40218"));
    }
    // Runtime arithmetic/conversion failures, probed on mongod 9.0.9: a
    // divide by zero is BadValue (2) at execution and while constant-folded,
    // a failed numeric conversion is ConversionFailure (241), and the EJSON
    // operators reject a non-document spec with FailedToParse (9).
    if m == "can't $divide by zero" {
        return Some((2, "BadValue"));
    }
    if m.starts_with("Failed to parse number '") {
        return Some((241, "ConversionFailure"));
    }
    if m.starts_with("$serializeEJSON expects an object of named arguments")
        || m.starts_with("$deserializeEJSON expects an object of named arguments")
    {
        return Some((9, "FailedToParse"));
    }
    // The $hash/$hexHash argument checks (probed 9.0.9): both
    // are the code 9, the parse failure.
    for name in ["$hash", "$hexHash"] {
        if m.starts_with(&format!(
            "{name} expects an object of named arguments but found: "
        )) {
            return Some((9, "FailedToParse"));
        }
        if m == format!("Missing 'input' parameter to {name}") {
            return Some((9, "FailedToParse"));
        }
    }
    None
}

/// A failed expression inside the streaming head, as a group error.
fn expression_group_error(e: String) -> GroupError {
    let code = if kryptondb_core::js::is_js_error(&e) {
        139_i32
    } else {
        expression_error_code(&e).map(|(c, _)| c).unwrap_or(168_i32)
    };
    (code, e)
}

/// The `$group` stage's error shape.
///
/// mongod words an unknown accumulator its own way -- "unknown group
/// operator '$X'", the code 15952, bare -- while an expression failure
/// inside a group is the executor's (probed 9.0.9).
/// mongod's `$group` path words an expression failure its OWN way, with
/// its own codes (probed on mongod 9.0.9, 2026-12-08):
/// the code 7157803 for a domain error, the code 4848401 for a division by
/// zero, the code 7157723 for an `$add` with a string, and so on.
fn group_wording(message: &str) -> Option<(i32, String)> {
    // The domain error: "cannot apply $asin to 2, value must be in [-1,1]"
    // becomes "Cannot apply $asin, value must be in [-1, 1]".
    if let Some(rest) = message.strip_prefix("cannot apply ") {
        if let Some((op, tail)) = rest.split_once(" to ") {
            if tail.ends_with(", value must be in [-1,1]") {
                return Some((
                    7157803,
                    format!("Cannot apply {op}, value must be in [-1, 1]"),
                ));
            }
        }
    }
    let table: &[(&str, i32, &str)] = &[
        (
            "can't $divide by zero",
            4848401,
            "can't $divide by zero",
        ),
        (
            "$add only supports numeric or date types, not ",
            7157723,
            "only numbers and dates are allowed in an $add expression",
        ),
        (
            "$multiply only supports numeric types, not ",
            7157721,
            "only numbers are allowed in an $multiply expression",
        ),
        (
            "$mod only supports numeric types, not ",
            7157718,
            "$mod only supports numeric types",
        ),
        ("can't $subtract ", 7157720, "Only numbers and dates are allowed in an $subtract expression. To subtract a number from a date, the date must be the first argument."),
        (
            "$concat only supports strings, not ",
            7158201,
            "$concat supports only strings",
        ),
    ];
    for (prefix, code, wording) in table {
        if message.starts_with(prefix) {
            return Some((*code, (*wording).to_string()));
        }
    }
    None
}

fn group_stage_error(code: i32, e: String, ns: &str) -> Document {
    // mongod's $group path words an expression failure its own way, and
    // carries its own code with it.
    if let Some((group_code, wording)) = group_wording(&e) {
        let when = crate::commands::expr_errors::classify(&wording);
        let mut reply = crate::commands::expr_errors::failure(when, "$group", ns, &wording);
        reply.insert("code", Bson::Int32(group_code));
        return reply;
    }
    // The group's OWN failures -- an unknown accumulator, a malformed
    // accumulator, a percentile's specification, the memory limits -- are
    // bare and carry their own code (probed 9.0.9). Only an
    // EXPRESSION failure is the executor's.
    const GROUP_CODES: &[i32] = &[
        139, 146, 292, 15952, 15955, 40234, 40237, 40238, 40414, 7429703, 7436100, 7750301,
        7750303, // The user-defined accumulator's own failures.
        4544705, 4544706, 4544707, 4544708, 4544709, 4544710, 4544711,
    ];
    if GROUP_CODES.contains(&code)
        || e.starts_with("$accumulator requires an object")
        || e == "Currently only 'approximate' can be used as a percentile 'method'."
    {
        return doc! {
            "ok": 0.0,
            "errmsg": e,
            "code": code,
            "codeName": percentile_code_name(code),
        };
    }
    expression_stage_error(e, ns, "$group")
}

/// A stage's error shape for an expression that failed.
///
/// The shape depends on WHEN mongod raises the failure, and the rules are
/// measured (see `commands/expr_errors.rs` and the record
/// `scripts/perf-campaign/results/2026-12-13/expression-errors.md`):
/// a specification failure is refused in the stage's own shape, a constant
/// failure is the optimizer's, and a runtime failure is the executor's.
fn expression_stage_error(e: String, ns: &str, stage: &str) -> Document {
    if kryptondb_core::js::is_js_error(&e) {
        return doc! {
            "ok": 0.0,
            "errmsg": e,
            "code": 139_i32,
            "codeName": "JSInterpreterFailure",
        };
    }
    let when = crate::commands::expr_errors::classify(&e);
    crate::commands::expr_errors::failure(when, stage, ns, &e)
}

/// Computed $project: evaluate every field expression per document. `_id` is
/// kept unless excluded; `$$REMOVE` and bare field paths resolving to nothing
/// omit the field.
fn project_expression(
    docs: Vec<Document>,
    p: &Document,
    ns: &str,
) -> Result<Vec<Document>, Document> {
    for (k, v) in p {
        if k != "_id" && matches!(v, Bson::Int32(0) | Bson::Int64(0) | Bson::Boolean(false)) {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "Cannot do exclusion on field {} in inclusion projection",
                    k
                ),
                "code": 31254_i32,
                "codeName": "Location31254",
            });
        }
    }
    // Numeric 1/true entries are inclusions (with the array-preserving
    // structured semantics), even inside a computed projection; string and
    // document values are expressions. mongod treats {"spend": 1} as "carry
    // the field through", never as the literal number 1.
    let include_paths: Vec<String> = p
        .iter()
        .filter(|(k, v)| {
            *k != "_id" && matches!(v, Bson::Int32(1) | Bson::Int64(1) | Bson::Boolean(true))
        })
        .map(|(k, _)| k.clone())
        .collect();
    let keep_id = !matches!(
        p.get("_id"),
        Some(Bson::Int32(0)) | Some(Bson::Int64(0)) | Some(Bson::Boolean(false))
    );
    let mut out = Vec::with_capacity(docs.len());
    for d in &docs {
        let mut nd = Document::new();
        if keep_id {
            if let Some(id) = d.get("_id") {
                nd.insert("_id", id.clone());
            }
        }
        let included = kryptondb_core::collection::project_includes(d, &include_paths);
        for (k, v) in included {
            nd.insert(k, v);
        }
        for (k, expr) in p {
            if k == "_id" || matches!(expr, Bson::Int32(1) | Bson::Int64(1) | Bson::Boolean(true)) {
                continue;
            }
            // A bare field path resolving to nothing omits the field. A path
            // that reaches an ARRAY and resolves nothing is an EMPTY ARRAY,
            // not a missing field (probed 9.0.9), so the question
            // is asked with the resolver the expression evaluator uses.
            if let Bson::String(s) = expr {
                if s.starts_with('$') && !s.starts_with("$$") {
                    if kryptondb_core::expression::resolve_doc_path_value(
                        d,
                        s.trim_start_matches('$'),
                    )
                    .is_none()
                    {
                        continue;
                    }
                }
            }
            match eval_agg_expr(d, expr) {
                Ok(Bson::MinKey) => {}
                Ok(v) => {
                    nd.insert(k.clone(), v);
                }
                Err(e) => {
                    return Err(expression_stage_error(e, ns, "$project"));
                }
            }
        }
        out.push(nd);
    }
    Ok(out)
}

/// $replaceRoot / $replaceWith core: each doc is replaced by the evaluated
/// expression, which must be a document (40228 otherwise).
fn replace_root(
    docs: Vec<Document>,
    new_root: &Bson,
    ns: &str,
    stage: &str,
) -> Result<Vec<Document>, Document> {
    let mut out = Vec::with_capacity(docs.len());
    for d in docs {
        match eval_agg_expr(&d, new_root) {
            Ok(Bson::Document(nd)) => out.push(nd),
            Ok(other) => {
                // mongod folds a doc-independent replacement against an
                // empty document, so its error names that empty document
                // (probed 9.0.9: a constant replacement reports "Input
                // document: {}", a doc-derived one the real document).
                let empty = Document::new();
                let input = if eval_agg_expr(&empty, new_root).ok() == Some(other.clone()) {
                    Bson::Document(empty)
                } else {
                    Bson::Document(d.clone())
                };
                return Err(doc! {
                    "ok": 0.0,
                    // mongod's wording (probed 9.0.9, code 40228).
                    "errmsg": format!(
                        "'replacement document'  must evaluate to an object, but resulting value was: {}. Type of resulting value: '{}'. Input document: {}",
                        bson_repr(&other),
                        bson_type_name(&other),
                        bson_repr(&input),
                    ),
                    "code": 40228_i32,
                    "codeName": "Location40228",
                });
            }
            Err(e) => {
                // The expression's own failure, in the shape mongod reports
                // it in (see `commands/expr_errors.rs`).
                return Err(expression_stage_error(e, ns, stage));
            }
        }
    }
    Ok(out)
}

/// Local $unset along a dot-path for the $unset stage (arrays: field removed
/// from every document element; positional slots nulled).
fn unset_value_bson(value: &mut Bson, parts: &[&str]) {
    if parts.is_empty() {
        return;
    }
    match value {
        Bson::Document(d) => {
            if parts.len() == 1 {
                d.remove(parts[0]);
            } else if let Some(entry) = d.get_mut(parts[0]) {
                unset_value_bson(entry, &parts[1..]);
            }
        }
        Bson::Array(items) => {
            if let Ok(idx) = parts[0].parse::<usize>() {
                if let Some(item) = items.get_mut(idx) {
                    if parts.len() == 1 {
                        *item = Bson::Null;
                    } else {
                        unset_value_bson(item, &parts[1..]);
                    }
                }
            } else {
                for item in items.iter_mut() {
                    if matches!(item, Bson::Document(_)) {
                        unset_value_bson(item, parts);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Write `val` at `path` (dotted) on `doc`, creating intermediate documents
/// and arrays (numeric segments) as needed, used for `$lookup as` paths.
fn set_at_path(doc: &mut Document, path: &str, val: Bson) {
    let parts: Vec<&str> = path.split('.').collect();
    if parts.is_empty() {
        return;
    }
    let head = parts[0].to_string();
    if parts.len() == 1 {
        doc.insert(head, val);
        return;
    }
    let entry = doc
        .entry(head)
        .or_insert_with(|| Bson::Document(Document::new()));
    set_bson_at_path(entry, &parts[1..], val);
}

fn set_bson_at_path(target: &mut Bson, parts: &[&str], val: Bson) {
    if parts.is_empty() {
        return;
    }
    let head = parts[0];
    if let Ok(idx) = head.parse::<usize>() {
        if !matches!(target, Bson::Array(_)) {
            *target = Bson::Array(Vec::new());
        }
        let Bson::Array(items) = target else { return };
        if idx >= items.len() {
            items.resize(idx + 1, Bson::Null);
        }
        if parts.len() == 1 {
            items[idx] = val;
        } else {
            set_bson_at_path(&mut items[idx], &parts[1..], val);
        }
        return;
    }
    if !matches!(target, Bson::Document(_)) {
        *target = Bson::Document(Document::new());
    }
    let Bson::Document(d) = target else { return };
    if parts.len() == 1 {
        d.insert(head.to_string(), val);
    } else {
        let entry = d
            .entry(head.to_string())
            .or_insert_with(|| Bson::Document(Document::new()));
        set_bson_at_path(entry, &parts[1..], val);
    }
}

/// Every value a path resolves to, with final arrays expanded per element,
/// the value set an equality $lookup matches against. The values are
/// written into a buffer the caller reuses: a join walks one document per
/// side, and a fresh vector per document is an allocation per document for
/// nothing.
///
/// This is the `$graphLookup` value set. `$lookup` uses
/// [`lookup_join_values_into`] instead, which adds mongod's nullish handling.
fn expanded_path_values_into(doc: &Document, path: &str, out: &mut Vec<Bson>) {
    out.clear();
    for v in kryptondb_core::document::get_path_values(doc, path) {
        match v {
            Bson::Array(items) => out.extend(items.iter().cloned()),
            other => out.push(other.clone()),
        }
    }
}

/// Fold `undefined` onto `null`: mongod's `$lookup` treats them as one nullish
/// join key (probed 9.0.9 — a local `undefined` matches a foreign `null`, a
/// foreign missing field, and a foreign `undefined`), while `JoinIndex` keys
/// them apart. Folding here keeps `JoinIndex` untouched, which
/// `tests/join_index.rs` pins to the encoded-key map.
fn nullish_join_value(v: Bson) -> Bson {
    match v {
        Bson::Undefined => Bson::Null,
        other => other,
    }
}

/// The join key set for one side of a `$lookup` equality join.
///
/// mongod's rules, probed against 9.0.9 (see
/// `scripts/perf-campaign/probe_introspection_and_null_missing.js`):
///
/// * A **missing** path, an explicit `null`, and an explicit `undefined` are one
///   nullish key on BOTH sides.
/// * An **empty array** is nullish on the LOCAL side — it probes the nullish
///   key, it does not match nothing — but contributes NO key on the FOREIGN
///   side, where it is unreachable from any probe.
/// * A non-empty array expands one level; a nested array stays a whole-array
///   value.
///
/// `is_foreign` selects the empty-array rule. `$graphLookup` deliberately keeps
/// the plain value set: its null/missing behaviour is unprobed.
fn lookup_join_values_into(doc: &Document, path: &str, out: &mut Vec<Bson>, is_foreign: bool) {
    out.clear();
    let found = kryptondb_core::document::get_path_values(doc, path);
    // A path that resolves to nothing is MISSING, which is nullish — distinct
    // from a present-but-empty array, which `get_path_values` reports as
    // `[&Array([])]`.
    if found.is_empty() {
        out.push(Bson::Null);
        return;
    }
    for v in found {
        match v {
            Bson::Array(items) if items.is_empty() => {
                if !is_foreign {
                    out.push(Bson::Null);
                }
            }
            Bson::Array(items) => out.extend(items.iter().cloned().map(nullish_join_value)),
            other => out.push(nullish_join_value(other.clone())),
        }
    }
}

/// The value a `$expr` equality sees at `path`: the field's value whole (an
/// array or a document is one value, not a bag of them), and null where the
/// path resolves to nothing — an expression reads a missing field as null.
fn expr_eq_value_into(doc: &Document, path: &str, out: &mut Vec<Bson>) {
    out.clear();
    let found = kryptondb_core::document::get_path_values(doc, path);
    match found.len() {
        0 => out.push(Bson::Null),
        1 => out.push(nullish_join_value(found[0].clone())),
        // A path through an array yields the values it reached, as an array.
        _ => out.push(Bson::Array(
            found
                .iter()
                .map(|v| nullish_join_value((*v).clone()))
                .collect(),
        )),
    }
}

/// The equality join a pipeline-form `$lookup` performs, when its first stage
/// is `{$match: {$expr: {$eq: [<foreign field>, "$$var"]}}}`: the foreign
/// field, and the `let` variable its value is compared with.
///
/// Only the equality is read out of the pipeline; the sub-pipeline itself
/// still runs over the probed candidates, so the probe only has to be a
/// superset of it — which it is, because a document that passes the equality
/// carries exactly that value.
fn lookup_eq_join_field(
    sub_pipeline: &[Document],
    lets: Option<&Bson>,
) -> Option<(String, String)> {
    let first = sub_pipeline.first()?;
    if first.len() != 1 {
        return None;
    }
    let Bson::Document(m) = first.get("$match")? else {
        return None;
    };
    if m.len() != 1 {
        return None;
    }
    let Bson::Document(expr) = m.get("$expr")? else {
        return None;
    };
    if expr.len() != 1 {
        return None;
    }
    let Bson::Array(pair) = expr.get("$eq")? else {
        return None;
    };
    let [Bson::String(a), Bson::String(b)] = pair.as_slice() else {
        return None;
    };
    fn field_path(s: &str) -> Option<&str> {
        let p = s.strip_prefix('$')?;
        if p.is_empty() || p.starts_with('$') {
            return None;
        }
        Some(p)
    }
    fn let_var(s: &str) -> Option<&str> {
        let n = s.strip_prefix("$$")?;
        if n.is_empty() || n.contains('.') || n.contains('$') {
            return None;
        }
        Some(n)
    }
    let (field, name) = match (field_path(a), let_var(b)) {
        (Some(f), Some(v)) => (f, v),
        _ => (field_path(b)?, let_var(a)?),
    };
    let Bson::Document(bindings) = lets? else {
        return None;
    };
    bindings.get(name)?;
    Some((field.to_string(), name.to_string()))
}

/// $lookup: equality form (localField/foreignField), pipeline form (let +
/// sub-pipeline), or both (equality pre-filter, then the sub-pipeline).
/// What a `$lookup` specification resolves to once its shape is validated.
struct LookupSpec<'a> {
    from: &'a str,
    as_field: &'a str,
    local_field: Option<&'a str>,
    foreign_field: Option<&'a str>,
    sub_pipeline: Vec<Document>,
}

/// Validate a `$lookup` specification against mongod 9.0.9, in mongod's own
/// order and with its own codes and wording (each case probed live):
///
/// 1. `as` first: missing is 40414 (an IDL failure), a non-string is 14.
/// 2. `from`: absent with no sub-pipeline is 9 ("must specify 'pipeline'"),
///    absent with one is 9 (mongod wants `$documents` there, which is a form
///    this server does not take); an object is 9 (mongod refuses the
///    `{db, coll}` form outright when the database is the same); the empty
///    string is 73; any other type is 9.
/// 3. a half `localField`/`foreignField` pair is 9, with one wording when a
///    sub-pipeline was given and another when it was not.
fn parse_lookup<'a>(spec: &'a Document, db: &str) -> Result<LookupSpec<'a>, Document> {
    let as_field = match spec.get("as") {
        Some(Bson::String(s)) => s.as_str(),
        Some(other) => {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "BSON field '$lookup.as' is the wrong type '{}', expected type 'string'",
                    bson_type_name(other)
                ),
                "code": 14_i32,
                "codeName": "TypeMismatch",
            });
        }
        None => {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": "BSON field '$lookup.as' is missing but a required field",
                "code": 40414_i32,
                "codeName": "IDLFailedToParse",
            });
        }
    };
    let has_pipeline = spec.contains_key("pipeline");
    let sub_pipeline: Vec<Document> = spec
        .get("pipeline")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_document().cloned())
                .collect()
        })
        .unwrap_or_default();
    reject_writes_in_subpipeline(&sub_pipeline, "$lookup")?;
    let from = match spec.get("from") {
        Some(Bson::String(f)) if f.is_empty() => {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!("invalid $lookup namespace: {db}"),
                "code": 73_i32,
                "codeName": "InvalidNamespace",
            });
        }
        Some(Bson::String(f)) => f.as_str(),
        Some(Bson::Document(d)) => {
            let coll = d.get_str("coll").unwrap_or("");
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "$lookup with syntax {{from: {{db:<>, coll:<>}},..}} is not supported for db: {db} and coll: {coll}"
                ),
                "code": 9_i32,
                "codeName": "FailedToParse",
            });
        }
        Some(other) => {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "$lookup 'from' field must be a string or an object, but found {}",
                    bson_type_name(other)
                ),
                "code": 9_i32,
                "codeName": "FailedToParse",
            });
        }
        None => {
            let errmsg = if !has_pipeline {
                "must specify 'pipeline' when 'from' is empty"
            } else {
                "$lookup stage without explicit collection must have a pipeline with $documents as first stage"
            };
            return Err(doc! {
                "ok": 0.0,
                "errmsg": errmsg,
                "code": 9_i32,
                "codeName": "FailedToParse",
            });
        }
    };
    let local_field = spec.get_str("localField").ok();
    let foreign_field = spec.get_str("foreignField").ok();
    if local_field.is_none() != foreign_field.is_none() {
        let errmsg = if !has_pipeline {
            "$lookup requires either 'pipeline' or both 'localField' and 'foreignField' to be specified"
        } else {
            "$lookup requires both or neither of 'localField' and 'foreignField' to be specified"
        };
        return Err(doc! {
            "ok": 0.0,
            "errmsg": errmsg,
            "code": 9_i32,
            "codeName": "FailedToParse",
        });
    }
    Ok(LookupSpec {
        from,
        as_field,
        local_field,
        foreign_field,
        sub_pipeline,
    })
}

/// The foreign collection a `$lookup` reads, resolved once. A view `from`
/// resolves through its chain under the operation's collation (167 on a
/// mismatch).
fn lookup_foreign(
    engine: &Engine,
    db: &str,
    from: &str,
    collation: Option<&MongodCollator>,
    snapshot: Option<&kryptondb_core::DatabaseState>,
) -> Result<Vec<Document>, Document> {
    run_pipeline(engine, db, from, &[], None, collation, snapshot)
}

/// True when a `$lookup` cannot change how many documents it emits. The stage
/// answers exactly one document per input document in every form; only a `let`
/// expression or a sub-pipeline can fail per document, so only those forms are
/// excluded here.
fn lookup_preserves_row_count(spec: &Document) -> bool {
    let sub_pipeline_is_empty = spec
        .get("pipeline")
        .and_then(|v| v.as_array())
        .map(|arr| arr.is_empty())
        .unwrap_or(true);
    sub_pipeline_is_empty && !spec.contains_key("let")
}

/// A `$lookup` whose next stage is `$count`: validate the stage and read the
/// foreign collection, so every error the join would have raised still
/// surfaces, then leave the documents alone -- `$count` reads their number,
/// which the join cannot change.
fn lookup_validate_only(
    engine: &Engine,
    db: &str,
    spec: &Document,
    collation: Option<&MongodCollator>,
    snapshot: Option<&kryptondb_core::DatabaseState>,
) -> Result<(), Document> {
    let parsed = parse_lookup(spec, db)?;
    lookup_foreign(engine, db, parsed.from, collation, snapshot)?;
    Ok(())
}

fn lookup_stage(
    engine: &Engine,
    db: &str,
    docs: Vec<Document>,
    spec: &Document,
    collation: Option<&MongodCollator>,
    snapshot: Option<&kryptondb_core::DatabaseState>,
    ns: &str,
) -> Result<Vec<Document>, Document> {
    let LookupSpec {
        from,
        as_field,
        local_field,
        foreign_field,
        sub_pipeline,
    } = parse_lookup(spec, db)?;

    // Read the foreign collection once.
    let foreign_docs = lookup_foreign(engine, db, from, collation, snapshot)?;

    // Equality index: the foreign value -> the foreign doc positions that
    // carry it. A number's key is the cheap f64 window (see `JoinIndex`), so
    // the join does not build a 45-byte canonical key per document.
    let mut by_key = kryptondb_core::collection::JoinIndex::new();
    // The join's scratch buffers: the values a key resolves to and the
    // candidate positions are reused from one document to the next, so the
    // join allocates once instead of once per document.
    let mut values: Vec<Bson> = Vec::new();
    let mut candidates: Vec<usize> = Vec::new();
    if let (Some(lf), Some(ff)) = (local_field, foreign_field) {
        let _ = lf;
        for (pos, fd) in foreign_docs.iter().enumerate() {
            lookup_join_values_into(fd, ff, &mut values, true);
            for v in &values {
                by_key.insert(v, pos, collation);
            }
        }
    }

    // The pipeline form's common shape joins on ONE value, so the foreign
    // collection is indexed once here instead of being re-read and re-filtered
    // for every local document. A pipeline the detector does not recognise
    // keeps the whole-collection path below.
    let eq_join: Option<(String, String)> = if local_field.is_none() && foreign_field.is_none() {
        lookup_eq_join_field(&sub_pipeline, spec.get("let"))
    } else {
        None
    };
    if let Some((field, _)) = &eq_join {
        for (pos, fd) in foreign_docs.iter().enumerate() {
            expr_eq_value_into(fd, field, &mut values);
            for v in &values {
                by_key.insert(v, pos, collation);
            }
        }
    }

    let mut out = Vec::with_capacity(docs.len());
    for d in docs {
        // maxTimeMS: stop joining once the deadline passed (the router
        // answers the operation with mongod's 50).
        if kryptondb_core::deadline::exceeded() {
            break;
        }
        // Candidate foreign positions for this local doc.
        candidates.clear();
        if let (Some(lf), Some(ff)) = (local_field, foreign_field) {
            let _ = ff;
            lookup_join_values_into(&d, lf, &mut values, false);
            for v in &values {
                if let Some(positions) = by_key.positions(v, collation) {
                    candidates.extend_from_slice(positions);
                }
            }
            candidates.sort_unstable();
            candidates.dedup();
        }
        let mut joined: Vec<Document> = candidates
            .iter()
            .map(|p| foreign_docs[*p].clone())
            .collect();

        if !sub_pipeline.is_empty() {
            // `let` is evaluated once per local document; its variables are
            // available inside the sub-pipeline as $$name.
            //
            // A name whose expression is a field path that resolved to nothing
            // is bound to MISSING, not to null (probed 9.0.9).
            //
            // A `let` expression that ERRORS is not swallowed: mongod fails
            // the command with the executor's message and the error's own
            // code (probed 9.0.9: an add with a string is 14,
            // TypeMismatch).
            let (vars, missing) = match spec.get("let") {
                Some(Bson::Document(lets)) => {
                    let mut vars = Document::new();
                    let mut missing: Vec<&str> = Vec::new();
                    for (name, expr) in lets {
                        match kryptondb_core::expression::eval_let_binding(&d, expr) {
                            Ok(Some(v)) => {
                                vars.insert(name.clone(), v);
                            }
                            Ok(None) => missing.push(name.as_str()),
                            Err(e) => {
                                // The error is the command's error, not a
                                // silent null binding (probed 9.0.9 and
                                // 9.0.9).
                                let (code, code_name) =
                                    expression_error_code(&e).unwrap_or((168, "Location168"));
                                return Err(doc! {
                                    "ok": 0.0,
                                    "errmsg": format!(
                                        "Executor error during aggregate command on namespace: {ns} :: caused by :: {e}"
                                    ),
                                    "code": code,
                                    "codeName": code_name,
                                });
                            }
                        }
                    }
                    (vars, missing)
                }
                _ => (Document::new(), Vec::new()),
            };
            let substituted: Vec<Document> = if vars.is_empty() && missing.is_empty() {
                sub_pipeline.clone()
            } else {
                sub_pipeline
                    .iter()
                    .filter_map(|st| {
                        match kryptondb_core::document::apply_let_variables_missing(
                            &Bson::Document(st.clone()),
                            &vars,
                            &missing,
                        ) {
                            Bson::Document(sd) => Some(sd),
                            _ => None,
                        }
                    })
                    .collect()
            };
            // The equality fast path: one probe of the index over the value
            // `let` bound, then the sub-pipeline runs over the candidates
            // only. The probe has to be a superset of the equality (it is:
            // every document that passes it carries that value), and the
            // sub-pipeline still runs in full, so its remaining stages keep
            // their meaning.
            let probe = eq_join.as_ref().and_then(|(_, var)| {
                if missing.iter().any(|m| m == var) {
                    return None;
                }
                vars.get(var).map(|v| nullish_join_value(v.clone()))
            });
            joined = if let Some(value) = probe {
                candidates.clear();
                if let Some(positions) = by_key.positions(&value, collation) {
                    candidates.extend_from_slice(positions);
                }
                candidates.sort_unstable();
                candidates.dedup();
                let matched: Vec<Document> = candidates
                    .iter()
                    .map(|p| foreign_docs[*p].clone())
                    .collect();
                run_pipeline(
                    engine,
                    db,
                    from,
                    &substituted,
                    Some(matched),
                    collation,
                    snapshot,
                )?
            } else if joined.is_empty() && local_field.is_none() {
                run_pipeline(engine, db, from, &substituted, None, collation, snapshot)?
            } else {
                run_pipeline(
                    engine,
                    db,
                    from,
                    &substituted,
                    Some(joined),
                    collation,
                    snapshot,
                )?
            };
        }

        let mut nd = d;
        set_at_path(
            &mut nd,
            as_field,
            Bson::Array(joined.into_iter().map(Bson::Document).collect()),
        );
        out.push(nd);
    }
    Ok(out)
}

/// $graphLookup: recursive BFS over the foreign collection.
fn graph_lookup_stage(
    engine: &Engine,
    db: &str,
    docs: Vec<Document>,
    spec: &Document,
    collation: Option<&MongodCollator>,
    snapshot: Option<&kryptondb_core::DatabaseState>,
) -> Result<Vec<Document>, Document> {
    let required = |k: &str| -> Result<String, Document> {
        match spec.get(k).and_then(|v| v.as_str()).map(|s| s.to_string()) {
            Some(s) => Ok(s),
            None => Err(doc! {
                "ok": 0.0,
                "errmsg": format!("$graphLookup requires a '{}' field", k),
                "code": 40324_i32,
                "codeName": "Location40324",
            }),
        }
    };
    let from = required("from")?;
    let connect_from = required("connectFromField")?;
    let connect_to = required("connectToField")?;
    let as_field = required("as")?;
    let start_with = spec.get("startWith").cloned().ok_or_else(|| {
        doc! {
            "ok": 0.0,
            "errmsg": "$graphLookup requires a 'startWith' field",
            "code": 40324_i32,
            "codeName": "Location40324",
        }
    })?;
    let max_depth = spec.get("maxDepth").and_then(as_i64);
    if let Some(neg) = max_depth.filter(|n| *n < 0) {
        return Err(doc! {
            "ok": 0.0,
            "errmsg": format!("maxDepth must be non-negative, got {}", neg),
            "code": 40100_i32,
            "codeName": "Location40100",
        });
    }
    let depth_field = spec.get_str("depthField").ok().map(|s| s.to_string());
    let restrict = spec
        .get("restrictSearchWithMatch")
        .and_then(|v| v.as_document());

    let foreign_docs = run_pipeline(engine, db, &from, &[], None, collation, snapshot)?;
    // connectToField value -> foreign positions.
    let mut by_key = kryptondb_core::collection::JoinIndex::new();
    // The traversal's scratch buffer, reused from one document to the next.
    let mut values: Vec<Bson> = Vec::new();
    for (pos, fd) in foreign_docs.iter().enumerate() {
        expanded_path_values_into(fd, &connect_to, &mut values);
        for v in &values {
            by_key.insert(v, pos, collation);
        }
    }

    let mut out = Vec::with_capacity(docs.len());
    for d in docs {
        // maxTimeMS: stop the traversal once the deadline passed.
        if kryptondb_core::deadline::exceeded() {
            break;
        }
        let start_values = match eval_agg_expr(&d, &start_with) {
            Ok(Bson::Array(items)) => items,
            Ok(v) => vec![v],
            Err(e) => {
                let (code, name) = if kryptondb_core::js::is_js_error(&e) {
                    (139_i32, "JSInterpreterFailure")
                } else {
                    expression_error_code(&e).unwrap_or((168_i32, "Location168"))
                };
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": e,
                    "code": code,
                    "codeName": name,
                });
            }
        };
        let mut visited: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
        let mut results: Vec<(Document, i64)> = Vec::new();
        let mut frontier: Vec<(Bson, i64)> = start_values.into_iter().map(|v| (v, 0)).collect();
        while !frontier.is_empty() {
            let mut next: Vec<(Bson, i64)> = Vec::new();
            for (value, depth) in &frontier {
                let Some(positions) = by_key.positions(value, collation) else {
                    continue;
                };
                for &p in positions {
                    let fd = &foreign_docs[p];
                    let id_key = match fd.get("_id") {
                        Some(id) => kryptondb_core::document::encoded_key(id),
                        None => kryptondb_core::document::encoded_key(&Bson::Int64(p as i64)),
                    };
                    if !visited.insert(id_key) {
                        continue;
                    }
                    if let Some(r) = restrict {
                        if !kryptondb_core::document::matches(fd, r) {
                            continue;
                        }
                    }
                    let mut nd = fd.clone();
                    if let Some(df) = &depth_field {
                        nd.insert(df.clone(), Bson::Int64(*depth));
                    }
                    if max_depth.map(|m| *depth < m).unwrap_or(true) {
                        expanded_path_values_into(fd, &connect_from, &mut values);
                        next.extend(values.iter().cloned().map(|v| (v, depth + 1)));
                    }
                    results.push((nd, *depth));
                }
            }
            frontier = next;
        }
        let joined: Vec<Bson> = results
            .into_iter()
            .map(|(nd, _)| Bson::Document(nd))
            .collect();
        let mut nd = d;
        set_at_path(&mut nd, &as_field, Bson::Array(joined));
        out.push(nd);
    }
    Ok(out)
}

/// Resolve the target namespace of $out / $merge.
fn out_namespace(default_db: &str, spec: &Bson, stage: &str) -> Result<(String, String), Document> {
    match spec {
        Bson::String(c) => Ok((default_db.to_string(), c.clone())),
        Bson::Document(d) => {
            let db = d.get("db").and_then(|v| v.as_str()).map(|s| s.to_string());
            let coll = d
                .get("coll")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            match (db, coll) {
                (Some(db), Some(coll)) => Ok((db, coll)),
                _ => Err(doc! {
                    "ok": 0.0,
                    "errmsg": format!("{} namespace must be a string or {{db, coll}}", stage),
                    "code": 40324_i32,
                    "codeName": "Location40324",
                }),
            }
        }
        other => Err(doc! {
            "ok": 0.0,
            // mongod's $out/$merge wording (probed 9.0.9): $out is code
            // 16990, $merge is a TypeMismatch.
            "errmsg": if stage == "$merge" {
                format!("$merge requires a string or object argument, but found {}", bson_type_name(other))
            } else {
                format!("$out only supports a string or object argument, but found {}", bson_type_name(other))
            },
            "code": if stage == "$merge" { 14_i32 } else { 16990_i32 },
            "codeName": if stage == "$merge" { "TypeMismatch" } else { "Location16990" },
        }),
    }
}

/// $out: replace the target collection's contents with the pipeline output.
fn out_write(
    engine: &Engine,
    db: &str,
    coll: &str,
    docs: Vec<Document>,
    source_ns: &str,
) -> Result<(), Document> {
    // A SEALED database (a template) refuses $out. The check comes first:
    // the time-series branch below clears the buckets WITHOUT going through
    // the insert gate, so a gate placed after it would let a $out rewrite
    // the contents of a sealed template.
    if let Err(e) = engine.check_sealed(db) {
        return Err(map_engine_error(e));
    }
    // mongod: $out onto a view fails with the aggregate command's ns prefix.
    if engine.is_view(db, coll) {
        return Err(doc! {
            "ok": 0.0,
            "errmsg": format!(
                "Executor error during aggregate command on namespace: {source_ns} :: caused by :: Namespace {}.{} is a view, not a collection",
                db, coll
            ),
            "code": 166_i32,
            "codeName": "Location166",
        });
    }
    // $out onto a TIME-SERIES target is legal in mongod 8.3 (probed 14b):
    // the measurements replace the target's data, keeping it time-series.
    // Drop only the bucket contents, the spec must survive the write, so
    // the plain drop-and-recreate below never runs for a ts target.
    if engine.timeseries_options(db, coll).is_some() {
        engine.clear_timeseries_buckets(db, coll);
        let stored: Vec<kryptondb_core::raw::StoredDoc> = docs
            .into_iter()
            .filter_map(kryptondb_core::raw::StoredDoc::from_document)
            .collect();
        engine
            .insert_documents_reporting(db, coll, stored, true)
            .map_err(map_engine_error)?;
        return Ok(());
    }
    // Stage-then-swap: the documents are validated and keyed against a
    // private state first, and the live collection is replaced only once
    // every one of them was accepted. A failing write used to leave the
    // target dropped, with the pipeline's output nowhere.
    engine
        .replace_collection_contents(db, coll, docs)
        .map_err(map_engine_error)?;
    Ok(())
}
/// $merge: upsert/replace/keep/merge/fail each pipeline doc into the target.
fn merge_stage(
    engine: &Engine,
    default_db: &str,
    docs: Vec<Document>,
    spec: &Document,
    source_ns: &str,
) -> Result<(), Document> {
    // mongod: $merge onto a view fails like $out.
    {
        let target = spec.get("merge").or_else(|| spec.get("into")).cloned();
        if let Some(t) = target {
            if let Ok((tdb, tcoll)) = out_namespace(default_db, &t, "$merge") {
                // $merge onto a time-series target: mongod's unique-join
                // check fails on the buckets index (probed 14, exact text).
                if engine.timeseries_options(&tdb, &tcoll).is_some() {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "Cannot find index to verify that join fields will be unique: Timeseries collections cannot have unique indexes ",
                        "code": 1074330_i32,
                        "codeName": "Location1074330",
                    });
                }
                if engine.is_view(&tdb, &tcoll) {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": format!(
                            "Executor error during aggregate command on namespace: {source_ns} :: caused by :: Namespace {}.{} is a view, not a collection",
                            tdb, tcoll
                        ),
                        "code": 166_i32,
                        "codeName": "Location166",
                    });
                }
            }
        }
    }
    let target = spec
        .get("merge")
        .or_else(|| spec.get("into"))
        .ok_or_else(|| {
            doc! {
                "ok": 0.0,
                "errmsg": "$merge requires a 'merge' or 'into' field",
                "code": 40324_i32,
                "codeName": "Location40324",
            }
        })?;
    let (tdb, tcoll) = out_namespace(default_db, target, "$merge")?;
    // A SEALED database (a template) refuses $merge, for the same reason
    // $out is refused: the target's contents must not change.
    if let Err(e) = engine.check_sealed(&tdb) {
        return Err(map_engine_error(e));
    }
    let on: Vec<String> = match spec.get("on") {
        Some(Bson::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect(),
        Some(Bson::String(s)) => vec![s.clone()],
        None => vec!["_id".to_string()],
        _ => {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": "$merge 'on' must be a string or array of strings",
                "code": 40324_i32,
                "codeName": "Location40324",
            })
        }
    };
    // `whenMatched` is either one of the four keywords or a PIPELINE (an
    // array of stages, or the string "pipeline" with `whenMatchedPipeline`).
    // The pipeline form runs over the existing target document with `$$new`
    // and `$$existing` available.
    enum WhenMatched {
        Keyword(String),
        Pipeline(Vec<Document>),
    }
    let when_matched = match spec.get("whenMatched") {
        None => WhenMatched::Keyword("merge".to_string()),
        Some(Bson::String(s)) if s == "pipeline" => {
            let stages = spec
                .get_array("whenMatchedPipeline")
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_document().cloned())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if stages.is_empty() {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": "$merge whenMatched 'pipeline' requires a 'whenMatchedPipeline' array of stages",
                    "code": 40324_i32,
                    "codeName": "Location40324",
                });
            }
            WhenMatched::Pipeline(stages)
        }
        Some(Bson::String(s)) => WhenMatched::Keyword(s.clone()),
        Some(Bson::Array(stages)) => {
            let stages: Vec<Document> = stages
                .iter()
                .filter_map(|v| v.as_document().cloned())
                .collect();
            if stages.is_empty() {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": "$merge whenMatched pipeline must not be empty",
                    "code": 40324_i32,
                    "codeName": "Location40324",
                });
            }
            WhenMatched::Pipeline(stages)
        }
        Some(_) => {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": "$merge whenMatched must be a string or an array of pipeline stages",
                "code": 40324_i32,
                "codeName": "Location40324",
            })
        }
    };
    if let WhenMatched::Keyword(kw) = &when_matched {
        if !matches!(kw.as_str(), "replace" | "keepExisting" | "merge" | "fail") {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!("$merge whenMatched '{}' is not supported", kw),
                "code": 40324_i32,
                "codeName": "Location40324",
            });
        }
    }
    let when_not_matched = spec
        .get_str("whenNotMatched")
        .unwrap_or("insert")
        .to_string();
    if !matches!(when_not_matched.as_str(), "insert" | "discard" | "fail") {
        return Err(doc! {
            "ok": 0.0,
            "errmsg": format!("$merge whenNotMatched '{}' is not supported", when_not_matched),
            "code": 40324_i32,
            "codeName": "Location40324",
        });
    }

    // `on` must be backed by a UNIQUE index: the merge identifies a target
    // document by those fields, and without the constraint the target could
    // hold two documents with the same key, so `whenMatched` would have no
    // single document to merge onto (mongod refuses the stage outright;
    // `_id` always has its own unique index).
    if on != ["_id".to_string()] {
        check_merge_identity_index(engine, &tdb, &tcoll, &on)?;
    }
    // Target index: composite on-key -> doc.
    let target_docs = run_pipeline(engine, &tdb, &tcoll, &[], None, None, None)?;
    let mut index: std::collections::HashMap<Vec<u8>, Document> = std::collections::HashMap::new();
    for td in target_docs {
        let mut key: Vec<u8> = Vec::new();
        for f in &on {
            let v = kryptondb_core::document::get_path_values(&td, f)
                .first()
                .cloned()
                .cloned()
                .unwrap_or(Bson::Null);
            key.extend(kryptondb_core::document::encoded_key(&v));
        }
        index.insert(key, td);
    }

    let mut inserts: Vec<Document> = Vec::new();
    let mut replacements: Vec<Document> = Vec::new();
    for d in docs {
        let mut key: Vec<u8> = Vec::new();
        for f in &on {
            let v = kryptondb_core::document::get_path_values(&d, f)
                .first()
                .cloned()
                .cloned()
                .unwrap_or(Bson::Null);
            key.extend(kryptondb_core::document::encoded_key(&v));
        }
        match index.get(&key) {
            Some(existing) => match &when_matched {
                WhenMatched::Pipeline(stages) => {
                    // The pipeline's output replaces the target document.
                    // `$$new` is the incoming document, `$$existing` the
                    // target's.
                    let merged = run_merge_pipeline(stages, &d, existing)?;
                    replacements.push(merged);
                }
                WhenMatched::Keyword(kw) => match kw.as_str() {
                    "keepExisting" => {}
                    "fail" => {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": "$merge failed with whenMatched: fail",
                            "code": 11000_i32,
                            "codeName": "DuplicateKey",
                        })
                    }
                    "replace" => {
                        replacements.push(d);
                    }
                    _ => {
                        // merge: input fields win over existing fields.
                        let mut merged = existing.clone();
                        for (k, v) in d {
                            merged.insert(k, v);
                        }
                        replacements.push(merged);
                    }
                },
            },
            None => match when_not_matched.as_str() {
                "discard" => {}
                "fail" => {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "$merge failed with whenNotMatched: fail",
                        "code": 13113_i32,
                        "codeName": "MergeStageNoMatchingDocument",
                    })
                }
                _ => inserts.push(d),
            },
        }
    }

    if !replacements.is_empty() {
        // Replace through delete+insert to keep index maintenance simple.
        for d in replacements {
            let mut key_filter = Document::new();
            for f in &on {
                if let Some(v) = kryptondb_core::document::get_path_values(&d, f).first() {
                    key_filter.insert(f.clone(), (*v).clone());
                }
            }
            engine
                .delete_documents(&tdb, &tcoll, &key_filter, Some(1))
                .map_err(map_engine_error)?;
            engine
                .insert_documents(&tdb, &tcoll, vec![d])
                .map_err(map_engine_error)?;
        }
    }
    if !inserts.is_empty() {
        engine
            .insert_documents(&tdb, &tcoll, inserts)
            .map_err(map_engine_error)?;
    }
    Ok(())
}

/// The unique index `$merge` needs behind its `on` fields, if the target has
/// one: the index's key must name exactly those fields, in order, and be
/// unique.
fn check_merge_identity_index(
    engine: &Engine,
    db: &str,
    coll: &str,
    on: &[String],
) -> Result<(), Document> {
    for index in engine.list_indexes(db, coll) {
        if !index.unique {
            continue;
        }
        let fields: Vec<&str> = index.key.keys().map(|f| f.as_str()).collect();
        if fields.len() == on.len() && fields.iter().zip(on).all(|(a, b)| *a == b.as_str()) {
            return Ok(());
        }
    }
    let wanted: Vec<Bson> = on
        .iter()
        .map(|f| Bson::Document(doc! { f.as_str(): 1_i32 }))
        .collect();
    Err(doc! {
        "ok": 0.0,
        "errmsg": format!(
            "cannot find a unique index on {{{}}} for $merge's 'on' fields",
            on.join(", ")
        ),
        "code": 51183_i32,
        "codeName": "Location51183",
        "_wanted": Bson::Array(wanted),
    })
}

/// Run a `$merge` `whenMatched` pipeline over the existing target document.
///
/// The pipeline sees the target document as its input and `$$new` /
/// `$$existing` as variables, exactly like mongod's merge pipeline.
fn run_merge_pipeline(
    stages: &[Document],
    new_doc: &Document,
    existing: &Document,
) -> Result<Document, Document> {
    let mut vars = Document::new();
    vars.insert("new", Bson::Document(new_doc.clone()));
    vars.insert("existing", Bson::Document(existing.clone()));
    let mut current = existing.clone();
    for stage in stages {
        let Some((name, spec)) = stage.iter().next() else {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": "$merge whenMatched pipeline stage must not be empty",
                "code": 40324_i32,
                "codeName": "Location40324",
            });
        };
        match name.as_str() {
            "$set" | "$addFields" => {
                let Bson::Document(fields) = spec else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": format!("{name} specification must be an object"),
                        "code": 40324_i32,
                        "codeName": "Location40324",
                    });
                };
                // The values are computed first (the expression context
                // borrows the document), then applied.
                let assignments: Vec<(String, Bson)> = {
                    let ctx = kryptondb_core::expression::EvalContext::with_vars(
                        &current,
                        Some(std::rc::Rc::new(vars.clone())),
                    );
                    let mut out: Vec<(String, Bson)> = Vec::new();
                    for (path, expr) in fields {
                        let value = kryptondb_core::expression::eval_expression_ctx(&ctx, expr)
                            .map_err(merge_stage_error)?;
                        if value == Bson::MinKey {
                            continue;
                        }
                        out.push((path.clone(), value));
                    }
                    out
                };
                for (path, value) in assignments {
                    set_path(&mut current, &path, value);
                }
            }
            "$unset" => {
                let paths: Vec<String> = match spec {
                    Bson::String(s) => vec![s.clone()],
                    Bson::Array(items) => items
                        .iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect(),
                    _ => Vec::new(),
                };
                for path in paths {
                    unset_path(&mut current, &path);
                }
            }
            "$replaceRoot" | "$replaceWith" => {
                let root = match spec {
                    Bson::Document(d) => d.get("newRoot").cloned().unwrap_or(Bson::Null),
                    other => other.clone(),
                };
                let value = {
                    let ctx = kryptondb_core::expression::EvalContext::with_vars(
                        &current,
                        Some(std::rc::Rc::new(vars.clone())),
                    );
                    kryptondb_core::expression::eval_expression_ctx(&ctx, &root)
                        .map_err(merge_stage_error)?
                };
                let Bson::Document(new_doc) = value else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": format!("{name} expression must evaluate to an object"),
                        "code": 40324_i32,
                        "codeName": "Location40324",
                    });
                };
                current = new_doc;
            }
            "$project" => {
                let Bson::Document(fields) = spec else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "$project specification must be an object",
                        "code": 40324_i32,
                        "codeName": "Location40324",
                    });
                };
                let mut projected = Document::new();
                {
                    let ctx = kryptondb_core::expression::EvalContext::with_vars(
                        &current,
                        Some(std::rc::Rc::new(vars.clone())),
                    );
                    for (field, value) in fields {
                        match value {
                            Bson::Int32(1) | Bson::Int64(1) | Bson::Boolean(true) => {
                                if let Some(v) =
                                    kryptondb_core::document::get_nested(&current, field).cloned()
                                {
                                    set_path(&mut projected, field, v);
                                }
                            }
                            Bson::Int32(0) | Bson::Int64(0) | Bson::Boolean(false) => {}
                            expr => {
                                let computed =
                                    kryptondb_core::expression::eval_expression_ctx(&ctx, expr)
                                        .map_err(merge_stage_error)?;
                                set_path(&mut projected, field, computed);
                            }
                        }
                    }
                }
                if let Some(id) = current.get("_id").cloned() {
                    projected.insert("_id".to_string(), id);
                }
                current = projected;
            }
            other => {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": format!(
                        "$merge whenMatched pipeline does not support stage '{}'",
                        other
                    ),
                    "code": 40324_i32,
                    "codeName": "Location40324",
                })
            }
        }
    }
    Ok(current)
}

/// A `$merge` pipeline evaluation error, in mongod's stage shape.
fn merge_stage_error(message: String) -> Document {
    doc! { "ok": 0.0, "errmsg": message, "code": 40324_i32, "codeName": "Location40324" }
}

/// Set a dotted path in a document, creating intermediate documents.
fn set_path(doc: &mut Document, path: &str, value: Bson) {
    let parts: Vec<&str> = path.split('.').collect();
    if parts.len() == 1 {
        doc.insert(path.to_string(), value);
        return;
    }
    let cursor = doc;
    for part in &parts[..parts.len() - 1] {
        if !matches!(cursor.get(*part), Some(Bson::Document(_))) {
            cursor.insert((*part).to_string(), Bson::Document(Document::new()));
        }
        // Re-borrow the nested document for the next segment.
        let Bson::Document(next) = cursor.get(*part).unwrap().clone() else {
            return;
        };
        cursor.insert((*part).to_string(), Bson::Document(next));
    }
    cursor.insert(parts[parts.len() - 1].to_string(), value);
}

/// Remove a dotted path from a document.
fn unset_path(doc: &mut Document, path: &str) {
    let parts: Vec<&str> = path.split('.').collect();
    if parts.len() == 1 {
        doc.remove(path);
        return;
    }
    let Some(Bson::Document(parent)) = doc.get_mut(parts[0]) else {
        return;
    };
    unset_path(parent, &parts[1..].join("."));
}

/// $bucket: fixed boundaries, optional default bucket, output accumulators.
/// String keys and boundaries compare under the operation's collation.
fn bucket_stage(
    docs: Vec<Document>,
    spec: &Document,
    collation: Option<&MongodCollator>,
) -> Result<Vec<Document>, Document> {
    let group_by = spec.get("groupBy").cloned().ok_or_else(|| {
        doc! { "ok": 0.0, "errmsg": "$bucket requires a 'groupBy'", "code": 40198_i32, "codeName": "Location40198" }
    })?;
    let boundaries: Vec<Bson> = spec
        .get("boundaries")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            doc! { "ok": 0.0, "errmsg": "$bucket requires a 'boundaries' array", "code": 40198_i32, "codeName": "Location40198" }
        })
        .cloned()?;
    if boundaries.len() < 2 {
        return Err(doc! {
            "ok": 0.0,
            "errmsg": "$bucket 'boundaries' requires at least two elements",
            "code": 40191_i32,
            "codeName": "Location40191",
        });
    }
    let default_key = spec.get("default");
    let output = spec.get("output").and_then(|v| v.as_document());

    let mut buckets: Vec<Vec<Document>> = vec![Vec::new(); boundaries.len() - 1];
    let mut default_bucket: Vec<Document> = Vec::new();
    for d in docs {
        let key = match eval_agg_expr(&d, &group_by) {
            Ok(k) => k,
            Err(e) => {
                return Err(
                    doc! { "ok": 0.0, "errmsg": e, "code": 40234_i32, "codeName": "Location40234" },
                )
            }
        };
        let mut placed_at: Option<usize> = None;
        for (i, _w) in buckets.iter().enumerate() {
            let lo = &boundaries[i];
            let hi = &boundaries[i + 1];
            let ord_lo = kryptondb_core::collection::cmp_values_collated(collation, &key, lo);
            let ord_hi = kryptondb_core::collection::cmp_values_collated(collation, &key, hi);
            if ord_lo != std::cmp::Ordering::Less && ord_hi == std::cmp::Ordering::Less {
                placed_at = Some(i);
                break;
            }
        }
        match placed_at {
            Some(i) => buckets[i].push(d),
            None if default_key.is_some() => default_bucket.push(d),
            None => {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": "$bucket could not find a matching branch for an input, and no default was specified",
                    "code": 7158303_i32,
                    "codeName": "Location7158303",
                })
            }
        }
    }

    let mut out = Vec::new();
    for (i, w) in buckets.into_iter().enumerate() {
        if w.is_empty() {
            continue; // MongoDB omits empty buckets
        }
        let mut row = Document::new();
        row.insert("_id", boundaries[i].clone());
        if let Some(output) = output {
            for (k, acc) in output {
                let Bson::Document(acc_doc) = acc else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": format!("$bucket output '{}' must be an accumulator", k),
                        "code": 40234_i32,
                        "codeName": "Location40234",
                    });
                };
                // An accumulator object names exactly one operator: an
                // empty one is a malformed spec, never a panic.
                let Some((op, arg)) = acc_doc.iter().next().map(|(k, v)| (k.clone(), v.clone()))
                else {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": format!(
                            "$bucket output '{}' must name an accumulator operator",
                            k
                        ),
                        "code": 40234_i32,
                        "codeName": "Location40234",
                    });
                };
                match accumulate(&op, &arg, &w, &boundaries[i]) {
                    Ok(v) => {
                        row.insert(k.clone(), v);
                    }
                    Err((code, e)) => {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": e,
                            "code": code,
                            "codeName": percentile_code_name(code),
                        })
                    }
                }
            }
        } else {
            row.insert("count", super::common::num(w.len() as i64));
        }
        out.push(row);
    }
    if let Some(dk) = default_key {
        if !default_bucket.is_empty() {
            let mut row = Document::new();
            row.insert("_id", dk.clone());
            if let Some(output) = output {
                for (k, acc) in output {
                    if let Bson::Document(acc_doc) = acc {
                        if let Some((op, arg)) = acc_doc.iter().next() {
                            match accumulate(op, arg, &default_bucket, &dk) {
                                Ok(v) => {
                                    row.insert(k.clone(), v);
                                }
                                Err((code, e)) => {
                                    return Err(doc! {
                                        "ok": 0.0,
                                        "errmsg": e,
                                        "code": code,
                                        "codeName": percentile_code_name(code),
                                    })
                                }
                            }
                        }
                    }
                }
            } else {
                row.insert("count", super::common::num(default_bucket.len() as i64));
            }
            out.push(row);
        }
    }
    Ok(out)
}

/// $bucketAuto: approximately even-count buckets over the sorted group keys
/// (no granularity support, loud error at the stage arm). String keys sort
/// under the operation's collation.
fn bucket_auto_stage(
    docs: Vec<Document>,
    spec: &Document,
    collation: Option<&MongodCollator>,
) -> Result<Vec<Document>, Document> {
    let group_by = spec.get("groupBy").cloned().ok_or_else(|| {
        doc! { "ok": 0.0, "errmsg": "$bucketAuto requires a 'groupBy'", "code": 40239_i32, "codeName": "Location40239" }
    })?;
    // mongod's granularity option: preferred-number series snap the bucket
    // boundaries. Supported series per mongod docs.
    let granularity: Option<String> = match spec.get("granularity") {
        None | Some(Bson::Null) => None,
        Some(Bson::String(g)) => {
            const SERIES: &[&str] = &[
                "R5",
                "R10",
                "R20",
                "R40",
                "R80",
                "1-2-5",
                "E6",
                "E12",
                "E24",
                "E48",
                "E96",
                "E192",
                "POWERSOF2",
            ];
            if !SERIES.contains(&g.as_str()) {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": format!("The granularity argument has value: '{}', but only the following are allowed: R5, R10, R20, R40, R80, 1-2-5, E6, E12, E24, E48, E96, E192, POWERSOF2", g),
                    "code": 40255_i32,
                    "codeName": "Location40255",
                });
            }
            if spec.get("output").is_some() {
                // mongod: granularity cannot be combined with output.
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": "Cannot use granularity with output",
                    "code": 40256_i32,
                    "codeName": "Location40256",
                });
            }
            Some(g.clone())
        }
        _ => {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": "granularity must be a string",
                "code": 40255_i32,
                "codeName": "Location40255",
            })
        }
    };
    let n_buckets = spec
        .get("buckets")
        .and_then(as_i64)
        .filter(|n| *n > 0)
        .ok_or_else(|| {
            doc! { "ok": 0.0, "errmsg": "$bucketAuto requires a positive 'buckets' integer", "code": 40254_i32, "codeName": "Location40254" }
        })? as usize;
    let output = spec.get("output").and_then(|v| v.as_document());

    let mut keyed: Vec<(Bson, Document)> = Vec::with_capacity(docs.len());
    for d in docs {
        let key = match eval_agg_expr(&d, &group_by) {
            Ok(k) => k,
            Err(e) => {
                return Err(
                    doc! { "ok": 0.0, "errmsg": e, "code": 40234_i32, "codeName": "Location40234" },
                )
            }
        };
        keyed.push((key, d));
    }
    keyed.sort_by(|a, b| kryptondb_core::collection::cmp_values_collated(collation, &a.0, &b.0));

    // Even splits; a boundary never splits equal keys, the earlier bucket
    // absorbs runs of identical values (MongoDB's approximate behavior).
    let mut rows: Vec<(Option<Bson>, Option<Bson>, Vec<Document>)> = Vec::new();
    let total = keyed.len();
    let mut idx = 0usize;
    for b in 0..n_buckets {
        if idx >= total {
            break;
        }
        let target_end = ((b + 1) * total).div_ceil(n_buckets);
        let mut end = target_end.min(total);
        while end < total
            && kryptondb_core::collection::cmp_values_collated(
                collation,
                &keyed[end].0,
                &keyed[end - 1].0,
            ) == std::cmp::Ordering::Equal
        {
            end += 1;
        }
        let lo = keyed[idx].0.clone();
        let hi = if end == total {
            None
        } else {
            Some(keyed[end].0.clone())
        };
        let bucket: Vec<Document> = keyed[idx..end].iter().map(|(_, d)| d.clone()).collect();
        idx = end;
        rows.push((Some(lo), hi, bucket));
    }
    // Merge a trailing same-key overflow bucket, if any.
    if idx < total {
        let bucket: Vec<Document> = keyed[idx..].iter().map(|(_, d)| d.clone()).collect();
        let lo = keyed[idx].0.clone();
        rows.push((Some(lo), None, bucket));
    }

    // mongod's LAST bucket's "_id.max" is the largest key, not null (probed
    // 9.0.9: the buckets are [min, max) and the last one is
    // closed, so its max is the largest key).
    if let Some(last) = rows.last_mut() {
        if last.1.is_none() {
            last.1 = Some(keyed[total - 1].0.clone());
        }
    }

    // Granularity: round every boundary into the series; a boundary may
    // round up past the bucket's max, in which case mongod merges the
    // bucket into its neighbor (documents move down, approximate).
    if let Some(g) = &granularity {
        rows = apply_granularity(rows, g);
    }

    let mut out = Vec::new();
    for (lo, hi, bucket) in rows {
        if bucket.is_empty() {
            continue;
        }
        let mut bounds = Document::new();
        bounds.insert("min", lo.unwrap_or(Bson::Null));
        bounds.insert("max", hi.unwrap_or(Bson::Null));
        let id = Bson::Document(bounds);
        let mut row = Document::new();
        row.insert("_id", id.clone());
        // mongod's bucket count is an Int32 (probed 9.0.9).
        row.insert("count", Bson::Int32(bucket.len() as i32));
        if let Some(output) = output {
            for (k, acc) in output {
                if let Bson::Document(acc_doc) = acc {
                    if let Some((op, arg)) = acc_doc.iter().next() {
                        match accumulate(op, arg, &bucket, &id) {
                            Ok(v) => {
                                row.insert(k.clone(), v);
                            }
                            Err((code, e)) => {
                                return Err(doc! {
                                    "ok": 0.0,
                                    "errmsg": e,
                                    "code": code,
                                    "codeName": percentile_code_name(code),
                                })
                            }
                        }
                    }
                }
            }
        }
        out.push(row);
    }
    Ok(out)
}

/// Preferred-number series for `$bucketAuto` granularity, scaled by powers
/// of ten like mongod's implementation.
fn preferred_series(name: &str) -> Vec<f64> {
    match name {
        "R5" => vec![1.0, 1.6, 2.5, 4.0, 6.3],
        "R10" => vec![1.0, 1.25, 1.6, 2.0, 2.5, 3.2, 4.0, 5.0, 6.3, 8.0],
        "R20" => vec![
            1.0, 1.12, 1.25, 1.4, 1.6, 1.8, 2.0, 2.24, 2.5, 2.8, 3.15, 3.55, 4.0, 4.5, 5.0, 5.6,
            6.3, 7.1, 8.0, 9.0,
        ],
        "R40" | "R80" => {
            // Dense Renard series: generate by quarter/half-steps of R80.
            let r80: Vec<f64> = (0..80).map(|i| 10f64.powf(i as f64 / 80.0)).collect();
            if name == "R80" {
                r80
            } else {
                r80.into_iter().step_by(2).collect()
            }
        }
        "1-2-5" => vec![1.0, 2.0, 5.0],
        "POWERSOF2" => vec![1.0, 2.0, 4.0, 8.0],
        "E6" => vec![1.0, 1.5, 2.2, 3.3, 4.7, 6.8],
        "E12" => vec![1.0, 1.2, 1.5, 1.8, 2.2, 2.7, 3.3, 3.9, 4.7, 5.6, 6.8, 8.2],
        "E24" => vec![
            1.0, 1.1, 1.2, 1.3, 1.5, 1.6, 1.8, 2.0, 2.2, 2.4, 2.7, 3.0, 3.3, 3.6, 3.9, 4.3, 4.7,
            5.1, 5.6, 6.2, 6.8, 7.5, 8.2, 9.1,
        ],
        "E48" | "E96" | "E192" => {
            let per_decade = match name {
                "E48" => 48,
                "E96" => 96,
                _ => 192,
            };
            (0..per_decade)
                .map(|i| {
                    let v = 10f64.powf(i as f64 / per_decade as f64);
                    (v * 100.0).round() / 100.0
                })
                .collect()
        }
        _ => vec![1.0],
    }
}

/// The smallest series value ≥ x, in the decade implied by x's magnitude.
fn round_up_series(x: f64, series: &[f64]) -> f64 {
    if !x.is_finite() || x <= 0.0 {
        return x;
    }
    let decade = 10f64.powf(x.abs().log10().floor());
    let mut scaled = x / decade;
    // If x is exactly a series value in its decade, keep it; otherwise round
    // up within the decade, rolling over to the next decade past 10.
    for &s in series {
        if scaled <= s * (1.0 + 1e-12) {
            return s * decade;
        }
    }
    // Everything rounded above the largest series value: next decade's first.
    scaled = series[0] * decade * 10.0;
    scaled
}

/// Round bucket boundaries into the granularity series. Returns rows with
/// min = rounded lower boundary, max = rounded upper boundary; boundaries
/// may exceed the true data max (mongod allows rounded bounds past data).
fn apply_granularity(
    rows: Vec<(Option<Bson>, Option<Bson>, Vec<Document>)>,
    name: &str,
) -> Vec<(Option<Bson>, Option<Bson>, Vec<Document>)> {
    let series = preferred_series(name);
    let pow2 = name == "POWERSOF2";
    rows.into_iter()
        .map(|(lo, hi, bucket)| {
            let round = |v: Option<Bson>| -> Option<Bson> {
                let v = v?;
                let x = as_f64(&v)?;
                if x <= 0.0 {
                    return Some(v);
                }
                let rounded = if pow2 {
                    // Smallest power of two ≥ x.

                    f64::powi(2.0, x.log2().ceil() as i32)
                } else {
                    round_up_series(x, &series)
                };
                Some(round_numbers_exact(rounded))
            };
            (round(lo), round(hi), bucket)
        })
        .collect()
}

/// Render a rounded boundary as the tightest BSON number that holds it.
fn round_numbers_exact(x: f64) -> Bson {
    if x.fract() == 0.0 && x.abs() < i32::MAX as f64 {
        Bson::Int32(x as i32)
    } else if x.fract() == 0.0 {
        Bson::Int64(x as i64)
    } else {
        Bson::Double(x)
    }
}

// ---------------------------------------------------------------------------
/// The mean of the numbers an accumulator has seen.
///
/// The series is added up by the same two-lane total a `$sum` uses and the
/// numbers that went into it are counted, so a value that is not a number is
/// not part of the series. A series with nothing in it has no mean, which is
/// what makes a covariance's first pair contribute nothing.
#[derive(Default)]
struct Mean {
    /// The total of the numbers.
    total: kryptondb_core::mongo_sum::MongoSum,
    /// How many numbers the series holds.
    seen: u64,
}

impl Mean {
    /// Fold one value into the series.
    fn add(&mut self, value: &Bson) {
        if self.total.add(value) {
            self.seen += 1;
        }
    }

    /// The mean of the series: the total divided by the count of the numbers
    /// that went into it, as a decimal128 when the series held a decimal and
    /// as a double otherwise.
    fn value(&self) -> Bson {
        if self.seen == 0 {
            return Bson::Null;
        }
        self.total.avg_value(self.seen)
    }
}

/// A number that is not finite.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum NotFinite {
    /// A NaN.
    NotANumber,
    /// An infinity, and which way it points.
    Infinity {
        /// Whether the infinity points down.
        negative: bool,
    },
}

/// The way a number fails to be finite, if it does.
///
/// A decimal that is not finite is read the same way as a double that is
/// not finite: a NaN is a NaN and an infinity is an infinity.
fn not_finite(value: &Bson) -> Option<NotFinite> {
    match value {
        Bson::Double(f) if f.is_nan() => Some(NotFinite::NotANumber),
        Bson::Double(f) if f.is_infinite() => Some(NotFinite::Infinity {
            negative: f.is_sign_negative(),
        }),
        Bson::Decimal128(raw) => {
            let view = kryptondb_core::dec128::decode(raw);
            if view.nan {
                Some(NotFinite::NotANumber)
            } else if view.inf {
                Some(NotFinite::Infinity { negative: view.neg })
            } else {
                None
            }
        }
        _ => None,
    }
}

/// What a pair of numbers is worth when one of them is not finite.
///
/// A NaN anywhere in the pair makes the pair's worth a NaN, and so does
/// an infinity that meets its opposite; an infinity that meets a finite
/// number stands.
fn pair_outcome(first: Option<NotFinite>, second: Option<NotFinite>) -> Option<NotFinite> {
    match (first, second) {
        (Some(NotFinite::NotANumber), _) | (_, Some(NotFinite::NotANumber)) => {
            Some(NotFinite::NotANumber)
        }
        (Some(NotFinite::Infinity { negative: a }), Some(NotFinite::Infinity { negative: b })) => {
            // Two infinities that point opposite ways make a NaN; two that
            // point the same way are that infinity.
            if a == b {
                Some(NotFinite::Infinity { negative: a })
            } else {
                Some(NotFinite::NotANumber)
            }
        }
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

/// The value a pair of numbers takes when one of them is not finite.
///
/// The pair's value keeps the shape of the pair: a pair that holds a
/// decimal answers a decimal, and every other pair answers a double.
fn not_finite_value(pair: &[Bson], outcome: NotFinite) -> Bson {
    let decimal = matches!(pair[0], Bson::Decimal128(_)) || matches!(pair[1], Bson::Decimal128(_));
    match (decimal, outcome) {
        (true, NotFinite::NotANumber) => Bson::Decimal128(
            kryptondb_core::dec128::encode(&kryptondb_core::dec128::Dec128 {
                neg: false,
                nan: true,
                inf: false,
                coeff: 0,
                exp: 0,
            })
            .unwrap(),
        ),
        (false, NotFinite::NotANumber) => Bson::Double(f64::NAN),
        (true, NotFinite::Infinity { negative }) => Bson::Decimal128(
            kryptondb_core::dec128::encode(&kryptondb_core::dec128::Dec128 {
                neg: negative,
                nan: false,
                inf: true,
                coeff: 0,
                exp: 0,
            })
            .unwrap(),
        ),
        (false, NotFinite::Infinity { negative }) => Bson::Double(if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }),
    }
}

/// A running covariance over pairs of numbers.
///
/// The covariance is worked out of the running means of the two numbers of
/// each pair and of a running sum of the products of their deviations, so it
/// is one pass and no second look at the documents. A pair whose numbers are
/// all finite is counted; a pair that holds a number which is not finite
/// contributes its worth to the sum and is not counted.
#[derive(Default)]
struct RunningCovariance {
    /// How many pairs have been folded in.
    seen: i64,
    /// The running mean of the first number of each pair.
    first: Mean,
    /// The running mean of the second number of each pair.
    second: Mean,
    /// The running sum of the products of the deviations.
    moment: kryptondb_core::mongo_sum::MongoSum,
}

impl RunningCovariance {
    /// Fold one pair in.
    fn add(&mut self, pair: &[Bson]) {
        if let Some(outcome) = pair_outcome(not_finite(&pair[0]), not_finite(&pair[1])) {
            self.moment.add(&not_finite_value(pair, outcome));
            return;
        }
        self.seen += 1;
        let first_delta = pair_arith(&pair[0], &self.first.value(), PairOp::Sub);
        self.first.add(&pair[0]);
        self.second.add(&pair[1]);
        let second_delta = pair_arith(&pair[1], &self.second.value(), PairOp::Sub);
        self.moment
            .add(&pair_arith(&first_delta, &second_delta, PairOp::Mul));
    }

    /// The covariance of the pairs folded in.
    fn value(&self, sample: bool) -> Bson {
        if self.seen == 1 && !sample {
            // A single pair has no spread to report, so its population
            // covariance is zero.
            return Bson::Double(0.0);
        }
        let divisor = if sample { self.seen - 1 } else { self.seen };
        if divisor <= 0 {
            return Bson::Null;
        }
        divided(self.moment.get_value(), divisor)
    }
}

/// What the covariance's two arithmetic steps do to a pair.
#[derive(Clone, Copy)]
enum PairOp {
    Sub,
    Mul,
}

/// The covariance's arithmetic on one pair of numbers.
///
/// A null poisons, a pair that holds a decimal is computed exactly (the other
/// side read at its exact value), and every other pair is computed in
/// doubles.
fn pair_arith(a: &Bson, b: &Bson, op: PairOp) -> Bson {
    if matches!(a, Bson::Null) || matches!(b, Bson::Null) {
        return Bson::Null;
    }
    if matches!(a, Bson::Decimal128(_)) || matches!(b, Bson::Decimal128(_)) {
        let (x, y) = (exact_view(a), exact_view(b));
        let result = match op {
            PairOp::Sub => kryptondb_core::dec128::dec_sub(&x, &y),
            PairOp::Mul => kryptondb_core::dec128::dec_mul(&x, &y),
        };
        return kryptondb_core::dec128::encode(&result)
            .map(Bson::Decimal128)
            .unwrap_or(Bson::Null);
    }
    let (x, y) = (
        kryptondb_core::document::as_f64(a).unwrap_or(0.0),
        kryptondb_core::document::as_f64(b).unwrap_or(0.0),
    );
    Bson::Double(match op {
        PairOp::Sub => x - y,
        PairOp::Mul => x * y,
    })
}

/// A number as an exact decimal: an integer and a decimal are exact already,
/// and a double is read at its exact binary value.
fn exact_view(v: &Bson) -> kryptondb_core::dec128::Dec128 {
    match v {
        Bson::Decimal128(raw) => kryptondb_core::dec128::decode(raw),
        other => kryptondb_core::dec128::view_of_double(
            kryptondb_core::document::as_f64(other).unwrap_or(0.0),
        ),
    }
}

/// A total divided by a count: exact when the total is a decimal, a double
/// otherwise.
fn divided(total: Bson, divisor: i64) -> Bson {
    match total {
        Bson::Decimal128(raw) => {
            let view = kryptondb_core::dec128::decode(&raw);
            if view.nan || view.inf {
                return Bson::Decimal128(raw);
            }
            let quotient = kryptondb_core::dec128::dec_div(
                &view,
                &kryptondb_core::dec128::view_of_int(divisor),
            );
            kryptondb_core::dec128::encode(&quotient)
                .map(Bson::Decimal128)
                .unwrap_or(Bson::Null)
        }
        other => {
            Bson::Double(kryptondb_core::document::as_f64(&other).unwrap_or(0.0) / divisor as f64)
        }
    }
}

// $setWindowFields / $fill / $densify / $redact
// ---------------------------------------------------------------------------

enum WindowKind {
    Documents(Option<i64>, Option<i64>),
    /// range: [lo, hi] in sortBy-value units (numeric only in v1).
    Range(Option<f64>, Option<f64>),
}

fn parse_window(spec: Option<&Bson>) -> Result<WindowKind, (i32, String)> {
    let Some(Bson::Document(w)) = spec else {
        return Ok(WindowKind::Documents(None, None));
    };
    // {documents: [lo, hi]}, offsets; "current" = 0, "unbounded" = open.
    if let Some(Bson::Array(bounds)) = w.get("documents") {
        if bounds.len() != 2 {
            return Err((
                40324,
                "documents window requires [lower, upper]".to_string(),
            ));
        }
        let b0 = parse_window_bound(&bounds[0])?;
        let b1 = parse_window_bound(&bounds[1])?;
        return Ok(WindowKind::Documents(b0, b1));
    }
    // mongod accepts both `range: [lo, hi]` and `range: {bounds: [...], unit?}`.
    let range_bounds: Option<Vec<Bson>> = match w.get("range") {
        Some(Bson::Array(a)) => Some(a.clone()),
        Some(Bson::Document(d)) => d.get("bounds").and_then(|b| b.as_array().cloned()),
        _ => None,
    };
    if let Some(bounds) = range_bounds {
        if bounds.len() != 2 {
            return Err((40324, "range window requires [lower, upper]".to_string()));
        }
        let range_bound = |v: &Bson| -> Result<Option<f64>, (i32, String)> {
            match v {
                Bson::String(s) if s == "unbounded" => Ok(None),
                Bson::Int32(n) => Ok(Some(*n as f64)),
                Bson::Int64(n) => Ok(Some(*n as f64)),
                Bson::Double(n) => Ok(Some(*n)),
                _ => Err((
                    40324,
                    "range bounds must be numeric or 'unbounded'".to_string(),
                )),
            }
        };
        let lo = range_bound(&bounds[0])?;
        let hi = range_bound(&bounds[1])?;
        return Ok(WindowKind::Range(lo, hi));
    }
    // Time-unit windows: {unit: "day", bounds: [lo, hi]} (also nested as
    // range.unit in some driver shapes).
    let time_unit = w.get("unit").and_then(|v| v.as_str()).or_else(|| {
        w.get("range")
            .and_then(|r| r.as_document())
            .and_then(|d| d.get_str("unit").ok())
    });
    if let Some(unit) = time_unit {
        let unit_millis =
            time_unit_millis(unit).ok_or_else(|| (40324, "unknown time unit".to_string()))?;
        let bounds = w.get("bounds").and_then(|b| b.as_array()).or_else(|| {
            w.get("range")
                .and_then(|r| r.as_document())
                .and_then(|d| d.get("bounds"))
                .and_then(|b| b.as_array())
        });
        let Some(bounds) = bounds else {
            return Err((40324, "time window requires bounds".to_string()));
        };
        if bounds.len() != 2 {
            return Err((40324, "time window requires [lower, upper]".to_string()));
        }
        let b = |v: &Bson| -> Result<Option<f64>, (i32, String)> {
            match v {
                Bson::String(s) if s == "unbounded" => Ok(None),
                Bson::Int32(n) => Ok(Some(*n as f64 * unit_millis)),
                Bson::Int64(n) => Ok(Some(*n as f64 * unit_millis)),
                _ => Err((
                    40324,
                    "time bounds must be integers or 'unbounded'".to_string(),
                )),
            }
        };
        return Ok(WindowKind::Range(b(&bounds[0])?, b(&bounds[1])?));
    }
    Err((
        40324,
        "window requires 'documents', 'range' or a time unit".to_string(),
    ))
}

fn parse_window_bound(v: &Bson) -> Result<Option<i64>, (i32, String)> {
    match v {
        Bson::String(s) if s == "unbounded" => Ok(None),
        Bson::String(s) if s == "current" => Ok(Some(0)),
        Bson::Int32(n) => Ok(Some(*n as i64)),
        Bson::Int64(n) => Ok(Some(*n)),
        _ => Err((
            40324,
            "document window bounds must be integers, 'current' or 'unbounded'".to_string(),
        )),
    }
}

fn time_unit_millis(unit: &str) -> Option<f64> {
    match unit {
        "millisecond" => Some(1.0),
        "second" => Some(1_000.0),
        "minute" => Some(60_000.0),
        "hour" => Some(3_600_000.0),
        "day" => Some(86_400_000.0),
        "week" => Some(604_800_000.0),
        _ => None,
    }
}

/// `$setWindowFields`, partitions, sorts, then computes per-document
/// windowed values.
fn set_window_fields_stage(
    docs: Vec<Document>,
    spec: &Document,
    ns: &str,
) -> Result<Vec<Document>, Document> {
    let stage_err = |e: String| -> Document {
        // A JS failure carries its own shape. A failure an accumulator raises
        // while the stage runs is the EXECUTOR's, with the server's wrapper
        // around the message (measured on 9.0.9: both the `$mergeObjects` and
        // the `$setUnion` refusals come back that way) and the operator's own
        // code. Anything else is the window stage's location code.
        if kryptondb_core::js::is_js_error(&e) {
            return window_err(139, "JSInterpreterFailure", e);
        }
        if expression_error_code(&e).is_some() {
            return crate::commands::expr_errors::failure(
                crate::commands::expr_errors::When::Runtime,
                "$setWindowFields",
                ns,
                &e,
            );
        }
        window_err(40324, "Location40324", e)
    };
    static EMPTY_DOC: std::sync::OnceLock<Document> = std::sync::OnceLock::new();
    let empty_output = EMPTY_DOC.get_or_init(Document::new);
    let output: &Document = match spec.get("output") {
        Some(Bson::Document(o)) => o,
        Some(_) => {
            return Err(stage_err(
                "$setWindowFields output must be a document".into(),
            ))
        }
        None => empty_output,
    };
    if output.is_empty() {
        return Ok(docs);
    }
    let sort = spec.get_document("sortBy").ok();
    let partition_expr = spec.get("partitionBy");

    // Partition: evaluate the expression per doc; missing → null key.
    // Group across the WHOLE input (like $group), preserving first-seen
    // order, partition keys are not sorted in the input stream.
    let mut partitions: Vec<(Bson, Vec<Document>)> = Vec::new();
    let mut part_index: HashMap<Vec<u8>, usize> = HashMap::new();
    for d in docs {
        let key = match partition_expr {
            Some(e) => eval_agg_expr(&d, e).unwrap_or(Bson::Null),
            None => Bson::Null,
        };
        let ik = encoded_key(&key);
        let slot = match part_index.get(&ik) {
            Some(i) => *i,
            None => {
                partitions.push((key, Vec::new()));
                let idx = partitions.len() - 1;
                part_index.insert(ik, idx);
                idx
            }
        };
        partitions[slot].1.push(d);
    }

    let mut out: Vec<Document> = Vec::new();
    // The per-operation budget: kryptondb never spills, so an over-budget
    // $setWindowFields fails with mongod's own 5414201 (mongod 8.3 spills,
    // the designed difference, see stage_memory).
    let budget = crate::stage_memory::limit();
    if budget > 0 {
        let mut bytes: i64 = 0;
        for (_, rows) in &partitions {
            for d in rows {
                bytes += crate::stage_memory::sbe_doc_size(d);
            }
            if bytes >= budget as i64 {
                return Err(window_err(
                    5414201,
                    "Location5414201",
                    crate::stage_memory::window_budget_error(bytes).1,
                ));
            }
        }
    }
    for (_, mut rows) in partitions {
        // Sort within the partition when sortBy is present.
        if let Some(s) = sort {
            sort_documents_by(&mut rows, s);
        }
        // Precompute the sortBy numeric/date axis for range windows.
        let axis: Vec<Option<f64>> = rows
            .iter()
            .map(|d| {
                sort.and_then(|s| s.iter().next())
                    .and_then(|(f, _)| sort_axis_value(d, f))
            })
            .collect();

        for (field, fspec) in output.iter() {
            let Bson::Document(fdoc) = fspec else {
                // The stage's own words, raised while it is parsed and
                // therefore bare: the code 9, "The field 'o' must be an
                // object" (measured on 9.0.9).
                return Err(window_err(
                    9,
                    "FailedToParse",
                    format!("The field '{field}' must be an object"),
                ));
            };
            let Some((op, oparg)) = fdoc.iter().next() else {
                continue;
            };
            let window = if fdoc.contains_key("window") {
                parse_window(fdoc.get("window")).map_err(|(c, e)| {
                    doc! {
                        "ok": 0.0, "errmsg": e, "code": c, "codeName": format!("Location{}", c),
                    }
                })?
            } else {
                default_window(op)
            };
            let values = match compute_special_window(
                &rows,
                &axis,
                op,
                oparg,
                &window,
                sort,
                fdoc.contains_key("window"),
                ns,
            ) {
                Some(result) => result?,
                None => compute_window_field(&rows, &axis, op, oparg, window, sort)
                    .map_err(stage_err)?,
            };
            for (d, v) in rows.iter_mut().zip(values) {
                d.insert(field.clone(), v);
            }
        }
        out.extend(rows);
    }
    Ok(out)
}

/// The numeric (or date-millis) value of a sort field for range windows.
fn sort_axis_value(d: &Document, field: &str) -> Option<f64> {
    let v = d.get(field)?;
    match v {
        Bson::DateTime(dt) => Some(dt.timestamp_millis() as f64),
        other => kryptondb_core::document::as_f64(other),
    }
}

/// Stable in-memory sort by a sortBy document (field asc/desc pairs).
fn sort_documents_by(docs: &mut [Document], sort: &Document) {
    let fields: Vec<(String, bool)> = sort
        .iter()
        .filter(|(k, _)| !k.starts_with('$'))
        .map(|(k, v)| {
            (
                k.clone(),
                !matches!(v, Bson::Int32(-1) | Bson::Int64(-1) | Bson::Double(-1.0)),
            )
        })
        .collect();
    docs.sort_by(|a, b| {
        for (f, asc) in &fields {
            let (av, bv) = (a.get(f), b.get(f));
            let ord = match (av, bv) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Less,
                (Some(_), None) => std::cmp::Ordering::Greater,
                (Some(x), Some(y)) => kryptondb_core::document::cmp_values_total(x, y),
            };
            let ord = if *asc { ord } else { ord.reverse() };
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        std::cmp::Ordering::Equal
    });
}

/// The window an output field gets when its specification does not name one.
///
/// When `window` is omitted, standard window accumulators aggregate over the
/// whole partition (`[unbounded, unbounded]`). Only operators whose own
/// semantics require a preceding window (`$derivative` over `[current-1,
/// current]` and `$integral` over `[unbounded, current]`) narrow it by
/// default.
fn default_window(op: &str) -> WindowKind {
    match op {
        "$derivative" => WindowKind::Documents(Some(-1), Some(0)),
        "$integral" => WindowKind::Documents(None, Some(0)),
        _ => WindowKind::Documents(None, None),
    }
}

fn window_err(code: i32, code_name: &str, msg: String) -> Document {
    doc! { "ok": 0.0, "errmsg": msg, "code": code, "codeName": code_name }
}

fn window_type_word(v: &Bson) -> &'static str {
    match v {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::Binary(_) => "binData",
        Bson::Undefined => "undefined",
        Bson::ObjectId(_) => "objectId",
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        Bson::Null => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::DbPointer(_) => "dbPointer",
        Bson::JavaScriptCode(_) => "javascript",
        Bson::Symbol(_) => "symbol",
        Bson::JavaScriptCodeWithScope(_) => "javascriptWithScope",
        Bson::Int32(_) => "int",
        Bson::Timestamp(_) => "timestamp",
        Bson::Int64(_) => "long",
        Bson::Decimal128(_) => "decimal",
        Bson::MinKey => "minKey",
        Bson::MaxKey => "maxKey",
    }
}

/// Inclusive index span `[lo, hi]` of a window for row `i`, or `None` when
/// the window is empty.
fn window_span(
    window: &WindowKind,
    axis: &[Option<f64>],
    i: usize,
    n: usize,
) -> Option<(usize, usize)> {
    match window {
        WindowKind::Documents(lo, hi) => {
            let lo_i = match lo {
                None => 0usize,
                Some(k) => (i as i64 + k).max(0) as usize,
            };
            let hi_i = match hi {
                None => n.saturating_sub(1),
                Some(k) => ((i as i64 + k).max(-1) as usize).min(n.saturating_sub(1)),
            };
            if hi.unwrap_or(0) < 0 && (i as i64 + hi.unwrap_or(0)) < 0 {
                return None;
            }
            if lo_i > hi_i {
                None
            } else {
                Some((lo_i, hi_i))
            }
        }
        WindowKind::Range(lo, hi) => {
            let cur = axis.get(i).copied().flatten()?;
            let mut lo_i = 0usize;
            let mut hi_i = n.saturating_sub(1);
            if let Some(lo) = lo {
                lo_i = (0..=i)
                    .rev()
                    .find(|j| axis[*j].map(|v| v < cur + lo).unwrap_or(true))
                    .map(|stop| stop + 1)
                    .unwrap_or(0);
            }
            if let Some(hi) = hi {
                hi_i = (i..n)
                    .rev()
                    .find(|j| axis[*j].map(|v| v <= cur + hi).unwrap_or(false))
                    .unwrap_or(i);
            }
            if lo_i > hi_i {
                None
            } else {
                Some((lo_i, hi_i))
            }
        }
    }
}

/// The four 8.x window operators whose validation and result shapes differ
/// from the shared accumulator set. Returns `None` for every other operator.
fn compute_special_window(
    rows: &[Document],
    axis: &[Option<f64>],
    op: &str,
    oparg: &Bson,
    window: &WindowKind,
    sort: Option<&Document>,
    has_window: bool,
    ns: &str,
) -> Option<Result<Vec<Bson>, Document>> {
    match op {
        "$expMovingAvg" => Some(ema_window(rows, oparg, has_window)),
        "$linearFill" => Some(linear_fill_window(rows, axis, oparg, sort, has_window)),
        "$minMaxScaler" => Some(min_max_scaler_window(rows, axis, oparg, window, has_window)),
        "$setUnion" | "$concatArrays" => {
            Some(array_concat_window(rows, axis, oparg, window, op, ns))
        }
        "$top" | "$topN" | "$bottom" | "$bottomN" => {
            Some(top_bottom_window(rows, axis, oparg, window, op))
        }
        _ => None,
    }
}

/// `$top`, `$topN`, `$bottom` and `$bottomN`: the value of the FIRST
/// (or the LAST) row of the window in the operator's OWN sort order.
///
/// mongod's rules (probed on mongod 9.0.9, 2026-12-08):
/// the argument is an object with an `output` expression and a `sortBy`
/// document, and the N variants also take an `n`; every refusal is
/// mongod's own code (5788001 ... 5788005, 5787902, 5787908).
fn top_bottom_window(
    rows: &[Document],
    axis: &[Option<f64>],
    oparg: &Bson,
    window: &WindowKind,
    op: &str,
) -> Result<Vec<Bson>, Document> {
    let Some(spec) = oparg.as_document() else {
        return Err(window_err(
            5788001,
            "Location5788001",
            format!(
                "specification must be an object; found {}: {}",
                op,
                // mongod prints a string argument as a field path: the
                // leading '$' is not part of it.
                match oparg {
                    Bson::String(s) if s.starts_with('$') => format!("\"{}\"", &s[1..]),
                    other => bson_repr(other),
                }
            ),
        ));
    };
    // mongod's IDL: only the fields it knows are accepted.
    for key in spec.keys() {
        let known =
            matches!(key.as_str(), "output" | "sortBy") || (op.ends_with('N') && key == "n");
        if !known {
            return Err(window_err(
                5788002,
                "Location5788002",
                format!("Unknown argument to {} '{key}'", op),
            ));
        }
    }
    // The N variants check 'n' BEFORE 'output' (mongod's order).
    let n = if op.ends_with('N') {
        let Some(n) = spec.get("n") else {
            return Err(window_err(
                5788003,
                "Location5788003",
                "Missing value for 'n'".into(),
            ));
        };
        let n = match n {
            Bson::Int32(i) => *i as i64,
            Bson::Int64(i) => *i,
            other => {
                return Err(window_err(
                    5787902,
                    "Location5787902",
                    format!(
                        "Value for 'n' must be of integral type, but found {}",
                        bson_repr(other)
                    ),
                ))
            }
        };
        if n <= 0 {
            return Err(window_err(
                5787908,
                "Location5787908",
                format!("'n' must be greater than 0, found {n}"),
            ));
        }
        Some(n as usize)
    } else {
        None
    };
    let Some(output) = spec.get("output") else {
        return Err(window_err(
            5788004,
            "Location5788004",
            "Missing value for 'output'".into(),
        ));
    };
    let Some(sort_by) = spec.get("sortBy") else {
        return Err(window_err(
            5788005,
            "Location5788005",
            "Missing value for 'sortBy'".into(),
        ));
    };
    let mut out = Vec::with_capacity(rows.len());
    for i in 0..rows.len() {
        let span = window_span(window, axis, i, rows.len());
        let mut values: Vec<Bson> = Vec::new();
        if let Some((lo, hi)) = span {
            let slice = &rows[lo..=hi];
            // The window's rows in the operator's own sort order.
            let mut sorted: Vec<&Document> = slice.iter().collect();
            sort_docs_by_field(&mut sorted, sort_by);
            let take = n.unwrap_or(1);
            let selected: Vec<&Document> = match op {
                "$top" | "$topN" => sorted.iter().take(take).copied().collect(),
                // The LAST rows, in the sortBy's own order.
                _ => sorted
                    .iter()
                    .skip(sorted.len().saturating_sub(take))
                    .copied()
                    .collect(),
            };
            for d in selected {
                values.push(eval_agg_expr(d, output).unwrap_or(Bson::Null));
            }
        }
        out.push(if n.is_some() {
            Bson::Array(values)
        } else {
            values.into_iter().next().unwrap_or(Bson::Null)
        });
    }
    Ok(out)
}

/// Sort the rows by the operator's own `sortBy` document: one field and
/// its direction (1 ascending, -1 descending).
fn sort_docs_by_field(docs: &mut [&Document], sort_by: &Bson) {
    let Some(s) = sort_by.as_document() else {
        return;
    };
    let Some((field, dir)) = s.iter().next() else {
        return;
    };
    let descending = !matches!(dir, Bson::Int32(1) | Bson::Int64(1) | Bson::Double(1.0));
    let null = Bson::Null;
    docs.sort_by(|a, b| {
        let x = a.get(field).unwrap_or(&null);
        let y = b.get(field).unwrap_or(&null);
        let ord = kryptondb_core::collection::cmp_values_collated(None, x, y);
        if descending {
            ord.reverse()
        } else {
            ord
        }
    });
}

fn ema_window(rows: &[Document], oparg: &Bson, has_window: bool) -> Result<Vec<Bson>, Document> {
    if has_window {
        return Err(window_err(
            9,
            "FailedToParse",
            "$expMovingAvg must have exactly one argument that is an object".into(),
        ));
    }
    let Bson::Document(spec) = oparg else {
        return Err(window_err(
            9,
            "FailedToParse",
            "$expMovingAvg must have exactly one argument that is an object".into(),
        ));
    };
    let has_n = spec.contains_key("N");
    let has_alpha = spec.contains_key("alpha");
    if spec.len() != 2 || !spec.contains_key("input") || has_n == has_alpha {
        return Err(window_err(9, "FailedToParse", "$expMovingAvg sub object must have exactly two fields: An 'input' field, and either an 'N' field or an 'alpha' field".into()));
    }
    let alpha = if has_alpha {
        let raw = spec.get("alpha").unwrap();
        let Some(a) = kryptondb_core::document::as_f64(raw) else {
            return Err(window_err(
                9,
                "FailedToParse",
                "'alpha' must be between 0 and 1 (exclusive)".into(),
            ));
        };
        if !(a > 0.0 && a < 1.0) {
            return Err(window_err(
                9,
                "FailedToParse",
                format!("'alpha' must be between 0 and 1 (exclusive), found alpha: {raw}"),
            ));
        }
        a
    } else {
        let raw = spec.get("N").unwrap();
        let Some(n) = kryptondb_core::document::as_i64_exact(raw) else {
            return Err(window_err(
                9,
                "FailedToParse",
                "'N' must be an integer".into(),
            ));
        };
        if n <= 0 {
            return Err(window_err(
                9,
                "FailedToParse",
                format!("'N' must be greater than zero. Got {n}"),
            ));
        }
        2.0 / (n as f64 + 1.0)
    };
    let input = spec.get("input").unwrap();
    let mut out = Vec::with_capacity(rows.len());
    let mut prev: Option<f64> = None;
    for d in rows {
        let v = eval_agg_expr(d, input).unwrap_or(Bson::Null);
        if matches!(v, Bson::Null) || v == Bson::MinKey {
            out.push(prev.map(Bson::Double).unwrap_or(Bson::Null));
            continue;
        }
        let Some(x) = kryptondb_core::document::as_f64(&v) else {
            return Err(window_err(
                10487001,
                "Location10487001",
                format!(
                    "'input' argument to $expMovingAvg must evaluate to a numeric type, got: {}",
                    window_type_word(&v)
                ),
            ));
        };
        let next = match prev {
            None => x,
            // mongod's recurrence: prev + alpha * (x - prev).
            Some(p) => p + alpha * (x - p),
        };
        prev = Some(next);
        out.push(Bson::Double(next));
    }
    Ok(out)
}

fn linear_fill_window(
    rows: &[Document],
    axis: &[Option<f64>],
    oparg: &Bson,
    sort: Option<&Document>,
    has_window: bool,
) -> Result<Vec<Bson>, Document> {
    if has_window {
        return Err(window_err(
            9,
            "FailedToParse",
            "'window' field is not allowed in $linearFill".into(),
        ));
    }
    let sort_fields = sort.map(|s| s.len()).unwrap_or(0);
    if sort_fields != 1 {
        return Err(window_err(
            605001,
            "Location605001",
            "$linearFill must be specified with a top level sortBy expression with exactly one element".into(),
        ));
    }
    let vals: Vec<Bson> = rows
        .iter()
        .map(|d| eval_agg_expr(d, oparg).unwrap_or(Bson::Null))
        .collect();
    let mut out = Vec::with_capacity(rows.len());
    for i in 0..rows.len() {
        let v = &vals[i];
        if !matches!(v, Bson::Null) && v != &Bson::MinKey {
            out.push(v.clone());
            continue;
        }
        let prev = (0..i).rev().find(|j| {
            !matches!(vals[*j], Bson::Null)
                && vals[*j] != Bson::MinKey
                && axis.get(*j).copied().flatten().is_some()
        });
        let next = (i + 1..rows.len()).find(|j| {
            !matches!(vals[*j], Bson::Null)
                && vals[*j] != Bson::MinKey
                && axis.get(*j).copied().flatten().is_some()
        });
        let (Some(p), Some(nx)) = (prev, next) else {
            out.push(Bson::Null);
            continue;
        };
        let (x0, x1) = (axis[p].unwrap(), axis[nx].unwrap());
        let (Some(y0), Some(y1)) = (
            kryptondb_core::document::as_f64(&vals[p]),
            kryptondb_core::document::as_f64(&vals[nx]),
        ) else {
            out.push(Bson::Null);
            continue;
        };
        let Some(x) = axis.get(i).copied().flatten() else {
            out.push(Bson::Null);
            continue;
        };
        let y = if x1 == x0 {
            y0
        } else {
            y0 + (x - x0) * (y1 - y0) / (x1 - x0)
        };
        out.push(Bson::Double(y));
    }
    Ok(out)
}

fn min_max_scaler_window(
    rows: &[Document],
    axis: &[Option<f64>],
    oparg: &Bson,
    window: &WindowKind,
    _has_window: bool,
) -> Result<Vec<Bson>, Document> {
    let Bson::Document(spec) = oparg else {
        return Err(window_err(
            40414,
            "IDLFailedToParse",
            "BSON field 'root.$minMaxScaler.input' is missing but a required field".into(),
        ));
    };
    let Some(input) = spec.get("input") else {
        return Err(window_err(
            40414,
            "IDLFailedToParse",
            "BSON field 'root.$minMaxScaler.input' is missing but a required field".into(),
        ));
    };
    let mut vals: Vec<Option<f64>> = Vec::with_capacity(rows.len());
    for d in rows {
        let v = eval_agg_expr(d, input).unwrap_or(Bson::Null);
        match &v {
            Bson::Null | Bson::MinKey => {
                let missing = match input {
                    Bson::String(s) if s.starts_with('$') && !s.starts_with("$$") => {
                        !has_field_path(d, &s[1..])
                    }
                    _ => false,
                };
                return Err(window_err(
                    10487001,
                    "Location10487001",
                    format!(
                        "'input' argument to $minMaxScaler must evaluate to a numeric type, got: {}",
                        if missing { "missing" } else { "null" }
                    ),
                ));
            }
            other => {
                let Some(x) = kryptondb_core::document::as_f64(other) else {
                    return Err(window_err(
                        10487001,
                        "Location10487001",
                        format!(
                            "'input' argument to $minMaxScaler must evaluate to a numeric type, got: {}",
                            window_type_word(other)
                        ),
                    ));
                };
                vals.push(Some(x));
            }
        }
    }
    let mut out = Vec::with_capacity(rows.len());
    for i in 0..rows.len() {
        let Some((lo, hi)) = window_span(window, axis, i, rows.len()) else {
            out.push(Bson::Null);
            continue;
        };
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for x in vals[lo..=hi].iter().flatten() {
            min = min.min(*x);
            max = max.max(*x);
        }
        let x = vals[i].unwrap();
        let scaled = if max == min {
            0.0
        } else {
            (x - min) / (max - min)
        };
        out.push(Bson::Double(scaled));
    }
    Ok(out)
}

fn has_field_path(d: &Document, path: &str) -> bool {
    let mut parts = path.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    let mut cur = match d.get(first) {
        Some(v) => v,
        None => return false,
    };
    for part in parts {
        cur = match cur {
            Bson::Document(inner) => match inner.get(part) {
                Some(v) => v,
                None => return false,
            },
            Bson::Array(items) => match part.parse::<usize>().ok().and_then(|i| items.get(i)) {
                Some(v) => v,
                None => return false,
            },
            _ => return false,
        };
    }
    true
}

/// `$setUnion` and `$concatArrays` over a window: every array in the window
/// concatenated in row order, with `$setUnion` also dropping repeats. mongod
/// refuses a non-array with code 14 and names the VALUE it saw, not its
/// position (probed 2026-12-12: `input 5 is of type int` for both operators).
fn array_concat_window(
    rows: &[Document],
    axis: &[Option<f64>],
    oparg: &Bson,
    window: &WindowKind,
    op: &str,
    ns: &str,
) -> Result<Vec<Bson>, Document> {
    let dedupe = op == "$setUnion";
    let mut out = Vec::with_capacity(rows.len());
    for i in 0..rows.len() {
        let mut joined: Vec<Bson> = Vec::new();
        if let Some((lo, hi)) = window_span(window, axis, i, rows.len()) {
            for doc in rows.iter().take(hi + 1).skip(lo) {
                match eval_agg_expr(doc, oparg).map_err(|message| {
                    let (code, code_name) =
                        expression_error_code(&message).unwrap_or((168, "Location16801"));
                    window_err(code, code_name, message)
                })? {
                    Bson::Null | Bson::MinKey => {}
                    Bson::Array(items) => {
                        for item in items {
                            if dedupe
                                && joined
                                    .iter()
                                    .any(|kept| kryptondb_core::document::bson_equal(kept, &item))
                            {
                                continue;
                            }
                            joined.push(item);
                        }
                    }
                    other => {
                        return Err(crate::commands::expr_errors::failure(
                            crate::commands::expr_errors::When::Runtime,
                            "$setWindowFields",
                            ns,
                            &format!(
                                "{op} requires array inputs, but input {} is of type {}",
                                bson_repr(&other),
                                window_type_word(&other)
                            ),
                        ))
                    }
                }
            }
        }
        out.push(Bson::Array(joined));
    }
    Ok(out)
}

impl WindowKind {
    /// Whether the window has a bound of its own, rather than covering the
    /// whole partition.
    fn is_bounded(&self) -> bool {
        match self {
            WindowKind::Documents(first, last) => first.is_some() || last.is_some(),
            WindowKind::Range(first, last) => first.is_some() || last.is_some(),
        }
    }

    /// The inclusive index span of the window for row `i`.
    ///
    /// An empty window comes back as `(1, 0)`, which is not a span, so the
    /// caller's slice is empty.
    fn span(&self, axis: &[Option<f64>], i: usize, n: usize) -> (usize, usize) {
        match self {
            WindowKind::Documents(lo, hi) => {
                let first = match lo {
                    None => 0usize,
                    Some(offset) => (i as i64 + offset).max(0) as usize,
                };
                let last = match hi {
                    None => n.saturating_sub(1),
                    Some(offset) => ((i as i64 + offset).max(-1) as usize).min(n.saturating_sub(1)),
                };
                // A last offset below the row itself leaves nothing.
                if hi.unwrap_or(0) < 0 && (i as i64 + hi.unwrap_or(0)) < 0 {
                    return (1, 0);
                }
                (first.min(n), last.min(n.saturating_sub(1)))
            }
            WindowKind::Range(lo, hi) => {
                let Some(current) = axis.get(i).copied().flatten() else {
                    // No value on the axis: the window is the row itself.
                    return (i, i);
                };
                // The rows are ordered by the axis, so the qualifying rows
                // below form a suffix and the ones above a prefix.
                let first = match lo {
                    None => 0usize,
                    Some(offset) => (0..=i)
                        .rev()
                        .find(|j| axis[*j].map(|v| v < current + offset).unwrap_or(true))
                        .map(|stop| stop + 1)
                        .unwrap_or(0),
                };
                let last = match hi {
                    None => n.saturating_sub(1),
                    Some(offset) => (i..n)
                        .rev()
                        .find(|j| axis[*j].map(|v| v <= current + offset).unwrap_or(false))
                        .unwrap_or(i),
                };
                (first, last)
            }
        }
    }
}

/// Compute one output field's value for every row.
///
/// The positional operators answer per row and ignore the window; every other
/// operator folds over the rows the window covers.
fn compute_window_field(
    rows: &[Document],
    axis: &[Option<f64>],
    op: &str,
    oparg: &Bson,
    window: WindowKind,
    sort: Option<&Document>,
) -> Result<Vec<Bson>, String> {
    let n = rows.len();
    match op {
        // The document number is the row's place in the partition, counted
        // from one, and it is an int32.
        "$documentNumber" => return Ok((1..=n).map(|place| Bson::Int32(place as i32)).collect()),
        "$rank" | "$denseRank" => return rank_values(rows, sort, op == "$denseRank"),
        _ => {}
    }
    let bounded = window.is_bounded();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let (lo, hi) = window.span(axis, i, n);
        let slice: &[Document] = if lo <= hi && hi < n {
            &rows[lo..=hi]
        } else {
            &[]
        };
        out.push(window_accumulate(
            op, oparg, slice, i, lo, hi, rows, bounded, axis,
        )?);
    }
    Ok(out)
}

/// The answers of `$rank` and `$denseRank`: the row's place among the rows of
/// its partition, ordered as the partition is, with tied rows sharing a rank.
///
/// `$rank` counts every row above (1, 1, 3 for a tie); `$denseRank` counts the
/// distinct keys above (1, 1, 2). Both answer an int32.
fn rank_values(
    rows: &[Document],
    sort: Option<&Document>,
    dense: bool,
) -> Result<Vec<Bson>, String> {
    let Some(sort) = sort else {
        return Err("the rank family requires a top-level sortBy".to_string());
    };
    let fields: Vec<String> = sort
        .iter()
        .map(|(field, _)| field)
        .filter(|field| !field.starts_with('$'))
        .cloned()
        .collect();
    let key_of = |doc: &Document| -> Vec<Option<Bson>> {
        fields.iter().map(|field| doc.get(field).cloned()).collect()
    };
    let mut out = Vec::with_capacity(rows.len());
    let mut rank = 1i64;
    let mut dense_rank = 1i64;
    let mut previous: Option<Vec<Option<Bson>>> = None;
    for (place, doc) in rows.iter().enumerate() {
        let key = key_of(doc);
        if let Some(last) = &previous {
            if !same_key(last, &key) {
                rank = place as i64 + 1;
                dense_rank += 1;
            }
        }
        previous = Some(key);
        let answer = if dense { dense_rank } else { rank };
        out.push(Bson::Int32(answer as i32));
    }
    Ok(out)
}

/// Whether two sort keys hold the same values.
fn same_key(a: &[Option<Bson>], b: &[Option<Bson>]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(left, right)| match (left, right) {
                (None, None) => true,
                (Some(left), Some(right)) => kryptondb_core::document::bson_equal(left, right),
                _ => false,
            })
}

/// `$fill`, populate null/missing values by fixed value, locf, or linear
/// interpolation within partitions ordered by sortBy.
fn fill_stage(docs: Vec<Document>, spec: &Document) -> Result<Vec<Document>, Document> {
    let stage_err = |e: String| -> Document {
        doc! { "ok": 0.0, "errmsg": e, "code": 40324_i32, "codeName": "Location40324" }
    };
    let output = match spec.get_document("output").ok() {
        Some(o) => o.clone(),
        None => return Err(stage_err("$fill requires an 'output'".into())),
    };
    let sort = spec.get_document("sortBy").ok();
    let partition_by = spec.get("partitionBy");
    // Partition like $setWindowFields.
    let mut partitions: Vec<(Bson, Vec<Document>)> = Vec::new();
    let mut part_index: HashMap<Vec<u8>, usize> = HashMap::new();
    for d in docs {
        let key = match partition_by {
            Some(e) => eval_agg_expr(&d, e).unwrap_or(Bson::Null),
            None => Bson::Null,
        };
        let ik = encoded_key(&key);
        let slot = match part_index.get(&ik) {
            Some(i) => *i,
            None => {
                partitions.push((key, Vec::new()));
                let idx = partitions.len() - 1;
                part_index.insert(ik, idx);
                idx
            }
        };
        partitions[slot].1.push(d);
    }
    let mut out: Vec<Document> = Vec::new();
    for (_, mut rows) in partitions {
        if let Some(s) = &sort {
            sort_documents_by(&mut rows, s);
        }
        for (field, method) in output.iter() {
            // method: {value: expr} | {method: "locf"} | {method: "linear"}
            let fixed = method.as_document().and_then(|d| d.get("value"));
            let method_name = method.as_document().and_then(|d| d.get_str("method").ok());
            match (fixed, method_name) {
                (Some(_), Some(_)) => {
                    return Err(stage_err(
                        "$fill accepts either 'value' or 'method', not both".into(),
                    ))
                }
                (None, None) => {
                    return Err(stage_err(
                        "$fill output requires 'value' or 'method'".into(),
                    ))
                }
                (Some(vexpr), None) => {
                    for d in rows.iter_mut() {
                        let missing_or_null = matches!(d.get(field), None | Some(Bson::Null));
                        if missing_or_null {
                            let v = eval_agg_expr(d, vexpr).map_err(stage_err)?;
                            if v != Bson::MinKey {
                                d.insert(field.clone(), v);
                            }
                        }
                    }
                }
                (None, Some("locf")) => {
                    let mut last: Option<Bson> = None;
                    for d in rows.iter_mut() {
                        let cur = d.get(field).cloned();
                        match cur {
                            Some(Bson::Null) | None => {
                                if let Some(v) = &last {
                                    d.insert(field.clone(), v.clone());
                                }
                            }
                            Some(v) => last = Some(v),
                        }
                    }
                }
                (None, Some("linear")) => {
                    // Interpolate between the surrounding non-null points.
                    let n = rows.len();
                    let mut i = 0usize;
                    while i < n {
                        let hole = matches!(rows[i].get(field), None | Some(Bson::Null));
                        if !hole {
                            i += 1;
                            continue;
                        }
                        // Find surrounding anchors.
                        let prev = (0..i)
                            .rev()
                            .find(|j| !matches!(rows[*j].get(field), None | Some(Bson::Null)));
                        let next = (i + 1..n)
                            .find(|j| !matches!(rows[*j].get(field), None | Some(Bson::Null)));
                        let (Some(p), Some(nx)) = (prev, next) else {
                            // No anchors on one side: leave the hole.
                            i += 1;
                            continue;
                        };
                        let pv = rows[p]
                            .get(field)
                            .and_then(kryptondb_core::document::as_f64);
                        let nv = rows[nx]
                            .get(field)
                            .and_then(kryptondb_core::document::as_f64);
                        let (Some(pv), Some(nv)) = (pv, nv) else {
                            i += 1;
                            continue;
                        };
                        let step = (nv - pv) / (nx - p) as f64;
                        for (offset, row) in rows[(p + 1)..nx].iter_mut().enumerate() {
                            let v = pv + step * (offset + 1) as f64;
                            row.insert(field.clone(), round_num(v));
                        }
                        i = nx;
                    }
                }
                (None, Some(other)) => {
                    return Err(stage_err(format!(
                        "$fill method '{}' is not supported",
                        other
                    )))
                }
            }
        }
        out.extend(rows);
    }
    Ok(out)
}

fn round_num(x: f64) -> Bson {
    if x.fract() == 0.0 && x.abs() < i32::MAX as f64 {
        Bson::Int32(x as i32)
    } else {
        Bson::Double(x)
    }
}

/// `$densify`, insert missing documents at stepped field values within the
/// given bounds. Numeric steps, and calendar-unit steps on a date axis, are
/// supported; bounds are `"full"` (the collection's min/max), `"partition"`
/// (each partition's own min/max, requires partitionByFields), or an
/// explicit `[lower, upper]` array.
fn densify_stage(docs: Vec<Document>, spec: &Document) -> Result<Vec<Document>, Document> {
    let stage_err = |e: String| -> Document {
        doc! { "ok": 0.0, "errmsg": e, "code": 40324_i32, "codeName": "Location40324" }
    };
    let field = match spec.get_str("field") {
        Ok(s) => s.to_string(),
        Err(_) => return Err(stage_err("$densify requires a 'field'".into())),
    };
    let range = spec
        .get_document("range")
        .cloned()
        .map_err(|_| stage_err("$densify requires a 'range'".into()))?;
    let step_num = range
        .get("step")
        .and_then(kryptondb_core::document::as_f64)
        .ok_or_else(|| stage_err("$densify range requires a numeric 'step'".into()))?;
    if !step_num.is_finite() || step_num <= 0.0 {
        return Err(stage_err("$densify step must be a positive number".into()));
    }
    let unit = range.get_str("unit").ok().map(|s| s.to_string());
    if let Some(u) = &unit {
        if step_num.fract() != 0.0 {
            return Err(stage_err(
                "$densify step must be an integer when a unit is given".into(),
            ));
        }
        const UNITS: [&str; 9] = [
            "year",
            "quarter",
            "month",
            "week",
            "day",
            "hour",
            "minute",
            "second",
            "millisecond",
        ];
        if !UNITS.contains(&u.as_str()) {
            let list = UNITS
                .iter()
                .map(|s| format!("'{s}'"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(stage_err(format!(
                "unknown unit '{u}' in $densify range; expected one of {list}"
            )));
        }
    }
    let partition_fields: Vec<String> = spec
        .get_array("partitionByFields")
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    // Axis values: a plain number, or a date as UTC millis. The bool flags
    // which axis the value belongs to.
    let axis_value = |v: &Bson| -> Option<(f64, bool)> {
        match v {
            Bson::DateTime(dt) => Some((dt.timestamp_millis() as f64, true)),
            Bson::Double(_) | Bson::Int32(_) | Bson::Int64(_) | Bson::Decimal128(_) => {
                Some((kryptondb_core::document::as_f64(v).unwrap_or(0.0), false))
            }
            _ => None,
        }
    };
    /// How the grid endpoints are determined.
    #[derive(Clone, Copy)]
    enum Bounds {
        /// The field's min/max across the whole input (mongod default).
        Full,
        /// Each partition's own min/max (requires partitionByFields).
        Partition,
        /// Caller-supplied [lower, upper] in axis units.
        Explicit(f64, f64),
    }
    let bounds = match range.get("bounds") {
        None => Bounds::Full,
        Some(Bson::String(s)) if s == "full" => Bounds::Full,
        Some(Bson::String(s)) if s == "partition" => {
            if partition_fields.is_empty() {
                return Err(stage_err(
                    "$densify with bounds: 'partition' requires partitionByFields".into(),
                ));
            }
            Bounds::Partition
        }
        Some(Bson::Array(a)) if a.len() == 2 => {
            let (lo, lo_date) = axis_value(&a[0]).ok_or_else(|| {
                stage_err("$densify bounds must be numbers or dates, got: [0]".into())
            })?;
            let (hi, hi_date) = axis_value(&a[1]).ok_or_else(|| {
                stage_err("$densify bounds must be numbers or dates, got: [1]".into())
            })?;
            if lo_date != hi_date {
                return Err(stage_err(
                    "$densify bounds must both be dates or both be numbers".into(),
                ));
            }
            if !lo.is_finite() || !hi.is_finite() || hi < lo {
                return Err(stage_err(
                    "$densify bounds must be finite with upper >= lower".into(),
                ));
            }
            // A unit forces the date axis; explicit bounds must match it.
            if lo_date != unit.is_some() {
                return Err(stage_err(
                    "$densify requires a 'unit' when bounds are dates, and date bounds when a unit is given".into(),
                ));
            }
            Bounds::Explicit(lo, hi)
        }
        Some(other) => {
            return Err(stage_err(format!(
                "$densify 'bounds' must be 'full', 'partition', or a [lower, upper] array, got: {other:?}"
            )));
        }
    };
    // Scan the field: axis type and (for bounds: full) the global min/max.
    let mut min_v: Option<f64> = None;
    let mut max_v: Option<f64> = None;
    let mut saw_date = false;
    let mut saw_num = false;
    for d in &docs {
        if let Some(v) = d.get(&field) {
            if let Some((x, is_dt)) = axis_value(v) {
                if is_dt {
                    saw_date = true;
                } else {
                    saw_num = true;
                }
                min_v = Some(min_v.map_or(x, |y: f64| y.min(x)));
                max_v = Some(max_v.map_or(x, |y: f64| y.max(x)));
            }
        }
    }
    if saw_date && saw_num {
        return Err(stage_err(
            "$densify field must be uniformly numeric or uniformly dates".into(),
        ));
    }
    let is_date = match bounds {
        Bounds::Explicit(..) => unit.is_some(),
        _ => {
            if saw_date && unit.is_none() {
                return Err(stage_err(
                    "$densify requires a 'unit' when the field contains dates".into(),
                ));
            }
            saw_date
        }
    };
    // Partition by the partitionByFields tuple across the WHOLE input, in
    // first-seen order, a key's members are not necessarily adjacent.
    struct Partition {
        values: Vec<(String, Bson)>,
        rows: Vec<Document>,
    }
    let mut order: Vec<Partition> = Vec::new();
    let mut index: std::collections::HashMap<Vec<u8>, usize> = std::collections::HashMap::new();
    for d in docs {
        let mut key = Vec::new();
        let mut values = Vec::new();
        for f in &partition_fields {
            let v = d.get(f).cloned().unwrap_or(Bson::Null);
            key.extend_from_slice(f.as_bytes());
            key.push(0);
            key.extend_from_slice(&kryptondb_core::document::encoded_key(&v));
            values.push((f.clone(), v));
        }
        match index.get(&key) {
            Some(&ix) => order[ix].rows.push(d),
            None => {
                index.insert(key, order.len());
                order.push(Partition {
                    values,
                    rows: vec![d],
                });
            }
        }
    }
    // mongod caps a stage's generated documents; the same cap keeps a huge
    // range with a tiny step from exploding memory.
    const MAX_GENERATED: i64 = 500_000;
    let step_int = unit.as_deref().map(|_| step_num as i64);
    let mut out: Vec<Document> = Vec::new();
    for part in order {
        let mut rows = part.rows;
        sort_documents_by(
            &mut rows,
            &Document::from_iter([(field.clone(), Bson::Int32(1))]),
        );
        let (lo, hi) = match bounds {
            Bounds::Explicit(lo, hi) => (Some(lo), Some(hi)),
            Bounds::Full => (min_v, max_v),
            Bounds::Partition => {
                let mut lo = None;
                let mut hi = None;
                for r in &rows {
                    if let Some((x, _)) = r.get(&field).and_then(axis_value) {
                        lo = Some(lo.map_or(x, |y: f64| y.min(x)));
                        hi = Some(hi.map_or(x, |y: f64| y.max(x)));
                    }
                }
                (lo, hi)
            }
        };
        let (Some(lo), Some(hi)) = (lo, hi) else {
            out.extend(rows);
            continue;
        };
        // Walk the grid lo → hi. Index arithmetic keeps the numeric axis
        // drift-free; the date axis steps with mongod's calendar arithmetic
        // (DST-exact via the shared date-unit stepper).
        let mut generated = 0i64;
        let mut next_idx = 0usize;
        let mut i: i64 = 0;
        loop {
            let grid = match (is_date, step_int) {
                (true, Some(si)) => {
                    let u = unit.as_deref().unwrap_or("millisecond");
                    match densify_date_step(lo, u, si, i) {
                        Some(g) => g as f64,
                        None => break,
                    }
                }
                _ => lo + i as f64 * step_num,
            };
            if grid > hi + 1e-9 {
                break;
            }
            generated += 1;
            if generated > MAX_GENERATED {
                return Err(stage_err(format!(
                    "$densify exceeded the generated-document limit of {MAX_GENERATED}"
                )));
            }
            let present = {
                let mut found = false;
                while next_idx < rows.len() {
                    let rv = rows[next_idx].get(&field).and_then(axis_value);
                    match rv {
                        // Missing/null/non-axis rows pass through at their
                        // sorted position; mongod does not densify them.
                        None => {
                            out.push(rows[next_idx].clone());
                            next_idx += 1;
                        }
                        Some((x, _)) if x < grid - 1e-9 => {
                            out.push(rows[next_idx].clone());
                            next_idx += 1;
                        }
                        Some((x, _)) if (x - grid).abs() < 1e-9 => {
                            found = true;
                            out.push(rows[next_idx].clone());
                            next_idx += 1;
                            break;
                        }
                        Some((_, _)) => break,
                    }
                }
                found
            };
            if !present {
                let mut d = Document::new();
                for (f, v) in &part.values {
                    d.insert(f.clone(), v.clone());
                }
                if is_date {
                    d.insert(
                        field.clone(),
                        Bson::DateTime(bson::DateTime::from_millis(grid as i64)),
                    );
                } else {
                    d.insert(field.clone(), round_num(grid));
                }
                out.push(d);
            }
            i += 1;
        }
        for r in rows.drain(next_idx..) {
            out.push(r);
        }
    }
    Ok(out)
}

/// Advance a densify date-grid point: `lo` shifted by `step × steps` of
/// `unit`, with mongod's calendar arithmetic. `None` means the arithmetic
/// left the representable range, treated as past the grid's end.
fn densify_date_step(lo: f64, unit: &str, step: i64, steps: i64) -> Option<i64> {
    if steps == 0 {
        return Some(lo as i64);
    }
    let start = bson::DateTime::from_millis(lo as i64).to_chrono();
    let shifted =
        kryptondb_core::expression::shift_chrono(start, unit, step.saturating_mul(steps)).ok()?;
    Some(shifted.timestamp_millis())
}

/// `$redact`, evaluate the expression at every level; `$$DESCEND`
/// recurses, `$$PRUNE` drops the subdocument, `$$KEEP` keeps it whole.
fn redact_stage(docs: Vec<Document>, spec: &Bson) -> Result<Vec<Document>, Document> {
    let stage_err = |e: String| -> Document {
        doc! { "ok": 0.0, "errmsg": e, "code": 40324_i32, "codeName": "Location40324" }
    };
    let redact_one = |d: &Document| -> Result<Option<Document>, Document> {
        match eval_agg_expr(d, spec) {
            Ok(Bson::String(s)) if s == "$$DESCEND" => {
                Ok(Some(redact_descend(d, spec, &stage_err)?))
            }
            Ok(Bson::String(s)) if s == "$$PRUNE" => Ok(None),
            Ok(Bson::String(s)) if s == "$$KEEP" => Ok(Some(d.clone())),
            Ok(_) => Err(stage_err(
                "'$redact' expression must return $$KEEP, $$PRUNE or $$DESCEND".into(),
            )),
            Err(e) => Err(stage_err(e)),
        }
    };
    let mut out = Vec::new();
    for d in docs {
        if let Some(x) = redact_one(&d)? {
            out.push(x);
        }
    }
    Ok(out)
}

/// Recurse into a document's fields, re-evaluating the redact expression at
/// each subdocument level.
fn redact_descend(
    d: &Document,
    spec: &Bson,
    stage_err: &dyn Fn(String) -> Document,
) -> Result<Document, Document> {
    let mut out = Document::new();
    for (k, v) in d {
        let verdict = match v {
            Bson::Document(sub) => {
                let verdict = eval_agg_expr(sub, spec).map_err(stage_err)?;
                match verdict {
                    Bson::String(s) if s == "$$KEEP" => Some(v.clone()),
                    Bson::String(s) if s == "$$PRUNE" => None,
                    Bson::String(s) if s == "$$DESCEND" => {
                        Some(Bson::Document(redact_descend(sub, spec, stage_err)?))
                    }
                    _ => {
                        return Err(stage_err(
                            "'$redact' expression must return $$KEEP, $$PRUNE or $$DESCEND".into(),
                        ))
                    }
                }
            }
            Bson::Array(items) => {
                let mut kept = Vec::new();
                let mut pruned = false;
                for item in items {
                    match item {
                        Bson::Document(sub) => {
                            match eval_agg_expr(sub, spec).map_err(stage_err)? {
                                Bson::String(s) if s == "$$KEEP" => kept.push(item.clone()),
                                Bson::String(s) if s == "$$PRUNE" => pruned = true,
                                Bson::String(s) if s == "$$DESCEND" => {
                                    kept.push(Bson::Document(redact_descend(sub, spec, stage_err)?))
                                }
                                _ => return Err(stage_err(
                                    "'$redact' expression must return $$KEEP, $$PRUNE or $$DESCEND"
                                        .into(),
                                )),
                            }
                        }
                        _ => kept.push(item.clone()),
                    }
                }
                let _ = pruned;
                Some(Bson::Array(kept))
            }
            _ => Some(v.clone()),
        };
        if let Some(x) = verdict {
            out.insert(k.clone(), x);
        }
    }
    Ok(out)
}

struct PureCountPipeline {
    filter: Option<Document>,
    skip: Option<i64>,
    limit: Option<i64>,
    id_val: Bson,
    out_field: String,
    project: Option<Document>,
    /// The pipeline ends in a `$count` stage: the answer is the count
    /// alone, mongod's `$count` writes no `_id`.
    count_stage: bool,
}

/// mongod's count type: an Int32 while the count fits in one, an Int64
/// beyond it (the `$sum: 1` accumulator and the `$count` stage agree).
fn count_value(n: i64) -> Bson {
    if n >= i32::MIN as i64 && n <= i32::MAX as i64 {
        Bson::Int32(n as i32)
    } else {
        Bson::Int64(n)
    }
}

/// Detect whether `pipeline` is a standard driver `count_documents` pipeline:
/// optional `$match`, `$skip`, `$limit`, a single `$group` with a constant `_id`
/// (`null`, `1`, etc.) and a single `{$sum: 1}` or `{$count: {}}` accumulator,
/// optionally followed by a pure include/exclude `$project`. The fast path must
/// produce mongod's exact `$group` output, `[{"_id": <constant>, <field>:
/// Int32(n)}]` with the `$project` applied on top, because a user-issued
/// `$group {_id: null, n: {$sum: 1}}` is indistinguishable from the driver's
/// pipeline and gets the same reply (probed 9.0.9).
///
/// A `$match` in front of a `$count` is a count too: mongod answers it with
/// the number of matching documents under the field the `$count` names, and
/// nothing else. The fast path answers that the same way.
fn detect_pure_count_pipeline(pipeline: &[Document]) -> Option<PureCountPipeline> {
    let mut filter: Option<Document> = None;
    let mut skip_n: Option<i64> = None;
    let mut limit_n: Option<i64> = None;
    let mut group_id: Option<Bson> = None;
    let mut count_field: Option<String> = None;
    let mut project: Option<Document> = None;
    let mut count_stage = false;
    for (i, stage) in pipeline.iter().enumerate() {
        if stage.len() != 1 {
            return None;
        }
        let (k, v) = stage.iter().next()?;
        match k.as_str() {
            "$match" => {
                if count_field.is_some() || filter.is_some() {
                    return None;
                }
                if let Bson::Document(m) = v {
                    filter = Some(m.clone());
                } else {
                    return None;
                }
            }
            "$skip" => {
                if count_field.is_some() {
                    return None;
                }
                skip_n = Some(as_i64(v)?);
            }
            "$limit" => {
                if count_field.is_some() {
                    return None;
                }
                limit_n = Some(as_i64(v)?);
            }
            "$count" => {
                // mongod's `$count` writes the count under the field it
                // names, and it answers only as the last stage, anything
                // after it runs on the counted documents, which the fast
                // path does not produce. A name mongod rejects (empty,
                // `$`-prefixed, dotted) goes to the pipeline, which
                // answers with mongod's error.
                if count_field.is_some() || i + 1 != pipeline.len() {
                    return None;
                }
                let Bson::String(name) = v else { return None };
                if name.is_empty() || name.starts_with('$') || name.contains('.') {
                    return None;
                }
                count_field = Some(name.clone());
                count_stage = true;
            }
            "$group" => {
                if count_field.is_some() {
                    return None;
                }
                let Bson::Document(g) = v else { return None };
                if g.len() != 2 {
                    return None;
                }
                // _id must be a constant (not a "$field" reference or document expression)
                let id_val = g.get("_id")?;
                match id_val {
                    Bson::String(s) if s.starts_with('$') => return None,
                    Bson::Document(_) => return None,
                    _ => {}
                }
                let mut acc_field: Option<String> = None;
                for (gk, gv) in g {
                    if gk == "_id" {
                        continue;
                    }
                    let Bson::Document(acc) = gv else { return None };
                    if acc.len() != 1 {
                        return None;
                    }
                    let (op, arg) = acc.iter().next()?;
                    let is_unit_sum = (op == "$sum" && as_i64(arg) == Some(1)) || op == "$count";
                    if !is_unit_sum {
                        return None;
                    }
                    acc_field = Some(gk.clone());
                }
                count_field = acc_field;
                group_id = Some(g.get("_id").cloned().unwrap_or(Bson::Null));
            }
            "$project" => {
                count_field.as_ref()?;
                // Only a plain include/exclude projection can ride the fast
                // path (applied with the shared engine projection); anything
                // computed falls through to the full executor.
                let Bson::Document(p) = v else { return None };
                if !is_pure_include_exclude(p) {
                    return None;
                }
                project = Some(p.clone());
            }
            _ => return None,
        }
    }
    // A `$count` stage answers on its own; the `$group` shape carries the
    // constant `_id` beside the count.
    let group_id = if count_stage { Bson::Null } else { group_id? };
    count_field.map(|out_field| PureCountPipeline {
        filter,
        skip: skip_n,
        limit: limit_n,
        id_val: group_id,
        out_field,
        project,
        count_stage,
    })
}

/// True when every field is a plain 0/1 include/exclude (plus the usual
/// `_id` handling), i.e. the spec needs no expression evaluation.
fn is_pure_include_exclude(p: &Document) -> bool {
    p.iter()
        .all(|(k, v)| k == "_id" || matches!(v, Bson::Int32(_) | Bson::Int64(_) | Bson::Boolean(_)))
}

/// Evaluate a scalar $group _id or $addFields expression.
///
/// The operator namespace is closed: an unknown operator is an error, never a
/// stored value. See [`kryptondb_core::expression::eval_expression`].
fn eval_agg_expr(doc: &Document, v: &Bson) -> Result<Bson, String> {
    kryptondb_core::expression::eval_expression(doc, v)
}

/// Evaluate an accumulator argument.
///
/// Accumulators skip documents whose argument is missing or non-numeric, so a
/// missing field yields null rather than an error, but an unknown operator
/// is still an error, because it would otherwise be silently ignored.
fn eval_accum_arg(doc: &Document, arg: &Bson) -> Result<Bson, String> {
    eval_agg_expr(doc, arg)
}

/// A `$group` expression compiled to its cheap form before the document loop
///, mongod's SBE compiles group keys and accumulator arguments into slot
/// accessors the same way, so the hot path never re-walks the expression
/// tree per document.
#[derive(Clone, Debug)]
enum CompiledArg {
    /// `"$field"`: a top-level path with no dots. One slice lookup per
    /// document, no expression machinery, and no clone until an accumulator
    /// actually stores the value.
    TopField(String),
    /// A literal that evaluates identically for every document: computed
    /// once, fed by reference.
    Constant(Bson),
    /// Everything else (dotted paths, operator expressions, `$$` variables,
    /// document literals): evaluated per document.
    General,
}

fn compile_arg(v: &Bson) -> CompiledArg {
    match v {
        Bson::String(s) if s.starts_with('$') && !s.starts_with("$$") && !s[1..].contains('.') => {
            CompiledArg::TopField(s[1..].to_string())
        }
        Bson::Int32(_)
        | Bson::Int64(_)
        | Bson::Double(_)
        | Bson::Decimal128(_)
        | Bson::Boolean(_)
        | Bson::Null
        | Bson::Undefined
        | Bson::DateTime(_)
        | Bson::ObjectId(_)
        | Bson::RegularExpression(_) => CompiledArg::Constant(v.clone()),
        // A string without a `$` prefix is a literal too.
        Bson::String(_) => CompiledArg::Constant(v.clone()),
        _ => CompiledArg::General,
    }
}

/// Where a pipeline stage reads its input document from.
///
/// mongod's stages read the raw document, a view over the stored bytes,
/// so a stage never materializes a document object graph to read one field
/// out of it. kryptondb's group stage reads the parsed document; the byte source
/// resolves the compiled field paths straight out of the stored bytes, and
/// the document is materialized only for the expression shapes that need
/// the whole thing.
enum Src<'a> {
    /// A document the pipeline already materialized.
    Parsed(&'a Document),
    /// A stored record, read through the byte view.
    Bytes(&'a kryptondb_core::raw::StoredDoc),
    /// A document the pipeline built itself, owned: the projection head
    /// builds one per record and hands it over.
    Owned(Document),
    /// A stored record read through a `$project` plan: the projected field
    /// is resolved out of the record's bytes when the group reads it, so
    /// the projection never builds a document.
    Projected {
        raw: &'a [u8],
        plan: &'a ProjectPlan,
    },
}

/// A field's value: borrowed from the parsed document, or owned because it
/// was read out of the bytes.
enum Field<'a> {
    Borrowed(&'a Bson),
    Owned(Bson),
}

impl Field<'_> {
    fn get(&self) -> &Bson {
        match self {
            Field::Borrowed(v) => v,
            Field::Owned(v) => v,
        }
    }
}

impl<'a> Src<'a> {
    /// The value of the field in `slot`, the slot the statement's one-pass
    /// read filled for it. The parsed source resolves the field by name.
    fn slot(
        &self,
        slot: Option<usize>,
        name: &str,
        values: &[Option<kryptondb_core::raw::Element<'a>>],
    ) -> Result<Option<Field<'a>>, String> {
        match self {
            Src::Parsed(d) => Ok(d.get(name).map(Field::Borrowed)),
            Src::Owned(d) => Ok(d.get(name).cloned().map(Field::Owned)),
            Src::Bytes(_) => Ok(slot
                .and_then(|i| values.get(i).copied().flatten())
                .and_then(|el| el.to_bson())
                .map(Field::Owned)),
            // The projected field is resolved out of the record's bytes:
            // the projection never built a document.
            Src::Projected { raw, plan } => Ok(plan.field(raw, name)?.map(Field::Owned)),
        }
    }

    /// The document itself, for the expression shapes that need it. The byte
    /// source materializes it here, and only here.
    fn doc(&self) -> Option<&Document> {
        match self {
            Src::Parsed(d) => Some(d),
            Src::Owned(d) => Some(d),
            Src::Bytes(doc) => Some(doc.parse()),
            // A projected source has no document: the group reads the
            // projected fields out of the bytes. Only a group that needs
            // the WHOLE document reaches this, and the head does not hand
            // it a projected source.
            Src::Projected { .. } => None,
        }
    }
}

/// The fields a group statement reads, and the slot each one lands in.
///
/// mongod's scan decodes a record into slots ONCE and every stage reads
/// the slots; the byte view walks the elements once for all the fields the
/// statement names, instead of once per field.
struct Fields<'f> {
    /// The field names, in the order the statement reads them.
    names: Vec<&'f str>,
    /// The key's slot, and each accumulator's slot.
    key: Option<usize>,
    accs: Vec<Option<usize>>,
}

impl<'f> Fields<'f> {
    /// Collect the fields the compiled shapes read. `None` for a shape that
    /// reads no top-level field (a literal, or an expression that needs the
    /// whole document).
    fn of(key: &'f CompiledArg, accs: &'f [CompiledArg]) -> Fields<'f> {
        let mut names: Vec<&'f str> = Vec::new();
        let key_slot = match key {
            CompiledArg::TopField(f) => {
                names.push(f.as_str());
                Some(0)
            }
            _ => None,
        };
        let mut acc_slots = Vec::with_capacity(accs.len());
        for a in accs {
            match a {
                CompiledArg::TopField(f) => {
                    let slot = match names.iter().position(|n| *n == f.as_str()) {
                        Some(i) => i,
                        None => {
                            names.push(f.as_str());
                            names.len() - 1
                        }
                    };
                    acc_slots.push(Some(slot));
                }
                _ => acc_slots.push(None),
            }
        }
        Fields {
            names,
            key: key_slot,
            accs: acc_slots,
        }
    }
}

/// $group: complete accumulator set with mongod's edge semantics.
///
/// - Missing `_id` → 15955. Non-accumulator field value → 40234. An
///   accumulator object with more than one operator → 40238.
/// - Empty input with a constant `_id` yields one row of empty accumulations;
///   an `_id` referencing the document yields no rows.
/// - `$min`/`$max` compare across BSON types (type-bracket order); `$avg` and
///   the std-devs ignore non-numeric values and produce null when nothing
///   qualifies; `$sum` of nothing is 0.
type GroupError = (i32, String);

fn execute_group_stage(
    docs: Vec<Document>,
    spec: &Document,
    collation: Option<&MongodCollator>,
) -> Result<Vec<Document>, GroupError> {
    execute_group_stage_from(docs.iter().map(Src::Parsed), spec, collation)
}

/// The pipeline head a streaming group can consume: an optional `$match`
/// followed by `$group`. Returns the match filter (already a filter shape,
/// `validate_pipeline_stages` ran), the group spec, and the number of head
/// stages consumed.
/// The largest page `page_sorted_handles` will keep in a top-k heap. Above it
/// the engine sorts everything, which is exactly what the `$sort` stage's
/// memory budget exists to bound.
const TOP_K_CAP: usize = 4096;

/// A pipeline opening with `[$match]? $sort [$skip]? [$limit]? [$project]?`
/// where the page is BOUNDED.
///
/// This is the top-N shape, and the one that used to materialize every source
/// document before the sort ran (~1s at 500k inputs). Returns
/// `(match_filter, sort, skip, limit, project, consumed)`.
///
/// An UNBOUNDED `$sort` is deliberately not matched: the engine would sort
/// every record, bypassing the `$sort` stage's memory budget and its designed
/// "never spills, fail loudly with 292" guarantee. `stage_memory.rs` pins that.
/// A bounded top-k heap cannot exceed the budget, so the lane is safe there.
type SortHead<'a> = (
    Option<&'a Document>,
    &'a Document,
    usize,
    Option<usize>,
    Option<&'a Document>,
    usize,
);

fn sort_head(pipeline: &[Document]) -> Option<SortHead<'_>> {
    // A stage's value must be a non-negative integer count.
    fn count(v: &Bson) -> Option<usize> {
        match v {
            Bson::Int32(n) if *n >= 0 => Some(*n as usize),
            Bson::Int64(n) if *n >= 0 => Some(*n as usize),
            Bson::Double(n) if *n >= 0.0 && n.fract() == 0.0 => Some(*n as usize),
            _ => None,
        }
    }
    // The single `(name, spec)` of a well-formed stage.
    fn one(stage: &Document) -> Option<(&str, &Bson)> {
        if stage.len() != 1 {
            return None;
        }
        stage.iter().next().map(|(k, v)| (k.as_str(), v))
    }
    let mut i = 0usize;
    let mut match_filter = None;
    if let Some((name, spec)) = pipeline.get(i).and_then(one) {
        if name == "$match" {
            match_filter = Some(spec.as_document()?);
            i += 1;
        }
    }
    let (name, spec) = pipeline.get(i).and_then(one)?;
    if name != "$sort" {
        return None;
    }
    let sort = spec.as_document()?;
    i += 1;
    let mut skip = 0usize;
    if let Some((n, v)) = pipeline.get(i).and_then(one) {
        if n == "$skip" {
            skip = count(v)?;
            i += 1;
        }
    }
    let mut limit = None;
    if let Some((n, v)) = pipeline.get(i).and_then(one) {
        if n == "$limit" {
            limit = Some(count(v)?);
            i += 1;
        }
    }
    // Bounded page only: see the type's doc.
    match limit {
        Some(want) if skip.saturating_add(want) <= TOP_K_CAP => {}
        _ => return None,
    }
    let mut project = None;
    if let Some((n, v)) = pipeline.get(i).and_then(one) {
        if n == "$project" {
            project = Some(v.as_document()?);
            i += 1;
        }
    }
    Some((match_filter, sort, skip, limit, project, i))
}

/// A pipeline opening with a `$match`: the filter is answered by the
/// collection's own planner (the index candidates, the byte matcher, the
/// text index's postings), so only the MATCHING documents are
/// materialized.
///
/// The default source materialized the WHOLE collection and the `$match`
/// stage filtered it afterwards, which is what the `$text`, collation and
/// `$expr` rows of the parity profile were measuring.
///
/// The head applies only when the effective collation is simple: the
/// pipeline carries the command's collation, while the planner inherits
/// the collection's DEFAULT collation as well, so under a default
/// collation the two paths would answer a string comparison differently.
///
/// Returns the matching documents and the number of stages consumed.
fn match_head(
    engine: &Engine,
    db: &str,
    coll: &str,
    pipeline: &[Document],
    snapshot: Option<&kryptondb_core::DatabaseState>,
    collation: Option<&MongodCollator>,
    ns: &str,
    hint: Option<&kryptondb_core::collection::IndexHint>,
) -> Result<Option<(Vec<Document>, usize)>, Document> {
    let Some(first) = pipeline.first() else {
        return Ok(None);
    };
    if first.len() != 1 {
        return Ok(None);
    }
    let Some((name, spec)) = first.iter().next() else {
        return Ok(None);
    };
    if name != "$match" {
        return Ok(None);
    }
    let Some(filter) = spec.as_document() else {
        return Ok(None);
    };
    // The stage validates the filter; the head takes the stage's place,
    // so it validates here (the streaming group head does the same).
    if let Err(e) = kryptondb_core::document::validate_filter(filter) {
        // An expression failure inside the filter is mongod's error, in the
        // shape mongod reports it in (probed 9.0.9). A QUERY
        // operator that mongod does not know keeps its own code (2).
        if filter.contains_key("$expr")
            && crate::commands::expr_errors::code_for("$match", &e).is_some()
        {
            return Err(expression_stage_error(e, ns, "$match"));
        }
        return Err(crate::commands::common::filter_error_reply(e));
    }
    // A command collation, or a collection default collation, governs a
    // string comparison; the pipeline carries only the command's.
    if collation.is_some()
        || engine
            .collection_default_collation(db, coll, snapshot)
            .is_some()
    {
        return Ok(None);
    }
    match engine.find_all_documents_collated_hinted_in(
        db,
        coll,
        Some(filter),
        snapshot,
        &kryptondb_core::collation::CollationChoice::Inherit,
        hint,
    ) {
        Ok(docs) => Ok(Some((docs, 1))),
        Err(
            kryptondb_core::EngineError::DatabaseNotFound(_)
            | kryptondb_core::EngineError::CollectionNotFound(_, _),
        ) => Ok(Some((Vec::new(), 1))),
        Err(kryptondb_core::EngineError::QueryPlan { message, .. })
            if crate::commands::expr_errors::code_for("$match", &message).is_some() =>
        {
            // An `$expr` failure is mongod's error, in the shape mongod
            // reports it in (probed 9.0.9: the executor's).
            Err(expression_stage_error(message, ns, "$match"))
        }
        Err(e) => Err(map_engine_error(e)),
    }
}

/// A `$project` stage the streaming head evaluates over the record's BYTES.
///
/// The plan is the projection's shape: the fields it carries through, the
/// fields it computes, and whether `_id` is kept. It exists only for the
/// shapes the head can prove equivalent to the `$project` stage: an
/// inclusion, a computed expression the compiled evaluator answers, and
/// `_id`. Every other shape declines the head, and the ordinary `$project`
/// stage answers the pipeline.
struct ProjectPlan {
    /// The fields carried through, by name.
    includes: Vec<String>,
    /// The computed fields, in the spec's order.
    computes: Vec<(String, kryptondb_core::compiled_expr::CompiledExpr)>,
    /// Whether `_id` is kept.
    keep_id: bool,
}

/// Compile a `$project` spec into the plan the head evaluates over the
/// record's bytes, or decline it.
fn compile_project_plan(spec: &Document) -> Option<ProjectPlan> {
    let mut includes: Vec<String> = Vec::new();
    let mut computes: Vec<(String, kryptondb_core::compiled_expr::CompiledExpr)> = Vec::new();
    let mut keep_id = true;
    for (field, value) in spec {
        if field.contains('.') {
            // A dotted output path builds a nested document; the head
            // does not build one.
            return None;
        }
        match value {
            Bson::Int32(1) | Bson::Int64(1) | Bson::Boolean(true) => {
                if field != "_id" {
                    includes.push(field.clone());
                }
            }
            Bson::Int32(0) | Bson::Int64(0) | Bson::Boolean(false) => {
                if field != "_id" {
                    // An exclusion beside an inclusion is the `$project`
                    // stage's error; the head declines and the stage
                    // answers it.
                    return None;
                }
                keep_id = false;
            }
            expr => {
                if field == "_id" {
                    // A computed `_id` is an expression over the record;
                    // the head does not compute one.
                    return None;
                }
                // A bare field path has its own missing-field rules; the
                // head declines it and the stage answers it.
                if let Bson::String(s) = expr {
                    if s.starts_with('$') && !s.starts_with("$$") {
                        return None;
                    }
                }
                let compiled = kryptondb_core::compiled_expr::CompiledExpr::compile(expr)?;
                computes.push((field.clone(), compiled));
            }
        }
    }
    Some(ProjectPlan {
        includes,
        computes,
        keep_id,
    })
}

/// The projection of one record, read out of its bytes.
///
/// The field order is mongod's: `_id` first, then the carried-through
/// fields in the DOCUMENT's field order, then the computed fields in the
/// spec's order.
fn project_record(raw: &[u8], plan: &ProjectPlan) -> Result<Document, String> {
    let mut out = Document::new();
    if plan.keep_id {
        if let Some(el) = kryptondb_core::raw::find_element(raw, "_id") {
            if let Some(v) = el.to_bson() {
                out.insert("_id", v);
            }
        }
    }
    if !plan.includes.is_empty() {
        // The carried-through fields, in the record's own field order.
        for el in kryptondb_core::raw::RawIter::new(raw) {
            if !plan.includes.iter().any(|name| name == el.name()) {
                continue;
            }
            if let Some(v) = el.to_bson() {
                out.insert(el.name().to_string(), v);
            }
        }
    }
    for (field, expr) in &plan.computes {
        match expr.eval_raw(raw) {
            Ok(Bson::MinKey) => {}
            Ok(v) => {
                out.insert(field.clone(), v);
            }
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

impl ProjectPlan {
    /// The value of a projected field, read out of the record's bytes.
    ///
    /// The group reads the fields it names, so the projection resolves them
    /// one by one: a carried-through field is read off the record, a
    /// computed field is evaluated. A field the projection does not carry
    /// is missing, exactly as it is in the projected document.
    fn field(&self, raw: &[u8], name: &str) -> Result<Option<Bson>, String> {
        // `_id` is carried through unless the projection excludes it.
        if self.keep_id && name == "_id" {
            return Ok(kryptondb_core::raw::find_element(raw, "_id").and_then(|el| el.to_bson()));
        }
        if self.includes.iter().any(|n| n == name) {
            return Ok(kryptondb_core::raw::find_element(raw, name).and_then(|el| el.to_bson()));
        }
        for (field, expr) in &self.computes {
            if field == name {
                return match expr.eval_raw(raw) {
                    // A `MinKey` value is left out of the projected
                    // document, exactly as `project_record` leaves it out.
                    Ok(Bson::MinKey) => Ok(None),
                    Ok(v) => Ok(Some(v)),
                    Err(e) => Err(e),
                };
            }
        }
        Ok(None)
    }
}

/// Whether a `$group` reads only top-level fields and literals.
///
/// The lazy projection resolves a field out of the record's bytes, so a
/// group that needs the WHOLE document cannot use it: an accumulator that
/// takes a document ($top, $bottom, $percentile, $slice) or an expression
/// that is not a plain field reads the document, not a field.
fn group_reads_only_fields(gspec: &Document) -> bool {
    fn field_or_literal(v: &Bson) -> bool {
        match v {
            // A top-level field path.
            Bson::String(s) if s.starts_with('$') && !s.starts_with("$$") => !s[1..].contains('.'),
            // A literal (a string without `$` is a literal too).
            Bson::String(_)
            | Bson::Int32(_)
            | Bson::Int64(_)
            | Bson::Double(_)
            | Bson::Decimal128(_)
            | Bson::Boolean(_)
            | Bson::Null
            | Bson::Undefined
            | Bson::DateTime(_)
            | Bson::ObjectId(_)
            | Bson::RegularExpression(_) => true,
            // `$count: {}` takes no argument.
            Bson::Document(d) => d.is_empty(),
            _ => false,
        }
    }
    let Some(id) = gspec.get("_id") else {
        return false;
    };
    if !field_or_literal(id) {
        return false;
    }
    for (field, acc) in gspec {
        if field == "_id" {
            continue;
        }
        let Bson::Document(d) = acc else {
            return false;
        };
        if d.len() != 1 {
            return false;
        }
        let (op, arg) = d.iter().next().expect("one entry");
        // These accumulators take the DOCUMENT, not a field.
        if matches!(op.as_str(), "$top" | "$bottom" | "$percentile" | "$slice") {
            return false;
        }
        if !field_or_literal(arg) {
            return false;
        }
    }
    true
}

fn group_head(
    pipeline: &[Document],
) -> Option<(Option<&Document>, Option<ProjectPlan>, &Document, usize)> {
    let first = pipeline.first()?;
    if first.len() != 1 {
        return None;
    }
    let (name, spec) = first.iter().next()?;
    if name == "$group" {
        return Some((None, None, spec.as_document()?, 1));
    }
    if name == "$match" {
        let mf = spec.as_document()?;
        if let Some(second) = pipeline.get(1) {
            if second.len() == 1 {
                let (n2, s2) = second.iter().next()?;
                if n2 == "$group" {
                    let gs = s2.as_document()?;
                    return Some((Some(mf), None, gs, 2));
                }
                // [$match] $project $group: the projection is evaluated
                // over the record's bytes, so the record is never
                // materialized.
                if n2 == "$project" {
                    let ps = s2.as_document()?;
                    let plan = compile_project_plan(ps)?;
                    if let Some(third) = pipeline.get(2) {
                        if third.len() == 1 {
                            let (n3, s3) = third.iter().next()?;
                            if n3 == "$group" {
                                let gs = s3.as_document()?;
                                return Some((Some(mf), Some(plan), gs, 3));
                            }
                        }
                    }
                }
            }
        }
        return None;
    }
    None
}

/// [`execute_group_stage`] over a borrowed iterator, the streaming head a
/// pipeline can feed directly from a collection scan, without materializing
/// the whole input first.
fn execute_group_stage_from<'d>(
    docs: impl Iterator<Item = Src<'d>>,
    spec: &Document,
    collation: Option<&MongodCollator>,
) -> Result<Vec<Document>, GroupError> {
    let id_expr = spec.get("_id").ok_or_else(|| {
        (
            15955_i32,
            "'_id' is a required field of a $group stage".to_string(), // mongod 15955
        )
    })?;
    // Validate every accumulator spec up front so a malformed group fails
    // before consuming the input, like mongod's parse.
    let mut accs: Vec<(String, String, &Bson)> = Vec::new();
    for (field, acc) in spec {
        if field == "_id" {
            continue;
        }
        let Bson::Document(acc_doc) = acc else {
            return Err((
                40234_i32,
                format!("The field '{}' must be an accumulator object", field),
            ));
        };
        if acc_doc.len() != 1 {
            return Err((
                40238_i32,
                format!("The field '{}' must specify one accumulator", field),
            ));
        }
        let (op, arg) = acc_doc.iter().next().unwrap();
        if op == "$count" {
            if !matches!(arg, Bson::Document(d) if d.is_empty()) {
                return Err((
                    40237_i32,
                    "$count takes no arguments, so a document with no fields is required"
                        .to_string(),
                ));
            }
        }
        accs.push((field.clone(), op.clone(), arg));
    }

    // mongod's SBE hashagg: each document feeds the accumulators and is
    // dropped, no bucket materialization. The old path cloned every input
    // document into its bucket before the first accumulator looked at it,
    // which at 500k inputs cost more than all the accumulation combined.
    // Bucket lookup stays by the order-preserving encoded key (the same
    // encoding the primary store uses), so grouping is O(n).
    let mut keys: Vec<Bson> = Vec::new();
    let mut bucket_accs: Vec<Vec<AccState>> = Vec::new();
    let mut by_key: std::collections::HashMap<Vec<u8>, usize> = std::collections::HashMap::new();
    // Compiled key + arguments: the common shapes (`"$field"` top-level
    // paths and literals) skip the expression machinery entirely, and a
    // constant key creates its one bucket once.
    let compiled_key = compile_arg(id_expr);
    let compiled_accs: Vec<CompiledArg> = accs.iter().map(|(_, _, arg)| compile_arg(arg)).collect();
    // The fields the statement reads, and the slot each one lands in: the
    // record is walked ONCE per document, not once per field.
    let fields = Fields::of(&compiled_key, &compiled_accs);
    // The values read out of the current record.
    let mut values: Vec<Option<kryptondb_core::raw::Element>> = Vec::new();
    let mut const_idx: Option<usize> = None;
    // Numeric group keys bucket by the cheap f64 window (the same prefix
    // the encoded key uses) instead of computing the 45-byte canonical
    // decimal key per document. Equal numbers share the window, so a hit is
    // verified against the bucket's representative, different numbers that
    // share a window fall through to the full encoded-key map, which stays
    // authoritative for every non-numeric key.
    let mut by_window: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
    let full_ek_bucket = |v: &Bson,
                          collation: Option<&MongodCollator>,
                          by_key: &mut std::collections::HashMap<Vec<u8>, usize>,
                          keys: &mut Vec<Bson>,
                          bucket_accs: &mut Vec<Vec<AccState>>,
                          accs: &[(String, String, &Bson)]|
     -> Result<usize, GroupError> {
        let ek = kryptondb_core::collection::encoded_key_collated(v, collation);
        if let Some(&i) = by_key.get(&ek) {
            return Ok(i);
        }
        let states = accs
            .iter()
            .map(|(_, op, arg)| AccState::new(op, arg))
            .collect::<Result<Vec<_>, _>>()?;
        by_key.insert(ek, keys.len());
        keys.push(v.clone());
        bucket_accs.push(states);
        Ok(bucket_accs.len() - 1)
    };
    for (fed, src) in docs.enumerate() {
        // maxTimeMS: stop feeding buckets once the deadline passed. Checked
        // every 1024 documents, a clock read per document cost more than
        // several accumulators combined.
        if fed & 1023 == 0 && kryptondb_core::deadline::exceeded() {
            break;
        }
        // The record's fields, read in ONE pass: mongod's scan decodes the
        // record into slots once and the group reads the slots.
        if let Src::Bytes(doc) = &src {
            kryptondb_core::raw::find_elements_into(doc.as_bytes(), &fields.names, &mut values);
        }
        let idx = match &compiled_key {
            CompiledArg::TopField(f) => {
                // The key is read out of the source: from the stored bytes
                // when the source is a record, from the document when the
                // pipeline already materialized it.
                let field = src
                    .slot(fields.key, f, &values)
                    .map_err(expression_group_error)?;
                let null = Bson::Null;
                let v = field.as_ref().map(|fv| fv.get()).unwrap_or(&null);
                // Numeric keys: window-bucket, verify exactly against the
                // representative (cross-type numerics are one group).
                if kryptondb_core::document::is_numeric(v) {
                    let w = kryptondb_core::document::numeric_window(v);
                    if let Some(&i) = by_window.get(&w) {
                        if kryptondb_core::document::cmp_values_total(v, &keys[i]).is_eq() {
                            i
                        } else {
                            full_ek_bucket(
                                v,
                                collation,
                                &mut by_key,
                                &mut keys,
                                &mut bucket_accs,
                                &accs,
                            )?
                        }
                    } else {
                        let i = full_ek_bucket(
                            v,
                            collation,
                            &mut by_key,
                            &mut keys,
                            &mut bucket_accs,
                            &accs,
                        )?;
                        by_window.insert(w, i);
                        i
                    }
                } else {
                    full_ek_bucket(
                        v,
                        collation,
                        &mut by_key,
                        &mut keys,
                        &mut bucket_accs,
                        &accs,
                    )?
                }
            }
            CompiledArg::Constant(_) => {
                if const_idx.is_none() {
                    let doc = src.doc().ok_or_else(|| {
                        expression_group_error("the projected document is unavailable".to_string())
                    })?;
                    let key = eval_agg_expr(doc, id_expr).map_err(expression_group_error)?;
                    let ek = kryptondb_core::collection::encoded_key_collated(&key, collation);
                    let states = accs
                        .iter()
                        .map(|(_, op, arg)| AccState::new(op, arg))
                        .collect::<Result<Vec<_>, _>>()?;
                    by_key.insert(ek, keys.len());
                    keys.push(key);
                    bucket_accs.push(states);
                    const_idx = Some(bucket_accs.len() - 1);
                }
                const_idx.expect("bucket built above")
            }
            CompiledArg::General => {
                let doc = src.doc().ok_or_else(|| {
                    expression_group_error("the projected document is unavailable".to_string())
                })?;
                let key = eval_agg_expr(doc, id_expr).map_err(expression_group_error)?;
                let ek = kryptondb_core::collection::encoded_key_collated(&key, collation);
                match by_key.get(&ek) {
                    Some(&i) => i,
                    None => {
                        let states = accs
                            .iter()
                            .map(|(_, op, arg)| AccState::new(op, arg))
                            .collect::<Result<Vec<_>, _>>()?;
                        by_key.insert(ek, keys.len());
                        keys.push(key);
                        bucket_accs.push(states);
                        bucket_accs.len() - 1
                    }
                }
            }
        };
        let states = &mut bucket_accs[idx];
        for ((((_, op, arg), carg), state), slot) in accs
            .iter()
            .zip(&compiled_accs)
            .zip(states.iter_mut())
            .zip(fields.accs.iter())
        {
            match carg {
                // The compiled shapes cannot fail evaluation: a top-level
                // path and a literal evaluate without error, so the missing
                // value is exactly what eval would have produced. Doc-shaped
                // accumulators ($top/$bottom/$percentile families) feed
                // generally even for compiled args.
                CompiledArg::TopField(f) if state.accepts_resolved() => {
                    let field = src
                        .slot(*slot, f, &values)
                        .map_err(expression_group_error)?;
                    state.feed_resolved(op, field.as_ref().map(|fv| fv.get()))?
                }
                CompiledArg::Constant(v) if state.accepts_resolved() => {
                    state.feed_resolved(op, Some(v))?
                }
                // `$count` counts the records and reads no value: it needs
                // neither the document nor a field, so a source that has
                // no document (a projected one) answers it too.
                _ if op == "$count" => state.feed_resolved(op, None)?,
                _ => {
                    let doc = src.doc().ok_or_else(|| {
                        expression_group_error("the projected document is unavailable".to_string())
                    })?;
                    state.feed(doc, op, arg)?
                }
            }
        }
    }
    if bucket_accs.is_empty() {
        // No document reached the group, so there is no group to answer: not
        // even a constant `_id` produces a row (measured on mongod 9.0.9,
        // which answers no documents for an empty input whatever the `_id`
        // expression is). The accumulator specifications are still checked,
        // because the server parses them before it reads a document.
        for (_, op, arg) in &accs {
            AccState::new(op, arg)?;
        }
        return Ok(Vec::new());
    }

    let mut out_docs = Vec::with_capacity(bucket_accs.len());
    for (key, states) in keys.into_iter().zip(bucket_accs) {
        let mut out = Document::new();
        out.insert("_id", key.clone());
        for ((field, op, arg), state) in accs.iter().zip(states) {
            let value = state.finalize(op, arg, &key)?;
            out.insert(field.clone(), value);
        }
        out_docs.push(out);
    }
    // The per-operation budget on what the stage RETAINS, mongod's tracker
    // counts accumulator memory the same way (probed: the 146 single-array
    // cap wins over the total, so this check runs after accumulation). kryptondb
    // never spills; the loud 292 is the designed difference.
    let budget = crate::stage_memory::limit();
    if budget > 0 {
        let mut bytes: i64 = 0;
        for out in &out_docs {
            for (_, v) in out.iter() {
                bytes += crate::stage_memory::sbe_value_size(v);
            }
            if bytes >= budget as i64 {
                return Err(crate::stage_memory::group_budget_error());
            }
        }
    }
    Ok(out_docs)
}

/// A running spread of the values that have been folded in.
///
/// The spread is kept as three numbers: how many values there were, where
/// their centre is, and how far they spread around it. A value that
/// arrives moves the centre by its distance from the old centre divided
/// by the number of values, and grows the spread by that distance times
/// how far the value still is from the new centre.
///
/// The order of the operations is what makes the answer bit for bit the one a
/// live server gives for `$stdDevPop` and `$stdDevSamp`: the pair of
/// differences and the division by the count are taken in exactly this order,
/// which a sum of squares over a large offset does not reproduce.
#[derive(Clone, Copy, Debug, Default)]
struct RunningSpread {
    /// How many values have been folded in.
    seen: i64,
    /// Where the values seen so far are centred.
    centre: f64,
    /// How far the values seen so far spread around the centre.
    spread: f64,
}

impl RunningSpread {
    /// Fold one value into the spread.
    ///
    /// A value that sits exactly on the centre does not move it, and
    /// leaves the spread where it is.
    fn add(&mut self, value: f64) {
        self.seen += 1;
        let shift = value - self.centre;
        if shift == 0.0 {
            return;
        }
        self.centre += shift / self.seen as f64;
        self.spread += shift * (value - self.centre);
    }

    /// The standard deviation of the values, over `divisor` of them.
    ///
    /// `None` when the divisor leaves nothing to divide by.
    fn deviation(&self, divisor: i64) -> Option<f64> {
        if divisor <= 0 {
            return None;
        }
        Some((self.spread / divisor as f64).sqrt())
    }
}

/// One accumulator's streaming state.
///
/// Both consumers of an accumulator fold into the same state: a `$group` over
/// a bucket and a `$setWindowFields` window over a slice of documents take the
/// same path, so every accumulator has one implementation and one answer. The
/// state is fed one document at a time ([`AccState::take`]) and read once
/// ([`AccState::finalize`]); the accumulators whose argument is a whole
/// specification keep what they need as they go instead of materialising the
/// bucket.
enum AccState {
    Sum(kryptondb_core::mongo_sum::MongoSum),
    Count(u64),
    Avg(Mean),
    MinMax {
        best: Option<Bson>,
        max: bool,
    },
    First {
        value: Option<Bson>,
        done: bool,
    },
    Last(Option<Bson>),
    Push {
        vals: Vec<Bson>,
        size: i64,
    },
    AddToSet {
        vals: Vec<Bson>,
        size: i64,
        seen: std::collections::HashSet<Vec<u8>>,
    },
    SetUnionConcat {
        out: Vec<Bson>,
        union: bool,
    },
    MergeObjects(Document),
    StdDev(RunningSpread),
    SelN {
        vals: Vec<Bson>,
        n: i64,
        /// The retained values' running memory cost.
        bytes: i64,
    },
    /// $top/$bottom: the best document so far and its sort key (the bounded
    /// form keeps one candidate).
    TopBottom {
        spec: TopBottomSpec,
        best: Option<(Vec<Bson>, Document)>,
    },
    /// $topN/$bottomN: the entries kept so far, best first by (sort key, the
    /// order they arrived in), never more than n of them.
    TopBottomN {
        spec: TopBottomSpec,
        n: usize,
        kept: Vec<(Vec<Bson>, Document, usize)>,
        seq: usize,
    },
    Percentile {
        input: Bson,
        pop: kryptondb_core::percentile::PercentileOp,
        ps: Vec<f64>,
        vals: Vec<Bson>,
        /// The retained values' standing memory cost.
        bytes: i64,
    },
    /// A scripted $accumulator: the per-document accumulateArgs, kept until
    /// the script runs at the end (the args are values, not documents).
    JsArgs {
        args: Vec<Vec<Bson>>,
    },
}

/// The parsed shape of a $top/$bottom/$topN/$bottomN argument.
struct TopBottomSpec {
    sort_by: Document,
    output: Bson,
}

impl TopBottomSpec {
    /// Read one of the four arguments.
    ///
    /// The `N` forms take an `n` as well, which the caller reads separately
    /// (it is the caller's number, not the sort's).
    fn parse(op: &str, arg: &Bson) -> Result<Self, GroupError> {
        let with_n = op.ends_with('N');
        let Some(spec) = arg.as_document() else {
            return Err(if with_n {
                (
                    5787901_i32,
                    format!("{op} requires an object with 'n', 'sortBy' and 'output'"),
                )
            } else {
                (
                    40234_i32,
                    format!("{op} requires an object with 'sortBy' and 'output'"),
                )
            });
        };
        let sort_by = spec
            .get("sortBy")
            .and_then(|v| v.as_document())
            .ok_or_else(|| (40234_i32, format!("{op} requires a 'sortBy' object")))?
            .clone();
        Ok(Self {
            sort_by,
            output: spec.get("output").unwrap_or(&Bson::Null).clone(),
        })
    }

    /// The doc's sort key: one extreme value per sort field, best first for
    /// the field's direction (exactly what `cmp_keys` compares).
    fn sort_key(&self, doc: &Document) -> Vec<Bson> {
        self.sort_by
            .iter()
            .map(|(field, direction)| extreme_for_sort(doc, field, is_descending(direction)))
            .collect()
    }

    /// Best-first comparison of two sort keys under the spec's directions.
    fn cmp_keys(&self, a: &[Bson], b: &[Bson]) -> std::cmp::Ordering {
        for ((_, direction), (left, right)) in self.sort_by.iter().zip(a.iter().zip(b.iter())) {
            let order = kryptondb_core::document::cmp_values_total(left, right);
            let order = if is_descending(direction) {
                order.reverse()
            } else {
                order
            };
            if order != std::cmp::Ordering::Equal {
                return order;
            }
        }
        std::cmp::Ordering::Equal
    }
}

/// Whether a sort direction points down.
fn is_descending(direction: &Bson) -> bool {
    match direction {
        Bson::Int32(v) => *v < 0,
        Bson::Int64(v) => *v < 0,
        Bson::Double(v) => *v < 0.0,
        _ => false,
    }
}

impl AccState {
    /// The state one accumulator starts in.
    fn new(op: &str, arg: &Bson) -> Result<Self, GroupError> {
        Ok(match op {
            // The accumulators that read one value per document.
            "$sum" => AccState::Sum(kryptondb_core::mongo_sum::MongoSum::default()),
            "$count" => AccState::Count(0),
            "$avg" => AccState::Avg(Mean::default()),
            "$min" => AccState::MinMax {
                best: None,
                max: false,
            },
            "$max" => AccState::MinMax {
                best: None,
                max: true,
            },
            "$first" => AccState::First {
                value: None,
                done: false,
            },
            "$last" => AccState::Last(None),
            "$push" => AccState::Push {
                vals: Vec::new(),
                size: 0,
            },
            "$addToSet" => AccState::AddToSet {
                vals: Vec::new(),
                size: 0,
                seen: std::collections::HashSet::new(),
            },
            "$setUnion" => AccState::SetUnionConcat {
                out: Vec::new(),
                union: true,
            },
            "$concatArrays" => AccState::SetUnionConcat {
                out: Vec::new(),
                union: false,
            },
            "$mergeObjects" => AccState::MergeObjects(Document::new()),
            "$stdDevPop" | "$stdDevSamp" => AccState::StdDev(RunningSpread::default()),
            // The accumulators that read a whole specification.
            "$firstN" | "$lastN" | "$minN" | "$maxN" => AccState::SelN {
                vals: Vec::new(),
                n: selection_size(op, arg)?,
                bytes: 0,
            },
            "$top" | "$bottom" => AccState::TopBottom {
                spec: TopBottomSpec::parse(op, arg)?,
                best: None,
            },
            "$topN" | "$bottomN" => AccState::TopBottomN {
                spec: TopBottomSpec::parse(op, arg)?,
                n: selection_size(op, arg)? as usize,
                kept: Vec::new(),
                seq: 0,
            },
            "$percentile" | "$median" => percentiles(op, arg)?,
            "$accumulator" => scripted(arg)?,
            // The covariance operators only exist in a window.
            op @ ("$covariancePop" | "$covarianceSamp") => {
                return Err((
                    40237_i32,
                    format!("The {op} accumulator is a unary operator"),
                ))
            }
            other => return Err((15952_i32, format!("unknown group operator '{}'", other))),
        })
    }

    /// Take one document.
    ///
    /// The accumulators whose argument is a whole specification read the
    /// document themselves; every other accumulator reads one value from it.
    fn take(&mut self, op: &str, arg: &Bson, doc: &Document) -> Result<(), GroupError> {
        match self {
            AccState::SelN { vals, bytes, .. } => {
                let spec = arg.as_document().ok_or_else(|| {
                    (
                        5787901_i32,
                        format!("{op} requires an object with 'n' and 'input'"),
                    )
                })?;
                let input = spec.get("input").unwrap_or(&Bson::Null);
                let value = value_or_null(eval_accum_arg(doc, input).map_err(wrap_accum_err)?);
                // `$firstN`/`$lastN` with a large `n` hold every value they
                // have seen until the group ends: the per-operation budget
                // applies to what they RETAIN, and kryptondb never spills.
                *bytes += crate::stage_memory::sbe_value_size(&value);
                if *bytes >= crate::stage_memory::limit() as i64 {
                    return Err(crate::stage_memory::group_budget_error());
                }
                vals.push(value);
                Ok(())
            }
            AccState::TopBottom { spec, best } => {
                let key = spec.sort_key(doc);
                let replace = match best.as_ref() {
                    None => true,
                    Some((kept, _)) => {
                        let order = spec.cmp_keys(&key, kept);
                        if op == "$bottom" {
                            // The last of tied maxima wins.
                            order != std::cmp::Ordering::Less
                        } else {
                            // The first of tied minima wins.
                            order == std::cmp::Ordering::Less
                        }
                    }
                };
                if replace {
                    *best = Some((key, doc.clone()));
                }
                Ok(())
            }
            AccState::TopBottomN {
                spec, n, kept, seq, ..
            } => {
                let entry = (spec.sort_key(doc), doc.clone(), *seq);
                *seq += 1;
                // The entries stay in the sort's own order, with the arrival
                // order breaking a tie so the first of tied candidates stays
                // first. $topN keeps the head of that order and $bottomN the
                // tail, and either answers the values it kept in that order
                // (measured on 9.0.9: $bottomN of 3, 2, 1 answers [2, 1]).
                let position =
                    kept.partition_point(|(key, _, arrived)| match spec.cmp_keys(key, &entry.0) {
                        std::cmp::Ordering::Less => true,
                        std::cmp::Ordering::Equal => *arrived <= entry.2,
                        std::cmp::Ordering::Greater => false,
                    });
                kept.insert(position, entry);
                if op == "$bottomN" {
                    let extra = kept.len().saturating_sub(*n);
                    kept.drain(..extra);
                } else {
                    kept.truncate(*n);
                }
                Ok(())
            }
            AccState::Percentile {
                input, vals, bytes, ..
            } => {
                let value = eval_accum_arg(doc, input).map_err(wrap_accum_err)?;
                if numeric_of(&value).is_some() {
                    // `$percentile`/`$median` keep every value in the group
                    // to sort them at the end: that is materializing memory,
                    // and it is bounded by the same 292 the sorter uses.
                    *bytes += crate::stage_memory::sbe_value_size(&value);
                    if *bytes >= crate::stage_memory::limit() as i64 {
                        return Err(crate::stage_memory::group_budget_error());
                    }
                    vals.push(value);
                }
                Ok(())
            }
            AccState::JsArgs { args } => {
                let Some(spec) = arg.as_document() else {
                    return Err((2_i32, "$accumulator requires an object".to_string()));
                };
                let Some(expr) = spec.get("accumulateArgs") else {
                    return Err((
                        4544710_i32,
                        "$accumulator missing required argument 'accumulateArgs'".to_string(),
                    ));
                };
                match eval_agg_expr(doc, expr).map_err(|e| (2_i32, e))? {
                    Bson::Array(items) => {
                        args.push(items);
                        Ok(())
                    }
                    _ => Err((
                        2_i32,
                        "$accumulator's 'accumulateArgs' must evaluate to an array".to_string(),
                    )),
                }
            }
            _ => {
                // The evaluator collapses a path that resolves to nothing into
                // a null; the accumulator must see it as missing instead, so
                // the path is resolved the way a `let` binding resolves one
                // (which keeps the difference).
                let resolved = kryptondb_core::expression::eval_let_binding(doc, arg)
                    .map_err(wrap_accum_err)?;
                let value = match &resolved {
                    Some(value) if value != &Bson::MinKey => Some(value),
                    _ => None,
                };
                self.take_value(op, value)
            }
        }
    }

    /// Take one value that is already resolved: what a compiled `$field` or
    /// constant argument hands over, or `None` when the value is not there at
    /// all.
    ///
    /// A missing value and a null are different things: a null is a value an
    /// accumulator stores and a missing one is nothing it saw (`$push` over a
    /// missing field pushes nothing, over a null it pushes the null).
    fn take_value(&mut self, op: &str, value: Option<&Bson>) -> Result<(), GroupError> {
        // A value that is not there is not a value an accumulator saw. The
        // two accumulators that collect values store nothing for it; every
        // other accumulator reads it as the null the evaluator stands for it.
        if value.is_none() && matches!(self, AccState::Push { .. } | AccState::AddToSet { .. }) {
            return Ok(());
        }
        let null = Bson::Null;
        let value = value.unwrap_or(&null);
        match self {
            AccState::Sum(total) => {
                total.add(value);
            }
            AccState::Count(count) => *count += 1,
            AccState::Avg(mean) => mean.add(value),
            AccState::MinMax { best, max } => {
                if value == &Bson::MinKey {
                    // A missing field is not a value to compare.
                    return Ok(());
                }
                let replace = match best.as_ref() {
                    None => true,
                    Some(current) => {
                        let greater =
                            kryptondb_core::document::cmp_values_total(value, current).is_gt();
                        *max == greater
                    }
                };
                if replace {
                    *best = Some(value.clone());
                }
            }
            AccState::First { value: slot, done } => {
                if !*done {
                    *slot = Some(value_or_null(value.clone()));
                    *done = true;
                }
            }
            AccState::Last(slot) => *slot = Some(value_or_null(value.clone())),
            AccState::Push { vals, size } => {
                let item = value.clone();
                let element = crate::stage_memory::sbe_value_size(&item);
                if let Some(error) =
                    crate::stage_memory::check_single_array(vals.len(), *size, element)
                {
                    return Err(error);
                }
                *size += element;
                vals.push(item);
            }
            AccState::AddToSet { vals, size, seen } => {
                if !seen.insert(kryptondb_core::document::encoded_key(value)) {
                    return Ok(());
                }
                // The single-array cap counts only the values that were
                // accepted.
                let item = value.clone();
                let element = crate::stage_memory::sbe_value_size(&item);
                if let Some(error) =
                    crate::stage_memory::check_single_array(vals.len(), *size, element)
                {
                    return Err(error);
                }
                *size += element;
                vals.push(item);
            }
            AccState::SetUnionConcat { out, union } => {
                let items = match value {
                    Bson::Array(items) => items,
                    Bson::Null => return Ok(()),
                    _ => {
                        return Err((
                            40234_i32,
                            format!("The {op} accumulator requires array inputs"),
                        ))
                    }
                };
                for item in items {
                    if *union
                        && out
                            .iter()
                            .any(|kept| kryptondb_core::document::bson_equal(kept, item))
                    {
                        continue;
                    }
                    out.push(item.clone());
                }
            }
            AccState::MergeObjects(out) => match value {
                Bson::Document(source) => {
                    for (name, field) in source {
                        out.insert(name.clone(), field.clone());
                    }
                }
                Bson::Null => {}
                _ => {
                    return Err((
                        5911200_i32,
                        "$mergeObjects only supports objects".to_string(),
                    ))
                }
            },
            AccState::StdDev(spread) => {
                if let Some(number) = numeric_of(value) {
                    spread.add(number);
                }
            }
            AccState::SelN { .. }
            | AccState::TopBottom { .. }
            | AccState::TopBottomN { .. }
            | AccState::Percentile { .. }
            | AccState::JsArgs { .. } => {
                unreachable!("an accumulator with a specification is fed by `take`")
            }
        }
        Ok(())
    }

    /// False for the accumulators whose argument is a whole specification:
    /// they cannot take one pre-resolved value, and the caller must feed them
    /// the document.
    fn accepts_resolved(&self) -> bool {
        matches!(
            self,
            AccState::Sum(_)
                | AccState::Count(_)
                | AccState::Avg(_)
                | AccState::MinMax { .. }
                | AccState::First { .. }
                | AccState::Last(_)
                | AccState::Push { .. }
                | AccState::AddToSet { .. }
                | AccState::SetUnionConcat { .. }
                | AccState::MergeObjects(_)
                | AccState::StdDev(_)
        )
    }

    /// Feed one document: what the uncompiled path does per record.
    fn feed(&mut self, doc: &Document, op: &str, arg: &Bson) -> Result<(), GroupError> {
        self.take(op, arg, doc)
    }

    /// Feed one pre-resolved value: what the compiled path does per record.
    ///
    /// `None` is a field that is not there, which is not the same as a null.
    fn feed_resolved(&mut self, op: &str, value: Option<&Bson>) -> Result<(), GroupError> {
        self.take_value(op, value)
    }

    /// The accumulator's answer.
    fn finalize(self, op: &str, arg: &Bson, key: &Bson) -> Result<Bson, GroupError> {
        match self {
            AccState::Sum(total) => Ok(total.get_value()),
            // The count is an int32, whatever the bucket's size (the server's
            // own width).
            AccState::Count(count) => Ok(Bson::Int32(count as i32)),
            AccState::Avg(mean) => Ok(mean.value()),
            AccState::MinMax { best, .. } => Ok(best.unwrap_or(Bson::Null)),
            AccState::First { value, .. } => Ok(value.unwrap_or(Bson::Null)),
            AccState::Last(value) => Ok(value.unwrap_or(Bson::Null)),
            AccState::Push { vals, .. } | AccState::AddToSet { vals, .. } => Ok(Bson::Array(vals)),
            AccState::SetUnionConcat { out, .. } => Ok(Bson::Array(out)),
            AccState::MergeObjects(out) => Ok(Bson::Document(out)),
            AccState::StdDev(spread) => Ok(spread_answer(op, &spread, false)),
            AccState::SelN { mut vals, n, .. } => Ok(selection_answer(op, &mut vals, n)),
            AccState::TopBottom { spec, best } => match best {
                None => Ok(Bson::Null),
                Some((_, doc)) => Ok(value_or_null(
                    eval_accum_arg(&doc, &spec.output).map_err(wrap_accum_err)?,
                )),
            },
            AccState::TopBottomN { spec, n, kept, .. } => {
                let values = kept
                    .iter()
                    .take(n)
                    .map(|(_, doc, _)| {
                        eval_accum_arg(doc, &spec.output)
                            .map_err(wrap_accum_err)
                            .map(value_or_null)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Bson::Array(values))
            }
            AccState::Percentile { pop, ps, vals, .. } => Ok(percentiles_answer(pop, &ps, &vals)),
            AccState::JsArgs { args } => scripted_answer(arg, key, &args),
        }
    }
}

/// The `n` of a selector accumulator: a positive integer, or the server's
/// refusal.
fn selection_size(op: &str, arg: &Bson) -> Result<i64, GroupError> {
    let wanted = if op.ends_with('N') && !op.starts_with("$top") && !op.starts_with("$bottom") {
        "'n' and 'input'"
    } else if op.starts_with("$top") || op.starts_with("$bottom") {
        "'n', 'sortBy' and 'output'"
    } else {
        "'n' and 'input'"
    };
    let spec = arg.as_document().ok_or_else(|| {
        (
            5787901_i32,
            format!("{op} requires an object with {wanted}"),
        )
    })?;
    spec.get("n")
        .and_then(as_i64)
        .filter(|n| *n > 0)
        .ok_or_else(|| (5787901_i32, format!("{op} requires a positive integer 'n'")))
}

/// A `$percentile` / `$median` accumulator's state, from its specification.
fn percentiles(op: &str, arg: &Bson) -> Result<AccState, GroupError> {
    use kryptondb_core::percentile::{parse_spec, PercentileOp};
    let pop = if op == "$median" {
        PercentileOp::Median
    } else {
        PercentileOp::Percentile
    };
    if arg.as_array().is_some() {
        return Err((
            40237_i32,
            format!("The {op} accumulator is a unary operator"),
        ));
    }
    let spec = parse_spec(pop, arg).map_err(|error| (error.code, error.message))?;
    Ok(AccState::Percentile {
        input: spec.input,
        pop,
        ps: spec.ps,
        vals: Vec::new(),
        bytes: 0,
    })
}

/// The answer of a selector: the values its operator asks for, in its own
/// order.
///
/// `$maxN` and `$minN` answer their extremes in the operator's order, `$firstN`
/// keeps the first n documents' values as they came, and `$lastN` keeps the
/// last n.
fn selection_answer(op: &str, vals: &mut Vec<Bson>, n: i64) -> Bson {
    let n = n.max(0) as usize;
    match op {
        "$maxN" | "$minN" => {
            vals.sort_by(kryptondb_core::document::cmp_values_total);
            if op == "$maxN" {
                vals.reverse();
            }
            vals.truncate(n);
        }
        "$lastN" => {
            let extra = vals.len().saturating_sub(n);
            vals.drain(..extra);
        }
        _ => vals.truncate(n),
    }
    Bson::Array(std::mem::take(vals))
}

/// The answer of a spread accumulator.
///
/// `single_document_window` says the caller is a window that holds exactly one
/// document: the server answers the *integer* zero there rather than the
/// double, for a documents window and a range window alike (measured on
/// 9.0.9), while a group's spread of one value answers the double.
fn spread_answer(op: &str, spread: &RunningSpread, single_document_window: bool) -> Bson {
    let sample = op == "$stdDevSamp";
    if single_document_window && spread.seen == 1 {
        return if sample { Bson::Null } else { Bson::Int32(0) };
    }
    let divisor = if sample { spread.seen - 1 } else { spread.seen };
    match spread.deviation(divisor) {
        Some(deviation) => Bson::Double(deviation),
        None => Bson::Null,
    }
}

/// The answers of a `$percentile` / `$median` accumulator.
fn percentiles_answer(
    pop: kryptondb_core::percentile::PercentileOp,
    ps: &[f64],
    vals: &[Bson],
) -> Bson {
    use kryptondb_core::percentile::{compute, median, PercentileOp};
    match pop {
        PercentileOp::Median => median(vals),
        PercentileOp::Percentile => Bson::Array(compute(vals, ps)),
    }
}

/// An `$accumulator`'s state: the whole script is checked once, when the
/// accumulator is built.
fn scripted(arg: &Bson) -> Result<AccState, GroupError> {
    let Some(spec) = arg.as_document() else {
        return Err((2_i32, "$accumulator requires an object".to_string()));
    };
    const KNOWN: [&str; 7] = [
        "init",
        "initArgs",
        "accumulate",
        "accumulateArgs",
        "merge",
        "finalize",
        "lang",
    ];
    for name in spec.keys() {
        if !KNOWN.contains(&name.as_str()) {
            return Err((
                4544706_i32,
                format!("$accumulator got an unexpected field: {name}"),
            ));
        }
    }
    match spec.get("lang") {
        Some(Bson::String(lang)) if lang == "js" => {}
        Some(Bson::String(_)) => {
            return Err((
                4544705_i32,
                "$accumulator only supports lang: 'js'".to_string(),
            ))
        }
        Some(_) => {
            return Err((
                4544704_i32,
                "$accumulator lang must be a string".to_string(),
            ))
        }
        None => {}
    }
    for (field, code, message) in [
        ("init", 4544707_i32, "init"),
        ("accumulate", 4544708_i32, "accumulate"),
        // `merge` is required by the server even though this fold is
        // single-threaded and never merges two partial states: a merge must
        // be associative, so the answer would be the same.
        ("merge", 4544709_i32, "merge"),
    ] {
        if spec.get_str(field).is_err() {
            return Err((
                code,
                format!("$accumulator missing required argument '{message}'"),
            ));
        }
    }
    if spec.get("accumulateArgs").is_none() {
        return Err((
            4544710_i32,
            "$accumulator missing required argument 'accumulateArgs'".to_string(),
        ));
    }
    Ok(AccState::JsArgs { args: Vec::new() })
}

/// An `$accumulator`'s answer: the script run over the arguments its
/// accumulateArgs collected, from the state its initArgs start it in.
fn scripted_answer(arg: &Bson, key: &Bson, args: &[Vec<Bson>]) -> Result<Bson, GroupError> {
    let Some(spec) = arg.as_document() else {
        return Err((2_i32, "$accumulator requires an object".to_string()));
    };
    // initArgs evaluates once per group, with the group key visible as `_id`.
    let init_args = match spec.get("initArgs") {
        Some(expr) => {
            let key_doc = doc! { "_id": key.clone() };
            match eval_agg_expr(&key_doc, expr).map_err(|e| (2_i32, e))? {
                Bson::Array(items) => items,
                other => {
                    return Err((
                        4544711_i32,
                        format!("$accumulator initArgs must evaluate to an array: {other:?}"),
                    ))
                }
            }
        }
        None => Vec::new(),
    };
    let script = kryptondb_core::js::Accumulator {
        init: spec.get_str("init").ok().unwrap_or_default().to_string(),
        accumulate: spec
            .get_str("accumulate")
            .ok()
            .unwrap_or_default()
            .to_string(),
        merge: None,
        finalize: spec.get_str("finalize").ok().map(|s| s.to_string()),
    };
    kryptondb_core::js::run_accumulator(&script, &init_args, args).map_err(|e| (139_i32, e))
}

/// Numeric view of an evaluated value; non-numerics (and the `$$REMOVE`
/// MinKey marker) are skipped by the statistical accumulators, like mongod
/// skipping missing fields.
fn numeric_of(v: &Bson) -> Option<f64> {
    match v {
        // The minimum key is the evaluator's mark for a field that is not
        // there, which is not a number an accumulator saw.
        Bson::MinKey => None,
        other => kryptondb_core::document::as_f64(other),
    }
}

/// A missing/`$$REMOVE` value surfaces to value-carrying accumulators as
/// null (pushing a missing field pushes null, like mongod).
fn value_or_null(v: Bson) -> Bson {
    match v {
        Bson::MinKey => Bson::Null,
        other => other,
    }
}

/// Apply one accumulator over a bucket: the same fold the streaming path and
/// a window perform, over the documents a bucket holds. `bucket` may be empty
/// (the constant-_id row of an empty input).
///
/// An expression failure inside an accumulator becomes the server's `$group`
/// failure code rather than a bare string.
fn accumulate(op: &str, arg: &Bson, bucket: &[Document], key: &Bson) -> Result<Bson, GroupError> {
    let mut state = AccState::new(op, arg)?;
    for doc in bucket {
        state.take(op, arg, doc)?;
    }
    state.finalize(op, arg, key)
}

/// An expression failure inside an accumulator, as the `$group` failure the
/// server would give it: the expression's own code when it has one, and the
/// group's 168 otherwise.
fn wrap_accum_err(message: String) -> GroupError {
    let code = expression_error_code(&message).map_or(168, |(code, _)| code);
    (code, message)
}

/// The plain message a window stage carries for a `$group` failure.
fn group_message(error: GroupError) -> String {
    error.1
}

/// One windowed value.
///
/// The accumulators that only need the window's values are the same fold a
/// `$group` uses, over the slice the window covers, so the two stages cannot
/// disagree about an accumulator. The operators that need the whole partition
/// (`$shift`, `$locf`) or that only exist here (`$covariancePop`,
/// `$covarianceSamp`, `$derivative`, `$integral`) are handled in this
/// function, and `$mergeObjects` and `$setUnion` keep the refusal a window
/// gives them, which differs from the one a group gives the same argument.
fn window_accumulate(
    op: &str,
    oparg: &Bson,
    slice: &[Document],
    i: usize,
    lo: usize,
    hi: usize,
    rows: &[Document],
    bounded: bool,
    axis: &[Option<f64>],
) -> Result<Bson, String> {
    match op {
        "$sum" | "$avg" | "$count" | "$min" | "$max" | "$first" | "$last" | "$push"
        | "$addToSet" | "$median" | "$percentile" | "$firstN" | "$lastN" | "$minN" | "$maxN" => {
            let mut state = AccState::new(op, oparg).map_err(group_message)?;
            for doc in slice {
                state.take(op, oparg, doc).map_err(group_message)?;
            }
            state
                .finalize(op, oparg, &Bson::Null)
                .map_err(group_message)
        }
        "$stdDevPop" | "$stdDevSamp" => {
            let mut spread = RunningSpread::default();
            for doc in slice {
                if let Some(number) = numeric_of(&eval_agg_expr(doc, oparg)?) {
                    spread.add(number);
                }
            }
            Ok(spread_answer(op, &spread, bounded))
        }
        "$mergeObjects" => {
            // A window's merge reads documents only: an array of documents is
            // not merged the way a group's would be, and the refusal names the
            // value it could not take.
            let mut merged = Document::new();
            for doc in slice {
                match eval_agg_expr(doc, oparg)? {
                    Bson::Document(source) => {
                        for (name, value) in source {
                            merged.insert(name, value);
                        }
                    }
                    Bson::Null => {}
                    other => {
                        return Err(format!(
                            "$mergeObjects requires object inputs, but input {} is of type {}",
                            bson_repr(&other),
                            window_type_word(&other)
                        ))
                    }
                }
            }
            Ok(Bson::Document(merged))
        }
        "$shift" => {
            let Some(spec) = oparg.as_document() else {
                return Err("$shift requires {output, by, default?}".into());
            };
            let by = spec
                .get("by")
                .and_then(kryptondb_core::document::as_i64_exact)
                .ok_or_else(|| "$shift requires an integer 'by'".to_string())?;
            let target = i as i64 + by;
            if target < 0 || target as usize >= rows.len() {
                return match spec.get("default") {
                    Some(default) => eval_agg_expr(&rows[i.min(rows.len() - 1)], default),
                    None => Ok(Bson::Null),
                };
            }
            match spec.get("output") {
                Some(expression) => eval_agg_expr(&rows[target as usize], expression),
                None => Err("$shift requires an 'output'".into()),
            }
        }
        "$locf" => {
            // The last value seen before this row, which is the first
            // non-null one walking back from it.
            for j in (0..=i.min(rows.len().saturating_sub(1))).rev() {
                let value = eval_agg_expr(&rows[j], oparg)?;
                if !matches!(value, Bson::Null) && value != Bson::MinKey {
                    return Ok(value);
                }
            }
            Ok(Bson::Null)
        }
        "$covariancePop" | "$covarianceSamp" => {
            // The input is one expression that evaluates to a two-element
            // numeric array per document; a document that does not evaluate to
            // such an array is not a pair and is skipped.
            let mut covariance = RunningCovariance::default();
            for doc in slice {
                let value = eval_agg_expr(doc, oparg)?;
                let Bson::Array(pair) = &value else {
                    continue;
                };
                if pair.len() == 2 && pair.iter().all(is_numeric_bson) {
                    covariance.add(pair);
                }
            }
            Ok(covariance.value(op == "$covarianceSamp"))
        }
        "$derivative" | "$integral" => {
            // The argument is `{input: <expr>, unit?}`: the VALUE is its
            // `input`, and evaluating the specification document itself (as
            // this did) yields a document, so every row answered null.
            let Some(spec) = oparg.as_document() else {
                return Err(format!("{op} requires an object argument"));
            };
            let Some(input) = spec.get("input") else {
                return Err(format!("{op} requires an input"));
            };
            if slice.is_empty() {
                return Ok(Bson::Null);
            }
            let numbers: Vec<f64> = slice
                .iter()
                .map(|doc| eval_agg_expr(doc, input).ok().and_then(|v| as_f64(&v)))
                .collect::<Option<Vec<_>>>()
                .unwrap_or_default();
            if numbers.len() != slice.len() || numbers.is_empty() {
                return Ok(Bson::Null);
            }
            // How far apart two rows are along the sortBy axis, in the
            // operator's `unit`: milliseconds for a Date axis divided by the
            // unit, the value's own spacing for a number, and one per row
            // when the axis cannot say.
            let unit_millis = spec
                .get("unit")
                .and_then(|u| u.as_str())
                .and_then(time_unit_millis);
            let step = |from: usize, to: usize| -> f64 { axis_step(axis, from, to, unit_millis) };
            if op == "$integral" {
                let mut total = 0.0;
                for k in 0..numbers.len().saturating_sub(1) {
                    total += (numbers[k] + numbers[k + 1]) / 2.0 * step(lo + k, lo + k + 1);
                }
                return Ok(Bson::Double(total));
            }
            if hi <= lo {
                // A one-row window has no change to measure.
                return Ok(Bson::Null);
            }
            let distance = step(hi - 1, hi);
            if distance == 0.0 {
                return Ok(Bson::Null);
            }
            Ok(Bson::Double(
                (numbers[numbers.len() - 1] - numbers[0]) / distance,
            ))
        }
        other => Err(format!("unsupported $setWindowFields operator {other}")),
    }
}

/// The distance between two rows along the sortBy axis, in the operator's
/// unit: a Date axis is millis, divided by the unit's own length when one is
/// named; anything the axis cannot say counts as one row.
fn axis_step(axis: &[Option<f64>], from: usize, to: usize, unit_millis: Option<f64>) -> f64 {
    match (
        axis.get(from).copied().flatten(),
        axis.get(to).copied().flatten(),
    ) {
        (Some(a), Some(b)) => {
            let delta = (b - a).abs();
            match unit_millis {
                Some(millis) if millis > 0.0 => delta / millis,
                _ => delta,
            }
        }
        _ => 1.0,
    }
}

/// Is the value a number?
fn is_numeric_bson(v: &Bson) -> bool {
    matches!(
        v,
        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
    )
}

/// One sort field's key for a doc: the extreme (least ascending, greatest
/// descending) of every value the path resolves to.
fn extreme_for_sort(doc: &Document, field: &str, descending: bool) -> Bson {
    sort_candidates(doc, field)
        .into_iter()
        .reduce(|best, candidate| {
            let candidate_wins =
                kryptondb_core::document::cmp_values_total(&candidate, &best).is_gt();
            if candidate_wins == descending {
                candidate
            } else {
                best
            }
        })
        .unwrap_or(Bson::Null)
}

/// Every value a sort field resolves to, with arrays expanded per element: an
/// array contributes its elements, an empty array contributes a null, and a
/// path that resolves to nothing contributes nothing.
fn sort_candidates(doc: &Document, field: &str) -> Vec<Bson> {
    let mut candidates = Vec::new();
    for value in kryptondb_core::document::get_path_values(doc, field) {
        match value {
            Bson::Array(items) if items.is_empty() => candidates.push(Bson::Null),
            Bson::Array(items) => candidates.extend(items.iter().cloned()),
            other => candidates.push(other.clone()),
        }
    }
    candidates
}
