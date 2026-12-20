//! Admin / flash extension commands.

use std::time::Instant;

use bson::{doc, Bson, Document};

use kryptondb_core::watch::uuid_to_bson;
use kryptondb_core::Engine;

use crate::router::map_engine_error;

pub fn handle_drop_database(engine: &Engine, body: &Document) -> Document {
    let db = get_db_name(body);
    // A SEALED database (a template) refuses the drop, with the same
    // MongoDB-shaped error the write paths use — not `droppedBool: false`,
    // which would read as "there was nothing there".
    if let Err(e) = engine.check_sealed(&db) {
        return map_engine_error(e);
    }
    // The drop is recorded durably before it takes effect, so one the log
    // cannot record fails here instead of being undone by a restart.
    match engine.drop_database(&db) {
        Ok(_) => doc! { "ok": 1.0 },
        Err(e) => map_engine_error(e),
    }
}

/// drop: "coll", removes the collection entirely. Mirrors mongod's ns + nIndexesWas response.
pub fn handle_drop_collection(engine: &Engine, body: &Document) -> Document {
    let db = get_db_name(body);
    let coll = body
        .get("drop")
        .and_then(|v| {
            if let Bson::String(s) = v {
                Some(s.clone())
            } else {
                None
            }
        })
        .unwrap_or_default();
    if coll.is_empty() {
        return doc! { "ok": 0.0, "errmsg": "drop requires collection name", "code": 2_i32 };
    }
    // A SEALED database (a template) refuses the drop, with the same
    // MongoDB-shaped error the write paths use.
    if let Err(e) = engine.check_sealed(&db) {
        return map_engine_error(e);
    }
    // The drop is recorded durably before it takes effect, so one the log
    // cannot record fails here instead of being undone by a restart.
    match engine.drop_collection(&db, &coll) {
        Ok(dropped) => {
            doc! { "ok": 1.0, "ns": format!("{}.{}", db, coll), "nIndexesWas": if dropped { 1 } else { 0 }, "dropped": dropped }
        }
        Err(e) => map_engine_error(e),
    }
}

pub fn handle_fork_database(engine: &Engine, body: &Document) -> Document {
    let source = match body.get("forkDatabase") {
        Some(Bson::String(s)) => s.clone(),
        _ => {
            return doc! { "ok": 0.0, "errmsg": "forkDatabase requires source db string", "code": 2_i32 }
        }
    };
    let target = match body.get("as") {
        Some(Bson::String(s)) => s.clone(),
        _ => {
            return doc! { "ok": 0.0, "errmsg": "forkDatabase requires 'as' target", "code": 2_i32 }
        }
    };
    let ttl = body.get("ttlMillis").and_then(|v| match v {
        Bson::Int64(n) if *n > 0 => Some(std::time::Duration::from_millis(*n as u64)),
        Bson::Int32(n) if *n > 0 => Some(std::time::Duration::from_millis(*n as u64)),
        _ => None,
    });
    // `graceMillis` is a KRYPTONDB extension: how long the branch
    // survives after its last session ends. A project that configures a
    // grace sets it here, so the policy travels with the branch.
    let grace = body.get("graceMillis").and_then(|v| match v {
        Bson::Int64(n) if *n > 0 => Some(std::time::Duration::from_millis(*n as u64)),
        Bson::Int32(n) if *n > 0 => Some(std::time::Duration::from_millis(*n as u64)),
        _ => None,
    });
    let t0 = Instant::now();
    match engine.fork_database_with_ttl(&source, &target, ttl) {
        Ok(()) => {
            if let Some(grace) = grace {
                if let Err(e) = engine.set_grace(&target, grace) {
                    return map_engine_error(e);
                }
            }
            let micros = t0.elapsed().as_micros();
            doc! {
                "forked": true,
                "source": source,
                "target": target,
                "time_micros": micros as i64,
                "ok": 1.0
            }
        }
        Err(e) => map_engine_error(e),
    }
}

/// mongod's catalog filter: exact match or $regex on the name field.
fn name_matches(name: &str, filter: Option<&Document>) -> Result<bool, String> {
    name_and_type_matches(name, None, filter)
}

/// The listCollections filter evaluates `name` (string/regex) and `type`
/// ("collection"/"view"/"timeseries"), mongod's rule.
fn name_and_type_matches(
    name: &str,
    coll_type: Option<&str>,
    filter: Option<&Document>,
) -> Result<bool, String> {
    let Some(f) = filter else {
        return Ok(true);
    };
    if f.is_empty() {
        return Ok(true);
    }
    let mut ok = true;
    if let Some(pred) = f.get("name") {
        ok = match pred {
            Bson::String(want) => name == want,
            Bson::RegularExpression(re) => {
                let built =
                    kryptondb_core::document::compile_query_regex(&re.pattern, &re.options)?;
                built.is_match(name).unwrap_or(false)
            }
            Bson::Document(d) if d.contains_key("$regex") => {
                let Some(pattern) = d.get_str("$regex").ok() else {
                    return Ok(false);
                };
                let opts = d.get_str("$options").unwrap_or_default();
                let built = kryptondb_core::document::compile_query_regex(pattern, opts)?;
                built.is_match(name).unwrap_or(false)
            }
            _ => false,
        };
    }
    if ok {
        if let Some(Bson::String(want)) = f.get("type") {
            ok = coll_type == Some(want.as_str());
        }
    }
    Ok(ok)
}

/// `listDatabases`: the catalog across every database, so it is an
/// admin-database command and refused (code 13) anywhere else.
pub fn handle_list_databases(engine: &Engine, body: &Document) -> Document {
    if !super::meta::is_admin_db(body) {
        return super::meta::admin_only_error("listDatabases");
    }
    let filter = body.get_document("filter").ok();
    let name_only = matches!(body.get("nameOnly"), Some(Bson::Boolean(true)));
    let dbs = engine.list_databases();
    let mut arr: Vec<Bson> = Vec::new();
    let mut filter_err: Option<String> = None;
    for name in dbs {
        let keep = match filter {
            Some(f) => match name_matches(&name, Some(f)) {
                Ok(k) => k,
                Err(e) => {
                    filter_err = Some(e);
                    false
                }
            },
            None => true,
        };
        if !keep {
            continue;
        }
        arr.push(if name_only {
            Bson::Document(doc! { "name": name })
        } else {
            Bson::Document(doc! { "name": name, "sizeOnDisk": 0_i64, "empty": false })
        });
    }
    if let Some(e) = filter_err {
        return doc! { "ok": 0.0, "errmsg": e, "code": 51091_i32, "codeName": "Location51091" };
    }
    doc! { "databases": Bson::Array(arr), "totalSize": 0_i64, "ok": 1.0 }
}

pub fn handle_list_forks(engine: &Engine) -> Document {
    let forks = engine.list_forks();
    let now = std::time::Instant::now();
    let arr: Vec<Bson> = forks
        .into_iter()
        .map(|(name, colls, total)| {
            let mut d = doc! { "name": name.clone(), "collections": colls as i32, "documents": total as i64, "estimatedBytes": engine.estimate_db_bytes(&name) as i64 };
            // `estimatedBytes` is LOGICAL: a branch of a 10k-document template
            // reports the template's whole size. `ownBytes` is what this branch
            // actually added beyond its fork base, which is what a per-branch
            // memory ceiling is enforced against.
            d.insert("ownBytes", engine.estimate_db_own_bytes(&name) as i64);
            if let Some(dl) = engine.ttl_deadline(&name) {
                let remaining = dl.saturating_duration_since(now).as_secs() as i64;
                d.insert("ttlSecsRemaining", remaining);
            }
            Bson::Document(d)
        })
        .collect();
    doc! { "forks": Bson::Array(arr), "ok": 1.0 }
}

/// Runtime status: databases with size/TTL, memory vs limits.
pub fn handle_runtime_status(router: &crate::router::Router) -> Document {
    let engine = router.engine();
    let forks = engine.list_forks();
    let now = std::time::Instant::now();
    let arr: Vec<Bson> = forks
        .into_iter()
        .map(|(name, colls, total)| {
            let mut d = doc! { "name": name.clone(), "collections": colls as i32, "documents": total as i64, "estimatedBytes": engine.estimate_db_bytes(&name) as i64 };
            d.insert("ownBytes", engine.estimate_db_own_bytes(&name) as i64);
            if let Some(dl) = engine.ttl_deadline(&name) {
                d.insert("ttlSecsRemaining", dl.saturating_duration_since(now).as_secs() as i64);
            }
            Bson::Document(d)
        })
        .collect();
    let watch = engine.watch_registry();
    let mut out = doc! { "databases": Bson::Array(arr), "runtimeBytes": engine.estimate_runtime_bytes() as i64,
    "pinnedDatabases": Bson::Array(engine.pinned_databases().into_iter().map(Bson::String).collect()),
    "sealedDatabases": Bson::Array(engine.sealed_databases().into_iter().map(Bson::String).collect()),
    "watch": {
        "capacity": watch.capacity() as i64,
        "size": watch.len() as i64,
        "oldestSeq": watch.oldest_seq() as i64,
        "latestSeq": watch.latest_seq() as i64,
        "evicted": watch.evicted() as i64,
        "lagResponses": watch.lag_responses() as i64,
    },
    "ok": 1.0 };
    // Structurally deduplicated document bytes: copy-on-write sharing counted
    // once. `runtimeBytes` sums every branch's logical size and over-reports by
    // roughly the branch count; this does not. O(total documents), so it is a
    // cold-path figure for this command only — never on a write path.
    out.insert("residentBytes", engine.estimate_resident_bytes() as i64);
    // Bytes allocated through database writes, counting a shared template once
    // and each branch's divergence separately.
    out.insert(
        "runtimeOwnBytes",
        engine.estimate_runtime_own_bytes() as i64,
    );
    // What the runtime holds besides documents: the index structures, the
    // text postings, and the per-connection/cursor/session resources an
    // operator watches for a leak. Every figure here is a real counter — the
    // index bytes walk the indexes (a cold-path cost) and the rest are O(1).
    let (index_bytes, text_bytes) = engine.estimate_index_bytes();
    let connections = engine.connections();
    let active = connections.iter().filter(|c| c.running.is_some()).count();
    out.insert("indexBytes", Bson::Int64(index_bytes as i64));
    out.insert("textPostingsBytes", Bson::Int64(text_bytes as i64));
    out.insert(
        "resources",
        Bson::Document(doc! {
            "connections": connections.len() as i64,
            "activeOps": active as i64,
            "cursors": {
                "open": router.cursor_count() as i64,
                "max": router.cursor_capacity() as i64,
            },
            "sessions": {
                "open": router.session_count() as i64,
                "max": router.session_activity_cap() as i64,
            },
            "stageMemoryLimitBytes": crate::stage_memory::limit() as i64,
        }),
    );
    out
}

/// `sealDatabase` / `unsealDatabase`: a SEALED database is a template. Its
/// contents cannot be changed, so one agent cannot corrupt the base every
/// future branch inherits. Reads and forks stay allowed.
///
/// This is a KryptonDB product choice, not MongoDB parity: mongod has no
/// sealed database, and its `forkDatabase` leaves the source writable.
pub fn handle_seal_database(engine: &Engine, body: &Document, seal: bool) -> Document {
    let db = match body.get(if seal {
        "sealDatabase"
    } else {
        "unsealDatabase"
    }) {
        Some(Bson::String(s)) => s.clone(),
        _ => get_db_name(body),
    };
    let changed = match if seal {
        engine.seal_database(&db)
    } else {
        engine.unseal_database(&db)
    } {
        Ok(changed) => changed,
        Err(e) => return map_engine_error(e),
    };
    let mut out = doc! { "ok": 1.0, "db": db };
    out.insert(if seal { "sealed" } else { "unsealed" }, changed);
    out
}

/// `pinDatabase` / `unpinDatabase`: a pinned database is never TTL-dropped,
/// however stale its deadline.
pub fn handle_pin_database(engine: &Engine, body: &Document, pin: bool) -> Document {
    let db = match body.get(if pin { "pinDatabase" } else { "unpinDatabase" }) {
        Some(Bson::String(s)) => s.clone(),
        _ => get_db_name(body),
    };
    let changed = match if pin {
        engine.pin_database(&db)
    } else {
        engine.unpin_database(&db)
    } {
        Ok(changed) => changed,
        Err(e) => return map_engine_error(e),
    };
    let mut out = doc! { "ok": 1.0, "db": db };
    out.insert(if pin { "pinned" } else { "unpinned" }, changed);
    out
}

/// The `_id` index entry `listCollections` reports. The implicit index
/// belongs to the collection, so it carries the collection's collation when
/// the collection has one (probed 9.0.9).
fn id_index_echo(engine: &Engine, db: &str, coll: &str) -> Bson {
    let mut id = doc! { "v": 2, "key": { "_id": 1 }, "name": "_id_" };
    if let Some(c) = engine.collection_default_collation(db, coll, None) {
        id.insert("collation", c.spec.to_document());
    }
    Bson::Document(id)
}

