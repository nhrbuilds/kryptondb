//! CRUD command execution with cursor pagination, sort, projection.
//!
//! Cursor state lives in `crate::cursors`; aggregation and change streams live
//! in their own command modules. This file owns the document CRUD handlers and
//! the small collection/database stats commands.

use bson::{doc, Bson, Document};

use kryptondb_core::Engine;
use kryptondb_core::EngineError;

use super::common::{
    bind_let, get_batch_size, get_db_from_body, get_more_batch_size, let_bindings,
};
use crate::router::{map_engine_error, map_engine_error_executor};
use crate::session::snapshot_for;

pub use super::aggregation::handle_aggregate;
pub use super::change_stream::change_stream_batch;
pub use super::common::{apply_projection, apply_sort, as_i64};
pub use crate::cursors::{
    ChangeCursor, Cursor, CursorStore, DEFAULT_BATCH, DEFAULT_CURSOR_TTL_SECS, DEFAULT_MAX_CURSORS,
    MAX_BATCH,
};
pub use crate::session::{session_id, wants_snapshot};

/// Parse the command body's `collation` document like mongod: `Ok(None)` =
/// absent or simple collation; a parse error fails the whole command loudly
/// with BadValue (code 2) and the parser's message.
/// A writeErrors entry in mongod's key order: index, code, codeName,
/// errmsg, then any extra fields the mapped error carried. mongod's
/// writeErrors never carry a codeName (probed 9.0.9 across depth, size,
/// duplicate-key and update failures), it is dropped here even when the
/// mapped error had one.
fn write_error_entry(index: i32, mapped: Document) -> Document {
    let mut out = Document::new();
    out.insert("index", Bson::Int32(index));
    for key in ["code", "errmsg"] {
        if let Some(v) = mapped.get(key) {
            out.insert(key, v.clone());
        }
    }
    for (k, v) in mapped {
        if k != "ok" && k != "codeName" && !out.contains_key(k.as_str()) {
            out.insert(k, v);
        }
    }
    out
}

/// The statement's collation, keeping "explicitly simple" apart from "not
/// named": a statement that names `{locale: "simple"}` overrides the
/// collection's default with byte order, it does not inherit it.
pub fn parse_collation(
    body: &Document,
) -> Result<kryptondb_core::collation::CollationChoice, Document> {
    kryptondb_core::collation::parse_statement_collation(body.get_document("collation").ok())
        .map_err(|e| doc! { "ok": 0.0, "errmsg": e, "code": 2_i32, "codeName": "BadValue" })
}

/// Resolve a raw `hint` BSON value (index name, key pattern including
/// `{_id: 1}`, or `{$natural: 1|-1}`) into a concrete `IndexHint`.
/// Returns BadValue (code 2) if the hinted index does not exist.
pub fn resolve_hint_value(
    engine: &Engine,
    db: &str,
    coll: &str,
    hint: &Bson,
) -> Result<kryptondb_core::collection::IndexHint, Document> {
    let bad = || {
        doc! {
            "ok": 0.0,
            "errmsg": "hint provided does not correspond to an existing index",
            "code": 2_i32,
            "codeName": "BadValue",
        }
    };
    if let Bson::Document(key) = hint {
        if key.len() == 1 {
            if let Some(dir) = key.get("$natural") {
                let d = match dir {
                    Bson::Int32(1) | Bson::Int64(1) => Some(false),
                    Bson::Int32(-1) | Bson::Int64(-1) => Some(true),
                    Bson::Double(v) if *v == 1.0 => Some(false),
                    Bson::Double(v) if *v == -1.0 => Some(true),
                    _ => None,
                };
                return match d {
                    Some(descending) => {
                        Ok(kryptondb_core::collection::IndexHint::Natural { descending })
                    }
                    None => Err(bad()),
                };
            }
        }
    }
    // A hidden index does not exist as far as a hint is concerned: mongod
    // answers the same "does not correspond to an existing index" (probed
    // 9.0.9, by name and by key pattern, on find, count, explain and
    // aggregate).
    let indexes: Vec<_> = engine
        .list_indexes(db, coll)
        .into_iter()
        .filter(|i| !i.hidden)
        .collect();
    match hint {
        Bson::String(name) => {
            if let Some(found) = indexes.iter().find(|i| &i.name == name) {
                if found.name == "_id_" {
                    Ok(kryptondb_core::collection::IndexHint::Id)
                } else {
                    Ok(kryptondb_core::collection::IndexHint::Named(
                        found.name.clone(),
                    ))
                }
            } else {
                Err(bad())
            }
        }
        Bson::Document(key) => {
            if let Some(found) = indexes.iter().find(|i| index_key_matches(&i.key, key)) {
                if found.name == "_id_" {
                    Ok(kryptondb_core::collection::IndexHint::Id)
                } else {
                    Ok(kryptondb_core::collection::IndexHint::Named(
                        found.name.clone(),
                    ))
                }
            } else {
                Err(bad())
            }
        }
        _ => Err(bad()),
    }
}

/// Resolve the `hint` field of a command body, returning `Ok(None)` when no
/// hint was supplied or code 2 BadValue if the hint does not match an index.
pub fn resolve_hint(
    engine: &Engine,
    db: &str,
    coll: &str,
    body: &Document,
) -> Result<Option<kryptondb_core::collection::IndexHint>, Document> {
    match body.get("hint") {
        None => Ok(None),
        Some(h) => resolve_hint_value(engine, db, coll, h).map(Some),
    }
}

/// Validate the `hint` option like mongod: an index name, a key pattern
/// (`_id` included), or `{$natural: 1|-1}`. An unknown hint is a BadValue
/// error, never a silent plan choice.
pub fn validate_hint(
    engine: &Engine,
    db: &str,
    coll: &str,
    body: &Document,
) -> Result<(), Document> {
    resolve_hint(engine, db, coll, body).map(|_| ())
}

fn parse_find_bounds(
    engine: &Engine,
    db: &str,
    coll: &str,
    body: &Document,
    filter: Option<&Document>,
) -> Result<Vec<Document>, Document> {
    let mut clauses = Vec::new();
    let hinted_index = body.get("hint").and_then(|hint| {
        engine
            .list_indexes(db, coll)
            .into_iter()
            .find(|index| match hint {
                Bson::String(name) => &index.name == name,
                Bson::Document(key) => index_key_matches(&index.key, key),
                _ => false,
            })
    });
    for (field, ascending_op, descending_op, message) in [
        (
            "min",
            "$gte",
            "$lte",
            "Expected field min to be of type object",
        ),
        (
            "max",
            "$lt",
            "$gt",
            "Expected field max to be of type object",
        ),
    ] {
        if let Some(value) = body.get(field) {
            let Some(bounds) = value.as_document() else {
                return Err(
                    doc! { "ok": 0.0, "errmsg": message, "code": 14_i32, "codeName": "TypeMismatch" },
                );
            };
            for (path, bound) in bounds {
                let mut comparison = Document::new();
                let descending = hinted_index
                    .as_ref()
                    .and_then(|index| index.key.get(path))
                    .and_then(|direction| {
                        direction
                            .as_i32()
                            .or_else(|| direction.as_i64().map(|n| n as i32))
                    })
                    == Some(-1);
                let op = if descending {
                    descending_op
                } else {
                    ascending_op
                };
                comparison.insert(op, bound.clone());
                let mut clause = Document::new();
                clause.insert(path.clone(), Bson::Document(comparison));
                clauses.push(clause);
            }
        }
    }
    if (body.contains_key("min") || body.contains_key("max")) && body.get("hint").is_none() {
        let id_equality = filter.is_some_and(|f| {
            f.len() == 1
                && f.get("_id").is_some_and(|v| {
                    !v.as_document()
                        .is_some_and(|d| d.keys().any(|k| k.starts_with('$')))
                })
        });
        if !id_equality {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": "When using min()/max() a hint of which index to use must be provided",
                "code": 291_i32,
                "codeName": "NoQueryExecutionPlans",
            });
        }
    }
    // MongoDB rejects a range whose lower bound is not before its upper bound
    // in the hinted index's key order (including descending components).
    if let (Some(min), Some(max), Some(index)) = (
        body.get_document("min").ok(),
        body.get_document("max").ok(),
        hinted_index.as_ref(),
    ) {
        let mut order = std::cmp::Ordering::Equal;
        let complete = index.key.iter().all(|(field, direction)| {
            let (Some(lower), Some(upper)) = (min.get(field), max.get(field)) else {
                return false;
            };
            let mut component = kryptondb_core::document::cmp_values_total(lower, upper);
            if direction
                .as_i32()
                .or_else(|| direction.as_i64().map(|n| n as i32))
                == Some(-1)
            {
                component = component.reverse();
            }
            if order == std::cmp::Ordering::Equal {
                order = component;
            }
            true
        });
        if complete && order != std::cmp::Ordering::Less {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": "The value provided for min() does not come before the value provided for max() in the hinted index",
                "code": 51175_i32,
                "codeName": "Location51175",
            });
        }
    }
    Ok(clauses)
}

/// Sort-direction equality: exact Bson match, or numeric equality (1 vs 1.0).
fn dir_eq(a: &Bson, b: &Bson) -> bool {
    a == b
        || match (
            kryptondb_core::document::as_f64(a),
            kryptondb_core::document::as_f64(b),
        ) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        }
}

/// Key-pattern equality: same field order, same directions.
pub fn index_key_matches(a: &Document, b: &Document) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|((ka, va), (kb, vb))| ka == kb && dir_eq(va, vb))
}

pub fn handle_insert(
    engine: &Engine,
    mut body: Document,
    seqs: Vec<(String, Vec<kryptondb_core::raw::StoredDoc>)>,
) -> Document {
    let coll = match body.get("insert") {
        Some(Bson::String(s)) => s.clone(),
        _ => return doc! { "ok": 0.0, "errmsg": "missing collection name", "code": 2_i32 },
    };
    let db = get_db_from_body(&body);
    // The records MOVE into the engine, the wire's own bytes, validated at
    // the message boundary and never parsed: mongod hands the record's
    // bytes straight to the write path. A client that sent its documents in
    // the body array (not a document sequence) pays one encode to store
    // them, the shape mongod's shell clients pay too.
    let mut docs: Vec<kryptondb_core::raw::StoredDoc> = match body.remove("documents") {
        Some(Bson::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for v in arr {
                match v {
                    Bson::Document(d) => match kryptondb_core::raw::StoredDoc::from_document(d) {
                        Some(s) => out.push(s),
                        None => {
                            return doc! { "ok": 0.0, "errmsg": "documents must be objects", "code": 2_i32, "codeName": "BadValue" }
                        }
                    },
                    _ => {
                        return doc! { "ok": 0.0, "errmsg": "documents must be objects", "code": 2_i32, "codeName": "BadValue" }
                    }
                }
            }
            out
        }
        _ => Vec::new(),
    };
    if docs.is_empty() {
        for (name, seq_docs) in seqs {
            if name == "documents" {
                docs.extend(seq_docs);
            }
        }
    }
    if docs.is_empty() {
        return doc! { "ok": 0.0, "errmsg": "missing documents", "code": 2_i32 };
    }
    // mongod's bulk write: `ordered` (default true) stops at the first
    // failure; `false` attempts every document. Either way the reply

    // carries `n` (documents written) and `writeErrors` (per-document
    // failures with their index in the batch).
    let ordered = !matches!(body.get("ordered"), Some(Bson::Boolean(false)));
    match engine.insert_documents_reporting_gated(
        &db,
        &coll,
        docs,
        ordered,
        // mongod's per-command `bypassDocumentValidation`: the validator is
        // skipped for this batch (the size and depth limits still apply).
        matches!(
            body.get("bypassDocumentValidation"),
            Some(Bson::Boolean(true))
        ),
    ) {
        Ok(outcome) => {
            let mut reply = doc! { "n": outcome.inserted as i32 };
            if !outcome.errors.is_empty() {
                let errs: Vec<Bson> = outcome
                    .errors
                    .iter()
                    .map(|(index, e)| {
                        Bson::Document(write_error_entry(
                            *index as i32,
                            map_engine_error(e.clone()),
                        ))
                    })
                    .collect();
                reply.insert("writeErrors", Bson::Array(errs));
            }
            reply.insert("ok", Bson::Double(1.0));
            // The query analyzer: an insert's shape names the documents it
            // carried (probed 9.0.9) and the counters the write produced.
            if engine.query_stats_sampled() {
                let mut parts = Document::new();
                parts.insert("documents", Bson::String("?array<?object>".into()));
                let sample = kryptondb_core::query_stats::Sample {
                    n_inserted: outcome.inserted as u64,
                    keys_inserted: outcome.inserted as u64,
                    ..Default::default()
                };
                let shape = kryptondb_core::query_stats::shape(&db, &coll, "insert", parts);
                engine.record_query_stats(shape, sample);
            }
            reply
        }
        Err(e) => map_engine_error(e),
    }
}

/// A find the byte lane served: a composed wire body, or, for direct
/// callers (`handle`), the same find answered as a parsed reply document.
pub(crate) enum RawFind {
    Bytes(Vec<u8>),
    Doc(Document),
}

/// `find`'s projection refusal, worded and coded the way mongod words it: a
/// mixed inclusion/exclusion projection names the field that contradicted the
/// projection's mode, with a distinct code per direction, and an unsupported
/// `$meta` field is Location17308. Anything else stays a plain BadValue.
fn projection_error_reply(e: String) -> Document {
    if let Some(field) = e.strip_prefix("Unsupported $meta field: ") {
        return doc! {
            "ok": 0.0,
            "errmsg": format!("Unsupported $meta field: {field}"),
            "code": 17308_i32,
            "codeName": "Location17308",
        };
    }
    let (code, code_name) = if e.starts_with("Cannot do exclusion on field ") {
        (31254, "Location31254")
    } else if e.starts_with("Cannot do inclusion on field ") {
        (31253, "Location31253")
    } else {
        (2, "BadValue")
    };
    doc! { "ok": 0.0, "errmsg": e, "code": code, "codeName": code_name }
}

/// The find byte lane, tried before `handle_find` on the wire: the result is
/// composed from the record store's own bytes, mongod's output builder
/// handing `BSONObj`s straight to the message. Every check here mirrors
/// `handle_find`, and any query the byte views cannot serve byte-for-byte
/// answers `None` so the parsed pipeline runs: the safe failure direction,
/// a missed eligibility check costs a fast path, never a wrong answer.
/// The query analyzer: record one execution of a find shape. The
/// analyzer SAMPLES (one query in a hundred, the mongod 9.0 default),
/// so the shape is built only for the queries it keeps.
#[allow(clippy::too_many_arguments)]
fn record_find_shape(
    engine: &Engine,
    db: &str,
    coll: &str,
    filter: Option<&Document>,
    projection: Option<&Document>,
    sort: Option<&Document>,
    docs_returned: usize,
    started: std::time::Instant,
) {
    if !engine.query_stats_sampled() {
        return;
    }
    let mut parts = Document::new();
    if let Some(f) = filter {
        parts.insert("filter", kryptondb_core::query_stats::shape_filter(f));
    }
    if let Some(p) = projection {
        parts.insert(
            "projection",
            kryptondb_core::query_stats::shape_projection(p),
        );
    }
    if let Some(s) = sort {
        parts.insert("sort", s.clone());
    }
    // The plan is asked for the counters mongod reports: the index
    // entries it read and the documents it fetched. Only the sampled
    // queries pay for it.
    let plan = engine.explain_find_in(db, coll, filter, None).ok();
    let sample = kryptondb_core::query_stats::Sample {
        exec_micros: started.elapsed().as_micros() as u64,
        working_millis: started.elapsed().as_millis() as u64,
        docs_returned: docs_returned as u64,
        keys_examined: plan.as_ref().map(|p| p.keys_examined as u64).unwrap_or(0),
        docs_examined: plan.as_ref().map(|p| p.docs_examined as u64).unwrap_or(0),
        has_sort_stage: sort.is_some(),
        ..Default::default()
    };
    let shape = kryptondb_core::query_stats::shape(db, coll, "find", parts);
    engine.record_query_stats(shape, sample);
}

