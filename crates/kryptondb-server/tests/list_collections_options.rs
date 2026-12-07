//! `listCollections` echoes the options the collection was given.
//!
//! mongod echoes the validator, the validation options it was given (a
//! collection created with a validator and no validationLevel carries no
//! validationLevel), and the capped shape (`capped: true` with the size and
//! max beside it). KryptonDB echoed none of them (probed on mongod 8.3.9 and
//! 9.0.8, 2026-12-07).

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    Router::new(Arc::new(Engine::new()))
}

fn options_of(r: &Router, name: &str) -> Document {
    let resp = r.handle(op(doc! { "listCollections": 1, "$db": "t" }));
    let batch = resp
        .body
        .get_document("cursor")
        .and_then(|c| c.get_array("firstBatch"))
        .expect("firstBatch");
    for entry in batch {
        let entry = entry.as_document().unwrap();
        if entry.get_str("name") == Ok(name) {
            return entry.get_document("options").cloned().unwrap_or_default();
        }
    }
    panic!("no entry for {name}");
}

#[test]
fn a_validator_is_echoed_back() {
    let r = router();
    let resp = r.handle(op(doc! {
        "create": "v",
        "validator": { "a": { "$type": "int" } },
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let options = options_of(&r, "v");
    let validator = options.get_document("validator").expect("validator");
    let condition = validator.get_document("a").expect("condition");
    assert_eq!(condition.get_str("$type"), Ok("int"), "{options:?}");
    // A level that was never given is not echoed (mongod tells the two
    // apart: an unset level is not a "strict" level).
    assert_eq!(options.get("validationLevel"), None, "{options:?}");
    assert_eq!(options.get("validationAction"), None, "{options:?}");
    // A collection with no validator at all carries none of them.
    let resp = r.handle(op(doc! { "create": "plain", "$db": "t" }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let options = options_of(&r, "plain");
    assert_eq!(options.get("validator"), None, "{options:?}");
    assert_eq!(options.get("validationLevel"), None, "{options:?}");
}

#[test]
fn a_validation_level_and_action_are_echoed_when_they_were_given() {
    let r = router();
    let resp = r.handle(op(doc! {
        "create": "v",
        "validator": { "a": { "$type": "int" } },
        "validationLevel": "moderate",
        "validationAction": "warn",
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let options = options_of(&r, "v");
    assert_eq!(
        options.get_str("validationLevel"),
        Ok("moderate"),
        "{options:?}"
    );
    assert_eq!(
        options.get_str("validationAction"),
        Ok("warn"),
        "{options:?}"
    );
}

#[test]
fn a_capped_collection_is_echoed_the_way_mongod_echoes_it() {
    let r = router();
    let resp = r.handle(op(doc! {
        "create": "capped",
        "capped": true,
        "size": 4096_i64,
        "max": 10_i64,
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let options = options_of(&r, "capped");
    assert_eq!(
        options.get("capped"),
        Some(&Bson::Boolean(true)),
        "{options:?}"
    );
    assert_eq!(options.get_i64("size"), Ok(4096), "{options:?}");
    assert_eq!(options.get_i64("max"), Ok(10), "{options:?}");
}
