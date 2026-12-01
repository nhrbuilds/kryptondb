//! The index walk serves a sorted find whose filter is on another field.
//!
//! mongod's plan for a sorted find an index can serve IS that index's
//! walk: the walk reads the index until the PAGE is full, the limit caps
//! the documents it returns, not the entries it reads (probed 8.3.9: a
//! find with a filter on another field reads 9997 index entries to return
//! 100 documents), and the tie order is the walk's: an equal-key leaf's
//! records come back reversed in a backward scan.

use bson::{doc, Document};
use kryptondb_core::Engine;

fn ids(docs: &[Document]) -> Vec<i32> {
    docs.iter().map(|d| d.get_i32("_id").unwrap()).collect()
}

#[test]
fn a_sorted_find_with_a_filter_elsewhere_walks_the_index() {
    let engine = Engine::new();
    let docs: Vec<Document> = (0..500)
        .map(|i| doc! { "_id": i, "i": i, "g": i % 10 })
        .collect();
    engine.insert_documents("t", "c", docs).unwrap();
    engine.create_index("t", "c", &doc! { "i": 1 }).unwrap();

    // The filter is on another field, so the walk has to read past the
    // first page of index entries to fill the page.
    let got = engine
        .find_with_opts(
            "t",
            "c",
            Some(&doc! { "g": 0 }),
            Some(5),
            None,
            Some(&doc! { "i": -1 }),
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        ids(&got),
        vec![490, 480, 470, 460, 450],
        "the walk must fill the page with the top matches"
    );
}

#[test]
fn a_sorted_find_that_matches_nothing_ends_at_the_index() {
    let engine = Engine::new();
    let docs: Vec<Document> = (0..500)
        .map(|i| doc! { "_id": i, "i": i, "g": i % 10 })
        .collect();
    engine.insert_documents("t", "c", docs).unwrap();
    engine.create_index("t", "c", &doc! { "i": 1 }).unwrap();

    // Nothing matches: the walk reads the whole index and returns nothing
    // (mongod's answer, not a short page).
    let got = engine
        .find_with_opts(
            "t",
            "c",
            Some(&doc! { "g": 99 }),
            Some(5),
            None,
            Some(&doc! { "i": -1 }),
            None,
            None,
        )
        .unwrap();
    assert!(got.is_empty(), "an empty result is not a short page");
}

#[test]
fn the_tie_order_is_the_walks() {
    let engine = Engine::new();
    let docs: Vec<Document> = (0..20)
        .map(|i| doc! { "_id": i, "k": i % 2, "i": i })
        .collect();
    engine.insert_documents("t", "c", docs).unwrap();
    engine.create_index("t", "c", &doc! { "k": 1 }).unwrap();

    // A backward scan: an equal-key leaf's records come back reversed.
    let got = engine
        .find_with_opts(
            "t",
            "c",
            Some(&doc! { "i": { "$gte": 0 } }),
            Some(10),
            None,
            Some(&doc! { "k": -1 }),
            None,
            None,
        )
        .unwrap();
    assert_eq!(ids(&got), vec![19, 17, 15, 13, 11, 9, 7, 5, 3, 1]);
    // A forward scan: the leaf's own order.
    let got = engine
        .find_with_opts(
            "t",
            "c",
            Some(&doc! { "i": { "$gte": 0 } }),
            Some(10),
            None,
            Some(&doc! { "k": 1 }),
            None,
            None,
        )
        .unwrap();
    assert_eq!(ids(&got), vec![0, 2, 4, 6, 8, 10, 12, 14, 16, 18]);
}

#[test]
fn a_skipped_page_still_comes_from_the_walk() {
    let engine = Engine::new();
    let docs: Vec<Document> = (0..500)
        .map(|i| doc! { "_id": i, "i": i, "g": i % 10 })
        .collect();
    engine.insert_documents("t", "c", docs).unwrap();
    engine.create_index("t", "c", &doc! { "i": 1 }).unwrap();

    let got = engine
        .find_with_opts(
            "t",
            "c",
            Some(&doc! { "g": 0 }),
            Some(3),
            Some(2),
            Some(&doc! { "i": -1 }),
            None,
            None,
        )
        .unwrap();
    assert_eq!(ids(&got), vec![470, 460, 450]);
}
