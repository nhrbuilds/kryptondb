//! The checkpoint's index levels: a restart reads its indexes back.
//!
//! A checkpoint writes each single-field index's built level down, so a
//! restart installs the level instead of walking every document once per
//! index to produce the same keys again. These tests hold that promise: a
//! restored level answers the same queries, takes writes, keeps the facts the
//! build derived from the documents, and a checkpoint that cannot be read
//! whole is refused rather than restored as far as it goes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bson::doc;
use kryptondb_core::{Engine, Log};
use kryptondb_storage::{checkpoint, recover_into, Durability, FileLog, FileStorage};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kryptondb-storage-indexes-{}-{}",
        name,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An engine wired the way the server wires it: a log and a checkpointer.
fn durable(dir: &PathBuf) -> (Engine, Arc<FileLog>) {
    let log = Arc::new(FileLog::open(dir, Durability::Buffered).unwrap());
    let mut engine = Engine::new();
    engine.set_log(Some(log.clone()));
    engine.set_storage(Some(Arc::new(FileStorage::new(dir.clone(), log.clone()))));
    (engine, log)
}

fn reopen(dir: &PathBuf) -> Engine {
    let (engine, _log) = durable(dir);
    recover_into(dir, &engine).unwrap();
    engine
}

/// The checkpoint a database has on the disk right now.
fn checkpoint_of(dir: &Path, db: &str) -> PathBuf {
    let (_generation, path) = checkpoint::latest(dir, db)
        .unwrap()
        .expect("the database has a checkpoint");
    path
}

/// Twenty documents per hundred, half of them above `n = 500`.
fn seeded(engine: &Engine) {
    let docs: Vec<bson::Document> = (0..1_000)
        .map(|i| doc! { "_id": i, "n": i, "g": i % 20 })
        .collect();
    engine
        .insert_documents("app", "items", docs)
        .expect("the fixture inserts");
    engine
        .create_index("app", "items", &doc! { "n": 1 })
        .expect("the index is created");
}

