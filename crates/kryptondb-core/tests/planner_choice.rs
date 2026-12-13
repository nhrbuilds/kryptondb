//! A selective filter beside a sort takes the filter's index.
//!
//! "The latest N orders for this user" -- a filter on one indexed field, a
//! sort on another, a limit -- is answered from the FILTER's index with an
//! in-memory sort of the few matches, not by walking the sort index until the
//! page fills. mongod 9.0.9 plans `SORT` over `IXSCAN user_id_1` for it, and
//! rides `IXSCAN created_at_-1` only once the filter matches enough of the
//! collection for the walk to read fewer entries than the filter's matches.

use bson::{doc, Document};
use kryptondb_core::Engine;

/// 8 orders per user over 500 users: the sort index's walk would read about
/// a thousand entries to fill a page of five.
fn orders() -> Engine {
    let engine = Engine::new();
    let mut docs: Vec<Document> = Vec::new();
    for user in 0..500_i64 {
        for order in 0..8_i64 {
            let seq = user * 8 + order;
            docs.push(doc! {
                "_id": seq,
                "user_id": 1000 + user,
                "created_at": 1_000_000_i64 - seq * 37,
                "total": seq % 97,
            });
        }
    }
    engine.insert_documents("t", "c", docs).unwrap();
    engine
        .create_index("t", "c", &doc! { "user_id": 1 })
        .unwrap();
    engine
        .create_index("t", "c", &doc! { "created_at": -1 })
        .unwrap();
    engine
}

fn ids(docs: &[Document]) -> Vec<i64> {
    docs.iter().map(|d| d.get_i64("_id").unwrap()).collect()
}

fn walk_index(engine: &Engine, filter: &Document, sort: &Document) -> Option<String> {
    engine
        .explain_sort_plan_in("t", "c", Some(filter), sort, None, Some(5), None, None)
        .unwrap()
        .map(|plan| plan.name)
}

#[test]
fn a_selective_filter_plans_its_own_index_and_a_sort() {
    let engine = orders();
    let filter = doc! { "user_id": 1003 };
    let sort = doc! { "created_at": -1 };
    assert_eq!(
        walk_index(&engine, &filter, &sort),
        None,
        "eight matching orders: the sort index's walk must not be the plan"
    );
    let plan = engine
        .explain_find_in("t", "c", Some(&filter), None)
        .unwrap();
    assert_eq!(
        plan.index_name.as_deref(),
        Some("user_id_1"),
        "the filter's index is the scan the sort sits above"
    );
}

#[test]
fn the_page_is_the_match_page_in_sort_order() {
    let engine = orders();
    let got = engine
        .find_with_opts(
            "t",
            "c",
            Some(&doc! { "user_id": 1003 }),
            Some(5),
            None,
            Some(&doc! { "created_at": -1 }),
            None,
            None,
        )
        .unwrap();
    // The user's eight orders are 24..32 in insertion order, newest first.
    assert_eq!(ids(&got), vec![24, 25, 26, 27, 28]);

    // A skip pages past the sorted matches, and an exhausted page is short,
    // not padded.
    let got = engine
        .find_with_opts(
            "t",
            "c",
            Some(&doc! { "user_id": 1003 }),
            Some(5),
            Some(6),
            Some(&doc! { "created_at": -1 }),
            None,
            None,
        )
        .unwrap();
    assert_eq!(ids(&got), vec![30, 31]);
}

#[test]
fn a_filter_matching_the_collection_keeps_the_walks_order() {
    let engine = orders();
    let filter = doc! { "user_id": { "$gte": 1000 } };
    let sort = doc! { "created_at": -1 };
    assert_eq!(
        walk_index(&engine, &filter, &sort).as_deref(),
        Some("created_at_-1"),
        "a filter every document matches reads the sort index itself"
    );
    let got = engine
        .find_with_opts(
            "t",
            "c",
            Some(&filter),
            Some(5),
            None,
            Some(&sort),
            None,
            None,
        )
        .unwrap();
    assert_eq!(ids(&got), vec![0, 1, 2, 3, 4]);
}

#[test]
fn a_filter_on_the_sort_field_keeps_the_walk() {
    let engine = orders();
    // The range and the sort are the same index: the walk applies the bounds
    // and reads only the page.
    let filter = doc! { "created_at": { "$gte": 990_000_i64 } };
    let sort = doc! { "created_at": -1 };
    assert_eq!(
        walk_index(&engine, &filter, &sort).as_deref(),
        Some("created_at_-1"),
        "the sort index already answers the filter's bounds"
    );
    let got = engine
        .find_with_opts(
            "t",
            "c",
            Some(&filter),
            Some(5),
            None,
            Some(&sort),
            None,
            None,
        )
        .unwrap();
    assert_eq!(ids(&got), vec![0, 1, 2, 3, 4]);
}
