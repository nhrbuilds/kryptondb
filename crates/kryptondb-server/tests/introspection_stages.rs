//! Metadata/introspection stages, pinned to mongod 8.3.9 probes.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![doc! { "_id": 1, "a": 1 }, doc! { "_id": 2, "a": 2 }],
    )
    .unwrap();
    e.create_index("t", "c", &doc! { "a": 1 }).unwrap();
    Router::new(e)
}

fn agg(r: &Router, db: &str, coll: Option<&str>, stage: Document) -> Document {
    let body = match coll {
        Some(c) => doc! { "aggregate": c, "pipeline": [stage], "cursor": {}, "$db": db },
        None => doc! { "aggregate": 1_i32, "pipeline": [stage], "cursor": {}, "$db": db },
    };
    r.handle(op(body)).body
}

/// A multi-stage pipeline. The single-stage `agg` above cannot express a
/// trailing stage, which is exactly why the tail bug had no coverage.
fn agg_pipeline(r: &Router, db: &str, coll: Option<&str>, stages: Vec<Document>) -> Document {
    let body = match coll {
        Some(c) => doc! { "aggregate": c, "pipeline": stages, "cursor": {}, "$db": db },
        None => doc! { "aggregate": 1_i32, "pipeline": stages, "cursor": {}, "$db": db },
    };
    r.handle(op(body)).body
}

fn msg(body: &Document) -> String {
    body.get_str("errmsg").unwrap_or("").to_string()
}

fn code(body: &Document) -> i32 {
    body.get("code")
        .and_then(|c| c.as_i64().or_else(|| c.as_i32().map(|i| i as i64)))
        .unwrap_or(0) as i32
}

/// An integer field whatever BSON width it arrived as.
fn num(d: &Document, key: &str) -> i64 {
    d.get(key)
        .and_then(|v| v.as_i64().or_else(|| v.as_i32().map(|i| i as i64)))
        .unwrap_or_else(|| panic!("missing or non-integer {key} in {d:?}"))
}

