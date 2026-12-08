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
/// 8.3.9): the offending value is named in mongod's own rendering -- a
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

/// The metadata/introspection stage names, which are only ever valid as the
/// FIRST stage (probed 8.3.9: anything else is 40602).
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

/// mongod's refusal for a stage that may only lead a pipeline.
fn not_first_stage_error(name: &str) -> Document {
    stage_error(
        40602,
        "Location40602",
        format!("{name} is only valid as the first stage in a pipeline"),
    )
}

/// mongod applies the REST of the pipeline to an introspection stage's output
/// (probed 8.3.9: `[{$indexStats:{}}, {$project:{name:1}}]` projects).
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
/// produce (probed 8.3.9). The `$sort` stage carries the planner's prefix;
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
    for (op, arg) in found {
        if arg.as_array().is_some() {
            return Err(stage_error(
                40237,
                "Location40237",
                format!("The {} accumulator is a unary operator", op.name()),
            ));
        }
        kryptondb_core::percentile::parse_spec(op, &arg)
            .map_err(|e| stage_error(e.code, &percentile_code_name(e.code), e.message))?;
    }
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

/// The window operators mongod knows (probed on mongod 8.3.9 and mongod 9.0.8,
/// 2026-12-08): every one of them is accepted in a `$setWindowFields`
/// output, and anything else is refused with the code 9 ("Unrecognized
/// window function, $X").
const WINDOW_OPERATORS: &[&str] = &[
    "$addToSet",
    "$avg",
    "$bottom",
    "$bottomN",
    "$count",
    "$covariancePop",
    "$covarianceSamp",
    "$denseRank",
    "$derivative",
    "$documentNumber",
    "$expMovingAvg",
    "$first",
    "$integral",
    "$last",
    "$linearFill",
    "$locf",
    "$max",
    "$mergeObjects",
    "$min",
    "$minMaxScaler",
    "$push",
    "$rank",
    "$setUnion",
    "$shift",
    "$sum",
    "$top",
    "$topN",
];

/// mongod validates every stage's specification before the pipeline runs
/// (probed 8.3.9): a malformed stage is a loud error carrying mongod's own
/// code and message, never a silently skipped stage.
/// mongod's answer for the near family inside an aggregation (probed 8.3.9,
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

