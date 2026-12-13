//! A built index answers the same before and after its first write.
//!
//! A build produces its key level as an array in key order; the first write
//! after the build turns that array into the copy-on-write map the write
//! path mutates in place. The two shapes are one index to every reader, so
//! every lane an index serves — exact key, `$in`, range, count and the
//! ordered walk — must answer identically on either shape, and identically
//! to the scan lane on a collection with no index at all.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;

/// Repeated keys (`s` = i % 40, so most keys hold several documents), two
/// documents per key removed by the writes below, and both a string and a
/// null value so the key order is not a single type's.
fn corpus() -> Vec<Document> {
    let mut docs = Vec::new();
    for i in 0..300_i32 {
        docs.push(doc! { "_id": i, "s": i % 40 });
    }
    docs.push(doc! { "_id": 900, "s": "v" });
    docs.push(doc! { "_id": 901, "s": Bson::Null });
    docs
}

fn engine_with(indexed: bool) -> Engine {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents("d", "c", corpus()).unwrap();
    if indexed {
        e.create_index("d", "c", &doc! { "s": 1 }).unwrap();
    }
    e
}

fn filters() -> Vec<Document> {
    vec![
        doc! { "s": 7_i32 },
        doc! { "s": { "$in": [1_i32, 2_i32, 999_i32] } },
        doc! { "s": { "$gte": 10_i32 } },
        doc! { "s": { "$gt": 10_i32, "$lte": 20_i32 } },
        doc! { "s": { "$lt": 3_i32 } },
        doc! { "s": "v" },
        doc! { "s": Bson::Null },
        doc! { "s": { "$ne": 7_i32 } },
    ]
}

fn ids(e: &Engine, filter: &Document) -> Vec<i32> {
    let docs = e.find_all_documents("d", "c", Some(filter)).unwrap();
    let mut out: Vec<i32> = docs.iter().filter_map(|d| d.get_i32("_id").ok()).collect();
    out.sort_unstable();
    out
}

/// The answers the indexed collection gives must be the unindexed twin's,
/// filter by filter and in the index's own key order.
fn assert_agrees(indexed: &Engine, plain: &Engine) {
    for filter in filters() {
        let label = format!("{filter:?}");
        assert_eq!(
            ids(indexed, &filter),
            ids(plain, &filter),
            "the index must answer {label} the way the scan lane does"
        );
        assert_eq!(
            indexed
                .count_matching_in("d", "c", Some(&filter), None, None, None)
                .unwrap(),
            plain
                .count_matching_in("d", "c", Some(&filter), None, None, None)
                .unwrap(),
            "the count lane must agree on {label}"
        );
    }
    // The ordered walk reads the key level in order, ties by record id.
    let plan = indexed.explain_find_in("d", "c", Some(&doc! { "s": { "$gte": 10_i32 } }), None);
    assert_eq!(
        plan.unwrap().index_name.as_deref(),
        Some("s_1"),
        "the range must still ride the index"
    );
    let sorted = indexed.find_with_opts(
        "d",
        "c",
        Some(&doc! { "s": { "$gte": 10_i32 } }),
        Some(50),
        None,
        Some(&doc! { "s": 1 }),
        None,
        None,
    );
    let ids: Vec<i32> = sorted
        .unwrap()
        .iter()
        .filter_map(|d| d.get_i32("_id").ok())
        .collect();
    // s = 10 for ids 10, 50, 90, ... : the first page is the first fifty.
    assert_eq!(ids.len(), 50);
    let mut ascending = ids.clone();
    ascending.sort_by_key(|id| (id % 40, *id));
    assert_eq!(ids, ascending, "an ordered walk must come out in key order");
}

/// The build's own shape: read it, convert nothing, answer everything.
#[test]
fn a_built_index_answers_like_the_scan_lane() {
    assert_agrees(&engine_with(true), &engine_with(false));
}

/// After writes: a new key, a moved key, a key emptied by a delete and a
/// document deleted outright. Every lane must agree again.
#[test]
fn the_same_answers_after_the_index_is_written_to() {
    let indexed = engine_with(true);
    let plain = engine_with(false);
    for e in [&indexed, &plain] {
        // A key nothing held before.
        e.insert_documents("d", "c", vec![doc! { "_id": 950, "s": 41_i32 }])
            .unwrap();
        // All of key 3 moves to key 42.
        e.update_documents(
            "d",
            "c",
            &doc! { "s": 3_i32 },
            &doc! { "$set": { "s": 42_i32 } },
            true,
            false,
        )
        .unwrap();
        // Key 5 loses its last document.
        e.delete_documents("d", "c", &doc! { "s": 5_i32 }, None)
            .unwrap();
        // A point delete inside a key that keeps documents.
        e.delete_documents("d", "c", &doc! { "_id": 200_i32 }, Some(1))
            .unwrap();
    }
    assert_agrees(&indexed, &plain);
}
