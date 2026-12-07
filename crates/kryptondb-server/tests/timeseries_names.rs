//! The time-series name rules mongod enforces.
//!
//! A `timeField` or `metaField` that starts with a dollar sign is refused
//! with code 2, and an index named `_id_` is refused with code 2: that name
//! belongs to the _id index itself.
//!
//! Both measured on mongod 8.3.9 and 9.0.8 (2026-12-07).

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "a": 1 }])
        .unwrap();
    Router::new(e)
}

fn run(r: &Router, body: Document) -> Document {
    r.handle(op(body)).body
}

#[test]
fn a_time_field_or_meta_field_may_not_start_with_a_dollar() {
    let r = router();
    for (name, timeseries) in [
        ("timeField", doc! { "timeField": "$t" }),
        ("metaField", doc! { "timeField": "t", "metaField": "$m" }),
    ] {
        let mut body = doc! { "create": "ts", "$db": "t" };
        body.insert("timeseries", timeseries);
        let resp = run(&r, body);
        assert_eq!(
            resp.get("ok"),
            Some(&Bson::Double(0.0)),
            "{name}: {:?}",
            resp
        );
        assert_eq!(
            resp.get("code"),
            Some(&Bson::Int32(2)),
            "{name}: {:?}",
            resp
        );
        assert_eq!(
            resp.get_str("errmsg"),
            Ok("The 'timeField' or 'metaField' cannot start with '$'"),
            "{name}: {:?}",
            resp
        );
    }
}

#[test]
fn an_index_named_id_underscore_is_refused() {
    let r = router();
    let resp = run(
        &r,
        doc! {
            "createIndexes": "c",
            "indexes": [{ "key": { "a": 1 }, "name": "_id_" }],
            "$db": "t",
        },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(0.0)), "{:?}", resp);
    assert_eq!(resp.get("code"), Some(&Bson::Int32(2)), "{:?}", resp);
    assert_eq!(
        resp.get_str("errmsg"),
        Ok("The index name '_id_' is reserved for the _id index, which must have key pattern {_id: 1}, found key: { a: 1 }"),
        "{:?}",
        resp
    );
    // An ordinary index name is still accepted.
    let resp = run(
        &r,
        doc! {
            "createIndexes": "c",
            "indexes": [{ "key": { "a": 1 }, "name": "a_1" }],
            "$db": "t",
        },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{:?}", resp);
}
