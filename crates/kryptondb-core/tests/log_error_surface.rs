//! What the engine does when the durable log cannot record a write.
//!
//! A log that cannot record a write makes no promise, so the command that
//! asked for it has to fail: an acknowledged write the log never saw is a
//! write a restart loses without the client ever knowing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use bson::doc;
use kryptondb_core::journal::{CollectionLog, JournalOp, Log};
use kryptondb_core::{Engine, EngineError};

/// A log that records nothing and can be switched between healthy and
/// failing, the way a disk fills up and comes back.
struct FlakyLog {
    broken: AtomicBool,
}

struct FlakyHandle;

impl CollectionLog for FlakyHandle {
    fn append(&self, _op: &JournalOp) {}
}

impl Log for FlakyLog {
    fn collection(&self, _db: &str, _coll: &str) -> Arc<dyn CollectionLog> {
        Arc::new(FlakyHandle)
    }

    fn sync(&self) -> std::io::Result<()> {
        self.check("")
    }

    fn check(&self, _db: &str) -> std::io::Result<()> {
        if self.broken.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("no space left on device"));
        }
        Ok(())
    }

    fn drop_database(&self, db: &str) -> std::io::Result<()> {
        self.check(db)
    }

    fn set_ttl(&self, db: &str, _deadline_ms: i64, _duration_ms: i64) -> std::io::Result<()> {
        self.check(db)
    }

    fn catalog(&self, db: &str, _coll: &str, _meta: &bson::Document) -> std::io::Result<()> {
        self.check(db)
    }

    fn rename_collection(
        &self,
        from_db: &str,
        _from_coll: &str,
        _to_db: &str,
        _to_coll: &str,
    ) -> std::io::Result<()> {
        self.check(from_db)
    }

    fn database_state(&self, db: &str, _state: &bson::Document) -> std::io::Result<()> {
        self.check(db)
    }
}

fn engine_with(log: Arc<dyn Log>) -> Engine {
    let mut engine = Engine::new();
    engine.set_log(Some(log));
    engine
}

fn is_log_io<T: std::fmt::Debug>(result: Result<T, EngineError>) -> bool {
    matches!(result, Err(EngineError::LogIo(_)))
}

#[test]
fn a_write_the_log_cannot_record_fails_every_write_path() {
    let log = Arc::new(FlakyLog {
        broken: AtomicBool::new(false),
    });
    let engine = engine_with(Arc::clone(&log) as Arc<dyn Log>);
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();

    log.broken.store(true, Ordering::Relaxed);
    assert!(is_log_io(engine.insert_documents(
        "app",
        "users",
        vec![doc! { "_id": 2 }]
    )));
    assert!(is_log_io(engine.update_documents(
        "app",
        "users",
        &doc! { "_id": 1 },
        &doc! { "$set": { "n": 1 } },
        false,
        false,
    )));
    assert!(is_log_io(engine.delete_documents(
        "app",
        "users",
        &doc! { "_id": 1 },
        None
    )));
    assert!(is_log_io(engine.create_index(
        "app",
        "users",
        &doc! { "n": 1 }
    )));
    assert!(is_log_io(engine.drop_database("app")));
    assert!(is_log_io(
        engine.set_ttl("app".to_string(), std::time::Duration::from_secs(60))
    ));
    assert_eq!(
        engine.count_documents("app", "users"),
        Some(1),
        "the failed writes did not change the store"
    );

    // The disk comes back and the same commands are accepted again.
    log.broken.store(false, Ordering::Relaxed);
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 2 }])
        .unwrap();
    assert_eq!(engine.count_documents("app", "users"), Some(2));
    assert!(engine.drop_database("app").unwrap());
}

#[test]
fn the_disposable_mode_has_no_log_to_fail() {
    // No log attached: the check is one `Option` test and every write
    // path behaves exactly as it did before the durable mode existed.
    let engine = Engine::new();
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    engine.check_log("app").unwrap();
    assert!(engine.drop_database("app").unwrap());
}

