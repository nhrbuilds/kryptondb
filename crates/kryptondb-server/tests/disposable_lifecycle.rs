//! §6.5: the disposable-lifecycle guarantees.
//!
//! - a SEALED template cannot be corrupted by an agent (every write path
//!   refuses it, and the refusal is a MongoDB-shaped error);
//! - a branch is released shortly after its last session ends (the grace),
//!   but a branch another live session still holds is not;
//! - a PINNED branch survives both.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;
use std::time::Duration;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn seed_template() -> (Arc<Engine>, Router) {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1, "name": "a" }])
        .unwrap();
    // An index the template carries, so `dropIndexes` has something to
    // drop: the refusal must come from the sealed gate, not from the
    // argument check.
    engine
        .create_index_with_raw_spec(
            "app",
            "users",
            &doc! { "name": 1_i32 },
            Some("name_1".to_string()),
            None,
            None,
            false,
            false,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let router = Router::new(engine.clone());
    (engine, router)
}

/// The error code a sealed database answers a write with.
const SEALED_CODE: i32 = 13;

/// The error code of a refusal, wherever it is reported.
///
/// A namespace-level write refusal reaches the client in one of three
/// shapes: a command-level error (`ok: 0` with a `code`), a per-document
/// `writeError` inside a successful command — mongod's shape for a write
/// the namespace refuses (a view write is the same shape) — or, for
/// `bulkWrite`, a failed op inside the reply's cursor batch. All are
/// refusals; the test accepts any of them.
fn error_code(body: &Document) -> Option<i32> {
    if let Ok(code) = body.get_i32("code") {
        return Some(code);
    }
    if let Ok(errors) = body.get_array("writeErrors") {
        if let Some(first) = errors.first().and_then(|e| e.as_document()) {
            return first.get_i32("code").ok();
        }
    }
    // bulkWrite reports a failed op inside the cursor's batch.
    if let Ok(cursor) = body.get_document("cursor") {
        for key in ["firstBatch", "batch"] {
            if let Ok(ops) = cursor.get_array(key) {
                if let Some(first) = ops.first().and_then(|e| e.as_document()) {
                    if let Ok(code) = first.get_i32("code") {
                        return Some(code);
                    }
                }
            }
        }
    }
    None
}

#[test]
fn a_sealed_template_refuses_every_write_path() {
    let (engine, router) = seed_template();
    assert!(engine.seal_database("app").unwrap());

    // The insert path.
    let resp = router.handle(op(
        doc! { "insert": "users", "documents": [{ "_id": 2 }], "$db": "app" },
    ));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "insert: {:?}",
        resp.body
    );

    // The update path. The wire shape is `updates: [{ q, u }]`.
    let resp = router.handle(op(doc! {
        "update": "users",
        "updates": [{ "q": { "_id": 1 }, "u": { "$set": { "name": "b" } } }],
        "$db": "app",
    }));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "update: {:?}",
        resp.body
    );

    // The delete path. The wire shape is `deletes: [{ q, limit }]`.
    let resp = router.handle(op(doc! {
        "delete": "users",
        "deletes": [{ "q": { "_id": 1 }, "limit": 0 }],
        "$db": "app",
    }));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "delete: {:?}",
        resp.body
    );

    // The catalog paths: creating a collection, an index, dropping one.
    let resp = router.handle(op(doc! { "create": "other", "$db": "app" }));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "create: {:?}",
        resp.body
    );

    let resp = router.handle(op(doc! { "createIndexes": "users", "indexes": [{ "key": { "name": 1 }, "name": "name_1" }], "$db": "app" }));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "createIndexes: {:?}",
        resp.body
    );

    let resp = router.handle(op(doc! { "drop": "users", "$db": "app" }));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "drop: {:?}",
        resp.body
    );

    let resp = router.handle(op(doc! { "dropDatabase": 1_i32, "$db": "app" }));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "dropDatabase: {:?}",
        resp.body
    );

    // Nothing changed.
    assert_eq!(engine.count_documents("app", "users"), Some(1));
    assert!(
        engine.get_handle("app").is_some(),
        "the template still exists"
    );
}

#[test]
fn a_sealed_template_still_serves_reads_and_forks() {
    let (engine, router) = seed_template();
    assert!(engine.seal_database("app").unwrap());

    // A read is allowed.
    let resp = router.handle(op(doc! { "find": "users", "$db": "app" }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "{:?}", resp.body);
    let batch = match resp.body.get_document("cursor").unwrap().get("firstBatch") {
        Some(Bson::Array(a)) => a.clone(),
        _ => vec![],
    };
    assert_eq!(batch.len(), 1);

    // A fork is allowed: that is how a branch gets the base.
    let resp = router.handle(op(
        doc! { "forkDatabase": "app", "as": "app__tok1", "$db": "admin" },
    ));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "{:?}", resp.body);
    assert_eq!(engine.count_documents("app__tok1", "users"), Some(1));

    // And the branch is writable, even though its base is sealed.
    let resp = router.handle(op(
        doc! { "insert": "users", "documents": [{ "_id": 9 }], "$db": "app__tok1" },
    ));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "{:?}", resp.body);
    assert_eq!(engine.count_documents("app__tok1", "users"), Some(2));
}

