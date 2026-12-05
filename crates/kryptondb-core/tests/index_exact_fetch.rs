//! The index's fetch lane answers the predicate from the INDEX KEY.
//!
//! mongod's IXSCAN over a field whose bounds cover the predicate needs no
//! residual filter (probed 8.3.9: `explain` for `{i: {$gte: 10000}}` over an
//! indexed `i` shows a FETCH with no filter). kryptondb's fetch lane now
//! does the same: the winning index's type-bracketed bounds decide the
//! predicate, and the record's bytes are never read to answer it.
//!
//! The lane is only allowed to answer what the matcher would answer, so
//! every shape here is checked against the SCAN lane: the same documents, on
//! an indexed collection and on an unindexed twin.

use bson::{doc, Bson, Decimal128, Document};
use kryptondb_core::Engine;

/// A corpus whose indexed field holds every type a comparison can meet, so
/// the type bracketing is exercised and not assumed.
fn corpus() -> Vec<Document> {
    vec![
        doc! { "_id": 1, "s": 1_i32 },
        doc! { "_id": 2, "s": 5_i64 },
        doc! { "_id": 3, "s": 10_i32 },
        doc! { "_id": 4, "s": 10000_i32 },
        doc! { "_id": 5, "s": 10001_i64 },
        doc! { "_id": 6, "s": 5.0_f64 },
        doc! { "_id": 7, "s": 10.5_f64 },
        doc! { "_id": 8, "s": 10000.5_f64 },
        doc! { "_id": 9, "s": "5.00".parse::<Decimal128>().unwrap() },
        doc! { "_id": 10, "s": "10000.25".parse::<Decimal128>().unwrap() },
        doc! { "_id": 11, "s": "v0" },
        doc! { "_id": 12, "s": "v1" },
        doc! { "_id": 13, "s": true },
        doc! { "_id": 14, "s": Bson::Null },
        doc! { "_id": 15 },
        doc! { "_id": 16, "s": bson::DateTime::from_millis(1000) },
        doc! { "_id": 17, "s": { "a": 1 } },
        doc! { "_id": 18, "s": 10000_i32, "t": "x" },
        doc! { "_id": 19, "s": 3_i32, "t": "x" },
    ]
}

/// The same corpus plus array values: the index is MULTIKEY, and the lane
/// must stand down (an array's elements are separate index entries, so the
/// entry set answers a different question).
fn multikey_corpus() -> Vec<Document> {
    let mut docs = corpus();
    docs.push(doc! { "_id": 20, "s": [] });
    docs.push(doc! { "_id": 21, "s": [5_i32] });
    docs.push(doc! { "_id": 22, "s": [10000_i32, 3_i32] });
    docs.push(doc! { "_id": 23, "s": [[10000_i32]] });
    docs
}

fn engine_with(docs: Vec<Document>, indexed: bool) -> Engine {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents("d", "c", docs).unwrap();
    if indexed {
        e.create_index("d", "c", &doc! { "s": 1 }).unwrap();
    }
    e
}

/// The matching `_id`s, sorted: the lanes may order the documents
/// differently (an index scan orders by the key, a scan by insertion), so
/// the SET is what is compared.
fn ids(e: &Engine, filter: &Document) -> Vec<i32> {
    let docs = e
        .find_all_documents_in("d", "c", Some(filter), None)
        .expect("find must succeed");
    let mut out: Vec<i32> = docs.iter().filter_map(|d| d.get_i32("_id").ok()).collect();
    out.sort_unstable();
    out
}

/// Every predicate shape the lane may meet, and the ones it must decline.
fn filters() -> Vec<Document> {
    vec![
        doc! { "s": { "$gte": 10_i32 } },
        doc! { "s": { "$gt": 10_i32 } },
        doc! { "s": { "$lt": 10_i32 } },
        doc! { "s": { "$lte": 10_i32 } },
        doc! { "s": { "$gte": 5_i32, "$lt": 10001_i32 } },
        doc! { "s": { "$gt": 5_i64, "$gte": 1_i32 } },
        doc! { "s": 5_i32 },
        doc! { "s": { "$eq": 5_i32 } },
        doc! { "s": 5.0_f64 },
        doc! { "s": { "$in": [5_i32, "v0", 10000_i32] } },
        doc! { "s": { "$ne": 5_i32 } },
        doc! { "s": { "$exists": true } },
        doc! { "s": { "$gte": 10_i32 }, "t": "x" },
        doc! { "s": Bson::Null },
        doc! { "s": { "$gte": "v" } },
        doc! { "s": { "$lte": 10000_i32 } },
        doc! { "s": { "$gte": 10000_i32 } },
    ]
}

/// The headline: with an index the answers must be the scan lane's.
#[test]
fn the_index_lane_agrees_with_the_scan_lane() {
    let indexed = engine_with(corpus(), true);
    let plain = engine_with(corpus(), false);
    for filter in filters() {
        let label = format!("{filter:?}");
        assert_eq!(
            ids(&indexed, &filter),
            ids(&plain, &filter),
            "the indexed lane must answer {label} the way the scan lane does"
        );
    }
}

/// A multikey index must stand down: one entry per element is not one
/// entry per document.
#[test]
fn a_multikey_index_agrees_with_the_scan_lane() {
    let indexed = engine_with(multikey_corpus(), true);
    let plain = engine_with(multikey_corpus(), false);
    for filter in filters() {
        let label = format!("{filter:?}");
        assert_eq!(
            ids(&indexed, &filter),
            ids(&plain, &filter),
            "the multikey lane must answer {label} the way the scan lane does"
        );
    }
}

/// The lane must not change WHICH index the planner uses: a compound index
/// on the same field wins on depth, and its ordering is the compound
/// order. The documents are the same; the order is the planner's.
#[test]
fn a_compound_index_keeps_the_planners_answers() {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents("d", "c", corpus()).unwrap();
    e.create_index("d", "c", &doc! { "s": 1, "t": 1 }).unwrap();
    let plain = engine_with(corpus(), false);
    for filter in filters() {
        let label = format!("{filter:?}");
        assert_eq!(
            ids(&e, &filter),
            ids(&plain, &filter),
            "the compound lane must answer {label} the way the scan lane does"
        );
    }
}
