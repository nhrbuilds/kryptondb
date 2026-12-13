//! The catalog and the branch's process state across a restart.
//!
//! A restart must bring back what the server acknowledged, and that includes
//! what it acknowledged CHANGING: an index dropped a moment before the crash
//! is gone, a view is still a view, and a renamed collection is at its new
//! name. The other half of the same promise is the branch's lifetime state: a
//! pinned database is still never dropped, a sealed template is still
//! read-only, and a branch keeps the memory ceiling and the grace deadline it
//! was given.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bson::doc;
use kryptondb_core::{Engine, Log};
use kryptondb_storage::{recover_into, Durability, FileLog, FileStorage};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kryptondb-storage-catalog-{}-{}",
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

/// Reopen the same data directory the way a restart does, still wired the
/// way the server wires it, so a test can go on writing after the restart.
fn reopen(dir: &PathBuf) -> (Engine, Arc<FileLog>) {
    let (engine, log) = durable(dir);
    recover_into(dir, &engine).unwrap();
    (engine, log)
}

/// The same restart, read-only.
fn restart(dir: &PathBuf) -> Engine {
    reopen(dir).0
}

/// A collection's index names, as `listIndexes` reports them.
fn index_names(engine: &Engine, db: &str, coll: &str) -> Vec<String> {
    let mut names: Vec<String> = engine
        .list_indexes(db, coll)
        .into_iter()
        .map(|i| i.name)
        .collect();
    names.sort();
    names
}

