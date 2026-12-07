//! The IDL field gate: the fields mongod refuses, per command.
//!
//! mongod closes the field set of most commands. A field its IDL request
//! type does not know is refused with code 40415 (`IDLUnknownField`) and the
//! message `BSON field '<IDLTypeName>.<field>' is an unknown field.`
//!
//! The refusal comes FIRST: before the namespace is resolved, before
//! `maxTimeMS` is checked, before `apiStrict` and before the read concern
//! is validated (probed on mongod 8.3.9 and 9.0.8, 2026-12-07).
//!
//! The table of refused fields is generated from the measured strictness
//! matrix (`scripts/perf-campaign/gen_idl_fields.py`), and
//! `scripts/perf-campaign/check_idl_fields.py` re-derives it and compares it
//! with the committed file.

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

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "a": 1 }])
        .unwrap();
    Router::new(e)
}

/// (command, the field mongod refuses, the message mongod answers with).
///
/// The type name in the message is the one mongod uses: `FindCommandRequest`
/// and `distinctCommandRequest` on 8.3.9, `find` and `distinct` on 9.0,
/// and the command's own name everywhere else.
const CASES: &[(&str, &str, &str)] = &[
    (
        "find",
        "zzUnknownField",
        "BSON field 'find.zzUnknownField' is an unknown field.",
    ),
    (
        "find",
        "cursor",
        "BSON field 'find.cursor' is an unknown field.",
    ),
    (
        "insert",
        "zzUnknownField",
        "BSON field 'insert.zzUnknownField' is an unknown field.",
    ),
    (
        "update",
        "zzUnknownField",
        "BSON field 'update.zzUnknownField' is an unknown field.",
    ),
    (
        "update",
        "hint",
        "BSON field 'update.hint' is an unknown field.",
    ),
    (
        "delete",
        "zzUnknownField",
        "BSON field 'delete.zzUnknownField' is an unknown field.",
    ),
    (
        "aggregate",
        "zzUnknownField",
        "BSON field 'aggregate.zzUnknownField' is an unknown field.",
    ),
    (
        "aggregate",
        "batchSize",
        "BSON field 'aggregate.batchSize' is an unknown field.",
    ),
    (
        "count",
        "zzUnknownField",
        "BSON field 'count.zzUnknownField' is an unknown field.",
    ),
    (
        "distinct",
        "zzUnknownField",
        "BSON field 'distinct.zzUnknownField' is an unknown field.",
    ),
    (
        "getMore",
        "zzUnknownField",
        "BSON field 'getMore.zzUnknownField' is an unknown field.",
    ),
    (
        "listCollections",
        "zzUnknownField",
        "BSON field 'listCollections.zzUnknownField' is an unknown field.",
    ),
    (
        "listIndexes",
        "zzUnknownField",
        "BSON field 'listIndexes.zzUnknownField' is an unknown field.",
    ),
    (
        "listDatabases",
        "zzUnknownField",
        "BSON field 'listDatabases.zzUnknownField' is an unknown field.",
    ),
    (
        "create",
        "zzUnknownField",
        "BSON field 'create.zzUnknownField' is an unknown field.",
    ),
    (
        "drop",
        "zzUnknownField",
        "BSON field 'drop.zzUnknownField' is an unknown field.",
    ),
    (
        "collMod",
        "zzUnknownField",
        "BSON field 'collMod.zzUnknownField' is an unknown field.",
    ),
    (
        "createIndexes",
        "zzUnknownField",
        "BSON field 'createIndexes.zzUnknownField' is an unknown field.",
    ),
    (
        "dropIndexes",
        "zzUnknownField",
        "BSON field 'dropIndexes.zzUnknownField' is an unknown field.",
    ),
    (
        "findAndModify",
        "zzUnknownField",
        "BSON field 'findAndModify.zzUnknownField' is an unknown field.",
    ),
    (
        "buildInfo",
        "zzUnknownField",
        "BSON field 'buildInfo.zzUnknownField' is an unknown field.",
    ),
    (
        "ping",
        "zzUnknownField",
        "BSON field 'ping.zzUnknownField' is an unknown field.",
    ),
    (
        "connectionStatus",
        "zzUnknownField",
        "BSON field 'connectionStatus.zzUnknownField' is an unknown field.",
    ),
    (
        "features",
        "zzUnknownField",
        "BSON field 'features.zzUnknownField' is an unknown field.",
    ),
    (
        "dbCheck",
        "zzUnknownField",
        "BSON field '.zzUnknownField' is an unknown field.",
    ),
    (
        "getDatabaseVersion",
        "zzUnknownField",
        "BSON field 'getDatabaseVersion.zzUnknownField' is an unknown field.",
    ),
];

