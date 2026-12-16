//! The command shapes a driver or ORM reads on connect and during a session:
//! `hello`/`isMaster`, `buildInfo`, `getParameter`/`setParameter`, and
//! `explain` for the commands an ORM actually explains.
//!
//! Every expectation is pinned to a live mongod 9.0.9 probe. Record:
//! `scripts/perf-campaign/probe_driver_shapes.js`.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn call(r: &Router, body: Document) -> Document {
    r.handle(op(body)).body
}

fn code(body: &Document) -> i32 {
    body.get("code")
        .and_then(|c| c.as_i64().or_else(|| c.as_i32().map(|i| i as i64)))
        .unwrap_or(0) as i32
}

fn msg(body: &Document) -> String {
    body.get_str("errmsg").unwrap_or("").to_string()
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1, "a": 1, "s": "x" },
            doc! { "_id": 2, "a": 2, "s": "y" },
        ],
    )
    .unwrap();
    e.create_index("t", "c", &doc! { "a": 1 }).unwrap();
    Router::new(e)
}

// ── hello / isMaster ────────────────────────────────────────────────────────

#[test]
fn hello_and_ismaster_are_mutually_exclusive() {
    let r = router();
    // Probed: `hello` answers `isWritablePrimary` and never `ismaster`;
    // the legacy spellings answer `ismaster` and never `isWritablePrimary`.
    let h = call(&r, doc! { "hello": 1, "$db": "admin" });
    assert!(h.get_bool("isWritablePrimary").unwrap(), "{h:?}");
    assert!(
        !h.contains_key("ismaster"),
        "hello must not carry ismaster: {h:?}"
    );

    for spelling in ["isMaster", "ismaster"] {
        let m = call(&r, doc! { spelling: 1, "$db": "admin" });
        assert!(m.get_bool("ismaster").unwrap(), "{spelling}: {m:?}");
        assert!(
            !m.contains_key("isWritablePrimary"),
            "{spelling} must not carry isWritablePrimary: {m:?}"
        );
    }
}

#[test]
fn hello_still_carries_the_wire_limits_drivers_read() {
    let r = router();
    let h = call(&r, doc! { "hello": 1, "$db": "admin" });
    assert_eq!(h.get_i32("maxBsonObjectSize").unwrap(), 16_777_216);
    assert_eq!(h.get_i32("maxMessageSizeBytes").unwrap(), 48_000_000);
    assert_eq!(h.get_i32("maxWriteBatchSize").unwrap(), 100_000);
    assert_eq!(h.get_i32("maxWireVersion").unwrap(), 29);
    assert_eq!(h.get_i32("minWireVersion").unwrap(), 0);
    assert_eq!(h.get_i32("logicalSessionTimeoutMinutes").unwrap(), 30);
    assert!(h.get_document("topologyVersion").is_ok(), "{h:?}");
    // helloOk is echoed only when the request carried it.
    assert!(!h.contains_key("helloOk"));
    let h = call(&r, doc! { "hello": 1, "helloOk": true, "$db": "admin" });
    assert!(h.get_bool("helloOk").unwrap());
}

// ── buildInfo ───────────────────────────────────────────────────────────────

#[test]
fn build_info_carries_the_fields_drivers_read() {
    let r = router();
    let b = call(&r, doc! { "buildInfo": 1, "$db": "admin" });
    assert_eq!(b.get_str("version").unwrap(), "9.0.9");
    assert_eq!(
        b.get_array("versionArray").unwrap(),
        &vec![
            Bson::Int32(9),
            Bson::Int32(0),
            Bson::Int32(9),
            Bson::Int32(0)
        ]
    );
    assert!(b.get_array("modules").is_ok(), "{b:?}");
    assert!(b.get_array("storageEngines").is_ok(), "{b:?}");
    assert!(b.get_document("openssl").is_ok(), "{b:?}");
    assert!(b.get_document("buildEnvironment").is_ok(), "{b:?}");
    assert!(b.get_i32("bits").is_ok(), "{b:?}");
    assert!(b.get_bool("debug").is_ok(), "{b:?}");
    assert_eq!(
        b.get("maxBsonObjectSize").and_then(|v| v.as_i64()),
        Some(16_777_216),
        "buildInfo reports maxBsonObjectSize as a 64-bit integer: {b:?}"
    );
    // mongod's `sysinfo` is a STRING, not a document.
    assert_eq!(b.get_str("sysinfo").unwrap(), "deprecated", "{b:?}");
}