#[test]
fn a_restored_level_answers_point_and_range_reads() {
    let dir = temp_dir("answers");
    {
        let (engine, log) = durable(&dir);
        seeded(&engine);
        engine.checkpoint_database("app").unwrap();
        log.sync().unwrap();
    }
    // The checkpoint really carries the level, not just the documents.
    let loaded = checkpoint::Loaded::load(&checkpoint_of(&dir, "app")).unwrap();
    let levels: usize = loaded
        .collections()
        .iter()
        .map(|collection| collection.indexes().len())
        .sum();
    assert_eq!(levels, 1, "the checkpoint wrote the index level down");

    let engine = reopen(&dir);
    // A point read on the indexed field, and a range read over it.
    let one = engine
        .find_documents("app", "items", Some(&doc! { "n": 512 }), None, None)
        .unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(
        one[0]
            .get_i64("_id")
            .map(|v| v as i32)
            .unwrap_or(one[0].get_i32("_id").unwrap()),
        512
    );
    let range = engine
        .find_documents(
            "app",
            "items",
            Some(&doc! { "n": { "$gte": 500 } }),
            None,
            None,
        )
        .unwrap();
    assert_eq!(range.len(), 500, "the restored level answers the range");
    assert_eq!(engine.count_documents("app", "items"), Some(1_000));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_restored_level_takes_the_writes_that_come_after_it() {
    let dir = temp_dir("writes");
    {
        let (engine, log) = durable(&dir);
        seeded(&engine);
        engine.checkpoint_database("app").unwrap();
        log.sync().unwrap();
    }
    {
        let log = Arc::new(FileLog::open(&dir, Durability::Buffered).unwrap());
        let mut engine = Engine::new();
        engine.set_log(Some(log.clone()));
        engine.set_storage(Some(Arc::new(FileStorage::new(dir.clone(), log.clone()))));
        recover_into(&dir, &engine).unwrap();
        // An insert after the restore, and an update that moves a document
        // to a value the restored level did not hold.
        engine
            .insert_documents(
                "app",
                "items",
                vec![doc! { "_id": 5_000, "n": 5_000, "g": 0 }],
            )
            .unwrap();
        engine
            .update_documents(
                "app",
                "items",
                &doc! { "_id": 1 },
                &doc! { "$set": { "n": 7_000 } },
                false,
                false,
            )
            .unwrap();
        log.sync().unwrap();
    }
    let engine = reopen(&dir);
    let found = engine
        .find_documents("app", "items", Some(&doc! { "n": 5_000 }), None, None)
        .unwrap();
    assert_eq!(
        found.len(),
        1,
        "the insert after the restore is in the level"
    );
    let moved = engine
        .find_documents("app", "items", Some(&doc! { "n": 7_000 }), None, None)
        .unwrap();
    assert_eq!(moved.len(), 1, "the update after the restore moved the key");
    let old = engine
        .find_documents("app", "items", Some(&doc! { "n": 1 }), None, None)
        .unwrap();
    assert!(old.is_empty(), "the old key is gone from the level");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_bytes_a_restored_database_owns_are_the_bytes_it_owned() {
    let dir = temp_dir("bytes");
    let before = {
        let (engine, log) = durable(&dir);
        seeded(&engine);
        engine.checkpoint_database("app").unwrap();
        log.sync().unwrap();
        (
            engine.estimate_db_own_bytes("app"),
            engine.estimate_resident_bytes(),
            engine.count_documents("app", "items"),
        )
    };
    let engine = reopen(&dir);
    assert_eq!(
        engine.estimate_db_own_bytes("app"),
        before.0,
        "the restored database owns exactly the bytes it was charged for"
    );
    assert_eq!(engine.count_documents("app", "items"), before.2);
    // Resident bytes cover the whole process, so they may only be compared
    // for growth: a restore that double counted would show far more.
    assert!(
        engine.estimate_resident_bytes() >= before.1,
        "resident bytes after a restore are not smaller than before it"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_checkpoint_that_is_cut_short_is_refused() {
    let dir = temp_dir("truncated");
    {
        let (engine, log) = durable(&dir);
        seeded(&engine);
        engine.checkpoint_database("app").unwrap();
        log.sync().unwrap();
    }
    let path = checkpoint_of(&dir, "app");
    let bytes = std::fs::read(&path).unwrap();
    // Cut into the last record: the frame that no longer adds up is the
    // signal, and restoring the prefix would be a database with documents
    // missing.
    std::fs::write(&path, &bytes[..bytes.len() - 64]).unwrap();
    let (engine, _log) = durable(&dir);
    let error = recover_into(&dir, &engine).expect_err("a cut checkpoint is refused");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(engine.count_documents("app", "items"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_checkpoint_without_levels_rebuilds_them() {
    let dir = temp_dir("rebuild");
    {
        let (engine, log) = durable(&dir);
        seeded(&engine);
        engine.checkpoint_database("app").unwrap();
        log.sync().unwrap();
    }
    // A checkpoint written before the levels existed: its documents and
    // catalog are whole, and its indexes are rebuilt on the way back in.
    // The level is dropped in whichever shape the current writer gave it —
    // a whole level in one frame, or a header and its pages — so the file
    // is what the first format wrote.
    let path = checkpoint_of(&dir, "app");
    let bytes = std::fs::read(&path).unwrap();
    let mut old = Vec::with_capacity(bytes.len());
    old.extend_from_slice(b"KDBCKPT1");
    let mut pos = 8usize;
    while pos + 8 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let end = pos + 8 + len;
        if end > bytes.len() {
            break;
        }
        if !matches!(bytes[pos + 8], 3..=5) {
            old.extend_from_slice(&bytes[pos..end]);
        }
        pos = end;
    }
    std::fs::write(&path, &old).unwrap();

    let engine = reopen(&dir);
    assert_eq!(engine.count_documents("app", "items"), Some(1_000));
    let range = engine
        .find_documents(
            "app",
            "items",
            Some(&doc! { "n": { "$gte": 500 } }),
            None,
            None,
        )
        .unwrap();
    assert_eq!(range.len(), 500, "the rebuilt index answers the range");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_restart_after_an_unclean_shutdown_answers_the_same() {
    let dir = temp_dir("unclean");
    {
        let (engine, log) = durable(&dir);
        seeded(&engine);
        engine.checkpoint_database("app").unwrap();
        log.sync().unwrap();
        // Writes after the checkpoint, with no clean shutdown behind them:
        // they are the log's, and the level that came back has to take them.
        engine
            .insert_documents(
                "app",
                "items",
                vec![doc! { "_id": 9_000, "n": 9_000, "g": 1 }],
            )
            .unwrap();
        log.sync().unwrap();
        std::mem::forget(engine);
    }
    // The log held a write the checkpoint does not, so the level behind it
    // is a state behind the documents: the collection's indexes are rebuilt
    // from the documents, and the answers are the ones the writes asked for.
    let engine = reopen(&dir);
    assert_eq!(engine.count_documents("app", "items"), Some(1_001));
    let found = engine
        .find_documents("app", "items", Some(&doc! { "n": 9_000 }), None, None)
        .unwrap();
    assert_eq!(
        found.len(),
        1,
        "the write the log held is in the restored level"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
