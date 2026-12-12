//! Transaction conflict granularity.
//!
//! Two transactions that touch *different* documents in the same collection
//! must both commit, that is the normal case for many concurrent agents
//! writing to one shared collection. Two transactions that touch the *same*
//! document must not both win.
//!
//! A conflict must also be detected when the overlap is read-then-write
//! (a classic write-skew shape), not only when both sides write.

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
                doc! { "_id": 3, "balance": 100 },
            ],
        )
        .unwrap();
    engine
}

/// Disjoint documents in the same collection: both transactions must commit.
#[test]
fn disjoint_documents_in_one_collection_both_commit() {
    let engine = seed();

    let t1 = engine.begin_transaction("s1", 1).unwrap();
    let t2 = engine.begin_transaction("s2", 1).unwrap();

    t1.engine()
        .update_documents(
            "app",
            "accounts",
            &doc! { "_id": 1 },
            &doc! { "$inc": { "balance": -10 } },
            false,
            false,
        )
        .unwrap();
    t2.engine()
        .update_documents(
            "app",
            "accounts",
            &doc! { "_id": 2 },
            &doc! { "$inc": { "balance": -20 } },
            false,
            false,
        )
        .unwrap();

    engine
        .commit_transaction("s1", 1)
        .expect("first commit must succeed");
    engine
        .commit_transaction("s2", 1)
        .expect("disjoint writes must not conflict");

    let balances: Vec<i32> = engine
        .find_documents("app", "accounts", None, None, None)
        .unwrap()
        .iter()
        .map(|d| d.get_i32("balance").unwrap())
        .collect();
    assert_eq!(
        balances,
        vec![90, 80, 100],
        "both disjoint updates must be visible"
    );
}

/// Disjoint *inserts* into the same collection must both commit.
#[test]
fn disjoint_inserts_in_one_collection_both_commit() {
    let engine = seed();

    let t1 = engine.begin_transaction("s1", 1).unwrap();
    let t2 = engine.begin_transaction("s2", 1).unwrap();

    t1.engine()
        .insert_documents("app", "accounts", vec![doc! { "_id": 10 }])
        .unwrap();
    t2.engine()
        .insert_documents("app", "accounts", vec![doc! { "_id": 11 }])
        .unwrap();

    engine.commit_transaction("s1", 1).unwrap();
    engine
        .commit_transaction("s2", 1)
        .expect("disjoint inserts must not conflict");
    assert_eq!(engine.count_documents("app", "accounts"), Some(5));
}

/// The same document written by both sides must still conflict.
#[test]
fn same_document_still_conflicts() {
    let engine = seed();

    let t1 = engine.begin_transaction("s1", 1).unwrap();
    let t2 = engine.begin_transaction("s2", 1).unwrap();

    t1.engine()
        .update_documents(
            "app",
            "accounts",
            &doc! { "_id": 1 },
            &doc! { "$set": { "balance": 1 } },
            false,
            false,
        )
        .unwrap();
    t2.engine()
        .update_documents(
            "app",
            "accounts",
            &doc! { "_id": 1 },
            &doc! { "$set": { "balance": 2 } },
            false,
            false,
        )
        .unwrap();

    engine.commit_transaction("s1", 1).unwrap();
    let err = engine.commit_transaction("s2", 1).unwrap_err();
    assert!(
        matches!(err, EngineError::WriteConflict),
        "same-document conflict must be a WriteConflict, got {:?}",
        err
    );
}

/// Read-then-write overlap (write skew) must be detected: T1 reads a document,
/// T2 modifies it and commits, T1 must not be allowed to commit blind.
#[test]
fn read_write_overlap_is_detected() {
    let engine = seed();

    let t1 = engine.begin_transaction("s1", 1).unwrap();
    let t2 = engine.begin_transaction("s2", 1).unwrap();

    // T1 reads document 1 and decides to act on the value it saw.
    let seen = t1
        .engine()
        .find_documents("app", "accounts", Some(&doc! { "_id": 1 }), None, None)
        .unwrap()[0]
        .get_i32("balance")
        .unwrap();
    assert_eq!(seen, 100);

    // T2 concurrently changes that same document and commits first.
    t2.engine()
        .update_documents(
            "app",
            "accounts",
            &doc! { "_id": 1 },
            &doc! { "$inc": { "balance": 50 } },
            false,
            false,
        )
        .unwrap();
    engine.commit_transaction("s2", 1).unwrap();

    // T1 now writes based on its stale read of document 1.
    t1.engine()
        .update_documents(
            "app",
            "accounts",
            &doc! { "_id": 3 },
            &doc! { "$set": { "balance": seen - 1 } },
            false,
            false,
        )
        .unwrap();

    let err = engine.commit_transaction("s1", 1).unwrap_err();
    assert!(
        matches!(err, EngineError::WriteConflict),
        "a transaction that read a document another transaction modified must conflict, got {:?}",
        err
    );
}

/// A read-only transaction must never conflict.
#[test]
fn read_only_transaction_never_conflicts() {
    let engine = seed();

    let t1 = engine.begin_transaction("s1", 1).unwrap();
    t1.engine()
        .find_documents("app", "accounts", None, None, None)
        .unwrap();

    let t2 = engine.begin_transaction("s2", 1).unwrap();
    t2.engine()
        .update_documents(
            "app",
            "accounts",
            &doc! { "_id": 1 },
            &doc! { "$inc": { "balance": 5 } },
            false,
            false,
        )
        .unwrap();
    engine.commit_transaction("s2", 1).unwrap();

    engine
        .commit_transaction("s1", 1)
        .expect("a read-only transaction must not conflict");
}
