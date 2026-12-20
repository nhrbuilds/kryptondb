//! A selective filter beside a sort takes the filter's index.
//!
//! "The latest N orders for this user" -- a filter on one indexed field, a
//! sort on another, a limit -- is answered from the FILTER's index with an
//! in-memory sort of the few matches, not by walking the sort index until the
//! page fills. mongod 9.0.9 plans `SORT` over `IXSCAN user_id_1` for it, and
//! rides `IXSCAN created_at_-1` only once the filter matches enough of the
//! collection for the walk to read fewer entries than the filter's matches.

use bson::{doc, Bson, Document};
use kryptondb_core::collection::apply_sort_collated;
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

/// The primary key's own order is a plan of its own. A sort that IS the `_id`
/// order rides the primary key's walk; before this batch nothing asked the
/// key map about a sort, because the implicit `_id` key is not an `IndexSpec`,
/// and the plan was a blocking sort over a collection scan.
#[test]
fn a_sort_on_id_walks_the_primary_key() {
    let engine = orders();
    let ascending = engine
        .explain_sort_plan_in(
            "t",
            "c",
            None,
            &doc! { "_id": 1 },
            None,
            Some(5),
            None,
            None,
        )
        .unwrap()
        .expect("the primary key answers a sort on its own order");
    assert_eq!(ascending.name, "_id_");
    assert!(!ascending.backward, "an ascending sort walks forwards");
    assert_eq!(
        ascending.keys_examined,
        Some(5),
        "the walk stops at the page"
    );
    assert_eq!(ascending.n_returned, Some(5));

    let descending = engine
        .explain_sort_plan_in(
            "t",
            "c",
            None,
            &doc! { "_id": -1 },
            None,
            Some(5),
            None,
            None,
        )
        .unwrap()
        .expect("the primary key answers a descending sort too");
    assert_eq!(descending.name, "_id_");
    assert!(descending.backward, "a descending sort walks backwards");

    // A multi-field sort is not the primary key's order, and a sort on another
    // field is not either: both keep the blocking sort.
    assert!(engine
        .explain_sort_plan_in(
            "t",
            "c",
            None,
            &doc! { "_id": 1, "created_at": 1 },
            None,
            Some(5),
            None,
            None
        )
        .unwrap()
        .is_none());
    assert!(engine
        .explain_sort_plan_in(
            "t",
            "c",
            None,
            &doc! { "_id.x": 1 },
            None,
            Some(5),
            None,
            None
        )
        .unwrap()
        .is_none());
}

/// The walk answers the order the blocking sort answered, for `_id`s of every
/// type the store holds: the encoded keys sort in the canonical type order
/// (null, numbers, strings, documents, object ids, booleans, dates), which is
/// the order the reference returns for the same set.
#[test]
fn the_id_walk_orders_mixed_ids_canonically() {
    let engine = Engine::new();
    engine
        .insert_documents(
            "t",
            "c",
            vec![
                doc! { "_id": "b" },
                doc! { "_id": 2 },
                doc! { "_id": true },
                doc! { "_id": null },
                doc! { "_id": -3_i64 },
                doc! { "_id": "a" },
                doc! { "_id": { "x": 1 } },
            ],
        )
        .unwrap();
    let all = engine.find_all_documents_in("t", "c", None, None).unwrap();
    let expected = apply_sort_collated(all, Some(&doc! { "_id": 1 }), None);
    let expected_ids: Vec<Bson> = expected
        .iter()
        .map(|d| d.get("_id").cloned().unwrap())
        .collect();
    let page = |sort: Document, limit: Option<i64>, skip: Option<i64>| {
        engine
            .find_with_opts("t", "c", None, limit, skip, Some(&sort), None, None)
            .unwrap()
            .iter()
            .map(|d| d.get("_id").cloned().unwrap())
            .collect::<Vec<Bson>>()
    };
    assert_eq!(page(doc! { "_id": 1 }, None, None), expected_ids);
    let mut reversed = expected_ids.clone();
    reversed.reverse();
    assert_eq!(page(doc! { "_id": -1 }, None, None), reversed);
    // The page is the sorted window, not the first documents stored.
    assert_eq!(
        page(doc! { "_id": 1 }, Some(3), Some(2)),
        expected_ids[2..5].to_vec()
    );
}

/// The primary key's walk is weighed the way a secondary sort index's walk is:
/// a filter selective enough to sort its own matches keeps its own index, and
/// the sorted read takes the blocking sort over it.
#[test]
fn a_selective_filter_beside_an_id_sort_takes_its_own_index() {
    let engine = orders();
    // Eight of four thousand documents, a page of five: the walk would read
    // hundreds of entries, the filter's index reads eight.
    let filter = doc! { "user_id": 1003 };
    assert_eq!(
        walk_index(&engine, &filter, &doc! { "_id": 1 }),
        None,
        "a selective filter sorts its own matches"
    );
    let got = engine
        .find_with_opts(
            "t",
            "c",
            Some(&filter),
            Some(5),
            None,
            Some(&doc! { "_id": 1 }),
            None,
            None,
        )
        .unwrap();
    assert_eq!(ids(&got), vec![24, 25, 26, 27, 28]);
}

/// A store whose keys are fallback-encoded does NOT sort by value: the walk
/// refuses that state rather than returning the wrong order, and the plan is
/// the blocking sort.
#[test]
fn the_id_walk_refuses_a_store_whose_keys_are_not_simple() {
    use kryptondb_core::collection::CollectionState;
    let mut coll = CollectionState::default();
    assert!(coll.id_keys_simple);
    assert!(
        coll.sort_plan(None, &doc! { "_id": 1 }, None, Some(5), None)
            .is_some(),
        "a plain store's primary key order is the _id order"
    );
    coll.id_keys_simple = false;
    assert!(
        coll.sort_plan(None, &doc! { "_id": 1 }, None, Some(5), None)
            .is_none(),
        "a fallback-encoded key sorts by its bytes, so the walk must stand down"
    );
}