// ── getParameter / setParameter ─────────────────────────────────────────────

#[test]
fn get_parameter_refuses_what_mongod_refuses() {
    let r = router();
    // An unknown name is a refusal, not a silent `{ok: 1}`.
    let resp = call(
        &r,
        doc! { "getParameter": 1, "bogusParam": 1, "$db": "admin" },
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(1.0), 0.0, "{resp:?}");
    assert_eq!(code(&resp), 72, "{resp:?}");
    assert_eq!(msg(&resp), "no option found to get", "{resp:?}");

    // No names at all is the same refusal.
    let resp = call(&r, doc! { "getParameter": 1, "$db": "admin" });
    assert_eq!(code(&resp), 72, "{resp:?}");

    // The `{getParameter: {name: 1}}` document form is not a way to ask for
    // several parameters.
    let resp = call(
        &r,
        doc! { "getParameter": { "featureCompatibilityVersion": 1 }, "$db": "admin" },
    );
    assert_eq!(code(&resp), 40415, "{resp:?}");
    assert!(
        msg(&resp).contains("getParameter.featureCompatibilityVersion"),
        "{resp:?}"
    );

    // Outside the admin database.
    let resp = call(
        &r,
        doc! { "getParameter": 1, "featureCompatibilityVersion": 1, "$db": "t" },
    );
    assert_eq!(code(&resp), 13, "{resp:?}");
    assert!(msg(&resp).contains("admin database"), "{resp:?}");
}

