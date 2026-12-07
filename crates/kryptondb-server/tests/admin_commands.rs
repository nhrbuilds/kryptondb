//! The Phase F admin commands: collMod, renameCollection, compact, validate
//! and reIndex, mongod's reply shapes, verified against a live mongod
//! (probe11) where noted.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_with(engine: Arc<Engine>) -> Router {
    Router::new(engine)
}

fn seed() -> Router {
    let e = Arc::new(Engine::new());
    let router = router_with(e.clone());
    router.handle(op(doc! {
        "insert": "c",
        "documents": [{ "_id": 1, "v": 1 }, { "_id": 2, "v": 2 }],
        "$db": "t",
    }));
    router.handle(op(doc! {
        "createIndexes": "c",
        "indexes": [{ "key": { "v": 1 },  "name": "v_1" }],
        "$db": "t",
    }));
    router
}

// ---------------------------------------------------------------- collMod ----

/// collMod installs a validator that subsequent writes honor (mongod: the
/// insert of an invalid document fails with code 121).
#[test]
fn coll_mod_validator_takes_effect() {
    let router = seed();
    let reply = router
        .handle(op(doc! {
            "collMod": "c",
            "validator": { "v": { "$type": "int" } },
            "validationLevel": "strict",
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");

    let bad = router
        .handle(op(doc! {
            "insert": "c",
            "documents": [{ "_id": 3, "v": "not an int" }],
            "$db": "t",
        }))
        .body;
    let errs = bad.get_array("writeErrors").map(|a| a.len()).unwrap_or(0);
    assert_eq!(errs, 1, "the invalid document is rejected: {bad:?}");
    let err = bad.get_array("writeErrors").unwrap()[0]
        .as_document()
        .unwrap();
    assert_eq!(err.get("code"), Some(&Bson::Int32(121)));

    // Removing the validator ({validator: {}}) reopens writes.
    let reply = router
        .handle(op(doc! { "collMod": "c", "validator": {}, "$db": "t" }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let ok = router
        .handle(op(doc! {
            "insert": "c",
            "documents": [{ "_id": 4, "v": "anything" }],
            "$db": "t",
        }))
        .body;
    assert_eq!(ok.get("n"), Some(&Bson::Int32(1)), "{ok:?}");
}

/// collMod's bad enumeration values are mongod's BadValue text.
#[test]
fn coll_mod_rejects_bad_enumerations() {
    let router = seed();
    let reply = router
        .handle(op(
            doc! { "collMod": "c", "validationLevel": "bogus", "$db": "t" },
        ))
        .body;
    let (code, msg) = (
        reply.get("code").and_then(|v| v.as_i32()),
        reply.get_str("errmsg").unwrap_or_default(),
    );
    assert_eq!(code, Some(2), "{reply:?}");
    assert_eq!(
        msg,
        "Enumeration value 'bogus' for field 'collMod.validationLevel' is not a valid value."
    );
}

/// collMod on a missing namespace is mongod's code 26.
#[test]
fn coll_mod_missing_namespace() {
    let router = seed();
    let reply = router
        .handle(op(doc! { "collMod": "nope", "validator": {}, "$db": "t" }))
        .body;
    assert_eq!(reply.get("code").and_then(|v| v.as_i32()), Some(26));
}

/// collMod changes an existing index's TTL and reports old and new, like
/// mongod's `{expireAfterSeconds_old, expireAfterSeconds_new}` reply.
#[test]
fn coll_mod_changes_a_ttl() {
    let router = seed();
    router.handle(op(doc! {
        "insert": "ttl",
        "documents": [{ "_id": 1, "t": { "$date": "2020-01-01" } }],
        "$db": "t",
    }));
    router.handle(op(doc! {
        "createIndexes": "ttl",
        "indexes": [{ "key": { "t": 1 }, "expireAfterSeconds": 100, "name": "t_1" }],
        "$db": "t",
    }));
    let reply = router
        .handle(op(doc! {
            "collMod": "ttl",
            "index": { "keyPattern": { "t": 1 }, "expireAfterSeconds": 50 },
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    assert_eq!(reply.get("expireAfterSeconds_old"), Some(&Bson::Int64(100)));
    assert_eq!(reply.get("expireAfterSeconds_new"), Some(&Bson::Int64(50)));
}

/// collMod toggles pre/post-image recording; listCollections echoes it.
#[test]
fn coll_mod_toggles_images() {
    let router = seed();
    let reply = router
        .handle(op(doc! {
            "collMod": "c",
            "changeStreamPreAndPostImages": { "enabled": true },
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let reply = router
        .handle(op(
            doc! { "listCollections": 1, "filter": { "name": "c" }, "$db": "t" },
        ))
        .body;
    let info = reply
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()[0]
        .as_document()
        .unwrap();
    assert_eq!(
        info.get_document("options")
            .unwrap()
            .get_document("changeStreamPreAndPostImages")
            .unwrap()
            .get("enabled"),
        Some(&Bson::Boolean(true))
    );
}

// --------------------------------------------------------- renameCollection --

/// renameCollection moves the collection and its contents.
#[test]
fn rename_collection_moves_documents() {
    let router = seed();
    let reply = router
        .handle(op(doc! {
            "renameCollection": "t.c", "to": "t.d", "$db": "admin",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let found = router
        .handle(op(doc! { "find": "d", "filter": {}, "$db": "t" }))
        .body;
    let docs = found
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .len();
    assert_eq!(docs, 2, "the documents moved with the collection");
    // The source is gone (a find on a missing namespace is an empty batch,
    // like mongod's, not an error).
    let reply = router
        .handle(op(doc! { "find": "c", "filter": {}, "$db": "t" }))
        .body;
    let docs = reply
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .len();
    assert_eq!(docs, 0, "the source no longer has documents: {reply:?}");
}

/// mongod runs the rename against the ADMIN database only, and its refusal
/// comes first (probed on mongod 8.3.9 and mongod 9.0.8, 2026-12-08): the
/// code 13, Unauthorized, "renameCollection may only be run against the
/// admin database.".
#[test]
fn rename_collection_may_only_run_against_admin() {
    let router = seed();
    let reply = router
        .handle(op(doc! {
            "renameCollection": "t.c", "to": "t.d", "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(0.0)), "{reply:?}");
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(13),
        "{reply:?}"
    );
    assert_eq!(reply.get_str("codeName"), Ok("Unauthorized"), "{reply:?}");
    assert_eq!(
        reply.get_str("errmsg"),
        Ok("renameCollection may only be run against the admin database."),
        "{reply:?}"
    );
    // The source is untouched: the refusal comes before the rename.
    let found = router
        .handle(op(doc! { "find": "c", "filter": {}, "$db": "t" }))
        .body;
    let docs = found
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .len();
    assert_eq!(docs, 2, "the source keeps its documents");
}

/// mongod's target-exists message names no namespace (probed 9.0.8:
/// "target namespace exists").
#[test]
fn rename_collection_target_exists_message_names_no_namespace() {
    let router = seed();
    router.handle(op(doc! {
        "insert": "z", "documents": [{ "_id": 9 }], "$db": "t",
    }));
    let reply = router
        .handle(op(doc! {
            "renameCollection": "t.c", "to": "t.z", "$db": "admin",
        }))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(48),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("codeName"),
        Ok("NamespaceExists"),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg"),
        Ok("target namespace exists"),
        "{reply:?}"
    );
}

/// A missing source is mongod's `Source collection <ns> does not exist`
/// (code 26); an existing target without dropTarget is code 48.
#[test]
fn rename_collection_errors() {
    let router = seed();
    let reply = router
        .handle(op(doc! {
            "renameCollection": "t.nope", "to": "t.z", "$db": "admin",
        }))
        .body;
    assert_eq!(reply.get("code").and_then(|v| v.as_i32()), Some(26));
    assert_eq!(
        reply.get_str("errmsg").unwrap_or_default(),
        "Source collection t.nope does not exist"
    );

    router.handle(op(doc! {
        "insert": "z", "documents": [{ "_id": 9 }], "$db": "t",
    }));
    let reply = router
        .handle(op(doc! {
            "renameCollection": "t.c", "to": "t.z", "$db": "admin",
        }))
        .body;
    assert_eq!(reply.get("code").and_then(|v| v.as_i32()), Some(48));

    // With dropTarget the target is replaced.
    let reply = router
        .handle(op(doc! {
            "renameCollection": "t.c", "to": "t.z", "dropTarget": true, "$db": "admin",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let found = router
        .handle(op(doc! { "find": "z", "filter": {}, "$db": "t" }))
        .body;
    let docs = found
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .len();
    assert_eq!(docs, 2, "the dropped target's documents are gone");
}

// ------------------------------------------------- compact / validate / reIndex --

/// compact is an honest no-op in mongod's standalone reply shape.
#[test]
fn compact_is_a_no_op() {
    let router = seed();
    let reply = router.handle(op(doc! { "compact": "c", "$db": "t" })).body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    assert_eq!(reply.get("bytesFreed"), Some(&Bson::Int64(0)));
}

/// validate walks the collection and reports mongod's field set.
#[test]
fn validate_reports_the_collection_state() {
    let router = seed();
    let reply = router.handle(op(doc! { "validate": "c", "$db": "t" })).body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    assert_eq!(reply.get("valid"), Some(&Bson::Boolean(true)));
    assert_eq!(reply.get("nrecords"), Some(&Bson::Int64(2)));
    assert_eq!(reply.get("nIndexes"), Some(&Bson::Int64(2)));
    let keys = reply.get_document("keysPerIndex").unwrap();
    assert_eq!(keys.get("_id_"), Some(&Bson::Int64(2)));
    assert_eq!(keys.get("v_1"), Some(&Bson::Int64(2)));
    assert_eq!(
        reply.get_array("errors").unwrap().len(),
        0,
        "no errors on a healthy collection"
    );
}

/// A validator violation surfaces in validate's errors (the collection is
/// reported invalid, never silently "valid").
#[test]
fn validate_reports_violations() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": 1 }])
        .unwrap();
    let router = router_with(e.clone());
    // Install a validator the existing row violates, with validationLevel
    // off so the write itself is accepted (mongod's "backdoor" setup).
    router.handle(op(doc! {
        "collMod": "c",
        "validator": { "v": { "$type": "string" } },
        "validationLevel": "off",
        "$db": "t",
    }));
    let reply = router.handle(op(doc! { "validate": "c", "$db": "t" })).body;
    assert_eq!(reply.get("valid"), Some(&Bson::Boolean(false)), "{reply:?}");
    assert_eq!(reply.get("nInvalidDocuments"), Some(&Bson::Int64(1)));
}

/// validate on a missing namespace is mongod's code 26 message.
#[test]
fn validate_missing_namespace() {
    let router = seed();
    let reply = router
        .handle(op(doc! { "validate": "nope", "$db": "t" }))
        .body;
    assert_eq!(reply.get("code").and_then(|v| v.as_i32()), Some(26));
    assert_eq!(
        reply.get_str("errmsg").unwrap_or_default(),
        "Collection 't.nope' does not exist to validate."
    );
}

/// reIndex rebuilds the indexes: queries keep using them afterwards, and the
/// reply carries mongod's counters.
#[test]
fn re_index_rebuilds_and_keeps_queries_working() {
    let router = seed();
    let reply = router.handle(op(doc! { "reIndex": "c", "$db": "t" })).body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    assert_eq!(reply.get("nIndexesWas"), Some(&Bson::Int64(2)));
    assert_eq!(reply.get("nIndexes"), Some(&Bson::Int64(2)));

    // A query that rides the rebuilt index still returns both documents.
    let reply = router
        .handle(op(
            doc! { "find": "c", "filter": { "v": { "$gte": 1 } }, "$db": "t" },
        ))
        .body;
    let docs = reply
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .len();
    assert_eq!(docs, 2);

    // listIndexes still lists both indexes after the rebuild.
    let reply = router
        .handle(op(doc! { "listIndexes": "c", "$db": "t" }))
        .body;
    let idxs = reply
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .len();
    assert_eq!(idxs, 2);
}

// ------------------------------------------------ the missing commands ----
//
// mongod has four commands KryptonDB did not: `features`, `dbCheck`,
// `getDatabaseVersion` and `configureQueryAnalyzer`. Every answer below
// was measured against mongod 8.3.9 and mongod 9.0.8 (probed on
// 127.0.0.1:27099 and 127.0.0.1:27100).

#[test]
fn features_answers_the_servers_own_capabilities() {
    let router = seed();
    let reply = router.handle(op(doc! { "features": 1, "$db": "admin" }));
    assert_eq!(reply.body.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    assert_eq!(
        reply.body.get_document("js").unwrap().get_bool("utf8"),
        Ok(true),
        "{reply:?}"
    );
    // The oidMachine is a random seed the server keeps: the same number
    // every call, like mongod's.
    let first = reply.body.get_i64("oidMachine").ok();
    let again = router.handle(op(doc! { "features": 1, "$db": "admin" }));
    assert_eq!(again.body.get_i64("oidMachine").ok(), first, "{again:?}");
    assert!(first.unwrap_or(0) > 0, "{reply:?}");
}

#[test]
fn db_check_answers_ok_and_validates_the_collection() {
    let router = seed();
    let reply = router.handle(op(doc! { "dbCheck": "c", "$db": "t" }));
    assert_eq!(reply.body.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    // A collection that is not there is the namespace error.
    let reply = router.handle(op(doc! { "dbCheck": "nope", "$db": "t" }));
    assert_eq!(reply.body.get("ok"), Some(&Bson::Double(0.0)), "{reply:?}");
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(26)), "{reply:?}");
}

#[test]
fn get_database_version_refuses_the_way_mongod_refuses_it() {
    let router = seed();
    // A standalone refuses it: the command only runs on a shard server.
    let reply = router.handle(op(doc! {
        "getDatabaseVersion": "t", "$db": "admin"
    }));
    assert_eq!(reply.body.get("ok"), Some(&Bson::Double(0.0)), "{reply:?}");
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(20)), "{reply:?}");
    assert_eq!(
        reply.body.get_str("errmsg").ok(),
        Some("getDatabaseVersion can only be run on shard servers")
    );
    // The argument must be a string.
    let reply = router.handle(op(doc! { "getDatabaseVersion": 1, "$db": "admin" }));
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(14)), "{reply:?}");
    let reply = router.handle(op(doc! { "getDatabaseVersion": 1, "$db": "admin" }));
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(14)), "{reply:?}");
}

#[test]
fn configure_query_analyzer_follows_mongods_rules() {
    let router = seed();
    // The mode is required, and it is checked before the command's own
    // argument.
    let reply = router.handle(op(doc! {
        "configureQueryAnalyzer": "t.c", "$db": "admin"
    }));
    assert_eq!(
        reply.body.get("code"),
        Some(&Bson::Int32(40414)),
        "{reply:?}"
    );
    // The command's own argument is the namespace, and it must be a
    // string.
    let reply = router.handle(op(doc! {
        "configureQueryAnalyzer": 1, "mode": "off", "$db": "admin"
    }));
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(14)), "{reply:?}");
    // The mode's own values are 'off' and 'full'.
    let reply = router.handle(op(doc! {
        "configureQueryAnalyzer": "t.c", "mode": "on", "$db": "admin"
    }));
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(2)), "{reply:?}");
    // The namespace must be a collection's.
    let reply = router.handle(op(doc! {
        "configureQueryAnalyzer": "t", "mode": "off", "$db": "admin"
    }));
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(73)), "{reply:?}");
    let reply = router.handle(op(doc! {
        "configureQueryAnalyzer": "t.nope", "mode": "off", "$db": "admin"
    }));
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(26)), "{reply:?}");
    // 'full' needs a samplesPerSecond.
    let reply = router.handle(op(doc! {
        "configureQueryAnalyzer": "t.c", "mode": "full", "$db": "admin"
    }));
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(72)), "{reply:?}");
    // And 'off' is accepted.
    let reply = router.handle(op(doc! {
        "configureQueryAnalyzer": "t.c", "mode": "off", "$db": "admin"
    }));
    assert_eq!(reply.body.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
}

/// The query-settings commands parse the shape hash the way mongod does
/// (probed 8.3.9 and 9.0.8): a length that is not 32 bytes is the code
/// 16, a hash that is not hex is the code 2, and the commands
/// themselves refuse a standalone with the code 20.
#[test]
fn query_settings_follow_mongods_hash_rules() {
    let router = seed();
    let hash64 = "a".repeat(64);
    // A hash that is not 32 bytes.
    let reply = router.handle(op(doc! {
        "setQuerySettings": "aabbccdd",
        "settings": { "maxTimeMS": 1000 },
        "$db": "admin",
    }));
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(16)), "{reply:?}");
    assert_eq!(
        reply.body.get_str("errmsg").ok(),
        Some("Unsupported SHA256Block hash length: 4")
    );
    // The right length, but not hex.
    let reply = router.handle(op(doc! {
        "setQuerySettings": "z".repeat(64),
        "settings": { "maxTimeMS": 1000 },
        "$db": "admin",
    }));
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(2)), "{reply:?}");
    // The settings are required.
    let reply = router.handle(op(doc! {
        "setQuerySettings": hash64.clone(),
        "$db": "admin",
    }));
    assert_eq!(
        reply.body.get("code"),
        Some(&Bson::Int32(40414)),
        "{reply:?}"
    );
    // And the command refuses a standalone.
    let reply = router.handle(op(doc! {
        "setQuerySettings": hash64.clone(),
        "settings": { "maxTimeMS": 1000 },
        "$db": "admin",
    }));
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(20)), "{reply:?}");
    assert_eq!(
        reply.body.get_str("errmsg").ok(),
        Some("setQuerySettings can only run on replica sets or sharded clusters")
    );
    // removeQuerySettings: the same hash rules, and the type error.
    let reply = router.handle(op(doc! {
        "removeQuerySettings": "aabbccdd",
        "$db": "admin",
    }));
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(16)), "{reply:?}");
    let reply = router.handle(op(doc! { "removeQuerySettings": 1, "$db": "admin" }));
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(14)), "{reply:?}");
    let reply = router.handle(op(doc! {
        "removeQuerySettings": hash64,
        "$db": "admin",
    }));
    assert_eq!(reply.body.get("code"), Some(&Bson::Int32(20)), "{reply:?}");
}