/// A body that is valid for every command, so the only thing under test is
/// the extra field.
fn body(command: &str) -> Document {
    let mut body = Document::new();
    match command {
        "find" => {
            body.insert("find", "c");
            body.insert("filter", doc! {});
        }
        "insert" => {
            body.insert("insert", "c");
            body.insert(
                "documents",
                bson::Bson::Array(vec![Bson::Document(doc! { "b": 2 })]),
            );
        }
        "update" => {
            body.insert("update", "c");
            body.insert(
                "updates",
                bson::Bson::Array(vec![Bson::Document(
                    doc! { "q": {}, "u": { "$set": { "a": 2 } } },
                )]),
            );
        }
        "delete" => {
            body.insert("delete", "c");
            body.insert(
                "deletes",
                bson::Bson::Array(vec![Bson::Document(doc! { "q": {}, "limit": 1 })]),
            );
        }
        "aggregate" => {
            body.insert("aggregate", "c");
            body.insert("pipeline", bson::Bson::Array(vec![]));
        }
        "count" => {
            body.insert("count", "c");
            body.insert("query", doc! {});
        }
        "distinct" => {
            body.insert("distinct", "c");
            body.insert("key", "a");
        }
        "getMore" => {
            body.insert("getMore", 0_i64);
            body.insert("collection", "c");
        }
        "listIndexes" => {
            body.insert("listIndexes", "c");
        }
        "create" => {
            body.insert("create", "c");
        }
        "drop" => {
            body.insert("drop", "c");
        }
        "collMod" => {
            body.insert("collMod", "c");
        }
        "createIndexes" => {
            body.insert("createIndexes", "c");
            body.insert(
                "indexes",
                bson::Bson::Array(vec![Bson::Document(
                    doc! { "key": { "a": 1 }, "name": "a_1" },
                )]),
            );
        }
        "dropIndexes" => {
            body.insert("dropIndexes", "c");
            body.insert("index", "a_1");
        }
        "findAndModify" => {
            body.insert("findAndModify", "c");
            body.insert("query", doc! {});
            body.insert("update", doc! { "$set": { "a": 2 } });
        }
        "getDatabaseVersion" => {
            body.insert("getDatabaseVersion", "c");
        }
        "listCollections" | "listDatabases" | "buildInfo" | "ping" | "connectionStatus"
        | "features" => {
            body.insert(command, 1_i32);
        }
        "dbCheck" => {
            body.insert("dbCheck", "c");
        }
        other => panic!("no body for {other}"),
    }
    body.insert("$db", "t");
    body
}

#[test]
fn a_field_mongod_refuses_is_refused() {
    let r = router();
    for (command, field, message) in CASES {
        let mut body = body(command);
        body.insert(*field, 1_i32);
        let resp = call(&r, body);
        assert_eq!(
            resp.get("code"),
            Some(&Bson::Int32(40415)),
            "{command} + {field}: {resp:?}"
        );
        assert_eq!(
            resp.get("codeName"),
            Some(&Bson::String("IDLUnknownField".into())),
            "{resp:?}"
        );
        assert_eq!(
            resp.get_str("errmsg"),
            Ok(*message),
            "{command} + {field}: {resp:?}"
        );
    }
}

#[test]
fn the_refusal_comes_before_the_other_complaints() {
    let r = router();
    // A missing namespace is not reported when the field is unknown.
    let resp = call(
        &r,
        doc! { "find": "no_such_collection", "zzUnknownField": 1, "$db": "t" },
    );
    assert_eq!(resp.get("code"), Some(&Bson::Int32(40415)), "{resp:?}");
    // Neither is a malformed maxTimeMS.
    let resp = call(
        &r,
        doc! { "find": "c", "zzUnknownField": 1, "maxTimeMS": "x", "$db": "t" },
    );
    assert_eq!(resp.get("code"), Some(&Bson::Int32(40415)), "{resp:?}");
    // Nor an apiStrict without its apiVersion.
    let resp = call(
        &r,
        doc! { "find": "c", "zzUnknownField": 1, "apiStrict": true, "$db": "t" },
    );
    assert_eq!(resp.get("code"), Some(&Bson::Int32(40415)), "{resp:?}");
    // Nor a malformed read concern.
    let resp = call(
        &r,
        doc! { "find": "c", "zzUnknownField": 1, "readConcern": { "level": 1 }, "$db": "t" },
    );
    assert_eq!(resp.get("code"), Some(&Bson::Int32(40415)), "{resp:?}");
}

#[test]
fn a_command_that_mongod_leaves_open_is_left_open() {
    let r = router();
    // `hello` is not IDL-closed: mongod accepts any field on it.
    let resp = call(&r, doc! { "hello": 1, "zzUnknownField": 1, "$db": "t" });
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    // A field mongod accepts is still accepted.
    let resp = call(
        &r,
        doc! { "find": "c", "filter": {}, "zzAllowed": 1, "$db": "t" },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    // The fields mongod accepts are still accepted.
    let resp = call(
        &r,
        doc! { "find": "c", "filter": {}, "sort": { "a": 1 }, "limit": 2, "$db": "t" },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    // The alias spellings are closed against the same set.
    let resp = call(
        &r,
        doc! { "findandmodify": "c", "zzUnknownField": 1, "$db": "t" },
    );
    assert_eq!(resp.get("code"), Some(&Bson::Int32(40415)), "{resp:?}");
    let resp = call(&r, doc! { "buildinfo": 1, "zzUnknownField": 1, "$db": "t" });
    assert_eq!(resp.get("code"), Some(&Bson::Int32(40415)), "{resp:?}");
}
