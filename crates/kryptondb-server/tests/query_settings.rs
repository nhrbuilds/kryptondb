//! The `querySettings` command field: mongod 9.0's rules.
//!
//! Every expected value here was produced by a real `mongod` 9.0.8 (the
//! 9.0 reference the project probes), not by this implementation. The
//! measured record is
//! `scripts/perf-campaign/results/2026-12-06/mongo9-surface.md`.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents("t", "c", vec![doc! { "_id": 1, "a": 1 }])
        .unwrap();
    Router::new(engine)
}

fn run(router: &Router, body: Document) -> Document {
    router.handle(op(body)).body
}

fn error_of(reply: &Document) -> (i32, String) {
    let code = match reply.get("code") {
        Some(Bson::Int32(c)) => *c,
        Some(Bson::Int64(c)) => *c as i32,
        _ => -1,
    };
    let msg = reply.get_str("errmsg").unwrap_or_default().to_string();
    (code, msg)
}

/// The field is accepted, on every command that carries it.
#[test]
fn a_query_settings_document_is_accepted() {
    let router = router();
    let reply = run(
        &router,
        doc! { "find": "c", "querySettings": {}, "$db": "t" },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let reply = run(
        &router,
        doc! { "aggregate": "c", "pipeline": [], "cursor": {},
        "querySettings": { "maxTimeMS": 1000 }, "$db": "t" },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let reply = run(
        &router,
        doc! { "distinct": "c", "key": "a", "querySettings": {}, "$db": "t" },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
}

/// The field must be a document.
#[test]
fn a_query_settings_that_is_not_a_document_is_refused() {
    let router = router();
    let reply = run(
        &router,
        doc! { "find": "c", "querySettings": 5, "$db": "t" },
    );
    assert_eq!(
        error_of(&reply),
        (
            14,
            "BSON field 'find.querySettings' is the wrong type 'int', expected type 'object'"
                .to_string()
        ),
        "{:?}",
        reply
    );
    let reply = run(
        &router,
        doc! { "distinct": "c", "key": "a", "querySettings": 5, "$db": "t" },
    );
    assert_eq!(
        error_of(&reply),
        (
            14,
            "BSON field 'distinct.querySettings' is the wrong type 'int', expected type 'object'"
                .to_string()
        ),
        "{:?}",
        reply
    );
}

/// A `maxTimeMS` that is not a number is refused, with the field's own
/// path.
#[test]
fn a_max_time_ms_that_is_not_a_number_is_refused() {
    let router = router();
    let reply = run(
        &router,
        doc! { "find": "c", "querySettings": { "maxTimeMS": "x" }, "$db": "t" },
    );
    assert_eq!(
        error_of(&reply),
        (
            14,
            "BSON field 'find.querySettings.maxTimeMS' is the wrong type 'string', expected types '[int, double, decimal, long]'"
                .to_string()
        ),
        "{:?}",
        reply
    );
    let reply = run(
        &router,
        doc! { "aggregate": "c", "pipeline": [], "cursor": {},
        "querySettings": { "maxTimeMS": "x" }, "$db": "t" },
    );
    assert_eq!(
        error_of(&reply),
        (
            14,
            "BSON field 'aggregate.querySettings.maxTimeMS' is the wrong type 'string', expected types '[int, double, decimal, long]'"
                .to_string()
        ),
        "{:?}",
        reply
    );
}

/// A query knob cannot be set through QuerySettings.
#[test]
fn a_query_knob_is_refused() {
    let router = router();
    let reply = run(
        &router,
        doc! { "find": "c", "querySettings": { "queryKnobs": { "maxTimeMS": 1000 } },
        "$db": "t" },
    );
    assert_eq!(
        error_of(&reply),
        (
            12194501,
            "failed to parse query knob maxTimeMS: query knob not settable via QuerySettings: maxTimeMS"
                .to_string()
        ),
        "{:?}",
        reply
    );
}
