//! Transaction semantics at the engine boundary: isolation, atomic commit,
//! abort, conflict detection and janitor reaping.

use bson::Document;
use std::time::Duration;

use bson::doc;
use kryptondb_core::{Engine, EngineError};

fn seed() -> Engine {
    let engine = Engine::new();
    engine
        .insert_documents(
            "app",
            "accounts",
            vec![
                doc! { "_id": 1, "balance": 100 },
                doc! { "_id": 2, "balance": 100 },
            ],
        )
        .unwrap();
    engine
}

#[test]
fn writes_are_invisible_until_commit() {
    let engine = seed();
    let txn = engine.begin_transaction("s1", 1).unwrap();

    txn.engine()
        .update_documents(
            "app",
            "accounts",
            &doc! { "_id": 1 },
            &doc! { "$inc": { "balance": -40 } },
            false,
            false,
        )
        .unwrap();
    txn.engine()
        .insert_documents("app", "ledger", vec![doc! { "_id": 1, "amount": 40 }])
        .unwrap();

    assert_eq!(
        engine
            .find_documents("app", "accounts", Some(&doc! { "_id": 1 }), None, None)
            .unwrap()[0]
            .get_i32("balance")
            .unwrap(),
        100,
        "uncommitted update must not be visible outside the transaction"
    );
    assert_eq!(engine.count_documents("app", "ledger"), None);
    assert_eq!(
        txn.engine()
            .find_documents("app", "accounts", Some(&doc! { "_id": 1 }), None, None)
            .unwrap()[0]
            .get_i32("balance")
            .unwrap(),
        60,
        "transaction must read its own writes"
    );

    engine.commit_transaction("s1", 1).unwrap();
    assert_eq!(
        engine
            .find_documents("app", "accounts", Some(&doc! { "_id": 1 }), None, None)
            .unwrap()[0]
            .get_i32("balance")
            .unwrap(),
        60
    );
    assert_eq!(engine.count_documents("app", "ledger"), Some(1));
}

#[test]
fn abort_discards_every_write() {
    let engine = seed();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .insert_documents("app", "accounts", vec![doc! { "_id": 3, "balance": 10 }])
        .unwrap();
    txn.engine()
        .delete_documents("app", "accounts", &doc! { "_id": 2 }, None)
        .unwrap();

    engine.abort_transaction("s1", 1).unwrap();

    assert_eq!(engine.count_documents("app", "accounts"), Some(2));
    assert_eq!(
        engine
            .find_documents("app", "accounts", Some(&doc! { "_id": 2 }), None, None)
            .unwrap()
            .len(),
        1
    );
    // A commit after an abort names a transaction the server ended, which is
    // its own answer: 251 with the retryable label at the wire (probed
    // 9.0.9), `TransactionAborted` in the engine.
    assert!(matches!(
        engine.commit_transaction("s1", 1),
        Err(EngineError::TransactionAborted { number: 1 })
    ));
}

#[test]
fn snapshot_does_not_see_later_outside_writes() {
    let engine = seed();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    engine
        .update_documents(
            "app",
            "accounts",
            &doc! { "_id": 2 },
            &doc! { "$set": { "balance": 999 } },
            false,
            false,
        )
        .unwrap();

    let seen = txn
        .engine()
        .find_documents("app", "accounts", Some(&doc! { "_id": 2 }), None, None)
        .unwrap();
    assert_eq!(seen[0].get_i32("balance").unwrap(), 100);
}

