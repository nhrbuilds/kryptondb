//! Lifecycle state across a restart: drops, branch deadlines, expiries.
//!
//! The durable mode's promise is that a restart restores what the server
//! acknowledged, and that includes what it acknowledged DELETING: a dropped
//! database that comes back, or an expired branch handed out again, is a
//! restart undoing a command the client was told had happened.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bson::doc;
use kryptondb_core::{Engine, EngineError, Log};
use kryptondb_storage::{recover_into, Durability, FileLog, FileStorage};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kryptondb-storage-safety-{}-{}",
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

#[test]
fn a_dropped_database_does_not_come_back() {
    let dir = temp_dir("drop");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        log.sync().unwrap();
        assert!(engine.drop_database("app").unwrap());
        // No flush is forced after the drop: the drop itself is the thing
        // that has to survive, not a later timer.
    }

    let engine = Engine::new();
    let report = recover_into(&dir, &engine).unwrap();
    assert!(
        report.databases.is_empty(),
        "the dropped database is not restored: {:?}",
        report.databases
    );
    assert_eq!(
        engine.count_documents("app", "users"),
        None,
        "the dropped database stays dropped"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_database_dropped_before_a_restart_is_not_reported_as_restored() {
    // The same drop, but written through a checkpoint as well: the
    // checkpoint holds the documents, so a restore that read it would
    // bring the database back even though its log was removed.
    let dir = temp_dir("drop-checkpoint");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        engine.checkpoint_database("app").unwrap();
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 2 }])
            .unwrap();
        log.sync().unwrap();
        assert!(engine.drop_database("app").unwrap());
    }

    let engine = Engine::new();
    recover_into(&dir, &engine).unwrap();
    assert_eq!(engine.count_documents("app", "users"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_branch_keeps_what_it_inherited_from_a_dropped_template() {
    let dir = temp_dir("drop-template");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents(
                "app",
                "users",
                (0..5).map(|i| doc! { "_id": i, "n": i }).collect(),
            )
            .unwrap();
        engine.checkpoint_database("app").unwrap();
        engine.fork_database("app", "branch").unwrap();
        engine
            .insert_documents("branch", "users", vec![doc! { "_id": 100 }])
            .unwrap();
        log.sync().unwrap();
        // The template goes away while the branch still inherits it: the
        // files are the branch's base, so they stay, marked as dropped.
        assert!(engine.drop_database("app").unwrap());
        // The record lives beside the databases, not inside the one it is
        // about: the drop's own removal walks that directory.
        assert!(kryptondb_storage::log::is_dropped(&dir, "app"));
    }

    let engine = Engine::new();
    let report = recover_into(&dir, &engine).unwrap();
    assert_eq!(report.databases, vec!["branch".to_string()]);
    assert_eq!(
        engine.count_documents("branch", "users"),
        Some(6),
        "the branch keeps the five it inherited and the one it wrote"
    );
    assert_eq!(engine.count_documents("app", "users"), None);

    // With the last branch gone, the dropped template's files are not
    // needed by anything and are swept away.
    {
        let (engine, log) = durable(&dir);
        recover_into(&dir, &engine).unwrap();
        assert!(engine.drop_database("branch").unwrap());
        log.sync().unwrap();
    }
    assert!(
        !dir.join("app").exists(),
        "the dropped template is cleaned up with its last branch"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_branch_whose_deadline_passed_while_down_does_not_come_back() {
    let dir = temp_dir("ttl-expired");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        engine
            .fork_database_with_ttl("app", "branch", Some(Duration::from_millis(200)))
            .unwrap();
        log.sync().unwrap();
        std::thread::sleep(Duration::from_millis(400));
    }

    // A restart attaches the log BEFORE the restore, the way the server
    // does: a branch that expired while the server was down is dropped
    // during the restart, and that drop is written down like any other.
    let mut engine = Engine::new();
    let _log = Arc::new(FileLog::open(&dir, Durability::Buffered).unwrap());
    engine.set_log(Some(_log));
    let report = recover_into(&dir, &engine).unwrap();
    assert_eq!(report.ttls, 1, "the deadline was restored");
    assert_eq!(
        report.expired,
        vec!["branch".to_string()],
        "the branch expired while the server was down"
    );
    assert_eq!(engine.count_documents("branch", "users"), None);
    assert_eq!(
        engine.count_documents("app", "users"),
        Some(1),
        "the template itself has no TTL and stays"
    );
    assert!(
        !dir.join("branch").exists(),
        "the expired branch's files are gone, not waiting for a janitor"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_idle_branch_keeps_the_time_it_had_left() {
    let dir = temp_dir("ttl-remaining");
    let granted = Duration::from_secs(4);
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        engine
            .fork_database_with_ttl("app", "branch", Some(granted))
            .unwrap();
        log.sync().unwrap();
        // Two seconds of the grant are spent before the restart.
        std::thread::sleep(Duration::from_secs(2));
    }

    let engine = Engine::new();
    let report = recover_into(&dir, &engine).unwrap();
    assert_eq!(report.ttls, 1);
    assert!(report.expired.is_empty(), "the branch still has time left");
    let remaining = engine
        .ttl_deadline("branch")
        .expect("the branch came back with a deadline")
        .saturating_duration_since(std::time::Instant::now());
    assert!(
        remaining <= Duration::from_millis(2_100),
        "the restart must not restart the clock: {remaining:?} of a {granted:?} grant is left, \
         but the branch was idle for two seconds before it"
    );
    assert!(
        remaining >= Duration::from_millis(1_200),
        "the restart must not shorten the grant either: {remaining:?} left"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ttl_index_expiry_survives_a_restart() {
    let dir = temp_dir("ttl-index");
    {
        let (engine, log) = durable(&dir);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        engine
            .insert_documents(
                "app",
                "events",
                vec![
                    doc! { "_id": 1, "at": bson::DateTime::from_millis(now - 120_000) },
                    doc! { "_id": 2, "at": bson::DateTime::from_millis(now - 60_000) },
                    doc! { "_id": 3, "at": bson::DateTime::from_millis(now) },
                ],
            )
            .unwrap();
        engine
            .create_index_full(
                "app",
                "events",
                &doc! { "at": 1 },
                None,
                Some(30),
                None,
                false,
                false,
                None,
                None,
            )
            .unwrap();
        log.sync().unwrap();
        assert_eq!(engine.reap_expired_documents(), 2, "two documents expired");
        assert_eq!(engine.count_documents("app", "events"), Some(1));
    }

    let engine = Engine::new();
    recover_into(&dir, &engine).unwrap();
    assert_eq!(
        engine.count_documents("app", "events"),
        Some(1),
        "the documents the TTL monitor deleted stay deleted"
    );
    let kept = engine
        .find_documents("app", "events", None, None, None)
        .unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].get_i32("_id").unwrap(), 3);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dropped_collection_does_not_come_back() {
    let dir = temp_dir("drop-collection");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }, doc! { "_id": 2 }])
            .unwrap();
        engine
            .insert_documents("app", "orders", vec![doc! { "_id": 1 }])
            .unwrap();
        log.sync().unwrap();
        assert!(engine.drop_collection("app", "users").unwrap());
        // The collection is written to again after the drop: a restart
        // brings back the new one and not the dropped documents.
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 9 }])
            .unwrap();
        log.sync().unwrap();
    }

    let engine = Engine::new();
    recover_into(&dir, &engine).unwrap();
    assert_eq!(
        engine.count_documents("app", "users"),
        Some(1),
        "only the document written after the drop is back"
    );
    let docs = engine
        .find_documents("app", "users", None, None, None)
        .unwrap();
    assert_eq!(docs[0].get_i32("_id").unwrap(), 9);
    assert_eq!(engine.count_documents("app", "orders"), Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_storage_error_reaches_the_caller_instead_of_being_swallowed() {
    let dir = temp_dir("disk-error");
    let (engine, log) = durable(&dir);
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    log.sync().unwrap();

    // A database whose directory cannot be created: a plain file sits
    // where its directory would go, which is what a full or vanished
    // filesystem looks like from here.
    std::fs::write(dir.join("blocked"), b"").unwrap();
    let err = engine
        .insert_documents("blocked", "users", vec![doc! { "_id": 1 }])
        .expect_err("a write the log cannot record must fail, not be acknowledged");
    assert!(
        matches!(err, EngineError::LogIo(_)),
        "the failure is the log's own: {err:?}"
    );
    assert_eq!(
        engine.count_documents("blocked", "users"),
        None,
        "nothing was written for a write the log refused"
    );

    // The disk comes back: the same write is accepted again.
    std::fs::remove_file(dir.join("blocked")).unwrap();
    engine
        .insert_documents("blocked", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    assert_eq!(engine.count_documents("blocked", "users"), Some(1));
    log.sync().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_drop_the_log_cannot_record_does_not_happen() {
    let dir = temp_dir("drop-error");
    let (engine, log) = durable(&dir);
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    log.sync().unwrap();
    // Make the RECORD of the drop impossible: the store keeps one per
    // dropped database beside them, and a file where that directory belongs
    // means the drop cannot be written down. A drop the disk did not take
    // must not happen — the removal afterwards is only the reclamation of
    // files a restart will not restore.
    let db_path = dir.join("app");
    let records = dir.join(kryptondb_storage::log::DROPPED_DIR);
    std::fs::write(&records, b"not a directory").unwrap();
    let err = engine
        .drop_database("app")
        .expect_err("a drop that cannot reach the disk must fail");
    assert!(matches!(err, EngineError::LogIo(_)), "{err:?}");
    assert!(
        engine.count_documents("app", "users").is_some(),
        "the database is still there when its drop failed"
    );
    assert!(db_path.join("wal.log").exists(), "and so are its files");
    std::fs::remove_file(&records).unwrap();
    assert!(engine.drop_database("app").unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_deadline_on_the_disk_is_never_later_than_the_one_in_memory() {
    // The invariant the durability window rests on: activity extends a
    // branch's deadline in memory, and the disk catches up on the janitor's
    // tick. So the disk may lag the memory, never lead it. A crash inside
    // that lag costs a branch part of its grant; it can never hand a branch
    // more time than it was given.
    let dir = temp_dir("ttl-slack");
    let (engine, log) = durable(&dir);
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    engine
        .set_ttl("app".to_string(), Duration::from_secs(60))
        .unwrap();
    log.sync().unwrap();
    let first = kryptondb_storage::log::read_ttl(&dir, "app")
        .unwrap()
        .expect("the deadline is written before it takes effect");

    // Activity moves the deadline forward in memory.
    std::thread::sleep(Duration::from_millis(30));
    assert!(engine.get_handle("app").is_some());
    let memory = engine
        .ttl_deadline("app")
        .expect("the branch has a deadline");
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let memory_ms = now_ms
        + memory
            .saturating_duration_since(std::time::Instant::now())
            .as_millis() as i64;

    // Both sides are a deadline truncated to the millisecond, one read from
    // the system clock when the log was written and one from `SystemTime` now
    // plus an `Instant` difference, so two truncations of the same quantity
    // can differ by a millisecond without either clock disagreeing. The
    // invariant is that the disk never leads the memory by a write; a
    // millisecond of clock rounding is not a lead.
    const CLOCK_ROUNDING_MS: i64 = 1;

    // Nothing has been written since: the disk is BEHIND the memory, which
    // is the only direction the lag may go.
    let disk = kryptondb_storage::log::read_ttl(&dir, "app")
        .unwrap()
        .unwrap();
    assert_eq!(disk, first, "no per-command write reached the disk");
    assert!(
        disk.0 <= memory_ms + CLOCK_ROUNDING_MS,
        "the disk's deadline {} leads the in-memory one {memory_ms}",
        disk.0
    );

    // The janitor's write catches the disk up, and never overshoots.
    engine.persist_ttl_deadlines().unwrap();
    log.sync().unwrap();
    let caught_up = kryptondb_storage::log::read_ttl(&dir, "app")
        .unwrap()
        .unwrap();
    assert!(
        caught_up.0 >= first.0,
        "the deadline moved forward, not back"
    );
    assert!(
        caught_up.0 <= memory_ms + CLOCK_ROUNDING_MS,
        "the persisted deadline {} leads the in-memory one {memory_ms}",
        caught_up.0
    );

    // A restart restores no more time than the branch had left.
    let before = engine
        .ttl_deadline("app")
        .unwrap()
        .saturating_duration_since(std::time::Instant::now());
    let reopened = Engine::new();
    recover_into(&dir, &reopened).unwrap();
    let after = reopened.ttl_deadline("app").expect("the branch came back");
    let after = after.saturating_duration_since(std::time::Instant::now());
    assert!(
        after <= before + Duration::from_millis(50),
        "a restart gave the branch {} where it had {before:?} left",
        after.as_millis()
    );
    let _ = std::fs::remove_dir_all(&dir);
}
