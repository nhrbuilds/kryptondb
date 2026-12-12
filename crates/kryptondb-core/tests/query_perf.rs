//! Index-ordered top-N and TTL reaping through the index.
//!
//! A sort that matches an index key must come back in exactly the same order
//! an explicit sort produces, including mixed types and array-valued fields,
//! where the index's byte order and the BSON sort order disagree. And TTL
//! reaping must not need a full collection scan when a TTL index exists.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;

fn sorted_by(docs: &[Document], field: &str) -> Vec<Bson> {
    let mut values: Vec<Bson> = docs.iter().filter_map(|d| d.get(field).cloned()).collect();
    values.sort_by(kryptondb_core::document::cmp_values_total);
    values
}

#[test]
fn top_n_with_index_matches_explicit_sort() {
    let engine = Engine::new();
    let docs: Vec<Document> = (0..500)
        .map(|i| doc! { "kind": "click", "seq": i })
        .collect();
    engine.insert_documents("t", "events", docs).unwrap();
    engine
        .create_index("t", "events", &doc! { "kind": 1, "seq": 1 })
        .unwrap();

    // Ascending top-N through the index.
    let via_index = engine
        .find_with_opts(
            "t",
            "events",
            Some(&doc! { "kind": "click" }),
            Some(10),
            None,
            Some(&doc! { "kind": 1, "seq": 1 }),
            None,
            None,
        )
        .unwrap();
    let expected = engine
        .find_with_opts(
            "t",
            "events",
            Some(&doc! { "kind": "click" }),
            Some(10),
            None,
            Some(&doc! { "seq": 1 }),
            None,
            None,
        )
        .unwrap();
    let idx_seqs: Vec<i32> = via_index
        .iter()
        .map(|d| d.get_i32("seq").unwrap())
        .collect();
    assert_eq!(
        idx_seqs,
        (0..10).collect::<Vec<i32>>(),
        "index order must match sort order"
    );
    assert_eq!(
        via_index, expected,
        "top-N via index must equal explicit sort"
    );

    // Descending through a descending index.
    engine
        .create_index("t", "events", &doc! { "kind": 1, "seq": -1 })
        .unwrap();
    let desc = engine
        .find_with_opts(
            "t",
            "events",
            Some(&doc! { "kind": "click" }),
            Some(5),
            None,
            Some(&doc! { "kind": 1, "seq": -1 }),
            None,
            None,
        )
        .unwrap();
    let desc_seqs: Vec<i32> = desc.iter().map(|d| d.get_i32("seq").unwrap()).collect();
    assert_eq!(desc_seqs, vec![499, 498, 497, 496, 495]);
}

#[test]
fn top_n_skip_limit_and_no_filter() {
    let engine = Engine::new();
    let docs: Vec<Document> = (0..100).map(|i| doc! { "n": i }).collect();
    engine.insert_documents("t", "n", docs).unwrap();
    engine.create_index("t", "n", &doc! { "n": 1 }).unwrap();

    let page = engine
        .find_with_opts(
            "t",
            "n",
            None,
            Some(5),
            Some(10),
            Some(&doc! { "n": 1 }),
            None,
            None,
        )
        .unwrap();
    let nums: Vec<i32> = page.iter().map(|d| d.get_i32("n").unwrap()).collect();
    assert_eq!(
        nums,
        vec![10, 11, 12, 13, 14],
        "skip+limit through index order"
    );

    let all = engine
        .find_with_opts(
            "t",
            "n",
            None,
            None,
            None,
            Some(&doc! { "n": 1 }),
            None,
            None,
        )
        .unwrap();
    assert_eq!(all.len(), 100);
    let nums: Vec<i32> = all.iter().map(|d| d.get_i32("n").unwrap()).collect();
    assert_eq!(nums.first(), Some(&0));
    assert_eq!(nums.last(), Some(&99));
}