#[test]
fn coll_stats_reports_honest_in_memory_values() {
    let r = router();
    let resp = agg(
        &r,
        "t",
        Some("c"),
        doc! { "$collStats": { "storageStats": {}, "count": {}, "latencyStats": {}, "queryExecStats": {} } },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    let d = batch(&resp).remove(0);
    assert_eq!(d.get("ns").and_then(|v| v.as_str()), Some("t.c"));
    assert_eq!(d.get("count").and_then(|v| v.as_i64()), Some(2));
    let stats = d.get_document("storageStats").unwrap();
    assert_eq!(stats.get("count").and_then(|v| v.as_i64()), Some(2));
    assert_eq!(stats.get("nindexes").and_then(|v| v.as_i32()), Some(2));
    assert!(
        stats.get("size").and_then(|v| v.as_i64()).unwrap_or(0) > 0,
        "documents have a BSON size"
    );
    assert!(d.contains_key("latencyStats"));
    assert!(d.contains_key("queryExecStats"));
    // Empty spec: only the envelope fields, like mongod.
    let resp = agg(&r, "t", Some("c"), doc! { "$collStats": {} });
    let d = batch(&resp).remove(0);
    for k in ["ns", "host", "localTime"] {
        assert!(d.contains_key(k), "missing {k}");
    }
    assert!(!d.contains_key("storageStats"));
    assert!(!d.contains_key("count"));
    // A missing collection is mongod's NamespaceNotFound.
    let resp = agg(
        &r,
        "t",
        Some("nope"),
        doc! { "$collStats": { "count": {} } },
    );
    assert_eq!(code(&resp), 26);
}

#[test]
fn index_stats_and_plan_cache_stats() {
    let r = router();
    let resp = agg(&r, "t", Some("c"), doc! { "$indexStats": {} });
    let docs = batch(&resp);
    assert_eq!(docs.len(), 2);
    let a = docs
        .iter()
        .find(|d| d.get_str("name") == Ok("a_1"))
        .unwrap();
    assert_eq!(
        a.get_document("key")
            .unwrap()
            .get("a")
            .and_then(|v| v.as_i32()),
        Some(1)
    );
    let spec = a.get_document("spec").unwrap();
    assert_eq!(spec.get("name").and_then(|v| v.as_str()), Some("a_1"));
    assert_eq!(spec.get("v").and_then(|v| v.as_i32()), Some(2));
    // A database-level aggregate has no collection to describe.
    let resp = agg(&r, "t", None, doc! { "$indexStats": {} });
    assert_eq!(code(&resp), 73);
    let resp = agg(&r, "t", Some("c"), doc! { "$planCacheStats": {} });
    assert!(batch(&resp).is_empty());
}

#[test]
fn catalog_stages_emit_namespace_documents() {
    let r = router();
    let resp = agg(&r, "t", Some("c"), doc! { "$listCatalog": {} });
    let d = batch(&resp).remove(0);
    assert_eq!(d.get("db").and_then(|v| v.as_str()), Some("t"));
    assert_eq!(d.get("name").and_then(|v| v.as_str()), Some("c"));
    assert_eq!(d.get("type").and_then(|v| v.as_str()), Some("collection"));
    assert!(d.contains_key("md"));
    assert!(
        matches!(
            d.get_document("md")
                .unwrap()
                .get_document("options")
                .unwrap()
                .get("uuid"),
            Some(Bson::Binary(b)) if b.subtype == bson::spec::BinarySubtype::Uuid
        ),
        "{d:?}"
    );
    // Cluster catalog is database-level only.
    let resp = agg(&r, "t", Some("c"), doc! { "$listClusterCatalog": {} });
    assert_eq!(code(&resp), 9621301);
    let resp = agg(&r, "t", None, doc! { "$listClusterCatalog": {} });
    let docs = batch(&resp);
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].get("ns").and_then(|v| v.as_str()), Some("t.c"));
    assert_eq!(
        docs[0].get("sharded").and_then(|v| v.as_bool()),
        Some(false)
    );
    assert!(
        matches!(
            docs[0].get_document("info").unwrap().get("uuid"),
            Some(Bson::Binary(b)) if b.subtype == bson::spec::BinarySubtype::Uuid
        ),
        "{:?}",
        docs[0]
    );
    // `$listCatalog` at database level is admin-only.
    let resp = agg(&r, "t", None, doc! { "$listCatalog": {} });
    assert_eq!(code(&resp), 73);
}