#[test]
fn unsealing_a_template_lets_writes_through_again() {
    let (engine, router) = seed_template();
    assert!(engine.seal_database("app").unwrap());
    let resp = router.handle(op(
        doc! { "insert": "users", "documents": [{ "_id": 2 }], "$db": "app" },
    ));
    assert_eq!(error_code(&resp.body), Some(SEALED_CODE));

    assert!(engine.unseal_database("app").unwrap());
    let resp = router.handle(op(
        doc! { "insert": "users", "documents": [{ "_id": 2 }], "$db": "app" },
    ));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "{:?}", resp.body);
    assert_eq!(engine.count_documents("app", "users"), Some(2));
}

#[test]
fn a_sealed_database_refuses_a_write_inside_a_transaction() {
    let (engine, router) = seed_template();
    assert!(engine.seal_database("app").unwrap());
    // A transaction's private engine inherits the sealed set, so a write
    // inside a transaction meets the same gate — otherwise a transaction
    // could mutate a sealed template and merge the result into the live
    // engine.
    let lsid = doc! { "id": Bson::Binary(bson::Binary { subtype: bson::spec::BinarySubtype::Generic, bytes: vec![7_u8; 16] }) };
    let resp = router.handle(op(doc! {
        "insert": "users",
        "documents": [{ "_id": 5 }],
        "lsid": lsid,
        "txnNumber": 1_i64,
        "autocommit": false,
        "startTransaction": true,
        "$db": "app",
    }));
    let code = resp.body.get_i32("code").ok();
    assert!(
        code == Some(SEALED_CODE) || resp.body.get_f64("ok").unwrap_or(0.0) == 0.0,
        "the write inside a transaction must be refused: {:?}",
        resp.body
    );
}

#[test]
fn a_branch_is_released_after_its_session_ends() {
    let (engine, router) = seed_template();
    // Mint a branch (it carries a TTL) and use it from a session.
    let resp = router.handle(op(doc! { "find": "users", "$db": "app__tok2" }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    // A session that touched the branch and then ends releases it.
    engine.note_session_db("sess-1", "app__tok2");
    let released = engine.take_session_dbs("sess-1");
    assert_eq!(released, vec!["app__tok2".to_string()]);
    engine
        .schedule_grace("app__tok2", Duration::from_secs(60))
        .unwrap();
    // The deadline is pending, not yet expired.
    assert!(engine.grace_expired().is_empty());
}

#[test]
fn a_branch_held_by_another_live_session_is_not_released() {
    let (engine, _router) = seed_template();
    engine.note_session_db("sess-a", "app__tok3");
    engine.note_session_db("sess-b", "app__tok3");
    // The first session ends: the branch is still held by the second.
    assert!(engine.take_session_dbs("sess-a").is_empty());
    // The second ends: now it is released.
    assert_eq!(
        engine.take_session_dbs("sess-b"),
        vec!["app__tok3".to_string()]
    );
}

#[test]
fn an_ordinary_database_is_never_given_a_grace() {
    let (engine, _router) = seed_template();
    // `app` is a plain database: no TTL, so no grace, and it is never
    // discarded when a session ends.
    engine
        .schedule_grace("app", Duration::from_millis(1))
        .unwrap();
    assert!(engine.grace_expired().is_empty());
    assert!(engine.get_handle("app").is_some());
}

#[test]
fn a_pinned_branch_survives_a_session_end() {
    let (engine, _router) = seed_template();
    // Mint a branch with a TTL.
    engine
        .fork_database_with_ttl("app", "app__tok4", Some(Duration::from_secs(3600)))
        .unwrap();
    assert!(engine.pin_database("app__tok4").unwrap());

    engine.note_session_db("sess-p", "app__tok4");
    engine.take_session_dbs("sess-p");
    engine
        .schedule_grace("app__tok4", Duration::from_millis(1))
        .unwrap();
    // A pinned branch is never given a grace.
    assert!(engine.grace_expired().is_empty());
    assert!(engine.get_handle("app__tok4").is_some());
}

/// The scoped cleanup: ending one branch's sessions must not touch
/// another agent's.
///
/// This is the whole point of `endSessionsForDatabase` rather than
/// `killAllSessions`: cleaning up a dead agent's branch must not reach
/// into a sibling agent's sessions, which is the opposite of what
/// isolation means.
#[test]
fn ending_one_branchs_sessions_leaves_another_branchs_alone() {
    let (engine, router) = seed_template();
    // Two agents, two branches, two sessions.
    engine
        .fork_database_with_ttl("app", "app__one", None)
        .unwrap();
    engine
        .fork_database_with_ttl("app", "app__two", None)
        .unwrap();
    engine.note_session_db("sess-one", "app__one");
    engine.note_session_db("sess-two", "app__two");
    engine.register_session("sess-one").unwrap();
    engine.register_session("sess-two").unwrap();

    // The engine knows which sessions hold which database.
    assert_eq!(
        engine.sessions_for_database("app__one"),
        vec!["sess-one".to_string()]
    );
    assert_eq!(
        engine.sessions_for_database("app__two"),
        vec!["sess-two".to_string()]
    );

    // Ending the sessions of ONE branch, through the server command.
    let resp = router.handle(op(
        doc! { "endSessionsForDatabase": "app__one", "$db": "admin" },
    ));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "{:?}", resp.body);
    assert_eq!(resp.body.get_i32("endedSessions").unwrap(), 1);

    // The other agent's session is untouched, and its branch still
    // answers.
    assert!(!engine.has_session("sess-one"));
    assert!(
        engine.has_session("sess-two"),
        "the sibling session survives"
    );
    let resp = router.handle(op(doc! { "find": "users", "$db": "app__two" }));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "{:?}", resp.body);
}

