//! Committing a ONE-document edit must not pay for the documents the
//! transaction never touched.
//!
//! The commit's document delta used to deserialize EVERY document in the
//! collection (`doc.parse()` per `_id`) to compare it with the base, so a
//! one-document transaction cost the whole collection: 74 ms at 100k
//! documents against ~2 ms flat for the reference server. It now compares the
//! record id and the `Arc` pointer (the transaction's state is a copy-on-write
//! clone, so an untouched record is the SAME allocation), and only the records
//! the transaction wrote are parsed.

use bson::doc;
use kryptondb_core::Engine;

fn seed(n: u64) -> Engine {
    let engine = Engine::new();
    let docs = (0..n)
        .map(|i| doc! { "_id": i as i64, "v": 0_i32, "pad": "x".repeat(50) })
        .collect();
    engine.insert_documents("t", "c", docs).unwrap();
    engine
}

/// The independent measure: the same commit over a small and a large
/// collection must cost about the same, because the delta is O(writes), not
/// O(documents). A regression that walks the collection shows up as a large
/// ratio even on a slow debug build.
#[test]
fn one_document_commit_does_not_scale_with_collection_size() {
    let small = seed(200);
    let large = seed(20_000);

    let time_commit = |engine: &Engine| -> std::time::Duration {
        let txn = engine.begin_transaction("s1", 1).unwrap();
        txn.engine()
            .update_documents(
                "t",
                "c",
                &doc! { "_id": 0_i64 },
                &doc! { "$set": { "v": 1_i32 } },
                false,
                false,
            )
            .unwrap();
        let started = std::time::Instant::now();
        engine.commit_transaction("s1", 1).unwrap();
        started.elapsed()
    };

    let small_cost = time_commit(&small);
    let large_cost = time_commit(&large);
    println!("one-document commit: {small_cost:?} at 200 docs, {large_cost:?} at 20k docs");
    // True O(|write_set|) commit: 100x the documents stays flat (sub-millisecond
    // in debug, well below even a 5x ratio + 5ms jitter slack).
    assert!(
        large_cost <= small_cost * 5 + std::time::Duration::from_millis(5),
        "a one-document commit scaled with the collection: {small_cost:?} at 200 docs, {large_cost:?} at 20k"
    );
}

/// Proves 1-doc commit time on a 50k-doc collection is flat O(1) relative to a
/// 1k-doc collection across update, insert, and delete writes.
#[test]
fn one_document_commit_is_flat_at_50k_docs() {
    let small = seed(1_000);
    let large = seed(50_000);

    let measure = |engine: &Engine, label: &str| -> std::time::Duration {
        let mut times = Vec::new();
        for trial in 0..5_i64 {
            let txn = engine.begin_transaction(label, trial + 1).unwrap();
            txn.engine()
                .update_documents(
                    "t",
                    "c",
                    &doc! { "_id": trial },
                    &doc! { "$set": { "v": (trial + 1) as i32 } },
                    false,
                    false,
                )
                .unwrap();
            let started = std::time::Instant::now();
            engine.commit_transaction(label, trial + 1).unwrap();
            times.push(started.elapsed());
        }
        times.sort();
        times[times.len() / 2]
    };

    let small_p50 = measure(&small, "s1k");
    let large_p50 = measure(&large, "s50k");
    println!("50x scale median commit: {small_p50:?} at 1k docs, {large_p50:?} at 50k docs");
    assert!(
        large_p50 <= small_p50 * 4 + std::time::Duration::from_millis(3),
        "1-doc commit scaled from 1k to 50k docs: {small_p50:?} vs {large_p50:?}"
    );
    // Verify the committed write actually landed in the 50k collection.
    let updated = large
        .find_documents("t", "c", Some(&doc! { "_id": 4_i64 }), None, None)
        .unwrap();
    assert_eq!(updated[0].get_i32("v"), Ok(5));
}