pub fn handle_list_collections(engine: &Engine, body: &Document) -> Document {
    let db = get_db_name(body);
    let ns = format!("{}.", db);
    let filter = body.get_document("filter").ok();
    let name_only = matches!(body.get("nameOnly"), Some(Bson::Boolean(true)));
    let mut batch: Vec<Bson> = Vec::new();
    let mut filter_err: Option<String> = None;
    // Views come from the catalog; they have no collection state.
    let view_specs: Vec<(String, kryptondb_core::views::ViewSpec)> = {
        let mut out = Vec::new();
        if let Some(h) = engine.get_handle(&db) {
            let db_state = h.read();
            if let Some(catalog) = db_state.get_collection(kryptondb_core::views::VIEW_CATALOG) {
                for d in catalog.documents.values() {
                    let (Ok(id), Ok(view_on)) =
                        (d.parse().get_str("_id"), d.parse().get_str("viewOn"))
                    else {
                        continue;
                    };
                    let Some(view) = id.strip_prefix(&ns) else {
                        continue;
                    };
                    let pipeline = d
                        .parse()
                        .get_array("pipeline")
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_document().cloned())
                                .collect::<Vec<Document>>()
                        })
                        .unwrap_or_default();
                    out.push((
                        view.to_string(),
                        kryptondb_core::views::ViewSpec {
                            view_on: view_on.to_string(),
                            pipeline,
                            collation: d.parse().get_document("collation").ok().cloned(),
                        },
                    ));
                }
            }
        }
        out
    };
    for (name, vspec) in &view_specs {
        let keep = match filter {
            Some(f) => match name_and_type_matches(name, Some("view"), Some(f)) {
                Ok(k) => k,
                Err(e) => {
                    filter_err = Some(e);
                    false
                }
            },
            None => true,
        };
        if !keep {
            continue;
        }
        if name_only {
            batch.push(Bson::Document(doc! { "name": name }));
            continue;
        }
        let mut options = Document::new();
        options.insert("viewOn", Bson::String(vspec.view_on.clone()));
        // The view's default collation comes back in the same normalised
        // shape a collection's does (probed 9.0.9).
        if let Some(spec) = &vspec.collation {
            if let Ok(Some(c)) = kryptondb_core::collation::parse_collation(Some(spec)) {
                options.insert("collation", Bson::Document(c.spec.to_document()));
            }
        }
        options.insert(
            "pipeline",
            Bson::Array(
                vspec
                    .pipeline
                    .iter()
                    .cloned()
                    .map(Bson::Document)
                    .collect::<Vec<Bson>>(),
            ),
        );
        batch.push(Bson::Document(doc! {
            "name": name,
            "type": "view",
            "options": Bson::Document(options),
            "info": { "readOnly": true },
        }));
    }
    for name in engine.list_collections(&db).unwrap_or_default() {
        let coll_type = if engine.timeseries_options(&db, &name).is_some() {
            "timeseries"
        } else {
            "collection"
        };
        let keep = match filter {
            Some(f) => match name_and_type_matches(&name, Some(coll_type), Some(f)) {
                Ok(k) => k,
                Err(e) => {
                    filter_err = Some(e);
                    false
                }
            },
            None => true,
        };
        if !keep {
            continue;
        }
        batch.push(if name_only {
            Bson::Document(doc! { "name": name })
        } else {
            // Options echo back the way mongod's listCollections does:
            // time-series collections carry `type: "timeseries"`; a
            // collection with pre/post-image recording names the option.
            let mut options = Document::new();
            if engine.pre_and_post_images_enabled(&db, &name) {
                options.insert("changeStreamPreAndPostImages", doc! { "enabled": true });
            }
            // mongod echoes the options the collection was GIVEN: the
            // validator, the validation options, the capped shape (probed
            // 9.0.9).
            if let Some(echo) = engine.collection_options_echo(&db, &name) {
                for (key, value) in echo {
                    options.insert(key, value);
                }
            }
            match engine.timeseries_options(&db, &name) {
                Some(ts) => {
                    // The collection-level TTL sits beside the `timeseries`
                    // document, not inside it, and echoes as an Int64
                    // whatever width the create sent (measured on 9.0.9).
                    if let Some(secs) = ts.expire_after_seconds {
                        options.insert("expireAfterSeconds", Bson::Int64(secs));
                    }
                    let mut opts = Document::new();
                    // mongod echoes the EFFECTIVE bucket span, even when the
                    // create did not name one (probed 9.0.9: the
                    // "hours" granularity answers 2592000).
                    let span = ts.bucket_max_span_seconds.unwrap_or_else(|| {
                        kryptondb_core::timeseries::granularity_seconds(&ts.granularity).1
                    });
                    opts.insert("bucketMaxSpanSeconds", Bson::Int64(span));
                    if let Some(secs) = ts.bucket_rounding_seconds {
                        opts.insert("bucketRoundingSeconds", Bson::Int64(secs));
                    }
                    opts.insert("granularity", Bson::String(ts.granularity.clone()));
                    if let Some(meta) = &ts.meta_field {
                        opts.insert("metaField", Bson::String(meta.clone()));
                    }
                    opts.insert("timeField", Bson::String(ts.time_field.clone()));
                    options.insert("timeseries", Bson::Document(opts));
                    Bson::Document(doc! {
                        "name": name,
                        "type": "timeseries",
                        "options": Bson::Document(options),
                    })
                }
                None => {
                    let uuid = engine
                        .collection_uuid(&db, &name)
                        .and_then(|u| uuid_to_bson(&u))
                        .unwrap_or(Bson::Null);
                    // mongod names the _id index in the entry (probed 9.0.9),
                    // and gives it the collection's collation. A time-series
                    // collection has no _id index and carries no idIndex.
                    let id_index = id_index_echo(engine, &db, &name);
                    Bson::Document(doc! {
                        "name": name,
                        "type": "collection",
                        "options": Bson::Document(options),
                        "info": { "readOnly": false, "uuid": uuid },
                        "idIndex": id_index,
                    })
                }
            }
        });
    }
    if let Some(e) = filter_err {
        return doc! { "ok": 0.0, "errmsg": e, "code": 51091_i32, "codeName": "Location51091" };
    }
    // mongod names the command's namespace in the cursor (probed 9.0.9 and
    // 9.0.9: "<db>.$cmd.listCollections").
    let cursor_ns = format!("{db}.$cmd.listCollections");
    doc! { "cursor": { "id": 0_i64, "ns": cursor_ns, "firstBatch": Bson::Array(batch) }, "ok": 1.0 }
}

pub fn handle_create_collection(engine: &Engine, body: &Document) -> Document {
    // create: collName in body["create"], $db. Honors capped/size/max/validator.
    let db = get_db_name(body);
    let coll = body
        .get("create")
        .and_then(|v| {
            if let Bson::String(s) = v {
                Some(s.clone())
            } else {
                None
            }
        })
        .unwrap_or_default();
    if coll.is_empty() {
        return doc! { "ok": 0.0, "errmsg": "create requires collection name", "code": 2_i32 };
    }
    // A VIEW: {viewOn, pipeline} (with an optional collation). mongod's
    // field rules (probed): pipeline without viewOn is 72, wrong types are
    // 14, and the pipeline obeys the view-stage restrictions.
    let has_pipeline = body.contains_key("pipeline");
    if has_pipeline || body.contains_key("viewOn") {
        let view_on = match body.get("viewOn") {
            Some(Bson::String(v)) => v.clone(),
            Some(other) => {
                let type_name = match other {
                    Bson::Int32(_) | Bson::Int64(_) => "int",
                    Bson::Double(_) => "double",
                    Bson::Boolean(_) => "bool",
                    Bson::Document(_) => "object",
                    Bson::Array(_) => "array",
                    _ => "unknown",
                };
                return doc! {
                    "ok": 0.0,
                    "errmsg": format!("BSON field 'create.viewOn' is the wrong type '{type_name}', expected type 'string'"),
                    "code": 14_i32, "codeName": "TypeMismatch",
                };
            }
            None if has_pipeline => {
                return doc! {
                    "ok": 0.0,
                    "errmsg": "'pipeline' requires 'viewOn' to also be specified",
                    "code": 72_i32, "codeName": "InvalidOptions",
                };
            }
            None => {
                return doc! { "ok": 0.0, "errmsg": "create requires a collection name", "code": 2_i32 }
            }
        };
        let pipeline = match body.get("pipeline") {
            Some(Bson::Array(arr)) => arr
                .iter()
                .filter_map(|v| v.as_document().cloned())
                .collect::<Vec<Document>>(),
            Some(other) if !matches!(other, Bson::Array(_)) => {
                let type_name = match other {
                    Bson::Document(_) => "object",
                    Bson::String(_) => "string",
                    _ => "unknown",
                };
                return doc! {
                    "ok": 0.0,
                    "errmsg": format!("BSON field 'create.pipeline' is the wrong type '{type_name}', expected type 'array'"),
                    "code": 14_i32, "codeName": "TypeMismatch",
                };
            }
            _ => Vec::new(),
        };
        let ns = format!("{}.{}", db, coll);
        if let Err((code, code_name, msg)) = super::views::validate_view_pipeline(&pipeline, &ns) {
            return doc! { "ok": 0.0, "errmsg": msg, "code": code, "codeName": code_name };
        }
        let collation = body.get_document("collation").ok().cloned();
        if let Some(c) = &collation {
            if let Err(e) = kryptondb_core::collation::parse_collation(Some(c)) {
                return doc! { "ok": 0.0, "errmsg": e, "code": 2_i32, "codeName": "BadValue" };
            }
        }
        return match engine.create_view(&db, &coll, view_on, pipeline, collation) {
            Ok(()) => doc! { "ok": 1.0 },
            Err(e) => map_engine_error(e),
        };
    }
    let capped_flag = matches!(body.get("capped"), Some(Bson::Boolean(true)));
    let size = body.get("size").and_then(|v| match v {
        Bson::Int32(n) => Some(*n as usize),
        Bson::Int64(n) => Some(*n as usize),
        Bson::Double(n) => Some(*n as usize),
        _ => None,
    });
    // A cap of zero -- or a negative one -- is NO cap: mongod keeps every
    // document and reports the largest cap it stores, 2147483647, in
    // listCollections (probed 9.0.9 for `max: 0`, `max: 0.0` and
    // `max: -1`). Reading the value as a count evicted every insert, which is
    // silent data loss on a documented "no cap" spelling.
    let max = match body.get("max") {
        Some(Bson::Int32(n)) => Some(*n as i64),
        Some(Bson::Int64(n)) => Some(*n),
        Some(Bson::Double(n)) => Some(*n as i64),
        _ => None,
    }
    .map(|m| {
        if m <= 0 {
            kryptondb_core::collection::CAPPED_MAX_DOCS_UNLIMITED
        } else {
            m as usize
        }
    });
    if capped_flag && size.is_none() {
        return doc! { "ok": 0.0, "errmsg": "capped collection requires size", "code": 2_i32 };
    }
    let capped = if capped_flag {
        Some((size.unwrap_or(1_000_000), max))
    } else {
        None
    };
    let validator = body.get("validator").and_then(|v| match v {
        Bson::Document(d) => Some(d.clone()),
        _ => None,
    });
    // mongod's validationLevel/validationAction: enumerated strings. The
    // level set is mongod's own: 'off', 'moderate', 'strict' and (MongoDB
    // 9.0) 'constraint'. An unknown value is refused with mongod's own
    // words and code (probed 9.0.9).
    let validation_level = match body.get_str("validationLevel") {
        Ok("off") => Some(kryptondb_core::collection::ValidationLevel::Off),
        Ok("moderate") => Some(kryptondb_core::collection::ValidationLevel::Moderate),
        Ok("strict") => Some(kryptondb_core::collection::ValidationLevel::Strict),
        Ok("constraint") => Some(kryptondb_core::collection::ValidationLevel::Constraint),
        Ok(other) => {
            return doc! { "ok": 0.0,
            "errmsg": format!("Enumeration value '{other}' for field 'create.validationLevel' is not a valid value."),
            "code": 2_i32, "codeName": "BadValue" };
        }
        Err(_) => None,
    };
    let validation_action = match body.get_str("validationAction") {
        Ok("error") => Some(kryptondb_core::collection::ValidationAction::Error),
        Ok("warn") => Some(kryptondb_core::collection::ValidationAction::Warn),
        // mongod 8.1+ accepts it; the wire behaviour is the same as "error"
        // (the write is refused with 121) -- probed on 9.0.9.
        Ok("errorAndLog") => Some(kryptondb_core::collection::ValidationAction::ErrorAndLog),
        Ok(other) => {
            return doc! { "ok": 0.0,
            "errmsg": format!("Enumeration value '{other}' for field 'create.validationAction' is not a valid value."),
            "code": 2_i32, "codeName": "BadValue" };
        }
        Err(_) => None,
    };
    let timeseries = match body.get_document("timeseries") {
        Ok(ts) => {
            // mongod's IDL validates the timeseries subdoc's field set
            // (probed 14/14b): `expireAfterSeconds` nested here is 40415 on
            // 8.3 (it is top-level only), as is any unknown field. Explicit
            // bucketRoundingSeconds/bucketMaxSpanSeconds are echoed and used.
            for k in ts.keys() {
                if matches!(
                    k.as_str(),
                    "expireAfterSeconds"
                        | "granularity"
                        | "timeField"
                        | "metaField"
                        | "bucketRoundingSeconds"
                        | "bucketMaxSpanSeconds"
                ) {
                    continue;
                }
                return doc! {
                    "ok": 0.0,
                    "errmsg": format!("BSON field 'create.timeseries.{k}' is an unknown field."),
                    "code": 40415_i32,
                    "codeName": "IDLUnknownField",
                };
            }
            if ts.contains_key("expireAfterSeconds") {
                return doc! {
                    "ok": 0.0,
                    "errmsg": "BSON field 'create.timeseries.expireAfterSeconds' is an unknown field.",
                    "code": 40415_i32,
                    "codeName": "IDLUnknownField",
                };
            }
            let time_field = ts.get_str("timeField").unwrap_or_default().to_string();
            let meta_field = ts.get_str("metaField").ok().map(|s| s.to_string());
            // mongod refuses a timeField or metaField that starts with a
            // dollar sign (probed 9.0.9).
            if time_field.starts_with('$')
                || meta_field.as_deref().is_some_and(|m| m.starts_with('$'))
            {
                return doc! {
                    "ok": 0.0,
                    "errmsg": "The 'timeField' or 'metaField' cannot start with '$'",
                    "code": 2_i32,
                    "codeName": "BadValue",
                };
            }
            let granularity = ts.get_str("granularity").unwrap_or("seconds").to_string();
            let int_or = |v: Option<&Bson>| -> Option<i64> {
                match v {
                    Some(Bson::Int32(n)) => Some(*n as i64),
                    Some(Bson::Int64(n)) => Some(*n),
                    Some(Bson::Double(n)) => Some(*n as i64),
                    _ => None,
                }
            };
            Some(kryptondb_core::collection::TimeSeriesSpec {
                time_field,
                meta_field,
                granularity,
                expire_after_seconds: None,
                bucket_rounding_seconds: int_or(ts.get("bucketRoundingSeconds")),
                bucket_max_span_seconds: int_or(ts.get("bucketMaxSpanSeconds")),
            })
        }
        Err(_) => None,
    };
    // mongod takes `expireAfterSeconds` at the TOP level of `create` for
    // time-series collections (nested inside `timeseries` is 40415, above).
    let expire_top = match body.get("expireAfterSeconds") {
        Some(Bson::Int32(n)) => Some(*n as i64),
        Some(Bson::Int64(n)) => Some(*n),
        Some(Bson::Double(n)) => Some(*n as i64),
        _ => None,
    };
    let timeseries = match (timeseries, expire_top) {
        (Some(mut ts), Some(secs)) if ts.expire_after_seconds.is_none() => {
            ts.expire_after_seconds = Some(secs);
            Some(ts)
        }
        (ts, _) => ts,
    };
    // mongod 8.3 rejects combinations that change what a ts collection is
    // (probed 14): capped and validators are not allowed with timeseries.
    if timeseries.is_some() {
        let ns = format!("{}.{}", db, coll);
        if matches!(body.get("capped"), Some(Bson::Boolean(true))) {
            return doc! {
                "ok": 0.0,
                "errmsg": format!("{ns}: 'timeseries' is not allowed with 'capped'"),
                "code": 72_i32,
                "codeName": "InvalidOptions",
            };
        }
        if body.contains_key("validator") {
            return doc! {
                "ok": 0.0,
                "errmsg": format!("{ns}: 'timeseries' is not allowed with 'validator'"),
                "code": 72_i32,
                "codeName": "InvalidOptions",
            };
        }
    }
    // `changeStreamPreAndPostImages: {enabled: bool}` opts the collection's
    // events into carrying pre/post images.
    let images = body
        .get_document("changeStreamPreAndPostImages")
        .ok()
        .map(|spec| matches!(spec.get("enabled"), Some(Bson::Boolean(true))))
        .unwrap_or(false);
    let is_ts = timeseries.is_some();
    // The collection's DEFAULT collation: parsed before anything is created,
    // so a bad spec leaves no collection behind (mongod parses the command
    // first, then runs it), and stored on the collection after the create so
    // every query and write that names no collation inherits it.
    let default_collation = match body.get_document("collation").ok() {
        Some(spec) => match kryptondb_core::collation::parse_collation(Some(spec)) {
            Ok(c) => c,
            Err(e) => {
                return doc! { "ok": 0.0, "errmsg": e, "code": 2_i32, "codeName": "BadValue" };
            }
        },
        None => None,
    };
    match engine.create_collection_opts(
        &db,
        &coll,
        capped,
        validator,
        validation_level,
        validation_action,
        timeseries,
        images,
    ) {
        Ok(()) => {
            if let Some(collator) = default_collation {
                if let Err(e) = engine.set_default_collation(&db, &coll, collator) {
                    return map_engine_error(e);
                }
            }
            // GridFS buckets are plain collections the DRIVER manages: probed on
            // live mongod 9.0.9, creating `fs.files` does NOT auto-create
            // `fs.chunks` or any index, the official driver does both itself
            // (create_collection + {filename:1, uploadDate:1} / {files_id:1, n:1},
            // both non-unique) at first upload. No server-side magic.
            push_expanded_event(
                engine,
                "create",
                &db,
                &coll,
                Some(doc! {
                    "idIndex": { "v": 2_i32, "key": { "_id": 1_i32 }, "name": "_id_" }
                }),
                None,
                Some(if is_ts { "timeseries" } else { "collection" }),
            );
            doc! { "ok": 1.0 }
        }
        Err(e) => map_engine_error(e),
    }
}