#[test]
fn concurrent_write_to_touched_collection_conflicts() {
    let engine = seed();
    let a = engine.begin_transaction("a", 1).unwrap();
    let b = engine.begin_transaction("b", 1).unwrap();
    a.engine()
        .update_documents(
            "app",
            "accounts",
            &doc! { "_id": 1 },
            &doc! { "$set": { "balance": 1 } },
            false,
            false,
        )
        .unwrap();
    b.engine()
        .update_documents(
            "app",
            "accounts",
            &doc! { "_id": 1 },
            &doc! { "$set": { "balance": 2 } },
            false,
            false,
        )
        .unwrap();

    engine.commit_transaction("a", 1).unwrap();
    assert!(matches!(
        engine.commit_transaction("b", 1),
        Err(EngineError::WriteConflict)
    ));
    assert_eq!(
        engine
            .find_documents("app", "accounts", Some(&doc! { "_id": 1 }), None, None)
            .unwrap()[0]
            .get_i32("balance")
            .unwrap(),
        1,
        "the losing transaction must not partially apply"
    );
}

#[test]
fn concurrent_writes_to_untouched_collections_survive_commit() {
    let engine = seed();
    engine
        .insert_documents("app", "audit", vec![doc! { "_id": 0 }])
        .unwrap();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .insert_documents("app", "ledger", vec![doc! { "_id": 1 }])
        .unwrap();
    // Concurrent writer in the same database, different collection.
    engine
        .insert_documents("app", "audit", vec![doc! { "_id": 1 }])
        .unwrap();

    engine.commit_transaction("s1", 1).unwrap();

    assert_eq!(engine.count_documents("app", "audit"), Some(2));
    assert_eq!(engine.count_documents("app", "ledger"), Some(1));
}

#[test]
fn created_and_dropped_collections_are_committed() {
    let engine = seed();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    assert!(txn.engine().drop_collection("app", "accounts").unwrap());
    txn.engine()
        .insert_documents("app", "fresh", vec![doc! { "_id": 1 }])
        .unwrap();

    engine.commit_transaction("s1", 1).unwrap();

    assert_eq!(engine.count_documents("app", "accounts"), None);
    assert_eq!(engine.count_documents("app", "fresh"), Some(1));
}

#[test]
fn upsert_inside_transaction_commits_with_id() {
    let engine = seed();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    let (matched, modified, upserted) = txn
        .engine()
        .update_documents_reporting_upsert(
            "app",
            "accounts",
            &doc! { "_id": 7 },
            &doc! { "$set": { "balance": 5 } },
            false,
            true,
            &Document::new(),
            None,
        )
        .unwrap();
    assert_eq!((matched, modified), (0, 0));
    assert_eq!(upserted, Some(bson::Bson::Int32(7)));
    assert_eq!(engine.count_documents("app", "accounts"), Some(2));
    engine.commit_transaction("s1", 1).unwrap();
    assert_eq!(engine.count_documents("app", "accounts"), Some(3));
}

#[test]
fn commit_is_idempotent_and_other_sessions_are_rejected() {
    let engine = seed();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .insert_documents("app", "ledger", vec![doc! { "_id": 1 }])
        .unwrap();
    engine.commit_transaction("s1", 1).unwrap();
    engine.commit_transaction("s1", 1).unwrap();
    // An abort of a transaction that committed is 256, not 251 (probed
    // 9.0.9): the record still holds what the number produced.
    assert!(matches!(
        engine.abort_transaction("s1", 1),
        Err(EngineError::TransactionCommitted { number: 1 })
    ));
    assert_eq!(engine.count_documents("app", "ledger"), Some(1));
}

#[test]
fn a_second_transaction_at_the_same_number_is_rejected_and_a_higher_one_takes_over() {
    let engine = seed();
    let first = engine.begin_transaction("s1", 1).unwrap();
    first
        .engine()
        .insert_documents("app", "ledger", vec![doc! { "_id": 7 }])
        .unwrap();
    // At the session's own number a second transaction is 117 (probed 9.0.9).
    assert!(matches!(
        engine.begin_transaction("s1", 1),
        Err(EngineError::TransactionInProgress { number: 1 })
    ));
    // A higher number is accepted, and the open transaction is discarded
    // along with its writes (probed: the abandoned insert never landed).
    let second = engine.begin_transaction("s1", 2).unwrap();
    second
        .engine()
        .insert_documents("app", "ledger", vec![doc! { "_id": 8 }])
        .unwrap();
    engine.commit_transaction("s1", 2).unwrap();
    assert_eq!(engine.count_documents("app", "ledger"), Some(1));
    assert!(matches!(
        engine.commit_transaction("s1", 1),
        Err(EngineError::TransactionTooOld { number: 1 })
    ));
}

