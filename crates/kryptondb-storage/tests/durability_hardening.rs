//! The durable store's hard cases: the frame limit, the read-back, the
//! skip, and the verification an operator can run.
//!
//! Every test here is a shape that once cost the store its data:
//!
//! * a document within a few dozen bytes of the 16 MiB cap, whose log
//!   record is therefore OVER the cap the reader used to enforce;
//! * an index level larger than any one frame, which a checkpoint used to
//!   write as a single frame;
//! * a checkpoint that cannot be read back, after which the store used to
//!   clear the log and delete the generations before it anyway;
//! * a branch nothing has changed, which was rewritten whole every minute.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bson::doc;
use kryptondb_core::{Engine, Log};
use kryptondb_storage::{
    checkpoint, recover_into, verify_store, Durability, FileLog, FileStorage, FsckErrorKind,
};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kryptondb-storage-hardening-{}-{}",
        name,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An engine wired the way the server wires it: a store, a log and a
/// checkpointer.
fn durable(dir: &Path) -> (Engine, Arc<FileLog>) {
    // The store's marker first: the server stamps it before it opens the
    // log, and a store with data and no marker is one this build refuses.
    kryptondb_storage::version::open(dir).unwrap();
    let log = Arc::new(FileLog::open(dir, Durability::Buffered).unwrap());
    let mut engine = Engine::new();
    engine.set_log(Some(log.clone()));
    engine.set_storage(Some(Arc::new(FileStorage::new(
        dir.to_path_buf(),
        log.clone(),
    ))));
    (engine, log)
}

fn reopen(dir: &Path) -> Engine {
    let (engine, _log) = durable(dir);
    recover_into(dir, &engine).unwrap();
    engine
}

fn generations(dir: &Path, db: &str) -> Vec<u64> {
    checkpoint::generations(dir, db).unwrap()
}

/// How many bytes a database's log holds on the disk, zero when it has not
/// been written to yet: a fork copies its parent in memory, and the
/// branch's own log appears with its first write.
fn wal_len(dir: &Path, db: &str) -> u64 {
    std::fs::metadata(dir.join(db).join("wal.log"))
        .map(|metadata| metadata.len())
        .unwrap_or(0)
}