/// Record one `showExpandedEvents` DDL event with the collection UUID and the
/// probed sub-document. Mongod writes these to the oplog regardless of open
/// streams; every stream filters them unless it opted in.
fn push_expanded_event(
    engine: &Engine,
    op: &'static str,
    db: &str,
    coll: &str,
    operation_description: Option<Document>,
    state_before_change: Option<Document>,
    ns_type: Option<&str>,
) {
    engine.watch_registry().push_expanded(
        op,
        &std::sync::Arc::<str>::from(format!("{db}.{coll}")),
        engine
            .collection_uuid(db, coll)
            .map(std::sync::Arc::<str>::from),
        operation_description,
        state_before_change,
        ns_type.map(|s| s.to_string()),
    );
}

/// The `operationDescription` of a `modify` event: exactly the collMod options
/// the command changed, plus mongod's `stateBeforeChange` envelope.
fn push_modify_event(engine: &Engine, db: &str, coll: &str, body: &Document) {
    let mut desc = Document::new();
    for key in [
        "validator",
        "validationLevel",
        "validationAction",
        "changeStreamPreAndPostImages",
        "index",
        "timeseries",
        "expireAfterSeconds",
    ] {
        if let Some(v) = body.get(key) {
            desc.insert(key, v.clone());
        }
    }
    let state = engine.collection_uuid(db, coll).map(|uuid| {
        let uuid = uuid_to_bson(&uuid).unwrap_or(Bson::String(uuid));
        doc! { "collectionOptions": { "uuid": uuid } }
    });
    push_expanded_event(engine, "modify", db, coll, Some(desc), state, None);
}

/// mongod's IDL parse failure for a `createIndexes` without its array.
fn missing_indexes() -> Document {
    doc! {
        "ok": 0.0,
        "errmsg": "BSON field 'createIndexes.indexes' is missing but a required field",
        "code": 40414_i32,
        "codeName": "IDLFailedToParse",
    }
}

pub fn handle_create_indexes(engine: &Engine, body: &Document) -> Document {
    // createIndexes: collName, indexes: [{key: {field: dir}, name: ...}]
    let db = get_db_name(body);
    let coll = body
        .get("createIndexes")
        .and_then(|v| {
            if let Bson::String(s) = v {
                Some(s.clone())
            } else {
                None
            }
        })
        .or_else(|| {
            body.get("create").and_then(|v| {
                if let Bson::String(s) = v {
                    Some(s.clone())
                } else {
                    None
                }
            })
        })
        .unwrap_or_default();
    // mongod's IDL parse for the plural: `indexes` is a required array, so a
    // missing or null value is 40414, a non-array is a type error, and an
    // empty array is a BadValue refusal (measured on 9.0.9). All three come
    // before the namespace is resolved.
    let indexes = match body.get("indexes") {
        Some(Bson::Array(a)) if a.is_empty() => {
            return doc! {
                "ok": 0.0,
                "errmsg": "Must specify at least one index to create",
                "code": 2_i32,
                "codeName": "BadValue",
            }
        }
        Some(Bson::Array(a)) => a.clone(),
        Some(Bson::Null) | None => return missing_indexes(),
        Some(other) => {
            return doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "BSON field 'createIndexes.indexes' is the wrong type '{}', expected type 'array'",
                    crate::commands::aggregation::bson_type_name(other)
                ),
                "code": 14_i32,
                "codeName": "TypeMismatch",
            }
        }
    };
    // A compound key is ONE index. Splitting it into one index per field
    // would silently drop the joint ordering the client asked for, so the
    // whole key document goes to the engine as a single index.
    let mut specs: Vec<IndexRequest> = Vec::new();
    let mut raw_specs: Vec<Document> = Vec::new();
    for idx in indexes {
        let Bson::Document(idoc) = idx else {
            continue;
        };
        // mongod's validateIndexSpec: the key and name are required, the
        // field set is closed, unknown fields are invalid (197), and the
        // key pattern obeys the plugin rules, all with the spec echoed
        // mongod-style.
        let (weights, ttl) = match validate_index_spec(&idoc) {
            Ok(parsed) => parsed,
            Err((code, code_name, msg)) => {
                return doc! { "ok": 0.0, "errmsg": msg, "code": code, "codeName": code_name };
            }
        };
        let Some(Bson::Document(key)) = idoc.get("key") else {
            continue;
        };
        specs.push(IndexRequest::from_spec(&idoc, key.clone(), weights, ttl));
        raw_specs.push(idoc.clone());
    }
    // mongod: createIndexes on a view is a command error (166).
    if engine.is_view(&db, &coll) {
        return doc! {
            "ok": 0.0,
            "errmsg": format!("Namespace {}.{} is a view, not a collection", db, coll),
            "code": 166_i32, "codeName": "Location166",
        };
    }
    // mongod 8.3 restricts which indexes a time-series collection may carry
    // (probed 14b): unique and text are refused outright, and a TTL index
    // requires a partialFilterExpression on the metaField. Plain, hashed,
    // geospatial and meta/time keys ride normally.
    if let Some(spec) = engine.timeseries_options(&db, &coll) {
        for raw in &raw_specs {
            let Some(Bson::Document(key)) = raw.get("key") else {
                continue;
            };
            let is_text = key
                .values()
                .any(|v| matches!(v, Bson::String(s) if s == "text"));
            if is_text {
                return doc! {
                    "ok": 0.0,
                    "errmsg": "Text indexes are not supported on time-series collections",
                    "code": 72_i32, "codeName": "InvalidOptions",
                };
            }
            if index_option_true(raw.get("unique")) {
                return doc! {
                    "ok": 0.0,
                    "errmsg": "Unique indexes are not supported on time-series collections",
                    "code": 72_i32, "codeName": "InvalidOptions",
                };
            }
            let has_ttl = raw
                .get("expireAfterSeconds")
                .map(|v| !matches!(v, Bson::Null))
                .unwrap_or(false);
            if has_ttl {
                let covers_meta = raw
                    .get_document("partialFilterExpression")
                    .ok()
                    .zip(spec.meta_field.as_ref())
                    .map(|(pf, m)| pf.contains_key(m.as_str()))
                    .unwrap_or(false);
                if !covers_meta {
                    return doc! {
                        "ok": 0.0,
                        "errmsg": "TTL indexes on time-series collections require a partialFilterExpression on the metaField",
                        "code": 72_i32, "codeName": "InvalidOptions",
                    };
                }
            }
        }
    }
    // mongod counts the _id index in both counters.
    let num_before = engine.list_indexes(&db, &coll).len() as i32;
    // mongod says in the reply whether the command created the collection
    // itself (probed 9.0.9: `createdCollectionAutomatically`). Inside a
    // transaction it also says `true` for a collection an EARLIER statement of
    // the same transaction created, because the command's catalog write is
    // what brings the namespace into being (probed 9.0.9).
    let existed = engine
        .list_collections(&db)
        .map(|names| names.iter().any(|n| n == &coll))
        .unwrap_or(false);
    let created_by_this_transaction = engine
        .collection_created_in_transaction(&db, &coll)
        .unwrap_or(false);
    let mut num = 0;
    let mut created_specs: Vec<Document> = Vec::new();
    let requested = raw_specs.len();
    for (req, raw) in specs.into_iter().zip(raw_specs) {
        // A per-index collation is parsed like mongod: an invalid one fails
        // the command loudly with BadValue. An index that names none
        // inherits the collection's default collation (mongod's rule), so
        // the index keys and the queries that use it agree.
        let collation = match kryptondb_core::collation::parse_collation(req.collation.as_ref()) {
            Ok(Some(c)) => Some(c),
            Ok(None) if req.collation.is_none() => {
                engine.collection_default_collation(&db, &coll, None)
            }
            Ok(None) => None,
            Err(e) => {
                return doc! { "ok": 0.0, "errmsg": e, "code": 2_i32, "codeName": "BadValue" };
            }
        };
        // A text index carries its own options: the weights, the default
        // language and the language-override field.
        let text_options = if req
            .key
            .values()
            .any(|v| matches!(v, Bson::String(s) if s == "text"))
        {
            Some(kryptondb_core::collection::TextIndexOptions {
                weights: req.weights.clone(),
                default_language: req
                    .default_language
                    .clone()
                    .unwrap_or_else(|| "english".into()),
                language_override: Some(
                    req.language_override
                        .clone()
                        .unwrap_or_else(|| "language".into()),
                ),
            })
        } else {
            None
        };
        match engine.create_index_with_raw_spec(
            &db,
            &coll,
            &req.key,
            req.name.clone(),
            req.expire_after_seconds,
            collation,
            req.unique,
            req.sparse,
            req.partial_filter.clone(),
            text_options,
            req.bucket_size,
            Some(&raw),
        ) {
            Ok(created) => {
                if created {
                    num += 1;
                    created_specs.push(raw.clone());
                }
            }
            Err(e) => return map_engine_error(e),
        }
    }
    if !created_specs.is_empty() {
        let indexes: Vec<Bson> = created_specs
            .iter()
            .map(|spec| {
                let mut fixed = spec.clone();
                if !fixed.contains_key("v") {
                    fixed.insert("v", 2_i32);
                }
                Bson::Document(fixed)
            })
            .collect();
        push_expanded_event(
            engine,
            "createIndexes",
            &db,
            &coll,
            Some(doc! { "indexes": Bson::Array(indexes) }),
            None,
            None,
        );
    }
    let mut reply = doc! {
        "ok": 1.0,
        "numIndexesBefore": num_before,
        "numIndexesAfter": num_before + num as i32,
    };
    // A build that created nothing says why and stops there: mongod leaves
    // `createdCollectionAutomatically` out of that reply (probed 9.0.9).
    if num == 0 {
        reply.insert("note", "all indexes already exist");
    } else {
        reply.insert(
            "createdCollectionAutomatically",
            !existed || created_by_this_transaction,
        );
        if num < requested {
            // Some of the requested indexes were already there.
            reply.insert("note", "index already exists");
        }
    }
    reply
}

