//! Step 1 data-integrity regressions: single-document update targeting, the
//! TTL type bracket, transactional unique-key enforcement, the covered find's
//! type-bracketed ranges and the conflicting-update-path refusal.
//!
//! Every test here failed before the fix it names.

use bson::doc;
use kryptondb_core::{Engine, EngineError};

fn engine_with(db: &str, coll: &str, docs: Vec<bson::Document>) -> Engine {
    let engine = Engine::new();
    engine.insert_documents(db, coll, docs).unwrap();
    engine
}

fn ids(docs: &[bson::Document]) -> Vec<i32> {
    let mut out: Vec<i32> = docs.iter().map(|d| d.get_i32("_id").unwrap()).collect();
    out.sort();
    out
}

// ---------------------------------------------------------------- K1 ------

/// `updateOne` on a filter with no unique candidate set writes exactly one
/// document. The unindexed lane used to collect every match.
#[test]
fn single_update_matches_one_document_without_an_index() {
    let engine = engine_with(
        "app",
        "jobs",
        vec![
            doc! { "_id": 1, "status": "new" },
            doc! { "_id": 2, "status": "new" },
            doc! { "_id": 3, "status": "new" },
        ],
    );
    let (matched, modified) = engine
        .update_documents(
            "app",
            "jobs",
            &doc! { "status": "new" },
            &doc! { "$set": { "seen": true } },
            false,
            false,
        )
        .unwrap();
    assert_eq!(
        (matched, modified),
        (1, 1),
        "one document, one modification"
    );
    let seen = engine
        .find_documents("app", "jobs", Some(&doc! { "seen": true }), None, None)
        .unwrap();
    assert_eq!(ids(&seen), vec![1], "only the first match is rewritten");
}

/// The same rule through the INDEX lane: a non-unique index returns several
/// candidates for a multi-match filter, and a single-document update takes
/// one of them.
#[test]
fn single_update_matches_one_document_through_a_multi_candidate_index() {
    let engine = engine_with(
        "app",
        "jobs",
        vec![
            doc! { "_id": 1, "status": "new" },
            doc! { "_id": 2, "status": "new" },
            doc! { "_id": 3, "status": "done" },
        ],
    );
    engine
        .create_index_with_options("app", "jobs", &doc! { "status": 1_i32 }, None, None)
        .unwrap();
    let (matched, modified) = engine
        .update_documents(
            "app",
            "jobs",
            &doc! { "status": "new" },
            &doc! { "$set": { "seen": true } },
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 1));
    assert_eq!(
        engine
            .find_documents("app", "jobs", Some(&doc! { "seen": true }), None, None)
            .unwrap()
            .len(),
        1
    );
}

/// A multi update still writes every match.
#[test]
fn multi_update_still_writes_every_match() {
    let engine = engine_with(
        "app",
        "jobs",
        vec![
            doc! { "_id": 1, "status": "new" },
            doc! { "_id": 2, "status": "new" },
        ],
    );
    let (matched, modified) = engine
        .update_documents(
            "app",
            "jobs",
            &doc! { "status": "new" },
            &doc! { "$set": { "seen": true } },
            true,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (2, 2));
}

// ---------------------------------------------------------------- K2 ------

fn ttl_engine() -> Engine {
    let engine = Engine::new();
    engine
        .create_collection_opts("app", "events", None, None, None, None, None, false)
        .unwrap();
    engine
        .create_index_with_options(
            "app",
            "events",
            &doc! { "createdAt": 1_i32 },
            None,
            Some(3600),
        )
        .unwrap();
    let now = bson::DateTime::now();
    let old = bson::DateTime::from_millis(now.timestamp_millis() - 7_200_000);
    engine
        .insert_documents(
            "app",
            "events",
            vec![
                doc! { "_id": 1, "createdAt": old },
                doc! { "_id": 2, "createdAt": bson::oid::ObjectId::new() },
                doc! { "_id": 3, "createdAt": true },
                doc! { "_id": 4, "createdAt": bson::Bson::Null },
                doc! { "_id": 5 },
                doc! { "_id": 6, "createdAt": now },
            ],
        )
        .unwrap();
    engine
}