#[test]
fn a_log_that_keeps_the_default_lifecycle_hooks_makes_them_no_ops() {
    // A log that does not override the lifecycle hooks (an embedder's own
    // log) still lets drops and deadlines work: the defaults are no-ops,
    // not failures.
    struct PlainLog;
    impl Log for PlainLog {
        fn collection(&self, _db: &str, _coll: &str) -> Arc<dyn CollectionLog> {
            Arc::new(FlakyHandle)
        }
        fn sync(&self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let engine = engine_with(Arc::new(PlainLog));
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    engine
        .set_ttl("app".to_string(), std::time::Duration::from_secs(60))
        .unwrap();
    assert!(engine.drop_database("app").unwrap());
}

#[test]
fn a_catalog_the_log_cannot_record_fails_the_command_that_changed_it() {
    // A createIndex the log never recorded is an index a restart drops: the
    // client that was told the index exists has been told something untrue,
    // and the command can still say no.
    let log = Arc::new(FlakyLog {
        broken: AtomicBool::new(false),
    });
    let engine = engine_with(Arc::clone(&log) as Arc<dyn Log>);
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1, "n": 1 }])
        .unwrap();
    log.broken.store(true, Ordering::Relaxed);

    assert!(is_log_io(engine.create_index(
        "app",
        "users",
        &doc! { "n": 1 }
    )));
    let names: Vec<String> = engine
        .list_indexes("app", "users")
        .into_iter()
        .map(|i| i.name)
        .collect();
    assert_eq!(names, vec!["_id_"], "the index was not created either");
    assert!(is_log_io(engine.create_index(
        "app",
        "fresh",
        &doc! { "n": 1 }
    )));

    log.broken.store(false, Ordering::Relaxed);
    engine
        .create_index("app", "users", &doc! { "n": 1 })
        .unwrap();
    assert_eq!(engine.list_indexes("app", "users").len(), 2);
}

#[test]
fn a_pin_or_a_seal_the_log_cannot_record_does_not_take() {
    // A pin a restart forgot is a database the janitor drops, and a seal a
    // restart forgot is a template that becomes writable. Neither may be
    // acknowledged when the disk did not take it.
    let log = Arc::new(FlakyLog {
        broken: AtomicBool::new(false),
    });
    let engine = engine_with(Arc::clone(&log) as Arc<dyn Log>);
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    log.broken.store(true, Ordering::Relaxed);

    assert!(is_log_io(engine.pin_database("app")));
    assert!(!engine.is_pinned("app"), "the pin did not take");
    assert!(is_log_io(engine.seal_database("app")));
    assert!(!engine.is_sealed("app"), "the seal did not take");
    assert!(is_log_io(engine.set_db_memory_limit("app", 1_048_576)));
    assert_eq!(
        engine.db_memory_limit_for("app"),
        None,
        "the ceiling did not take"
    );
    assert!(is_log_io(
        engine.set_ttl("app".to_string(), std::time::Duration::from_secs(60))
    ));

    log.broken.store(false, Ordering::Relaxed);
    assert!(engine.pin_database("app").unwrap());
    assert!(engine.is_pinned("app"));
}

#[test]
fn a_release_grace_the_log_cannot_record_does_not_arm() {
    let log = Arc::new(FlakyLog {
        broken: AtomicBool::new(false),
    });
    let engine = engine_with(Arc::clone(&log) as Arc<dyn Log>);
    engine
        .insert_documents("app__tok", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    engine
        .set_ttl("app__tok".to_string(), std::time::Duration::from_secs(60))
        .unwrap();
    log.broken.store(true, Ordering::Relaxed);
    assert!(is_log_io(engine.schedule_grace(
        "app__tok",
        std::time::Duration::from_millis(1)
    )));
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert!(
        engine.grace_expired().is_empty(),
        "a grace the disk refused is not armed in memory either"
    );
}

#[test]
fn a_rename_the_log_cannot_record_does_not_happen() {
    let log = Arc::new(FlakyLog {
        broken: AtomicBool::new(false),
    });
    let engine = engine_with(Arc::clone(&log) as Arc<dyn Log>);
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    log.broken.store(true, Ordering::Relaxed);
    assert!(is_log_io(
        engine.rename_collection("app", "users", "app", "people", false)
    ));
    assert_eq!(
        engine.count_documents("app", "users"),
        Some(1),
        "the source is still where it was"
    );
    assert_eq!(engine.count_documents("app", "people"), None);
}

#[test]
fn a_view_the_log_cannot_record_is_not_created() {
    let log = Arc::new(FlakyLog {
        broken: AtomicBool::new(false),
    });
    let engine = engine_with(Arc::clone(&log) as Arc<dyn Log>);
    engine
        .insert_documents("app", "users", vec![doc! { "_id": 1 }])
        .unwrap();
    log.broken.store(true, Ordering::Relaxed);
    assert!(is_log_io(engine.create_view(
        "app",
        "v",
        "users".into(),
        vec![],
        None
    )));
    assert!(!engine.is_view("app", "v"), "the view did not take");

    // And a drop the log refuses leaves the view in place.
    log.broken.store(false, Ordering::Relaxed);
    engine
        .create_view("app", "v", "users".into(), vec![], None)
        .unwrap();
    assert!(engine.is_view("app", "v"));
    log.broken.store(true, Ordering::Relaxed);
    assert!(is_log_io(engine.drop_view("app", "v")));
    assert!(
        engine.is_view("app", "v"),
        "the view the log could not drop is still a view"
    );
}