/// A text index's weights, converted the way mongod converts them: an
/// int32 per field.
type TextWeights = Vec<(String, i32)>;

/// One `createIndexes` entry: the key pattern plus its options.
struct IndexRequest {
    key: Document,
    name: Option<String>,
    expire_after_seconds: Option<i32>,
    unique: bool,
    sparse: bool,
    partial_filter: Option<Document>,
    collation: Option<Document>,
    /// The text index's per-field weights, already converted the way
    /// mongod converts them (integers).
    weights: TextWeights,
    /// The text index's default language.
    default_language: Option<String>,
    /// The document field holding a per-document language.
    language_override: Option<String>,
    /// The time-series bucket size the client asked for (mongod's
    /// `bucketSize` index option), a number.
    bucket_size: Option<f64>,
}

/// A boolean index option as mongod reads it: an explicit boolean is itself,
/// a number is true when non-zero, and null/undefined are false. Callers pass
/// truthy non-booleans (`unique: 1`), and mongod coerces them rather than
/// dropping them, so someone who believes uniqueness is enforced gets it
/// enforced.
fn index_option_true(value: Option<&Bson>) -> bool {
    match value {
        None | Some(Bson::Null) | Some(Bson::Undefined) => false,
        Some(Bson::Boolean(b)) => *b,
        Some(v) => kryptondb_core::document::as_f64(v)
            .map(|n| n != 0.0)
            .unwrap_or(true),
    }
}

impl IndexRequest {
    fn from_spec(spec: &Document, key: Document, weights: TextWeights, ttl: Option<i32>) -> Self {
        let name = match spec.get("name") {
            Some(Bson::String(s)) => Some(s.clone()),
            _ => None,
        };
        IndexRequest {
            key,
            name,
            expire_after_seconds: ttl,
            unique: index_option_true(spec.get("unique")),
            sparse: index_option_true(spec.get("sparse")),
            partial_filter: spec.get_document("partialFilterExpression").ok().cloned(),
            collation: spec.get_document("collation").ok().cloned(),
            weights,
            default_language: spec.get_str("default_language").ok().map(|s| s.to_string()),
            language_override: spec
                .get_str("language_override")
                .ok()
                .map(|s| s.to_string()),
            bucket_size: spec
                .get("bucketSize")
                .and_then(kryptondb_core::document::as_f64),
        }
    }
}

/// mongod's `validateIndexSpec` surface: required fields, the closed field
/// set, key-pattern value rules, and the plugin rules. Errors carry mongod's
/// code and the "Error in specification" context with the spec echoed
/// mongod-style (probes 12d/12e/12f).
fn validate_index_spec(
    idoc: &Document,
) -> Result<(TextWeights, Option<i32>), (i32, &'static str, String)> {
    fn render(d: &Document) -> String {
        kryptondb_core::collection::render_mongod_spec(d)
    }
    // mongod's fixSpec appends v:2 before the later checks, so those echoes
    // include it.
    fn fixed(idoc: &Document, msg: String) -> String {
        let mut fixed_doc = idoc.clone();
        if !fixed_doc.contains_key("v") {
            fixed_doc.insert("v", Bson::Int32(2));
        }
        format!(
            "Error in specification {} :: caused by :: {msg}",
            render(&fixed_doc)
        )
    }
    let echo = render(idoc);
    let Some(Bson::Document(key)) = idoc.get("key") else {
        return Err((
            9,
            "FailedToParse",
            format!(
                "Error in specification {echo} :: caused by :: The 'key' field is a required property of an index specification"
            ),
        ));
    };
    let Some(Bson::String(name)) = idoc.get("name") else {
        return Err((
            9,
            "FailedToParse",
            format!(
                "Error in specification {echo} :: caused by :: The 'name' field is a required property of an index specification"
            ),
        ));
    };
    // mongod reserves the `_id_` index name for the _id index itself
    // (probed 9.0.9): an index named `_id_` is refused with the
    // key pattern it found.
    if name == "_id_" {
        return Err((
            2,
            "BadValue",
            format!(
                "The index name '_id_' is reserved for the _id index, which must have key pattern {{_id: 1}}, found key: {}",
                render(key)
            ),
        ));
    }
    // `hidden` is a boolean index option; a non-boolean is a type error,
    // not a value to ignore.
    if let Some(hidden) = idoc.get("hidden") {
        if !matches!(hidden, Bson::Boolean(_)) {
            return Err((
                14,
                "TypeMismatch",
                fixed(
                    idoc,
                    format!(
                        "The field 'hidden' must be a bool, but found {}",
                        crate::commands::aggregation::bson_type_name(hidden)
                    ),
                ),
            ));
        }
    }
    // Fields mongod's spec validation accepts (probed set, 12e/12f).
    let mut allowed: std::collections::HashSet<&str> = [
        "key",
        "name",
        "v",
        "unique",
        "sparse",
        "expireAfterSeconds",
        "background",
        "hidden",
        "storageEngine",
        "collation",
        "partialFilterExpression",
        "ns",
        "dropDups",
        "bits",
        "min",
        "max",
        "default_language",
        "language_override",
        "textIndexVersion",
        "2dsphereIndexVersion",
        "weights",
        "clustered",
        "wildcardProjection",
        "bucketSize",
    ]
    .into_iter()
    .collect();
    // A time-series index carries its bucketing options.
    let plugin = key.values().find_map(|v| match v {
        Bson::String(s) => Some(s.clone()),
        _ => None,
    });
    if plugin.is_none() {
        allowed.insert("bucketRoundingSeconds");
        allowed.insert("bucketMaxSpanSeconds");
    }
    for field in idoc.keys() {
        if !allowed.contains(field.as_str()) {
            return Err((
                197,
                "InvalidIndexSpecificationOption",
                format!(
                    "Error in specification {echo} :: caused by :: The field '{field}' is not valid for an index specification. Specification: {echo}"
                ),
            ));
        }
    }
    // mongod's IDL type check for the bucket size: it must be a number.
    // mongod accepts it on ANY index, with any numeric value, and stores
    // it as a double whatever the client sent (probed against 9.0.9).
    if let Some(value) = idoc.get("bucketSize") {
        if !matches!(
            value,
            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
        ) {
            return Err((
                14,
                "TypeMismatch",
                format!(
                    "Error in specification {echo} :: caused by :: The field 'bucketSize' must be a number, but got {}",
                    bson_type_label(value)
                ),
            ));
        }
    }
    if name.is_empty() {
        return Err((
            67,
            "CannotCreateIndex",
            fixed(idoc, "index name cannot be empty".into()),
        ));
    }
    // A text index's default_language must be one mongod 8.3 registers
    // (probed 15: "none" + 15 languages with aliases; arabic/persian are NOT
    // valid on text index version 2/3, code 67 with the fixed-echo shape).
    if let Some(Bson::String(lang)) = idoc.get("default_language") {
        if !kryptondb_core::text::is_supported_language(lang) {
            return Err((
                67,
                "CannotCreateIndex",
                fixed(idoc, "default_language is not valid".into()),
            ));
        }
    }
    // Everything below echoes the spec as the client wrote it.
    let echo = render(idoc);
    if let Some(plugin) = &plugin {
        if !["2d", "2dsphere", "text", "hashed"].contains(&plugin.as_str()) {
            return Err((
                67,
                "CannotCreateIndex",
                format!(
                    "Error in specification {echo} :: caused by :: Unknown index plugin '{plugin}'"
                ),
            ));
        }
    }
    // The index version: only v1 and v2 exist.
    let version = match idoc.get("v") {
        Some(Bson::Int32(n)) => Some(*n as i64),
        Some(Bson::Int64(n)) => Some(*n),
        Some(Bson::Double(n)) => Some(*n as i64),
        _ => None,
    };
    if let Some(v) = version {
        if v != 1 && v != 2 {
            return Err((
                67,
                "CannotCreateIndex",
                format!(
                    "Error in specification {echo} :: caused by :: Invalid index specification {echo}; cannot create an index with v={v}"
                ),
            ));
        }
    }
    for (field, dir) in key.iter() {
        if let Bson::String(s) = dir {
            // A field name starting with '$' is illegal unless the index is
            // a wildcard index (mongod's rule).
            if field.starts_with('$') && plugin.as_deref() != Some("$**") {
                return Err((
                    67,
                    "CannotCreateIndex",
                    format!(
                        "Error in specification {echo} :: caused by :: Index key contains an illegal field name: field name starts with '$'."
                    ),
                ));
            }
            if let Some(p) = &plugin {
                if s.as_str() != p.as_str() {
                    return Err((
                        67,
                        "CannotCreateIndex",
                        format!(
                            "Error in specification {echo} :: caused by :: Can't use more than one index plugin for a single index."
                        ),
                    ));
                }
            }
            continue;
        }
        match dir {
            Bson::Double(d) if d.is_nan() => {
                return Err((
                    67,
                    "CannotCreateIndex",
                    format!(
                        "Error in specification {echo} :: caused by :: Values in the index key pattern cannot be NaN."
                    ),
                ))
            }
            Bson::Double(d) if *d == 0.0 => {
                return Err((
                    67,
                    "CannotCreateIndex",
                    format!(
                        "Error in specification {echo} :: caused by :: Values in the index key pattern cannot be 0."
                    ),
                ))
            }
            Bson::Int32(0) | Bson::Int64(0) => {
                return Err((
                    67,
                    "CannotCreateIndex",
                    format!(
                        "Error in specification {echo} :: caused by :: Values in the index key pattern cannot be 0."
                    ),
                ))
            }
            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) => {}
            other => {
                let type_name = match other {
                    Bson::Boolean(_) => "bool",
                    Bson::Null => "null",
                    Bson::Document(_) => "object",
                    Bson::Array(_) => "array",
                    Bson::DateTime(_) => "date",
                    Bson::Binary(_) => "binData",
                    Bson::ObjectId(_) => "objectId",
                    Bson::Timestamp(_) => "timestamp",
                    _ => "unknown",
                };
                return Err((
                    67,
                    "CannotCreateIndex",
                    format!(
                        "Error in specification {echo} :: caused by :: Values in v:2 index key pattern cannot be of type {type_name}. Only numbers > 0, numbers < 0, and strings are allowed."
                    ),
                ));
            }
        }
    }
    // A TTL's `expireAfterSeconds`: any BSON numeric width is accepted, the
    // value is converted the way the reference converts it, and a converted
    // value that falls outside the 32-bit range or below zero is a
    // CannotCreateIndex (measured on 9.0.9, where the echo is the spec the
    // client wrote, without the v:2 the later checks add).
    let ttl = match idoc.get("expireAfterSeconds") {
        None => None,
        Some(value) => match kryptondb_core::collection::ttl_int32(value) {
            None => {
                return Err((
                    67,
                    "CannotCreateIndex",
                    format!(
                        ". Index spec: {echo} :: caused by :: TTL index 'expireAfterSeconds' option must be numeric, but received a type of '{}'",
                        crate::commands::aggregation::bson_type_name(value)
                    ),
                ))
            }
            Some(kryptondb_core::collection::TtlInt::OutOfRange) => {
                return Err((
                    67,
                    "CannotCreateIndex",
                    format!(
                        ". Index spec: {echo} :: caused by :: TTL index 'expireAfterSeconds' must be within the range of a 32-bit integer"
                    ),
                ))
            }
            Some(kryptondb_core::collection::TtlInt::Value(secs)) if secs < 0 => {
                return Err((
                    67,
                    "CannotCreateIndex",
                    format!(
                        ". Index spec: {echo} :: caused by :: TTL index 'expireAfterSeconds' option cannot be less than 0"
                    ),
                ))
            }
            Some(kryptondb_core::collection::TtlInt::Value(secs)) => Some(secs),
        },
    };
    // Plugin-only fields: weights belong to text, wildcardProjection to a
    // wildcard index, clustered requires unique.
    //
    // The text index's weights, the way mongod reads them (probed against
    // mongod 9.0.9): the field's own type first (a value that is neither
    // an object nor a string nor an array is a TypeMismatch), then the
    // index type (weights only exist on a text index), then the weights'
    // own shape (a string or an array is not an object), then every
    // weight's type, and only then every weight's range.
    let mut weights: TextWeights = Vec::new();
    if let Some(value) = idoc.get("weights") {
        let not_a_text_index = |echo: &str| {
            (
                67_i32,
                "CannotCreateIndex",
                format!(
                    "Error in specification {echo} :: caused by :: Invalid index specification {echo}; the field 'weights' can only be specified with text indexes"
                ),
            )
        };
        match value {
            Bson::Document(map) => {
                if plugin.as_deref() != Some("text") {
                    return Err(not_a_text_index(&echo));
                }
                for (field, weight) in map {
                    let Some(weight) = kryptondb_core::text::weight_to_int32(weight) else {
                        return Err((
                            67,
                            "CannotCreateIndex",
                            fixed(idoc, "weight for text index needs numeric type".into()),
                        ));
                    };
                    // mongod's interval is the exclusive one (0, 100000).
                    if weight <= 0 || weight >= 100_000 {
                        return Err((
                            67,
                            "CannotCreateIndex",
                            fixed(
                                idoc,
                                format!(
                                    "text index weight must be in the exclusive interval (0,100000) but found: {weight}"
                                ),
                            ),
                        ));
                    }
                    weights.push((field.clone(), weight));
                }
            }
            Bson::String(_) | Bson::Array(_) => {
                if plugin.as_deref() != Some("text") {
                    return Err(not_a_text_index(&echo));
                }
                return Err((
                    67,
                    "CannotCreateIndex",
                    fixed(idoc, "text index option 'weights' must be an object".into()),
                ));
            }
            other => {
                return Err((
                    14,
                    "TypeMismatch",
                    format!(
                        "Error in specification {echo} :: caused by :: The field 'weights' must be an object, but got {}",
                        bson_type_label(other)
                    ),
                ));
            }
        }
    }
    if idoc.contains_key("wildcardProjection") && plugin.as_deref() != Some("$**") {
        return Err((
            2,
            "BadValue",
            format!(
                "Error in specification {echo} :: caused by :: The field 'wildcardProjection' is only allowed in 'wildcard' indexes"
            ),
        ));
    }
    if idoc.contains_key("clustered") && !matches!(idoc.get("unique"), Some(Bson::Boolean(true))) {
        return Err((
            67,
            "CannotCreateIndex",
            format!(
                "Error in specification {echo} :: caused by :: The 'unique' field is required when 'clustered' is specified"
            ),
        ));
    }
    Ok((weights, ttl))
}