#[test]
fn a_near_maximum_document_comes_back_from_the_log_and_the_checkpoint() {
    let dir = temp_dir("big-doc");
    // A document that fills the engine's cap exactly: its log record is
    // therefore `21 + _id key + document`, which is OVER the cap the reader
    // used to enforce. That frame was written anyway, and the reader took
    // it and everything behind it for a torn tail.
    let filler = "x".repeat(kryptondb_core::engine::MAX_DOCUMENT_BYTES - 25);
    let document = doc! { "_id": 1, "blob": filler.clone() };
    let size = bson::to_vec(&document)
        .expect("the fixture serializes")
        .len();
    assert_eq!(
        size,
        kryptondb_core::engine::MAX_DOCUMENT_BYTES,
        "the fixture sits exactly on the per-document cap"
    );

    // 1. The log: the write is recorded and a restart replays it.
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "blobs", vec![document.clone()])
            .expect("a maximum-size document is a legal write");
        log.sync().unwrap();
        let path = dir.join("app").join("wal.log");
        let recovered = kryptondb_storage::recover(&path).unwrap();
        assert!(
            recovered.record_count() >= 2,
            "the insert is a record, not a torn tail"
        );
        assert!(!recovered.torn, "the log ends on a whole record");
        // No clean shutdown: what a crash leaves is what the log holds.
        std::mem::forget(engine);
        std::mem::forget(log);
    }
    {
        let engine = reopen(&dir);
        let found = engine
            .find_documents("app", "blobs", Some(&doc! { "_id": 1 }), None, None)
            .unwrap();
        assert_eq!(found.len(), 1, "the document came back from the log");
        assert_eq!(
            found[0].get_str("blob").unwrap().len(),
            filler.len(),
            "the whole document came back, not a prefix of it"
        );
    }

    // 2. The checkpoint: written, read back, and reopened.
    {
        let engine = reopen(&dir);
        engine.checkpoint_database("app").unwrap();
        let (_generation, path) = checkpoint::latest(&dir, "app").unwrap().unwrap();
        let stats = checkpoint::verify(&path).unwrap();
        assert_eq!(stats.documents, 1);
        assert!(stats.bytes > kryptondb_core::engine::MAX_DOCUMENT_BYTES as u64);
    }
    let engine = reopen(&dir);
    let found = engine
        .find_documents("app", "blobs", Some(&doc! { "_id": 1 }), None, None)
        .unwrap();
    assert_eq!(found.len(), 1, "the document came back from the checkpoint");
    assert_eq!(found[0].get_str("blob").unwrap().len(), filler.len());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_tall_index_level_is_paginated_through_the_engine() {
    let dir = temp_dir("paged-index");
    // Enough distinct keys that the level crosses a page: every key is 40
    // bytes with its record id, so 120 000 keys is about 6 MiB, two pages
    // of the 4 MiB a page may hold.
    let documents: Vec<bson::Document> = (0..120_000)
        .map(|i| doc! { "_id": i, "k": format!("key-{i:032}") })
        .collect();
    {
        let (engine, log) = durable(&dir);
        for batch in documents.chunks(50_000) {
            engine
                .insert_documents("app", "items", batch.to_vec())
                .unwrap();
        }
        engine
            .create_index("app", "items", &doc! { "k": 1 })
            .expect("the index is created");
        engine.checkpoint_database("app").unwrap();
        log.sync().unwrap();
        let (_generation, path) = checkpoint::latest(&dir, "app").unwrap().unwrap();
        let stats = checkpoint::verify(&path).unwrap();
        assert_eq!(stats.index_levels, 1, "the level was written down");
        assert_eq!(stats.index_entries, 120_000);
    }
    let engine = reopen(&dir);
    assert_eq!(engine.count_documents("app", "items"), Some(120_000));
    let last_key = format!("key-{:032}", 119_999u32);
    let found = engine
        .find_documents("app", "items", Some(&doc! { "k": last_key }), None, None)
        .unwrap();
    assert_eq!(found.len(), 1, "the last key of the level answers");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unchanged_branch_is_not_checkpointed_again() {
    let dir = temp_dir("skip");
    let (engine, log) = durable(&dir);
    engine
        .insert_documents(
            "app",
            "users",
            (0..10).map(|i| doc! { "_id": i }).collect::<Vec<_>>(),
        )
        .unwrap();
    engine.checkpoint_all().unwrap();
    engine.fork_database("app", "branch").unwrap();
    engine.checkpoint_all().unwrap();
    log.sync().unwrap();
    let app = generations(&dir, "app");
    let branch = generations(&dir, "branch");
    assert_eq!(app.len(), 1);
    assert_eq!(branch.len(), 1);
    let lengths = (wal_len(&dir, "app"), wal_len(&dir, "branch"));

    // A minute of nothing: neither database is rewritten, and neither log
    // is emptied and re-filled for a checkpoint that covers nothing new.
    engine.checkpoint_all().unwrap();
    engine.checkpoint_all().unwrap();
    assert_eq!(generations(&dir, "app"), app, "the template is untouched");
    assert_eq!(
        generations(&dir, "branch"),
        branch,
        "the branch is untouched"
    );
    assert_eq!(
        (wal_len(&dir, "app"), wal_len(&dir, "branch")),
        lengths,
        "the logs were left where they were"
    );

    // One write to the branch, and only the branch is written again.
    engine
        .insert_documents("branch", "users", vec![doc! { "_id": 100 }])
        .unwrap();
    engine.checkpoint_all().unwrap();
    assert_eq!(
        generations(&dir, "app"),
        app,
        "the template is still untouched"
    );
    assert_eq!(
        generations(&dir, "branch"),
        vec![branch[0] + 1],
        "the branch that changed got a new generation"
    );
    log.sync().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_checkpoint_that_cannot_be_written_keeps_the_log_and_the_older_generation() {
    let dir = temp_dir("write-failure");
    let (engine, log) = durable(&dir);
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    engine.checkpoint_database("app").unwrap();
    let first = generations(&dir, "app");
    assert_eq!(first.len(), 1);
    // A write the checkpoint does not hold, sitting in the log.
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 2 }])
        .unwrap();
    log.sync().unwrap();
    let wal = dir.join("app").join("wal.log");
    let before = std::fs::read(&wal).unwrap();

    // The file the next checkpoint would be written to cannot be created:
    // a directory sits where its temporary file goes, which is what a full
    // disk or a vanished mount looks like from here.
    let blocked = checkpoint::checkpoint_path(&dir, "app", first[0] + 1).with_extension("tmp");
    std::fs::create_dir_all(&blocked).unwrap();
    let error = engine
        .checkpoint_database("app")
        .expect_err("a checkpoint that cannot be written is an error");
    // Opening a directory for writing returns EISDIR on Unix and
    // ERROR_ACCESS_DENIED (PermissionDenied) on Windows.
    assert!(
        matches!(
            error.kind(),
            std::io::ErrorKind::IsADirectory | std::io::ErrorKind::PermissionDenied
        ),
        "unexpected error kind: {error:?}"
    );

    assert_eq!(
        std::fs::read(&wal).unwrap(),
        before,
        "the log is not emptied by a checkpoint that failed"
    );
    assert_eq!(
        generations(&dir, "app"),
        first,
        "the older generation stays"
    );

    // The disk comes back, and the checkpoint goes through.
    std::fs::remove_dir_all(&blocked).unwrap();
    engine.checkpoint_database("app").unwrap();
    assert_eq!(generations(&dir, "app"), vec![first[0] + 1]);
    let engine = reopen(&dir);
    assert_eq!(engine.count_documents("app", "users"), Some(2));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fsync_mode_recovers_every_acknowledged_write() {
    let dir = temp_dir("fsync");
    {
        let log = Arc::new(FileLog::open(&dir, Durability::Fsync).unwrap());
        let mut engine = Engine::new();
        engine.set_log(Some(log.clone()));
        engine.set_storage(Some(Arc::new(FileStorage::new(dir.clone(), log.clone()))));
        engine
            .insert_documents(
                "app",
                "ledger",
                (0..200)
                    .map(|i| doc! { "_id": i, "n": i })
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        // No clean shutdown, no timer: every acknowledgement said the
        // write was on the disk, so every one of them has to be there.
        std::mem::forget(engine);
        std::mem::forget(log);
    }
    let engine = Engine::new();
    let report = recover_into(&dir, &engine).unwrap();
    assert_eq!(report.torn, 0, "nothing was left half written");
    assert_eq!(
        engine.count_documents("app", "ledger"),
        Some(200),
        "every acknowledged write came back"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verify_store_reports_a_healthy_store() {
    let dir = temp_dir("healthy");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents(
                "app",
                "users",
                (0..20)
                    .map(|i| doc! { "_id": i, "k": i })
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        engine
            .create_index("app", "users", &doc! { "k": 1 })
            .unwrap();
        engine.checkpoint_all().unwrap();
        engine.fork_database("app", "branch").unwrap();
        engine
            .insert_documents("branch", "users", vec![doc! { "_id": 100 }])
            .unwrap();
        engine.checkpoint_all().unwrap();
        log.sync().unwrap();
        // The log is still open: a verification of the files it holds is
        // what an operator runs while the server is up.
    }
    let report = verify_store(&dir).expect("the store can be verified");
    assert!(report.is_healthy(), "{report}");
    assert_eq!(report.store_version, Some(kryptondb_storage::STORE_VERSION));
    assert_eq!(report.totals.databases, 2);
    assert_eq!(report.totals.branches, 1, "the branch has a fork base");
    assert_eq!(report.totals.databases, 2);
    assert_eq!(
        report
            .databases
            .iter()
            .map(|database| database.catalogs)
            .sum::<usize>(),
        1,
        "the branch inherited its catalog rather than writing one"
    );
    let names: Vec<&str> = report
        .databases
        .iter()
        .map(|database| database.name.as_str())
        .collect();
    assert_eq!(names, vec!["app", "branch"]);
    let branch = report
        .databases
        .iter()
        .find(|database| database.name == "branch")
        .unwrap();
    let base = branch.base.as_ref().expect("the branch records its base");
    assert_eq!(base.source, "app");
    assert_eq!(report.totals.checkpoints, 2);
    assert_eq!(report.totals.index_levels, 2, "the template and its branch");
    assert!(report.summary().contains("no integrity errors"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verify_store_finds_a_corrupt_checkpoint() {
    let dir = temp_dir("corrupt-checkpoint");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1, "_id2": "x" }])
            .unwrap();
        engine.checkpoint_database("app").unwrap();
        log.sync().unwrap();
    }
    let (_generation, path) = checkpoint::latest(&dir, "app").unwrap().unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    // A byte flipped in the document, not in its frame's header: the CRC
    // is what catches it, and a reader that ignored the CRC would restore
    // a document nobody wrote.
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&path, &bytes).unwrap();

    let report = verify_store(&dir).expect("the store can still be verified");
    assert!(!report.is_healthy());
    assert_eq!(report.error_count(), 1);
    assert_eq!(report.errors[0].kind, FsckErrorKind::Checkpoint);
    assert_eq!(report.errors[0].database.as_deref(), Some("app"));
    assert!(report.totals.checkpoints == 0, "the bad one is not counted");
    // A restart refuses the store rather than restoring half of it.
    let (engine, _log) = durable(&dir);
    assert!(recover_into(&dir, &engine).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verify_store_finds_a_torn_log_tail() {
    let dir = temp_dir("torn-log");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        log.sync().unwrap();
    }
    let wal = dir.join("app").join("wal.log");
    let mut bytes = std::fs::read(&wal).unwrap();
    let whole = bytes.len();
    // Half a record, as a crash during a write leaves it.
    bytes.extend_from_slice(&[0x20, 0x00, 0x00, 0x00, 0xde, 0xad, 0xbe, 0xef]);
    bytes.extend_from_slice(b"half");
    std::fs::write(&wal, &bytes).unwrap();

    let report = verify_store(&dir).expect("the store can be verified");
    assert_eq!(report.error_count(), 1, "{report}");
    assert_eq!(report.errors[0].kind, FsckErrorKind::LogTail);
    let log = report.databases[0].log.as_ref().unwrap();
    assert!(log.torn);
    assert_eq!(
        log.valid_bytes as usize, whole,
        "the report says how much of the log is whole"
    );
    assert_eq!(log.bytes as usize, bytes.len());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verify_store_finds_a_fork_base_that_points_at_nothing() {
    let dir = temp_dir("dangling-base");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        engine.checkpoint_database("app").unwrap();
        engine.fork_database("app", "branch").unwrap();
        engine.checkpoint_all().unwrap();
        log.sync().unwrap();
    }
    // The checkpoint the branch inherits goes missing.
    let app = generations(&dir, "app");
    for generation in app {
        std::fs::remove_file(checkpoint::checkpoint_path(&dir, "app", generation)).unwrap();
    }
    let report = verify_store(&dir).expect("the store can be verified");
    assert!(!report.is_healthy());
    let kinds: Vec<FsckErrorKind> = report.errors.iter().map(|e| e.kind).collect();
    assert!(kinds.contains(&FsckErrorKind::Base), "{report}");
    let branch = report
        .databases
        .iter()
        .find(|database| database.name == "branch")
        .unwrap();
    assert_eq!(branch.base.as_ref().unwrap().source, "app");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verify_store_refuses_a_directory_it_cannot_read_at_all() {
    let missing = std::env::temp_dir().join("kryptondb-storage-hardening-missing-dir");
    let _ = std::fs::remove_dir_all(&missing);
    let error = verify_store(&missing).expect_err("a missing directory cannot be verified");
    assert_eq!(error.path(), missing.as_path());
}

#[test]
fn verify_store_reports_an_unmarked_store() {
    let dir = temp_dir("unmarked");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        log.sync().unwrap();
    }
    std::fs::remove_file(dir.join(kryptondb_storage::version::VERSION_FILE)).unwrap();
    let report = verify_store(&dir).expect("the files can still be read");
    assert_eq!(report.store_version, None);
    assert!(!report.is_healthy());
    assert!(report
        .errors
        .iter()
        .any(|error| error.kind == FsckErrorKind::Version));
    let _ = std::fs::remove_dir_all(&dir);
}