#[test]
fn session_and_op_stages_enforce_their_namespaces() {
    let r = router();
    let resp = agg(&r, "t", Some("c"), doc! { "$listSessions": {} });
    assert_eq!(code(&resp), 73);
    assert!(batch(&resp).is_empty());
    let resp = agg(
        &r,
        "config",
        Some("system.sessions"),
        doc! { "$listSessions": {} },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");

    let resp = agg(&r, "t", Some("c"), doc! { "$listLocalSessions": {} });
    assert_eq!(code(&resp), 73);
    let resp = agg(&r, "t", None, doc! { "$listLocalSessions": {} });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");

    let resp = agg(&r, "t", Some("c"), doc! { "$currentOp": {} });
    assert_eq!(code(&resp), 73);
    let resp = agg(&r, "admin", None, doc! { "$currentOp": {} });
    assert!(batch(&resp).is_empty());

    let resp = agg(&r, "t", Some("c"), doc! { "$queryStats": {} });
    assert_eq!(code(&resp), 73);
    let resp = agg(&r, "t", Some("c"), doc! { "$querySettings": {} });
    assert_eq!(code(&resp), 73);
    let resp = agg(&r, "t", None, doc! { "$querySettings": {} });
    assert!(batch(&resp).is_empty());
    let resp = agg(&r, "t", Some("c"), doc! { "$listSampledQueries": {} });
    assert_eq!(code(&resp), 20);
}

/// The introspection stages' refusals, in mongod's own words (probed on
/// mongod 8.3.9 and mongod 9.0.8, 2026-12-08).
/// The catalog stages answer with mongod's shape (probed 8.3.9 and 9.0.8,
/// 2026-12-08): a `$listCatalog` document names every index with an ident
/// of its own, and a `$listClusterCatalog` lists every collection of the
/// server.
/// `$currentOp` answers with the connections the server has and the
/// commands they run (probed on mongod 8.3.9 and mongod 9.0.8, 2026-12-08).
#[test]
fn current_op_answers_with_the_running_commands() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e.clone());
    // A connection that runs a command.
    let _conn = router.connect(42, "127.0.0.1:1234".to_string());
    e.note_op(
        42,
        kryptondb_core::active_ops::RunningOp {
            command: "find".to_string(),
            ns: "t.c".to_string(),
            body: doc! { "find": "c" },
            started: std::time::Instant::now(),
            started_at: std::time::SystemTime::now(),
            opid: 7,
        },
    );
    let resp = router.handle(op(doc! {
        "aggregate": 1,
        "pipeline": [{ "$currentOp": {} }],
        "$db": "admin",
    }));
    let row = match resp.body.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a
                .first()
                .and_then(|v| v.as_document())
                .cloned()
                .expect("the operation"),
            _ => panic!("no operation: {:?}", resp.body),
        },
        _ => panic!("no cursor: {:?}", resp.body),
    };
    for field in [
        "active",
        "client",
        "clientMetadata",
        "command",
        "connectionId",
        "currentOpTime",
        "currentQueue",
        "desc",
        "flowControlStats",
        "host",
        "isFromPriorityPortConnection",
        "isFromUserConnection",
        "lockStats",
        "locks",
        "microsecs_running",
        "ns",
        "numInterruptChecks",
        "numYields",
        "op",
        "opid",
        "priorityLowered",
        "queues",
        "redacted",
        "secs_running",
        "threaded",
        "type",
        "waitingForFlowControl",
        "waitingForLock",
        "wasMarkedNonDeprioritizable",
    ] {
        assert!(
            row.contains_key(field),
            "the field {field} is missing: {row:?}"
        );
    }
    assert_eq!(row.get_str("desc"), Ok("conn42"), "{row:?}");
    assert_eq!(row.get_i64("connectionId"), Ok(42), "{row:?}");
    assert_eq!(row.get_str("op"), Ok("command"), "{row:?}");
    assert_eq!(row.get_str("ns"), Ok("t.c"), "{row:?}");

    // An idle connection answers mongod's idle shape.
    e.note_idle(42);
    let resp = router.handle(op(doc! {
        "aggregate": 1,
        "pipeline": [{ "$currentOp": {} }],
        "$db": "admin",
    }));
    let row = match resp.body.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a
                .first()
                .and_then(|v| v.as_document())
                .cloned()
                .expect("the connection"),
            _ => panic!("no operation: {:?}", resp.body),
        },
        _ => panic!("no cursor: {:?}", resp.body),
    };
    assert_eq!(row.get_str("op"), Ok("none"), "{row:?}");
    assert_eq!(row.get_str("ns"), Ok(""), "{row:?}");
    assert!(row.get_document("command").is_ok(), "{row:?}");
}
#[test]
fn the_catalog_stages_answer_with_mongod_s_shape() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e.clone());
    router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 1, "v": 2 }],
        "$db": "cat1",
    }));
    router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 1 }],
        "$db": "cat2",
    }));

    // The collection's catalog entry.
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$listCatalog": {} }],
        "$db": "cat1",
    }));
    let row = match resp.body.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a
                .first()
                .and_then(|v| v.as_document())
                .cloned()
                .expect("the catalog entry"),
            _ => panic!("no catalog entry: {:?}", resp.body),
        },
        _ => panic!("no cursor: {:?}", resp.body),
    };
    for field in ["db", "ident", "idxIdent", "md", "name", "ns", "type"] {
        assert!(
            row.contains_key(field),
            "the field {field} is missing: {row:?}"
        );
    }
    // Every index is named with an ident of its own.
    let idx_ident = row.get_document("idxIdent").expect("idxIdent");
    assert!(
        idx_ident.get_str("_id_").is_ok(),
        "the _id_ index has no ident: {idx_ident:?}"
    );

    // The cluster catalog lists EVERY collection of the server.
    let resp = router.handle(op(doc! {
        "aggregate": 1,
        "pipeline": [{ "$listClusterCatalog": {} }],
        "$db": "admin",
    }));
    let rows: Vec<Document> = match resp.body.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    };
    let mut dbs: Vec<String> = rows
        .iter()
        .filter_map(|d| d.get_str("db").ok().map(|s| s.to_string()))
        .collect();
    dbs.sort();
    dbs.dedup();
    assert!(
        dbs.contains(&"cat1".to_string()) && dbs.contains(&"cat2".to_string()),
        "the cluster catalog lists every database's collections: {dbs:?}"
    );
    for row in &rows {
        for field in ["db", "idIndex", "info", "ns", "options", "sharded", "type"] {
            assert!(
                row.contains_key(field),
                "the field {field} is missing: {row:?}"
            );
        }
    }
}
#[test]
fn the_introspection_stages_refuse_what_mongod_refuses() {
    let r = router();
    // $currentOp with an unknown option: mongod's 40415, and the field's
    // own path.
    let resp = agg(
        &r,
        "admin",
        None,
        doc! { "$currentOp": { "bogusOption": true } },
    );
    assert_eq!(code(&resp), 40415, "{resp:?}");
    assert_eq!(
        msg(&resp),
        "BSON field '$currentOp.bogusOption' is an unknown field.",
        "{resp:?}"
    );
    assert_eq!(
        resp.get_str("codeName").unwrap_or_default(),
        "IDLUnknownField",
        "{resp:?}"
    );
    // $currentOp's NAMESPACE is checked before its fields (probed 8.3.9):
    // the same unknown option outside the admin database is the namespace
    // error.
    let resp = agg(
        &r,
        "t",
        None,
        doc! { "$currentOp": { "bogusOption": true } },
    );
    assert_eq!(code(&resp), 73, "{resp:?}");
    assert_eq!(
        msg(&resp),
        "$currentOp must be run against the 'admin' database with {aggregate: 1}",
        "{resp:?}"
    );

    // $planCacheStats needs a collection.
    let resp = agg(&r, "admin", None, doc! { "$planCacheStats": {} });
    assert_eq!(code(&resp), 73, "{resp:?}");
    assert_eq!(
        msg(&resp),
        "{aggregate: 1} is not valid for '$planCacheStats'; a collection is required.",
        "{resp:?}"
    );
    // Its fields are checked first: only 'allHosts' is a field it knows.
    let resp = agg(
        &r,
        "admin",
        None,
        doc! { "$planCacheStats": { "bogus": true } },
    );
    assert_eq!(code(&resp), 9, "{resp:?}");
    assert_eq!(
        msg(&resp),
        "$planCacheStats parameters object may contain only 'allHosts' field. Found: bogus",
        "{resp:?}"
    );
    // And 'allHosts' needs a sharded cluster.
    let resp = agg(
        &r,
        "admin",
        None,
        doc! { "$planCacheStats": { "allHosts": true } },
    );
    assert_eq!(code(&resp), 4503200, "{resp:?}");
    assert_eq!(
        msg(&resp),
        "$planCacheStats stage supports allHosts parameter only for sharded clusters",
        "{resp:?}"
    );
    // The stage reads the collection's plan cache, so the collection must
    // exist.
    let resp = agg(
        &r,
        "admin",
        Some("nosuchcoll"),
        doc! { "$planCacheStats": {} },
    );
    assert_eq!(code(&resp), 50933, "{resp:?}");
    assert_eq!(
        msg(&resp),
        "Executor error during aggregate command on namespace: admin.nosuchcoll :: caused by :: collection 'admin.nosuchcoll' does not exist",
        "{resp:?}"
    );

    // $listCatalog's specification must be an empty object.
    let resp = agg(
        &r,
        "admin",
        None,
        doc! { "$listCatalog": { "bogus": true } },
    );
    assert_eq!(code(&resp), 6200600, "{resp:?}");
    assert_eq!(
        msg(&resp),
        "The $listCatalog stage specification must be an empty object",
        "{resp:?}"
    );

    // $listClusterCatalog takes no field at all.
    let resp = agg(
        &r,
        "admin",
        None,
        doc! { "$listClusterCatalog": { "bogus": true } },
    );
    assert_eq!(code(&resp), 40415, "{resp:?}");
    assert_eq!(
        msg(&resp),
        "BSON field '$listClusterCatalog.bogus' is an unknown field.",
        "{resp:?}"
    );
}