pub(crate) fn find_batch(
    engine: &Engine,
    body: &Document,
    store: &CursorStore,
    byte_lane: bool,
) -> Option<RawFind> {
    // A negative limit is mongod's BadValue, answered by the parsed lane.
    if body.get("limit").and_then(as_i64).is_some_and(|l| l < 0) {
        return None;
    }
    // The byte fast path does not apply explicit index-key bounds. Let the
    // fully validated handler add them to the query predicate.
    if body.contains_key("min") || body.contains_key("max") {
        return None;
    }
    // Options whose reply is built from mutated documents, parsed.
    if body.contains_key("returnKey")
        || body.contains_key("collation")
        || body.get("showRecordId") == Some(&Bson::Boolean(true))
        || body.get("tailable") == Some(&Bson::Boolean(true))
        || body.get("awaitData") == Some(&Bson::Boolean(true))
    {
        return None;
    }
    // A pure include/exclude projection rides this lane: each record's
    // projected bytes are written into the reply, so a projected find
    // never builds a BSON tree. A `$slice`/`$elemMatch`/positional/`$meta`
    // term needs a parsed document beside the record, parsed. An invalid
    // projection (a mixed inclusion and exclusion) falls through to the
    // parsed lane, which answers with mongod's error.
    let projection = match body.get("projection").and_then(|v| v.as_document()) {
        Some(p) => {
            if kryptondb_core::document::validate_projection(p).is_err() {
                return None;
            }
            let parsed = kryptondb_core::collection::parse_projection(p);
            if !parsed.is_pure() {
                return None;
            }
            Some(std::sync::Arc::new(parsed))
        }
        None => None,
    };
    // A `$meta` sort needs the parsed machinery (and its validation).
    if let Some(Bson::Document(s)) = body.get("sort") {
        if s.iter()
            .any(|(_, v)| matches!(v, Bson::Document(m) if m.contains_key("$meta")))
        {
            return None;
        }
    }
    let coll = body.get("find")?.as_str()?.to_string();
    let db = get_db_from_body(body);
    // The full validation pass runs in handle_find; an invalid query must
    // fall through to it so the reply carries mongod's error.
    let hint = resolve_hint(engine, &db, &coll, body).ok()?;
    let vars = let_bindings(body);
    let filter = body.get("filter").and_then(|v| {
        if let Bson::Document(d) = v {
            Some(bind_let(d, &vars))
        } else {
            None
        }
    });
    if let Some(f) = &filter {
        if kryptondb_core::document::validate_filter(f).is_err() {
            return None;
        }
    }
    let sort = body.get("sort").and_then(|v| v.as_document()).cloned();
    if let Some(s) = &sort {
        if kryptondb_core::document::validate_sort(s).is_err() {
            return None;
        }
    }
    let snapshot = snapshot_for(engine, body, &db);
    // A view translates to a pipeline, parsed.
    if super::views::resolve_view_chain(engine, &db, &coll, snapshot.as_deref())
        .ok()?
        .is_some()
    {
        return None;
    }
    // The query analyzer times the query it records.
    let lane_started = std::time::Instant::now();
    let raw_limit = body.get("limit").and_then(as_i64);
    let single_batch = raw_limit.is_some_and(|v| v < 0)
        || matches!(body.get("singleBatch"), Some(Bson::Boolean(true)));
    let limit = raw_limit.map(|v| v.abs());
    let skip = body.get("skip").and_then(as_i64);
    // The bounded lane hands skip and limit to the engine, exactly like the
    // parsed limit lane; the materialized lane fetches everything and
    // post-processes.
    //
    // EVERY positive limit rides the bounded lane. The lane used to be
    // capped at one batch, so a limit above it walked the whole collection
    // and truncated afterwards: `limit(100000)` over a 500k collection
    // fetched 500,000 records to answer 100,000, and the first batch
    // arrived 200 ms late. The engine's lanes all stop at the limit and
    // apply the skip themselves, so the cap bought nothing but the walk.
    let bounded_limit = limit.filter(|l| *l > 0);
    let (lane_limit, lane_skip) = match bounded_limit {
        Some(_) => (bounded_limit, skip),
        None => (None, None),
    };
    // A covered / index-only find: the projection keeps one indexed field
    // with `_id` out, so the documents are built from the index's own keys
    // and no record is read. The lane declines for anything it cannot answer
    // exactly (a numeric field among them: the numeric key is type-erased),
    // and the fetch lane below answers.
    // A sort is the sort's business, not the index walk's: a covered lane
    // answers in index order, so a sorted query stays on the fetch lane.
    if let (Some(f), Some(p)) = (filter.as_ref(), projection.as_deref()) {
        if let Ok(Some((docs, _counts))) = engine.find_covered_bytes_hinted_in(
            &db,
            &coll,
            f,
            p,
            limit,
            skip,
            sort.as_ref(),
            snapshot.as_deref(),
            hint.as_ref(),
        ) {
            record_find_shape(
                engine,
                &db,
                &coll,
                filter.as_ref(),
                body.get_document("projection").ok(),
                sort.as_ref(),
                docs.len(),
                lane_started,
            );
            // The covered lane answers with each document's own BYTES, so the
            // reply is composed from them and the rest rides a bytes cursor:
            // no `Document` per result and no second encode.
            let batch_size = get_batch_size(body);
            let covered_ns = format!("{db}.{coll}");
            let mut docs = docs;
            // The first batch is bounded by bytes as well as by the
            // document cap: a batch that composed a reply past the wire cap
            // could not be sent at all.
            let take = super::common::batch_len_bytes(&docs, batch_size);
            if !single_batch && docs.len() > take {
                let rest = docs.split_off(take);
                let Some(id) = store.store_in_bytes(&covered_ns, rest) else {
                    return Some(RawFind::Doc(super::common::cursor_limit_reply()));
                };
                if let Some(sid) = session_id(body).as_deref() {
                    store.tag_lsid(id, sid);
                }
                return Some(RawFind::Bytes(super::common::compose_cursor_batch_bytes(
                    &docs,
                    id,
                    &covered_ns,
                    "firstBatch",
                )));
            }
            if single_batch {
                docs.truncate(MAX_BATCH);
            }
            return Some(RawFind::Bytes(super::common::compose_cursor_batch_bytes(
                &docs,
                0,
                &covered_ns,
                "firstBatch",
            )));
        }
    }
    let mut arcs = engine
        .find_arcs_hinted_in(
            &db,
            &coll,
            filter.as_ref(),
            lane_limit,
            lane_skip,
            sort.as_ref(),
            snapshot.as_deref(),
            hint.as_ref(),
        )
        .ok()??;
    if lane_limit.is_none() {
        let skip_count = skip.unwrap_or(0).clamp(0, 1_000_000) as usize;
        if skip_count > 0 {
            arcs.drain(..skip_count.min(arcs.len()));
        }
        if let Some(l) = limit.filter(|l| *l > 0) {
            arcs.truncate(l as usize);
        }
    }
    let ns = format!("{db}.{coll}");
    // The query analyzer: the byte lane is the common find, so the
    // analyzer sees it here too.
    record_find_shape(
        engine,
        &db,
        &coll,
        filter.as_ref(),
        body.get_document("projection").ok(),
        sort.as_ref(),
        arcs.len(),
        lane_started,
    );
    // The first batch is bounded by bytes as well as by the document cap
    // (see the covered lane above): what does not fit rides the cursor.
    let batch_size = get_batch_size(body);
    let take = super::common::batch_len_records(&arcs, batch_size);
    if !single_batch && arcs.len() > take {
        let no_cursor_timeout = matches!(body.get("noCursorTimeout"), Some(Bson::Boolean(true)));
        if byte_lane {
            // The cursor keeps the records themselves: the next batch is
            // composed from their bytes too, the way mongod writes a batch
            // it already holds. A projection rides along, so each drained
            // batch is projected as it is composed.
            let rest = arcs.split_off(take);
            let stored = match &projection {
                Some(p) if no_cursor_timeout => {
                    store.store_in_arcs_projected_no_timeout(&ns, rest, p.clone())
                }
                Some(p) => store.store_in_arcs_projected(&ns, rest, p.clone()),
                None if no_cursor_timeout => store.store_in_arcs_no_timeout(&ns, rest),
                None => store.store_in_arcs(&ns, rest),
            };
            let Some(id) = stored else {
                return Some(RawFind::Doc(super::common::cursor_limit_reply()));
            };
            if let Some(sid) = session_id(body).as_deref() {
                store.tag_lsid(id, sid);
            }
            return Some(RawFind::Bytes(super::common::compose_cursor_batch(
                &arcs,
                id,
                &ns,
                "firstBatch",
                projection.as_deref(),
            )));
        }
        // Direct callers ride the usual builder, which pages into the cursor
        // store exactly as before, cursor options included.
        let docs = arcs
            .iter()
            .map(|a| match projection.as_deref() {
                Some(p) => kryptondb_core::collection::project_stored_document(a.as_bytes(), p),
                None => a.parse().clone(),
            })
            .collect();
        return Some(RawFind::Doc(build_find_reply(
            docs,
            single_batch,
            batch_size,
            &ns,
            store,
            no_cursor_timeout,
            session_id(body).as_deref(),
        )));
    }
    if single_batch {
        arcs.truncate(MAX_BATCH);
    }
    if byte_lane {
        Some(RawFind::Bytes(super::common::compose_cursor_batch(
            &arcs,
            0,
            &ns,
            "firstBatch",
            projection.as_deref(),
        )))
    } else {
        let docs = arcs
            .iter()
            .map(|a| match projection.as_deref() {
                Some(p) => kryptondb_core::collection::project_stored_document(a.as_bytes(), p),
                None => a.parse().clone(),
            })
            .collect();
        Some(RawFind::Doc(build_find_reply(
            docs,
            single_batch,
            get_batch_size(body),
            &ns,
            store,
            false,
            None,
        )))
    }
}

/// A `{$natural: 1|-1}` sort: the insertion order, which no index serves.
fn sort_is_natural(sort: &Document) -> bool {
    sort.len() == 1 && sort.contains_key("$natural")
}

/// mongod's SKIP stage, in the place it sits: between the fetch and the
/// scan (`LIMIT>FETCH>SKIP>IXSCAN`, probed 9.0.9), so the scan's keys are
/// read and the skipped ones dropped before a document is fetched. A stage
/// with no input stage (a COLLSCAN) is wrapped whole.
fn with_skip_stage(stage: Document, skip: Option<i64>) -> Document {
    let Some(n) = skip else {
        return stage;
    };
    let mut out = stage;
    match out.remove("inputStage") {
        Some(Bson::Document(input)) => {
            out.insert(
                "inputStage",
                doc! { "stage": "SKIP", "skipAmount": n, "inputStage": input },
            );
            out
        }
        _ => doc! { "stage": "SKIP", "skipAmount": n, "inputStage": out },
    }
}

