//! The command surface an Ansible MongoDB module touches on a standalone
//! server: user/role enumeration, the runtime log level, the FCV refusal and
//! the index-equivalence rules. Every expectation is paired with a live
//! mongod 9.0.9 reply recorded in the KRYP-48 handoff.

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

fn router() -> Router {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents("t", "c", vec![doc! { "_id": 1, "a": 1, "b": 2 }])
        .unwrap();
    Router::new(engine)
}

fn create_index(r: &Router, spec: Document) -> Document {
    call(
        r,
        doc! { "createIndexes": "c", "indexes": [spec], "$db": "t" },
    )
}

fn index_names(r: &Router) -> Vec<String> {
    let reply = call(r, doc! { "listIndexes": "c", "$db": "t" });
    reply
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document())
        .filter_map(|d| d.get_str("name").ok().map(str::to_string))
        .collect()
}

// ── usersInfo / rolesInfo ───────────────────────────────────────────────────

#[test]
fn users_and_roles_info_answer_empty() {
    let r = router();
    for (db, body, field) in [
        ("admin", doc! { "usersInfo": 1, "$db": "admin" }, "users"),
        ("t", doc! { "usersInfo": 1, "$db": "t" }, "users"),
        (
            "admin",
            doc! { "usersInfo": { "user": "picked", "db": "t" }, "$db": "admin" },
            "users",
        ),
        ("admin", doc! { "rolesInfo": 1, "$db": "admin" }, "roles"),
        (
            "admin",
            doc! { "rolesInfo": 1, "showBuiltinRoles": true, "$db": "admin" },
            "roles",
        ),
    ] {
        let reply = call(&r, body.clone());
        assert_eq!(reply.get_f64("ok").unwrap_or(0.0), 1.0, "{db}: {reply:?}");
        let array = reply
            .get_array(field)
            .unwrap_or_else(|_| panic!("{db}: {reply:?}"));
        assert!(array.is_empty(), "{db}: {reply:?}");
    }

    let commands = call(&r, doc! { "listCommands": 1, "$db": "admin" });
    let commands = commands
        .get_document("commands")
        .expect("commands document");
    for name in ["usersInfo", "rolesInfo"] {
        assert!(
            commands.contains_key(name),
            "listCommands is missing {name}"
        );
    }
}

// ── setParameter: logLevel ─────────────────────────────────────────────────

#[test]
fn log_level_round_trips_and_validates() {
    let r = router();

    let before = call(
        &r,
        doc! { "getParameter": 1, "logLevel": 1, "$db": "admin" },
    );
    assert_eq!(before.get_i32("logLevel").ok(), Some(0), "{before:?}");

    let first = call(
        &r,
        doc! { "setParameter": 1, "logLevel": 2, "$db": "admin" },
    );
    assert_eq!(first.get_i32("was").ok(), Some(0), "{first:?}");
    let after = call(
        &r,
        doc! { "getParameter": 1, "logLevel": 1, "$db": "admin" },
    );
    assert_eq!(after.get_i32("logLevel").ok(), Some(2), "{after:?}");

    let again = call(
        &r,
        doc! { "setParameter": 1, "logLevel": 2, "$db": "admin" },
    );
    assert_eq!(again.get_i32("was").ok(), Some(2), "{again:?}");

    // mongod truncates doubles, accepts booleans, clamps above 5, refuses
    // strings, nulls and negative integers.
    for (value, expected) in [
        (Bson::Double(2.9), 2),
        (Bson::Boolean(true), 1),
        (Bson::Int32(100), 5),
        (Bson::Double(-0.5), 0),
    ] {
        let reply = call(
            &r,
            doc! { "setParameter": 1, "logLevel": value.clone(), "$db": "admin" },
        );
        assert_eq!(
            reply.get_f64("ok").unwrap_or(0.0),
            1.0,
            "{value:?}: {reply:?}"
        );
        let got = call(
            &r,
            doc! { "getParameter": 1, "logLevel": 1, "$db": "admin" },
        );
        assert_eq!(
            got.get_i32("logLevel").ok(),
            Some(expected),
            "{value:?}: {got:?}"
        );
    }
    for value in [Bson::String("2".into()), Bson::Null, Bson::Int32(-1)] {
        let reply = call(
            &r,
            doc! { "setParameter": 1, "logLevel": value.clone(), "$db": "admin" },
        );
        assert_eq!(code(&reply), 2, "{value:?}: {reply:?}");
    }

    let verbosity = call(
        &r,
        doc! { "getParameter": 1, "logComponentVerbosity": 1, "$db": "admin" },
    );
    assert_eq!(
        verbosity
            .get_document("logComponentVerbosity")
            .unwrap()
            .get_i32("verbosity")
            .ok(),
        Some(0),
        "{verbosity:?}"
    );
}