/// The write paths the first test does not reach.
///
/// Each of these is a way to change a database that a plain `insert`
/// does not: the catalog paths, the multi-op path, the aggregation output
/// stages, and the two "write a new collection" commands. A sealed
/// template must refuse all of them, and — more importantly — must still
/// hold its contents afterwards.
#[test]
fn a_sealed_template_refuses_the_remaining_write_paths() {
    let (engine, router) = seed_template();
    assert!(engine.seal_database("app").unwrap());

    // bulkWrite: an admin-db command whose ops name another namespace.
    let resp = router.handle(op(doc! {
        "bulkWrite": 1_i32,
        "ops": [{ "insert": 0_i32, "document": { "_id": 42 } }],
        "nsInfo": [{ "ns": "app.users" }],
        "$db": "admin",
    }));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "bulkWrite: {:?}",
        resp.body
    );

    // renameCollection: the source is sealed, so the rename is refused.
    let resp = router.handle(op(doc! {
        "renameCollection": "app.users",
        "to": "app.users2",
        "$db": "admin",
    }));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "renameCollection: {:?}",
        resp.body
    );

    // collMod.
    let resp = router.handle(op(
        doc! { "collMod": "users", "validator": { "x": 1_i32 }, "$db": "app" },
    ));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "collMod: {:?}",
        resp.body
    );

    // dropIndexes.
    let resp = router.handle(op(
        doc! { "dropIndexes": "users", "index": "*", "$db": "app" },
    ));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "dropIndexes: {:?}",
        resp.body
    );

    // convertToCapped: the collection's own contents would change.
    let resp = router.handle(op(
        doc! { "convertToCapped": "users", "size": 100000_i32, "$db": "app" },
    ));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "convertToCapped: {:?}",
        resp.body
    );

    // cloneCollectionAsCapped: it would CREATE a collection in the
    // sealed database.
    let resp = router.handle(op(doc! {
        "cloneCollectionAsCapped": "users",
        "to": "users_copy",
        "size": 100000_i32,
        "$db": "app",
    }));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "cloneCollectionAsCapped: {:?}",
        resp.body
    );

    // aggregate $out: it replaces the target's contents.
    let resp = router.handle(op(doc! {
        "aggregate": "users",
        "pipeline": [{ "$out": "users_out" }],
        "cursor": {},
        "$db": "app",
    }));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "$out: {:?}",
        resp.body
    );

    // aggregate $merge.
    let resp = router.handle(op(doc! {
        "aggregate": "users",
        "pipeline": [{ "$merge": { "into": "users_merged" } }],
        "cursor": {},
        "$db": "app",
    }));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "$merge: {:?}",
        resp.body
    );

    // mapReduce with a collection output.
    let resp = router.handle(op(doc! {
        "mapReduce": "users",
        "map": "function () { emit(this._id, 1); }",
        "reduce": "function (k, vals) { return 1; }",
        "out": "mr_out",
        "$db": "app",
    }));
    assert_eq!(
        error_code(&resp.body),
        Some(SEALED_CODE),
        "mapReduce: {:?}",
        resp.body
    );

    // The template is untouched: one document, one collection, no new
    // collections, and no index was removed.
    assert_eq!(engine.count_documents("app", "users"), Some(1));
    let names = engine
        .get_handle("app")
        .map(|h| {
            let db = h.read();
            db.collection_names()
        })
        .unwrap_or_default();
    assert_eq!(names, vec!["users".to_string()], "{:?}", names);
    // The template's index is still there.
    let indexes: Vec<String> = engine
        .list_indexes("app", "users")
        .into_iter()
        .map(|i| i.name)
        .collect();
    assert!(
        indexes.contains(&"name_1".to_string()),
        "the index survived: {:?}",
        indexes
    );
}