/// `dropIndexes`: by name, by key pattern, or `*` (every index but `_id`).
pub fn handle_drop_indexes(engine: &Engine, body: &Document) -> Document {
    let db = get_db_name(body);
    let coll = body
        .get("dropIndexes")
        .and_then(|v| {
            if let Bson::String(s) = v {
                Some(s.clone())
            } else {
                None
            }
        })
        .unwrap_or_default();
    if coll.is_empty() {
        return doc! { "ok": 0.0, "errmsg": "dropIndexes requires collection name", "code": 2_i32 };
    }
    let target = body.get("index").cloned();
    let Some(target) = target else {
        return doc! { "ok": 0.0, "errmsg": "dropIndexes requires an index name or key pattern", "code": 2_i32 };
    };
    // Capture the specs before the indexes disappear: the DDL event names
    // every index the command removed (`*` removes them all but `_id_`).
    let removed_specs: Vec<_> = engine
        .list_indexes(&db, &coll)
        .into_iter()
        .filter(|i| match &target {
            Bson::String(name) if name == "*" => i.name != "_id_",
            Bson::String(name) => i.name == *name,
            Bson::Document(key) => i.key == *key,
            _ => false,
        })
        .collect();
    match engine.drop_index(&db, &coll, &target) {
        Ok(n) => {
            if !removed_specs.is_empty() {
                let indexes: Vec<Bson> = removed_specs
                    .iter()
                    .map(|i| {
                        Bson::Document(doc! {
                            "v": 2_i32,
                            "key": i.key.clone(),
                            "name": i.name.clone(),
                        })
                    })
                    .collect();
                push_expanded_event(
                    engine,
                    "dropIndexes",
                    &db,
                    &coll,
                    Some(doc! { "indexes": Bson::Array(indexes) }),
                    None,
                    None,
                );
            }
            doc! { "ok": 1.0, "nIndexesWas": n as i32 }
        }
        Err(e) => map_engine_error(e),
    }
}

/// `collMod`: validator/validationLevel/validationAction,
/// changeStreamPreAndPostImages, and an existing index's TTL.
pub fn handle_coll_mod(engine: &Engine, body: &Document) -> Document {
    let db = get_db_name(body);
    let coll = body
        .get("collMod")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if coll.is_empty() {
        return doc! { "ok": 0.0, "errmsg": "collMod requires a collection name", "code": 2_i32, "codeName": "BadValue" };
    }
    // collMod on a VIEW: viewOn/pipeline redefine it; validator-style options
    // are "not supported on a view" (mongod 72). On a REAL collection the
    // view options are "only supported on a view" (mongod 72).
    let has_view_pipeline = body.contains_key("pipeline");
    let has_view_on = body.contains_key("viewOn");
    if has_view_pipeline || has_view_on {
        if engine.is_view(&db, &coll) {
            let view_on = match body.get("viewOn") {
                Some(Bson::String(v)) => Some(v.clone()),
                Some(_) => {
                    return doc! {
                        "ok": 0.0,
                        "errmsg": "BSON field 'collMod.viewOn' is the wrong type, expected type 'string'",
                        "code": 14_i32, "codeName": "TypeMismatch",
                    };
                }
                None => None,
            };
            let pipeline = match body.get("pipeline") {
                Some(Bson::Array(arr)) => {
                    let stages: Vec<Document> = arr
                        .iter()
                        .filter_map(|v| v.as_document().cloned())
                        .collect();
                    let ns = format!("{}.{}", db, coll);
                    if let Err((code, code_name, msg)) =
                        super::views::validate_view_pipeline(&stages, &ns)
                    {
                        return doc! { "ok": 0.0, "errmsg": msg, "code": code, "codeName": code_name };
                    }
                    Some(stages)
                }
                Some(_) => {
                    return doc! {
                        "ok": 0.0,
                        "errmsg": "BSON field 'collMod.pipeline' is the wrong type, expected type 'array'",
                        "code": 14_i32, "codeName": "TypeMismatch",
                    };
                }
                None => None,
            };
            return match engine.coll_mod_view(&db, &coll, view_on, pipeline) {
                Ok(()) => doc! { "ok": 1.0 },
                Err(e) => map_engine_error(e),
            };
        }
        let option = if has_view_pipeline {
            "pipeline"
        } else {
            "viewOn"
        };
        return doc! {
            "ok": 0.0,
            "errmsg": format!("option only supported on a view: {option}"),
            "code": 72_i32, "codeName": "InvalidOptions",
        };
    }
    if engine.is_view(&db, &coll) {
        // Any collection-tuning option on a view is mongod's 72.
        let option = if body.contains_key("validator") {
            "validator"
        } else if body.contains_key("changeStreamPreAndPostImages") {
            "changeStreamPreAndPostImages"
        } else if body.contains_key("index") {
            "index"
        } else {
            "validator"
        };
        return doc! {
            "ok": 0.0,
            "errmsg": format!("option not supported on a view: {option}"),
            "code": 72_i32, "codeName": "InvalidOptions",
        };
    }
    // TIME-SERIES collMod (probes 14/14c on 9.0.9): a top-level
    // `expireAfterSeconds` changes the collection's bucket TTL; nested
    // `timeseries.granularity` changes future bucketing; nested
    // `timeseries.expireAfterSeconds` is mongod's 40415 unknown field.
    if let Some(ts_spec) = engine.timeseries_options(&db, &coll) {
        if let Some(Bson::Document(ts)) = body.get("timeseries") {
            for k in ts.keys() {
                if k == "expireAfterSeconds" {
                    return doc! {
                        "ok": 0.0,
                        "errmsg": "BSON field 'collMod.timeseries.expireAfterSeconds' is an unknown field.",
                        "code": 40415_i32,
                        "codeName": "IDLUnknownField",
                    };
                }
                if k != "granularity" {
                    return doc! {
                        "ok": 0.0,
                        "errmsg": format!("BSON field 'collMod.timeseries.{k}' is an unknown field."),
                        "code": 40415_i32,
                        "codeName": "IDLUnknownField",
                    };
                }
            }
            let new_granularity = ts.get_str("granularity").ok();
            if let Some(g) = new_granularity {
                let mut updated = ts_spec.clone();
                updated.granularity = g.to_string();
                if let Err(e) = engine.coll_mod_timeseries(&db, &coll, updated) {
                    return map_engine_error(e);
                }
                push_modify_event(engine, &db, &coll, body);
            }
            // A granularity-only collMod still carries the validator slots,
            // fall through to the normal reply paths below via the validator
            // flow with no validator.
            return doc! { "ok": 1.0 };
        }
        if let Some(v) = body.get("expireAfterSeconds") {
            let secs = match v {
                Bson::Int32(n) => Some(*n as i64),
                Bson::Int64(n) => Some(*n),
                Bson::Double(n) => Some(*n as i64),
                _ => None,
            };
            let mut updated = ts_spec.clone();
            updated.expire_after_seconds = secs;
            if let Err(e) = engine.coll_mod_timeseries(&db, &coll, updated) {
                return map_engine_error(e);
            }
            push_modify_event(engine, &db, &coll, body);
            return doc! { "ok": 1.0 };
        }
    }
    let validator = body.get_document("validator").ok().cloned();
    let validation_level = match body.get_str("validationLevel") {
        Ok("off") => Some(kryptondb_core::collection::ValidationLevel::Off),
        Ok("moderate") => Some(kryptondb_core::collection::ValidationLevel::Moderate),
        Ok("strict") => Some(kryptondb_core::collection::ValidationLevel::Strict),
        Ok("constraint") => Some(kryptondb_core::collection::ValidationLevel::Constraint),
        Ok(other) => {
            return doc! {
                "ok": 0.0,
                "errmsg": format!("Enumeration value '{other}' for field 'collMod.validationLevel' is not a valid value."),
                "code": 2_i32, "codeName": "BadValue",
            }
        }
        Err(_) => None,
    };
    let validation_action = match body.get_str("validationAction") {
        Ok("error") => Some(kryptondb_core::collection::ValidationAction::Error),
        Ok("warn") => Some(kryptondb_core::collection::ValidationAction::Warn),
        Ok("errorAndLog") => Some(kryptondb_core::collection::ValidationAction::ErrorAndLog),
        Ok(other) => {
            return doc! {
                "ok": 0.0,
                "errmsg": format!("Enumeration value '{other}' for field 'collMod.validationAction' is not a valid value."),
                "code": 2_i32, "codeName": "BadValue",
            }
        }
        Err(_) => None,
    };
    // mongod 9.0's `prepareConstraintValidationLevel`: the FIRST step of
    // the two-step protocol that raises a collection to the `constraint`
    // level. Every number is accepted and read as a truthiness (probed
    // 9.0.9: 0 clears the flag, 1 sets it); a string is a type error.
    let prepare_constraint_validation_level = match body.get("prepareConstraintValidationLevel") {
        Some(Bson::Boolean(b)) => Some(*b),
        Some(Bson::Int32(n)) => Some(*n != 0),
        Some(Bson::Int64(n)) => Some(*n != 0),
        Some(Bson::Double(n)) => Some(*n != 0.0),
        Some(Bson::Decimal128(raw)) => {
            let view = kryptondb_core::dec128::decode(raw);
            Some(kryptondb_core::dec128::dec_to_f64(&view) != 0.0)
        }
        Some(other) => {
            return doc! { "ok": 0.0,
            "errmsg": format!(
                "BSON field 'collMod.prepareConstraintValidationLevel' is the wrong type '{}', expected types '[int, long, bool, double, decimal]'",
                crate::commands::aggregation::bson_type_name(other)),
            "code": 14_i32, "codeName": "TypeMismatch" };
        }
        None => None,
    };
    let images = body
        .get_document("changeStreamPreAndPostImages")
        .ok()
        .map(|spec| matches!(spec.get("enabled"), Some(Bson::Boolean(true))));
    // The index change: {index: {name | keyPattern, hidden, expireAfterSeconds,
    // unique, prepareUnique}}. mongod's IDL closes the field set and takes
    // numbers as truthiness, so every shape below is checked here, before the
    // engine applies anything (probed 9.0.9).
    let index_change = match body.get("index") {
        None => None,
        Some(Bson::Document(ix)) => Some(ix.clone()),
        Some(other) => {
            return doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "BSON field 'collMod.index' is the wrong type '{}', expected type 'object'",
                    bson_type_label(other)
                ),
                "code": 14_i32,
                "codeName": "TypeMismatch",
            };
        }
    };
    // `dryRun` is mongod's dry run of the uniqueness conversion: it validates
    // the conversion and reports it without applying anything, and REFUSES
    // every other use (probed 9.0.9).
    let dry_run = match coll_mod_field(body, "dryRun") {
        None => false,
        Some(v) => match coll_mod_flag(v, "collMod.dryRun") {
            Ok(parsed) => parsed,
            Err(reply) => return reply,
        },
    };
    let mut index = None;
    if let Some(ix) = index_change {
        // The closed field set of `collMod.index`.
        for field in ix.keys() {
            if !matches!(
                field.as_str(),
                "name"
                    | "keyPattern"
                    | "hidden"
                    | "expireAfterSeconds"
                    | "unique"
                    | "prepareUnique"
                    | "collation"
            ) {
                return doc! {
                    "ok": 0.0,
                    "errmsg": format!("BSON field 'collMod.index.{field}' is an unknown field."),
                    "code": 40415_i32,
                    "codeName": "IDLUnknownField",
                };
            }
        }
        if ix.contains_key("collation") {
            // The field is known to the IDL but cannot be changed: mongod
            // refuses it instead of silently ignoring it.
            return doc! {
                "ok": 0.0,
                "errmsg": "BSON field 'collMod.index.collation' is an unknown field.",
                "code": 40415_i32,
                "codeName": "IDLUnknownField",
            };
        }
        let name = match ix.get("name") {
            None => None,
            Some(Bson::String(s)) => Some(s.clone()),
            Some(other) => {
                return doc! {
                    "ok": 0.0,
                    "errmsg": format!(
                        "BSON field 'collMod.index.name' is the wrong type '{}', expected type 'string'",
                        bson_type_label(other)
                    ),
                    "code": 14_i32,
                    "codeName": "TypeMismatch",
                };
            }
        };
        let key = match ix.get("keyPattern") {
            None => None,
            Some(Bson::Document(d)) => Some(d.clone()),
            Some(other) => {
                return doc! {
                    "ok": 0.0,
                    "errmsg": format!(
                        "BSON field 'collMod.index.keyPattern' is the wrong type '{}', expected type 'object'",
                        bson_type_label(other)
                    ),
                    "code": 14_i32,
                    "codeName": "TypeMismatch",
                };
            }
        };
        if name.is_some() && key.is_some() {
            return doc! {
                "ok": 0.0,
                "errmsg": "an index change names an index by name or by key pattern, not both",
                "code": 72_i32,
                "codeName": "InvalidOptions",
            };
        }
        if name.is_none() && key.is_none() {
            return doc! {
                "ok": 0.0,
                "errmsg": "an index change names an index by name or by key pattern",
                "code": 72_i32,
                "codeName": "InvalidOptions",
            };
        }
        let mut change = kryptondb_core::collection::CollModIndexChange {
            name,
            key,
            ..Default::default()
        };
        let mut any = false;
        if let Some(v) = coll_mod_field(&ix, "hidden") {
            match coll_mod_flag(v, "collMod.index.hidden") {
                Ok(parsed) => change.hidden = Some(parsed),
                Err(reply) => return reply,
            };
            any = true;
        }
        if let Some(v) = coll_mod_field(&ix, "prepareUnique") {
            match coll_mod_flag(v, "collMod.index.prepareUnique") {
                Ok(parsed) => change.prepare_unique = Some(parsed),
                Err(reply) => return reply,
            };
            any = true;
        }
        if let Some(v) = coll_mod_field(&ix, "unique") {
            match coll_mod_flag(v, "collMod.index.unique") {
                Ok(parsed) => change.unique = Some(parsed),
                Err(reply) => return reply,
            };
            any = true;
        }
        if let Some(v) = coll_mod_field(&ix, "expireAfterSeconds") {
            match coll_mod_ttl(v, "collMod.index.expireAfterSeconds") {
                Ok(parsed) => change.expire_after_seconds = Some(parsed),
                Err(reply) => return reply,
            };
            any = true;
        }
        if !any {
            return doc! {
                "ok": 0.0,
                "errmsg": "no expireAfterSeconds, hidden, unique, or prepareUnique field",
                "code": 72_i32,
                "codeName": "InvalidOptions",
            };
        }
        if change.prepare_unique.is_some()
            && (change.hidden.is_some()
                || change.unique.is_some()
                || change.expire_after_seconds.is_some())
        {
            return doc! {
                "ok": 0.0,
                "errmsg": "prepareUnique stands alone and cannot be combined with another index change",
                "code": 72_i32,
                "codeName": "InvalidOptions",
            };
        }
        if dry_run
            && !(change.unique == Some(true)
                && change.hidden.is_none()
                && change.expire_after_seconds.is_none()
                && change.prepare_unique.is_none()
                && validator.is_none()
                && images.is_none()
                && validation_level.is_none()
                && validation_action.is_none()
                && prepare_constraint_validation_level.is_none())
        {
            return doc! {
                "ok": 0.0,
                "errmsg": "a dry run applies only to an index conversion to unique",
                "code": 72_i32,
                "codeName": "InvalidOptions",
            };
        }
        index = Some(change);
    }
    if dry_run && index.is_none() {
        return doc! {
            "ok": 0.0,
            "errmsg": "a dry run applies only to an index conversion to unique",
            "code": 72_i32,
            "codeName": "InvalidOptions",
        };
    }
    match engine.coll_mod(
        &db,
        &coll,
        validator,
        validation_level,
        validation_action,
        prepare_constraint_validation_level,
        images,
        index,
        dry_run,
    ) {
        Ok(index_reply) => {
            push_modify_event(engine, &db, &coll, body);
            let mut reply = doc! { "ok": 1.0 };
            if let Some(done) = index_reply {
                // The reply names only what changed, in mongod's shapes: a
                // TTL always reports its new value (its old one when the
                // index carried one), hidden and prepareUnique report both
                // sides only when they moved, and a conversion reports the
                // new `unique` alone (probed 9.0.9).
                if let Some((old, new)) = done.expire_after_seconds {
                    // The change is reported as an Int64 pair, whatever
                    // width the index stores (measured on 9.0.9).
                    if let Some(old) = old {
                        reply.insert("expireAfterSeconds_old", Bson::Int64(i64::from(old)));
                    }
                    reply.insert("expireAfterSeconds_new", Bson::Int64(i64::from(new)));
                }
                if let Some((old, new)) = done.hidden {
                    reply.insert("hidden_old", Bson::Boolean(old));
                    reply.insert("hidden_new", Bson::Boolean(new));
                }
                if let Some((old, new)) = done.prepare_unique {
                    reply.insert("prepareUnique_old", Bson::Boolean(old));
                    reply.insert("prepareUnique_new", Bson::Boolean(new));
                }
                if let Some(unique) = done.unique {
                    reply.insert("unique_new", Bson::Boolean(unique));
                }
            }
            reply
        }
        Err(e) => map_engine_error(e),
    }
}

