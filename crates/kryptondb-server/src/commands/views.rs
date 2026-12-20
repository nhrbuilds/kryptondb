//! View resolution on the server side: the view chain walk, the find/count/
//! distinct translations over resolved documents, and the pipeline-stage
//! rules a view definition must obey. Shapes probed on mongod 9.0.9
//! (probes 13/13b/13c + the replset watch probe).

use bson::{doc, Bson, Document};
use kryptondb_core::collation::MongodCollator;
use kryptondb_core::Engine;

use super::aggregation::run_pipeline;
use super::common::apply_projection;

/// The maximum view-chain depth mongod resolves (code 165 beyond it).
const MAX_VIEW_DEPTH: usize = 20;

/// Resolve `<db>.<coll>` through its view chain. `None` = not a view.
/// `Some((source_coll, pipeline))` = run `pipeline` against `source_coll`
/// (in the same db) to produce the namespace's documents.
pub fn resolve_view_chain(
    engine: &Engine,
    db: &str,
    coll: &str,
    snapshot: Option<&kryptondb_core::DatabaseState>,
) -> Result<Option<(String, Vec<Document>)>, Document> {
    let mut chain: Vec<Vec<Document>> = Vec::new();
    let mut visited: Vec<String> = Vec::new();
    let mut cur = coll.to_string();
    loop {
        let spec = match snapshot {
            Some(s) => engine.view_spec_in_snapshot(db, &cur, s),
            None => engine.view_spec_of(db, &cur, None),
        };
        let Some(spec) = spec else {
            break;
        };
        let ns = format!("{}.{}", db, cur);
        if visited.contains(&ns) {
            // mongod's cycle report: the repeating segment walked twice.
            let start = visited.iter().position(|v| *v == ns).unwrap_or(0);
            let mut cycle: Vec<String> = visited[start..].to_vec();
            cycle.push(ns.clone());
            cycle.push(visited[start].clone());
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!("View cycle detected: {}", cycle.join(" => ")),
                "code": 5_i32,
                "codeName": "Location5",
            });
        }
        visited.push(ns);
        if visited.len() > MAX_VIEW_DEPTH {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": "View depth limit exceeded; maximum depth is 20",
                "code": 165_i32,
                "codeName": "Location165",
            });
        }
        chain.push(spec.pipeline);
        cur = spec.view_on;
    }
    if chain.is_empty() {
        return Ok(None);
    }
    // The chain is collected innermost-first; mongod applies the SOURCE
    // collection's view pipeline first, then the views that sit on top.
    let mut pipeline = Vec::new();
    for stage in chain.into_iter().rev() {
        pipeline.extend(stage);
    }
    Ok(Some((cur, pipeline)))
}

/// The documents of `<db>.<coll>`: a view resolves through its chain;
/// anything else scans. Used by find/count/distinct on views.
pub fn view_source_docs(
    engine: &Engine,
    db: &str,
    coll: &str,
    snapshot: Option<&kryptondb_core::DatabaseState>,
) -> Result<Option<Vec<Document>>, Document> {
    let Some((source, pipeline)) = resolve_view_chain(engine, db, coll, snapshot)? else {
        return Ok(None);
    };
    let docs = run_pipeline(engine, db, &source, &pipeline, None, None, snapshot)?;
    Ok(Some(docs))
}

/// mongod's collation rule for reads on a view: the view's collation is the
/// default, and an explicit query collation must equal it (167). A statement
/// that names `{locale: "simple"}` is an explicit collation like any other,
/// so it cannot override a collated view either.
pub fn view_read_collation(
    view: &kryptondb_core::views::ViewSpec,
    query: &kryptondb_core::collation::CollationChoice,
) -> Result<Option<std::sync::Arc<MongodCollator>>, Document> {
    use kryptondb_core::collation::{parse_collation, CollationChoice};
    let bad = |e: String| doc! { "ok": 0.0, "errmsg": e, "code": 2_i32, "codeName": "BadValue" };
    let view_spec = match &view.collation {
        Some(vs) => parse_collation(Some(vs)).map_err(bad)?,
        None => None,
    };
    match (view_spec, query) {
        // No collation on the view: the statement's own answer stands.
        (None, CollationChoice::Inherit) => Ok(None),
        (None, CollationChoice::Simple) => Ok(None),
        (None, CollationChoice::Locale(q)) => Ok(Some(q.clone())),
        // A collated view: an explicit collation must be the same one.
        (Some(vs), CollationChoice::Inherit) => Ok(Some(vs)),
        (Some(_), CollationChoice::Simple) => Err(doc! {
            "ok": 0.0,
            "errmsg": "Cannot override a view's default collation",
            "code": 167_i32,
            "codeName": "Location167",
        }),
        (Some(vs), CollationChoice::Locale(q)) => {
            // Compare the parsed collations, not their documents: the same
            // collation can be written in more than one way (`{locale: "en"}`
            // and the normalised echo are one collation).
            if vs.spec != q.spec {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": "Cannot override a view's default collation",
                    "code": 167_i32,
                    "codeName": "Location167",
                });
            }
            Ok(Some(q.clone()))
        }
    }
}