// ── The rest of the pipeline after an introspection stage ───────────────────
//
// mongod applies it (probed 8.3.9). KryptonDB used to hand only
// `pipeline.first()` to the introspection dispatcher and return, silently
// dropping every trailing stage — a wrong answer, not an error.
// Probe record: `scripts/perf-campaign/results/2026-12-03/introspection-and-null-missing-probe.md`

#[test]
fn a_trailing_project_is_applied_to_index_stats() {
    let r = router();
    let resp = agg_pipeline(
        &r,
        "t",
        Some("c"),
        vec![
            doc! { "$indexStats": {} },
            doc! { "$project": { "name": 1 } },
        ],
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    let docs = batch(&resp);
    assert_eq!(docs.len(), 2, "two indexes: _id_ and a_1");
    for d in &docs {
        assert_eq!(
            d.keys().collect::<Vec<_>>(),
            vec!["name"],
            "the trailing $project must be applied, got {d:?}"
        );
    }
}

#[test]
fn a_trailing_project_is_applied_to_coll_stats() {
    let r = router();
    let resp = agg_pipeline(
        &r,
        "t",
        Some("c"),
        vec![doc! { "$collStats": {} }, doc! { "$project": { "ns": 1 } }],
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    let docs = batch(&resp);
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].get_str("ns").unwrap(), "t.c");
    assert_eq!(docs[0].len(), 1, "only the projected field: {:?}", docs[0]);
}

