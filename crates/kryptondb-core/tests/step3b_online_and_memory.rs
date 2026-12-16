//! Step 3B integration tests:
//! - H13 online CoW index builds under concurrent reads/writes and duplicate-key rejection
//! - Deliverable 7 `--mem-limit-db` accounting for `indexBytes` and `textPostingsBytes`

use bson::{doc, Bson};
use kryptondb_core::{Engine, EngineError};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

#[test]
fn h13_online_index_build_catches_up_concurrent_writes_and_does_not_block_reads() {
    let engine = Arc::new(Engine::new());
    let seed: Vec<_> = (0..15_000_i64)
        .map(|i| doc! { "_id": i, "k": i % 500, "v": format!("val-{i}") })
        .collect();
    engine.insert_documents("db", "c", seed).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let reads_done = Arc::new(AtomicUsize::new(0));
    let writes_done = Arc::new(AtomicUsize::new(0));

    let e_read = Arc::clone(&engine);
    let stop_r = Arc::clone(&stop);
    let reads_c = Arc::clone(&reads_done);
    let reader = std::thread::spawn(move || {
        while !stop_r.load(Ordering::Relaxed) {
            let docs = e_read
                .find_documents("db", "c", Some(&doc! { "_id": 42_i64 }), Some(1), None)
                .unwrap();
            assert_eq!(docs.len(), 1);
            reads_c.fetch_add(1, Ordering::Relaxed);
        }
    });

    let e_write = Arc::clone(&engine);
    let stop_w = Arc::clone(&stop);
    let writes_c = Arc::clone(&writes_done);
    let writer = std::thread::spawn(move || {
        let mut next_id = 20_000_i64;
        while !stop_w.load(Ordering::Relaxed) && next_id < 20_500 {
            e_write
                .insert_documents(
                    "db",
                    "c",
                    vec![doc! { "_id": next_id, "k": 777_i64, "v": "concurrent" }],
                )
                .unwrap();
            next_id += 1;
            writes_c.fetch_add(1, Ordering::Relaxed);
        }
    });

    // Build secondary index online while reader and writer are active.
    engine
        .create_index_full_with_text(
            "db",
            "c",
            &doc! { "k": 1_i32 },
            Some("k_1".into()),
            None,
            None,
            false,
            false,
            None,
            None,
            None,
        )
        .unwrap();

    stop.store(true, Ordering::Relaxed);
    reader.join().unwrap();
    writer.join().unwrap();

    let inserted = writes_done.load(Ordering::Relaxed);
    assert!(
        reads_done.load(Ordering::Relaxed) > 0,
        "reader made progress"
    );

    // Verify the index reflects every concurrent write AND every seeded doc.
    let plan = engine
        .explain_find_in("db", "c", Some(&doc! { "k": 777_i64 }), None)
        .unwrap();
    assert_eq!(plan.index_name.as_deref(), Some("k_1"));
    assert_eq!(plan.n_returned, inserted);

    let via_idx = engine
        .find_all_documents_in("db", "c", Some(&doc! { "k": 777_i64 }), None)
        .unwrap();
    assert_eq!(via_idx.len(), inserted);

    let via_idx_seed = engine
        .find_all_documents_in("db", "c", Some(&doc! { "k": 123_i64 }), None)
        .unwrap();
    assert_eq!(via_idx_seed.len(), 15_000 / 500);
}

#[test]
fn h13_online_unique_index_build_rejects_concurrent_duplicate_cleanly() {
    let engine = Arc::new(Engine::new());
    let seed: Vec<_> = (0..10_000_i64).map(|i| doc! { "_id": i, "u": i }).collect();
    engine.insert_documents("db", "c", seed).unwrap();

    let e_dup = Arc::clone(&engine);
    let injector = std::thread::spawn(move || {
        e_dup
            .insert_documents("db", "c", vec![doc! { "_id": 99_999_i64, "u": 5_000_i64 }])
            .unwrap();
    });
    injector.join().unwrap();

    let err = engine
        .create_index_full_with_text(
            "db",
            "c",
            &doc! { "u": 1_i32 },
            Some("u_1".into()),
            None,
            None,
            true,
            false,
            None,
            None,
            None,
        )
        .unwrap_err();
    assert!(
        matches!(err, EngineError::DuplicateKeyIndex { .. }),
        "expected DuplicateKeyIndex, got {err:?}"
    );
    let names: Vec<String> = engine
        .list_indexes("db", "c")
        .into_iter()
        .map(|i| i.name)
        .collect();
    assert!(!names.contains(&"u_1".to_string()), "indexes: {names:?}");
}

