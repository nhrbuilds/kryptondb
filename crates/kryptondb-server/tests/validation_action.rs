//! `validationAction: "errorAndLog"` (MongoDB 8.1+) is accepted, and the
//! write is refused the way "error" refuses it.
//!
//! mongod 8.3.9 and 9.0.8 both accept the value at create and at collMod.
//! On the wire it behaves exactly like "error": a document that fails the
//! validator is refused with code 121. The difference is that mongod also
//! records the failure in its log -- KryptonDB has no log surface for it,
//! so the wire behaviour is the same either way.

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

fn run(router: &Router, body: Document) -> Document {
    router.handle(op(body)).body
}

#[test]
fn error_and_log_is_accepted_at_create() {
    let r = router();
    let resp = run(
        &r,
        doc! {
            "create": "c",
            "validator": { "a": { "$type": "int" } },
            "validationAction": "errorAndLog",
            "$db": "t",
        },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{:?}", resp);
    // The write is refused like "error" refuses it.
    let resp = run(
        &r,
        doc! {
            "insert": "c",
            "documents": [{ "a": "notanint" }],
            "$db": "t",
        },
    );
    let errors = resp.get_array("writeErrors").expect("writeErrors");
    assert_eq!(errors.len(), 1, "{:?}", resp);
    assert_eq!(errors[0].as_document().unwrap().get_i32("code"), Ok(121));
}

#[test]
fn error_and_log_is_accepted_at_coll_mod() {
    let r = router();
    let resp = run(
        &r,
        doc! {
            "create": "c",
            "validator": { "a": { "$type": "int" } },
            "$db": "t",
        },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{:?}", resp);
    let resp = run(
        &r,
        doc! {
            "collMod": "c",
            "validationAction": "errorAndLog",
            "$db": "t",
        },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{:?}", resp);
    let resp = run(
        &r,
        doc! {
            "insert": "c",
            "documents": [{ "a": "notanint" }],
            "$db": "t",
        },
    );
    let errors = resp.get_array("writeErrors").expect("writeErrors");
    assert_eq!(errors.len(), 1, "{:?}", resp);
    assert_eq!(errors[0].as_document().unwrap().get_i32("code"), Ok(121));
}

#[test]
fn a_bogus_action_is_still_refused() {
    let r = router();
    let resp = run(
        &r,
        doc! {
            "create": "c",
            "validationAction": "bogus",
            "$db": "t",
        },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(0.0)), "{:?}", resp);
    assert_eq!(resp.get("code"), Some(&Bson::Int32(2)), "{:?}", resp);
    assert_eq!(
        resp.get_str("errmsg"),
        Ok("Enumeration value 'bogus' for field 'create.validationAction' is not a valid value."),
        "{:?}",
        resp
    );
}