#[test]
fn janitor_aborts_expired_transactions() {
    let engine = seed();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .insert_documents("app", "ledger", vec![doc! { "_id": 1 }])
        .unwrap();

    assert_eq!(engine.reap_expired_transactions(Duration::ZERO), 1);
    // With the record gone the number names nothing: the labelled 251.
    assert!(matches!(
        engine.commit_transaction("s1", 1),
        Err(EngineError::TransactionNotFound { number: 1 })
    ));
    assert_eq!(engine.count_documents("app", "ledger"), None);
}

#[test]
fn concurrent_disjoint_transactions_all_commit() {
    let engine = std::sync::Arc::new(Engine::new());
    std::thread::scope(|scope| {
        for i in 0..8 {
            let engine = engine.clone();
            scope.spawn(move || {
                let session = format!("s{}", i);
                let collection = format!("c{}", i);
                let txn = engine.begin_transaction(&session, 1).unwrap();
                txn.engine()
                    .insert_documents("app", &collection, vec![doc! { "_id": i }])
                    .unwrap();
                engine.commit_transaction(&session, 1).unwrap();
            });
        }
    });
    for i in 0..8 {
        assert_eq!(
            engine.count_documents("app", &format!("c{}", i)),
            Some(1),
            "collection c{} missing after concurrent commits",
            i
        );
    }
}

#[test]
fn dropping_the_database_mid_transaction_conflicts() {
    let engine = seed();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .insert_documents("app", "ledger", vec![doc! { "_id": 1 }])
        .unwrap();
    assert!(engine.drop_database("app").unwrap());

    assert!(matches!(
        engine.commit_transaction("s1", 1),
        Err(EngineError::WriteConflict)
    ));
    assert_eq!(
        engine.count_documents("app", "ledger"),
        None,
        "a dropped branch must not be resurrected by a stale transaction"
    );
}

#[test]
fn transaction_can_create_a_new_database() {
    let engine = Engine::new();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .insert_documents("fresh_branch", "c", vec![doc! { "_id": 1 }])
        .unwrap();
    engine.commit_transaction("s1", 1).unwrap();
    assert_eq!(engine.count_documents("fresh_branch", "c"), Some(1));
}

#[test]
fn change_events_publish_only_on_commit() {
    let engine = seed();
    let before = engine.watch_registry().len();

    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .insert_documents("app", "audit", vec![doc! { "_id": 1 }])
        .unwrap();
    assert_eq!(engine.watch_registry().len(), before);
    engine.abort_transaction("s1", 1).unwrap();
    assert_eq!(engine.watch_registry().len(), before);

    let txn = engine.begin_transaction("s2", 1).unwrap();
    txn.engine()
        .insert_documents("app", "audit", vec![doc! { "_id": 2 }])
        .unwrap();
    engine.commit_transaction("s2", 1).unwrap();
    // The transaction implicitly created `audit`, so mongod's commit
    // publishes the expanded `create` event followed by the insert.
    assert_eq!(engine.watch_registry().len(), before + 2);
    let latest = engine.watch_registry().latest_seq();
    let (tail, _) = engine
        .watch_registry()
        .events_after(latest.saturating_sub(2), 10);
    let ops: Vec<&str> = tail.iter().map(|e| e.op).collect();
    assert_eq!(ops, ["create", "insert"]);
}

#[test]
fn ending_a_session_aborts_its_transaction() {
    let engine = seed();
    let txn = engine.begin_transaction("s1", 1).unwrap();
    txn.engine()
        .insert_documents("app", "ledger", vec![doc! { "_id": 1 }])
        .unwrap();
    engine.end_session("s1");
    assert_eq!(engine.count_documents("app", "ledger"), None);
}