#[test]
fn a_dropped_index_stays_dropped() {
    let dir = temp_dir("drop-index");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1, "email": "a@b.c" }])
            .unwrap();
        engine
            .create_index("app", "users", &doc! { "email": 1 })
            .unwrap();
        engine
            .create_index("app", "users", &doc! { "n": 1 })
            .unwrap();
        assert_eq!(index_names(&engine, "app", "users").len(), 3);
        engine
            .drop_index("app", "users", &bson::Bson::String("n_1".into()))
            .unwrap();
        assert_eq!(
            index_names(&engine, "app", "users"),
            vec!["_id_", "email_1"]
        );
        log.sync().unwrap();
    }
    let engine = restart(&dir);
    assert_eq!(
        index_names(&engine, "app", "users"),
        vec!["_id_", "email_1"],
        "the dropped index is gone and the kept one is still there"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_view_survives_a_restart() {
    let dir = temp_dir("view");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents(
                "app",
                "users",
                (0..4)
                    .map(|i| doc! { "_id": i, "active": i % 2 == 0 })
                    .collect(),
            )
            .unwrap();
        engine
            .create_view(
                "app",
                "actives",
                "users".into(),
                vec![doc! { "$match": { "active": true } }],
                None,
            )
            .unwrap();
        assert!(engine.is_view("app", "actives"));
        log.sync().unwrap();
    }
    let engine = restart(&dir);
    assert!(
        engine.is_view("app", "actives"),
        "a view is still a view after a restart"
    );
    let spec = engine
        .view_spec_of("app", "actives", None)
        .expect("the view's definition came back");
    assert_eq!(spec.view_on, "users");
    assert_eq!(spec.pipeline, vec![doc! { "$match": { "active": true } }]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dropped_view_stays_dropped() {
    let dir = temp_dir("drop-view");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        engine
            .create_view("app", "v", "users".into(), vec![], None)
            .unwrap();
        // A second view survives: without it a restart that lost the whole
        // catalog would look like a restart that dropped the right row.
        engine
            .create_view("app", "keep", "users".into(), vec![], None)
            .unwrap();
        assert!(engine.drop_view("app", "v").unwrap());
        assert!(!engine.is_view("app", "v"));
        log.sync().unwrap();
    }
    let engine = restart(&dir);
    assert!(
        !engine.is_view("app", "v"),
        "a dropped view does not come back"
    );
    assert!(
        engine.is_view("app", "keep"),
        "the view next to it is untouched"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_renamed_collection_is_at_its_new_name_after_a_restart() {
    let dir = temp_dir("rename");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", (0..3).map(|i| doc! { "_id": i }).collect())
            .unwrap();
        engine
            .create_index("app", "users", &doc! { "n": 1 })
            .unwrap();
        engine
            .rename_collection("app", "users", "app", "people", false)
            .unwrap();
        log.sync().unwrap();
    }
    let engine = restart(&dir);
    assert_eq!(
        engine.count_documents("app", "users"),
        None,
        "the old name is gone"
    );
    assert_eq!(
        engine.count_documents("app", "people"),
        Some(3),
        "the documents are at the new name"
    );
    assert_eq!(
        index_names(&engine, "app", "people"),
        vec!["_id_", "n_1"],
        "the indexes move with the collection"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rename_onto_an_existing_collection_drops_the_target_across_a_restart() {
    let dir = temp_dir("rename-drop-target");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }, doc! { "_id": 2 }])
            .unwrap();
        engine
            .insert_documents("app", "people", vec![doc! { "_id": 99 }])
            .unwrap();
        engine
            .rename_collection("app", "users", "app", "people", true)
            .unwrap();
        log.sync().unwrap();
    }
    let engine = restart(&dir);
    assert_eq!(engine.count_documents("app", "people"), Some(2));
    assert_eq!(
        engine
            .find_documents("app", "people", Some(&doc! { "_id": 99 }), None, None)
            .unwrap()
            .len(),
        0,
        "the dropped target's document does not come back"
    );
    assert_eq!(engine.count_documents("app", "users"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_collection_renamed_across_databases_is_at_its_new_name() {
    let dir = temp_dir("rename-cross");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", (0..3).map(|i| doc! { "_id": i }).collect())
            .unwrap();
        engine
            .create_index("app", "users", &doc! { "n": 1 })
            .unwrap();
        engine
            .rename_collection("app", "users", "archive", "users", false)
            .unwrap();
        log.sync().unwrap();
    }
    let engine = restart(&dir);
    assert_eq!(engine.count_documents("app", "users"), None);
    assert_eq!(engine.count_documents("archive", "users"), Some(3));
    assert_eq!(
        index_names(&engine, "archive", "users"),
        vec!["_id_", "n_1"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_capped_collection_does_not_resurrect_an_evicted_document() {
    let dir = temp_dir("capped");
    {
        let (engine, log) = durable(&dir);
        engine
            .create_collection("app", "log", Some((512, Some(3))), None)
            .unwrap();
        for i in 0..10 {
            engine
                .insert_documents("app", "log", vec![doc! { "_id": i }])
                .unwrap();
        }
        assert_eq!(engine.count_documents("app", "log"), Some(3));
        log.sync().unwrap();
    }
    let engine = restart(&dir);
    assert_eq!(
        engine.count_documents("app", "log"),
        Some(3),
        "the evicted documents stay evicted"
    );
    assert_eq!(
        engine
            .find_documents("app", "log", Some(&doc! { "_id": 0 }), None, None)
            .unwrap()
            .len(),
        0,
        "the first document was evicted and does not come back"
    );
    assert_eq!(
        engine
            .find_documents("app", "log", Some(&doc! { "_id": 9 }), None, None)
            .unwrap()
            .len(),
        1
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_pin_survives_a_restart() {
    let dir = temp_dir("pin");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        assert!(engine.pin_database("app").unwrap());
        log.sync().unwrap();
    }
    let engine = restart(&dir);
    assert!(
        engine.is_pinned("app"),
        "a pinned database is still pinned: the janitor must not drop it"
    );
    // A TTL that has long passed does not take a pinned database away.
    engine
        .set_ttl("app".to_string(), Duration::from_millis(1))
        .unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert!(engine.reap_expired_ttl().is_empty());
    assert_eq!(engine.count_documents("app", "users"), Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_sealed_template_is_still_sealed() {
    let dir = temp_dir("seal");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        assert!(engine.seal_database("app").unwrap());
        log.sync().unwrap();
    }
    let engine = restart(&dir);
    assert!(
        engine.is_sealed("app"),
        "a sealed template is still read-only after a restart"
    );
    assert!(
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 2 }])
            .is_err(),
        "the sealed template refuses the write"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_branch_keeps_the_memory_ceiling_it_was_given() {
    let dir = temp_dir("limit");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app__tok", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        engine.set_db_memory_limit("app__tok", 1_048_576).unwrap();
        log.sync().unwrap();
    }
    let engine = restart(&dir);
    assert_eq!(
        engine.db_memory_limit_for("app__tok"),
        Some(1_048_576),
        "the branch keeps the ceiling its session was granted"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_grace_deadline_survives_a_restart_and_only_ever_shortens_a_branch() {
    let dir = temp_dir("grace");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app__tok", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        engine
            .set_ttl("app__tok".to_string(), Duration::from_secs(600))
            .unwrap();
        // The session ended: the branch is released, and its grace is what
        // decides when it goes.
        engine
            .schedule_grace("app__tok", Duration::from_millis(200))
            .unwrap();
        log.sync().unwrap();
        assert!(engine.grace_expired().is_empty());
    }
    std::thread::sleep(Duration::from_millis(300));
    let engine = restart(&dir);
    assert_eq!(
        engine.grace_expired(),
        vec!["app__tok".to_string()],
        "the grace deadline that passed while the server was down still passed"
    );
    assert_eq!(engine.count_documents("app__tok", "users"), Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_converted_capped_collection_does_not_resurrect_what_it_evicted() {
    // The collection was restored from a checkpoint, so it carries no log
    // handle of its own: the conversion has to attach one, or the documents
    // it evicts are acknowledged as gone and then come back.
    let dir = temp_dir("convert-capped");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "log", (0..10).map(|i| doc! { "_id": i }).collect())
            .unwrap();
        engine.checkpoint_database("app").unwrap();
        log.sync().unwrap();
    }
    {
        let (engine, log) = reopen(&dir);
        engine
            .convert_to_capped("app", "log", 512, Some(3))
            .unwrap();
        assert_eq!(engine.count_documents("app", "log"), Some(3));
        log.sync().unwrap();
    }
    let engine = restart(&dir);
    assert_eq!(
        engine.count_documents("app", "log"),
        Some(3),
        "the conversion's evictions stay evicted"
    );
    assert_eq!(
        engine
            .find_documents("app", "log", Some(&doc! { "_id": 0 }), None, None)
            .unwrap()
            .len(),
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_restart_does_not_restore_what_was_never_durable() {
    // The contract, stated so it cannot drift by accident. A restart restores
    // the STORE: documents, catalogs, deadlines, pins, seals, ceilings. It
    // does not restore the PROCESS: sessions, cursors and in-flight
    // transactions live in the server that served them, and a client that
    // reconnects to a restarted server is a new client with new ones.
    //
    // This is not a gap to close. Cursors hold a position in a result set and
    // a transaction holds locks and uncommitted writes; neither has an owner
    // once its connection is gone, so persisting them would resurrect handles
    // no client can ever name again — the opposite of durability.
    let dir = temp_dir("process-state");
    {
        let (engine, log) = durable(&dir);
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        // A snapshot session pins a database state for its reads.
        engine.start_session("s1".to_string(), &["app"]).unwrap();
        assert!(engine.session_snapshot("s1", "app").is_some());
        // An open transaction holds writes that were never committed.
        engine.begin_transaction("s1", 1).unwrap();
        assert!(engine.transaction_for("s1", 1).is_ok());
        log.sync().unwrap();
    }
    let engine = restart(&dir);
    assert!(
        engine.session_snapshot("s1", "app").is_none(),
        "a session's pinned snapshot does not survive the server that served it"
    );
    assert!(
        engine.transaction_for("s1", 1).is_err(),
        "an in-flight transaction does not survive the server that ran it"
    );
    // The durable store did survive it.
    assert_eq!(engine.count_documents("app", "users"), Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}