/// `collMod`'s boolean-shaped index options take any number as a truthiness
/// and refuse a string, exactly as the reference does (probed 9.0.9).
/// An optional field of a command body, with BSON null read as "not
/// supplied" the way mongod's IDL takes it (probed 9.0.9).
fn coll_mod_field<'a>(doc: &'a Document, field: &str) -> Option<&'a Bson> {
    doc.get(field).filter(|v| !matches!(v, Bson::Null))
}

fn coll_mod_flag(value: &Bson, field_path: &str) -> Result<bool, Document> {
    match value {
        Bson::Boolean(b) => Ok(*b),
        Bson::Int32(n) => Ok(*n != 0),
        Bson::Int64(n) => Ok(*n != 0),
        Bson::Double(n) => Ok(*n != 0.0),
        Bson::Decimal128(raw) => {
            let view = kryptondb_core::dec128::decode(raw);
            Ok(kryptondb_core::dec128::dec_to_f64(&view) != 0.0)
        }
        other => Err(doc! {
            "ok": 0.0,
            "errmsg": format!(
                "BSON field '{field_path}' is the wrong type '{}', expected types '[long, int, bool, double, decimal]'",
                crate::commands::aggregation::bson_type_name(other)
            ),
            "code": 14_i32,
            "codeName": "TypeMismatch",
        }),
    }
}

/// A numeric `collMod` index option (the TTL): a string is a type error.
fn coll_mod_ttl(value: &Bson, field_path: &str) -> Result<i32, Document> {
    match kryptondb_core::collection::ttl_int32_saturating(value) {
        // `collMod` saturates at the 32-bit ceiling (measured 9.0.9: an
        // Int64 3000000000, a double 1e30 and +Infinity all land on
        // 2147483647, NaN on 0), where the create path refuses them.
        Some(secs) if secs < 0 => Err(doc! {
            "ok": 0.0,
            "errmsg": "TTL index 'expireAfterSeconds' option cannot be less than 0",
            "code": 72_i32,
            "codeName": "InvalidOptions",
        }),
        Some(secs) => Ok(secs),
        None => Err(doc! {
            "ok": 0.0,
            "errmsg": format!(
                "BSON field '{field_path}' is the wrong type '{}', expected types '[decimal, double, long, int]'",
                crate::commands::aggregation::bson_type_name(value)
            ),
            "code": 14_i32,
            "codeName": "TypeMismatch",
        }),
    }
}

/// `renameCollection`: within a database or across databases, with an
/// optional `dropTarget`. The reply is a bare `{ok: 1}`, like mongod's.
pub fn handle_rename_collection(engine: &Engine, body: &Document) -> Document {
    let Some(Bson::String(from)) = body.get("renameCollection") else {
        return doc! { "ok": 0.0, "errmsg": "renameCollection requires a source namespace", "code": 2_i32, "codeName": "BadValue" };
    };
    // Validate required command fields before checking the target database:
    // a missing `to` fails command parsing (40414) even on a non-admin db.
    let Some(Bson::String(to)) = body.get("to") else {
        return doc! {
            "ok": 0.0,
            "errmsg": "BSON field 'renameCollection.to' is missing but a required field",
            "code": 40414_i32,
            "codeName": "IDLFailedToParse",
        };
    };
    let db = get_db_name(body);
    if db != "admin" {
        return doc! {
            "ok": 0.0,
            "errmsg": "renameCollection may only be run against the admin database.",
            "code": 13_i32,
            "codeName": "Unauthorized",
        };
    }
    let drop_target = matches!(body.get("dropTarget"), Some(Bson::Boolean(true)));
    let split = |ns: &str| -> (String, String) {
        match ns.split_once('.') {
            Some((db, coll)) => (db.to_string(), coll.to_string()),
            None => (ns.to_string(), String::new()),
        }
    };
    let (from_db, from_coll) = split(from);
    let (to_db, to_coll) = split(to);
    match engine.rename_collection(&from_db, &from_coll, &to_db, &to_coll, drop_target) {
        Ok(()) => doc! { "ok": 1.0 },
        Err(kryptondb_core::EngineError::CollectionNotFound(_, _)) => doc! {
            "ok": 0.0,
            "errmsg": format!("Source collection {from} does not exist"),
            "code": 26_i32,
            "codeName": "NamespaceNotFound",
        },
        // A rename onto an existing namespace: mongod's own words (probed
        // 9.0.9: the message names no namespace).
        Err(kryptondb_core::EngineError::NamespaceExists(_)) => doc! {
            "ok": 0.0,
            "errmsg": "target namespace exists",
            "code": 48_i32,
            "codeName": "NamespaceExists",
        },
        Err(e) => map_engine_error(e),
    }
}

/// `compact`: an honest no-op (everything is in RAM), in mongod's reply shape.
pub fn handle_compact(engine: &Engine, body: &Document) -> Document {
    let db = get_db_name(body);
    let coll = body
        .get("compact")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    match engine.compact(&db, &coll) {
        Ok(bytes_freed) => doc! { "bytesFreed": Bson::Int64(bytes_freed), "ok": 1.0 },
        Err(e) => map_engine_error(e),
    }
}

/// `validate`: a genuine walk of every document and the index trees.
pub fn handle_validate(engine: &Engine, body: &Document) -> Document {
    let db = get_db_name(body);
    let coll = body
        .get("validate")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let full = matches!(body.get("full"), Some(Bson::Boolean(true)));
    match engine.validate(&db, &coll, full) {
        Ok(mut reply) => {
            reply.insert("ok", 1.0);
            reply
        }
        Err(kryptondb_core::EngineError::CollectionNotFound(_, _)) => doc! {
            "ok": 0.0,
            "errmsg": format!("Collection '{db}.{coll}' does not exist to validate."),
            "code": 26_i32,
            "codeName": "NamespaceNotFound",
        },
        Err(e) => map_engine_error(e),
    }
}

/// `reIndex`: a real rebuild of every secondary index from the documents.
pub fn handle_re_index(engine: &Engine, body: &Document) -> Document {
    let db = get_db_name(body);
    let coll = body
        .get("reIndex")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    match engine.re_index(&db, &coll) {
        Ok((was, now)) => doc! {
            "nIndexesWas": Bson::Int64(was as i64),
            "nIndexes": Bson::Int64(now as i64),
            "ok": 1.0,
        },
        Err(e) => map_engine_error(e),
    }
}

