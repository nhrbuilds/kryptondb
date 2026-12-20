//! `collMod` closes its field set: an unknown top-level field is 40415.
//!
//! mongod 9.0.9 answers `BSON field 'collMod.<field>' is an unknown field.`
//! (40415 `IDLUnknownField`) before the namespace is resolved, before any
//! option is applied, and before `dryRun` is validated, and it reports the
//! first unknown field in the order the request wrote them. A field the
//! request type knows is never refused that way, whatever its value. Every
//! shape here was probed against the reference; the measured field list is
//! `scripts/perf-campaign/results/2026-12-20/collmod-field-set.json`.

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

fn call(router: &Router, body: Document) -> Document {
    router.handle(op(body)).body
}

fn assert_unknown_field(reply: &Document, field: &str) {
    assert_eq!(reply.get_f64("ok"), Ok(0.0), "{reply:?}");
    assert_eq!(reply.get_i32("code"), Ok(40415), "{reply:?}");
    assert_eq!(
        reply.get_str("codeName"),
        Ok("IDLUnknownField"),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg"),
        Ok(format!("BSON field 'collMod.{field}' is an unknown field.").as_str()),
        "{reply:?}"
    );
}

#[test]
fn an_unknown_top_level_field_is_refused() {
    let r = router();
    for field in [
        "frobnicate",
        "zzz",
        "bogusOption",
        "validatorX",
        "noPadding",
    ] {
        let reply = call(&r, doc! { "collMod": "c", field: 1_i32, "$db": "t" });
        assert_unknown_field(&reply, field);
    }
    // `$`-prefixed metadata is not a hiding place: an invented one is
    // refused like any other field.
    let reply = call(&r, doc! { "collMod": "c", "$frob": 1_i32, "$db": "t" });
    assert_unknown_field(&reply, "$frob");
}

#[test]
fn the_unknown_field_is_reported_whatever_else_the_request_carries() {
    let r = router();
    // Beside a field the command knows.
    let reply = call(
        &r,
        doc! { "collMod": "c", "validationLevel": "strict", "frobnicate": 1_i32, "$db": "t" },
    );
    assert_unknown_field(&reply, "frobnicate");
    // Beside an index change, which must not be applied first.
    let reply = call(
        &r,
        doc! { "collMod": "c", "index": { "name": "_id_", "hidden": true }, "frobnicate": 1_i32, "$db": "t" },
    );
    assert_unknown_field(&reply, "frobnicate");
    // Beside a dry run, which is validated only after the field set.
    let reply = call(
        &r,
        doc! { "collMod": "c", "dryRun": true, "frobnicate": 1_i32, "$db": "t" },
    );
    assert_unknown_field(&reply, "frobnicate");
    // On a collection that does not exist: the field set comes first.
    let reply = call(
        &r,
        doc! { "collMod": "nosuch", "frobnicate": 1_i32, "$db": "t" },
    );
    assert_unknown_field(&reply, "frobnicate");
    // Two unknown fields: the first one the request wrote.
    let reply = call(
        &r,
        doc! { "collMod": "c", "zzz": 1_i32, "aaa": 2_i32, "$db": "t" },
    );
    assert_unknown_field(&reply, "zzz");
    let reply = call(
        &r,
        doc! { "collMod": "c", "aaa": 2_i32, "zzz": 1_i32, "$db": "t" },
    );
    assert_unknown_field(&reply, "aaa");
}

#[test]
fn every_field_the_request_type_knows_is_still_accepted() {
    // One request per measured known field, in a shape whose own answer is
    // not an unknown-field refusal: none of these may be 40415 for the field
    // itself.
    let r = router();
    let cases: Vec<(&str, Bson)> = vec![
        ("validator", Bson::Document(doc! { "a": { "$gt": 1 } })),
        ("validationLevel", Bson::String("strict".into())),
        ("validationAction", Bson::String("warn".into())),
        (
            "changeStreamPreAndPostImages",
            Bson::Document(doc! { "enabled": false }),
        ),
        ("comment", Bson::String("probe".into())),
        ("maxTimeMS", Bson::Int32(5_000)),
        ("writeConcern", Bson::Document(doc! { "w": 1 })),
        ("readConcern", Bson::Document(doc! { "level": "local" })),
        ("apiVersion", Bson::String("1".into())),
        ("dryRun", Bson::Boolean(false)),
    ];
    for (field, value) in cases {
        let reply = call(&r, doc! { "collMod": "c", field: value, "$db": "t" });
        assert_ne!(
            reply.get_i32("code"),
            Ok(40415),
            "{field} must stay known: {reply:?}"
        );
    }
    // The index change the command exists for still applies.
    let reply = call(
        &r,
        doc! { "collMod": "c", "index": { "name": "_id_", "hidden": false }, "comment": "x", "$db": "t" },
    );
    assert_eq!(reply.get_f64("ok"), Ok(1.0), "{reply:?}");
}
