//! `listCollections` echoes the options the collection was given.
//!
//! mongod echoes the validator, the validation options it was given (a
//! collection created with a validator and no validationLevel carries no
//! validationLevel), and the capped shape (`capped: true` with the size and
//! max beside it). KryptonDB echoed none of them (probed on mongod 9.0.9 and
//! 9.0.9, 2026-12-07).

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

/// A cap of zero is NO cap: the collection keeps every insert and reports the
/// largest cap mongod stores. Reading `max: 0` as a count evicted every
/// insert, which is silent data loss on a documented "no cap" spelling.
#[test]
fn a_zero_cap_keeps_every_document() {
    // Probed 9.0.9: `{capped: true, size: 100000, max: 0}` keeps all three
    // inserts and listCollections reports `max: 2147483647`; `max: 1` keeps
    // one, and a size-only capped collection carries no `max` at all.
    for (name, opts, kept, reported_max) in [
        (
            "zero",
            doc! {"capped": true, "size": 100_000_i64, "max": 0_i64},
            vec![0, 1, 2],
            Some(2_147_483_647_i64),
        ),
        (
            "one",
            doc! {"capped": true, "size": 100_000_i64, "max": 1_i64},
            vec![2],
            Some(1),
        ),
        (
            "sized",
            doc! {"capped": true, "size": 100_000_i64},
            vec![0, 1, 2],
            None,
        ),
    ] {
        let r = router();
        let mut create = doc! {"create": name};
        create.extend(opts);
        create.insert("$db", "t");
        let resp = r.handle(op(create));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "{:?}",
            resp.body
        );
        let resp = r.handle(op(doc! {
            "insert": name,
            "documents": [{"_id": 0}, {"_id": 1}, {"_id": 2}],
            "$db": "t",
        }));
        assert_eq!(resp.body.get_i32("n"), Ok(3), "{:?}", resp.body);
        let resp = r.handle(op(doc! {"find": name, "sort": {"_id": 1}, "$db": "t"}));
        let ids: Vec<i32> = resp
            .body
            .get_document("cursor")
            .and_then(|c| c.get_array("firstBatch"))
            .expect("firstBatch")
            .iter()
            .filter_map(|d| d.as_document().and_then(|d| d.get_i32("_id").ok()))
            .collect();
        assert_eq!(ids, kept, "{name}: every insert must survive");
        let options = options_of(&r, name);
        assert_eq!(
            options.get_i64("max").ok(),
            reported_max,
            "{name}: {options:?}"
        );
    }
}
