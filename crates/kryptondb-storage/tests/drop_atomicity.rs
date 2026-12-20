//! A drop, and what a crash in the middle of one leaves behind.
//!
//! A drop is a recursive unlink, and an unlink is not a logged operation:
//! there is no record of it to replay. The store's answer is a record that
//! is durable BEFORE the first file goes, so the two states a restart can
//! find are "the database" and "no database", and never the third one the
//! campaign caught — catalogs still on the disk, documents and checkpoints
//! gone.
//!
//! The same record is what makes a drop tolerate the writers that share its
//! directory: a checkpoint renaming a file in, a branch deadline being
//! rewritten. The walk reports those as "Directory not empty"; with the
//! record already durable, that is the reclamation of files, not the
//! failure of the drop.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use bson::doc;
use kryptondb_core::Engine;
use kryptondb_storage::log::{is_dropped, sweep_dropped};
use kryptondb_storage::{recover_into, Durability, FileLog, FileStorage};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kryptondb-storage-drop-{}-{}",
        name,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn durable(dir: &Path) -> (Engine, Arc<FileLog>) {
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

fn seed(engine: &Engine, db: &str) {
    engine
        .insert_documents(
            db,
            "c0",
            (0..50)
                .map(|i| doc! { "_id": i, "v": i })
                .collect::<Vec<_>>(),
        )
        .unwrap();
    engine
        .insert_documents(
            db,
            "c1",
            (0..50)
                .map(|i| doc! { "_id": i, "v": i })
                .collect::<Vec<_>>(),
        )
        .unwrap();
    engine.checkpoint_database(db).unwrap();
}

fn documents(engine: &Engine, db: &str, coll: &str) -> usize {
    engine.count_documents(db, coll).unwrap_or(0)
}

/// The state a crash in the middle of an unlink leaves: the record is on
/// the disk, some of the files are gone, and the catalogs are the ones that
/// survived.
#[test]
fn a_drop_interrupted_after_its_record_recovers_as_dropped() {
    let dir = temp_dir("interrupted");
    {
        let (engine, _log) = durable(&dir);
        seed(&engine, "app");
        let _ = engine;
    }
    let db_dir = dir.join("app");
    // The record first, then a partial removal — the order the store uses
    // and the state a kill leaves when it lands inside the walk.
    std::fs::create_dir_all(dir.join("%dropped")).unwrap();
    std::fs::write(dir.join("%dropped").join("app"), b"dropped").unwrap();
    std::fs::remove_file(db_dir.join("wal.log")).unwrap();
    for entry in std::fs::read_dir(&db_dir).unwrap().flatten() {
        let name = entry.file_name();
        let name = name.to_str().unwrap();
        if name.starts_with("checkpoint.") {
            std::fs::remove_file(entry.path()).unwrap();
        }
    }

    let engine = reopen(&dir);
    assert!(
        !engine.list_databases().contains(&"app".to_string()),
        "a database whose drop was recorded is not restored"
    );
    assert!(
        !db_dir.exists(),
        "the recovery finishes the removal it found"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The other side of the same crash: killed before the record, the drop did
/// not happen, and the database comes back whole.
#[test]
fn a_drop_interrupted_before_its_record_recovers_as_the_database() {
    let dir = temp_dir("before-record");
    {
        let (engine, _log) = durable(&dir);
        seed(&engine, "app");
        let _ = engine;
    }
    let engine = reopen(&dir);
    assert!(engine.list_databases().contains(&"app".to_string()));
    assert_eq!(documents(&engine, "app", "c0"), 50);
    assert_eq!(documents(&engine, "app", "c1"), 50);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A fork's base IS the parent's files, so a drop of the parent keeps them
/// and refuses to restore the parent itself.
#[test]
fn a_drop_keeps_the_files_a_fork_names() {
    let dir = temp_dir("pinned");
    {
        let (engine, _log) = durable(&dir);
        seed(&engine, "app");
        engine.fork_database("app", "branch").unwrap();
        assert!(engine.drop_database("app").unwrap());
        let parent = dir.join("app");
        assert!(is_dropped(&dir, "app"), "the parent is marked dropped");
        assert!(
            parent.join("wal.log").exists()
                || std::fs::read_dir(&parent).unwrap().flatten().any(|e| e
                    .file_name()
                    .to_str()
                    .unwrap()
                    .starts_with("checkpoint.")),
            "the files a fork's base points at are kept"
        );
    }
    let engine = reopen(&dir);
    let names = engine.list_databases();
    assert!(
        !names.contains(&"app".to_string()),
        "the parent stays dropped"
    );
    assert!(names.contains(&"branch".to_string()), "the fork comes back");
    assert_eq!(documents(&engine, "branch", "c0"), 50);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The sweep takes the parent, and its record with it, once the last fork
/// naming it is gone.
#[test]
fn the_parent_leaves_with_the_last_fork_that_needed_it() {
    let dir = temp_dir("sweep");
    {
        let (engine, _log) = durable(&dir);
        seed(&engine, "app");
        engine.fork_database("app", "branch").unwrap();
        engine.drop_database("app").unwrap();
    }
    assert!(dir.join("app").exists());
    let engine = reopen(&dir);
    engine.drop_database("branch").unwrap();
    sweep_dropped(&dir);
    assert!(
        !dir.join("app").exists(),
        "the parent goes with its last fork"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A writer that keeps renaming files into the directory — what the
/// checkpoint does — makes the walk report "Directory not empty". The drop
/// is already recorded by then, so it must succeed and the store must end
/// up without the database.
#[test]
fn a_drop_tolerates_a_writer_in_its_directory() {
    let dir = temp_dir("writer");
    {
        let (engine, _log) = durable(&dir);
        seed(&engine, "app");
        let target = dir.join("app");
        let stop = Arc::new(AtomicBool::new(false));
        let writer = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut n = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    // The checkpoint's own shape: a temporary that is
                    // renamed into place.
                    let tmp = target.join(format!("checkpoint.{n:016x}.tmp"));
                    if std::fs::write(&tmp, b"x").is_err() {
                        break;
                    }
                    if std::fs::rename(&tmp, target.join(format!("checkpoint.{n:016x}.ckpt")))
                        .is_err()
                    {
                        break;
                    }
                    n += 1;
                }
            })
        };
        let dropped = engine.drop_database("app");
        stop.store(true, Ordering::Relaxed);
        writer.join().unwrap();
        assert!(
            dropped.unwrap(),
            "the drop is not refused by a concurrent writer"
        );
        assert!(
            !engine.list_databases().contains(&"app".to_string()),
            "the database left the engine"
        );
    }
    // Whatever the writer left behind is marked, and the sweep collects it.
    sweep_dropped(&dir);
    let engine = reopen(&dir);
    assert!(!engine.list_databases().contains(&"app".to_string()));
    assert!(
        !dir.join("app").exists(),
        "no part of the dropped database survives the start"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A fork creates its branch directory before it records the base, so a
/// fork killed in between leaves an empty one. It must not come back as a
/// database: a branch that is registered makes a later connect to the same
/// `template__token` name skip the fork and hand the client nothing.
#[test]
fn an_empty_branch_directory_is_not_a_branch_after_a_restart() {
    let dir = temp_dir("empty-branch");
    {
        let (engine, _log) = durable(&dir);
        seed(&engine, "tpl");
        engine.fork_database("tpl", "tpl__tok").unwrap();
        let _ = engine;
    }
    // The state an interrupted fork leaves: the directory, no base.
    std::fs::remove_file(dir.join("tpl__tok").join("base")).unwrap();
    let engine = reopen(&dir);
    let names = engine.list_databases();
    assert!(
        names.contains(&"tpl".to_string()),
        "the template is still there"
    );
    assert!(
        !names.contains(&"tpl__tok".to_string()),
        "an interrupted fork is not a database"
    );
    assert!(
        !dir.join("tpl__tok").exists(),
        "the leftover directory is removed"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A branch deadline written for a database a drop had just removed used to
/// CREATE the directory again, one holding nothing but `ttl`. It must not,
/// and a directory that already ends up like that must not survive a start.
#[test]
fn a_deadline_never_creates_a_database_directory() {
    let dir = temp_dir("ttl");
    {
        let (engine, _log) = durable(&dir);
        seed(&engine, "app");
        let _ = engine;
    }
    kryptondb_storage::log::write_ttl(&dir, "gone", 1, 1).unwrap();
    assert!(
        !dir.join("gone").exists(),
        "a deadline does not invent its database"
    );

    // The shape the old behaviour left behind.
    let orphan = dir.join("app__stale");
    std::fs::create_dir_all(&orphan).unwrap();
    kryptondb_storage::log::write_ttl(&dir, "app__stale", 1, 1).unwrap();
    assert!(orphan.join("ttl").exists());

    let engine = reopen(&dir);
    assert!(engine.list_databases().contains(&"app".to_string()));
    assert!(!engine.list_databases().contains(&"app__stale".to_string()));
    assert!(
        !orphan.exists(),
        "a directory holding only a deadline is removed"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_record_directory_survives_the_orphan_sweep() {
    let dir = temp_dir("record-dir");
    let records = dir.join("%dropped");
    std::fs::create_dir_all(&records).unwrap();
    kryptondb_storage::log::sweep_orphan_dirs(&dir);
    assert!(records.exists(), "the records directory is not a leftover");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A record write is not atomic with its own sweep: while this thread
/// renames its temporary into place, another drop's sweep walks the same
/// directory. A sweep that takes a temporary for a record removes the very
/// file the writer is about to rename, and the drop then fails with "No such
/// file or directory" — a drop the disk never recorded, refused because
/// nothing was wrong with it.
#[test]
fn a_sweep_leaves_a_record_write_in_flight_alone() {
    let dir = temp_dir("in-flight-record");
    {
        let (engine, _log) = durable(&dir);
        seed(&engine, "app");
        let _ = engine;
    }
    let records = dir.join("%dropped");
    std::fs::create_dir_all(&records).unwrap();
    let in_flight = records.join(".app.999.1.tmp");
    std::fs::write(&in_flight, b"dropped").unwrap();
    sweep_dropped(&dir);
    assert!(
        in_flight.exists(),
        "a record write in flight is not a record"
    );
    // The record itself is still swept when its database is gone.
    std::fs::write(records.join("gone"), b"dropped").unwrap();
    sweep_dropped(&dir);
    assert!(
        !records.join("gone").exists(),
        "a record with no database goes"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