pub fn handle_find(engine: &Engine, body: &Document, store: &CursorStore) -> Document {
    // The query analyzer times the query it records.
    let started = std::time::Instant::now();
    let coll = match body.get("find") {
        Some(Bson::String(s)) => s.clone(),
        _ => return doc! { "ok": 0.0, "errmsg": "missing collection", "code": 2_i32 },
    };
    let db = get_db_from_body(body);
    // mongod refuses a negative limit (code 2, BadValue). It used to be read
    // as "one batch, close the cursor"; `singleBatch: true` is the option
    // that asks for that.
    if body.get("limit").and_then(as_i64).is_some_and(|l| l < 0) {
        return doc! {
            "ok": 0.0,
            "errmsg": "limit must be non-negative",
            "code": 2_i32, "codeName": "BadValue",
        };
    }
    // Tailable options, validated like mongod (probe 16): awaitData needs
    // tailable, tailable refuses singleBatch and any sort but {$natural: 1},
    // and a tailable cursor demands a capped collection.
    let tailable = matches!(body.get("tailable"), Some(Bson::Boolean(true)));
    let await_data = matches!(body.get("awaitData"), Some(Bson::Boolean(true)));
    let raw_limit_early = body.get("limit").and_then(as_i64);
    let single_batch_early = raw_limit_early.is_some_and(|v| v < 0)
        || matches!(body.get("singleBatch"), Some(Bson::Boolean(true)));
    if await_data && !tailable {
        return doc! {
            "ok": 0.0,
            "errmsg": "Cannot set 'awaitData' without also setting 'tailable'",
            "code": 9_i32, "codeName": "FailedToParse",
        };
    }
    if tailable {
        if single_batch_early {
            return doc! {
                "ok": 0.0,
                "errmsg": "cannot use tailable option with the 'singleBatch' option",
                "code": 2_i32, "codeName": "BadValue",
            };
        }
        if let Some(s) = body.get("sort").and_then(|v| v.as_document()) {
            let natural_ascending = s.len() == 1
                && s.contains_key("$natural")
                && !kryptondb_core::collection::natural_dir_is_negative(s.get("$natural"));
            if !natural_ascending {
                return doc! {
                    "ok": 0.0,
                    "errmsg": "cannot use tailable option with a sort other than {$natural: 1}",
                    "code": 2_i32, "codeName": "BadValue",
                };
            }
        }
        if !engine.is_capped(&db, &coll) {
            return doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "error processing query: ns={db}.{coll}Tree: $and\\nSort: {{}}\\nProj: {{}}\\n tailable cursor requested on non capped collection"
                ),
                "code": 2_i32, "codeName": "BadValue",
            };
        }
    }
    let collation = match parse_collation(body) {
        Ok(c) => c,
        Err(reply) => return reply,
    };
    // `$text` has placement rules of its own (one clause per query, none
    // under `$nor`, none beside a `$natural` sort or a hint), and they come
    // before the hint is looked up: a bogus hint beside a `$text` clause is
    // refused as a hint, not as an unknown index.
    // A view answers `$text` with its own 27, which names the view, so it is
    // left to the view path below.
    let target_is_view = engine.view_spec_of(&db, &coll, None).is_some();
    if let Some(Bson::Document(filter)) = body.get("filter").filter(|_| !target_is_view) {
        let sort_is_natural = body
            .get("sort")
            .and_then(|v| v.as_document())
            .is_some_and(sort_is_natural);
        let placement = kryptondb_core::text::TextPlacement {
            natural_sort: sort_is_natural,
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
    let hint = match resolve_hint(engine, &db, &coll, body) {
        Ok(h) => h,
        Err(reply) => return reply,
    };
    let vars = let_bindings(body);
    let mut filter = body.get("filter").and_then(|v| {
        if let Bson::Document(d) = v {
            Some(bind_let(d, &vars))
        } else {
            None
        }
    });
    let bounds = match parse_find_bounds(engine, &db, &coll, body, filter.as_ref()) {
        Ok(bounds) => bounds,
        Err(reply) => return reply,
    };
    if !bounds.is_empty() {
        let mut clauses = vec![Bson::Document(filter.take().unwrap_or_default())];
        clauses.extend(bounds.into_iter().map(Bson::Document));
        filter = Some(doc! { "$and": clauses });
    }
    let raw_limit = body.get("limit").and_then(as_i64);
    // A negative limit (or singleBatch:true) means "one batch, close cursor".
    let single_batch = raw_limit.is_some_and(|v| v < 0)
        || matches!(body.get("singleBatch"), Some(Bson::Boolean(true)));
    let limit = raw_limit.map(|v| v.abs());
    let skip = body.get("skip").and_then(as_i64);
    let mut sort = body.get("sort").and_then(|v| {
        if let Bson::Document(d) = v {
            Some(d.clone())
        } else {
            None
        }
    });
    if sort.is_none() && (body.contains_key("min") || body.contains_key("max")) {
        sort = body.get("hint").and_then(|hint| {
            engine
                .list_indexes(&db, &coll)
                .into_iter()
                .find(|index| match hint {
                    Bson::String(name) => &index.name == name,
                    Bson::Document(key) => index_key_matches(&index.key, key),
                    _ => false,
                })
                .map(|index| index.key)
        });
    }
    let projection = body.get("projection").and_then(|v| {
        if let Bson::Document(d) = v {
            Some(d.clone())
        } else {
            None
        }
    });
    let return_key = matches!(body.get("returnKey"), Some(Bson::Boolean(true)));
    let show_record_id = matches!(body.get("showRecordId"), Some(Bson::Boolean(true)));
    let no_cursor_timeout = matches!(body.get("noCursorTimeout"), Some(Bson::Boolean(true)));
    // Probing mongod 9.0.9: `find` accepts allowDiskUse with or without a
    // sort (unlike aggregate's $sort spill rule); it is a hint, not an error.
    let mut projection = projection;
    let mut find_meta = projection
        .as_ref()
        .map(projection_meta_kinds)
        .unwrap_or_default();
    // mongod omits `indexKey` (and falls back to the rest of the projection)
    // when no index serves the query, rather than returning empty documents.
    if find_meta.index_key
        && meta_chosen_index(engine, &db, &coll, sort.as_ref(), filter.as_ref()).is_none()
    {
        if let Some(p) = projection.as_mut() {
            *p = strip_index_key_meta(p);
        }
        find_meta = projection
            .as_ref()
            .map(projection_meta_kinds)
            .unwrap_or_default();
    }
    // returnKey: the index key fields and _id, when an index serves the query.
    if return_key {
        if let Some(i) = meta_chosen_index(engine, &db, &coll, sort.as_ref(), filter.as_ref()) {
            let mut p = Document::new();
            p.insert("_id", 1_i32);
            for field in i.key.keys() {
                p.insert(field.clone(), 1_i32);
            }
            projection = Some(p);
            find_meta = FindMeta::default();
        }
    }
    if find_meta.sort_key && sort.is_none() {
        return doc! {
            "ok": 0.0,
            "errmsg": "cannot use sortKey $meta projection without a sort",
            "code": 2_i32,
            "codeName": "BadValue",
        };
    }
    if let Some(f) = &filter {
        if let Err(e) = kryptondb_core::document::validate_filter(f) {
            // A $where script that does not parse is mongod's JSInterpreterFailure.
            if kryptondb_core::js::is_js_error(&e) {
                return doc! { "ok": 0.0, "errmsg": e, "code": 139_i32, "codeName": "JSInterpreterFailure" };
            }
            return crate::commands::common::filter_error_reply(e);
        }
    }
    if let Some(s) = &sort {
        if let Err(e) = kryptondb_core::document::validate_sort(s) {
            return doc! { "ok": 0.0, "errmsg": e, "code": 2_i32, "codeName": "BadValue" };
        }
        // mongod refuses a `$natural` sort with the near family (probed
        // 9.0.9, code 2): the two orders are exclusive. The refusal comes
        // BEFORE the index rule -- a collection without a geospatial index
        // answers it too.
        if sort_is_natural(s)
            && filter
                .as_ref()
                .map(kryptondb_core::document::filter_has_near_operator)
                .unwrap_or(false)
        {
            return doc! {
                "ok": 0.0,
                "errmsg": "geoNear expression not allowed with $natural sort order",
                "code": 2_i32,
                "codeName": "BadValue",
            };
        }
        // A sort by the text score only exists when the query searches for
        // it (probed 9.0.9: 40218).
        if sort_needs_text_score(s) && !filter.as_ref().map(filter_has_text).unwrap_or(false) {
            return doc! {
                "ok": 0.0,
                "errmsg": "query requires text score metadata, but it is not available",
                "code": 40218_i32,
                "codeName": "Location40218",
            };
        }
    }
    if let Some(p) = &projection {
        if let Err(e) = kryptondb_core::document::validate_projection(p) {
            return projection_error_reply(e);
        }
        // The text score only exists when the query searches for it.
        if projection_needs_text_score(p) && !filter.as_ref().map(filter_has_text).unwrap_or(false)
        {
            return doc! {
                "ok": 0.0,
                "errmsg": "query requires text score metadata, but it is not available",
                "code": 40218_i32,
                "codeName": "Location40218",
            };
        }
    }
    let batch_size = get_batch_size(body);
    let ns = format!("{}.{}", db, coll);
    let snapshot = snapshot_for(engine, body, &db);
    // A VIEW: the find translates to the view's pipeline plus the find
    // clauses, and the view's collation cannot be overridden (mongod 167).
    let view_chain = match super::views::resolve_view_chain(engine, &db, &coll, snapshot.as_deref())
    {
        Ok(v) => v,
        Err(reply) => return reply,
    };
    if view_chain.is_some() {
        let view = match snapshot.as_deref() {
            Some(s) => engine.view_spec_in_snapshot(&db, &coll, s),
            None => engine.view_spec_of(&db, &coll, None),
        };
        let effective = match view {
            Some(v) => match super::views::view_read_collation(&v, &collation) {
                Ok(c) => c,
                Err(reply) => return reply,
            },
            None => engine.effective_collation(&db, &coll, snapshot.as_deref(), &collation),
        };
        let docs = match super::views::find_on_view(
            engine,
            &db,
            &coll,
            &super::views::ViewFindParams {
                filter: filter.as_ref(),
                sort: sort.as_ref(),
                skip,
                limit,
                projection: projection.as_ref(),
                collation: effective.as_ref(),
            },
            snapshot.as_deref(),
        ) {
            Ok(d) => d,
            Err(reply) => return reply,
        };
        return build_find_reply(
            docs,
            single_batch,
            batch_size,
            &ns,
            store,
            no_cursor_timeout,
            session_id(body).as_deref(),
        );
    }
    // The query's collation wins; the collection's default applies otherwise.
    let effective = engine.effective_collation(&db, &coll, snapshot.as_deref(), &collation);
    // A projection carrying AGGREGATION EXPRESSIONS (`{s: {$add: ["$a","$b"]}}`)
    // is COMPUTED per document, from the source document, and only then
    // projected. mongod accepts the form in a find; this server refused it
    // outright ("projection value for s must be 0/1"), which broke real
    // driver code. The general lanes take a 0/1 projection (and the indexed
    // lane applies it inside the engine), so this shape rides a dedicated
    // path: read, sort, page, compute, project.
    if let Some(raw) = projection.as_ref() {
        let computed = kryptondb_core::document::projection_expressions(raw);
        if !computed.is_empty() {
            let mut plain = raw.clone();
            for (path, _) in &computed {
                plain.insert(path.clone(), Bson::Int32(1));
            }
            let natural = sort
                .as_ref()
                .filter(|s| s.len() == 1 && s.contains_key("$natural"));
            let fetched = match engine.find_all_documents_collated_hinted_in(
                &db,
                &coll,
                filter.as_ref(),
                snapshot.as_deref(),
                &collation,
                hint.as_ref(),
            ) {
                Ok(d) => d,
                Err(
                    kryptondb_core::EngineError::DatabaseNotFound(_)
                    | kryptondb_core::EngineError::CollectionNotFound(_, _),
                ) => Vec::new(),
                Err(e) => return map_engine_error(e),
            };
            // A blocking sort over the whole match set is bounded by the
            // same per-operation budget the aggregation stages use (292),
            // because this engine never spills to disk.
            if sort.is_some() && natural.is_none() {
                if let Err(e) = check_blocking_sort_budget(&fetched) {
                    return map_engine_error(e);
                }
            }
            let ordered = match natural {
                Some(s) => engine.sort_natural(
                    &db,
                    &coll,
                    fetched,
                    kryptondb_core::collection::natural_dir_is_negative(s.get("$natural")),
                    snapshot.as_deref(),
                ),
                None => kryptondb_core::collection::apply_sort_collated(
                    fetched,
                    sort.as_ref(),
                    effective.as_deref(),
                ),
            };
            let skip_n = skip.unwrap_or(0).clamp(0, 1_000_000) as usize;
            let mut docs: Vec<Document> = ordered.into_iter().skip(skip_n).collect();
            if let Some(l) = limit.filter(|l| *l > 0) {
                docs.truncate(l as usize);
            }
            for d in docs.iter_mut() {
                for (path, expr) in &computed {
                    let value = match kryptondb_core::expression::eval_expression(d, expr) {
                        Ok(v) => v,
                        Err(message) => {
                            let (code, code_name) =
                                match super::aggregation::expression_error_code(&message) {
                                    Some((c, n)) => (c, n),
                                    None => (168, "Location168"),
                                };
                            return doc! {
                                "ok": 0.0,
                                "errmsg": format!(
                                    "Executor error during find command :: caused by :: {message}"
                                ),
                                "code": code,
                                "codeName": code_name,
                            };
                        }
                    };
                    if let Err(message) = kryptondb_core::document::set_dotted(d, path, value) {
                        return doc! {
                            "ok": 0.0,
                            "errmsg": format!(
                                "Executor error during find command :: caused by :: {message}"
                            ),
                            "code": 2_i32,
                            "codeName": "BadValue",
                        };
                    }
                }
            }
            let projected = match &projection {
                Some(_) => kryptondb_core::collection::project_docs_with_filter(
                    docs,
                    &plain,
                    filter.as_ref(),
                ),
                None => docs,
            };
            return build_find_reply(
                projected,
                single_batch,
                batch_size,
                &ns,
                store,
                no_cursor_timeout,
                session_id(body).as_deref(),
            );
        }
    }
    // A find without an explicit limit must still return every match across
    // getMore batches, so materialize the full result set (engine's find caps a
    // single batch at 10k). With a small limit the indexed path stays in use.
    let docs_res = match limit {
        Some(l) if l > 0 && l as usize <= MAX_BATCH => engine.find_with_opts_hinted_in(
            &db,
            &coll,
            filter.as_ref(),
            Some(l),
            skip,
            sort.as_ref(),
            if find_meta.any() {
                None
            } else {
                projection.as_ref()
            },
            snapshot.as_deref(),
            &collation,
            hint.as_ref(),
        ),
        _ => {
            // mongod serves a sorted find from the index itself (a backward
            // scan for descending), so the tie order is the index walk's,
            // an equal-key leaf's records come back REVERSED, which no
            // stable in-memory sort reproduces. Ride the ordered walk when
            // one can serve the whole query (skip included); only a sort no
            // index can serve materializes and sorts in memory.
            let served_by_index = match sort
                .as_ref()
                .filter(|s| hint.is_none() && !s.contains_key("$natural"))
            {
                Some(sort_doc) => engine
                    .find_sorted_via_index_in(
                        &db,
                        &coll,
                        filter.as_ref(),
                        skip,
                        sort_doc,
                        snapshot.as_deref(),
                        effective.as_ref(),
                    )
                    .ok()
                    .flatten()
                    .map(|mut ordered| {
                        if let Some(l) = limit.filter(|l| *l > 0) {
                            ordered.truncate(l as usize);
                        }
                        ordered
                    }),
                None => None,
            };
            match served_by_index {
                Some(ordered) => Ok(ordered),
                None => {
                    // The byte lane: a sort no index serves orders the record
                    // handles by their encoded keys, and the documents
                    // materialize afterwards, the sort never builds a
                    // Document to compare one. A collation (query or
                    // collection default), a `$meta` term and `$natural`
                    // stay on the parsed path below.
                    let byte_lane = match sort
                        .as_ref()
                        .filter(|s| hint.is_none() && !s.contains_key("$natural"))
                    {
                        Some(s) => engine
                            .find_sorted_arcs_in(
                                &db,
                                &coll,
                                filter.as_ref(),
                                s,
                                snapshot.as_deref(),
                                effective.as_ref(),
                            )
                            .ok()
                            .flatten(),
                        None => None,
                    };
                    if let Some(arcs) = byte_lane {
                        let skip_n = skip.unwrap_or(0).clamp(0, 1_000_000) as usize;
                        let mut paged: Vec<Document> = arcs
                            .into_iter()
                            .skip(skip_n)
                            .map(|d| d.parse().clone())
                            .collect();
                        if let Some(l) = limit.filter(|l| *l > 0) {
                            paged.truncate(l as usize);
                        }
                        Ok(paged)
                    } else {
                        engine
                            .find_all_documents_collated_hinted_in(
                                &db,
                                &coll,
                                filter.as_ref(),
                                snapshot.as_deref(),
                                &collation,
                                hint.as_ref(),
                            )
                            .and_then(
                                |all| -> Result<Vec<Document>, kryptondb_core::EngineError> {
                                    // {$natural: 1|-1} orders by the insertion sequence,
                                    // resolved through the collection's sequence map, like the
                                    // engine's own find paths.
                                    let natural = sort
                                        .as_ref()
                                        .filter(|s| s.len() == 1 && s.contains_key("$natural"));
                                    // A blocking in-memory sort on a large candidate
                                    // set is bounded by the same per-operation
                                    // budget the aggregation stages use: kryptondb
                                    // never spills, so an unindexed sort that would
                                    // not fit fails with the sorter's 292 instead of
                                    // exhausting memory.
                                    if sort.is_some() && natural.is_none() {
                                        crate::commands::crud::check_blocking_sort_budget(&all)?;
                                    }
                                    let sorted = match natural {
                                        Some(s) => engine.sort_natural(
                                            &db,
                                            &coll,
                                            all,
                                            kryptondb_core::collection::natural_dir_is_negative(
                                                s.get("$natural"),
                                            ),
                                            snapshot.as_deref(),
                                        ),
                                        None => kryptondb_core::collection::apply_sort_collated(
                                            all,
                                            sort.as_ref(),
                                            effective.as_deref(),
                                        ),
                                    };
                                    let skip_n = skip.unwrap_or(0).clamp(0, 1_000_000) as usize;
                                    let mut paged: Vec<Document> =
                                        sorted.into_iter().skip(skip_n).collect();
                                    if let Some(l) = limit.filter(|l| *l > 0) {
                                        paged.truncate(l as usize);
                                    }
                                    Ok(paged)
                                },
                            )
                    }
                }
            }
        }
    };
    // The indexed path already applied the projection (with positional-$
    // support); only the materialized path needs it here. Projecting twice
    // would double-slice arrays and drop positional results.
    let mut docs = match docs_res {
        Ok(d) => d,
        Err(
            kryptondb_core::EngineError::DatabaseNotFound(_)
            | kryptondb_core::EngineError::CollectionNotFound(_, _),
        ) => Vec::new(),
        // mongod reports the query through its plan enumerator, which echoes
        // the command's namespace, sort and projection (probed 9.0.9).
        Err(kryptondb_core::EngineError::GeoNearPlan(refusal)) => {
            return doc! {
                "ok": 0.0,
                "errmsg": kryptondb_core::geo::geo_near_plan_refusal(
                    &format!("{db}.{coll}"),
                    &refusal.field,
                    refusal.max_distance,
                    refusal.near_sphere,
                    sort.as_ref(),
                    projection.as_ref(),
                    None,
                ),
                "code": 291_i32,
                "codeName": "NoQueryExecutionPlans",
            }
        }
        Err(e) => return map_engine_error(e),
    };
    if find_meta.any() {
        inject_find_meta(
            engine,
            &db,
            &coll,
            &mut docs,
            sort.as_ref(),
            filter.as_ref(),
            find_meta,
        );
    }
    if let Some(p) = projection.as_ref() {
        if find_meta.any()
            || !matches!(
                limit,
                Some(l) if l > 0 && l as usize <= MAX_BATCH
            )
        {
            // Filter-aware so positional `arr.$` projections resolve against
            // the query, exactly like the engine's indexed path.
            docs = kryptondb_core::collection::project_docs_with_filter(docs, p, filter.as_ref());
        }
    }
    strip_text_score(&mut docs);
    // TAILABLE: the cursor NEVER closes, the first batch carries the
    // open-time matches, the stored tail cursor drains the rest and then
    // every later insert past the high-water sequence (probe 16: a tailable
    // find whose result fits one batch still returns cursor id != 0).
    if tailable {
        let (first, pending) = if docs.len() > batch_size {
            docs.split_at(batch_size)
        } else {
            (docs.as_slice(), &[][..])
        };
        let hi = engine.insert_high_water(&db, &coll).unwrap_or(0);
        let Some(id) = store.store_tail(
            &ns,
            engine
                .collection_uuid(&db, &coll)
                .unwrap_or_default()
                .as_str(),
            filter.clone(),
            pending.to_vec(),
            hi,
            await_data,
            effective.clone(),
        ) else {
            return super::common::cursor_limit_reply();
        };
        let batch: Vec<Bson> = first.iter().cloned().map(Bson::Document).collect();
        return doc! {
            "cursor": { "id": id, "ns": ns, "firstBatch": Bson::Array(batch) },
            "ok": 1.0,
        };
    }
    if show_record_id {
        for d in docs.iter_mut() {
            if let Some(id) = d.get("_id").cloned() {
                if let Some(seq) = engine.record_id(&db, &coll, &id) {
                    d.insert("$recordId", Bson::Int64(seq as i64));
                }
            }
        }
    }
    // The query analyzer (MongoDB 9.0's queryStats stage): the analyzer
    // samples, so the shape is built only for the queries it keeps.
    record_find_shape(
        engine,
        &db,
        &coll,
        filter.as_ref(),
        projection.as_ref(),
        sort.as_ref(),
        docs.len(),
        started,
    );
    build_find_reply(
        docs,
        single_batch,
        batch_size,
        &ns,
        store,
        no_cursor_timeout,
        session_id(body).as_deref(),
    )
}

/// The cursor reply for a materialized find result (shared with the view
/// translation).
fn build_find_reply(
    mut docs: Vec<Document>,
    single_batch: bool,
    batch_size: usize,
    ns: &str,
    store: &CursorStore,
    no_cursor_timeout: bool,
    lsid: Option<&str>,
) -> Document {
    if single_batch {
        docs.truncate(MAX_BATCH);
        let batch: Vec<Bson> = docs.into_iter().map(Bson::Document).collect();
        return doc! { "cursor": { "id": 0_i64, "ns": ns, "firstBatch": Bson::Array(batch) }, "ok": 1.0 };
    }
    // The batch is bounded by bytes as well as by the document cap, so the
    // reply can always be encoded (a batch past the wire cap has no frame).
    let take = super::common::batch_len_docs(&docs, batch_size);
    if docs.len() > take {
        let first: Vec<Document> = docs.drain(..take).collect();
        let stored = if no_cursor_timeout {
            store.store_in_no_timeout(ns, docs)
        } else {
            store.store_in(ns, docs)
        };
        let Some(id) = stored else {
            return super::common::cursor_limit_reply();
        };
        // Session expiry kills this cursor even with noCursorTimeout.
        if let Some(sid) = lsid {
            store.tag_lsid(id, sid);
        }
        let batch: Vec<Bson> = first.into_iter().map(Bson::Document).collect();
        return doc! { "cursor": { "id": id, "ns": ns, "firstBatch": Bson::Array(batch) }, "ok": 1.0 };
    }
    let batch: Vec<Bson> = docs.into_iter().map(Bson::Document).collect();
    doc! { "cursor": { "id": 0_i64, "ns": ns, "firstBatch": Bson::Array(batch) }, "ok": 1.0 }
}

#[derive(Default, Clone, Copy)]
struct FindMeta {
    sort_key: bool,
    index_key: bool,
}

impl FindMeta {
    fn any(&self) -> bool {
        self.sort_key || self.index_key
    }
}

fn projection_meta_kinds(projection: &Document) -> FindMeta {
    fn walk(v: &Bson, out: &mut FindMeta) {
        match v {
            Bson::Document(d) => {
                if d.len() == 1 {
                    if let Some(Bson::String(field)) = d.get("$meta") {
                        match field.as_str() {
                            "sortKey" => out.sort_key = true,
                            "indexKey" => out.index_key = true,
                            _ => {}
                        }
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
    let mut out = FindMeta::default();
    for (_, v) in projection {
        walk(v, &mut out);
    }
    out
}

fn lookup_path(doc: &Document, path: &str) -> Option<Bson> {
    let mut cur = doc.get(path.split('.').next()?)?;
    for part in path.split('.').skip(1) {
        cur = match cur {
            Bson::Document(inner) => inner.get(part)?,
            Bson::Array(items) => items.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur.clone())
}

fn meta_chosen_index(
    engine: &Engine,
    db: &str,
    coll: &str,
    sort: Option<&Document>,
    filter: Option<&Document>,
) -> Option<kryptondb_core::collection::IndexInfo> {
    let indexes = engine.list_indexes(db, coll);
    let key_matches = |key: &Document| -> bool {
        sort.is_some_and(|s| {
            key.len() == s.len()
                && key.iter().zip(s.iter()).all(|((k, d), (sk, sd))| {
                    k == sk
                        && match (
                            kryptondb_core::document::as_f64(d),
                            kryptondb_core::document::as_f64(sd),
                        ) {
                            (Some(a), Some(b)) => a == b,
                            _ => false,
                        }
                })
        })
    };
    indexes
        .iter()
        .find(|i| key_matches(&i.key))
        .cloned()
        .or_else(|| {
            filter
                .and_then(|f| {
                    indexes.iter().find(|i| {
                        i.key
                            .keys()
                            .next()
                            .is_some_and(|first| f.contains_key(first))
                            && i.key
                                .values()
                                .all(|v| kryptondb_core::document::as_f64(v).is_some())
                    })
                })
                .cloned()
        })
}

fn is_index_key_meta(v: &Bson) -> bool {
    matches!(v, Bson::Document(d) if d.len() == 1
        && d.get("$meta").and_then(|m| m.as_str()) == Some("indexKey"))
}

fn strip_index_key_meta(projection: &Document) -> Document {
    projection
        .iter()
        .filter(|(_, v)| !is_index_key_meta(v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn inject_find_meta(
    engine: &Engine,
    db: &str,
    coll: &str,
    docs: &mut [Document],
    sort: Option<&Document>,
    filter: Option<&Document>,
    meta: FindMeta,
) {
    let sort_fields: Vec<String> = sort
        .map(|s| s.keys().cloned().collect())
        .unwrap_or_default();
    let chosen = if meta.index_key {
        meta_chosen_index(engine, db, coll, sort, filter)
    } else {
        None
    };
    let chosen = chosen.as_ref();
    for doc in docs.iter_mut() {
        if meta.sort_key {
            let key: Vec<Bson> = sort_fields
                .iter()
                .map(|f| lookup_path(doc, f).unwrap_or(Bson::Null))
                .collect();
            doc.insert(kryptondb_core::collection::SORT_KEY_FIELD, Bson::Array(key));
        }
        if let Some(i) = chosen {
            let mut ik = Document::new();
            for field in i.key.keys() {
                ik.insert(field.clone(), lookup_path(doc, field).unwrap_or(Bson::Null));
            }
            doc.insert(
                kryptondb_core::collection::INDEX_KEY_FIELD,
                Bson::Document(ik),
            );
        }
    }
}

/// Does the projection ask for the text score?
fn sort_needs_text_score(sort: &Document) -> bool {
    sort.values().any(|v| match v {
        Bson::Document(d) => {
            d.len() == 1 && d.get("$meta").and_then(|m| m.as_str()) == Some("textScore")
        }
        _ => false,
    })
}

fn projection_needs_text_score(projection: &Document) -> bool {
    projection.values().any(|v| match v {
        Bson::Document(d) => {
            d.len() == 1 && d.get("$meta").and_then(|m| m.as_str()) == Some("textScore")
        }
        _ => false,
    })
}

/// Does the filter contain a `$text` clause?
fn filter_has_text(filter: &Document) -> bool {
    filter.iter().any(|(k, v)| match k.as_str() {
        "$text" => true,
        "$and" | "$or" | "$nor" => v
            .as_array()
            .map(|a| {
                a.iter()
                    .any(|c| c.as_document().map(filter_has_text).unwrap_or(false))
            })
            .unwrap_or(false),
        _ => false,
    })
}

/// Drop the reserved field that carries a document's text score: it is an
/// internal value between the match stage and the projection.
fn strip_text_score(docs: &mut [Document]) {
    for doc in docs.iter_mut() {
        doc.remove(kryptondb_core::collection::TEXT_SCORE_FIELD);
    }
}

/// The wire's `getMore`: a cursor that holds the records answers with the
/// records' own bytes, the way mongod writes a batch it already holds.
/// Every other cursor, and every guarded getMore, rides the parsed lane,
/// so mongod's errors keep their shape.
pub(crate) fn get_more_batch(store: &CursorStore, body: &Document) -> Option<RawFind> {
    let id = body.get("getMore").and_then(as_i64).unwrap_or(0);
    if id == 0 {
        return None;
    }
    // The guards the parsed lane applies come first: a guarded getMore must
    // answer with mongod's error, not with a batch.
    if body.contains_key("maxAwaitTimeMS") {
        return None;
    }
    let max_time_ms = body.get("maxTimeMS").and_then(as_i64);
    let await_data_cursor = store.is_await_data(id).unwrap_or(false);
    if max_time_ms.is_some() && !await_data_cursor {
        return None;
    }
    // A getMore that names a `batchSize` asks for "up to this many", which
    // mongod honours up to its reply limit; one that names none fills the
    // reply the way mongod does. The old clamp to one 10,000-document batch
    // made a 100,000-document find pay ten round trips where mongod pays one.
    let requested = body
        .get("batchSize")
        .and_then(as_i64)
        .map(|n| n.max(1) as usize)
        .unwrap_or(crate::cursors::GET_MORE_MAX_DOCS);
    let budget = crate::cursors::GET_MORE_BYTE_BUDGET;

    // A cursor holding RECORDS drains by the records' own bytes.
    if store.holds_records(id)? {
        let (arcs, exhausted, ns, projection) = store.get_more_arcs_upto(id, requested, budget)?;
        let final_id = if exhausted { 0 } else { id };
        return Some(RawFind::Bytes(super::common::compose_cursor_batch(
            &arcs,
            final_id,
            &ns,
            "nextBatch",
            projection.as_deref(),
        )));
    }

    // A cursor holding BYTES -- the covered lane's answer -- is drained by
    // the bytes themselves: no encode at all.
    if store.holds_bytes(id)? {
        let (docs, exhausted, ns) = store.get_more_bytes_upto(id, requested, budget)?;
        let final_id = if exhausted { 0 } else { id };
        return Some(RawFind::Bytes(super::common::compose_cursor_batch_bytes(
            &docs,
            final_id,
            &ns,
            "nextBatch",
        )));
    }

    // A cursor holding DOCUMENTS drains by encoding each one once and
    // composing the reply from those bytes, so the parsed cursor pays no
    // second encode and no ten-batch page either.
    if store.holds_docs(id)? {
        let (docs, exhausted, ns) = store.get_more_docs_bytes(id, requested, budget)?;
        let final_id = if exhausted { 0 } else { id };
        return Some(RawFind::Bytes(super::common::compose_cursor_batch_bytes(
            &docs,
            final_id,
            &ns,
            "nextBatch",
        )));
    }
    None
}

pub fn handle_get_more(engine: &Engine, store: &CursorStore, body: &Document) -> Document {
    let id = body
        .get("getMore")
        .and_then(as_i64)
        .unwrap_or(body.get("cursor").and_then(as_i64).unwrap_or(0));
    let batch_size = get_more_batch_size(body);
    if id == 0 {
        return doc! { "cursor": { "id": 0_i64, "ns": "", "nextBatch": [] }, "ok": 1.0 };
    }
    // mongod 8.3 removed maxAwaitTimeMS from getMore (probed 16: unknown
    // field 40415); await control is maxTimeMS on awaitData cursors.
    if body.contains_key("maxAwaitTimeMS") {
        return doc! {
            "ok": 0.0,
            "errmsg": "BSON field 'getMore.maxAwaitTimeMS' is an unknown field.",
            "code": 40415_i32, "codeName": "IDLUnknownField",
        };
    }
    let max_time_ms = body.get("maxTimeMS").and_then(as_i64);
    let await_data_cursor = store.is_await_data(id).unwrap_or(false);
    if max_time_ms.is_some() && !await_data_cursor {
        // Probed 16b: maxTimeMS on a non-awaitData cursor is BadValue.
        return doc! {
            "ok": 0.0,
            "errmsg": "cannot set maxTimeMS on getMore command for a non-awaitData cursor",
            "code": 2_i32, "codeName": "BadValue",
        };
    }
    if let Some(cc) = store.change_cursor(id) {
        return change_stream_batch(engine, store, id, &cc, batch_size, "nextBatch");
    }
    if let Some(mut tc) = store.tail_cursor(id) {
        return tail_get_more(engine, store, id, &mut tc, batch_size);
    }
    match store.get_more(id, batch_size) {
        Some((docs, exhausted, ns)) => {
            let final_id = if exhausted { 0 } else { id };
            let batch: Vec<Bson> = docs.into_iter().map(Bson::Document).collect();
            doc! { "cursor": { "id": final_id as i64, "ns": ns, "nextBatch": Bson::Array(batch) }, "ok": 1.0 }
        }
        None => {
            doc! { "ok": 0.0, "errmsg": "cursor not found", "code": 43_i32, "codeName": "CursorNotFound" }
        }
    }
}

/// One tailable `getMore`: drain the open-time remainder, then every insert
/// past the high-water mark. The fetch itself is a single pass, an
/// awaitData cursor's wait happens in the router's async loop (bounded by
/// `maxTimeMS`, default 1s), so the executor thread never blocks.
fn tail_get_more(
    engine: &Engine,
    store: &CursorStore,
    id: i64,
    tc: &mut crate::cursors::TailCursor,
    batch_size: usize,
) -> Document {
    let mut out: Vec<Document> = std::mem::take(&mut tc.pending);
    if out.is_empty() {
        let (db, coll) = tc.ns.split_once('.').unwrap_or((&tc.ns, ""));
        match engine.tail_documents_after(
            db,
            coll,
            tc.filter.as_ref(),
            tc.after_seq,
            batch_size,
            tc.collation.as_ref(),
        ) {
            Ok((docs, hi, _uuid)) => {
                if !docs.is_empty() {
                    store.set_tail_after(id, hi);
                }
                out = docs;
            }
            Err(kryptondb_core::EngineError::CollectionNotFound(_, _)) => {
                // The collection dropped out from under the cursor:
                // mongod's QueryPlanKilled names the collection's UUID.
                return doc! {
                    "ok": 0.0,
                    "errmsg": format!("collection dropped. UUID {}", tc.coll_uuid),
                    "code": 175_i32, "codeName": "QueryPlanKilled",
                };
            }
            Err(e) => return map_engine_error(e),
        }
    }
    let batch: Vec<Bson> = out.into_iter().map(Bson::Document).collect();
    doc! {
        "cursor": { "id": id, "ns": tc.ns.clone(), "nextBatch": Bson::Array(batch) },
        "ok": 1.0,
    }
}

/// Build one change-stream batch at `cc.after_seq`, advancing the cursor. When
/// the ring has already evicted the resume point, deliver `invalidate` and close.
pub fn handle_kill_cursors(store: &CursorStore, body: &Document) -> Document {
    // killCursors: { killCursors: coll, cursors: [id,...] }. The reply lists
    // ids per bucket, exactly like mongod, drivers read cursorsNotFound to
    // distinguish "already closed" from "never existed".
    let Some(Bson::Array(arr)) = body.get("cursors") else {
        return doc! {
            "ok": 0.0,
            "errmsg": "BSON field 'killCursors.cursors' is missing but a required field",
            "code": 40414_i32,
            "codeName": "Location40414",
        };
    };
    let mut killed: Vec<Bson> = Vec::new();
    let mut not_found: Vec<Bson> = Vec::new();
    for v in arr {
        let Some(id) = as_i64(v) else {
            continue;
        };
        if store.kill(id) {
            killed.push(Bson::Int64(id));
        } else {
            not_found.push(Bson::Int64(id));
        }
    }
    doc! {
        "cursorsKilled": Bson::Array(killed),
        "cursorsNotFound": Bson::Array(not_found),
        "cursorsAlive": [],
        "cursorsUnknown": [],
        "ok": 1.0,
    }
}

/// Parse an `arrayFilters` array into identifier → filter-entry pairs.
/// Each entry is `{identifier: cond}` or `{identifier.path: cond}`.
///
/// The `update` command carries the array filters in each update STATEMENT;
/// `findAndModify`, which updates a single document, carries them in the
/// command itself (probed on mongod 9.0.9).
pub(crate) fn parse_array_filters(body: &Document) -> Document {
    let mut out = Document::new();
    let Some(Bson::Array(arr)) = body.get("arrayFilters") else {
        return out;
    };
    for v in arr {
        let Some(d) = v.as_document() else {
            continue;
        };
        if let Some((k, cond)) = d.iter().next() {
            let id = k.split('.').next().unwrap_or(k);
            out.insert(id.to_string(), Bson::Document(d.clone()));
            let _ = cond;
        }
    }
    out
}

/// The collation a write STATEMENT runs under.
///
/// mongod puts `collation` on the statement (`updates[].collation`,
/// `deletes[].collation`), not on the command, so a driver's per-statement
/// collation is resolved here and the collection's default collation
/// applies when neither names one.
fn statement_collation(
    engine: &Engine,
    db: &str,
    coll: &str,
    command_collation: &kryptondb_core::collation::CollationChoice,
    statement: &Document,
) -> Result<Option<std::sync::Arc<kryptondb_core::collation::MongodCollator>>, Document> {
    let own = match statement.get("collation") {
        Some(Bson::Document(spec)) => {
            match kryptondb_core::collation::parse_statement_collation(Some(spec)) {
                Ok(c) => c,
                Err(e) => {
                    return Err(doc! {
                        "ok": 0.0, "errmsg": e, "code": 2_i32, "codeName": "BadValue"
                    })
                }
            }
        }
        Some(other) => {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "BSON field 'collation' is the wrong type '{}', expected type 'object'",
                    super::admin::bson_type_label(other)
                ),
                "code": 14_i32,
                "codeName": "TypeMismatch",
            })
        }
        None => command_collation.clone(),
    };
    Ok(engine.effective_collation(db, coll, None, &own))
}

/// Sort via the engine's single total-ordering implementation.
pub fn handle_update(
    engine: &Engine,
    body: &Document,
    seqs: Vec<(String, Vec<kryptondb_core::raw::StoredDoc>)>,
) -> Document {
    let coll = match body.get("update") {
        Some(Bson::String(s)) => s.clone(),
        _ => return doc! { "ok": 0.0, "errmsg": "missing collection", "code": 2_i32 },
    };
    let db = get_db_from_body(body);
    let collation = match parse_collation(body) {
        Ok(c) => c,
        Err(reply) => return reply,
    };
    if let Err(reply) = validate_hint(engine, &db, &coll, body) {
        return reply;
    }
    let mut updates: Vec<Document> = match body.get("updates") {
        // mongod refuses a non-object statement rather than skipping it:
        // the array's shape is part of the command's contract (code 14,
        // naming the position).
        Some(Bson::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for (i, v) in arr.iter().enumerate() {
                match v {
                    Bson::Document(d) => out.push(d.clone()),
                    other => {
                        return doc! {
                            "ok": 0.0,
                            "errmsg": format!(
                                "BSON field 'update.updates.{i}' is the wrong type '{}', expected type 'object'",
                                super::admin::bson_type_label(other)
                            ),
                            "code": 14_i32,
                            "codeName": "TypeMismatch",
                        }
                    }
                }
            }
            out
        }
        _ => Vec::new(),
    };
    if updates.is_empty() {
        for (name, seq_docs) in seqs {
            if name == "updates" {
                // A statement's spec documents are a handful; the parse
                // comes off the record, once, the way the parsed form of
                // the body path already exists.
                updates.extend(seq_docs.iter().map(|s| s.parse().clone()));
            }
        }
    }
    // mongod rejects an over-large write batch for the whole command before
    // touching anything (probed 9.0.9: code 16 InvalidLength, updates and
    // deletes enforce the same maxWriteBatchSize as inserts).
    if updates.len() > 100_000 {
        return doc! {
            "ok": 0.0,
            "errmsg": format!(
                "Write batch sizes must be between 1 and 100000. Got {} operations.",
                updates.len()
            ),
            "code": 16_i32,
            "codeName": "InvalidLength",
        };
    }
    // `let` binds into each update statement's filter.
    let vars = let_bindings(body);
    if !vars.is_empty() {
        updates = updates
            .into_iter()
            .map(|mut u| {
                if let Some(Bson::Document(q)) = u.get("q") {
                    let bound = bind_let(q, &vars);
                    u.insert("q", bound);
                }
                u
            })
            .collect();
    }
    // mongod: writes to the view CATALOG are command errors (73), while
    // writes to a view are per-statement writeErrors.
    if coll == kryptondb_core::views::VIEW_CATALOG {
        return doc! {
            "ok": 0.0,
            "errmsg": format!("cannot write to {}.{}", db, coll),
            "code": 73_i32, "codeName": "InvalidNamespace",
        };
    }
    // mongod's bulk write contract: `ordered` (default true) stops at the
    // first failing statement; `false` runs them all. Either way the reply
    // carries the per-statement failures as `writeErrors`.
    let ordered = !matches!(body.get("ordered"), Some(Bson::Boolean(false)));
    let is_retryable_write = body.contains_key("lsid")
        && body.contains_key("txnNumber")
        && !matches!(body.get("autocommit"), Some(Bson::Boolean(false)));
    let mut n_matched = 0usize;
    let mut n_modified = 0usize;
    let mut upserted: Vec<Bson> = Vec::new();
    let mut write_errors: Vec<Bson> = Vec::new();
    for (index, u) in updates.into_iter().enumerate() {
        let filter = match u.get("q") {
            Some(Bson::Document(d)) => d.clone(),
            _ => {
                return doc! { "ok": 0.0, "errmsg": "update requires q", "code": 9_i32, "codeName": "FailedToParse" }
            }
        };
        // `u` is either an update document or an update pipeline.
        let (update_doc, pipeline) = match u.get("u").or_else(|| u.get("update")) {
            Some(Bson::Document(d)) => (d.clone(), None),
            Some(Bson::Array(stages)) => {
                let stages: Vec<Document> = stages
                    .iter()
                    .filter_map(|v| v.as_document().cloned())
                    .collect();
                (Document::new(), Some(stages))
            }
            _ => {
                return doc! { "ok": 0.0, "errmsg": "update requires u", "code": 9_i32, "codeName": "FailedToParse" }
            }
        };
        let multi = matches!(u.get("multi"), Some(Bson::Boolean(true)));
        let upsert = matches!(u.get("upsert"), Some(Bson::Boolean(true)));
        // A replacement document replaces ONE document: mongod refuses the
        // statement with a writeError (probed 9.0.9, code 9), and applying it
        // to every match would rewrite them all as one document.
        if multi && pipeline.is_none() && !update_doc.keys().any(|k| k.starts_with('$')) {
            write_errors.push(Bson::Document(write_error_entry(
                index as i32,
                doc! {
                    "code": 9_i32,
                    "codeName": "FailedToParse",
                    "errmsg": "multi update is not supported for replacement-style update",
                },
            )));
            if ordered {
                break;
            }
            continue;
        }
        if is_retryable_write && multi {
            write_errors.push(Bson::Document(write_error_entry(
                index as i32,
                doc! {
                    "code": 72_i32,
                    "codeName": "InvalidOptions",
                    "errmsg": "retryable writes are not supported with multi: true",
                },
            )));
            if ordered {
                break;
            }
            continue;
        }
        let array_filters = parse_array_filters(&u);
        // 8.0's update `sort`: only a single-document update may sort.
        let sort = match u.get("sort") {
            None => None,
            Some(Bson::Document(d)) => Some(d.clone()),
            Some(v) => {
                return doc! {
                    "ok": 0.0,
                    "errmsg": format!(
                        "BSON field 'update.updates.sort' is the wrong type '{}', expected type 'object'",
                        super::admin::bson_type_label(v)
                    ),
                    "code": 14_i32,
                    "codeName": "TypeMismatch",
                }
            }
        };
        if sort.is_some() && multi {
            return doc! {
                "ok": 0.0,
                "errmsg": "Cannot specify sort with multi=true",
                "code": 9_i32,
                "codeName": "FailedToParse",
            };
        }
        // The statement's own collation, then the collection's default.
        let stmt_collation = match statement_collation(engine, &db, &coll, &collation, &u) {
            Ok(c) => c,
            Err(reply) => return reply,
        };
        let mut stmt = kryptondb_core::query_stats::Sample::default();
        match engine.update_documents_with_pipeline_sorted(
            &db,
            &coll,
            &filter,
            &update_doc,
            pipeline.as_deref(),
            multi,
            upsert,
            // mongod reads `arrayFilters` from the update STATEMENT, not
            // from the command: a top-level `arrayFilters` is not a field of
            // the update command's IDL (probed 9.0.9).
            &array_filters,
            stmt_collation.as_ref(),
            sort.as_ref(),
            // mongod's per-statement `bypassDocumentValidation`: the
            // collection's validator does not apply to these writes.
            matches!(
                body.get("bypassDocumentValidation"),
                Some(Bson::Boolean(true))
            ),
        ) {
            Ok((_, _, Some(id))) => {
                // MongoDB counts an inserted upsert in `n`, not `nModified`,
                // and reports the new id separately.
                n_matched += 1;
                stmt.n_matched = 1;
                stmt.n_upserted = 1;
                stmt.keys_inserted = 1;
                upserted.push(Bson::Document(doc! {
                    "index": index as i32,
                    "_id": id,
                }));
            }
            Ok((m, md, None)) => {
                n_matched += m;
                n_modified += md;
                stmt.n_matched = m as u64;
                stmt.n_modified = md as u64;
            }
            Err(e) => {
                // The update path runs through mongod's update executor,
                // and the executor names itself in front of the error it
                // raises (probed on 9.0.9).
                write_errors.push(Bson::Document(write_error_entry(
                    index as i32,
                    map_engine_error_executor(e, "update"),
                )));
                if ordered {
                    break;
                }
            }
        }
        // The query analyzer: an update's shape names the filter and
        // the update it applied (probed 9.0.9).
        if engine.query_stats_sampled() {
            let mut parts = Document::new();
            parts.insert("q", kryptondb_core::query_stats::shape_filter(&filter));
            parts.insert(
                "u",
                kryptondb_core::query_stats::placeholder_document(&update_doc),
            );
            parts.insert("multi", Bson::Boolean(multi));
            parts.insert("upsert", Bson::Boolean(upsert));
            let shape = kryptondb_core::query_stats::shape(&db, &coll, "update", parts);
            engine.record_query_stats(shape, stmt);
        }
    }
    // mongod's update reply order (probed 9.0.9): n, [upserted],
    // [writeErrors], nModified, ok, the failures sit between `n` and
    // `nModified`, not after `ok`.
    let mut reply = doc! { "n": n_matched as i32 };
    if !upserted.is_empty() {
        reply.insert("upserted", Bson::Array(upserted));
    }
    if !write_errors.is_empty() {
        reply.insert("writeErrors", Bson::Array(write_errors));
    }
    reply.insert("nModified", n_modified as i32);
    reply.insert("ok", Bson::Double(1.0));
    reply
}

pub fn handle_delete(
    engine: &Engine,
    body: &Document,
    seqs: Vec<(String, Vec<kryptondb_core::raw::StoredDoc>)>,
) -> Document {
    let coll = match body.get("delete") {
        Some(Bson::String(s)) => s.clone(),
        _ => return doc! { "ok": 0.0, "errmsg": "missing collection", "code": 2_i32 },
    };
    let db = get_db_from_body(body);
    let collation = match parse_collation(body) {
        Ok(c) => c,
        Err(reply) => return reply,
    };
    if let Err(reply) = validate_hint(engine, &db, &coll, body) {
        return reply;
    }
    let mut deletes: Vec<Document> = match body.get("deletes") {
        // A non-object statement is a command error, never a silent skip.
        Some(Bson::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for (i, v) in arr.iter().enumerate() {
                match v {
                    Bson::Document(d) => out.push(d.clone()),
                    other => {
                        return doc! {
                            "ok": 0.0,
                            "errmsg": format!(
                                "BSON field 'delete.deletes.{i}' is the wrong type '{}', expected type 'object'",
                                super::admin::bson_type_label(other)
                            ),
                            "code": 14_i32,
                            "codeName": "TypeMismatch",
                        }
                    }
                }
            }
            out
        }
        _ => Vec::new(),
    };
    if deletes.is_empty() {
        for (name, seq_docs) in seqs {
            if name == "deletes" {
                deletes.extend(seq_docs.iter().map(|s| s.parse().clone()));
            }
        }
    }
    // Same whole-command batch cap as inserts and updates (probed 9.0.9).
    if deletes.len() > 100_000 {
        return doc! {
            "ok": 0.0,
            "errmsg": format!(
                "Write batch sizes must be between 1 and 100000. Got {} operations.",
                deletes.len()
            ),
            "code": 16_i32,
            "codeName": "InvalidLength",
        };
    }
    // mongod's bulk write contract for deletes, like updates.
    let ordered = !matches!(body.get("ordered"), Some(Bson::Boolean(false)));
    let mut write_errors: Vec<Bson> = Vec::new();
    if coll == kryptondb_core::views::VIEW_CATALOG {
        return doc! {
            "ok": 0.0,
            "errmsg": format!("cannot write to {}.{}", db, coll),
            "code": 73_i32, "codeName": "InvalidNamespace",
        };
    }
    let vars = let_bindings(body);
    if !vars.is_empty() {
        deletes = deletes
            .into_iter()
            .map(|mut d| {
                if let Some(Bson::Document(q)) = d.get("q") {
                    let bound = bind_let(q, &vars);
                    d.insert("q", bound);
                }
                d
            })
            .collect();
    }
    // Validate every delete statement before mutating: each requires a
    // document `q` and a `limit` in {0, 1}.
    for d in &deletes {
        if !matches!(d.get("q"), Some(Bson::Document(_))) {
            return doc! {
                "ok": 0.0,
                "errmsg": "delete requires q",
                "code": 9_i32,
                "codeName": "FailedToParse",
            };
        }
        if let Some(l) = d.get("limit").and_then(as_i64) {
            if l != 0 && l != 1 {
                return doc! {
                    "ok": 0.0,
                    "errmsg": format!("delete limit must be 0 or 1, got {l}"),
                    "code": 9_i32,
                    "codeName": "FailedToParse",
                };
            }
        }
    }
    let mut n = 0usize;
    for (index, d) in deletes.into_iter().enumerate() {
        let Some(Bson::Document(filter)) = d.get("q") else {
            return doc! { "ok": 0.0, "errmsg": "delete requires q", "code": 9_i32, "codeName": "FailedToParse" };
        };
        let filter = filter.clone();
        let limit = d.get("limit").and_then(as_i64);
        // The statement's own collation, then the collection's default.
        let stmt_collation = match statement_collation(engine, &db, &coll, &collation, &d) {
            Ok(c) => c,
            Err(reply) => return reply,
        };
        let mut stmt = kryptondb_core::query_stats::Sample::default();
        match engine.delete_documents_collated(&db, &coll, &filter, limit, stmt_collation.as_ref())
        {
            Ok(deleted) => {
                n += deleted;
                stmt.n_deleted = deleted as u64;
            }
            Err(e) => {
                write_errors.push(Bson::Document(write_error_entry(
                    index as i32,
                    map_engine_error(e),
                )));
                if ordered {
                    break;
                }
            }
        }
        // The query analyzer: a delete's shape names the filter and the
        // limit it ran with (probed 9.0.9).
        if engine.query_stats_sampled() {
            let mut parts = Document::new();
            parts.insert("q", kryptondb_core::query_stats::shape_filter(&filter));
            parts.insert("limit", Bson::Int64(limit.unwrap_or(0) as i64));
            let shape = kryptondb_core::query_stats::shape(&db, &coll, "delete", parts);
            engine.record_query_stats(shape, stmt);
        }
    }
    let mut reply = doc! { "n": n as i32, "ok": 1.0 };
    if !write_errors.is_empty() {
        reply.insert("writeErrors", Bson::Array(write_errors));
    }
    reply
}

pub fn handle_count(engine: &Engine, body: &Document) -> Document {
    let coll = match body.get("count") {
        Some(Bson::String(s)) => s.clone(),
        _ => return doc! { "ok": 0.0, "errmsg": "missing collection", "code": 2_i32 },
    };
    let db = get_db_from_body(body);
    let collation = match parse_collation(body) {
        Ok(c) => c,
        Err(reply) => return reply,
    };
    let hint = match resolve_hint(engine, &db, &coll, body) {
        Ok(h) => h,
        Err(reply) => return reply,
    };
    let vars = let_bindings(body);
    let query = body.get("query").and_then(|v| {
        if let Bson::Document(d) = v {
            Some(bind_let(d, &vars))
        } else {
            None
        }
    });
    let limit = body.get("limit").and_then(as_i64);
    let skip = body.get("skip").and_then(as_i64);
    let snapshot = snapshot_for(engine, body, &db);
    // A VIEW: the query applies after the view pipeline (mongod's order),
    // under the view's default collation (an explicit different one is 167).
    match super::views::resolve_view_chain(engine, &db, &coll, snapshot.as_deref()) {
        Err(reply) => return reply,
        Ok(Some(_)) => {
            let collation = match engine.view_spec_of(&db, &coll, snapshot.as_deref()) {
                Some(v) => match super::views::view_read_collation(&v, &collation) {
                    Ok(c) => c,
                    Err(reply) => return reply,
                },
                None => engine.effective_collation(&db, &coll, snapshot.as_deref(), &collation),
            };
            let docs = match super::views::view_source_docs(engine, &db, &coll, snapshot.as_deref())
            {
                Ok(d) => d.unwrap_or_default(),
                Err(reply) => return reply,
            };
            let coll_ref = collation.as_ref().map(|c| c.as_ref());
            let matched: Vec<&Document> = docs
                .iter()
                .filter(|d| {
                    query
                        .as_ref()
                        .map(|q| kryptondb_core::document::matches_collated(d, q, coll_ref))
                        .unwrap_or(true)
                })
                .skip(skip.unwrap_or(0).max(0) as usize)
                .take(limit.filter(|l| *l > 0).unwrap_or(usize::MAX as i64) as usize)
                .collect();
            return doc! { "n": matched.len() as i32, "ok": 1.0 };
        }
        Ok(None) => {}
    }
    match engine.count_matching_collated_hinted_in(
        &db,
        &coll,
        query.as_ref(),
        skip,
        limit,
        snapshot.as_deref(),
        &collation,
        hint.as_ref(),
    ) {
        Ok(Some(n)) => doc! { "n": n as i32, "ok": 1.0 },
        Ok(None) => doc! { "n": 0_i32, "ok": 1.0 },
        Err(e) => map_engine_error(e),
    }
}

/// `findAndModify` / `findandmodify`: atomic single-document update/delete/upsert.
pub fn handle_find_and_modify(engine: &Engine, body: &Document) -> Document {
    let coll = match body
        .get("findAndModify")
        .or_else(|| body.get("findandmodify"))
    {
        Some(Bson::String(s)) => s.clone(),
        _ => return doc! { "ok": 0.0, "errmsg": "missing collection", "code": 2_i32 },
    };
    let db = get_db_from_body(body);
    if engine.is_view(&db, &coll) {
        return super::views::change_stream_on_view(&db, &coll);
    }
    let collation = match parse_collation(body) {
        Ok(c) => c,
        Err(reply) => return reply,
    };
    // The query's collation wins; the collection's default applies when the
    // command names none (a write path must match the way its reads do).
    let collation = engine.effective_collation(&db, &coll, None, &collation);
    if let Err(reply) = validate_hint(engine, &db, &coll, body) {
        return reply;
    }
    let vars = let_bindings(body);
    let filter = body
        .get("query")
        .and_then(|v| v.as_document())
        .map(|d| bind_let(d, &vars))
        .unwrap_or_default();
    let remove = matches!(body.get("remove"), Some(Bson::Boolean(true)));
    let return_new = matches!(body.get("new"), Some(Bson::Boolean(true)));
    let upsert = matches!(body.get("upsert"), Some(Bson::Boolean(true)));
    // `update` is either an update document or an update pipeline.
    let (update, pipeline) = match body.get("update") {
        Some(Bson::Document(d)) => (Some(d.clone()), None),
        Some(Bson::Array(stages)) => (
            None,
            Some(
                stages
                    .iter()
                    .filter_map(|v| v.as_document().cloned())
                    .collect::<Vec<_>>(),
            ),
        ),
        _ => (None, None),
    };
    if !remove && update.is_none() && pipeline.is_none() {
        return doc! { "ok": 0.0, "errmsg": "findAndModify requires update or remove", "code": 9_i32, "codeName": "FailedToParse" };
    }
    let sort = body.get("sort").and_then(|v| v.as_document()).cloned();
    let projection = body.get("fields").and_then(|v| v.as_document()).cloned();
    if let Some(s) = &sort {
        // A sort by the text score only exists when the query searches for
        // it (probed 9.0.9: 40218).
        if sort_needs_text_score(s) && !filter_has_text(&filter) {
            return doc! {
                "ok": 0.0,
                "errmsg": "query requires text score metadata, but it is not available",
                "code": 40218_i32,
                "codeName": "Location40218",
            };
        }
        // The `$natural` order and the near family are exclusive (probed
        // 9.0.9, code 2), like in `find`.
        if sort_is_natural(s) && kryptondb_core::document::filter_has_near_operator(&filter) {
            return doc! {
                "ok": 0.0,
                "errmsg": "geoNear expression not allowed with $natural sort order",
                "code": 2_i32,
                "codeName": "BadValue",
            };
        }
    }
    if let Some(p) = &projection {
        if let Err(e) = kryptondb_core::document::validate_projection(p) {
            return projection_error_reply(e);
        }
        // The text score only exists when the query searches for it.
        if projection_needs_text_score(p) && !filter_has_text(&filter) {
            return doc! {
                "ok": 0.0,
                "errmsg": "query requires text score metadata, but it is not available",
                "code": 40218_i32,
                "codeName": "Location40218",
            };
        }
    }
    let (value, updated_existing, upserted) = match engine.find_and_modify_with_pipeline(
        &db,
        &coll,
        &filter,
        update.as_ref(),
        pipeline.as_deref(),
        remove,
        sort.as_ref(),
        upsert,
        return_new,
        &parse_array_filters(body),
        collation.as_ref(),
        matches!(
            body.get("bypassDocumentValidation"),
            Some(Bson::Boolean(true))
        ),
    ) {
        Ok(v) => v,
        // mongod names the findAndModify plan executor in the validation
        // failure's message (probed 9.0.9): the error comes up from the
        // update machinery already carrying errInfo, only the prefix
        // changes.
        Err(EngineError::DocumentValidation {
            err_info,
            plan_executor: _,
        }) => {
            return map_engine_error(EngineError::DocumentValidation {
                err_info,
                plan_executor: Some("findAndModify"),
            });
        }
        // The findAndModify refusal is a COMMAND error (mongod answers
        // ok:0.0), and it names the executor that ran the write (probed on
        // 9.0.9).
        Err(e) => return map_engine_error_executor(e, "findAndModify"),
    };
    let value = value.map(|d| apply_projection(vec![d], projection.as_ref()));
    let mut last_error = doc! {
        "n": if updated_existing || upserted.is_some() { 1_i32 } else { 0_i32 },
        "updatedExisting": updated_existing,
    };
    if let Some(id) = &upserted {
        last_error.insert("upserted", id.clone());
    }
    let value_bson = match value.and_then(|mut v| v.pop()) {
        Some(d) => Bson::Document(d),
        None => Bson::Null,
    };
    doc! { "lastErrorObject": last_error, "value": value_bson, "ok": 1.0 }
}

pub fn handle_distinct(engine: &Engine, body: &Document) -> Document {
    let coll = match body.get("distinct") {
        Some(Bson::String(s)) => s.clone(),
        _ => return doc! { "ok": 0.0, "errmsg": "missing collection", "code": 2_i32 },
    };
    let key = match body.get("key") {
        Some(Bson::String(s)) => s.clone(),
        _ => return doc! { "ok": 0.0, "errmsg": "missing key", "code": 2_i32 },
    };
    let db = get_db_from_body(body);
    let collation = match parse_collation(body) {
        Ok(c) => c,
        Err(reply) => return reply,
    };
    let hint = match resolve_hint(engine, &db, &coll, body) {
        Ok(h) => h,
        Err(reply) => return reply,
    };
    let vars = let_bindings(body);
    let query = body.get("query").and_then(|v| {
        if let Bson::Document(d) = v {
            Some(bind_let(d, &vars))
        } else {
            None
        }
    });
    let snapshot = snapshot_for(engine, body, &db);
    // A VIEW: distinct runs over the view's resolved documents, under the
    // view's default collation (an explicit different one is 167).
    match super::views::resolve_view_chain(engine, &db, &coll, snapshot.as_deref()) {
        Err(reply) => return reply,
        Ok(Some(_)) => {
            let collation = match engine.view_spec_of(&db, &coll, snapshot.as_deref()) {
                Some(v) => match super::views::view_read_collation(&v, &collation) {
                    Ok(c) => c,
                    Err(reply) => return reply,
                },
                None => engine.effective_collation(&db, &coll, snapshot.as_deref(), &collation),
            };
            let docs = match super::views::view_source_docs(engine, &db, &coll, snapshot.as_deref())
            {
                Ok(d) => d.unwrap_or_default(),
                Err(reply) => return reply,
            };
            let coll_ref = collation.as_ref().map(|c| c.as_ref());
            let mut values: Vec<Bson> = docs
                .iter()
                .filter(|d| {
                    query
                        .as_ref()
                        .map(|q| kryptondb_core::document::matches_collated(d, q, coll_ref))
                        .unwrap_or(true)
                })
                .filter_map(|d| d.get(&key).cloned())
                .collect();
            values.sort_by(|a, b| kryptondb_core::collection::cmp_values_collated(coll_ref, a, b));
            values.dedup_by(|a, b| a == b);
            return doc! { "values": Bson::Array(values), "ok": 1.0 };
        }
        Ok(None) => {}
    }
    match engine.distinct_hinted_in(
        &db,
        &coll,
        &key,
        query.as_ref(),
        snapshot.as_deref(),
        &collation,
        hint.as_ref(),
    ) {
        Ok(values) => doc! { "values": Bson::Array(values), "ok": 1.0 },
        Err(
            kryptondb_core::EngineError::DatabaseNotFound(_)
            | kryptondb_core::EngineError::CollectionNotFound(_, _),
        ) => doc! { "values": [], "ok": 1.0 },
        Err(e) => map_engine_error(e),
    }
}

/// Whether a filter is nothing but an `_id` equality, the query mongod
/// answers from the `_id_` index without a fetch (probed 9.0.9).
fn pure_id_equality(filter: &Document) -> bool {
    if filter.len() != 1 {
        return false;
    }
    let Some(value) = filter.get("_id") else {
        return false;
    };
    match value {
        Bson::Document(d) => d.len() == 1 && d.contains_key("$eq"),
        _ => true,
    }
}

/// mongod's express plan: the `_id_` index answers the query on its own,
/// so the plan is a single stage and names no namespace (probed 9.0.9).
fn explain_express(
    inner: &Document,
    db: &str,
    ns: &str,
    filter: Option<&Document>,
    plan: &kryptondb_core::collection::FindPlan,
    verbosity: &str,
) -> Document {
    let qp = query_planner_doc(
        ns,
        parsed_query(filter),
        doc! {
            "isCached": false,
            "stage": "EXPRESS_IXSCAN",
            "keyPattern": "{ _id: 1 }",
            "indexName": "_id_",
        },
    );
    let mut out = explain_document(inner, db, qp, None);
    if verbosity == "executionStats" {
        let keys = plan.keys_examined as i64;
        let docs = plan.docs_examined as i64;
        out.insert(
            "executionStats",
            doc! {
                "executionSuccess": true,
                "nReturned": plan.n_returned as i64,
                "executionTimeMillis": 0_i64,
                "totalKeysExamined": keys,
                "totalDocsExamined": docs,
                "executionStages": {
                    "isCached": false,
                    "stage": "EXPRESS_IXSCAN",
                    "keyPattern": "{ _id: 1 }",
                    "indexName": "_id_",
                    "keysExamined": keys,
                    "docsExamined": docs,
                    "nReturned": plan.n_returned as i64,
                },
            },
        );
    }
    out
}

/// mongod's union plan: a query that IS an `$or` is planned as a union,
/// and the scan rides in a SUBPLAN stage. The stage names no namespace,
/// and the scan carries the `$or` as its filter (probed 9.0.9).
fn or_subplan(stage: &Document) -> Option<Document> {
    if stage.get_str("stage").ok()? != "COLLSCAN" {
        return None;
    }
    let filter = stage.get_document("filter").ok()?;
    if filter.len() != 1 {
        return None;
    }
    let branches = filter.get_array("$or").ok()?;
    if branches.len() < 2 {
        return None;
    }
    let mut inner = doc! { "stage": "COLLSCAN", "filter": filter.clone() };
    if let Some(direction) = stage.get("direction") {
        inner.insert("direction", direction.clone());
    }
    Some(doc! { "stage": "SUBPLAN", "inputStage": inner })
}

/// The query as mongod's planner reads it: the canonical form, where a
/// plain equality is an `$eq` and a top-level `$comment` is stripped.
fn parsed_query(filter: Option<&Document>) -> Document {
    filter
        .and_then(kryptondb_core::explain_filter::normalize_filter)
        .unwrap_or_default()
}

/// mongod's query planner document: the fields beside the winning plan
/// (probed 9.0.9).
///
/// `parsedQuery` is the query as mongod's planner reads it, the
/// canonical form, where a plain equality is an `$eq`.
fn query_planner_doc(namespace: &str, parsed_query: Document, winning_plan: Document) -> Document {
    let query_hash = query_hash_hex(&parsed_query);
    let plan_key = plan_cache_key_hex(&parsed_query, &winning_plan);
    doc! {
        "namespace": namespace,
        "parsedQuery": parsed_query,
        "indexFilterSet": false,
        "queryHash": query_hash.clone(),
        "planCacheShapeHash": query_hash,
        "planCacheKey": plan_key,
        "optimizationTimeMillis": 0_i32,
        "maxIndexedOrSolutionsReached": false,
        "maxIndexedAndSolutionsReached": false,
        "maxScansToExplodeReached": false,
        "prunedSimilarIndexes": false,
        "winningPlan": winning_plan,
        "rejectedPlans": Bson::Array(Vec::new()),
    }
}

/// mongod's explain document: the plan, the command it explains, and the
/// server it ran on (probed 9.0.9).
fn explain_document(
    inner: &Document,
    db: &str,
    query_planner: Document,
    execution_stats: Option<Document>,
) -> Document {
    let mut command = inner.clone();
    command.insert("$db", db);
    let mut out = doc! {
        "explainVersion": "1",
        "queryPlanner": query_planner,
        "command": command,
        "serverInfo": crate::server_info::server_info(),
        "serverParameters": crate::server_info::server_parameters(),
        "queryShapeHash": query_shape_hash_hex(&inner),
        "ok": 1.0,
    };
    if let Some(es) = execution_stats {
        out.insert("executionStats", es);
    }
    out
}

/// A stable hash of a query, as eight upper-case hex digits.
///
/// mongod's own `queryHash` is an internal SBE hash, so its value cannot
/// be reproduced; kryptondb's hash answers the same question, "is this the
/// same query?", over the canonical form.
fn query_hash_hex(query: &Document) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bson::to_vec(query).unwrap_or_default() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:08X}", (hash & 0xffff_ffff) as u32)
}

/// A stable hash of the query's shape together with the plan it chose.
fn plan_cache_key_hex(query: &Document, plan: &Document) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bson::to_vec(query).unwrap_or_default() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for byte in bson::to_vec(plan).unwrap_or_default() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:08X}", (hash & 0xffff_ffff) as u32)
}

/// A stable hash of the query's shape, as mongod's `queryShapeHash`
/// reports it: sixty-four hex digits.
fn query_shape_hash_hex(query: &Document) -> String {
    let mut out = String::new();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bson::to_vec(query).unwrap_or_default() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for _ in 0..8 {
        out.push_str(&format!("{:08X}", (hash & 0xffff_ffff) as u32));
        hash ^= hash >> 17;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    out
}

/// mongod's index scan stage: the namespace, the index's name and key
/// pattern, the flags beside them, and the walk's direction and bounds
/// (probed 9.0.9).
fn ixscan_stage(
    ns: &str,
    name: &str,
    key: Document,
    shape: Option<&kryptondb_core::collection::IndexShape>,
    direction: &str,
    bounds: Option<Document>,
) -> Document {
    let mut ix = doc! {
        "stage": "IXSCAN",
        "nss": ns,
        "keyPattern": key,
        "indexName": name,
        "isMultiKey": shape.map(|s| s.multikey).unwrap_or(false),
        "isUnique": shape.map(|s| s.unique).unwrap_or(false),
        "isSparse": shape.map(|s| s.sparse).unwrap_or(false),
        "isPartial": shape.map(|s| s.partial).unwrap_or(false),
        "indexVersion": 2_i32,
        "direction": direction,
    };
    // mongod's plan for the primary key index names no multi-key paths
    // (probed 9.0.9); every other index names them.
    if name != "_id_" {
        ix.insert(
            "multiKeyPaths",
            shape.map(|s| s.multikey_paths.clone()).unwrap_or_default(),
        );
    }
    if let Some(bounds) = bounds {
        ix.insert("indexBounds", bounds);
    }
    ix
}

/// The stage that reads the documents a filter selects: an IXSCAN under a
/// FETCH when an index serves the filter, a COLLSCAN otherwise.
///
/// Every explain shares this stage; the command-specific stage (`COUNT`,
/// `UPDATE`, `BATCHED_DELETE`) wraps it, and `distinct` reports it directly.
/// The stage a `count` runs: `COUNT_SCAN` when an index serves the whole
/// filter and nothing is left for the matcher, because the engine then counts
/// index entries without fetching a document (`count_via_index` in
/// `collection/queries.rs`). Otherwise the read stage, which is what the
/// engine actually does.
///
/// Claiming `FETCH` for an index-only count would tell an ORM the count is
/// expensive when it is not.
fn count_input_stage(
    engine: &Engine,
    db: &str,
    coll: &str,
    ns: &str,
    filter: Option<&Document>,
    hint: Option<&kryptondb_core::collection::IndexHint>,
    snapshot: Option<&kryptondb_core::DatabaseState>,
) -> Result<Document, EngineError> {
    // Plan ONCE: the fallback used to re-plan the identical query.
    let plan = engine.explain_find_hinted_in(db, coll, filter, hint, snapshot)?;
    if let (Some(name), Some(key)) = (&plan.index_name, &plan.index_key) {
        if plan.residual_filter.is_none() {
            // mongod's COUNT_SCAN names the same index fields as IXSCAN and
            // reports the bounds as an explicit start/end key pair rather than
            // a rendered range (probed 9.0.9).
            let mut ix = ixscan_stage(
                ns,
                name,
                key.clone(),
                plan.index_shape.as_ref(),
                "forward",
                plan.index_bounds.clone(),
            );
            ix.insert("stage", "COUNT_SCAN");
            ix.remove("direction");
            return Ok(ix);
        }
    }
    Ok(read_stage_from_plan(&plan, ns))
}

fn base_read_stage(
    engine: &Engine,
    db: &str,
    coll: &str,
    ns: &str,
    filter: Option<&Document>,
    hint: Option<&kryptondb_core::collection::IndexHint>,
    snapshot: Option<&kryptondb_core::DatabaseState>,
) -> Result<Document, EngineError> {
    let plan = engine.explain_find_hinted_in(db, coll, filter, hint, snapshot)?;
    Ok(read_stage_from_plan(&plan, ns))
}

/// The read stage a plan describes: an IXSCAN under a FETCH when an index
/// serves the filter, an OR union of IXSCAN stages under FETCH when every
/// branch of a `$or` is indexed, or a COLLSCAN otherwise.
fn read_stage_from_plan(plan: &kryptondb_core::collection::FindPlan, ns: &str) -> Document {
    if let Some(branches) = &plan.or_branches {
        let inputs: Vec<Bson> = branches
            .iter()
            .map(|b| {
                Bson::Document(ixscan_stage(
                    ns,
                    &b.index_name,
                    b.index_key.clone(),
                    b.index_shape.as_ref(),
                    "forward",
                    b.index_bounds.clone(),
                ))
            })
            .collect();
        let or_stage = doc! {
            "stage": "OR",
            "inputStages": Bson::Array(inputs),
        };
        let mut stage = doc! { "stage": "FETCH" };
        if let Some(f) = &plan.residual_filter {
            stage.insert("filter", f.clone());
        }
        stage.insert("nss", ns.to_string());
        stage.insert("inputStage", or_stage);
        return stage;
    }
    match (&plan.index_name, &plan.index_key) {
        (Some(name), Some(key)) => {
            let ixscan = ixscan_stage(
                ns,
                name,
                key.clone(),
                plan.index_shape.as_ref(),
                "forward",
                plan.index_bounds.clone(),
            );
            let mut stage = doc! { "stage": "FETCH" };
            if let Some(f) = &plan.residual_filter {
                stage.insert("filter", f.clone());
            }
            stage.insert("nss", ns.to_string());
            stage.insert("inputStage", ixscan);
            stage
        }
        _ => {
            let mut s = doc! {
                "stage": "COLLSCAN",
                "nss": ns.to_string(),
                "direction": plan.direction,
            };
            if let Some(f) = &plan.residual_filter {
                s.insert("filter", f.clone());
            }
            s
        }
    }
}

/// `explain` for everything except `find`: `count`, `distinct`, `aggregate`,
/// `update` and `delete` (probed 9.0.9 — all five are explainable, and each
/// wraps the same read stage in a stage of its own).
///
/// Returns `None` when the inner command is not one of these, so the caller
/// can fall through to the `find` path or answer mongod's refusal.
fn explain_non_find(
    engine: &Engine,
    body: &Document,
    inner: &Document,
    db: &str,
    verbosity: &str,
) -> Option<Document> {
    // The command name the way the router finds it: skipping metadata keys
    // wherever they appear, so `{explain: {$db: "t", count: "c"}}` is a count.
    let name = crate::router::extract_command_key(inner);
    if name.is_empty() {
        return None;
    }
    let name: &str = &name;
    // The collection is the value of the command's own field, except for
    // `aggregate: 1` (a database-level aggregation), which has none.
    let coll = match inner.get(name) {
        Some(Bson::String(s)) => s.clone(),
        _ => String::new(),
    };
    let ns = format!("{db}.{coll}");
    let snapshot = snapshot_for(engine, body, db);
    let as_doc = |v: Option<&Bson>| -> Option<Document> {
        match v {
            Some(Bson::Document(d)) => Some(d.clone()),
            _ => None,
        }
    };
    // The filter each command selects by, and the stage that wraps the read.
    let (filter, wrapper, optimized_pipeline): (Option<Document>, Option<&str>, bool) = match name {
        "count" => (as_doc(inner.get("query")), Some("COUNT"), false),
        "distinct" => (as_doc(inner.get("query")), None, false),
        "aggregate" => {
            // The head `$match` is what the planner sees; a pipeline
            // without one reads everything.
            let head = match inner.get("pipeline") {
                Some(Bson::Array(stages)) => stages
                    .first()
                    .and_then(|s| s.as_document())
                    .and_then(|s| s.get_document("$match").ok())
                    .cloned(),
                _ => None,
            };
            (head, None, true)
        }
        "update" | "delete" => {
            let key = if name == "update" {
                "updates"
            } else {
                "deletes"
            };
            let stmts: Option<&Vec<Bson>> = match inner.get(key) {
                Some(Bson::Array(a)) => Some(a),
                _ => None,
            };
            // mongod refuses a multi-statement write batch (probed 9.0.9).
            if let Some(s) = stmts {
                if s.len() != 1 {
                    return Some(doc! {
                        "ok": 0.0,
                        "errmsg": "explained write batches must be of size 1",
                        "code": 16_i32,
                        "codeName": "InvalidLength",
                    });
                }
            }
            let q = stmts
                .and_then(|s| s.first())
                .and_then(|s| s.as_document())
                .and_then(|s| s.get_document("q").ok())
                .cloned();
            let stage = if name == "update" {
                "UPDATE"
            } else {
                "BATCHED_DELETE"
            };
            (q, Some(stage), false)
        }
        _ => return None,
    };
    if coll.is_empty() {
        return Some(doc! {
            "ok": 0.0,
            "errmsg": format!("Cannot explain cmd: {name}"),
            "code": 20_i32,
            "codeName": "IllegalOperation",
        });
    }
    // Resolve hint on the inner command (or outer explain wrapper, e.g. aggregate explain: true)
    // and any leading `$hint` stage in an aggregate pipeline.
    let mut hint = match resolve_hint(engine, db, &coll, inner) {
        Ok(Some(h)) => Some(h),
        Ok(None) => match resolve_hint(engine, db, &coll, body) {
            Ok(h) => h,
            Err(reply) => return Some(reply),
        },
        Err(reply) => return Some(reply),
    };
    if name == "aggregate" {
        if let Some(Bson::Array(stages)) = inner.get("pipeline") {
            for st in stages {
                if let Some(d) = st.as_document() {
                    if let Some(spec) = d.get("$hint") {
                        match resolve_hint_value(engine, db, &coll, spec) {
                            Ok(h) => {
                                if hint.is_none() {
                                    hint = Some(h);
                                }
                            }
                            Err(reply) => return Some(reply),
                        }
                    }
                }
            }
        }
    }
    let base = if name == "count" {
        count_input_stage(
            engine,
            db,
            &coll,
            &ns,
            filter.as_ref(),
            hint.as_ref(),
            snapshot.as_deref(),
        )
    } else {
        base_read_stage(
            engine,
            db,
            &coll,
            &ns,
            filter.as_ref(),
            hint.as_ref(),
            snapshot.as_deref(),
        )
    };
    // Propagate the planner's own error: a malformed filter must answer the
    // filter error, not a fabricated "CollectionNotFound".
    let base = match base {
        Ok(b) => b,
        Err(e) => return Some(map_engine_error(e)),
    };
    let mut winning = doc! { "isCached": false };
    match wrapper {
        Some(stage) => {
            winning.insert("stage", stage);
            winning.insert("inputStage", base);
        }
        None => {
            // `distinct` and `aggregate` report the read stage directly.
            for (k, v) in base {
                winning.insert(k, v);
            }
        }
    }
    let mut qp = query_planner_doc(&ns, parsed_query(filter.as_ref()), winning);
    if optimized_pipeline {
        qp.insert("optimizedPipeline", true);
    }
    let mut out = explain_document(inner, db, qp, None);
    // mongod omits `queryShapeHash` from a WRITE explain but keeps it for
    // `count` (probed 9.0.9).
    if matches!(name, "update" | "delete") {
        out.remove("queryShapeHash");
    }
    if verbosity == "executionStats" {
        // A real measurement, not a guess: how many documents the filter
        // selects on this namespace right now.
        let matches = engine
            .count_matching_in(db, &coll, filter.as_ref(), None, None, snapshot.as_deref())
            .ok()
            .flatten()
            .unwrap_or(0);
        out.insert(
            "executionStats",
            doc! {
                "nReturned": matches as i64,
                "totalKeysExamined": matches as i64,
                "totalDocsExamined": matches as i64,
                "executionSuccess": true,
            },
        );
    }
    Some(out)
}

/// The reply `aggregate` gives when the command itself carries
/// `explain: true`: the same plan shape `explain: {aggregate: ...}` answers
/// with, built from the pipeline that was just validated.
/// Refuse a blocking in-memory sort whose candidate set would not fit the
/// per-operation memory budget (mongod's 292
/// `QueryExceededMemoryLimitNoDiskUseAllowed`).
///
/// kryptondb never spills to disk, so an unindexed sort over a huge
/// collection is the one path that could exhaust memory: the sorter has to
/// hold every candidate at once. The server checks the same budget the
/// aggregation stages do and answers the sorter's own error, which is the
/// documented difference from a server that spills.
pub(crate) fn check_blocking_sort_budget(
    candidates: &[Document],
) -> Result<(), kryptondb_core::EngineError> {
    let budget = crate::stage_memory::limit();
    if budget == 0 {
        return Ok(());
    }
    let mut bytes: i64 = 0;
    for d in candidates {
        bytes = bytes.saturating_add(crate::stage_memory::sbe_doc_size(d));
        if bytes >= budget as i64 {
            return Err(kryptondb_core::EngineError::QueryPlan {
                code: 292,
                message: crate::stage_memory::sort_budget_error(budget).1,
            });
        }
    }
    Ok(())
}

pub(crate) fn explain_aggregate(
    engine: &Engine,
    body: &Document,
    db: &str,
    coll: &str,
    pipeline: &[Document],
) -> Document {
    let inner = doc! {
        "aggregate": if coll.is_empty() {
            Bson::Int32(1)
        } else {
            Bson::String(coll.to_string())
        },
        "pipeline": Bson::Array(pipeline.iter().cloned().map(Bson::Document).collect::<Vec<_>>()),
        "cursor": {},
    };
    let mut synthetic = doc! { "explain": inner, "$db": db };
    // The command's own `let` bindings and collation belong to the plan.
    for key in ["let", "collation", "hint", "comment", "maxTimeMS"] {
        if let Some(v) = body.get(key) {
            synthetic.insert(key, v.clone());
        }
    }
    handle_explain(engine, &synthetic)
}

/// `explain`: the plan a command WOULD run, never the results.
pub fn handle_explain(engine: &Engine, body: &Document) -> Document {
    // explain: { explain: { find: coll, filter, sort, ... }, verbosity }.
    // The reported plan comes from the engine's planner, so it always
    // describes what a real find on this namespace would do.
    let Some(Bson::Document(inner)) = body.get("explain") else {
        // mongod's refusal for a non-document `explain` (probed 9.0.9).
        let got = match body.get("explain") {
            Some(v) => crate::commands::aggregation::bson_type_name(v),
            None => "missing",
        };
        return doc! {
            "ok": 0.0,
            "errmsg": format!("BSON field 'explain.explain' is the wrong type '{got}', expected type 'object'"),
            "code": 14_i32,
            "codeName": "TypeMismatch",
        };
    };
    // $db rides on the outer body for drivers; fall back to the inner document
    // for hand-rolled OP_QUERY-style explains.
    let db = match body.get("$db") {
        Some(Bson::String(s)) => s.clone(),
        _ => get_db_from_body(inner),
    };
    let verbosity = match body.get("verbosity") {
        Some(Bson::String(s)) if s == "executionStats" || s == "allPlansExecution" => {
            "executionStats"
        }
        _ => "queryPlanner",
    };
    // Everything except `find` shares one path.
    if !inner.contains_key("find") {
        if let Some(reply) = explain_non_find(engine, body, inner, &db, verbosity) {
            return reply;
        }
        // Not a command this engine can explain.
        let name = inner
            .iter()
            .next()
            .map(|(k, _)| k.clone())
            .unwrap_or_default();
        return match name.as_str() {
            "insert" => doc! {
                "ok": 0.0,
                "errmsg": "Cannot explain cmd: insert",
                "code": 20_i32,
                "codeName": "IllegalOperation",
            },
            other => doc! {
                "ok": 0.0,
                "errmsg": format!("Explain failed due to unknown command: {other}"),
                "code": 59_i32,
                "codeName": "CommandNotFound",
            },
        };
    }
    let coll = match inner.get("find") {
        Some(Bson::String(s)) => s.clone(),
        _ => {
            return doc! {
                "ok": 0.0,
                "errmsg": "explain supports the find command",
                "code": 59_i32,
                "codeName": "CommandNotFound"
            }
        }
    };
    let filter = inner.get("filter").and_then(|v| match v {
        Bson::Document(d) => Some(d.clone()),
        _ => None,
    });
    let sort = inner.get("sort").and_then(|v| match v {
        Bson::Document(d) => Some(d.clone()),
        _ => None,
    });
    let snapshot = snapshot_for(engine, body, &db);
    // TIME-SERIES: mongod explains the BUCKETS namespace, an IXSCAN on the
    // buckets auto-index for a metaField equality, a COLLSCAN otherwise,
    // followed by the `$_internalUnpackBucket` stage (probed 14b on 9.0.9).
    if let Some(spec) = engine.timeseries_options(&db, &coll) {
        let buckets_ns = format!(
            "{}.{}",
            db,
            kryptondb_core::timeseries::buckets_coll_name(&coll)
        );
        let max_span = kryptondb_core::timeseries::bucket_span_seconds(&spec).1;
        let mut fetch = doc! { "stage": "FETCH", "nss": format!("{}.{}", db, coll) };
        let meta_eq: Option<Bson> = spec.meta_field.as_ref().and_then(|m| {
            filter.as_ref().and_then(|f| f.get(m)).cloned().or_else(|| {
                filter
                    .as_ref()
                    .and_then(|f| f.get_document(m).ok())
                    .and_then(|p| p.get("$eq").cloned())
            })
        });
        let has_meta_eq = meta_eq.is_some();
        let input = if let (Some(_meta), Some(v)) = (spec.meta_field.as_ref(), meta_eq) {
            let mut ix = doc! {
                "stage": "IXSCAN",
                "nss": buckets_ns.clone(),
                "keyPattern": {
                    "meta": 1_i32,
                    format!("control.min.{}", spec.time_field): 1_i32,
                    format!("control.max.{}", spec.time_field): 1_i32,
                },
                "indexName": spec.auto_index_name().unwrap_or_default(),
            };
            // mongod's bound rendering: `[1, 1]` for numbers, `["s", "s"]`
            // for strings (same renderer as the hashed explain bounds).
            let point = |v: &Bson| -> String {
                let r = kryptondb_core::collection::render_bound_value_for_explain(v);
                format!("[{r}, {r}]")
            };
            let rendered = point(&v);
            let bound = |s: &str| Bson::Array(vec![Bson::String(s.to_string())]);
            ix.insert(
                "indexBounds",
                doc! {
                    // mongod names the bounds after the BUCKETS column
                    // ("meta"), not the user's metaField (probed 14b).
                    "meta": bound(&rendered),
                    format!("control.min.{}", spec.time_field): bound("[MinKey, MaxKey]"),
                    format!("control.max.{}", spec.time_field): bound("[MinKey, MaxKey]"),
                },
            );
            ix
        } else {
            doc! { "stage": "COLLSCAN", "nss": buckets_ns.clone() }
        };
        fetch.insert("inputStage", input);
        fetch.insert(
            "$_internalUnpackBucket",
            doc! {
                "timeField": spec.time_field.clone(),
                "metaField": spec.meta_field.clone().unwrap_or_default(),
                "bucketMaxSpanSeconds": max_span,
            },
        );
        let qp = query_planner_doc(&buckets_ns, parsed_query(filter.as_ref()), fetch);
        let mut out = explain_document(inner, &db, qp, None);
        if verbosity == "executionStats" {
            let matches = engine
                .count_matching_in(&db, &coll, filter.as_ref(), None, None, snapshot.as_deref())
                .unwrap_or(None)
                .unwrap_or(0);
            let total = engine
                .count_matching_in(&db, &coll, None, None, None, snapshot.as_deref())
                .unwrap_or(None)
                .unwrap_or(0);
            let keys = if has_meta_eq { matches } else { 0 };
            out.insert(
                "executionStats",
                doc! {
                    "nReturned": matches as i64,
                    "totalKeysExamined": keys as i64,
                    "totalDocsExamined": total as i64,
                    "executionSuccess": true,
                },
            );
        }
        return out;
    }
    // A VIEW: mongod's explain reports a COLLSCAN over the view namespace.
    match super::views::resolve_view_chain(engine, &db, &coll, snapshot.as_deref()) {
        Err(reply) => return reply,
        Ok(Some(_)) => {
            let mut s = doc! { "stage": "COLLSCAN", "nss": format!("{}.{}", db, coll) };
            if let Some(f) = &filter {
                s.insert("filter", f.clone());
            }
            let qp = query_planner_doc(
                &format!("{}.{}", db, coll),
                parsed_query(filter.as_ref()),
                s,
            );
            return explain_document(inner, &db, qp, None);
        }
        Ok(None) => {}
    }
    let hint = match resolve_hint(engine, &db, &coll, inner) {
        Ok(h) => h,
        Err(reply) => return reply,
    };
    let plan = match engine.explain_find_hinted_in(
        &db,
        &coll,
        filter.as_ref(),
        hint.as_ref(),
        snapshot.as_deref(),
    ) {
        Ok(p) => p,
        Err(e) => return map_engine_error(e),
    };
    let ns = format!("{db}.{coll}");
    // A filter that can never match is folded by mongod's planner into an
    // always-false expression: the plan is the EOF stage, and the parsed
    // query says so (probed 9.0.9).
    if let Some(f) = filter.as_ref() {
        if kryptondb_core::always_false::filter_is_always_false(f) {
            let qp = query_planner_doc(
                &ns,
                doc! { "$alwaysFalse": 1_i32 },
                doc! {
                    "isCached": false,
                    "stage": "EOF",
                    "type": "predicateEvalsToFalse",
                },
            );
            let mut out = explain_document(inner, &db, qp, None);
            if verbosity == "executionStats" {
                out.insert(
                    "executionStats",
                    doc! {
                        "executionSuccess": true,
                        "nReturned": 0_i64,
                        "executionTimeMillis": 0_i64,
                        "totalKeysExamined": 0_i64,
                        "totalDocsExamined": 0_i64,
                        "executionStages": {
                            "isCached": false,
                            "stage": "EOF",
                            "nReturned": 0_i64,
                            "executionTimeMillisEstimate": 0_i64,
                            "works": 1_i64,
                            "advanced": 0_i64,
                            "needTime": 0_i64,
                            "needYield": 0_i64,
                            "saveState": 0_i64,
                            "restoreState": 0_i64,
                            "isEOF": 1_i32,
                            "type": "predicateEvalsToFalse",
                        },
                    },
                );
            }
            return out;
        }
    }
    // mongod's express plan: a query that is nothing but an `_id`
    // equality is answered from the `_id_` index without a fetch, and
    // the plan says so (probed 9.0.9).
    if let Some(f) = filter.as_ref() {
        if pure_id_equality(f) && plan.index_name.as_deref() == Some("_id_") {
            return explain_express(inner, &db, &ns, filter.as_ref(), &plan, verbosity);
        }
    }
    // A sorted find an index can serve IS that index's walk: mongod's plan
    // has no SORT stage, the walk's direction and bounds are named, and a
    // limit or skip is a stage of its own above the fetch.
    let limit = inner.get("limit").and_then(as_i64).map(|v| v.abs());
    let skip = inner.get("skip").and_then(as_i64).map(|v| v.abs());
    let query_collation = match kryptondb_core::collation::parse_statement_collation(
        inner.get_document("collation").ok(),
    ) {
        Ok(c) => c,
        Err(e) => return doc! { "ok": 0.0, "errmsg": e, "code": 2_i32, "codeName": "BadValue" },
    };
    let effective = engine.effective_collation(&db, &coll, snapshot.as_deref(), &query_collation);
    let sort_plan = match sort.as_ref() {
        Some(sort_doc) => {
            match engine.explain_sort_plan_hinted_in(
                &db,
                &coll,
                filter.as_ref(),
                sort_doc,
                skip,
                limit,
                effective.as_ref(),
                hint.as_ref(),
                snapshot.as_deref(),
            ) {
                Ok(p) => p,
                Err(e) => return map_engine_error(e),
            }
        }
        None => None,
    };
    // The engine sorts in memory after fetching, so a sort request surfaces
    // as a SORT stage over whichever plan fetches the documents.
    let fetch_stage = read_stage_from_plan(&plan, &ns);
    // A projection is a stage of its own in mongod's plan, above the fetch
    // (probed 9.0.9): `PROJECTION_SIMPLE` when the records are fetched,
    // `PROJECTION_COVERED` when the index answers every projected field.
    let projection = inner.get_document("projection").ok().cloned();
    // The counts the bounded walk reports come from the walk itself, so the
    // sort is cloned before the plan builder consumes it.
    let sort_for_stats = sort.clone();
    // A covered / index-only find answers from the index's keys: the plan
    // has no FETCH at all and `totalDocsExamined` is 0. The lane declines
    // for anything it cannot answer exactly, and the fetch plan stands.
    let covered = match (filter.as_ref(), projection.as_ref(), hint.as_ref()) {
        (Some(f), Some(p), None) => {
            let parsed = kryptondb_core::collection::parse_projection(p);
            engine
                .find_covered_in(
                    &db,
                    &coll,
                    f,
                    &parsed,
                    limit,
                    skip,
                    sort_for_stats.as_ref(),
                    snapshot.as_deref(),
                )
                .ok()
                .flatten()
        }
        _ => None,
    };
    let winning_plan = match &sort_plan {
        Some(sp) => {
            let ixscan = ixscan_stage(
                &ns,
                &sp.name,
                sp.key.clone(),
                sp.shape.as_ref(),
                if sp.backward { "backward" } else { "forward" },
                sp.bounds.clone(),
            );
            // mongod's order: the limit caps the fetch, and the skip sits
            // between the fetch and the scan.
            let mut walk = ixscan;
            if let Some(n) = skip {
                walk = doc! { "stage": "SKIP", "skipAmount": n, "inputStage": walk };
            }
            let mut stage = if covered.is_some() {
                // The index answers every projected field, so there is no
                // fetch at all.
                doc! {
                    "stage": "PROJECTION_COVERED",
                    "transformBy": projection.clone().unwrap_or_default(),
                    "inputStage": walk,
                }
            } else {
                let mut fetch = doc! { "stage": "FETCH" };
                if let Some(f) = &sp.residual_filter {
                    fetch.insert("filter", f.clone());
                }
                fetch.insert("nss", ns.clone());
                fetch.insert("inputStage", walk);
                if let Some(p) = projection.as_ref() {
                    fetch = doc! {
                        "stage": "PROJECTION_SIMPLE",
                        "transformBy": p.clone(),
                        "inputStage": fetch,
                    };
                }
                fetch
            };
            if let Some(n) = limit {
                stage = doc! { "stage": "LIMIT", "limitAmount": n, "inputStage": stage };
            }
            stage
        }
        None => {
            if sort.is_some() {
                let mut s = doc! { "stage": "SORT" };
                s.insert("sortPattern", sort.unwrap_or_default());
                // mongod's sort stage names its memory budget, the limit it
                // serves and its type.
                s.insert("memLimit", 104857600_i64);
                if let Some(n) = limit {
                    s.insert("limitAmount", n);
                }
                s.insert("type", "simple");
                s.insert("inputStage", fetch_stage);
                s
            } else {
                // mongod's stages for a plain find: the SKIP sits between
                // the fetch and the scan, a projection is its own stage
                // above the fetch, and the LIMIT caps everything.
                let mut stage = match covered.as_ref() {
                    // The covered plan: the scan answers every projected
                    // field, so the fetch is gone and the projection sits
                    // directly on the scan.
                    Some(_) => {
                        let mut scan = match (&plan.index_name, &plan.index_key) {
                            (Some(name), Some(key)) => ixscan_stage(
                                &ns,
                                name,
                                key.clone(),
                                plan.index_shape.as_ref(),
                                "forward",
                                plan.index_bounds.clone(),
                            ),
                            _ => fetch_stage,
                        };
                        scan = with_skip_stage(scan, skip);
                        doc! {
                            "stage": "PROJECTION_COVERED",
                            "transformBy": projection.clone().unwrap_or_default(),
                            "inputStage": scan,
                        }
                    }
                    None => {
                        let mut stage = with_skip_stage(fetch_stage, skip);
                        if let Some(p) = projection.as_ref() {
                            stage = doc! {
                                "stage": "PROJECTION_SIMPLE",
                                "transformBy": p.clone(),
                                "inputStage": stage,
                            };
                        }
                        stage
                    }
                };
                if let Some(n) = limit {
                    stage = doc! { "stage": "LIMIT", "limitAmount": n, "inputStage": stage };
                }
                stage
            }
        }
    };
    // A query that IS an $or is a union plan: mongod rides the scan in
    // a SUBPLAN stage, and that stage names no namespace (probed 9.0.9).
    let winning_plan = match or_subplan(&winning_plan) {
        Some(subplan) => subplan,
        None => winning_plan,
    };
    // mongod's winning plan carries the cache flag first.
    let winning_plan = {
        let mut out = Document::new();
        out.insert("isCached", Bson::Boolean(false));
        for (k, v) in winning_plan {
            out.insert(k, v);
        }
        out
    };
    let qp = query_planner_doc(&ns, parsed_query(filter.as_ref()), winning_plan);
    let mut out = explain_document(inner, &db, qp, None);
    if verbosity == "executionStats" {
        // The walk's own counts when the sort rides an index; the filter
        // plan's counts otherwise.
        // A covered find reads index keys and fetches nothing, whatever
        // the plan above it does.
        let (n_returned, keys_examined, docs_examined) = match covered.as_ref() {
            Some((_docs, counts)) => (
                counts.n_returned,
                counts.keys_examined,
                counts.docs_examined,
            ),
            None => match sort_plan {
                Some(sp) => (
                    sp.n_returned.unwrap_or(plan.n_returned),
                    sp.keys_examined.unwrap_or(plan.keys_examined),
                    sp.docs_examined.unwrap_or(plan.docs_examined),
                ),
                None => {
                    // The counts the query ACTUALLY produced. `executionStats`
                    // is the executed plan, so the numbers come from the
                    // bounded walk: a limit of 5 reads 5 keys and returns 5
                    // documents, and a skip reads `skip + limit` keys while
                    // fetching only what it returns. The plan's own counts walk
                    // everything the filter could match, which is what the
                    // planner needs and the opposite of what a limit does.
                    match engine.find_arcs_counted_in(
                        &db,
                        &coll,
                        filter.as_ref(),
                        limit,
                        skip,
                        sort_for_stats.as_ref(),
                        snapshot.as_deref(),
                    ) {
                        Ok(Some((_arcs, counts))) => (
                            counts.n_returned,
                            counts.keys_examined,
                            counts.docs_examined,
                        ),
                        _ => (plan.n_returned, plan.keys_examined, plan.docs_examined),
                    }
                }
            },
        };
        let mut es = doc! {
            "nReturned": n_returned as i64,
            "totalKeysExamined": keys_examined as i64,
            "totalDocsExamined": docs_examined as i64,
            "executionSuccess": true,
        };
        es.insert("executionTimeMillis", 0_i64);
        out.insert("executionStats", es);
    }
    out
}

pub fn handle_db_stats(engine: &Engine, body: &Document) -> Document {
    let db = if let Some(Bson::String(s)) = body.get("dbStats").or_else(|| body.get("dbstats")) {
        s.clone()
    } else {
        get_db_from_body(body)
    };
    let colls = engine.list_collections(&db).unwrap_or_default();
    let mut objects = 0_i64;
    let mut data_size = 0_i64;
    let mut indexes = 0_i32;
    for coll in &colls {
        objects += engine.count_documents(&db, coll).unwrap_or(0) as i64;
        data_size += engine.estimate_coll_bytes(&db, coll) as i64;
        indexes += engine.list_indexes(&db, coll).len() as i32;
    }
    let avg_obj = if objects > 0 { data_size / objects } else { 0 };
    // storageSize mirrors dataSize: everything lives in RAM, there is no
    // separate on-disk footprint. Index bytes are not accounted separately
    // (CoW trees share structure with the documents), so they report 0.
    doc! {
        "db": db,
        "collections": colls.len() as i32,
        "objects": objects,
        "avgObjSize": avg_obj,
        "dataSize": data_size,
        "storageSize": data_size,
        "indexes": indexes,
        "indexSize": 0_i64,
        "ok": 1.0
    }
}

pub fn handle_coll_stats(engine: &Engine, body: &Document) -> Document {
    let coll = body
        .get("collStats")
        .or_else(|| body.get("collstats"))
        .and_then(|v| {
            if let Bson::String(s) = v {
                Some(s.clone())
            } else {
                None
            }
        })
        .unwrap_or_default();
    let db = get_db_from_body(body);
    let count = engine.count_documents(&db, &coll).unwrap_or(0) as i64;
    let size = engine.estimate_coll_bytes(&db, &coll) as i64;
    let avg_obj = if count > 0 { size / count } else { 0 };
    let index_sizes = engine.index_sizes(&db, &coll);
    let total_index_size: i64 = index_sizes.iter().map(|(_, bytes)| *bytes).sum();
    let mut sizes_doc = Document::new();
    for (name, bytes) in &index_sizes {
        sizes_doc.insert(name.clone(), super::common::num(*bytes));
    }
    let nindexes = engine.list_indexes(&db, &coll).len() as i32;
    // Sizes and counts are narrow integers when they fit, the way mongod
    // writes them: a small collection answers `count: 3`, not a NumberLong.
    let mut out = doc! {
        "ns": format!("{}.{}", db, coll),
        "size": super::common::num(size),
        "count": super::common::num(count),
        "avgObjSize": super::common::num(avg_obj),
        "numOrphanDocs": super::common::num(0),
        "storageSize": super::common::num(size),
        "freeStorageSize": super::common::num(0),
        "capped": engine.is_capped(&db, &coll),
    };
    if let Some((max_size, max_docs)) = engine.capped_options(&db, &coll) {
        if let Some(max_docs) = max_docs {
            out.insert("max", Bson::Int64(max_docs as i64));
        }
        out.insert("maxSize", Bson::Int64(max_size as i64));
    }
    out.insert("nindexes", Bson::Int32(nindexes));
    out.insert("indexBuilds", Bson::Array(Vec::new()));
    out.insert("totalIndexSize", super::common::num(total_index_size));
    out.insert("indexSizes", Bson::Document(sizes_doc));
    out.insert(
        "totalSize",
        super::common::num(size.saturating_add(total_index_size)),
    );
    out.insert("scaleFactor", Bson::Int32(1));
    out.insert("ok", Bson::Double(1.0));
    if let Some(ts) = engine.timeseries_options(&db, &coll) {
        let buckets_ns = format!(
            "{}.{}",
            db,
            kryptondb_core::timeseries::buckets_coll_name(&coll)
        );
        let bucket_count = engine
            .count_documents(&db, &kryptondb_core::timeseries::buckets_coll_name(&coll))
            .unwrap_or(0) as i64;
        let mut ts_stats = Document::new();
        ts_stats.insert("bucketsNs", buckets_ns);
        ts_stats.insert("bucketCount", bucket_count);
        ts_stats.insert("timeField", ts.time_field);
        if let Some(meta) = ts.meta_field {
            ts_stats.insert("metaField", meta);
        }
        out.insert("timeseries", Bson::Document(ts_stats));
    }
    out
}