#[test]
fn every_ordinary_trailing_stage_is_applied() {
    let r = router();
    type Check = Box<dyn Fn(&[Document])>;
    let cases: Vec<(&str, Vec<Document>, Check)> = vec![
        (
            "limit",
            vec![doc! { "$indexStats": {} }, doc! { "$limit": 1 }],
            Box::new(|d| assert_eq!(d.len(), 1, "limit")),
        ),
        (
            "skip",
            vec![doc! { "$indexStats": {} }, doc! { "$skip": 1 }],
            Box::new(|d| assert_eq!(d.len(), 1, "skip")),
        ),
        (
            "match",
            vec![
                doc! { "$indexStats": {} },
                doc! { "$match": { "name": "_id_" } },
            ],
            Box::new(|d| {
                assert_eq!(d.len(), 1, "match");
                assert_eq!(d[0].get_str("name").unwrap(), "_id_");
            }),
        ),
        (
            "count",
            vec![doc! { "$indexStats": {} }, doc! { "$count": "n" }],
            Box::new(|d| {
                assert_eq!(d.len(), 1, "count");
                assert_eq!(num(&d[0], "n"), 2);
            }),
        ),
        (
            "sort",
            vec![doc! { "$indexStats": {} }, doc! { "$sort": { "name": -1 } }],
            Box::new(|d| {
                assert_eq!(d.len(), 2, "sort");
                assert_eq!(d[0].get_str("name").unwrap(), "a_1", "descending first");
            }),
        ),
        (
            "addFields",
            vec![
                doc! { "$indexStats": {} },
                doc! { "$addFields": { "z": 1 } },
            ],
            Box::new(|d| {
                assert_eq!(d.len(), 2, "addFields");
                for x in d {
                    assert_eq!(num(x, "z"), 1);
                }
            }),
        ),
        (
            "group",
            vec![
                doc! { "$indexStats": {} },
                doc! { "$group": { "_id": Bson::Null, "n": { "$sum": 1 } } },
            ],
            Box::new(|d| {
                assert_eq!(d.len(), 1, "group");
                assert_eq!(num(&d[0], "n"), 2);
            }),
        ),
    ];
    for (label, stages, check) in cases {
        let resp = agg_pipeline(&r, "t", Some("c"), stages);
        assert_eq!(
            resp.get_f64("ok").unwrap_or(0.0),
            1.0,
            "{label} must succeed: {resp:?}"
        );
        check(&batch(&resp));
    }
}

#[test]
fn an_unknown_trailing_stage_is_refused_not_dropped() {
    let r = router();
    let resp = agg_pipeline(
        &r,
        "t",
        Some("c"),
        vec![doc! { "$indexStats": {} }, doc! { "$bogus": 1 }],
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(1.0), 0.0, "{resp:?}");
    assert_eq!(code(&resp), 40324, "{resp:?}");
    assert!(
        msg(&resp).contains("Unrecognized pipeline stage name: '$bogus'"),
        "{resp:?}"
    );
}