/// The aggregation stages a view definition may not contain. `where_` is the
/// ns for the error text; `at` is the stage's index for the 167 message.
pub fn validate_view_pipeline(
    pipeline: &[Document],
    ns: &str,
) -> Result<(), (i32, &'static str, String)> {
    for (i, stage) in pipeline.iter().enumerate() {
        let Some((name, _)) = stage.iter().next() else {
            return Err((
                40324,
                "Location40324",
                "Unrecognized pipeline stage name: ''".to_string(),
            ));
        };
        match name.as_str() {
            // mongod's allowed stage set minus the ones views forbid. An
            // unknown stage is the aggregation's 40324.
            "$addFields" | "$bucket" | "$bucketAuto" | "$count" | "$densify" | "$facet"
            | "$fill" | "$geoNear" | "$graphLookup" | "$group" | "$limit" | "$lookup"
            | "$match" | "$project" | "$redact" | "$replaceRoot" | "$replaceWith" | "$sample"
            | "$set" | "$setWindowFields" | "$skip" | "$sort" | "$sortByCount" | "$unionWith"
            | "$unset" | "$unwind" => {}
            "$out" | "$merge" => {
                return Err((
                    167,
                    "Location167",
                    format!(
                        "Invalid pipeline for view {ns} :: caused by :: The aggregation stage {name} in location {i} of the pipeline cannot be used in the view definition of {ns} because it writes to disk"
                    ),
                ));
            }
            "$changeStream" => {
                return Err((
                    167,
                    "Location167",
                    format!(
                        "Invalid pipeline for view {ns} :: caused by :: $changeStream cannot be used in a view definition"
                    ),
                ));
            }
            "$documents" => {
                return Err((
                    73,
                    "Location73",
                    format!(
                        "Invalid pipeline for view {ns} :: caused by :: '$documents' can only be run with database or cluster-level aggregation {{aggregate: 1}}"
                    ),
                ));
            }
            other => {
                return Err((
                    40324,
                    "Location40324",
                    format!("Unrecognized pipeline stage name: '{other}'"),
                ));
            }
        }
    }
    Ok(())
}

/// find over a resolved view: the view pipeline runs first, then the find's
/// filter/sort/skip/limit and projection apply to its output (mongod's
/// order). `$text` cannot ride a view (no text index on the view namespace).
/// The find clauses are applied directly over the resolved documents so the
/// view's collation governs matching and ordering (mongod's rule).
pub struct ViewFindParams<'a> {
    pub filter: Option<&'a Document>,
    pub sort: Option<&'a Document>,
    pub skip: Option<i64>,
    pub limit: Option<i64>,
    pub projection: Option<&'a Document>,
    pub collation: Option<&'a std::sync::Arc<MongodCollator>>,
}

pub fn find_on_view(
    engine: &Engine,
    db: &str,
    coll: &str,
    params: &ViewFindParams<'_>,
    snapshot: Option<&kryptondb_core::DatabaseState>,
) -> Result<Vec<Document>, Document> {
    let Some((source, pipeline)) = resolve_view_chain(engine, db, coll, snapshot)? else {
        return Ok(Vec::new());
    };
    let mut docs = run_pipeline(engine, db, &source, &pipeline, None, None, snapshot)?;
    if let Some(f) = params.filter {
        // mongod: $text on a view has no text index to consult.
        if filter_has_text(f) {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "text index required for $text query (no such collection '{}.{}')",
                    db, coll
                ),
                "code": 27_i32,
                "codeName": "IndexNotFound",
            });
        }
        docs.retain(|d| {
            kryptondb_core::document::matches_collated(
                d,
                f,
                params.collation.as_ref().map(|c| c.as_ref()),
            )
        });
    }
    if let Some(s) = params.sort {
        docs = kryptondb_core::collection::apply_sort_collated(
            docs,
            Some(s),
            params.collation.as_ref().map(|c| c.as_ref()),
        );
    }
    let skip_n = params.skip.unwrap_or(0).clamp(0, 1_000_000) as usize;
    let mut out: Vec<Document> = docs.into_iter().skip(skip_n).collect();
    if let Some(l) = params.limit {
        // mongod: a negative find limit means "close after |limit| results"
        // (single-batch), the truncation is the absolute value either way.
        if l != 0 {
            out.truncate(l.unsigned_abs() as usize);
        }
    }
    let out = apply_projection(out, params.projection);
    Ok(out)
}

fn filter_has_text(filter: &Document) -> bool {
    for (k, v) in filter {
        if k == "$text" {
            return true;
        }
        if k == "$and" || k == "$or" || k == "$nor" {
            if let Bson::Array(arr) = v {
                if arr
                    .iter()
                    .any(|v| v.as_document().map(filter_has_text).unwrap_or(false))
                {
                    return true;
                }
            }
        }
    }
    false
}

/// The reply for a `$changeStream` opened on a view (replica-set probe).
pub fn change_stream_on_view(db: &str, coll: &str) -> Document {
    doc! {
        "ok": 0.0,
        "errmsg": format!("Namespace {}.{} is a view, not a collection", db, coll),
        "code": 166_i32,
        "codeName": "Location166",
    }
}