#[test]
fn mem_limit_db_enforces_index_and_text_postings_bytes() {
    let engine = Engine::with_all_limits(80_000, 0, 0);
    let docs: Vec<_> = (0..150_i64)
        .map(|i| {
            doc! {
                "_id": i,
                "a": format!("alpha-{i:04}-{}", "a".repeat(40)),
                "b": format!("beta-{i:04}-{}", "b".repeat(40)),
                "body": format!("unique_term_{i} secondary_word_{i} third_token_{i} fourth_tok_{i}"),
            }
        })
        .collect();
    engine.insert_documents("db", "c", docs).unwrap();
    let doc_bytes = engine.estimate_db_bytes("db");
    assert!(
        doc_bytes < 60_000,
        "docs alone fit comfortably: {doc_bytes}"
    );

    // First secondary index fits inside the 80 KB ceiling.
    engine
        .create_index_full_with_text(
            "db",
            "c",
            &doc! { "a": 1_i32 },
            Some("a_1".into()),
            None,
            None,
            false,
            false,
            None,
            None,
            None,
        )
        .unwrap();
    let (idx_after_a, text_after_a) = engine.estimate_index_bytes();
    assert!(idx_after_a > 5_000, "indexBytes tracked: {idx_after_a}");
    assert_eq!(text_after_a, 0);

    // Building a text index whose postings push doc + index + text_postings
    // past 80 KB must fail with OutOfMemory and leave the catalog clean.
    let err = engine
        .create_index_full_with_text(
            "db",
            "c",
            &doc! { "body": "text" },
            Some("body_text".into()),
            None,
            None,
            false,
            false,
            None,
            None,
            None,
        )
        .unwrap_err();
    assert!(
        matches!(err, EngineError::OutOfMemory(_)),
        "expected OutOfMemory for text index exceeding --mem-limit-db, got {err:?}"
    );
    assert!(
        !engine
            .list_indexes("db", "c")
            .iter()
            .any(|i| i.name == "body_text"),
        "rejected text index must not be installed"
    );

    // Dropping a_1 frees its indexBytes.
    engine
        .drop_index("db", "c", &Bson::String("a_1".into()))
        .unwrap();
    let (idx_after_drop, _) = engine.estimate_index_bytes();
    assert!(
        idx_after_drop < idx_after_a,
        "drop_index must release indexBytes: {idx_after_a} -> {idx_after_drop}"
    );

    // Inserting docs into a collection with a text index must trip --mem-limit-db
    // via textPostingsBytes before doc bytes alone reach the ceiling.
    let engine2 = Engine::with_all_limits(50_000, 0, 0);
    engine2
        .create_index_full_with_text(
            "db",
            "t",
            &doc! { "body": "text" },
            Some("body_text".into()),
            None,
            None,
            false,
            false,
            None,
            None,
            None,
        )
        .unwrap();
    let mut hit_oom = false;
    for batch in 0..30_i64 {
        let batch_docs: Vec<_> = (0..10_i64)
            .map(|j| {
                let id = batch * 10 + j;
                doc! {
                    "_id": id,
                    "body": format!("w{id}a w{id}b w{id}c w{id}d w{id}e w{id}f w{id}g w{id}h"),
                }
            })
            .collect();
        match engine2.insert_documents("db", "t", batch_docs) {
            Ok(_) => {}
            Err(EngineError::OutOfMemory(_)) => {
                hit_oom = true;
                break;
            }
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }
    assert!(
        hit_oom,
        "inserts growing textPostingsBytes must trip --mem-limit-db"
    );
    let doc_bytes2 = engine2.estimate_db_bytes("db");
    let (idx_bytes2, text_bytes2) = engine2.estimate_index_bytes();
    assert!(text_bytes2 > 0, "textPostingsBytes must be non-zero");
    assert!(
        doc_bytes2 < 50_000,
        "limit tripped because of index/text postings ({doc_bytes2} doc + {idx_bytes2} idx + {text_bytes2} text)"
    );
}