/// Only DATE values expire. An ObjectId, a boolean, a null, a missing field
/// or a recent date must survive the reaper; the index walk used to key its
/// lower bound with the ObjectId tag and delete every non-string type below
/// the cutoff.
#[test]
fn ttl_expires_dates_only() {
    let engine = ttl_engine();
    let deleted = engine.reap_expired_documents();
    assert_eq!(deleted, 1, "exactly the expired date");
    let left = engine
        .find_documents("app", "events", None, None, None)
        .unwrap();
    assert_eq!(ids(&left), vec![2, 3, 4, 5, 6]);
}

/// A huge `expireAfterSeconds` clamps instead of wrapping into the future,
/// which used to expire every date in the collection.
#[test]
fn ttl_huge_expire_seconds_keeps_every_date() {
    let engine = Engine::new();
    engine
        .create_collection_opts("app", "keep", None, None, None, None, None, false)
        .unwrap();
    engine
        // The largest TTL a stored index can carry: the reference
        // normalises every width into a 32-bit integer (probed 9.0.9).
        .create_index_with_options("app", "keep", &doc! { "at": 1_i32 }, None, Some(i32::MAX))
        .unwrap();
    engine
        .insert_documents(
            "app",
            "keep",
            vec![doc! { "_id": 1, "at": bson::DateTime::from_millis(1_000) }],
        )
        .unwrap();
    assert_eq!(engine.reap_expired_documents(), 0);
    assert_eq!(engine.count_documents("app", "keep"), Some(1));
}

// ---------------------------------------------------------------- K3 ------

fn unique_engine() -> Engine {
    let engine = Engine::new();
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 0, "email": "seed@x" }])
        .unwrap();
    engine
        .create_index_full(
            "app",
            "users",
            &doc! { "email": 1_i32 },
            Some("email_1".to_string()),
            None,
            None,
            true,
            false,
            None,
            None,
        )
        .unwrap();
    engine
}

/// Two overlapping transactions that insert the same unique key under
/// different `_id`s: the second commit is refused with WriteConflict and
/// leaves the live collection as the first one wrote it.
#[test]
fn concurrent_transactions_cannot_both_take_a_unique_key() {
    let engine = unique_engine();
    let first = engine.begin_transaction("s1", 1).unwrap();
    let second = engine.begin_transaction("s2", 1).unwrap();
    first
        .engine()
        .insert_documents("app", "users", vec![doc! { "_id": 1, "email": "a@x" }])
        .unwrap();
    second
        .engine()
        .insert_documents("app", "users", vec![doc! { "_id": 2, "email": "a@x" }])
        .unwrap();
    engine.commit_transaction("s1", 1).unwrap();
    let refused = engine.commit_transaction("s2", 1);
    assert!(
        matches!(refused, Err(EngineError::WriteConflict)),
        "the second committer must be refused, got {refused:?}"
    );
    let live = engine
        .find_documents("app", "users", None, None, None)
        .unwrap();
    assert_eq!(ids(&live), vec![0, 1], "only the first commit landed");
}

/// A transaction and an autocommit insert racing for one unique key: the
/// transaction's commit is refused when the autocommit write got there
/// first, and the reverse order refuses the autocommit insert.
#[test]
fn transaction_conflicts_with_autocommit_on_a_unique_key() {
    let engine = unique_engine();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .insert_documents("app", "users", vec![doc! { "_id": 5, "email": "b@x" }])
        .unwrap();
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 6, "email": "b@x" }])
        .unwrap();
    assert!(matches!(
        engine.commit_transaction("s1", 1),
        Err(EngineError::WriteConflict)
    ));
    assert_eq!(engine.count_documents("app", "users"), Some(2));

    // The other order: the transaction commits first, the autocommit insert
    // is a duplicate the index refuses.
    let txn = engine.begin_transaction("s3", 1).unwrap();
    txn.engine()
        .insert_documents("app", "users", vec![doc! { "_id": 7, "email": "c@x" }])
        .unwrap();
    engine.commit_transaction("s3", 1).unwrap();
    assert!(engine
        .insert_documents("app", "users", vec![doc! { "_id": 8, "email": "c@x" }])
        .is_err());
}