#[test]
fn a_trailing_out_writes() {
    let r = router();
    let resp = agg_pipeline(
        &r,
        "t",
        Some("c"),
        vec![doc! { "$indexStats": {} }, doc! { "$out": "sink" }],
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    // mongod really writes (probed: the sink collection ends up with 2 docs).
    let sink = r.handle(op(doc! {
        "aggregate": "sink", "pipeline": [], "cursor": {}, "$db": "t"
    }));
    assert_eq!(batch(&sink.body).len(), 2, "the $out must have written");
}

#[test]
fn a_trailing_documents_or_geo_near_is_refused() {
    let r = router();
    let resp = agg_pipeline(
        &r,
        "t",
        Some("c"),
        vec![
            doc! { "$indexStats": {} },
            doc! { "$documents": [doc! { "x": 1 }] },
        ],
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(1.0), 0.0, "{resp:?}");
    assert_eq!(code(&resp), 40602, "{resp:?}");
    assert!(
        msg(&resp).contains("$documents is only valid as the first stage"),
        "{resp:?}"
    );

    let resp = agg_pipeline(
        &r,
        "t",
        Some("c"),
        vec![
            doc! { "$indexStats": {} },
            doc! { "$geoNear": { "near": [0.0, 0.0], "distanceField": "d", "spherical": true } },
        ],
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(1.0), 0.0, "{resp:?}");
    assert_eq!(code(&resp), 40603, "{resp:?}");
    assert!(
        msg(&resp).contains("$geoNear was not the first stage"),
        "{resp:?}"
    );
}

#[test]
fn an_introspection_stage_after_the_first_is_refused_with_40602() {
    let r = router();
    // This used to answer a misleading 40324 "Unrecognized pipeline stage name".
    for (label, stages) in [
        (
            "indexStats",
            vec![doc! { "$match": {} }, doc! { "$indexStats": {} }],
        ),
        (
            "collStats",
            vec![doc! { "$limit": 1 }, doc! { "$collStats": {} }],
        ),
        (
            "second indexStats",
            vec![doc! { "$indexStats": {} }, doc! { "$indexStats": {} }],
        ),
    ] {
        let resp = agg_pipeline(&r, "t", Some("c"), stages);
        assert_eq!(resp.get_f64("ok").unwrap_or(1.0), 0.0, "{label}: {resp:?}");
        assert_eq!(code(&resp), 40602, "{label}: {resp:?}");
        assert!(
            msg(&resp).contains("is only valid as the first stage in a pipeline"),
            "{label}: {resp:?}"
        );
    }
}

#[test]
fn the_position_list_and_the_dispatcher_agree() {
    // `INTROSPECTION_STAGES` exists so a position check does not have to run a
    // stage to know it is one. If a name is added to the dispatcher but not the
    // list, a non-first introspection stage would silently fall through to
    // `run_pipeline`'s 40324 again. Every listed name must therefore be claimed
    // by the dispatcher at position 0.
    let r = router();
    for name in [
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
    ] {
        let stage = doc! { name: {} };
        // A db-scope stage and a collection-scope stage: one of the two must
        // claim it, and neither may answer "Unrecognized pipeline stage name".
        for coll in [Some("c"), None] {
            let resp = agg(&r, "t", coll, stage.clone());
            let m = msg(&resp);
            assert!(
                !m.contains("Unrecognized pipeline stage name"),
                "{name} at position 0 must be claimed by the dispatcher (coll={coll:?}), got {resp:?}"
            );
        }
    }
}

#[test]
fn every_dispatched_introspection_stage_is_in_the_position_list() {
    // The reverse direction of the check above. A stage the dispatcher claims
    // but `INTROSPECTION_STAGES` omits would silently fall through to
    // `run_pipeline`'s misleading 40324 at a non-first position — exactly the
    // bug the position list exists to fix — and the list→dispatcher test would
    // not catch it.
    let r = router();
    for name in [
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
    ] {
        // At a non-first position the answer must be the position refusal, not
        // "Unrecognized pipeline stage name".
        for coll in [Some("c"), None] {
            let resp = agg_pipeline(
                &r,
                "t",
                coll,
                vec![doc! { "$match": {} }, doc! { name: {} }],
            );
            assert_eq!(code(&resp), 40602, "{name} (coll={coll:?}): {resp:?}");
            assert!(
                msg(&resp).contains("is only valid as the first stage"),
                "{name} (coll={coll:?}): {resp:?}"
            );
        }
    }
}

#[test]
fn an_admin_scope_stage_accepts_a_tail_including_match() {
    let r = router();
    // `$currentOp` runs with an empty collection name. `$match` used to plan
    // against the collection and reject the empty name with a bogus 73, which
    // would have turned a wrong answer into a wrong error.
    //
    // KryptonDB keeps no live operations, so `$currentOp` yields no documents
    // and `$count` over an empty input emits nothing. The point is that the
    // tail RUNS and no namespace error is produced.
    let resp = agg_pipeline(
        &r,
        "admin",
        None,
        vec![doc! { "$currentOp": {} }, doc! { "$count": "n" }],
    );
    assert_eq!(
        resp.get_f64("ok").unwrap_or(0.0),
        1.0,
        "the tail must run without a namespace error: {resp:?}"
    );
    assert_ne!(code(&resp), 73, "{resp:?}");

    // `$match` filters the supplied documents rather than planning an index.
    let resp = agg_pipeline(
        &r,
        "admin",
        None,
        vec![
            doc! { "$currentOp": {} },
            doc! { "$match": { "type": "nonexistent" } },
        ],
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    assert!(batch(&resp).is_empty(), "the $match must filter: {resp:?}");

    // And a db-scope stage with real output does apply the tail.
    let resp = agg_pipeline(
        &r,
        "t",
        None,
        vec![
            doc! { "$listClusterCatalog": {} },
            doc! { "$project": { "ns": 1 } },
        ],
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    let docs = batch(&resp);
    assert!(
        !docs.is_empty(),
        "listClusterCatalog should list t.c: {resp:?}"
    );
    for d in &docs {
        assert_eq!(d.keys().collect::<Vec<_>>(), vec!["ns"], "projected: {d:?}");
    }
}

#[test]
fn a_namespace_error_wins_over_the_tail() {
    let r = router();
    // Probed: `[$listSessions, $project]` answers 73, not a projection.
    let resp = agg_pipeline(
        &r,
        "admin",
        None,
        vec![
            doc! { "$listSessions": {} },
            doc! { "$project": { "_id": 1 } },
        ],
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(1.0), 0.0, "{resp:?}");
    assert_eq!(code(&resp), 73, "{resp:?}");
}

#[test]
fn batch_size_stays_ignored_for_an_introspection_pipeline() {
    // Probed: mongod returns the whole result in firstBatch with cursor id 0
    // for an introspection pipeline, with or without a tail. Routing this
    // through the normal batching tail would be a divergence, not a fix.
    let r = router();
    for stages in [
        vec![doc! { "$indexStats": {} }],
        vec![
            doc! { "$indexStats": {} },
            doc! { "$project": { "name": 1 } },
        ],
    ] {
        let body = doc! {
            "aggregate": "c", "pipeline": stages, "cursor": { "batchSize": 1 }, "$db": "t"
        };
        let resp = r.handle(op(body)).body;
        assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
        assert_eq!(
            batch(&resp).len(),
            2,
            "batchSize must stay ignored: {resp:?}"
        );
        let id = resp
            .get_document("cursor")
            .and_then(|c| c.get_i64("id"))
            .unwrap_or(-1);
        assert_eq!(id, 0, "cursor must be exhausted: {resp:?}");
    }
}

#[test]
fn documents_not_first_on_a_collection_is_refused() {
    let r = router();
    // The guard used to look only at `pipeline.first()`, so this slipped
    // through on an empty collection.
    let resp = agg_pipeline(
        &r,
        "t",
        Some("c"),
        vec![
            doc! { "$match": {} },
            doc! { "$documents": [doc! { "x": 1 }] },
        ],
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(1.0), 0.0, "{resp:?}");
    assert_eq!(code(&resp), 40602, "{resp:?}");

    // First position on a collection is still the namespace refusal.
    let resp = agg(&r, "t", Some("c"), doc! { "$documents": [doc! { "x": 1 }] });
    assert_eq!(code(&resp), 73, "{resp:?}");

    // First position on a database still works.
    let resp = agg(&r, "t", None, doc! { "$documents": [doc! { "x": 1 }] });
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    assert_eq!(batch(&resp).len(), 1);
}

/// The analyzer behind the stage: KryptonDB keeps the query shapes it
/// served and the counters it computed for them, and the stage answers
/// them the way mongod 9.0 does.
#[test]
fn query_stats_answers_the_analyzer_shapes() {
    let r = router();
    let resp = r.handle(op(doc! {
        "insert": "c", "documents": [{ "a": 1, "s": "x" }], "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    // A find: the analyzer keeps the shape, with the filter values
    // replaced by their type placeholders (probed 9.0.8). The analyzer
    // SAMPLES (one query in a hundred, the mongod default), so the finds
    // run until one of them is kept.
    for _ in 0..100 {
        let resp = r.handle(op(doc! {
            "find": "c", "filter": { "a": { "$lt": 3 } }, "$db": "t",
        }));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "{:?}",
            resp.body
        );
    }
    let resp = agg(&r, "admin", None, doc! { "$queryStats": {} });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    let docs = batch(&resp);
    assert!(!docs.is_empty(), "the analyzer answered no shape: {resp:?}");
    let shape_of = |command: &str| {
        docs.iter()
            .filter_map(|d| d.get_document("key").ok())
            .filter_map(|k| k.get_document("queryShape").ok())
            .find(|s| s.get_str("command").ok() == Some(command))
            .cloned()
    };
    // The insert shape names the documents it carried.
    let insert = shape_of("insert");
    assert!(insert.is_some(), "no insert shape: {resp:?}");
    assert_eq!(insert.unwrap().get_str("documents"), Ok("?array<?object>"));
    // The find shape names the filter, with the placeholders.
    let shape = shape_of("find");
    assert!(shape.is_some(), "no find shape: {resp:?}");
    let shape = shape.unwrap();
    assert_eq!(
        shape.get_document("cmdNs").unwrap().get_str("db"),
        Ok("t"),
        "{shape:?}"
    );
    assert_eq!(
        shape
            .get_document("filter")
            .unwrap()
            .get_document("a")
            .unwrap()
            .get_str("$lt"),
        Ok("?number"),
        "{shape:?}"
    );
    // The metrics carry mongod's groups and counters.
    let metrics = docs[0].get_document("metrics").unwrap();
    for group in ["cursor", "queryExec", "queryPlanner", "writes"] {
        assert!(
            metrics.get_document(group).is_ok(),
            "no {group} group: {metrics:?}"
        );
    }
    assert!(metrics.get("execCount").is_some(), "{metrics:?}");
}

/// mongod 9.0's `$queryStats` takes NO options: an unknown field is
/// refused with the code 40415 and the field's own path, and the field
/// is checked BEFORE the namespace (probed 9.0.8).
#[test]
fn query_stats_refuses_an_unknown_field() {
    let r = router();
    let resp = agg(
        &r,
        "admin",
        None,
        doc! { "$queryStats": { "latencySLO": 1 } },
    );
    assert_eq!(code(&resp), 40415, "{resp:?}");
    assert_eq!(
        msg(&resp),
        "BSON field '$queryStats.latencySLO' is an unknown field."
    );
    // On a user database the FIELD is refused first, not the namespace.
    let resp = agg(&r, "t", None, doc! { "$queryStats": { "bogus": 1 } });
    assert_eq!(code(&resp), 40415, "{resp:?}");
    assert_eq!(
        msg(&resp),
        "BSON field '$queryStats.bogus' is an unknown field."
    );
    // With no options the stage answers, and the namespace rule still
    // holds.
    let resp = agg(&r, "admin", None, doc! { "$queryStats": {} });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    let resp = agg(&r, "t", None, doc! { "$queryStats": {} });
    assert_eq!(code(&resp), 73, "{resp:?}");
}
