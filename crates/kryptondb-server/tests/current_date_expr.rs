//! `$currentDate` as an EXPRESSION, the way mongod reads it.
//!
//! mongod's expression form takes an empty object (probed on mongod 8.3.9
//! and mongod 9.0.8, 2026-12-08): a non-object argument is refused with
//! the code 10065 and a non-empty object with the code 9428201, and both
//! are refused while the stage is parsed -- so an empty collection is
//! refused too.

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

fn error(r: &Router, expr: Document) -> Document {
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "_id": 0, "x": expr } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    resp.body
}

fn value(r: &Router, expr: Document) -> Bson {
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "_id": 0, "x": expr } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    match resp.body.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a
                .first()
                .and_then(|v| v.as_document())
                .and_then(|d| d.get("x").cloned())
                .unwrap_or(Bson::Null),
            _ => Bson::Null,
        },
        _ => Bson::Null,
    }
}

#[test]
fn current_date_is_the_current_date() {
    let r = router();
    let v = value(&r, doc! { "$currentDate": {} });
    match v {
        Bson::DateTime(t) => {
            let now = bson::DateTime::now().timestamp_millis();
            assert!(
                (t.timestamp_millis() - now).abs() < 60_000,
                "the date is about now: {t:?}"
            );
        }
        other => panic!("$currentDate is not a date: {other:?}"),
    }
}

#[test]
fn current_date_refuses_a_non_object_argument() {
    let r = router();
    let body = error(&r, doc! { "$currentDate": true });
    assert_eq!(body.get("code"), Some(&Bson::Int32(10065)), "{body:?}");
    assert_eq!(
        body.get_str("errmsg"),
        Ok("Invalid $project :: caused by :: invalid parameter: expected an object ($currentDate)"),
        "{body:?}"
    );
}

#[test]
fn current_date_refuses_an_argument_it_does_not_accept() {
    let r = router();
    let body = error(&r, doc! { "$currentDate": { "type": "date" } });
    assert_eq!(body.get("code"), Some(&Bson::Int32(9428201)), "{body:?}");
    assert_eq!(
        body.get_str("errmsg"),
        Ok("Invalid $project :: caused by :: $currentDate does not currently accept arguments"),
        "{body:?}"
    );
}

#[test]
fn current_date_is_refused_before_a_document_is_read() {
    // mongod refuses the argument while it parses the stage, so an empty
    // collection is refused too.
    let e = Arc::new(Engine::new());
    let r = Router::new(e);
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$project": { "_id": 0, "x": { "$currentDate": true } } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(10065)),
        "{:?}",
        resp.body
    );
}
