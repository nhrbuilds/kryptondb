//! Multi-tenancy safety at the wire: honest handshake limits, enforced
//! per-document size, and sessions that actually exist server-side.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

#[test]
fn hello_advertises_the_enforced_message_size() {
    let router = Router::new(Arc::new(Engine::new()));
    let resp = router.handle(op(doc! { "hello": 1, "$db": "admin" }));
    // Truthful like mongod 9.0.9: the enforced cap is 48 MB and the
    // handshake advertises exactly that.
    assert_eq!(
        resp.body.get_i32("maxMessageSizeBytes").unwrap(),
        48_000_000
    );
    assert_eq!(resp.body.get_i32("maxBsonObjectSize").unwrap(), 16_777_216);
}

#[test]
fn oversized_document_is_rejected_not_stored() {
    let router = Router::new(Arc::new(Engine::new()));
    // A payload over the 16 MB per-document cap.
    let payload = "x".repeat(16_800_000);
    let resp = router.handle(op(doc! {
        "insert": "big",
        "documents": [{ "payload": payload }],
        "$db": "t",
    }));
    // mongod reports a per-document failure as ok:1 + writeErrors.
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    let err = resp
        .body
        .get_array("writeErrors")
        .expect("writeErrors")
        .first()
        .and_then(|v| v.as_document())
        .expect("write error")
        .clone();
    assert_eq!(err.get_i32("code").unwrap(), 10_334);
    // mongod's exact writeError: {index, code, errmsg}, no codeName
    // (probed 9.0.9). The size is the true serialized length.
    assert!(err.get("codeName").is_none(), "{:?}", err);
    assert_eq!(err.get_i32("index").unwrap(), 0);
    let msg = err.get_str("errmsg").unwrap();
    assert!(
        msg.starts_with("object to insert too large. size in bytes: 168000")
            && msg.ends_with(", max size: 16777216"),
        "{msg}"
    );

    // The collection must not exist: nothing was stored.
    let resp = router.handle(op(doc! { "listCollections": 1, "$db": "t" }));
    let batch = match resp.body.get_document("cursor") {
        Ok(c) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.clone(),
            _ => vec![],
        },
        Err(_) => vec![],
    };
    assert!(
        batch.is_empty(),
        "oversized insert must not leave a collection"
    );
}

#[test]
fn start_session_registers_and_kill_all_sessions_kills() {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine.clone());
    let resp = router.handle(op(doc! { "startSession": 1, "$db": "admin" }));
    let id = match resp.body.get("id") {
        Some(Bson::Document(d)) => d.clone(),
        other => panic!("startSession must return an lsid document, got {other:?}"),
    };
    let sid = match id.get("id") {
        Some(v @ Bson::Binary(_)) => match v {
            Bson::Binary(b) => b
                .bytes
                .iter()
                .map(|x| format!("{x:02x}"))
                .collect::<String>(),
            _ => unreachable!(),
        },
        other => panic!("lsid must carry a binary id, got {other:?}"),
    };
    assert!(
        engine.has_session(&sid),
        "startSession must register the session"
    );

    // refreshSessions honors its own field and keeps the session.
    let resp = router.handle(op(
        doc! { "refreshSessions": [{ "lsid": id.clone() }], "hello": 1, "$db": "admin" },
    ));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    assert!(engine.has_session(&sid));

    // killAllSessions ends every registered session.
    let resp = router.handle(op(doc! { "killAllSessions": [], "$db": "admin" }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    assert!(
        !engine.has_session(&sid),
        "killAllSessions must end the session"
    );
}

#[test]
fn kill_all_sessions_by_pattern_kills_matching_sessions() {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine.clone());
    let resp = router.handle(op(doc! { "startSession": 1, "$db": "admin" }));
    let id = match resp.body.get("id") {
        Some(Bson::Document(d)) => d.clone(),
        other => panic!("startSession must return an lsid document, got {other:?}"),
    };
    let sid = match id.get("id") {
        Some(Bson::Binary(b)) => b
            .bytes
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect::<String>(),
        other => panic!("lsid must carry a binary id, got {other:?}"),
    };
    let resp = router.handle(op(doc! {
        "killAllSessionsByPattern": [{ "lsid": id }],
        "$db": "admin",
    }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    assert!(!engine.has_session(&sid));
}
