//! COW branching: fork <1ms, isolation, drop.

use std::time::Instant;

use bson::doc;
use kryptondb_core::Engine;

#[test]
fn cow_branching_isolation() {
    let engine = Engine::new();

    let docs: Vec<_> = (0..10_000)
        .map(|i| doc! { "i": i as i64, "payload": format!("payload-{}", i) })
        .collect();
    let n = engine.insert_documents("base_db", "items", docs).unwrap();
    assert_eq!(n, 10_000);

    let t0 = Instant::now();
    engine.fork_database("base_db", "branch_a").unwrap();
    let fork_us = t0.elapsed().as_micros();
    assert!(
        fork_us < 10_000,
        "fork took {}us, expected <10000 (release target <500)",
        fork_us
    );

    let extra: Vec<_> = (0..500)
        .map(|i| doc! { "i": (10_000 + i) as i64, "payload": "branch-only" })
        .collect();
    let n2 = engine.insert_documents("branch_a", "items", extra).unwrap();
    assert_eq!(n2, 500);

    assert_eq!(engine.count_documents("base_db", "items").unwrap(), 10_000);
    assert_eq!(engine.count_documents("branch_a", "items").unwrap(), 10_500);

    // Verify base docs untouched: max i in base = 9999
    let base_docs = engine
        .find_documents("base_db", "items", None, Some(1), Some(9_999))
        .unwrap();
    assert_eq!(base_docs.len(), 1);

    let dropped = engine.drop_database("branch_a").unwrap();
    assert!(dropped);
    assert_eq!(engine.count_documents("base_db", "items").unwrap(), 10_000);
    assert!(engine.count_documents("branch_a", "items").is_none());
}