pub fn handle_list_indexes(engine: &Engine, body: &Document) -> Document {
    let db = get_db_name(body);
    let coll = body
        .get("listIndexes")
        .and_then(|v| {
            if let Bson::String(s) = v {
                Some(s.clone())
            } else {
                None
            }
        })
        .unwrap_or_default();
    // Probed on live mongod 9.0.9: listIndexes on a view is
    // CommandNotSupportedOnView (166), on a missing namespace NamespaceNotFound
    // (26), never a fabricated _id_ list. Drivers (e.g. GridFS index setup)
    // depend on the missing-namespace error.
    if engine.is_view(&db, &coll) {
        return doc! {
            "ok": 0.0,
            "errmsg": format!("Namespace {}.{} is a view, not a collection", db, coll),
            "code": 166_i32,
            "codeName": "CommandNotSupportedOnView",
        };
    }
    let exists = engine
        .get_handle(&db)
        .map(|h| h.read().get_collection(&coll).is_some())
        .unwrap_or(false);
    if !exists {
        return doc! {
            "ok": 0.0,
            "errmsg": format!("ns does not exist: {}.{}", db, coll),
            "code": 26_i32,
            "codeName": "NamespaceNotFound",
        };
    }
    let idxs = engine.list_indexes(&db, &coll);
    // The implicit `_id_` index belongs to the collection, so it echoes the
    // collection's collation; an index created with an explicit `simple`
    // collation under a collated collection echoes nothing (probed 9.0.9).
    let default_collation = engine.collection_default_collation(&db, &coll, None);
    let ns = format!("{}.{}", db, coll);
    let batch: Vec<Bson> = idxs
        .into_iter()
        .map(|info| {
            let is_id_index = info.name == "_id_";
            let mut entry = doc! { "v": 2, "key": info.key, "name": info.name };
            if let Some(secs) = info.expire_after_seconds {
                // The reference normalises every width into an Int32, so
                // listIndexes echoes one whatever the client sent.
                entry.insert("expireAfterSeconds", Bson::Int32(secs));
            }
            // mongod echoes the index options it was created with.
            if info.unique {
                entry.insert("unique", true);
            }
            if info.sparse {
                entry.insert("sparse", true);
            }
            if let Some(pf) = info.partial_filter_expression {
                entry.insert("partialFilterExpression", pf);
            }
            let echoed = info.collation.clone().or_else(|| {
                is_id_index
                    .then(|| default_collation.as_ref().map(|c| c.spec.clone()))
                    .flatten()
            });
            if let Some(spec) = echoed {
                entry.insert("collation", spec.to_document());
            }
            // mongod echoes the bucket size as a double, whatever the
            // client sent (probed against mongod 9.0.9).
            if let Some(bucket_size) = info.bucket_size {
                entry.insert("bucketSize", bucket_size);
            }
            // A text index echoes its weights and language configuration, a
            // geospatial index its version, like mongod.
            //
            // mongod stores a text index under its internal key
            // (_fts/_ftsx), and listIndexes reports THAT key, not the one
            // the client wrote (probed 9.0.9).
            if let Some(text) = info.text {
                entry.insert("key", doc! { "_fts": "text", "_ftsx": 1_i32 });
                let mut weights = Document::new();
                for (field, weight) in &text.weights {
                    weights.insert(field.clone(), *weight);
                }
                entry.insert("weights", weights);
                entry.insert("default_language", text.default_language.clone());
                entry.insert(
                    "language_override",
                    text.language_override
                        .clone()
                        .unwrap_or_else(|| "language".into()),
                );
                entry.insert("textIndexVersion", 3_i32);
            }
            if let Some(geo) = info.geo {
                if geo == kryptondb_core::geo::GeoIndexType::TwoDSphere {
                    entry.insert("2dsphereIndexVersion", 4_i32);
                }
            }
            if info.hidden {
                entry.insert("hidden", true);
            }
            if info.prepare_unique {
                entry.insert("prepareUnique", true);
            }
            Bson::Document(entry)
        })
        .collect();
    doc! { "cursor": { "id": 0_i64, "ns": ns, "firstBatch": Bson::Array(batch) }, "ok": 1.0 }
}

// --------------------------------------------------------- process admin ----

/// The plan-cache filters the `planCache*` commands maintain, keyed by
/// `"<db>.<coll>"`. mongod filters cached PLANS, not query results: the
/// filters are echoed by `planCacheListFilters` and otherwise only affect
/// planner choices, which kryptondb's single-node planner makes deterministically.
/// The accepted shape and every error below are pinned to mongod 9.0.9.
pub type PlanCacheFilters = std::sync::Mutex<std::collections::HashMap<String, Vec<Document>>>;

/// mongod's BSON type label, as its IDL parser prints it.
pub(crate) fn bson_type_label(value: &Bson) -> &'static str {
    match value {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Array(_) => "array",
        Bson::Document(_) => "object",
        Bson::Boolean(_) => "bool",
        Bson::Null => "null",
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::ObjectId(_) => "objectId",
        Bson::DateTime(_) => "date",
        Bson::Binary(_) => "binData",
        Bson::Decimal128(_) => "decimal",
        Bson::Timestamp(_) => "timestamp",
        Bson::RegularExpression(_) => "regex",
        Bson::JavaScriptCode(_) => "javascript",
        Bson::JavaScriptCodeWithScope(_) => "javascriptWithScope",
        Bson::Symbol(_) => "symbol",
        Bson::Undefined => "undefined",
        Bson::MinKey => "minKey",
        Bson::MaxKey => "maxKey",
        Bson::DbPointer(_) => "dbPointer",
    }
}

fn wrong_type(field: &str, value: &Bson, expected: &str) -> Document {
    doc! {
        "ok": 0.0,
        "errmsg": format!(
            "BSON field '{field}' is the wrong type '{}', expected type '{expected}'",
            bson_type_label(value)
        ),
        "code": 14_i32,
        "codeName": "TypeMismatch",
    }
}

fn missing_field(field: &str) -> Document {
    doc! {
        "ok": 0.0,
        "errmsg": format!("BSON field '{field}' is missing but a required field"),
        "code": 40414_i32,
        "codeName": "Location40414",
    }
}

/// `fsync`: flush and, with a truthy `lock`, take the global write lock.
/// mongod accepts a bool or any number for `lock` (probed).
///
/// The flush is a REAL barrier. mongod's `fsync` really flushes, with it,
/// an acknowledged write survives a `kill -9` immediately, and without it
/// everything inside the 100 ms journal window is lost (probed), so a
/// durable log that did not flush would promise something it cannot
/// deliver.
///
/// mongod's answer to a journal that CANNOT be flushed is to die: capping
/// the journal's file size killed mongod with SIGXFSZ, and the client saw
/// a dropped connection rather than an error reply (probed). There is no
/// error shape to match, because there is no server left to send one, so
/// kryptondb answers the same way.
pub fn handle_fsync(engine: &Engine, body: &Document) -> Document {
    // Admin-database only, and the privilege check comes before the
    // argument's type: a caller who may not lock writes is not told what
    // shape the argument should have been.
    if !super::meta::is_admin_db(body) {
        return super::meta::admin_only_error("fsync");
    }
    let lock = match body.get("lock") {
        None => false,
        Some(Bson::Boolean(b)) => *b,
        Some(Bson::Int32(n)) => *n != 0,
        Some(Bson::Int64(n)) => *n != 0,
        Some(Bson::Double(n)) => *n != 0.0,
        Some(Bson::Decimal128(d)) => d
            .to_string()
            .parse::<f64>()
            .map(|n| n != 0.0)
            .unwrap_or(true),
        Some(other) => {
            return doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "BSON field 'fsync.lock' is the wrong type '{}', expected types '[bool, double, int, long, decimal]'",
                    bson_type_label(other)
                ),
                "code": 14_i32,
                "codeName": "TypeMismatch",
            }
        }
    };
    if let Err(e) = engine.sync_log() {
        eprintln!("FATAL: the durable log could not be flushed: {e}");
        std::process::exit(1);
    }
    if !lock {
        return doc! { "numFiles": 1_i64, "ok": 1.0 };
    }
    let count = engine.fsync_lock();
    doc! {
        "info": "now locked against writes, use db.fsyncUnlock() to unlock",
        "lockCount": count as i64,
        "seeAlso": "http://dochub.mongodb.org/core/fsynccommand",
        "ok": 1.0,
    }
}

/// `fsyncUnlock`: release one lock; mongod rejects an unlock when none is
/// held (code 20, "fsyncUnlock called when not locked").
pub fn handle_fsync_unlock(engine: &Engine, body: &Document) -> Document {
    if !super::meta::is_admin_db(body) {
        return super::meta::admin_only_error("fsyncUnlock");
    }
    match engine.fsync_unlock() {
        Some(count) => doc! {
            "info": "fsyncUnlock completed",
            "lockCount": count as i64,
            "ok": 1.0,
        },
        None => doc! {
            "ok": 0.0,
            "errmsg": "fsyncUnlock called when not locked",
            "code": 20_i32,
            "codeName": "IllegalOperation",
        },
    }
}

/// `dropConnections`: mongod accepts the host list and replies `{ok: 1}`.
pub fn handle_drop_connections(body: &Document) -> Document {
    let Some(hosts) = body.get("hostAndPort") else {
        return missing_field("dropConnections.hostAndPort");
    };
    let Bson::Array(hosts) = hosts else {
        return wrong_type("dropConnections.hostAndPort", hosts, "array");
    };
    for (i, host) in hosts.iter().enumerate() {
        if !matches!(host, Bson::String(_)) {
            return wrong_type(&format!("dropConnections.hostAndPort.{i}"), host, "string");
        }
    }
    doc! { "ok": 1.0 }
}

/// `logRotate`: only `1` and `"server"` rotate; anything else is mongod's
/// code 4 (probed).
pub fn handle_log_rotate(body: &Document) -> Document {
    let valid = matches!(body.get("logRotate"), Some(Bson::String(s)) if s == "server")
        || matches!(
            body.get("logRotate"),
            Some(Bson::Int32(1)) | Some(Bson::Int64(1))
        );
    if valid {
        doc! { "ok": 1.0 }
    } else {
        doc! {
            "ok": 0.0,
            "errmsg": "Log rotation failed due to one or more errors",
            "code": 4_i32,
            "codeName": "NoSuchKey",
        }
    }
}

/// `autoCompact`: the value is the boolean argument itself (probed 9.0.9).
pub fn handle_auto_compact(body: &Document) -> Document {
    match body.get("autoCompact") {
        Some(Bson::Boolean(_)) => doc! { "ok": 1.0 },
        Some(other) => wrong_type("autoCompact.autoCompact", other, "bool"),
        None => missing_field("autoCompact.autoCompact"),
    }
}

/// `setUserWriteBlockMode` exists only on replica sets (probed standalone:
/// code 20). The field shape is validated first, like mongod.
pub fn handle_set_user_write_block_mode(body: &Document) -> Document {
    let Some(global) = body.get("global") else {
        return missing_field("setUserWriteBlockMode.global");
    };
    if !matches!(global, Bson::Boolean(_)) {
        return wrong_type("setUserWriteBlockMode.global", global, "bool");
    }
    doc! {
        "ok": 0.0,
        "errmsg": "setUserWriteBlockMode cannot be run on standalones",
        "code": 20_i32,
        "codeName": "IllegalOperation",
    }
}

/// `getClusterParameter` on a standalone knows no cluster parameters.
pub fn handle_get_cluster_parameter(body: &Document) -> Document {
    let value = body
        .get("getClusterParameter")
        .cloned()
        .unwrap_or(Bson::Null);
    let names: Vec<String> = match &value {
        Bson::String(name) => vec![name.clone()],
        Bson::Array(items) => {
            let mut names = Vec::new();
            for (i, item) in items.iter().enumerate() {
                match item {
                    Bson::String(name) => names.push(name.clone()),
                    other => {
                        return wrong_type(
                            &format!("getClusterParameter.getClusterParameter.{i}"),
                            other,
                            "string",
                        )
                    }
                }
            }
            if names.is_empty() {
                return doc! {
                    "ok": 0.0,
                    "errmsg": "Must supply at least one cluster server parameter name to getClusterParameter",
                    "code": 2_i32,
                    "codeName": "BadValue",
                };
            }
            names
        }
        other => {
            return doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "BSON field 'getClusterParameter.getClusterParameter' is the wrong type '{}', expected types '[string]'",
                    bson_type_label(other)
                ),
                "code": 14_i32,
                "codeName": "TypeMismatch",
            }
        }
    };
    doc! {
        "ok": 0.0,
        "errmsg": format!("Unknown server parameter: {}", names[0]),
        "code": 4_i32,
        "codeName": "NoSuchKey",
    }
}

/// `setClusterParameter` on a standalone knows no cluster parameters.
pub fn handle_set_cluster_parameter(body: &Document) -> Document {
    let Some(value) = body.get("setClusterParameter") else {
        return missing_field("setClusterParameter.setClusterParameter");
    };
    let Bson::Document(params) = value else {
        return wrong_type("setClusterParameter.setClusterParameter", value, "object");
    };
    let name = params.keys().next().cloned().unwrap_or_default();
    doc! {
        "ok": 0.0,
        "errmsg": format!("Unknown server parameter: {name}"),
        "code": 4_i32,
        "codeName": "NoSuchKey",
    }
}

/// `rotateCertificates`: mongod 9.0.9 replies `{ok: 1}` even without TLS.
pub fn handle_rotate_certificates() -> Document {
    doc! { "ok": 1.0 }
}

// ------------------------------------------------------------ plan cache ----

/// `planCacheSetFilter`: validate the filter exactly as mongod does and store
/// `{query, sort, projection, indexes}` for `planCacheListFilters`.
pub fn handle_plan_cache_set_filter(
    filters: &PlanCacheFilters,
    engine: &Engine,
    body: &Document,
) -> Document {
    let db = get_db_name(body);
    let coll = match body.get("planCacheSetFilter") {
        Some(Bson::String(c)) => c.clone(),
        Some(other) => return wrong_type("planCacheSetFilter", other, "string"),
        None => return missing_field("planCacheSetFilter"),
    };
    let exists = engine
        .list_collections(&db)
        .map(|c| c.contains(&coll))
        .unwrap_or(false);
    if !exists {
        return doc! { "ok": 0.0, "errmsg": "no such collection", "code": 2_i32, "codeName": "BadValue" };
    }
    let Some(query) = body.get("query") else {
        return doc! { "ok": 0.0, "errmsg": "required field query missing", "code": 2_i32, "codeName": "BadValue" };
    };
    if !matches!(query, Bson::Document(_)) {
        return doc! { "ok": 0.0, "errmsg": "required field query must be an object", "code": 2_i32, "codeName": "BadValue" };
    }
    let Some(indexes) = body.get("indexes") else {
        return doc! { "ok": 0.0, "errmsg": "required field indexes missing", "code": 2_i32, "codeName": "BadValue" };
    };
    let Bson::Array(indexes) = indexes else {
        return doc! { "ok": 0.0, "errmsg": "required field indexes must be an array", "code": 2_i32, "codeName": "BadValue" };
    };
    if indexes.is_empty() {
        return doc! { "ok": 0.0, "errmsg": "required field indexes must contain at least one index", "code": 2_i32, "codeName": "BadValue" };
    }
    for index in indexes {
        if !matches!(index, Bson::Document(_) | Bson::String(_)) {
            return doc! { "ok": 0.0, "errmsg": "each item in indexes must be an object or string", "code": 2_i32, "codeName": "BadValue" };
        }
    }
    let entry = doc! {
        "query": query.clone(),
        "sort": body.get_document("sort").cloned().unwrap_or_default(),
        "projection": body.get_document("projection").cloned().unwrap_or_default(),
        "indexes": Bson::Array(indexes.clone()),
    };
    let mut guard = filters.lock().unwrap_or_else(|e| e.into_inner());
    let slot = guard.entry(format!("{db}.{coll}")).or_default();
    // mongod replaces an entry with the same query shape.
    if let Some(existing) = slot.iter_mut().find(|f| f.get("query") == Some(query)) {
        *existing = entry;
    } else {
        slot.push(entry);
    }
    doc! { "ok": 1.0 }
}