#[test]
fn get_parameter_answers_the_parameters_it_has() {
    let r = router();
    let resp = call(
        &r,
        doc! { "getParameter": 1, "featureCompatibilityVersion": 1, "$db": "admin" },
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    assert_eq!(
        resp.get_document("featureCompatibilityVersion")
            .unwrap()
            .get_str("version")
            .unwrap(),
        "8.3"
    );
    // `getParameter: "*"` asks for everything.
    let all = call(&r, doc! { "getParameter": "*", "$db": "admin" });
    assert_eq!(all.get_f64("ok").unwrap_or(0.0), 1.0, "{all:?}");
    for name in [
        "featureCompatibilityVersion",
        "trafficRecordingDirectory",
        "logComponentVerbosity",
        "logLevel",
    ] {
        assert!(all.contains_key(name), "{name} missing from {all:?}");
    }
}

#[test]
fn set_parameter_refuses_what_mongod_refuses() {
    let r = router();
    let resp = call(
        &r,
        doc! { "setParameter": 1, "bogusParam": 1, "$db": "admin" },
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(1.0), 0.0, "{resp:?}");
    assert_eq!(code(&resp), 72, "{resp:?}");
    assert!(
        msg(&resp).contains("attempted to set unrecognized parameter [bogusParam]"),
        "{resp:?}"
    );

    let resp = call(&r, doc! { "setParameter": 1, "$db": "admin" });
    assert_eq!(code(&resp), 72, "{resp:?}");
    assert!(msg(&resp).contains("no option found to set"), "{resp:?}");

    let resp = call(
        &r,
        doc! { "setParameter": { "logLevel": 1 }, "$db": "admin" },
    );
    assert_eq!(code(&resp), 72, "{resp:?}");

    let resp = call(&r, doc! { "setParameter": 1, "logLevel": 1, "$db": "t" });
    assert_eq!(code(&resp), 13, "{resp:?}");
}

// ── explain beyond find ─────────────────────────────────────────────────────

fn explain(r: &Router, inner: Document) -> Document {
    call(
        r,
        doc! { "explain": inner, "verbosity": "queryPlanner", "$db": "t" },
    )
}

#[test]
fn explain_answers_count_distinct_and_aggregate() {
    let r = router();
    // These all used to answer `59 CommandNotFound "explain supports the find command"`.
    let c = explain(&r, doc! { "count": "c", "query": { "a": 1 } });
    assert_eq!(c.get_f64("ok").unwrap_or(0.0), 1.0, "{c:?}");
    let qp = c.get_document("queryPlanner").unwrap();
    assert_eq!(qp.get_str("namespace").unwrap(), "t.c", "{c:?}");
    let win = qp.get_document("winningPlan").unwrap();
    assert_eq!(win.get_str("stage").unwrap(), "COUNT", "{c:?}");
    // An index serves the whole filter here, so the engine counts index entries
    // without fetching a document: the explain must say COUNT_SCAN, not FETCH.
    // Claiming FETCH would tell an ORM the count is expensive when it is not.
    let input = win.get_document("inputStage").unwrap();
    assert_eq!(input.get_str("stage").unwrap(), "COUNT_SCAN", "{c:?}");
    assert_eq!(input.get_str("indexName").unwrap(), "a_1", "{c:?}");
    assert_eq!(
        c.get_document("command").unwrap().get_str("count").unwrap(),
        "c"
    );
    // `count` keeps its queryShapeHash; only a WRITE explain omits it.
    assert!(c.contains_key("queryShapeHash"), "{c:?}");

    // A filter no index serves falls back to the read stage.
    let c2 = explain(&r, doc! { "count": "c", "query": { "s": "x" } });
    let input2 = c2
        .get_document("queryPlanner")
        .unwrap()
        .get_document("winningPlan")
        .unwrap()
        .get_document("inputStage")
        .unwrap();
    assert_eq!(input2.get_str("stage").unwrap(), "COLLSCAN", "{c2:?}");

    let d = explain(
        &r,
        doc! { "distinct": "c", "key": "s", "query": { "a": 1 } },
    );
    assert_eq!(d.get_f64("ok").unwrap_or(0.0), 1.0, "{d:?}");
    let win = d
        .get_document("queryPlanner")
        .unwrap()
        .get_document("winningPlan")
        .unwrap();
    assert!(
        win.get_str("stage").is_ok(),
        "distinct reports the read stage: {d:?}"
    );

    let a = explain(
        &r,
        doc! {
            "aggregate": "c", "pipeline": [doc! { "$match": { "a": 1 } }], "cursor": {}
        },
    );
    assert_eq!(a.get_f64("ok").unwrap_or(0.0), 1.0, "{a:?}");
    let qp = a.get_document("queryPlanner").unwrap();
    assert!(qp.get_bool("optimizedPipeline").unwrap(), "{a:?}");
    // The head `$match` is what the planner saw.
    assert_eq!(
        qp.get_document("parsedQuery")
            .unwrap()
            .get_document("a")
            .unwrap()
            .get_i32("$eq")
            .unwrap(),
        1,
        "{a:?}"
    );
}

#[test]
fn explain_answers_a_single_statement_write() {
    let r = router();
    let u = explain(
        &r,
        doc! {
            "update": "c", "updates": [doc! { "q": { "a": 1 }, "u": { "$set": { "s": "z" } } }]
        },
    );
    assert_eq!(u.get_f64("ok").unwrap_or(0.0), 1.0, "{u:?}");
    let win = u
        .get_document("queryPlanner")
        .unwrap()
        .get_document("winningPlan")
        .unwrap();
    assert_eq!(win.get_str("stage").unwrap(), "UPDATE", "{u:?}");
    // mongod omits queryShapeHash from a write explain.
    assert!(!u.contains_key("queryShapeHash"), "{u:?}");

    let d = explain(
        &r,
        doc! { "delete": "c", "deletes": [doc! { "q": { "a": 1 }, "limit": 0 }] },
    );
    assert_eq!(d.get_f64("ok").unwrap_or(0.0), 1.0, "{d:?}");
    let win = d
        .get_document("queryPlanner")
        .unwrap()
        .get_document("winningPlan")
        .unwrap();
    assert_eq!(win.get_str("stage").unwrap(), "BATCHED_DELETE", "{d:?}");
}

#[test]
fn explain_refuses_what_mongod_refuses() {
    let r = router();
    // A multi-statement write batch.
    let resp = explain(
        &r,
        doc! {
            "update": "c",
            "updates": [doc! { "q": { "a": 1 }, "u": { "$set": { "s": "z" } } },
                        doc! { "q": { "a": 2 }, "u": { "$set": { "s": "y" } } }]
        },
    );
    assert_eq!(code(&resp), 16, "{resp:?}");
    assert!(msg(&resp).contains("must be of size 1"), "{resp:?}");

    // `insert` is not explainable.
    let resp = explain(&r, doc! { "insert": "c", "documents": [doc! { "a": 1 }] });
    assert_eq!(code(&resp), 20, "{resp:?}");
    assert_eq!(msg(&resp), "Cannot explain cmd: insert", "{resp:?}");

    // An unknown command.
    let resp = explain(&r, doc! { "bogusCmd": 1 });
    assert_eq!(code(&resp), 59, "{resp:?}");
    assert!(msg(&resp).contains("unknown command: bogusCmd"), "{resp:?}");

    // A non-document `explain`.
    let resp = call(&r, doc! { "explain": 1, "$db": "t" });
    assert_eq!(code(&resp), 14, "{resp:?}");
    assert!(msg(&resp).contains("wrong type 'int'"), "{resp:?}");
}

#[test]
fn explain_find_is_unchanged() {
    // The find path must keep working exactly as before.
    let r = router();
    let f = explain(&r, doc! { "find": "c", "filter": { "a": 1 } });
    assert_eq!(f.get_f64("ok").unwrap_or(0.0), 1.0, "{f:?}");
    assert_eq!(f.get_str("explainVersion").unwrap(), "1");
    let qp = f.get_document("queryPlanner").unwrap();
    assert!(qp.get_document("winningPlan").is_ok(), "{f:?}");
    assert!(qp.get_document("parsedQuery").is_ok(), "{f:?}");
    assert!(f.contains_key("queryShapeHash"), "{f:?}");
    assert!(f.get_document("serverInfo").is_ok(), "{f:?}");
    assert!(f.get_document("serverParameters").is_ok(), "{f:?}");
}

// ── Regressions found in review ─────────────────────────────────────────────
//
// Each of these was a real defect in the first implementation.

#[test]
fn driver_metadata_is_not_mistaken_for_a_parameter_name() {
    // The parameter loops skipped only a hand-written list, so a driver that
    // attaches `comment` / `maxTimeMS` / `readConcern` / `writeConcern` /
    // `apiVersion` was told its parameter did not exist — and `setParameter`
    // returned from inside the loop, so BSON field order decided whether the
    // set happened at all.
    let r = router();
    for meta in [
        ("comment", Bson::String("why".into())),
        ("maxTimeMS", Bson::Int32(1000)),
        ("readConcern", Bson::Document(doc! { "level": "local" })),
        ("writeConcern", Bson::Document(doc! { "w": 1 })),
        ("apiVersion", Bson::String("1".into())),
    ] {
        let mut get = doc! { "getParameter": 1, "featureCompatibilityVersion": 1, "$db": "admin" };
        get.insert(meta.0, meta.1.clone());
        let resp = call(&r, get);
        assert_eq!(
            resp.get_f64("ok").unwrap_or(0.0),
            1.0,
            "{meta:?} must not be read as a parameter name: {resp:?}"
        );
        assert!(
            resp.contains_key("featureCompatibilityVersion"),
            "{meta:?}: {resp:?}"
        );

        let mut set = doc! { "setParameter": 1, "logLevel": 1, "$db": "admin" };
        set.insert(meta.0, meta.1.clone());
        let resp = call(&r, set);
        assert_eq!(
            resp.get_f64("ok").unwrap_or(0.0),
            1.0,
            "{meta:?} must not refuse the set: {resp:?}"
        );
    }
}

#[test]
fn set_parameter_validates_every_name_before_applying_any() {
    // Field order must not decide the outcome: a driver that serialises
    // `comment` before the real parameter must still succeed, and an unknown
    // name must be refused whichever side of a known one it appears on.
    let r = router();
    let resp = call(
        &r,
        doc! {
            "setParameter": 1, "comment": "x", "logLevel": 1, "$db": "admin"
        },
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");

    for body in [
        doc! { "setParameter": 1, "logLevel": 1, "bogus": 1, "$db": "admin" },
        doc! { "setParameter": 1, "bogus": 1, "logLevel": 1, "$db": "admin" },
    ] {
        let resp = call(&r, body.clone());
        assert_eq!(code(&resp), 72, "{body:?} -> {resp:?}");
        assert!(
            msg(&resp).contains("unrecognized parameter [bogus]"),
            "{body:?} -> {resp:?}"
        );
    }
}

#[test]
fn set_parameter_help_lists_what_can_be_set() {
    // The unrecognised-parameter message points at `help:true`, so `help` must
    // answer rather than itself be treated as an unknown parameter.
    let r = router();
    let resp = call(&r, doc! { "setParameter": 1, "help": true, "$db": "admin" });
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    let listed = resp
        .get_document("help")
        .and_then(|h| h.get_array("setParameter"))
        .expect("help lists the settable parameters");
    let names: Vec<&str> = listed.iter().filter_map(|v| v.as_str()).collect();
    assert!(names.contains(&"logLevel"), "{names:?}");
    assert!(names.contains(&"trafficRecordingDirectory"), "{names:?}");
}

#[test]
fn a_parameter_command_without_a_database_is_refused() {
    // A privilege check must not default to admin: a command that names no
    // database is the IDL's parse refusal.
    let r = router();
    let resp = call(
        &r,
        doc! { "getParameter": 1, "featureCompatibilityVersion": 1 },
    );
    assert_eq!(code(&resp), 40414, "{resp:?}");
}

#[test]
fn explain_reports_the_planner_error_not_a_fabricated_one() {
    // A malformed filter used to be swallowed and answered as
    // "CollectionNotFound: t.c", hiding the real error.
    let r = router();
    for inner in [
        doc! { "count": "c", "query": { "$bogus": 1 } },
        doc! { "distinct": "c", "key": "s", "query": { "$bogus": 1 } },
        doc! { "aggregate": "c", "pipeline": [doc! { "$match": { "$bogus": 1 } }], "cursor": {} },
    ] {
        let resp = explain(&r, inner.clone());
        assert_eq!(
            resp.get_f64("ok").unwrap_or(1.0),
            0.0,
            "{inner:?} -> {resp:?}"
        );
        assert!(
            !msg(&resp).contains("CollectionNotFound"),
            "the planner's own error must survive: {inner:?} -> {resp:?}"
        );
    }
}

#[test]
fn explain_finds_the_command_name_past_metadata_keys() {
    // `inner.iter().next()` took the literal first key, so a `$db` or
    // `$readPreference` serialised first made a valid explain look unknown.
    let r = router();
    let resp = call(
        &r,
        doc! {
            "explain": { "$db": "t", "count": "c", "query": { "a": 1 } },
            "verbosity": "queryPlanner",
            "$db": "t",
        },
    );
    assert_eq!(resp.get_f64("ok").unwrap_or(0.0), 1.0, "{resp:?}");
    assert_eq!(
        resp.get_document("queryPlanner")
            .unwrap()
            .get_str("namespace")
            .unwrap(),
        "t.c",
        "{resp:?}"
    );
}

#[test]
fn a_non_document_explain_names_the_real_bson_type() {
    let r = router();
    for (value, word) in [
        (Bson::Int32(1), "int"),
        (Bson::String("x".into()), "string"),
        (Bson::Array(vec![]), "array"),
        (Bson::Boolean(true), "bool"),
        (Bson::Double(1.5), "double"),
    ] {
        let mut body = doc! { "$db": "t" };
        body.insert("explain", value);
        let resp = call(&r, body);
        assert_eq!(code(&resp), 14, "{resp:?}");
        assert!(
            msg(&resp).contains(&format!("wrong type '{word}'")),
            "expected {word}: {resp:?}"
        );
    }
}