/// One transaction may move a unique key: deleting the holder and inserting
/// a new document under the same key commits, because the merge installs both
/// and no reader sees the intermediate state.
#[test]
fn transaction_can_move_a_unique_key_between_documents() {
    let engine = unique_engine();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .delete_documents("app", "users", &doc! { "_id": 0 }, None)
        .unwrap();
    txn.engine()
        .insert_documents("app", "users", vec![doc! { "_id": 9, "email": "seed@x" }])
        .unwrap();
    engine
        .commit_transaction("s1", 1)
        .expect("the key it frees is the key it takes");
    let live = engine
        .find_documents("app", "users", None, None, None)
        .unwrap();
    assert_eq!(ids(&live), vec![9]);
}

/// A transaction that updates a document it owns keeps its own unique key
/// (the record is not its own conflict).
#[test]
fn transaction_update_keeps_its_own_unique_key() {
    let engine = unique_engine();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .update_documents(
            "app",
            "users",
            &doc! { "_id": 0 },
            &doc! { "$set": { "email": "seed@x", "name": "seed" } },
            false,
            false,
        )
        .unwrap();
    engine.commit_transaction("s1", 1).unwrap();
    let doc = &engine
        .find_documents("app", "users", Some(&doc! { "_id": 0 }), None, None)
        .unwrap()[0];
    assert_eq!(doc.get_str("name").unwrap(), "seed");
}

// ---------------------------------------------------------------- H5 ------

/// The engine refuses a delete limit that is neither 0 nor 1 instead of
/// reading it as "every match".
#[test]
fn delete_limit_outside_zero_and_one_is_refused() {
    let engine = engine_with(
        "app",
        "c",
        vec![doc! { "_id": 1 }, doc! { "_id": 2 }, doc! { "_id": 3 }],
    );
    let refused = engine.delete_documents("app", "c", &doc! {}, Some(2));
    assert!(
        matches!(refused, Err(EngineError::UpdateRejected { code: 9, .. })),
        "got {refused:?}"
    );
    assert_eq!(engine.count_documents("app", "c"), Some(3));
}

// --------------------------------------------------------------- code 40 --

/// Two operators writing one path (or a path inside another) fail the
/// statement before any document is touched.
#[test]
fn conflicting_update_paths_are_refused() {
    let engine = engine_with("app", "c", vec![doc! { "_id": 1, "a": 1, "b": 2 }]);
    for update in [
        doc! { "$set": { "a": 1_i32 }, "$inc": { "a": 1_i32 } },
        doc! { "$set": { "a.b": 1_i32, "a": 2_i32 } },
    ] {
        let refused =
            engine.update_documents("app", "c", &doc! { "_id": 1 }, &update, false, false);
        assert!(
            matches!(refused, Err(EngineError::UpdateRejected { code: 40, .. })),
            "{update:?} must be refused, got {refused:?}"
        );
    }
    // A nested write of two DIFFERENT fields is legal.
    engine
        .insert_documents("app", "c", vec![doc! { "_id": 2, "n": { "x": 0 } }])
        .unwrap();
    engine
        .update_documents(
            "app",
            "c",
            &doc! { "_id": 2 },
            &doc! { "$set": { "n.b": 1_i32, "n.c": 2_i32 } },
            false,
            false,
        )
        .unwrap();
    // A sibling field whose name starts the same is not a conflict.
    engine
        .update_documents(
            "app",
            "c",
            &doc! { "_id": 1 },
            &doc! { "$set": { "a": 5_i32 }, "$unset": { "ab": "" } },
            false,
            false,
        )
        .unwrap();
}

// ---------------------------------------------------------------- H8 ------

/// `$in` takes more than a thousand values: the only bound is the BSON
/// document size.
#[test]
fn in_accepts_more_than_a_thousand_values() {
    let docs: Vec<bson::Document> = (0..1500).map(|i| doc! { "_id": i, "n": i }).collect();
    let engine = engine_with("app", "c", docs);
    let values: Vec<bson::Bson> = (0..1500).map(bson::Bson::Int32).collect();
    let found = engine
        .find_documents(
            "app",
            "c",
            Some(&doc! { "n": { "$in": values } }),
            None,
            None,
        )
        .unwrap();
    assert_eq!(found.len(), 1500);
}
