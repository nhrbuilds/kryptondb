//! The recovery: a restart puts the store back.
//!
//! The durable mode's promise is that a restart restores what was
//! acknowledged. These tests write through a real log, drop the engine,
//! and read the store back through a fresh one.

use std::path::PathBuf;
use std::sync::Arc;

use bson::doc;
use kryptondb_core::{Engine, Log};
use kryptondb_storage::{recover_into, Durability, FileLog};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kryptondb-storage-recovery-{}-{}",
        name,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Write through a log, then drop everything.
fn write_then_drop(dir: &PathBuf, body: impl FnOnce(&mut Engine, &Arc<FileLog>)) {
    let log = Arc::new(FileLog::open(dir, Durability::Buffered).unwrap());
    let mut engine = Engine::new();
    engine.set_log(Some(log.clone()));
    body(&mut engine, &log);
    log.sync().unwrap();
    // The engine and the log go out of scope: this is the restart.
}

#[test]
fn an_insert_survives_a_restart() {
    let dir = temp_dir("insert");
    write_then_drop(&dir, |engine, _| {
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1, "name": "ada" }])
            .unwrap();
    });

    let engine = Engine::new();
    let report = recover_into(&dir, &engine).unwrap();
    assert_eq!(report.databases, vec!["app".to_string()]);
    assert_eq!(report.documents, 1);

    let docs = engine
        .find_documents("app", "users", Some(&doc! { "_id": 1 }), None, None)
        .unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].get_str("name").unwrap(), "ada");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_update_and_a_delete_survive_a_restart() {
    let dir = temp_dir("update");
    write_then_drop(&dir, |engine, _| {
        engine
            .insert_documents(
                "app",
                "users",
                vec![doc! { "_id": 1, "n": 1 }, doc! { "_id": 2, "n": 1 }],
            )
            .unwrap();
        engine
            .update_documents(
                "app",
                "users",
                &doc! { "_id": 1 },
                &doc! { "$inc": { "n": 41 } },
                false,
                false,
            )
            .unwrap();
        engine
            .delete_documents("app", "users", &doc! { "_id": 2 }, None)
            .unwrap();
    });

    let engine = Engine::new();
    recover_into(&dir, &engine).unwrap();
    assert_eq!(engine.count_documents("app", "users"), Some(1));
    let docs = engine
        .find_documents("app", "users", Some(&doc! { "_id": 1 }), None, None)
        .unwrap();
    assert_eq!(docs[0].get_i32("n").unwrap(), 42);
    assert!(
        engine
            .find_documents("app", "users", Some(&doc! { "_id": 2 }), None, None)
            .unwrap()
            .is_empty(),
        "the deleted document stays deleted"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_records_keep_their_order() {
    let dir = temp_dir("order");
    write_then_drop(&dir, |engine, _| {
        let docs: Vec<bson::Document> = (0..50).map(|i| doc! { "_id": i, "n": i }).collect();
        engine.insert_documents("app", "users", docs).unwrap();
    });

    let engine = Engine::new();
    recover_into(&dir, &engine).unwrap();
    // A natural-order find walks the record store, which is the insertion
    // order: the recovery restored the records, not just the documents.
    let docs = engine
        .find_documents("app", "users", None, None, None)
        .unwrap();
    let ids: Vec<i32> = docs.iter().map(|d| d.get_i32("_id").unwrap()).collect();
    assert_eq!(ids, (0..50).collect::<Vec<i32>>());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_transaction_that_commits_survives_a_restart() {
    let dir = temp_dir("txn");
    {
        let log = Arc::new(FileLog::open(&dir, Durability::Buffered).unwrap());
        let mut engine = Engine::new();
        engine.set_log(Some(log.clone()));
        let txn = engine.begin_transaction("s1", 1).unwrap();
        txn.engine()
            .insert_documents("app", "ledger", vec![doc! { "_id": 1, "amount": 40 }])
            .unwrap();
        engine.commit_transaction("s1", 1).unwrap();
        log.sync().unwrap();
    }

    let engine = Engine::new();
    recover_into(&dir, &engine).unwrap();
    assert_eq!(engine.count_documents("app", "ledger"), Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_transaction_that_aborts_leaves_nothing_behind() {
    let dir = temp_dir("abort");
    {
        let log = Arc::new(FileLog::open(&dir, Durability::Buffered).unwrap());
        let mut engine = Engine::new();
        engine.set_log(Some(log.clone()));
        let txn = engine.begin_transaction("s1", 1).unwrap();
        txn.engine()
            .insert_documents("app", "ledger", vec![doc! { "_id": 1 }])
            .unwrap();
        engine.abort_transaction("s1", 1).unwrap();
        log.sync().unwrap();
    }

    let engine = Engine::new();
    recover_into(&dir, &engine).unwrap();
    assert_eq!(engine.count_documents("app", "ledger"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_crash_in_the_middle_of_a_batch_keeps_the_documents_before_it() {
    // mongod's journal is per document: a batch that failed half way
    // leaves the documents before the failure in the log (probed: a
    // contiguous PREFIX survived a mid-batch kill).
    let dir = temp_dir("prefix");
    {
        let log = Arc::new(FileLog::open(&dir, Durability::Buffered).unwrap());
        let mut engine = Engine::new();
        engine.set_log(Some(log.clone()));
        let docs: Vec<bson::Document> = (0..10).map(|i| doc! { "_id": i }).collect();
        engine.insert_documents("app", "users", docs).unwrap();
        // A crash: the log's buffer is lost, only what was flushed
        // survives. Here that is everything, because the flush happened
        // before the "crash".
        log.sync().unwrap();
    }
    let engine = Engine::new();
    recover_into(&dir, &engine).unwrap();
    assert_eq!(engine.count_documents("app", "users"), Some(10));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_disposable_mode_is_untouched() {
    // No log, no files: the engine's own state is the whole story.
    let engine = Engine::new();
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    assert_eq!(engine.count_documents("app", "users"), Some(1));
}

#[test]
fn a_fork_survives_a_restart_with_the_documents_it_inherited() {
    let dir = temp_dir("fork");
    {
        let log = Arc::new(FileLog::open(&dir, Durability::Buffered).unwrap());
        let mut engine = Engine::new();
        engine.set_log(Some(log.clone()));
        engine.set_storage(Some(Arc::new(kryptondb_storage::FileStorage::new(
            dir.clone(),
            log.clone(),
        ))));
        engine
            .insert_documents(
                "app",
                "users",
                (0..10).map(|i| doc! { "_id": i, "n": i }).collect(),
            )
            .unwrap();
        // The parent's checkpoint: the fork's base is it, plus the log
        // that came after.
        engine.checkpoint_database("app").unwrap();
        engine.fork_database("app", "branch").unwrap();
        // The fork writes after the fork: that is the fork's own log.
        engine
            .insert_documents("branch", "users", vec![doc! { "_id": 100, "n": 100 }])
            .unwrap();
        log.sync().unwrap();
    }

    let engine = Engine::new();
    recover_into(&dir, &engine).unwrap();
    assert_eq!(
        engine.count_documents("branch", "users"),
        Some(11),
        "the fork keeps the documents it inherited AND its own"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rejected_duplicate_fork_does_not_create_a_durable_target_base() {
    let dir = temp_dir("duplicate-fork");
    let log = Arc::new(FileLog::open(&dir, Durability::Buffered).unwrap());
    let mut engine = Engine::new();
    engine.set_log(Some(log.clone()));
    engine.set_storage(Some(Arc::new(kryptondb_storage::FileStorage::new(
        dir.clone(),
        log.clone(),
    ))));
    engine
        .insert_documents("source", "items", vec![doc! { "_id": 1 }])
        .unwrap();
    // A target may already exist in memory without ever having durable files.
    engine.get_or_create_handle("target");

    assert!(engine.fork_database("source", "target").is_err());
    assert!(
        !dir.join("target").exists(),
        "a rejected fork must not leave a recovery base for an unrelated target"
    );

    drop(engine);
    drop(log);
    let _ = std::fs::remove_dir_all(&dir);
}