fn validate_pipeline_stages(pipeline: &[Document]) -> Result<(), Document> {
    // mongod's plan-level metadata rules (probed 8.3.9): a `$text` match is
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
        // the text query too (probed 8.3.9: 40218, bare message).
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
            }
            "$set" | "$addFields" => {
                if spec.as_document().is_none() {
                    return Err(stage_error(
                        40272,
                        "Location40272",
                        format!(
                            "{name} specification stage must be an object, got {}",
                            bson_type_name(spec)
                        ),
                    ));
                }
                validate_percentile_specs(spec)?;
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
                // mongod refuses an operator it does not know while it
                // PARSES the stage (probed on mongod 8.3.9 and mongod
                // 9.0.8): the code 9, "Unrecognized window function, $X".
                let Some(output) = spec
                    .as_document()
                    .and_then(|d| d.get("output"))
                    .and_then(|v| v.as_document())
                else {
                    return Ok(());
                };
                for (_field, fspec) in output {
                    let Some(fdoc) = fspec.as_document() else {
                        continue;
                    };
                    let Some((op, _)) = fdoc.iter().next() else {
                        continue;
                    };
                    if !WINDOW_OPERATORS.contains(&op.as_str()) {
                        return Err(stage_error(
                            9,
                            "FailedToParse",
                            format!("Unrecognized window function, {op}"),
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    // mongod's optimizer folds every expression that reads nothing from the
    // document, and a failure in such an expression fails the command before
    // the pipeline reads a document -- even when the collection is empty
    // (probed 8.3.9 and 9.0.8).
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

/// `$sort`'s key specification (probed 8.3.9): an object with at least one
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
                // The sort metas mongod knows (probed 8.3.9): anything else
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

/// `$limit` / `$skip`: a non-negative 64-bit integer (probed 8.3.9).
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

/// `$unwind`'s specification: "$path" or {path, ...} (probed 8.3.9).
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

/// The counters mongod reports are plain numbers (probed 8.3.9 and
/// 9.0.8: an Int64), not the three-field document of an unsigned counter.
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
            // mongod's own refusals, in its own order (probed 8.3.9 and
            // 9.0.8): the stage's FIELDS are checked first -- only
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
            // mongod's spec must be an empty object (probed 8.3.9 and
            // 9.0.8), and the refusal comes before the namespace.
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
                // lists them in "idxIdent" (probed 8.3.9 and 9.0.8).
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
            // The stage takes no field at all (probed 8.3.9 and 9.0.8), and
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
            // CLUSTER -- on a standalone, of the server (probed 8.3.9 and
            // 9.0.8: one document per collection of every database).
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
            // with the code 40415 and the field's own path (probed 9.0.8).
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
            // fields after it (probed 8.3.9 and 9.0.8).
            if db != "admin" || !coll.is_empty() {
                return Some(stage_error(
                    73,
                    "InvalidNamespace",
                    "$currentOp must be run against the 'admin' database with {aggregate: 1}"
                        .into(),
                ));
            }
            // The fields mongod knows (probed 8.3.9 and 9.0.8): allUsers,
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
            // in mongod's shape (probed on mongod 8.3.9 and mongod 9.0.8,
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
                        // 8.3.9 and 9.0.8): op "none", an empty namespace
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
    // `hint` is validated like mongod: an unknown index is a BadValue.
    if !coll.is_empty() {
        if let Err(reply) = crate::commands::crud::validate_hint(engine, &db, &coll, body) {
            return reply;
        }
    }
    // mongod parses the whole pipeline before it runs any stage: a
    // malformed pipeline or stage is a loud error, never a silently
    // dropped stage (probed 8.3.9: a non-array pipeline and a non-object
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
            // mongod's IDL requires the field (probed 8.3.9: 40414).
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
    // `$documents` must lead the pipeline (probed 8.3.9: 40602), and on a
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
    // (probed 8.3.9, code 5626500), wherever the `$match` sits -- at the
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
    let collation = match super::crud::parse_collation(body) {
        Ok(c) => c,
        Err(reply) => return reply,
    };
    // An introspection stage produces its own output and reads no collection,
    // but mongod applies the REST of the pipeline to it (probed 8.3.9). A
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
                let n = match engine.count_matching_in(
                    &db,
                    &coll,
                    filter.as_ref(),
                    skip_n,
                    limit_n,
                    snapshot.as_deref(),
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

    // Full pipeline execution via the shared executor (sub-pipelines from
    // $lookup/$unionWith/$facet/$graphLookup call the same function).
    let mut docs = match run_pipeline(
        engine,
        &db,
        &coll,
        &pipeline,
        None,
        collation.as_deref(),
        snapshot.as_deref(),
    ) {
        Ok(d) => d,
        Err(reply) => return reply,
    };
    // Large results page through a stored cursor via getMore, like find,
    // an unbounded firstBatch would break drivers and memory bounds.
    let batch_size = get_batch_size(body);
    if docs.len() > batch_size {
        let rest = docs.split_off(batch_size);
        let id = store.store_in(&ns, rest);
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
    // Sub-pipelines ($lookup/$unionWith/$facet/$graphLookup and views) run
    // through here too: validate every stage's spec before anything runs,
    // exactly like the top-level aggregate command does.
    validate_pipeline_stages(pipeline)?;
    // The namespace the aggregate runs against, for the executor-shaped error
    // messages (probed 8.3.9 and 9.0.8: a database-level pipeline reports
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
                    Some(v) => super::views::view_read_collation(&v, &owned)?,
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
                        // never did. Probed 8.3.9 — mongod raises the query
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
                                let records = c.matching_records(Some(f), None, collation, &extras);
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
                                let records = c.matching_records(mf, None, collation, &extras);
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
                            // shape mongod reports it in (probed 8.3.9 and
                            // 9.0.8: the executor's).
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
                            match engine.find_sorted_page_arcs_in(
                                db, coll, mf, sort, skip, limit, snapshot, collation,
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
                            match match_head(engine, db, coll, pipeline, snapshot, collation, &ns) {
                                Ok(Some((d, consumed))) => {
                                    skip_head = consumed;
                                    d
                                }
                                Ok(None) => {
                                    match engine.find_all_documents_in(db, coll, None, snapshot) {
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
    let mut seen_input_stage = false;
    for stage in pipeline.iter().skip(skip_head) {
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
                        // 8.3.9 and 9.0.8: a "$match" "$expr" is bare).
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
                        docs.retain(|d| kryptondb_core::document::matches_collated(d, m, coll_ref));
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
                        docs.retain(|d| {
                            kryptondb_core::collection::filter_matches_extras(d, m, None, extras)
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
                    // with it (probed 8.3.9 and 9.0.8: the executor's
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
                // (probed 8.3.9): the collection, then a missing `near`,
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
                // The index the stage rides.
                let index_type = match engine.geo_index_for(db, coll, snapshot, &key) {
                    Ok(Some(t)) => t,
                    Ok(None) => {
                        return Err(stage_error(
                            291,
                            "NoQueryExecutionPlans",
                            "unable to find index for $geoNear query".to_string(),
                        ));
                    }
                    Err(e) => return Err(map_engine_error(e)),
                };
                // `spherical` is mongod's truthiness, not a boolean: only
                // `false`, a zero and `null` measure on the plane (probed
                // 8.3.9) -- every other value measures on the sphere.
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
                // The operand and the index go together (probed 8.3.9): a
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
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "unable to find index for $geoNear query",
                        "code": 291_i32,
                        "codeName": "NoQueryExecutionPlans",
                    });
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
                    // (probed 8.3.9): a planar `2d` index measures in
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
                            // the last digits agree (probed 8.3.9: the bare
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
                    // meta descending (probed 8.3.9). The distances already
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
                // mongod's $count answers an Int32 (probed 8.3.9).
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
                let mut out = Vec::new();
                for mut d in docs {
                    match d.remove(&field) {
                        Some(Bson::Array(arr)) if !arr.is_empty() => {
                            for (i, v) in arr.into_iter().enumerate() {
                                let mut nd = d.clone();
                                nd.insert(field.clone(), v);
                                if let Some(idxf) = &index_field {
                                    nd.insert(idxf.clone(), Bson::Int64(i as i64));
                                }
                                out.push(nd);
                            }
                        }
                        Some(Bson::Array(_)) => {
                            // Empty array: dropped unless preserved (and an
                            // included index field reads null).
                            if preserve {
                                if let Some(idxf) = &index_field {
                                    d.insert(idxf.clone(), Bson::Null);
                                }
                                out.push(d);
                            }
                        }
                        Some(Bson::Null) | None => {
                            // Missing and null unwind only when preserved.
                            if preserve {
                                if let Some(idxf) = &index_field {
                                    d.insert(idxf.clone(), Bson::Null);
                                }
                                out.push(d);
                            }
                        }
                        Some(v) => {
                            // A non-array value behaves like a one-element
                            // array: mongod keeps the document with the
                            // field unchanged (probed 8.3.9).
                            if let Some(idxf) = &index_field {
                                d.insert(idxf.clone(), Bson::Int64(0));
                            }
                            d.insert(field.clone(), v);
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
                                    nd.remove(k); // $$REMOVE
                                }
                                Ok(v) => {
                                    nd.insert(k.clone(), v);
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
                docs = lookup_stage(engine, db, docs, l, collation, snapshot, &ns)?;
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
                // mongod's `$sample` validation (document_source_sample.cpp,
                // probed 8.3.9): the spec must be an object, must carry a
                // numeric `size`, may not carry anything else, and the size
                // must be positive.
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
                // random order (probed 8.3.9). The seed is fresh per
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
                docs = set_window_fields_stage(docs, s)?;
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
                // Plan hint: validated against the collection's indexes, then
                // a no-op, a single-node in-memory engine has no planner
                // knobs for it to turn beyond validation.
                let ok = match spec {
                    Bson::String(name) => engine
                        .list_indexes(db, coll)
                        .iter()
                        .any(|i| &i.name == name),
                    Bson::Document(key) => engine
                        .list_indexes(db, coll)
                        .iter()
                        .any(|i| crate::commands::crud::index_key_matches(&i.key, key)),
                    _ => false,
                };
                if !ok {
                    return Err(doc! {
                        "ok": 0.0,
                        "errmsg": "hint provided does not correspond to an existing index",
                        "code": 2_i32,
                        "codeName": "BadValue",
                    });
                }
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
                    "errmsg": format!("{} is not allowed inside a {}", k, stage),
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
    // The expression error codes mongod answers with (probed 8.3.9 and
    // 9.0.8, 2026-12-07).
    if message.starts_with("Unknown expression ") {
        return Some((31325, "Location31325"));
    }
    if message.starts_with("Unsupported $meta field: ") {
        return Some((17308, "Location17308"));
    }
    if message == "query requires $search root document id metadata, but it is not available" {
        return Some((40218, "Location40218"));
    }
    if message.starts_with("Currently, the only supported algorithms for $hash are ") {
        return Some((10754002, "Location10754002"));
    }
    // The trim family's 4096-byte limit (probed 8.3.9 and 9.0.8): the
    // message is the executor's, so the code comes with it.
    for name in ["$trim", "$ltrim", "$rtrim"] {
        if message.starts_with(&format!(
            "{name} requires 'chars' to be not greater than 4096 bytes, got "
        )) {
            return Some((12066800, "Location12066800"));
        }
    }
    let m = message;
    // `$function`'s spec validation (probed 8.3.9, expression_function.cpp's
    // parse order).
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
    // The stage memory limits (probed 8.3.9 / mongod source).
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
    // The rounding family reports its own location codes (probed 8.3.9);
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
    // location code (probed 8.3.9: 16611), `$divide`/`$multiply`/`$add`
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
    // The percentile family's own codes (probed 8.3.9). The pipeline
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
    // The operators' own failure wording and code (probed 8.3.9 and
    // 9.0.8, 2026-12-08): every message mongod uses for an operator's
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
        // them (measured on mongod 8.3.9 and 9.0.8).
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
    // The "$currentDate" expression's argument (probed 8.3.9 and 9.0.8).
    // A window output field that is not a document (probed 8.3.9 and
    // 9.0.8: the code 9, "The field 'o' must be an object").
    if m.starts_with("The field '") && m.ends_with("' must be an object") {
        return Some((9, "FailedToParse"));
    }
    // The "$dateFromString" argument (probed 8.3.9 and 9.0.8: the code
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
    // The text score exists only in a text query (probed 8.3.9: 40218).
    if m == "query requires text score metadata, but it is not available" {
        return Some((40218, "Location40218"));
    }
    // Runtime arithmetic/conversion failures, probed on mongod 8.3.9: a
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
    // The $hash/$hexHash argument checks (probed 8.3.9 and 9.0.8): both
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
/// inside a group is the executor's (probed 8.3.9 and 9.0.8).
/// mongod's `$group` path words an expression failure its OWN way, with
/// its own codes (probed on mongod 8.3.9 and mongod 9.0.8, 2026-12-08):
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
    // bare and carry their own code (probed 8.3.9 and 9.0.8). Only an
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
/// `scripts/perf-campaign/results/2026-12-06/expression-errors.md`):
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
            // not a missing field (probed 8.3.9 and 9.0.8), so the question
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
                // (probed 8.3.9: a constant replacement reports "Input
                // document: {}", a doc-derived one the real document).
                let empty = Document::new();
                let input = if eval_agg_expr(&empty, new_root).ok() == Some(other.clone()) {
                    Bson::Document(empty)
                } else {
                    Bson::Document(d.clone())
                };
                return Err(doc! {
                    "ok": 0.0,
                    // mongod's wording (probed 8.3.9, code 40228).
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
/// join key (probed 8.3.9 — a local `undefined` matches a foreign `null`, a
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
/// mongod's rules, probed against 8.3.9 (see
/// `scripts/perf-campaign/results/2026-12-03/introspection-and-null-missing-probe.md`):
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

/// $lookup: equality form (localField/foreignField), pipeline form (let +
/// sub-pipeline), or both (equality pre-filter, then the sub-pipeline).
fn lookup_stage(
    engine: &Engine,
    db: &str,
    docs: Vec<Document>,
    spec: &Document,
    collation: Option<&MongodCollator>,
    snapshot: Option<&kryptondb_core::DatabaseState>,
    ns: &str,
) -> Result<Vec<Document>, Document> {
    let Some(Bson::String(from)) = spec.get("from") else {
        return Err(doc! {
            "ok": 0.0,
            "errmsg": "$lookup requires a 'from' field",
            "code": 4572_i32,
            "codeName": "Location4572",
        });
    };
    let from = from.as_str();
    let Some(Bson::String(as_field)) = spec.get("as") else {
        return Err(doc! {
            "ok": 0.0,
            "errmsg": "$lookup requires an 'as' field",
            "code": 4573_i32,
            "codeName": "Location4573",
        });
    };
    let as_field = as_field.as_str();
    let local_field = spec.get_str("localField").ok();
    let foreign_field = spec.get_str("foreignField").ok();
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
    if local_field.is_none() && foreign_field.is_some()
        || local_field.is_some() && foreign_field.is_none()
    {
        return Err(doc! {
            "ok": 0.0,
            "errmsg": "$lookup requires both 'localField' and 'foreignField', or neither",
            "code": 4574_i32,
            "codeName": "Location4574",
        });
    }

    // Read the foreign collection once. A view `from` resolves through its
    // chain under the operation's collation (167 on a mismatch).
    let foreign_docs = run_pipeline(engine, db, from, &[], None, collation, snapshot)?;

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
            // is bound to MISSING, not to null (probed 8.3.9).
            //
            // A `let` expression that ERRORS is not swallowed: mongod fails
            // the command with the executor's message and the error's own
            // code (probed 8.3.9 and 9.0.8: an add with a string is 14,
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
                                // silent null binding (probed 8.3.9 and
                                // 9.0.8).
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
            joined = if joined.is_empty() && local_field.is_none() {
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
            // mongod's $out/$merge wording (probed 8.3.9): $out is code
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
    engine.drop_collection(db, coll);
    engine
        .insert_documents(db, coll, docs)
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
                    "code": 40066_i32,
                    "codeName": "Location40066",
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
        row.insert("count", Bson::Int64(w.len() as i64));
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
                let (op, arg) = acc_doc
                    .iter()
                    .next()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .unwrap();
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
        }
        out.push(row);
    }
    if let Some(dk) = default_key {
        if !default_bucket.is_empty() {
            let mut row = Document::new();
            row.insert("_id", dk.clone());
            row.insert("count", Bson::Int64(default_bucket.len() as i64));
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
    // 8.3.9 and 9.0.8: the buckets are [min, max) and the last one is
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
        // mongod's bucket count is an Int32 (probed 8.3.9 and 9.0.8).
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
/// `WindowFunctionAvg` (window_function_avg.h): an AccumulatorSum plus a
/// count of the numeric inputs. Empty evaluates to null, which is what
/// makes the covariance's first pair contribute nothing.
#[derive(Default)]
struct WfAvg {
    sum: kryptondb_core::mongo_sum::MongoSum,
    n: i64,
}

impl WfAvg {
    fn add(&mut self, v: &Bson) {
        if self.sum.add(v) {
            self.n += 1;
        }
    }

    fn get(&self) -> Bson {
        if self.n == 0 {
            return Bson::Null;
        }
        match self.sum.get_value() {
            Bson::Int32(i) => Bson::Double(i as f64 / self.n as f64),
            Bson::Int64(i) => Bson::Double(i as f64 / self.n as f64),
            Bson::Double(f) if f.is_nan() || f.is_infinite() => Bson::Double(f),
            Bson::Double(f) => Bson::Double(f / self.n as f64),
            Bson::Decimal128(raw) => {
                let view = kryptondb_core::dec128::decode(&raw);
                if view.nan || view.inf {
                    return Bson::Decimal128(raw);
                }
                let q = kryptondb_core::dec128::dec_div(
                    &view,
                    &kryptondb_core::dec128::view_of_int(self.n),
                );
                kryptondb_core::dec128::encode(&q)
                    .map(Bson::Decimal128)
                    .unwrap_or(Bson::Null)
            }
            other => other,
        }
    }
}

/// `convertNonFiniteInputValue`: NaN beats Infinity, opposite infinities
/// make NaN, and a decimal input keeps the result decimal.
fn nonfinite_kind(v: &Bson) -> Option<Option<bool>> {
    match v {
        Bson::Double(f) if f.is_nan() => Some(None),
        Bson::Double(f) if f.is_infinite() => Some(Some(f.is_sign_positive())),
        Bson::Decimal128(raw) => {
            let view = kryptondb_core::dec128::decode(raw);
            if view.nan {
                Some(None)
            } else if view.inf {
                Some(Some(!view.neg))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn convert_nonfinite_input(
    pair: &[Bson],
    nx: Option<Option<bool>>,
    ny: Option<Option<bool>>,
) -> Bson {
    let is_decimal =
        matches!(pair[0], Bson::Decimal128(_)) || matches!(pair[1], Bson::Decimal128(_));
    let mut pos = 0i32;
    let mut neg = 0i32;
    let mut nan = 0i32;
    for k in [nx, ny] {
        match k {
            Some(None) => nan += 1,
            Some(Some(true)) => pos += 1,
            Some(Some(false)) => neg += 1,
            None => {}
        }
    }
    let nan_result = nan > 0 || pos * neg > 0;
    match (is_decimal, nan_result) {
        (true, true) => Bson::Decimal128(
            kryptondb_core::dec128::encode(&kryptondb_core::dec128::Dec128 {
                neg: false,
                nan: true,
                inf: false,
                coeff: 0,
                exp: 0,
            })
            .unwrap(),
        ),
        (false, true) => Bson::Double(f64::NAN),
        (true, false) => Bson::Decimal128(
            kryptondb_core::dec128::encode(&kryptondb_core::dec128::Dec128 {
                neg: !(pos > 0),
                nan: false,
                inf: true,
                coeff: 0,
                exp: 0,
            })
            .unwrap(),
        ),
        (false, false) => Bson::Double(if pos > 0 {
            f64::INFINITY
        } else {
            f64::NEG_INFINITY
        }),
    }
}

/// mongod's numeric $subtract for the covariance's deltas: null poisons,
/// a decimal operand promotes, everything else is f64.
fn num_sub(a: &Bson, b: &Bson) -> Bson {
    if matches!(a, Bson::Null) || matches!(b, Bson::Null) {
        return Bson::Null;
    }
    if let (Bson::Decimal128(x), Bson::Decimal128(y)) = (a, b) {
        let d = kryptondb_core::dec128::dec_sub(
            &kryptondb_core::dec128::decode(x),
            &kryptondb_core::dec128::decode(y),
        );
        return kryptondb_core::dec128::encode(&d)
            .map(Bson::Decimal128)
            .unwrap_or(Bson::Null);
    }
    if let Bson::Decimal128(x) = a {
        let f = kryptondb_core::document::as_f64(b).unwrap_or(0.0);
        let d = kryptondb_core::dec128::dec_sub(
            &kryptondb_core::dec128::decode(x),
            &kryptondb_core::dec128::view_of_double(f),
        );
        return kryptondb_core::dec128::encode(&d)
            .map(Bson::Decimal128)
            .unwrap_or(Bson::Null);
    }
    if let Bson::Decimal128(y) = b {
        let f = kryptondb_core::document::as_f64(a).unwrap_or(0.0);
        let d = kryptondb_core::dec128::dec_sub(
            &kryptondb_core::dec128::view_of_double(f),
            &kryptondb_core::dec128::decode(y),
        );
        return kryptondb_core::dec128::encode(&d)
            .map(Bson::Decimal128)
            .unwrap_or(Bson::Null);
    }
    Bson::Double(
        kryptondb_core::document::as_f64(a).unwrap_or(0.0)
            - kryptondb_core::document::as_f64(b).unwrap_or(0.0),
    )
}

/// mongod's numeric $multiply for the covariance's co-moments.
fn num_mul(a: &Bson, b: &Bson) -> Bson {
    if matches!(a, Bson::Null) || matches!(b, Bson::Null) {
        return Bson::Null;
    }
    if let (Bson::Decimal128(x), Bson::Decimal128(y)) = (a, b) {
        let d = kryptondb_core::dec128::dec_mul(
            &kryptondb_core::dec128::decode(x),
            &kryptondb_core::dec128::decode(y),
        );
        return kryptondb_core::dec128::encode(&d)
            .map(Bson::Decimal128)
            .unwrap_or(Bson::Null);
    }
    if let Bson::Decimal128(x) = a {
        let f = kryptondb_core::document::as_f64(b).unwrap_or(0.0);
        let d = kryptondb_core::dec128::dec_mul(
            &kryptondb_core::dec128::decode(x),
            &kryptondb_core::dec128::view_of_double(f),
        );
        return kryptondb_core::dec128::encode(&d)
            .map(Bson::Decimal128)
            .unwrap_or(Bson::Null);
    }
    if let Bson::Decimal128(y) = b {
        let f = kryptondb_core::document::as_f64(a).unwrap_or(0.0);
        let d = kryptondb_core::dec128::dec_mul(
            &kryptondb_core::dec128::view_of_double(f),
            &kryptondb_core::dec128::decode(y),
        );
        return kryptondb_core::dec128::encode(&d)
            .map(Bson::Decimal128)
            .unwrap_or(Bson::Null);
    }
    Bson::Double(
        kryptondb_core::document::as_f64(a).unwrap_or(0.0)
            * kryptondb_core::document::as_f64(b).unwrap_or(0.0),
    )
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
) -> Result<Vec<Document>, Document> {
    let stage_err = |e: String| -> Document {
        // A JS failure, or one of mongod's distinctive messages (the stage
        // memory limits), carries its own code; anything else is the
        // window-stage location code.
        if kryptondb_core::js::is_js_error(&e) {
            return window_err(139, "JSInterpreterFailure", e);
        }
        if let Some((code, name)) = expression_error_code(&e) {
            return window_err(code, name, e);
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
                // mongod's own words (probed 8.3.9 and 9.0.8): the code 9,
                // "The field 'o' must be an object".
                return Err(stage_err(format!(
                    "The field '{}' must be an object",
                    field
                )));
            };
            let Some((op, oparg)) = fdoc.iter().next() else {
                continue;
            };
            let window = parse_window(fdoc.get("window")).map_err(|(c, e)| {
                doc! {
                    "ok": 0.0, "errmsg": e, "code": c, "codeName": format!("Location{}", c),
                }
            })?;
            let values = match compute_special_window(
                &rows,
                &axis,
                op,
                oparg,
                &window,
                sort,
                fdoc.contains_key("window"),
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
) -> Option<Result<Vec<Bson>, Document>> {
    match op {
        "$expMovingAvg" => Some(ema_window(rows, oparg, has_window)),
        "$linearFill" => Some(linear_fill_window(rows, axis, oparg, sort, has_window)),
        "$minMaxScaler" => Some(min_max_scaler_window(rows, axis, oparg, window, has_window)),
        "$setUnion" => Some(set_union_window(rows, axis, oparg, window)),
        "$top" | "$topN" | "$bottom" | "$bottomN" => {
            Some(top_bottom_window(rows, axis, oparg, window, op))
        }
        _ => None,
    }
}

/// `$top`, `$topN`, `$bottom` and `$bottomN`: the value of the FIRST
/// (or the LAST) row of the window in the operator's OWN sort order.
///
/// mongod's rules (probed on mongod 8.3.9 and mongod 9.0.8, 2026-12-08):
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

fn set_union_window(
    rows: &[Document],
    axis: &[Option<f64>],
    oparg: &Bson,
    window: &WindowKind,
) -> Result<Vec<Bson>, Document> {
    let mut out = Vec::with_capacity(rows.len());
    for i in 0..rows.len() {
        let span = window_span(window, axis, i, rows.len());
        let mut union: Vec<Bson> = Vec::new();
        if let Some((lo, hi)) = span {
            for (j, d) in rows.iter().enumerate().take(hi + 1).skip(lo) {
                let v = eval_agg_expr(d, oparg).unwrap_or(Bson::Null);
                match v {
                    Bson::Null | Bson::MinKey => {}
                    Bson::Array(items) => {
                        for item in items {
                            if !union
                                .iter()
                                .any(|e| kryptondb_core::document::bson_equal(e, &item))
                            {
                                union.push(item);
                            }
                        }
                    }
                    other => {
                        return Err(window_err(
                            14,
                            "TypeMismatch",
                            format!(
                                "$setUnion requires array inputs, but input {j} is of type {}",
                                window_type_word(&other)
                            ),
                        ))
                    }
                }
            }
        }
        out.push(Bson::Array(union));
    }
    Ok(out)
}

/// Compute one output field's value for every row.
fn compute_window_field(
    rows: &[Document],
    axis: &[Option<f64>],
    op: &str,
    oparg: &Bson,
    window: WindowKind,
    sort: Option<&Document>,
) -> Result<Vec<Bson>, String> {
    let n = rows.len();
    let mut out = Vec::with_capacity(n);
    // Positional operators ignore windows.
    match op {
        "$documentNumber" => {
            for i in 1..=n {
                out.push(Bson::Int64(i as i64));
            }
            return Ok(out);
        }
        "$rank" | "$denseRank" => {
            let Some(s) = sort else {
                return Err(format!("{} requires sortBy", op));
            };
            let fields: Vec<(String, bool)> = s
                .iter()
                .filter(|(k, _)| !k.starts_with('$'))
                .map(|(k, v)| {
                    (
                        k.clone(),
                        !matches!(v, Bson::Int32(-1) | Bson::Int64(-1) | Bson::Double(-1.0)),
                    )
                })
                .collect();
            let rank_key = |d: &Document| -> Vec<(Option<Bson>, bool)> {
                fields
                    .iter()
                    .map(|(f, asc)| (d.get(f).cloned(), *asc))
                    .collect()
            };
            let mut rank = 1i64;
            let mut dense = 1i64;
            let mut prev: Option<Vec<(Option<Bson>, bool)>> = None;
            for (i, d) in rows.iter().enumerate() {
                let key = rank_key(d);
                let same = prev.as_ref().map(|p| keys_equal(p, &key)).unwrap_or(false);
                if !same {
                    rank = (i + 1) as i64;
                    if i == 0 || prev.is_some() {
                        if i > 0 {
                            dense += 1;
                        }
                    }
                }
                prev = Some(key);
                out.push(Bson::Int64(if op == "$rank" { rank } else { dense }));
                let _ = &dense;
            }
            return Ok(out);
        }
        _ => {}
    }
    for i in 0..n {
        // Resolve the document index window for this row.
        let (lo, hi) = match window {
            WindowKind::Documents(lo, hi) => {
                let lo_i = match lo {
                    None => 0usize,
                    Some(k) => (i as i64 + k).max(0) as usize,
                };
                let hi_i = match hi {
                    None => n.saturating_sub(1),
                    Some(k) => ((i as i64 + k).max(-1) as usize).min(n.saturating_sub(1)),
                };
                // A hi offset of 0 includes the current doc; negative hi
                // below the current doc makes an empty window.
                if (hi.unwrap_or(0)) < 0 && (i as i64 + hi.unwrap_or(0)) < 0 {
                    (1, 0) // empty
                } else {
                    (lo_i.min(n), hi_i.min(n.saturating_sub(1)))
                }
            }
            WindowKind::Range(lo, hi) => {
                let Some(cur) = axis.get(i).copied().flatten() else {
                    // No axis value: only the document itself.
                    out.push(window_accumulate(
                        op,
                        oparg,
                        &rows[i..i + 1],
                        i,
                        i,
                        i,
                        rows,
                    )?);
                    continue;
                };
                let mut lo_i = 0usize;
                let mut hi_i = n.saturating_sub(1);
                if let Some(lo) = lo {
                    // Ascending axis: qualifying indices below i form a
                    // suffix, walk back to the first one that qualifies
                    // and stop at the first miss.
                    lo_i = (0..=i)
                        .rev()
                        .find(|j| axis[*j].map(|v| v < cur + lo).unwrap_or(true))
                        .map(|stop| stop + 1)
                        .unwrap_or(0);
                }
                if let Some(hi) = hi {
                    // Ascending axis: qualifying indices form a prefix,
                    // take the LAST one within cur+hi.
                    hi_i = (i..n)
                        .rev()
                        .find(|j| axis[*j].map(|v| v <= cur + hi).unwrap_or(false))
                        .unwrap_or(i);
                }
                (lo_i, hi_i)
            }
        };
        let slice: &[Document] = if lo <= hi && hi < n {
            &rows[lo..=hi]
        } else {
            &[]
        };
        let v = window_accumulate(op, oparg, slice, i, lo, hi, rows)?;
        out.push(v);
    }
    Ok(out)
}

fn keys_equal(a: &[(Option<Bson>, bool)], b: &[(Option<Bson>, bool)]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|((x, _), (y, _))| match (x, y) {
            (None, None) => true,
            (Some(x), Some(y)) => kryptondb_core::document::bson_equal(x, y),
            _ => false,
        })
}

/// One windowed value. `rows`/`lo`/`hi` give the full-partition context for
/// `$shift`/`$locf`.
fn window_accumulate(
    op: &str,
    oparg: &Bson,
    slice: &[Document],
    i: usize,
    lo: usize,
    hi: usize,
    rows: &[Document],
) -> Result<Bson, String> {
    let eval_all = |docs: &[Document]| -> Result<Vec<Bson>, String> {
        docs.iter().map(|d| eval_agg_expr(d, oparg)).collect()
    };
    match op {
        "$sum" => {
            // WindowFunctionSum = AccumulatorSum over the window slice.
            let vals = eval_all(slice)?;
            let mut total = kryptondb_core::mongo_sum::MongoSum::default();
            for v in &vals {
                total.add(v);
            }
            Ok(total.get_value())
        }
        "$mergeObjects" => {
            // mongod's window output may carry $mergeObjects (probed on
            // mongod 8.3.9 and mongod 9.0.8): the value is the merge of
            // the expression's documents over the window's rows, the later
            // rows overwriting the earlier ones.
            let vals = eval_all(slice)?;
            let mut merged = Document::new();
            for v in vals {
                match v {
                    Bson::Document(d) => {
                        for (k, val) in d {
                            merged.insert(k, val);
                        }
                    }
                    Bson::Array(items) => {
                        for item in items {
                            if let Bson::Document(d) = item {
                                for (k, val) in d {
                                    merged.insert(k, val);
                                }
                            }
                        }
                    }
                    Bson::Null => {}
                    other => {
                        return Err(format!(
                            "$mergeObjects requires object inputs, but input is of type {}",
                            bson_type_name(&other)
                        ))
                    }
                }
            }
            Ok(Bson::Document(merged))
        }
        "$avg" => {
            // WindowFunctionAvg (window_function_avg.h): the sum through
            // AccumulatorSum; a NaN/Infinity total is returned undivided,
            // a decimal total divides as Decimal128, everything else as a
            // double.
            let vals = eval_all(slice)?;
            let mut total = kryptondb_core::mongo_sum::MongoSum::default();
            let mut n = 0usize;
            for v in &vals {
                if total.add(v) {
                    n += 1;
                }
            }
            if n == 0 {
                return Ok(Bson::Null);
            }
            match total.get_value() {
                Bson::Decimal128(_) => {
                    let internal = total.get_value();
                    let Bson::Decimal128(raw) = internal else {
                        unreachable!()
                    };
                    let view = kryptondb_core::dec128::decode(&raw);
                    if view.nan || view.inf {
                        return Ok(Bson::Decimal128(raw));
                    }
                    let q = kryptondb_core::dec128::dec_div(
                        &view,
                        &kryptondb_core::dec128::view_of_int(n as i64),
                    );
                    Ok(kryptondb_core::dec128::encode(&q)
                        .map(Bson::Decimal128)
                        .unwrap_or(Bson::Null))
                }
                sum @ (Bson::Int32(_) | Bson::Int64(_)) => Ok(Bson::Double(
                    kryptondb_core::document::as_f64(&sum).unwrap() / n as f64,
                )),
                Bson::Double(f) if f.is_nan() || f.is_infinite() => Ok(Bson::Double(f)),
                Bson::Double(f) => Ok(Bson::Double(f / n as f64)),
                other => Ok(other),
            }
        }
        "$min" | "$max" => {
            let vals = eval_all(slice)?;
            let mut best: Option<Bson> = None;
            for v in vals {
                if v == Bson::MinKey {
                    continue;
                }
                best = Some(match best {
                    None => v,
                    Some(b) => {
                        let greater = kryptondb_core::document::cmp_values_total(&v, &b).is_gt();
                        if (op == "$max") == greater {
                            v
                        } else {
                            b
                        }
                    }
                });
            }
            Ok(best.unwrap_or(Bson::Null))
        }
        // mongod's window $count answers an Int32 (probed 8.3.9).
        "$count" => Ok(Bson::Int32(slice.len() as i32)),
        "$push" => {
            let vals = eval_all(slice)?;
            // The single-array cap applies to window $push too (mongod's
            // AggArrayWithSize backs both paths).
            let mut out: Vec<Bson> = Vec::with_capacity(vals.len());
            let mut size: i64 = 0;
            for v in vals {
                let v = value_or_null_bson(v);
                let elem = crate::stage_memory::sbe_value_size(&v);
                if crate::stage_memory::check_single_array(out.len(), size, elem).is_some() {
                    return Err(crate::stage_memory::single_array_error(
                        out.len(),
                        size,
                        elem,
                    ));
                }
                size += elem;
                out.push(v);
            }
            Ok(Bson::Array(out))
        }
        "$addToSet" => {
            let vals = eval_all(slice)?;
            let mut out: Vec<Bson> = Vec::new();
            let mut size: i64 = 0;
            // Dedupe over encoded keys: an O(n) rescan per element made big
            // sets quadratic (a 25k-element set took minutes).
            let mut seen: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
            for v in vals {
                let v = value_or_null_bson(v);
                if !seen.insert(kryptondb_core::document::encoded_key(&v)) {
                    continue;
                }
                let elem = crate::stage_memory::sbe_value_size(&v);
                if crate::stage_memory::check_single_array(out.len(), size, elem).is_some() {
                    return Err(crate::stage_memory::single_array_error(
                        out.len(),
                        size,
                        elem,
                    ));
                }
                size += elem;
                out.push(v);
            }
            Ok(Bson::Array(out))
        }
        "$first" => match slice.first() {
            Some(d) => eval_agg_expr(d, oparg).map(value_or_null_bson),
            None => Ok(Bson::Null),
        },
        "$last" => match slice.last() {
            Some(d) => eval_agg_expr(d, oparg).map(value_or_null_bson),
            None => Ok(Bson::Null),
        },
        "$shift" => {
            let Bson::Document(spec) = oparg else {
                return Err("$shift requires {output, by, default?}".into());
            };
            let by = spec
                .get("by")
                .and_then(kryptondb_core::document::as_i64_exact)
                .ok_or_else(|| "$shift requires an integer 'by'".to_string())?;
            let target = i as i64 + by;
            if target < 0 || target as usize >= rows.len() {
                return match spec.get("default") {
                    Some(d) => eval_agg_expr(&rows[i.min(rows.len() - 1)], d),
                    None => Ok(Bson::Null),
                };
            }
            let d = &rows[target as usize];
            match spec.get("output") {
                Some(e) => eval_agg_expr(d, e),
                None => Err("$shift requires an 'output'".into()),
            }
        }
        "$locf" => {
            // Last observation carried forward: scan backwards from i for a
            // non-null value of the field.
            let field_expr = oparg;
            for j in (0..=i.min(rows.len().saturating_sub(1))).rev() {
                let v = eval_agg_expr(&rows[j], field_expr)?;
                if !matches!(v, Bson::Null) && v != Bson::MinKey {
                    return Ok(v);
                }
            }
            Ok(Bson::Null)
        }
        "$covariancePop" | "$covarianceSamp" => {
            // mongod's WindowFunctionCovariance (window_function_covariance.cpp,
            // v8.0), a window function only, never a $group accumulator. The
            // input is ONE expression evaluating to a two-element numeric
            // array per document. The co-moment runs through RemovableAvg
            // means and a RemovableSum cXY; an empty mean evaluates to null
            // and null arithmetic is ignored by the sum, so the first pair
            // contributes nothing. NaN/Infinity pairs feed the sum directly
            // without counting.
            let is_samp = op == "$covarianceSamp";
            let mut count: i64 = 0;
            let mut mean_x = WfAvg::default();
            let mut mean_y = WfAvg::default();
            let mut c_xy = kryptondb_core::mongo_sum::MongoSum::default();
            for d in slice {
                let v = eval_agg_expr(d, oparg)?;
                let Bson::Array(pair) = &v else {
                    continue;
                };
                if pair.len() != 2
                    || !pair.iter().all(|x| {
                        matches!(
                            x,
                            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
                        )
                    })
                {
                    continue;
                }
                let nx = nonfinite_kind(&pair[0]);
                let ny = nonfinite_kind(&pair[1]);
                if nx.is_some() || ny.is_some() {
                    c_xy.add(&convert_nonfinite_input(pair, nx, ny));
                    continue;
                }
                count += 1;
                let dx = num_sub(&pair[0], &mean_x.get());
                mean_x.add(&pair[0]);
                mean_y.add(&pair[1]);
                let dy = num_sub(&pair[1], &mean_y.get());
                let dcxy = num_mul(&dx, &dy);
                c_xy.add(&dcxy);
            }
            if count == 1 && !is_samp {
                return Ok(Bson::Double(0.0));
            }
            let adjusted = if is_samp { count - 1 } else { count };
            if adjusted <= 0 {
                return Ok(Bson::Null);
            }
            match c_xy.get_value() {
                Bson::Decimal128(raw) => {
                    let view = kryptondb_core::dec128::decode(&raw);
                    if view.nan || view.inf {
                        return Ok(Bson::Decimal128(raw));
                    }
                    let q = kryptondb_core::dec128::dec_div(
                        &view,
                        &kryptondb_core::dec128::view_of_int(adjusted),
                    );
                    Ok(kryptondb_core::dec128::encode(&q)
                        .map(Bson::Decimal128)
                        .unwrap_or(Bson::Null))
                }
                Bson::Double(f) => Ok(Bson::Double(f / adjusted as f64)),
                sum @ (Bson::Int32(_) | Bson::Int64(_)) => Ok(Bson::Double(
                    kryptondb_core::document::as_f64(&sum).unwrap() / adjusted as f64,
                )),
                other => Ok(other),
            }
        }
        "$derivative" | "$integral" => {
            // Numeric/time derivative and integral over the window slice.
            if slice.is_empty() {
                return Ok(Bson::Null);
            }
            let vals = eval_all(slice)?;
            let axis_vals: Vec<Option<f64>> = slice
                .iter()
                .map(|_d| {
                    // $derivative/$integral require sortBy; the axis is the
                    // sort field's value. Re-derive from row content by
                    // scanning the sort field used in compute_window_field's
                    // axis, here we approximate with row position deltas
                    // when the caller didn't supply one.
                    None
                })
                .collect();
            let _ = &axis_vals;
            let nums: Vec<f64> = vals
                .iter()
                .filter_map(kryptondb_core::document::as_f64)
                .collect();
            if nums.len() != vals.len() || nums.is_empty() {
                return Ok(Bson::Null);
            }
            if op == "$integral" {
                // Trapezoid over the row spacing (unit spacing).
                let mut acc = 0.0;
                for w in nums.windows(2) {
                    acc += (w[0] + w[1]) / 2.0;
                }
                return Ok(Bson::Double(acc));
            }
            // Derivative: (last - first) / (span of index positions),
            // unit spacing per row.
            let span = (hi - lo) as f64;
            if span == 0.0 {
                return Ok(Bson::Null);
            }
            Ok(Bson::Double((nums[nums.len() - 1] - nums[0]) / span))
        }
        other => Err(format!("unsupported $setWindowFields operator {other}")),
    }
}

fn value_or_null_bson(v: Bson) -> Bson {
    if v == Bson::MinKey {
        Bson::Null
    } else {
        v
    }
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
/// pipeline and gets the same reply (probed 8.3.9).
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
        // shape mongod reports it in (probed 8.3.9 and 9.0.8). A QUERY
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
    match engine.find_all_documents_in(db, coll, Some(filter), snapshot) {
        Ok(docs) => Ok(Some((docs, 1))),
        Err(
            kryptondb_core::EngineError::DatabaseNotFound(_)
            | kryptondb_core::EngineError::CollectionNotFound(_, _),
        ) => Ok(Some((Vec::new(), 1))),
        Err(kryptondb_core::EngineError::QueryPlan { message, .. })
            if crate::commands::expr_errors::code_for("$match", &message).is_some() =>
        {
            // An `$expr` failure is mongod's error, in the shape mongod
            // reports it in (probed 8.3.9 and 9.0.8: the executor's).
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
        // MongoDB: a constant _id still emits one row of empty accumulations;
        // an _id that references the document emits nothing.
        if expr_references_doc(id_expr) {
            return Ok(Vec::new());
        }
        let key = eval_agg_expr(&Document::new(), id_expr).unwrap_or(Bson::Null);
        keys.push(key);
        bucket_accs.push(
            accs.iter()
                .map(|(_, op, arg)| AccState::new(op, arg))
                .collect::<Result<Vec<_>, _>>()?,
        );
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

/// One accumulator's streaming state, mongod's SBE hashagg accumulates
/// incrementally and never materializes a bucket of documents. The finalize
/// arms mirror `accumulate`'s fold results exactly (the shared helpers keep
/// the probed mongod semantics: MongoSum's double-double lane, the decimal
/// avg lane, Welford's guard, the single-array caps, the "true rank"
/// percentile).
enum AccState {
    Sum(kryptondb_core::mongo_sum::MongoSum),
    Count(u64),
    Avg {
        nd: kryptondb_core::dec128::DoubleDoubleSum,
        sd: Option<kryptondb_core::dec128::Dec128>,
        has_decimal: bool,
        n: usize,
    },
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
    StdDev {
        count: i64,
        mean: f64,
        m2: f64,
    },
    SelN {
        vals: Vec<Bson>,
        n: i64,
    },
    /// $top/$bottom: the current best document plus its sort key (mongod's
    /// bounded form keeps one candidate).
    TopBottom {
        spec: TopBottomSpec,
        best: Option<(Vec<Bson>, Document)>,
    },
    /// $topN/$bottomN: kept entries ordered best-first by (sort key, feed
    /// order), the stable-sort equivalent ordering, capped at n.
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
    },
    /// A JS $accumulator collects its per-document accumulateArgs and runs
    /// the scripted pipeline at finalize (the args are values, not documents).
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
    fn parse(op: &str, arg: &Bson, with_n: bool) -> Result<Self, GroupError> {
        if with_n {
            let spec = arg.as_document().ok_or_else(|| {
                (
                    5787901_i32,
                    format!("{op} requires an object with 'n', 'sortBy' and 'output'"),
                )
            })?;
            let sort_by = spec
                .get("sortBy")
                .and_then(|v| v.as_document())
                .ok_or_else(|| (40234_i32, format!("{op} requires a 'sortBy' object")))?
                .clone();
            let output = spec.get("output").unwrap_or(&Bson::Null).clone();
            Ok(Self { sort_by, output })
        } else {
            let spec = arg.as_document().ok_or_else(|| {
                (
                    40234_i32,
                    format!("{op} requires an object with 'sortBy' and 'output'"),
                )
            })?;
            let sort_by = spec
                .get("sortBy")
                .and_then(|v| v.as_document())
                .ok_or_else(|| (40234_i32, format!("{op} requires a 'sortBy' object")))?
                .clone();
            let output = spec.get("output").unwrap_or(&Bson::Null).clone();
            Ok(Self { sort_by, output })
        }
    }

    /// The doc's sort key: one extreme value per sort field, best-first for
    /// the field's direction (exactly what `cmp_by_sort` compares).
    fn sort_key(&self, doc: &Document) -> Vec<Bson> {
        self.sort_by
            .iter()
            .map(|(field, dir)| {
                let desc = matches!(dir, Bson::Int32(v) if *v < 0)
                    || matches!(dir, Bson::Int64(v) if *v < 0)
                    || matches!(dir, Bson::Double(v) if *v < 0.0);
                extreme_for_sort(doc, field, desc)
            })
            .collect()
    }

    /// Best-first comparison of two sort keys under the spec's directions.
    fn cmp_keys(&self, a: &[Bson], b: &[Bson]) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        for ((_, dir), (av, bv)) in self.sort_by.iter().zip(a.iter().zip(b.iter())) {
            let desc = matches!(dir, Bson::Int32(v) if *v < 0)
                || matches!(dir, Bson::Int64(v) if *v < 0)
                || matches!(dir, Bson::Double(v) if *v < 0.0);
            let ord = kryptondb_core::document::cmp_values_total(av, bv);
            let ord = if desc { ord.reverse() } else { ord };
            if ord != Ordering::Equal {
                return ord;
            }
        }
        Ordering::Equal
    }
}

impl AccState {
    fn new(op: &str, arg: &Bson) -> Result<Self, GroupError> {
        Ok(match op {
            "$sum" => AccState::Sum(kryptondb_core::mongo_sum::MongoSum::default()),
            "$count" => AccState::Count(0),
            "$avg" => AccState::Avg {
                nd: kryptondb_core::dec128::DoubleDoubleSum::default(),
                sd: None,
                has_decimal: false,
                n: 0,
            },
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
            "$stdDevPop" | "$stdDevSamp" => AccState::StdDev {
                count: 0,
                mean: 0.0,
                m2: 0.0,
            },
            "$firstN" | "$lastN" | "$minN" | "$maxN" => {
                let spec = arg.as_document().ok_or_else(|| {
                    (
                        5787901_i32,
                        format!("{op} requires an object with 'n' and 'input'"),
                    )
                })?;
                let n = spec
                    .get("n")
                    .and_then(as_i64)
                    .filter(|n| *n > 0)
                    .ok_or_else(|| {
                        (5787901_i32, format!("{op} requires a positive integer 'n'"))
                    })?;
                AccState::SelN {
                    vals: Vec::new(),
                    n,
                }
            }
            "$top" | "$bottom" => {
                let spec = TopBottomSpec::parse(op, arg, false)?;
                AccState::TopBottom { spec, best: None }
            }
            "$topN" | "$bottomN" => {
                let spec = TopBottomSpec::parse(op, arg, true)?;
                let n = arg
                    .as_document()
                    .and_then(|d| d.get("n"))
                    .and_then(as_i64)
                    .filter(|n| *n > 0)
                    .ok_or_else(|| {
                        (5787901_i32, format!("{op} requires a positive integer 'n'"))
                    })?;
                AccState::TopBottomN {
                    spec,
                    n: n as usize,
                    kept: Vec::new(),
                    seq: 0,
                }
            }
            "$percentile" | "$median" => {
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
                let spec = parse_spec(pop, arg).map_err(|e| (e.code, e.message))?;
                AccState::Percentile {
                    input: spec.input,
                    pop,
                    ps: spec.ps,
                    vals: Vec::new(),
                }
            }
            "$accumulator" => {
                // User-defined accumulator, mongod's contract
                // (accumulator_js_reduce.cpp): init/accumulate/merge and
                // accumulateArgs are required, finalize is optional; the
                // accumulate function receives the state and the
                // per-document accumulateArgs values.
                let Bson::Document(spec) = arg else {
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
                    Some(Bson::String(lang)) => {
                        if lang != "js" {
                            return Err((
                                4544705_i32,
                                "$accumulator only supports lang: 'js'".to_string(),
                            ));
                        }
                    }
                    Some(_) => {
                        return Err((
                            4544704_i32,
                            "$accumulator lang must be a string".to_string(),
                        ));
                    }
                    None => {}
                }
                spec.get_str("init").ok().ok_or_else(|| {
                    (
                        4544707_i32,
                        "$accumulator missing required argument 'init'".to_string(),
                    )
                })?;
                spec.get_str("accumulate").ok().ok_or_else(|| {
                    (
                        4544708_i32,
                        "$accumulator missing required argument 'accumulate'".to_string(),
                    )
                })?;
                // merge is required by mongod; this fold is single-threaded,
                // so a merge of partial states never runs (it must be
                // associative, so the result is identical).
                spec.get_str("merge").ok().ok_or_else(|| {
                    (
                        4544709_i32,
                        "$accumulator missing required argument 'merge'".to_string(),
                    )
                })?;
                if spec.get("accumulateArgs").is_none() {
                    return Err((
                        4544710_i32,
                        "$accumulator missing required argument 'accumulateArgs'".to_string(),
                    ));
                }
                AccState::JsArgs { args: Vec::new() }
            }
            op @ ("$covariancePop" | "$covarianceSamp") => {
                return Err((
                    40237_i32,
                    format!("The {op} accumulator is a unary operator"),
                ))
            }
            other => {
                return Err((15952_i32, format!("unknown group operator '{}'", other)));
            }
        })
    }

    /// Feed one accumulator with an already-resolved value, the compiled
    /// `$field`/constant shapes. The semantics per operator mirror
    /// [`Self::feed`]'s general arms exactly (a missing top-level path
    /// evaluates to null, the same thing eval produces), borrowed so no
    /// value is cloned until an accumulator stores it.
    fn feed_resolved(&mut self, op: &str, v: Option<&Bson>) -> Result<(), GroupError> {
        let null = Bson::Null;
        let v = v.unwrap_or(&null);
        match self {
            AccState::Sum(total) => {
                total.add(v);
            }
            AccState::Count(c) => {
                *c += 1;
            }
            AccState::Avg {
                nd,
                sd,
                has_decimal,
                n,
            } => {
                if numeric_of(v).is_none() {
                    return Ok(());
                }
                *n += 1;
                match v {
                    Bson::Decimal128(raw) => {
                        *has_decimal = true;
                        let view = kryptondb_core::dec128::decode(raw);
                        *sd = Some(match sd {
                            None => view,
                            Some(x) => kryptondb_core::dec128::dec_add(x, &view),
                        });
                    }
                    Bson::Double(f) => nd.add_double(*f),
                    Bson::Int32(i) => nd.add_double(*i as f64),
                    Bson::Int64(i) => nd.add_long(*i),
                    _ => {}
                }
            }
            AccState::MinMax { best, max } => {
                if *v == Bson::MinKey {
                    return Ok(()); // missing, like mongod's ignored missing fields
                }
                *best = Some(match best.take() {
                    None => v.clone(),
                    Some(b) => {
                        let greater = kryptondb_core::document::cmp_values_total(v, &b).is_gt();
                        if (*max) == greater {
                            v.clone()
                        } else {
                            b
                        }
                    }
                });
            }
            AccState::First { value, done } => {
                if !*done {
                    *value = Some(value_or_null(v.clone()));
                    *done = true;
                }
            }
            AccState::Last(value) => {
                *value = Some(value_or_null(v.clone()));
            }
            AccState::Push { vals, size } => {
                let v = value_or_null(v.clone());
                // mongod's single-array cap (sbe/vm.cpp builtinPushBack):
                // an accumulated array crossing 104857600 bytes fails the
                // operation, even with allowDiskUse.
                let elem = crate::stage_memory::sbe_value_size(&v);
                if let Some(err) = crate::stage_memory::check_single_array(vals.len(), *size, elem)
                {
                    return Err(err);
                }
                *size += elem;
                vals.push(v);
            }
            AccState::AddToSet { vals, size, seen } => {
                if !seen.insert(kryptondb_core::document::encoded_key(v)) {
                    return Ok(());
                }
                // The same single-array cap counts only ACCEPTED (unique)
                // elements, the probed deduped corpus stays far under it.
                let v = value_or_null(v.clone());
                let elem = crate::stage_memory::sbe_value_size(&v);
                if let Some(err) = crate::stage_memory::check_single_array(vals.len(), *size, elem)
                {
                    return Err(err);
                }
                *size += elem;
                vals.push(v);
            }
            AccState::SetUnionConcat { out, union } => {
                let items = match v {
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
                            .any(|e| kryptondb_core::document::bson_equal(e, item))
                    {
                        continue;
                    }
                    out.push(item.clone());
                }
            }
            AccState::MergeObjects(out) => match v {
                Bson::Document(src) => {
                    for (k, val) in src {
                        out.insert(k.clone(), val.clone());
                    }
                }
                Bson::Null => {}
                _ => {
                    return Err((
                        40400_i32,
                        "$mergeObjects requires document inputs, found: another type".to_string(),
                    ))
                }
            },
            AccState::StdDev { count, mean, m2 } => {
                // mongod's `AccumulatorStdDev` (accumulator_std_dev.cpp):
                // Welford's online algorithm over coerced doubles, including
                // the `delta != 0.0` guard.
                let Some(val) = numeric_of(v) else {
                    return Ok(());
                };
                *count += 1;
                let delta = val - *mean;
                if delta != 0.0 {
                    *mean += delta / *count as f64;
                    *m2 += delta * (val - *mean);
                }
            }
            // Doc/whole-input accumulators ($top/$bottom/$percentile/$topN
            // families and SelN) never reach here: the caller routes them to
            // the general path (their shapes are not single-value arguments).
            _ => unreachable!("feed_resolved called for a doc-shaped accumulator"),
        }
        Ok(())
    }

    /// False for the doc/whole-input accumulators that cannot take a
    /// pre-resolved single value, the caller must feed those generally.
    fn accepts_resolved(&self) -> bool {
        !matches!(
            self,
            AccState::SelN { .. }
                | AccState::TopBottom { .. }
                | AccState::TopBottomN { .. }
                | AccState::Percentile { .. }
        )
    }

    fn feed(&mut self, doc: &Document, op: &str, arg: &Bson) -> Result<(), GroupError> {
        match self {
            AccState::Sum(total) => {
                let v = eval_accum_arg(doc, arg).map_err(wrap_accum_err)?;
                total.add(&v);
            }
            AccState::Count(c) => {
                *c += 1;
            }
            AccState::Avg {
                nd,
                sd,
                has_decimal,
                n,
            } => {
                let v = eval_accum_arg(doc, arg).map_err(wrap_accum_err)?;
                if numeric_of(&v).is_none() {
                    return Ok(());
                }
                *n += 1;
                match v {
                    Bson::Decimal128(raw) => {
                        *has_decimal = true;
                        let view = kryptondb_core::dec128::decode(&raw);
                        *sd = Some(match sd {
                            None => view,
                            Some(x) => kryptondb_core::dec128::dec_add(x, &view),
                        });
                    }
                    Bson::Double(f) => nd.add_double(f),
                    Bson::Int32(i) => nd.add_double(i as f64),
                    Bson::Int64(i) => nd.add_long(i),
                    _ => {}
                }
            }
            AccState::MinMax { best, max } => {
                let v = eval_accum_arg(doc, arg).map_err(wrap_accum_err)?;
                if v == Bson::MinKey {
                    return Ok(()); // missing, like mongod's ignored missing fields
                }
                *best = Some(match best.take() {
                    None => v,
                    Some(b) => {
                        let greater = kryptondb_core::document::cmp_values_total(&v, &b).is_gt();
                        if (*max) == greater {
                            v
                        } else {
                            b
                        }
                    }
                });
            }
            AccState::First { value, done } => {
                if !*done {
                    *value = Some(value_or_null(
                        eval_accum_arg(doc, arg).map_err(wrap_accum_err)?,
                    ));
                    *done = true;
                }
            }
            AccState::Last(value) => {
                *value = Some(value_or_null(
                    eval_accum_arg(doc, arg).map_err(wrap_accum_err)?,
                ));
            }
            AccState::Push { vals, size } => {
                let v = value_or_null(eval_accum_arg(doc, arg).map_err(wrap_accum_err)?);
                // mongod's single-array cap (sbe/vm.cpp builtinPushBack):
                // an accumulated array crossing 104857600 bytes fails the
                // operation, even with allowDiskUse.
                let elem = crate::stage_memory::sbe_value_size(&v);
                if let Some(err) = crate::stage_memory::check_single_array(vals.len(), *size, elem)
                {
                    return Err(err);
                }
                *size += elem;
                vals.push(v);
            }
            AccState::AddToSet { vals, size, seen } => {
                let v = value_or_null(eval_accum_arg(doc, arg).map_err(wrap_accum_err)?);
                if !seen.insert(kryptondb_core::document::encoded_key(&v)) {
                    return Ok(());
                }
                // The same single-array cap counts only ACCEPTED (unique)
                // elements, the probed deduped corpus stays far under it.
                let elem = crate::stage_memory::sbe_value_size(&v);
                if let Some(err) = crate::stage_memory::check_single_array(vals.len(), *size, elem)
                {
                    return Err(err);
                }
                *size += elem;
                vals.push(v);
            }
            AccState::SetUnionConcat { out, union } => {
                let v = eval_accum_arg(doc, arg).map_err(wrap_accum_err)?;
                let items = match v {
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
                            .any(|e| kryptondb_core::document::bson_equal(e, &item))
                    {
                        continue;
                    }
                    out.push(item);
                }
            }
            AccState::MergeObjects(out) => {
                let v = value_or_null(eval_accum_arg(doc, arg).map_err(wrap_accum_err)?);
                match v {
                    Bson::Document(src) => {
                        for (k, val) in src {
                            out.insert(k, val);
                        }
                    }
                    Bson::Null => {}
                    _ => {
                        return Err((
                            40400_i32,
                            "$mergeObjects requires document inputs, found: another type"
                                .to_string(),
                        ))
                    }
                }
            }
            AccState::StdDev { count, mean, m2 } => {
                // mongod's `AccumulatorStdDev` (accumulator_std_dev.cpp):
                // Welford's online algorithm over coerced doubles, including
                // the `delta != 0.0` guard.
                let Some(val) = numeric_of(&eval_accum_arg(doc, arg).map_err(wrap_accum_err)?)
                else {
                    return Ok(());
                };
                *count += 1;
                let delta = val - *mean;
                if delta != 0.0 {
                    *mean += delta / *count as f64;
                    *m2 += delta * (val - *mean);
                }
            }
            AccState::SelN { vals, n: _ } => {
                let spec = arg.as_document().ok_or_else(|| {
                    (
                        5787901_i32,
                        format!("{op} requires an object with 'n' and 'input'"),
                    )
                })?;
                vals.push(value_or_null(
                    eval_accum_arg(doc, spec.get("input").unwrap_or(&Bson::Null))
                        .map_err(wrap_accum_err)?,
                ));
            }
            AccState::TopBottom { spec, best } => {
                let key = spec.sort_key(doc);
                *best = Some(match best.take() {
                    None => (key, doc.clone()),
                    Some((bk, bd)) => {
                        let ord = spec.cmp_keys(&key, &bk);
                        let replace = if op == "$bottom" {
                            // sorted().last() keeps the LAST of tied maxima.
                            ord != std::cmp::Ordering::Less
                        } else {
                            // sorted().first() keeps the FIRST of tied minima.
                            ord == std::cmp::Ordering::Less
                        };
                        if replace {
                            (key, doc.clone())
                        } else {
                            (bk, bd)
                        }
                    }
                });
            }
            AccState::TopBottomN { spec, n, kept, seq } => {
                let key = spec.sort_key(doc);
                let entry = (key, doc.clone(), *seq);
                *seq += 1;
                // Insert into the best-first order and keep the n best. For
                // $top the best are the smallest keys; for $bottom the
                // largest, both keep the FIRST of tied candidates (the
                // stable sort's order), which the seq tiebreak encodes.
                let bottom = op == "$bottomN";
                let pos = kept.partition_point(|(k, _, s)| {
                    let mut ord = spec.cmp_keys(k, &entry.0);
                    if bottom {
                        ord = ord.reverse();
                    }
                    match ord {
                        std::cmp::Ordering::Less => true,
                        std::cmp::Ordering::Equal => *s <= entry.2,
                        std::cmp::Ordering::Greater => false,
                    }
                });
                kept.insert(pos, entry);
                kept.truncate(*n);
            }
            AccState::Percentile { input, vals, .. } => {
                let v = eval_accum_arg(doc, input).map_err(wrap_accum_err)?;
                if numeric_of(&v).is_none() {
                    return Ok(());
                }
                vals.push(v);
            }
            AccState::JsArgs { args } => {
                // accumulateArgs evaluates once per document; the result
                // feeds accumulate as individual arguments.
                let Bson::Document(spec) = arg else {
                    return Err((2_i32, "$accumulator requires an object".to_string()));
                };
                let expr = spec.get("accumulateArgs").ok_or_else(|| {
                    (
                        4544710_i32,
                        "$accumulator missing required argument 'accumulateArgs'".to_string(),
                    )
                })?;
                let v = eval_agg_expr(doc, expr).map_err(|e| (2_i32, e))?;
                let Bson::Array(items) = v else {
                    return Err((
                        2_i32,
                        "$accumulator's 'accumulateArgs' must evaluate to an array".to_string(),
                    ));
                };
                args.push(items);
            }
        }
        Ok(())
    }

    fn finalize(self, op: &str, arg: &Bson, key: &Bson) -> Result<Bson, GroupError> {
        match self {
            AccState::Sum(total) => {
                let _ = op;
                Ok(total.get_value())
            }
            // mongod's $count accumulator answers an Int32 (probed 8.3.9).
            AccState::Count(c) => Ok(Bson::Int32(c as i32)),
            AccState::Avg {
                nd,
                sd,
                has_decimal,
                n,
            } => {
                if n == 0 {
                    return Ok(Bson::Null);
                }
                if has_decimal {
                    let total = match sd {
                        Some(x) => kryptondb_core::dec128::dec_add(&x, &nd.get_decimal()),
                        None => nd.get_decimal(),
                    };
                    // mongod divides by the count as a Decimal128.
                    let count = kryptondb_core::dec128::view_of_int(n as i64);
                    let q = kryptondb_core::dec128::dec_div(&total, &count);
                    return Ok(kryptondb_core::dec128::encode(&q)
                        .map(Bson::Decimal128)
                        .unwrap_or(Bson::Double(
                            kryptondb_core::dec128::dec_to_f64(&total) / n as f64,
                        )));
                }
                Ok(Bson::Double(nd.get_double() / n as f64))
            }
            AccState::MinMax { best, .. } => Ok(best.unwrap_or(Bson::Null)),
            AccState::First { value, .. } => Ok(value.unwrap_or(Bson::Null)),
            AccState::Last(value) => Ok(value.unwrap_or(Bson::Null)),
            AccState::Push { vals, .. } => Ok(Bson::Array(vals)),
            AccState::AddToSet { vals, .. } => Ok(Bson::Array(vals)),
            AccState::SetUnionConcat { out, .. } => Ok(Bson::Array(out)),
            AccState::MergeObjects(out) => Ok(Bson::Document(out)),
            AccState::StdDev { count, mean: _, m2 } => {
                let adjusted = if op == "$stdDevSamp" {
                    count - 1
                } else {
                    count
                };
                if adjusted <= 0 {
                    return Ok(Bson::Null);
                }
                Ok(Bson::Double((m2 / adjusted as f64).sqrt()))
            }
            AccState::SelN { mut vals, n } => {
                if op == "$maxN" || op == "$minN" {
                    // Sorted selectors return the extreme values in selection
                    // order; firstN/lastN keep document order in the slice.
                    vals.sort_by(kryptondb_core::document::cmp_values_total);
                    if op == "$maxN" {
                        vals.reverse();
                    }
                } else if op == "$lastN" {
                    if vals.len() > n as usize {
                        vals.drain(..vals.len() - n as usize);
                    }
                    return Ok(Bson::Array(vals));
                }
                vals.truncate(n as usize);
                Ok(Bson::Array(vals))
            }
            AccState::TopBottom { spec, best } => match best {
                None => Ok(Bson::Null),
                Some((_, d)) => Ok(value_or_null(
                    eval_accum_arg(&d, &spec.output).map_err(wrap_accum_err)?,
                )),
            },
            AccState::TopBottomN { spec, n, kept, .. } => {
                // kept is best-first; for $bottomN best-first is the largest
                // keys, which is exactly the old sorted().rev().take(n)
                // order (worst first). Both take the n best.
                let vals: Vec<Bson> = kept
                    .iter()
                    .take(n)
                    .map(|(_, d, _)| {
                        eval_accum_arg(d, &spec.output)
                            .map_err(wrap_accum_err)
                            .map(value_or_null)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Bson::Array(vals))
            }
            AccState::Percentile { pop, ps, vals, .. } => {
                use kryptondb_core::percentile::{compute, median};
                if pop == kryptondb_core::percentile::PercentileOp::Median {
                    Ok(median(&vals))
                } else {
                    Ok(Bson::Array(compute(&vals, &ps)))
                }
            }
            AccState::JsArgs { args } => {
                let Bson::Document(spec) = arg else {
                    return Err((2_i32, "$accumulator requires an object".to_string()));
                };
                // initArgs evaluates once per group, with the group key
                // visible as _id (mongod evaluates it once per group too).
                let init_args = match spec.get("initArgs") {
                    Some(expr) => {
                        let key_doc = doc! { "_id": key.clone() };
                        let v = eval_agg_expr(&key_doc, expr).map_err(|e| (2_i32, e))?;
                        let Bson::Array(items) = v else {
                            return Err((
                                4544711_i32,
                                format!("$accumulator initArgs must evaluate to an array: {v:?}"),
                            ));
                        };
                        items
                    }
                    None => Vec::new(),
                };
                let acc = kryptondb_core::js::Accumulator {
                    init: spec.get_str("init").ok().unwrap_or_default().to_string(),
                    accumulate: spec
                        .get_str("accumulate")
                        .ok()
                        .unwrap_or_default()
                        .to_string(),
                    merge: None,
                    finalize: spec.get_str("finalize").ok().map(|s| s.to_string()),
                };
                kryptondb_core::js::run_accumulator(&acc, &init_args, &args)
                    .map_err(|e| (139_i32, e))
            }
        }
    }
}

/// True when an expression reads from the current document (a `$field` path,
/// `$$ROOT`, `$$CURRENT`). Used for the empty-input `_id` rule: only a
/// document-independent `_id` produces a row.
fn expr_references_doc(v: &Bson) -> bool {
    match v {
        Bson::String(s) => {
            if let Some(var) = s.strip_prefix("$$") {
                // $$NOW/$$REMOVE are constants; user `let` variables are bound
                // to constants before the stage runs.
                !(var == "NOW" || var == "REMOVE")
            } else {
                s.starts_with('$')
            }
        }
        Bson::Document(d) => d
            .iter()
            .any(|(k, val)| k != "$literal" && expr_references_doc(val)),
        Bson::Array(items) => items.iter().any(expr_references_doc),
        _ => false,
    }
}

/// Numeric view of an evaluated value; non-numerics (and the `$$REMOVE`
/// MinKey marker) are skipped by the statistical accumulators, like mongod
/// skipping missing fields.
fn numeric_of(v: &Bson) -> Option<f64> {
    if v == &Bson::MinKey {
        return None;
    }
    kryptondb_core::document::as_f64(v)
}

/// A missing/`$$REMOVE` value surfaces to value-carrying accumulators as
/// null (pushing a missing field pushes null, like mongod).
fn value_or_null(v: Bson) -> Bson {
    if v == Bson::MinKey {
        Bson::Null
    } else {
        v
    }
}

/// Apply one accumulator over a bucket. `bucket` may be empty (the
/// constant-_id-on-empty-input row).
/// Expression failures inside an accumulator become mongod 168-style
/// `$group` failures rather than bare strings.
fn wrap_accum_err(e: String) -> GroupError {
    (
        expression_error_code(&e).map(|(c, _)| c).unwrap_or(168_i32),
        e,
    )
}

fn accumulate(op: &str, arg: &Bson, bucket: &[Document], key: &Bson) -> Result<Bson, GroupError> {
    match op {
        "$accumulator" => {
            // A user-defined accumulator, mongod's contract
            // (accumulator_js_reduce.cpp): init/accumulate/merge and
            // accumulateArgs are required, finalize is optional; the
            // accumulate function receives the state and the per-document
            // accumulateArgs values.
            let Bson::Document(spec) = arg else {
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
                Some(Bson::String(lang)) => {
                    if lang != "js" {
                        return Err((
                            4544705_i32,
                            "$accumulator only supports lang: 'js'".to_string(),
                        ));
                    }
                }
                Some(_) => {
                    return Err((
                        4544704_i32,
                        "$accumulator lang must be a string".to_string(),
                    ));
                }
                None => {}
            }
            let init = spec.get_str("init").ok().ok_or_else(|| {
                (
                    4544707_i32,
                    "$accumulator missing required argument 'init'".to_string(),
                )
            })?;
            let accumulate_fn = spec.get_str("accumulate").ok().ok_or_else(|| {
                (
                    4544708_i32,
                    "$accumulator missing required argument 'accumulate'".to_string(),
                )
            })?;
            // merge is required by mongod; this fold is single-threaded, so
            // a merge of partial states never runs (it must be associative,
            // so the result is identical).
            spec.get_str("merge").ok().ok_or_else(|| {
                (
                    4544709_i32,
                    "$accumulator missing required argument 'merge'".to_string(),
                )
            })?;
            let accumulate_args_expr = spec.get("accumulateArgs").ok_or_else(|| {
                (
                    4544710_i32,
                    "$accumulator missing required argument 'accumulateArgs'".to_string(),
                )
            })?;
            // accumulateArgs evaluates once per document; the result feeds
            // accumulate as individual arguments.
            let mut per_doc_args = Vec::with_capacity(bucket.len());
            for d in bucket {
                let v = eval_agg_expr(d, accumulate_args_expr).map_err(|e| (2_i32, e))?;
                let Bson::Array(items) = v else {
                    return Err((
                        2_i32,
                        "$accumulator's 'accumulateArgs' must evaluate to an array".to_string(),
                    ));
                };
                per_doc_args.push(items);
            }
            // initArgs evaluates once per group, with the group key visible
            // as _id (mongod evaluates it once per group too).
            let init_args = match spec.get("initArgs") {
                Some(expr) => {
                    let key_doc = doc! { "_id": key.clone() };
                    let v = eval_agg_expr(&key_doc, expr).map_err(|e| (2_i32, e))?;
                    let Bson::Array(items) = v else {
                        return Err((
                            4544711_i32,
                            format!("$accumulator initArgs must evaluate to an array: {v:?}"),
                        ));
                    };
                    items
                }
                None => Vec::new(),
            };
            let acc = kryptondb_core::js::Accumulator {
                init: init.to_string(),
                accumulate: accumulate_fn.to_string(),
                merge: None,
                finalize: spec.get_str("finalize").ok().map(|s| s.to_string()),
            };
            kryptondb_core::js::run_accumulator(&acc, &init_args, &per_doc_args)
                .map_err(|e| (139_i32, e))
        }
        "$sum" => {
            // mongod's `AccumulatorSum` (accumulator_sum.cpp, v8.0): both
            // lanes live in kryptondb-core's MongoSum, the non-decimal values
            // through the DoubleDoubleSummation, the decimals in Decimal128
            //, joined only at getValue.
            let mut total = kryptondb_core::mongo_sum::MongoSum::default();
            for d in bucket {
                let v = eval_accum_arg(d, arg).map_err(wrap_accum_err)?;
                total.add(&v);
            }
            Ok(total.get_value())
        }
        // mongod's $count accumulator answers an Int32 (probed 8.3.9).
        "$count" => Ok(Bson::Int32(bucket.len() as i32)),
        "$avg" => {
            // mongod's `AccumulatorAvg` (accumulator_avg.cpp): the decimal
            // lane and the non-decimal lane accumulate SEPARATELY, exactly
            // as `AccumulatorSum` does, and are joined at the end by
            // `_getDecimalTotal()` = `decimalTotal.add(nonDecimalTotal.getDecimal())`.
            // The result is that total divided by the count of numeric
            // inputs, as a Decimal128 when any input was a decimal, else a
            // Double.
            let mut non_decimal = kryptondb_core::dec128::DoubleDoubleSum::default();
            let mut sum_d: Option<kryptondb_core::dec128::Dec128> = None;
            let mut has_decimal = false;
            let mut n = 0usize;
            for d in bucket {
                let v = eval_accum_arg(d, arg).map_err(wrap_accum_err)?;
                if numeric_of(&v).is_none() {
                    continue;
                }
                n += 1;
                match v {
                    Bson::Decimal128(raw) => {
                        has_decimal = true;
                        let view = kryptondb_core::dec128::decode(&raw);
                        sum_d = Some(match sum_d {
                            None => view,
                            Some(x) => kryptondb_core::dec128::dec_add(&x, &view),
                        });
                    }
                    Bson::Double(f) => non_decimal.add_double(f),
                    Bson::Int32(i) => non_decimal.add_double(i as f64),
                    Bson::Int64(i) => non_decimal.add_long(i),
                    _ => {}
                }
            }
            if n == 0 {
                return Ok(Bson::Null);
            }
            if has_decimal {
                let total = match sum_d {
                    Some(x) => kryptondb_core::dec128::dec_add(&x, &non_decimal.get_decimal()),
                    None => non_decimal.get_decimal(),
                };
                // mongod divides by the count as a Decimal128.
                let count = kryptondb_core::dec128::view_of_int(n as i64);
                let q = kryptondb_core::dec128::dec_div(&total, &count);
                return Ok(kryptondb_core::dec128::encode(&q)
                    .map(Bson::Decimal128)
                    .unwrap_or(Bson::Double(
                        kryptondb_core::dec128::dec_to_f64(&total) / n as f64,
                    )));
            }
            Ok(Bson::Double(non_decimal.get_double() / n as f64))
        }
        "$min" | "$max" => {
            let mut best: Option<Bson> = None;
            for d in bucket {
                let v = eval_accum_arg(d, arg).map_err(wrap_accum_err)?;
                if v == Bson::MinKey {
                    continue; // missing, like mongod's ignored missing fields
                }
                best = Some(match best {
                    None => v,
                    Some(b) => {
                        let greater = kryptondb_core::document::cmp_values_total(&v, &b).is_gt();
                        if (op == "$max") == greater {
                            v
                        } else {
                            b
                        }
                    }
                });
            }
            Ok(best.unwrap_or(Bson::Null))
        }
        "$first" => match bucket.first() {
            Some(d) => Ok(value_or_null(
                eval_accum_arg(d, arg).map_err(wrap_accum_err)?,
            )),
            None => Ok(Bson::Null),
        },
        "$last" => match bucket.last() {
            Some(d) => Ok(value_or_null(
                eval_accum_arg(d, arg).map_err(wrap_accum_err)?,
            )),
            None => Ok(Bson::Null),
        },
        "$push" => {
            let vals: Vec<Bson> = bucket
                .iter()
                .map(|d| {
                    eval_accum_arg(d, arg)
                        .map_err(wrap_accum_err)
                        .map(value_or_null)
                })
                .collect::<Result<Vec<_>, _>>()?;
            // mongod's single-array cap (sbe/vm.cpp builtinPushBack, probed
            // 8.3.9): an accumulated array crossing 104857600 bytes fails the
            // operation, even with allowDiskUse.
            let mut out = Vec::with_capacity(vals.len());
            let mut size: i64 = 0;
            for v in vals {
                let elem = crate::stage_memory::sbe_value_size(&v);
                if let Some(err) = crate::stage_memory::check_single_array(out.len(), size, elem) {
                    return Err(err);
                }
                size += elem;
                out.push(v);
            }
            Ok(Bson::Array(out))
        }
        "$addToSet" => {
            let mut vals: Vec<Bson> = Vec::new();
            let mut size: i64 = 0;
            let mut seen: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
            for d in bucket {
                let v = value_or_null(eval_accum_arg(d, arg).map_err(wrap_accum_err)?);
                if !seen.insert(kryptondb_core::document::encoded_key(&v)) {
                    continue;
                }
                // The same single-array cap counts only ACCEPTED (unique)
                // elements, the probed deduped corpus stays far under it.
                let elem = crate::stage_memory::sbe_value_size(&v);
                if let Some(err) = crate::stage_memory::check_single_array(vals.len(), size, elem) {
                    return Err(err);
                }
                size += elem;
                vals.push(v);
            }
            Ok(Bson::Array(vals))
        }
        // 8.1+ unary set accumulators.
        "$setUnion" | "$concatArrays" => {
            let mut out: Vec<Bson> = Vec::new();
            for d in bucket {
                let v = eval_accum_arg(d, arg).map_err(wrap_accum_err)?;
                let items = match v {
                    Bson::Array(items) => items,
                    Bson::Null => continue,
                    _ => {
                        return Err((
                            40234_i32,
                            format!("The {op} accumulator requires array inputs"),
                        ))
                    }
                };
                for item in items {
                    if op == "$setUnion"
                        && out
                            .iter()
                            .any(|e| kryptondb_core::document::bson_equal(e, &item))
                    {
                        continue;
                    }
                    out.push(item);
                }
            }
            Ok(Bson::Array(out))
        }
        "$mergeObjects" => {
            let mut out = Document::new();
            for d in bucket {
                let v = value_or_null(eval_accum_arg(d, arg).map_err(wrap_accum_err)?);
                match v {
                    Bson::Document(src) => {
                        for (k, val) in src {
                            out.insert(k, val);
                        }
                    }
                    Bson::Null => {}
                    _ => {
                        return Err((
                            40400_i32,
                            "$mergeObjects requires document inputs, found: another type"
                                .to_string(),
                        ))
                    }
                }
            }
            Ok(Bson::Document(out))
        }
        "$stdDevPop" | "$stdDevSamp" => {
            // mongod's `AccumulatorStdDev` (accumulator_std_dev.cpp):
            // Welford's online algorithm over coerced doubles, including
            // the `delta != 0.0` guard, and sqrt(m2 / adjustedCount) with
            // null below the adjusted count.
            let mut count: i64 = 0;
            let mut mean = 0f64;
            let mut m2 = 0f64;
            for d in bucket {
                let Some(val) = numeric_of(&eval_accum_arg(d, arg).map_err(wrap_accum_err)?) else {
                    continue;
                };
                count += 1;
                let delta = val - mean;
                if delta != 0.0 {
                    mean += delta / count as f64;
                    m2 += delta * (val - mean);
                }
            }
            let adjusted = if op == "$stdDevSamp" {
                count - 1
            } else {
                count
            };
            if adjusted <= 0 {
                return Ok(Bson::Null);
            }
            Ok(Bson::Double((m2 / adjusted as f64).sqrt()))
        }
        "$firstN" | "$lastN" | "$maxN" | "$minN" => {
            let (n_field, input_field) = match op {
                "$firstN" | "$lastN" => ("n", "input"),
                _ => ("n", "input"),
            };
            let spec = arg.as_document().ok_or_else(|| {
                (
                    5787901_i32,
                    format!("{} requires an object with 'n' and '{}'", op, input_field),
                )
            })?;
            let n = spec
                .get(n_field)
                .and_then(as_i64)
                .filter(|n| *n > 0)
                .ok_or_else(|| {
                    (
                        5787901_i32,
                        format!("{} requires a positive integer 'n'", op),
                    )
                })?;
            let mut vals: Vec<Bson> = Vec::new();
            for d in bucket {
                vals.push(value_or_null(
                    eval_accum_arg(d, spec.get(input_field).unwrap_or(&Bson::Null))
                        .map_err(wrap_accum_err)?,
                ));
            }
            if op == "$maxN" || op == "$minN" {
                // Sorted selectors return the extreme values in selection
                // order; firstN/lastN keep document order in the slice.
                vals.sort_by(kryptondb_core::document::cmp_values_total);
                if op == "$maxN" {
                    vals.reverse();
                }
            } else if op == "$lastN" {
                if vals.len() > n as usize {
                    vals.drain(..vals.len() - n as usize);
                }
                return Ok(Bson::Array(vals));
            }
            vals.truncate(n as usize);
            Ok(Bson::Array(vals))
        }
        "$top" | "$bottom" => {
            let spec = arg.as_document().ok_or_else(|| {
                (
                    40234_i32,
                    format!("{} requires an object with 'sortBy' and 'output'", op),
                )
            })?;
            let sort_by = spec
                .get("sortBy")
                .and_then(|v| v.as_document())
                .ok_or_else(|| (40234_i32, format!("{} requires a 'sortBy' object", op)))?;
            let output = spec.get("output").unwrap_or(&Bson::Null);
            let mut sorted: Vec<&Document> = bucket.iter().collect();
            // cmp_by_sort orders "best first" for the given directions.
            sorted.sort_by(|a, b| cmp_by_sort(a, b, sort_by));
            let picked = if op == "$top" {
                sorted.first()
            } else {
                sorted.last()
            };
            match picked {
                Some(d) => Ok(value_or_null(
                    eval_accum_arg(d, output).map_err(wrap_accum_err)?,
                )),
                None => Ok(Bson::Null),
            }
        }
        "$topN" | "$bottomN" => {
            let spec = arg.as_document().ok_or_else(|| {
                (
                    5787901_i32,
                    format!("{} requires an object with 'n', 'sortBy' and 'output'", op),
                )
            })?;
            let n = spec
                .get("n")
                .and_then(as_i64)
                .filter(|n| *n > 0)
                .ok_or_else(|| {
                    (
                        5787901_i32,
                        format!("{} requires a positive integer 'n'", op),
                    )
                })?;
            let sort_by = spec
                .get("sortBy")
                .and_then(|v| v.as_document())
                .ok_or_else(|| (40234_i32, format!("{} requires a 'sortBy' object", op)))?;
            let output = spec.get("output").unwrap_or(&Bson::Null);
            let mut with_keys: Vec<&Document> = bucket.iter().collect();
            with_keys.sort_by(|a, b| cmp_by_sort(a, b, sort_by));
            let picked: Vec<&Document> = if op == "$topN" {
                with_keys.into_iter().take(n as usize).collect()
            } else {
                with_keys.into_iter().rev().take(n as usize).collect()
            };
            let vals: Vec<Bson> = picked
                .iter()
                .map(|d| {
                    eval_accum_arg(d, output)
                        .map_err(wrap_accum_err)
                        .map(value_or_null)
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Bson::Array(vals))
        }
        "$percentile" | "$median" => {
            // mongod's percentile (accumulator_percentile.cpp): the `p`
            // values are FRACTIONS in [0.0, 1.0], the spec must carry
            // `method: "approximate"`, and the result is the sample at the
            // "true rank" max(0, ceil(n * p) - 1), keeping the input's
            // BSON type (probed 8.3.9).
            use kryptondb_core::percentile::{compute, median, parse_spec, PercentileOp};
            let pop = if op == "$median" {
                PercentileOp::Median
            } else {
                PercentileOp::Percentile
            };
            // An array argument is mongod's unary-operator error.
            if arg.as_array().is_some() {
                return Err((
                    40237_i32,
                    format!("The {op} accumulator is a unary operator"),
                ));
            }
            let spec = parse_spec(pop, arg).map_err(|e| (e.code, e.message))?;
            let mut vals: Vec<Bson> = Vec::new();
            for d in bucket {
                let v = eval_accum_arg(d, &spec.input).map_err(wrap_accum_err)?;
                if numeric_of(&v).is_none() {
                    continue;
                }
                vals.push(v);
            }
            if pop == PercentileOp::Median {
                Ok(median(&vals))
            } else {
                Ok(Bson::Array(compute(&vals, &spec.ps)))
            }
        }
        // The covariance operators are WINDOW-only: in a $group mongod
        // rejects them with its own location code and message (probed
        // 8.3.9: 40237, "The $covariancePop accumulator is a unary
        // operator").
        op @ ("$covariancePop" | "$covarianceSamp") => Err((
            40237_i32,
            format!("The {op} accumulator is a unary operator"),
        )),
        other => Err((15952_i32, format!("unknown group operator '{}'", other))),
    }
}

/// Compare two docs under a $group sort spec, honoring per-field directions
/// and MongoDB's array extreme-element rule. Used by $top/$bottom/$topN/$bottomN.
fn cmp_by_sort(a: &Document, b: &Document, sort: &Document) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    for (field, dir) in sort {
        let desc = matches!(dir, Bson::Int32(v) if *v < 0)
            || matches!(dir, Bson::Int64(v) if *v < 0)
            || matches!(dir, Bson::Double(v) if *v < 0.0);
        let ord = kryptondb_core::document::cmp_values_total(
            &extreme_for_sort(a, field, desc),
            &extreme_for_sort(b, field, desc),
        );
        let ord = if desc { ord.reverse() } else { ord };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

/// One sort field's key for a doc: the extreme (min asc, max desc) of every
/// value the path resolves to, arrays expanded per element.
fn extreme_for_sort(doc: &Document, field: &str, desc: bool) -> Bson {
    let mut candidates: Vec<&Bson> = Vec::new();
    for value in kryptondb_core::document::get_path_values(doc, field) {
        match value {
            Bson::Array(items) if !items.is_empty() => candidates.extend(items.iter()),
            Bson::Array(_) => candidates.push(&Bson::Null),
            other => candidates.push(other),
        }
    }
    if candidates.is_empty() {
        return Bson::Null;
    }
    let mut best = candidates[0];
    for c in &candidates[1..] {
        let gt = kryptondb_core::document::cmp_values_total(c, best).is_gt();
        if (desc && gt) || (!desc && !gt) {
            best = c;
        }
    }
    best.clone()
}