#[test]
fn log_level_is_per_engine() {
    let a = router();
    let b = router();
    let _ = call(
        &a,
        doc! { "setParameter": 1, "logLevel": 3, "$db": "admin" },
    );
    let got = call(
        &b,
        doc! { "getParameter": 1, "logLevel": 1, "$db": "admin" },
    );
    assert_eq!(got.get_i32("logLevel").ok(), Some(0), "{got:?}");
}

// ── setParameter: featureCompatibilityVersion ──────────────────────────────

#[test]
fn feature_compatibility_version_is_not_runtime_settable() {
    let r = router();
    let reply = call(
        &r,
        doc! { "setParameter": 1, "featureCompatibilityVersion": "8.3", "$db": "admin" },
    );
    assert_eq!(code(&reply), 20, "{reply:?}");
    assert_eq!(
        reply.get_str("codeName").ok(),
        Some("IllegalOperation"),
        "{reply:?}"
    );
    let get = call(
        &r,
        doc! { "getParameter": 1, "featureCompatibilityVersion": 1, "$db": "admin" },
    );
    assert!(get.contains_key("featureCompatibilityVersion"), "{get:?}");
}

// ── createIndexes: equivalence ─────────────────────────────────────────────

#[test]
fn same_key_indexes_with_different_selection_options_coexist() {
    let cases = [
        (
            doc! { "key": { "a": 1 }, "name": "a_partial", "partialFilterExpression": { "a": { "$gt": 1 } } },
            doc! { "key": { "a": 1 }, "name": "a_ttl", "expireAfterSeconds": 3600_i64 },
        ),
        (
            doc! { "key": { "a": 1 }, "name": "a_unique", "unique": true },
            doc! { "key": { "a": 1 }, "name": "a_plain" },
        ),
        (
            doc! { "key": { "a": 1 }, "name": "a_sparse", "sparse": true },
            doc! { "key": { "a": 1 }, "name": "a_not_sparse" },
        ),
    ];
    for (first, second) in cases {
        let r = router();
        let one = create_index(&r, first.clone());
        assert_eq!(one.get_f64("ok").unwrap_or(0.0), 1.0, "{first:?}: {one:?}");
        let two = create_index(&r, second.clone());
        assert_eq!(
            two.get_f64("ok").unwrap_or(0.0),
            1.0,
            "{first:?} then {second:?}: {two:?}"
        );
        let names = index_names(&r);
        assert!(names.len() >= 3, "{first:?} then {second:?}: {names:?}");
    }

    // Collation is a selection option too.
    let r = router();
    assert_eq!(
        create_index(
            &r,
            doc! { "key": { "s": 1 }, "name": "s_en", "collation": { "locale": "en" } }
        )
        .get_f64("ok")
        .unwrap_or(0.0),
        1.0
    );
    assert_eq!(
        create_index(
            &r,
            doc! { "key": { "s": 1 }, "name": "s_fr", "collation": { "locale": "fr" } }
        )
        .get_f64("ok")
        .unwrap_or(0.0),
        1.0
    );
}

#[test]
fn hidden_option_is_stored_and_echoed() {
    let r = router();
    let reply = create_index(
        &r,
        doc! { "key": { "h": 1 }, "name": "h_hidden", "hidden": true },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let list = call(&r, doc! { "listIndexes": "c", "$db": "t" });
    let entry = list
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document())
        .find(|d| d.get_str("name").ok() == Some("h_hidden"))
        .cloned()
        .expect("hidden index is listed");
    assert_eq!(entry.get_bool("hidden").ok(), Some(true), "{entry:?}");

    // A non-boolean hidden is a type error, as on the reference.
    let reply = create_index(
        &r,
        doc! { "key": { "h": 1 }, "name": "h_bad", "hidden": 1_i32 },
    );
    assert_eq!(code(&reply), 14, "{reply:?}");
    assert_eq!(
        reply.get_str("codeName").ok(),
        Some("TypeMismatch"),
        "{reply:?}"
    );
}

#[test]
fn same_name_option_conflicts_use_mongod_codes() {
    let r = router();
    assert_eq!(
        create_index(&r, doc! { "key": { "a": 1 }, "name": "x" }).get("ok"),
        Some(&Bson::Double(1.0))
    );
    // Identical spec: idempotent.
    assert_eq!(
        create_index(&r, doc! { "key": { "a": 1 }, "name": "x" }).get("ok"),
        Some(&Bson::Double(1.0))
    );
    // Presentation options differ: 85, not 86.
    for spec in [
        doc! { "key": { "a": 1 }, "name": "x", "expireAfterSeconds": 7_i64 },
        doc! { "key": { "a": 1 }, "name": "x", "hidden": true },
    ] {
        let reply = create_index(&r, spec.clone());
        assert_eq!(code(&reply), 85, "{spec:?}: {reply:?}");
    }
    // Key differs: 86.
    let reply = create_index(&r, doc! { "key": { "b": 1 }, "name": "x" });
    assert_eq!(code(&reply), 86, "{reply:?}");
}