/// `planCacheListFilters`: mongod returns `{filters: [...], ok: 1}` even for a
/// collection that does not exist.
pub fn handle_plan_cache_list_filters(filters: &PlanCacheFilters, body: &Document) -> Document {
    let db = get_db_name(body);
    let coll = match body.get("planCacheListFilters") {
        Some(Bson::String(c)) => c.clone(),
        Some(other) => return wrong_type("planCacheListFilters", other, "string"),
        None => return missing_field("planCacheListFilters"),
    };
    let guard = filters.lock().unwrap_or_else(|e| e.into_inner());
    let list = guard
        .get(&format!("{db}.{coll}"))
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(Bson::Document)
        .collect();
    doc! { "filters": Bson::Array(list), "ok": 1.0 }
}

/// `planCacheClearFilters`: all filters, or the one matching `query`.
pub fn handle_plan_cache_clear_filters(filters: &PlanCacheFilters, body: &Document) -> Document {
    let db = get_db_name(body);
    let coll = match body.get("planCacheClearFilters") {
        Some(Bson::String(c)) => c.clone(),
        Some(other) => return wrong_type("planCacheClearFilters", other, "string"),
        None => return missing_field("planCacheClearFilters"),
    };
    let mut guard = filters.lock().unwrap_or_else(|e| e.into_inner());
    let key = format!("{db}.{coll}");
    match body.get("query") {
        Some(query) => {
            if let Some(slot) = guard.get_mut(&key) {
                slot.retain(|f| f.get("query") != Some(query));
            }
        }
        None => {
            guard.remove(&key);
        }
    }
    doc! { "ok": 1.0 }
}

// ------------------------------------------------------- query settings ----

/// `setQuerySettings`: the settings of one query shape. mongod parses the
/// hash the same way (probed 9.0.9):
///
/// 1. the hash is decoded as SHA-256 bytes, so a length that is not 32
///    bytes is the code 16 (`InvalidLength`), *"Unsupported SHA256Block
///    hash length: N"*;
/// 2. a hash of the right length that is not hex is the code 2
///    (`BadValue`), *"Hash input is not a hex string"*;
/// 3. the `settings` field is required (the code 40414) and must be an
///    object (the code 14);
/// 4. and then the command itself refuses: it only runs on a replica
///    set or a sharded cluster, and KryptonDB is a standalone -- the
///    code 20 (`IllegalOperation`).
pub fn handle_set_query_settings(body: &Document) -> Document {
    // mongod's IDL checks the command's own arguments FIRST (the settings
    // are required and must be an object) and only then parses the hash.
    let Some(settings) = body.get("settings") else {
        return missing_field("setQuerySettings.settings");
    };
    if !matches!(settings, Bson::Document(_)) {
        return wrong_type("setQuerySettings.settings", settings, "object");
    }
    if let Some(hash) = body.get("setQuerySettings") {
        // The hash may be an OBJECT (a query shape) as well as a string;
        // mongod only parses it as hex when it is a string, and an object
        // reaches the replica-set refusal below.
        if let Some(err) = query_shape_hash_error("setQuerySettings", hash, false) {
            return err;
        }
    }
    doc! {
        "ok": 0.0,
        "errmsg": "setQuerySettings can only run on replica sets or sharded clusters",
        "code": 20_i32,
        "codeName": "IllegalOperation",
    }
}

/// `removeQuerySettings`: the settings of one query shape are dropped.
/// The `settings` and `query` fields are unknown to mongod's IDL parser
/// (the code 40415), the hash is parsed the way `setQuerySettings` parses
/// it, and then the command refuses the same way.
pub fn handle_remove_query_settings(body: &Document) -> Document {
    for field in ["settings", "query"] {
        if body.contains_key(field) {
            return doc! {
                "ok": 0.0,
                "errmsg": format!("BSON field 'removeQuerySettings.{field}' is an unknown field."),
                "code": 40415_i32,
                "codeName": "Location40415",
            };
        }
    }
    if let Some(hash) = body.get("removeQuerySettings") {
        if let Some(err) = query_shape_hash_error("removeQuerySettings", hash, true) {
            return err;
        }
    }
    doc! {
        "ok": 0.0,
        "errmsg": "removeQuerySettings can only run on replica sets or sharded clusters",
        "code": 20_i32,
        "codeName": "IllegalOperation",
    }
}

/// The query shape hash, parsed the way mongod parses it (probed 9.0.9
/// and 9.0.9): a string is decoded as hex into SHA-256 bytes, so a
/// length that is not 32 bytes is the code 16 and a hash that is not
/// hex is the code 2. Anything that is not a string is mongod's type
/// error.
fn query_shape_hash_error(field: &str, hash: &Bson, type_error: bool) -> Option<Document> {
    let Bson::String(text) = hash else {
        if !type_error {
            return None;
        }
        return Some(doc! {
            "ok": 0.0,
            "errmsg": format!(
                "BSON field '{field}.{field}' is the wrong type '{}', expected types '[string, object]'",
                super::aggregation::bson_type_name(hash)
            ),
            "code": 14_i32,
            "codeName": "TypeMismatch",
        });
    };
    // The hash must be hex FIRST, and a hex string has an even length:
    // mongod refuses "c" and "abc" as *not hex* (probed 9.0.9),
    // and only then measures the decoded length.
    if text.len() % 2 != 0 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(doc! {
            "ok": 0.0,
            "errmsg": "Hash input is not a hex string",
            "code": 2_i32,
            "codeName": "BadValue",
        });
    }
    let bytes = text.len() / 2;
    if bytes != 32 {
        return Some(doc! {
            "ok": 0.0,
            "errmsg": format!("Unsupported SHA256Block hash length: {bytes}"),
            "code": 16_i32,
            "codeName": "InvalidLength",
        });
    }
    None
}
/// `getDiagnosticData`: mongod's admin-only diagnostic bundle. kryptondb reports
/// the honest subset it has (serverStatus/connPoolStats) with the same
/// top-level keys.
pub fn handle_get_diagnostic_data(
    engine: &Engine,
    body: &Document,
    runtime_bytes: usize,
) -> Document {
    if get_db_name(body) != "admin" {
        return doc! {
            "ok": 0.0,
            "errmsg": "getDiagnosticData may only be run against the admin database.",
            "code": 13_i32,
            "codeName": "Unauthorized",
        };
    }
    let start = bson::DateTime::now();
    let data = doc! {
        "start": start,
        "serverStatus": super::meta::handle_server_status(engine, runtime_bytes),
        "connPoolStats": super::meta::handle_conn_pool_stats(),
        "networkInterfaceStats": { "bytesIn": 0_i64, "bytesOut": 0_i64 },
        "transportLayerStats": { "ingress": 0_i64, "egress": 0_i64 },
        "systemMetrics": { "cpu": { "user": 0_i64, "system": 0_i64, "nice": 0_i64 } },
        "end": bson::DateTime::now(),
    };
    doc! { "data": data, "ok": 1.0 }
}

/// `releaseMemory`: mongod takes an array of cursor ids and reports, per id,
/// whether it was released. Other memory buckets are empty on a fresh kryptondb.
pub fn handle_release_memory(store: &crate::cursors::CursorStore, body: &Document) -> Document {
    let ids = match body.get("releaseMemory") {
        Some(Bson::Array(items)) => items,
        Some(v) => {
            return doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "BSON field 'releaseMemory.releaseMemory' is the wrong type '{}', expected type 'array'",
                    bson_type_label(v)
                ),
                "code": 14_i32,
                "codeName": "TypeMismatch",
            }
        }
        None => {
            return doc! {
                "ok": 0.0,
                "errmsg": "BSON field 'releaseMemory.releaseMemory' is missing but a required field",
                "code": 40414_i32,
                "codeName": "Location40414",
            }
        }
    };
    let mut cursor_ids = Vec::with_capacity(ids.len());
    for (i, item) in ids.iter().enumerate() {
        let id = match item {
            Bson::Int64(n) => *n,
            other => {
                return doc! {
                    "ok": 0.0,
                    "errmsg": format!(
                        "BSON field 'releaseMemory.releaseMemory.{i}' is the wrong type '{}', expected type 'long'",
                        bson_type_label(other)
                    ),
                    "code": 14_i32,
                    "codeName": "TypeMismatch",
                }
            }
        };
        cursor_ids.push(id);
    }
    let (released, not_found) = store.release_memory(&cursor_ids);
    doc! {
        "cursorsReleased": Bson::Array(released.into_iter().map(Bson::Int64).collect()),
        "cursorsNotFound": Bson::Array(not_found.into_iter().map(Bson::Int64).collect()),
        "cursorsCurrentlyPinned": Bson::Array(Vec::new()),
        "cursorsWithErrors": Bson::Array(Vec::new()),
        "ok": 1.0,
    }
}

pub fn handle_rotate_ftdc() -> Document {
    doc! { "ok": 1.0 }
}

/// The query knob that would enable profiling filters is off, exactly as on a
/// stock mongod; mongod checks the knob before validating any argument.
pub fn handle_set_profiling_filter_globally() -> Document {
    doc! {
        "ok": 0.0,
        "errmsg": "setProfilingFilterGlobally command requires query knob to be enabled",
        "code": 7_283_301_i32,
        "codeName": "Location7283301",
    }
}

/// `startTrafficRecording`: create the destination directory and report the
/// recording id. The trace payload itself is not collected by kryptondb.
pub fn handle_start_traffic_recording(engine: &Engine, body: &Document) -> Document {
    let destination = match body.get("destination") {
        Some(Bson::String(s)) => s.clone(),
        Some(v) => {
            return doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "BSON field 'startTrafficRecording.destination' is the wrong type '{}', expected type 'string'",
                    bson_type_label(v)
                ),
                "code": 14_i32,
                "codeName": "TypeMismatch",
            }
        }
        None => {
            return doc! {
                "ok": 0.0,
                "errmsg": "BSON field 'startTrafficRecording.destination' is missing but a required field",
                "code": 40414_i32,
                "codeName": "Location40414",
            }
        }
    };
    if engine.traffic_recording().is_some() {
        return doc! { "ok": 0.0, "errmsg": "Traffic recording already active", "code": 2_i32, "codeName": "BadValue" };
    }
    let dir = engine.traffic_recording_directory();
    if dir.is_empty() {
        return doc! { "ok": 0.0, "errmsg": "Traffic recording directory not set", "code": 2_i32, "codeName": "BadValue" };
    }
    if destination.is_empty()
        || destination.contains('/')
        || destination.contains('\\')
        || destination == "."
        || destination == ".."
    {
        return doc! { "ok": 0.0, "errmsg": "Traffic recording filename must be a simple filename", "code": 2_i32, "codeName": "BadValue" };
    }
    let path = std::path::Path::new(&dir).join(&destination);
    let created = match std::fs::create_dir(&path) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(e) => {
            return doc! {
                "ok": 0.0,
                "errmsg": format!("Failed to create traffic recording directory: {e}"),
                "code": 2_i32,
                "codeName": "BadValue",
            }
        }
    };
    let id = random_uuid_string();
    engine.start_traffic_recording(&id);
    doc! { "recordingID": id, "created": created, "status": "running", "ok": 1.0 }
}

pub fn handle_stop_traffic_recording(engine: &Engine) -> Document {
    if !engine.stop_traffic_recording() {
        return doc! { "ok": 0.0, "errmsg": "Traffic recording not active", "code": 2_i32, "codeName": "BadValue" };
    }
    doc! { "ok": 1.0 }
}

pub fn handle_get_traffic_recording_status(engine: &Engine) -> Document {
    match engine.traffic_recording() {
        Some(id) => doc! { "recordingID": id, "status": "running", "ok": 1.0 },
        None => doc! { "status": "none", "ok": 1.0 },
    }
}

fn random_uuid_string() -> String {
    let mut bytes = [0u8; 16];
    bytes[..12].copy_from_slice(&bson::oid::ObjectId::new().bytes());
    bytes[12..16].copy_from_slice(&(std::process::id() as u32).to_be_bytes());
    let h = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    format!(
        "{}-{}-{}-{}-{}",
        h(&bytes[0..4]),
        h(&bytes[4..6]),
        h(&bytes[6..8]),
        h(&bytes[8..10]),
        h(&bytes[10..16])
    )
}

fn get_db_name(body: &Document) -> String {
    // dropDatabase value is db name string itself, or $db.
    if let Some(Bson::String(s)) = body.get("dropDatabase") {
        return s.clone();
    }
    if let Some(Bson::String(s)) = body.get("$db") {
        return s.clone();
    }
    // Some drivers send { dropDatabase: 1, $db: "mydb" }
    if let Some(v) = body.get("dropDatabase") {
        let _ = v;
        if let Some(Bson::String(s)) = body.get("$db") {
            return s.clone();
        }
    }
    "test".to_string()
}
