//! H15 off-lock CoW checkpoint snapshot tests under concurrent writes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use bson::doc;
use kryptondb_core::{Engine, Log};
use kryptondb_storage::{recover_into, Durability, FileLog, FileStorage};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kryptondb-step3b-h15-{}-{}",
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
    let storage = Arc::new(FileStorage::new(dir.to_path_buf(), log.clone()));
    let mut engine = Engine::with_log(log.clone());
    engine.set_storage(Some(storage));
    (engine, log)
}

fn reopen(dir: &Path) -> Engine {
    let (engine, _log) = durable(dir);
    recover_into(dir, &engine).unwrap();
    engine
}

#[test]
fn h15_off_lock_checkpoint_preserves_concurrent_writes_and_skips_unchanged() {
    let dir = temp_dir("concurrent");
    let total_written = {
        let (engine, log) = durable(&dir);
        let engine = Arc::new(engine);
        let seed: Vec<_> = (0..4_000_i64)
            .map(|i| doc! { "_id": i, "payload": "x".repeat(120) })
            .collect();
        engine.insert_documents("app", "items", seed).unwrap();
        engine
            .create_index("app", "items", &doc! { "payload": 1_i32 })
            .unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let written = Arc::new(AtomicUsize::new(0));
        let ew = Arc::clone(&engine);
        let sw = Arc::clone(&stop);
        let wc = Arc::clone(&written);
        let writer = std::thread::spawn(move || {
            let mut id = 10_000_i64;
            while !sw.load(Ordering::Relaxed) && id < 10_400 {
                ew.insert_documents(
                    "app",
                    "items",
                    vec![doc! { "_id": id, "payload": format!("concurrent-{id}") }],
                )
                .unwrap();
                id += 1;
                wc.fetch_add(1, Ordering::Relaxed);
            }
        });

        // Run checkpoints while writes land concurrently off-lock.
        engine.checkpoint_database("app").unwrap();
        engine.checkpoint_database("app").unwrap();

        stop.store(true, Ordering::Relaxed);
        writer.join().unwrap();

        // Final idle checkpoint, followed by an unchanged no-op checkpoint.
        engine.checkpoint_database("app").unwrap();
        let gen_before = kryptondb_storage::checkpoint::latest(&dir, "app")
            .unwrap()
            .unwrap()
            .0;
        engine.checkpoint_database("app").unwrap();
        let gen_after = kryptondb_storage::checkpoint::latest(&dir, "app")
            .unwrap()
            .unwrap()
            .0;
        assert_eq!(
            gen_before, gen_after,
            "unchanged database must skip redundant checkpoint write"
        );
        log.sync().unwrap();
        4_000 + written.load(Ordering::Relaxed)
    };

    // Reopen from disk and confirm every single pre- and concurrent write survived.
    let reopened = reopen(&dir);
    assert_eq!(
        reopened.count_documents("app", "items"),
        Some(total_written)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