#[test]
fn top_n_mixed_types_matches_explicit_sort() {
    // Encoded-key byte order and BSON sort order disagree across types:
    // dates (0x09) encode below nulls (0x0A) but sort below them canonically,
    // and numerics (0x10) encode after dates but sort first. The top-N path
    // must produce the canonical order regardless.
    let engine = Engine::new();
    engine
        .insert_documents(
            "t",
            "mixed",
            vec![
                doc! { "_id": 1, "v": Bson::DateTime(bson::DateTime::from_millis(1_000)) },
                doc! { "_id": 2, "v": Bson::Null },
                doc! { "_id": 3, "v": 42 },
                doc! { "_id": 4, "v": "abc" },
                doc! { "_id": 5, "v": 7 },
                doc! { "_id": 6, "v": Bson::Boolean(true) },
                doc! { "_id": 7, "v": "zzz" },
            ],
        )
        .unwrap();
    engine.create_index("t", "mixed", &doc! { "v": 1 }).unwrap();

    let top3 = engine
        .find_with_opts(
            "t",
            "mixed",
            None,
            Some(3),
            None,
            Some(&doc! { "v": 1 }),
            None,
            None,
        )
        .unwrap();
    let got: Vec<i32> = top3.iter().map(|d| d.get_i32("_id").unwrap()).collect();
    // MongoDB canonical order: Null(id2) sorts before numbers 7(id5), 42(id3).
    assert_eq!(
        got,
        vec![2, 5, 3],
        "top-3 must follow MongoDB's canonical type order (Null < Numbers < String)"
    );
}

#[test]
fn top_n_with_array_sort_field_falls_back_correctly() {
    // An array-valued sort field must not produce index-per-element order;
    // the result must equal the explicit sort of the array values.
    let engine = Engine::new();
    engine
        .insert_documents(
            "t",
            "arr",
            vec![
                doc! { "_id": 1, "v": [5, 9] },
                doc! { "_id": 2, "v": 7 },
                doc! { "_id": 3, "v": [1] },
            ],
        )
        .unwrap();
    engine.create_index("t", "arr", &doc! { "v": 1 }).unwrap();

    let all = engine
        .find_with_opts(
            "t",
            "arr",
            None,
            None,
            None,
            Some(&doc! { "v": 1 }),
            None,
            None,
        )
        .unwrap();
    let ids: Vec<i32> = all.iter().map(|d| d.get_i32("_id").unwrap()).collect();
    // Explicit-sort order over the values [5,9], 7, [1]: arrays rank after
    // numbers, so 7 first, then arrays by their array ordering.
    let mut expected = engine
        .find_with_opts("t", "arr", None, None, None, None, None, None)
        .unwrap();
    expected = kryptondb_core::collection::apply_sort_public(expected, Some(&doc! { "v": 1 }));
    let expected_ids: Vec<i32> = expected.iter().map(|d| d.get_i32("_id").unwrap()).collect();
    assert_eq!(
        ids, expected_ids,
        "array sort fields must match the explicit sort"
    );
}

#[test]
fn ttl_reaping_uses_the_index_and_still_removes_expired_docs() {
    let engine = Engine::new();
    let old = bson::DateTime::from_millis(1_000);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let fresh = bson::DateTime::from_millis(now_ms + 3_600_000);
    engine
        .insert_documents(
            "t",
            "sessions",
            vec![
                doc! { "_id": 1, "at": old },
                doc! { "_id": 2, "at": old },
                doc! { "_id": 3, "at": fresh },
                doc! { "_id": 4 }, // missing field: never expires
                doc! { "_id": 5, "at": "not a date" }, // wrong type: never expires
            ],
        )
        .unwrap();
    // TTL index: expire 60s after `at`.
    engine
        .create_index_with_options(
            "t",
            "sessions",
            &doc! { "at": 1 },
            Some("at_ttl".to_string()),
            Some(60),
        )
        .unwrap();

    let reaped = engine.reap_expired_documents();
    assert_eq!(reaped, 2, "exactly the two expired documents");

    let remaining = engine
        .find_documents("t", "sessions", None, None, None)
        .unwrap();
    let ids: Vec<i32> = remaining
        .iter()
        .map(|d| d.get_i32("_id").unwrap())
        .collect();
    assert_eq!(
        ids.len(),
        3,
        "fresh, missing-field and wrong-type docs survive"
    );
    assert!(ids.contains(&3) && ids.contains(&4) && ids.contains(&5));
}

// Keep the sort helper referenced even when assertions above cover it.
#[allow(dead_code)]
fn reference_sorted(docs: &[Document], field: &str) {
    let _ = sorted_by(docs, field);
}
