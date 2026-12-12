//! The advertisement and the dispatch surface must agree.
//!
//! A client discovers what a server can do from the server's own
//! `listCommands`. A command the server dispatches but does not advertise
//! cannot be found that way, and a command the server advertises but does
//! not dispatch is a promise the server breaks.

use bson::{doc, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    Router::new(e)
}

fn advertised(r: &Router) -> Vec<String> {
    let resp = r
        .handle(op(doc! { "listCommands": 1, "$db": "admin" }))
        .body;
    resp.get_document("commands")
        .unwrap()
        .keys()
        .map(|k| k.to_string())
        .collect()
}

fn is_dispatched(r: &Router, name: &str) -> bool {
    let mut body = Document::new();
    body.insert(name, 1_i32);
    body.insert("$db", "admin");
    let resp = r.handle(op(body)).body;
    // Code 59 is the unknown-command answer on both servers.
    resp.get_i32("code").ok() != Some(59)
}

/// Every advertised command must be dispatched: an advertisement the
/// router cannot answer is a promise the server breaks.
#[test]
fn every_advertised_command_is_dispatched() {
    let r = router();
    for name in advertised(&r) {
        assert!(
            is_dispatched(&r, &name),
            "advertised but not dispatched: {name}"
        );
    }
}

/// The commands the router dispatches and mongod advertises: they must be
/// in the advertisement too.
#[test]
fn a_dispatched_command_is_advertised() {
    let r = router();
    let commands = advertised(&r);
    for name in [
        "connPoolSync",
        "flushRouterConfig",
        "saslContinue",
        "saslStart",
    ] {
        assert!(
            commands.contains(&name.to_string()),
            "not advertised: {name}"
        );
        assert!(is_dispatched(&r, name), "not dispatched: {name}");
    }
}
