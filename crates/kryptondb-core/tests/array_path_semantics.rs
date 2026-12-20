//! Implicit array traversal in dot-paths, the most-used MongoDB shape.
//!
//! Applications store arrays of subdocuments (`items: [{sku, price, qty}]`)
//! and query `{"items.sku": ...}`, project `{"items.price": 1}`, sort and
//! update through those paths. Every query semantic here is checked against a
//! deterministic 6,000-order corpus, and every indexed path is cross-checked
//! against a scan of the same data so the planner and the matcher can never
//! disagree silently.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;

/// Deterministic LCG so expected values are computable exactly.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

const N_ORDERS: usize = 6000;
const SKUS: usize = 50;

struct Order {
    items: Vec<(String, i64, i64)>, // (sku, price, qty)
}

/// 6,000 orders, 1–5 line items each, 50 SKUs, prices 5–200.
fn corpus() -> Vec<Order> {
    let mut rng = Lcg(0xC0FFEE);
    (0..N_ORDERS)
        .map(|_| {
            let n = 1 + (rng.next() % 5) as usize;
            let items = (0..n)
                .map(|_| {
                    (
                        format!("SKU-{}", rng.next() % SKUS as u64),
                        (5 + rng.next() % 196) as i64,
                        (1 + rng.next() % 5) as i64,
                    )
                })
                .collect();
            Order { items }
        })
        .collect()
}

fn order_doc(i: usize, o: &Order) -> Document {
    let items: Vec<Bson> = o
        .items
        .iter()
        .map(|(sku, price, qty)| {
            Bson::Document(doc! { "sku": sku.clone(), "price": *price as i32, "qty": *qty as i32 })
        })
        .collect();
    doc! { "_id": i as i32, "items": items }
}

fn seed(orders: &[Order]) -> Engine {
    let e = Engine::new();
    let docs: Vec<Document> = orders
        .iter()
        .enumerate()
        .map(|(i, o)| order_doc(i, o))
        .collect();
    e.insert_documents("shop", "orders", docs).unwrap();
    e
}

/// The order ids whose corpus matches `pred` over any line item.
fn ids_matching(orders: &[Order], pred: &impl Fn(&str, i64, i64) -> bool) -> Vec<i32> {
    orders
        .iter()
        .enumerate()
        .filter(|(_, o)| o.items.iter().any(|(s, p, q)| pred(s, *p, *q)))
        .map(|(i, _)| i as i32)
        .collect()
}

fn ids_of(docs: &[Document]) -> Vec<i32> {
    let mut ids: Vec<i32> = docs.iter().filter_map(|d| d.get_i32("_id").ok()).collect();
    ids.sort();
    ids
}

/// `{"items.sku": X}` must find exactly the orders containing that line item.
#[test]
fn query_through_array_of_subdocs() {
    let orders = corpus();
    let e = seed(&orders);

    // Equality on an embedded field.
    let found =
        e.find_all_documents_in("shop", "orders", Some(&doc! { "items.sku": "SKU-7" }), None);
    let found = found.unwrap();
    assert_eq!(
        ids_of(&found),
        ids_matching(&orders, &|s, _, _| s == "SKU-7"),
        "items.sku equality must traverse the array"
    );

    // Range over an embedded field.
    let found = e
        .find_all_documents_in(
            "shop",
            "orders",
            Some(&doc! { "items.price": { "$gte": 180 } }),
            None,
        )
        .unwrap();
    assert_eq!(
        ids_of(&found),
        ids_matching(&orders, &|_, p, _| p >= 180),
        "items.price range must traverse the array"
    );

    // $elemMatch keeps working through the rewritten matcher.
    let found = e
        .find_all_documents_in(
            "shop",
            "orders",
            Some(&doc! { "items": { "$elemMatch": { "sku": "SKU-3", "qty": { "$gte": 3 } } } }),
            None,
        )
        .unwrap();
    assert_eq!(
        ids_of(&found),
        ids_matching(&orders, &|s, _, q| s == "SKU-3" && q >= 3),
        "$elemMatch over array subdocs"
    );

    // Numeric segment addresses a specific element.
    let found = e
        .find_all_documents_in(
            "shop",
            "orders",
            Some(&doc! { "items.0.price": { "$gte": 190 } }),
            None,
        )
        .unwrap();
    let expected: Vec<i32> = orders
        .iter()
        .enumerate()
        .filter(|(_, o)| o.items.first().map(|(_, p, _)| *p >= 190).unwrap_or(false))
        .map(|(i, _)| i as i32)
        .collect();
    assert_eq!(
        ids_of(&found),
        expected,
        "items.0.price must index element 0"
    );
}

/// The multikey index on an embedded path must agree with a scan, for
/// equality, ranges and $in, in both directions.
#[test]
fn embedded_multikey_index_agrees_with_scan() {
    let orders = corpus();

    // Indexed collection.
    let e_idx = seed(&orders);
    e_idx
        .create_index("shop", "orders", &doc! { "items.price": 1 })
        .unwrap();

    // Sanity: the index actually engages (planner picks it over a scan).
    let plan = e_idx
        .explain_find_in("shop", "orders", Some(&doc! { "items.price": 42 }), None)
        .unwrap();
    assert!(
        plan.index_name.is_some(),
        "planner must pick items.price index"
    );

    let queries = [
        doc! { "items.price": 42 },
        doc! { "items.price": { "$gt": 150, "$lt": 180 } },
        doc! { "items.price": { "$in": [7, 99, 154] } },
        doc! { "items.sku": "SKU-11", "items.price": { "$gte": 50 } },
    ];
    for q in queries {
        let scanned = e_idx
            .find_all_documents_in("shop", "orders", Some(&q), None)
            .unwrap();
        let planned = e_idx
            .find_with_opts_in(
                "shop",
                "orders",
                Some(&q),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            ids_of(&scanned),
            ids_of(&planned),
            "index and scan must agree for {:?}",
            q
        );
    }
}

/// `$set` through numeric paths must update array slots, never replace the
/// array with a document.
#[test]
fn updates_address_array_slots() {
    let e = Engine::new();
    e.insert_documents(
        "shop",
        "c",
        vec![doc! {
            "_id": 1,
            "items": [
                doc! { "sku": "A", "qty": 1 },
                doc! { "sku": "B", "qty": 2 },
            ],
        }],
    )
    .unwrap();

    // Positional overwrite of one element's field.
    e.update_documents(
        "shop",
        "c",
        &doc! { "_id": 1 },
        &doc! { "$set": { "items.0.qty": 99 } },
        false,
        false,
    )
    .unwrap();
    let d = e
        .find_all_documents_in("shop", "c", None, None)
        .unwrap()
        .remove(0);
    let items = d.get_array("items").unwrap();
    assert_eq!(items.len(), 2, "array length preserved");
    assert_eq!(
        items[0].as_document().unwrap().get_i32("qty"),
        Ok(99),
        "element 0 updated in place: {:?}",
        items
    );
    assert_eq!(items[1].as_document().unwrap().get_i32("qty"), Ok(2));

    // $inc through a numeric path reads the existing element.
    e.update_documents(
        "shop",
        "c",
        &doc! { "_id": 1 },
        &doc! { "$inc": { "items.1.qty": 5 } },
        false,
        false,
    )
    .unwrap();
    let d = e
        .find_all_documents_in("shop", "c", None, None)
        .unwrap()
        .remove(0);
    assert_eq!(
        d.get_array("items").unwrap()[1]
            .as_document()
            .unwrap()
            .get_i32("qty"),
        Ok(7),
        "$inc must read the existing slot, not a missing field"
    );

    // Null-padding a slot past the end: the array is ALREADY there, so the
    // numeric segment addresses it and mongod pads with nulls (probed
    // 9.0.9: `["a"]` + `$set {"tags.2": "c"}` is `["a", null, "c"]`).
    e.insert_documents("shop", "c", vec![doc! {"_id": 2, "tags": []}])
        .unwrap();
    e.update_documents(
        "shop",
        "c",
        &doc! { "_id": 2 },
        &doc! { "$set": { "tags.2": "x" } },
        false,
        false,
    )
    .unwrap();
    let d = e
        .find_all_documents_in("shop", "c", Some(&doc! {"_id": 2}), None)
        .unwrap()
        .remove(0);
    assert_eq!(
        d.get_array("tags").unwrap(),
        &vec![Bson::Null, Bson::Null, Bson::String("x".into())],
        "an existing array is null-padded like mongod: {:?}",
        d
    );

    // A container the write CREATES is a document, so the numeric segment
    // names a field (probed 9.0.9: no `tags` + `$set {"tags.2": "x"}` is
    // `{tags: {"2": "x"}}`, not a padded array).
    e.insert_documents("shop", "c", vec![doc! {"_id": 3}])
        .unwrap();
    e.update_documents(
        "shop",
        "c",
        &doc! { "_id": 3 },
        &doc! { "$set": { "tags.2": "x" } },
        false,
        false,
    )
    .unwrap();
    let d = e
        .find_all_documents_in("shop", "c", Some(&doc! {"_id": 3}), None)
        .unwrap()
        .remove(0);
    assert_eq!(
        d.get_document("tags").unwrap(),
        &doc! {"2": "x"},
        "a created container is a document: {:?}",
        d
    );
}

/// `$unset` through a path removes the field from every array element, and
/// positional unset nulls the slot (array length preserved).
#[test]
fn unset_traverses_arrays() {
    let e = Engine::new();
    e.insert_documents(
        "shop",
        "c",
        vec![doc! {
            "_id": 1,
            "items": [
                doc! { "sku": "A", "internal": 1 },
                doc! { "sku": "B", "internal": 2 },
                "scalar-kept",
            ],
        }],
    )
    .unwrap();

    e.update_documents(
        "shop",
        "c",
        &doc! { "_id": 1 },
        &doc! { "$unset": { "items.internal": "" } },
        false,
        false,
    )
    .unwrap();
    let d = e
        .find_all_documents_in("shop", "c", None, None)
        .unwrap()
        .remove(0);
    let items = d.get_array("items").unwrap();
    assert_eq!(items.len(), 3, "array length preserved by $unset");
    assert!(
        items[0].as_document().unwrap().get("internal").is_none(),
        "field removed from element 0"
    );
    assert!(
        items[1].as_document().unwrap().get("internal").is_none(),
        "field removed from element 1"
    );
    assert_eq!(
        items[2],
        Bson::String("scalar-kept".into()),
        "scalars untouched"
    );

    // Positional unset nulls the slot.
    e.update_documents(
        "shop",
        "c",
        &doc! { "_id": 1 },
        &doc! { "$unset": { "items.0": "" } },
        false,
        false,
    )
    .unwrap();
    let d = e
        .find_all_documents_in("shop", "c", None, None)
        .unwrap()
        .remove(0);
    let items = d.get_array("items").unwrap();
    assert_eq!(items.len(), 3, "positional unset keeps length");
    assert_eq!(items[0], Bson::Null, "slot nulled, not removed");
}

/// Include projections keep array shapes: `{"items.price": 1}` yields an
/// array of `{price}` docs; exclusion strips the field from every element.
#[test]
fn projection_preserves_array_shapes() {
    let e = Engine::new();
    e.insert_documents(
        "shop",
        "c",
        vec![doc! {
            "_id": 1,
            "name": "o",
            "items": [
                doc! { "sku": "A", "price": 10 },
                doc! { "sku": "B", "price": 20 },
                "scalar-dropped",
            ],
        }],
    )
    .unwrap();

    // Include.
    let d = e
        .find_with_opts_in(
            "shop",
            "c",
            None,
            None,
            None,
            None,
            Some(&doc! { "items.price": 1 }),
            None,
            None,
        )
        .unwrap()
        .remove(0);
    assert!(d.get("_id").is_some(), "_id included by default");
    assert!(d.get("name").is_none(), "unlisted fields excluded");
    let items = d.get_array("items").unwrap();
    assert_eq!(
        items,
        &vec![
            Bson::Document(doc! { "price": 10 }),
            Bson::Document(doc! { "price": 20 }),
        ],
        "array of subdocs projected per element: {:?}",
        items
    );

    // Two sub-paths merge into one array.
    let d = e
        .find_with_opts_in(
            "shop",
            "c",
            None,
            None,
            None,
            None,
            Some(&doc! { "items.sku": 1, "items.price": 1 }),
            None,
            None,
        )
        .unwrap()
        .remove(0);
    assert_eq!(
        d.get_array("items").unwrap(),
        &vec![
            Bson::Document(doc! { "sku": "A", "price": 10 }),
            Bson::Document(doc! { "sku": "B", "price": 20 }),
        ],
        "sibling include paths merge per element: {:?}",
        d
    );

    // Exclude.
    let d = e
        .find_with_opts_in(
            "shop",
            "c",
            None,
            None,
            None,
            None,
            Some(&doc! { "items.sku": 0 }),
            None,
            None,
        )
        .unwrap()
        .remove(0);
    assert_eq!(
        d.get_array("items").unwrap(),
        &vec![
            Bson::Document(doc! { "price": 10 }),
            Bson::Document(doc! { "price": 20 }),
            Bson::String("scalar-dropped".into()),
        ],
        "exclusion strips the field but keeps elements: {:?}",
        d
    );

    // Positional include: first element only.
    let d = e
        .find_with_opts_in(
            "shop",
            "c",
            None,
            None,
            None,
            None,
            Some(&doc! { "items.0": 1, "name": 1 }),
            None,
            None,
        )
        .unwrap()
        .remove(0);
    assert_eq!(
        d.get_array("items").unwrap(),
        &vec![Bson::Document(doc! { "sku": "A", "price": 10 })],
        "positional include yields the addressed element: {:?}",
        d
    );
}

/// Sorting by an array field uses the extreme element (min asc, max desc),
/// and the index-ordered top-N path must agree with the in-memory sort.
#[test]
fn array_sort_uses_extreme_element() {
    let e = Engine::new();
    e.insert_documents(
        "s",
        "c",
        vec![
            doc! { "_id": 1, "v": [5, 1, 9] },
            doc! { "_id": 2, "v": [4, 7] },
            doc! { "_id": 3, "v": [2] },
            doc! { "_id": 4, "v": 6 },
        ],
    )
    .unwrap();

    let ids = |docs: Vec<Document>| -> Vec<i32> {
        docs.iter().filter_map(|d| d.get_i32("_id").ok()).collect()
    };
    // Ascending by min element: 1(id1), 2(id3), 4(id2), 6(id4).
    let asc = e
        .find_with_opts_in(
            "s",
            "c",
            None,
            None,
            None,
            Some(&doc! { "v": 1 }),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(ids(asc), vec![1, 3, 2, 4], "ascending sorts arrays by min");
    // Descending by max element: 9(id1), 7(id2), 6(id4), 2(id3).
    let desc = e
        .find_with_opts_in(
            "s",
            "c",
            None,
            None,
            None,
            Some(&doc! { "v": -1 }),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        ids(desc),
        vec![1, 2, 4, 3],
        "descending sorts arrays by max"
    );

    // Index-path top-N vs in-memory sort must agree on the big corpus.
    //
    // They agree on the ORDER OF VALUES, not on the ids behind equal keys:
    // mongod's backward index scan reverses an equal-key leaf, while its
    // in-memory sort keeps the scan order, the same difference mongod
    // shows between an indexed and an unindexed descending sort.
    let orders = corpus();
    let plain = seed(&orders);
    let indexed = seed(&orders);
    indexed
        .create_index("shop", "orders", &doc! { "items.price": 1 })
        .unwrap();

    // The sort key of a document: the extreme element of the prices the path
    // resolves to (lowest ascending, highest descending), mongod's rule.
    let key_of = |docs: &[Document], desc: bool| -> Vec<i64> {
        docs.iter()
            .map(|d| {
                let prices: Vec<i64> = d
                    .get_array("items")
                    .unwrap()
                    .iter()
                    .filter_map(|it| {
                        it.as_document()
                            .and_then(|sub| sub.get("price"))
                            .and_then(|p| p.as_i64().or_else(|| p.as_i32().map(|v| v as i64)))
                    })
                    .collect();
                if desc {
                    *prices.iter().max().unwrap()
                } else {
                    *prices.iter().min().unwrap()
                }
            })
            .collect()
    };

    for (sort, limit) in [
        (doc! { "items.price": 1 }, 10),
        (doc! { "items.price": -1 }, 10),
        (doc! { "items.price": 1 }, 500),
    ] {
        let desc = sort
            .get("items.price")
            .and_then(|v| v.as_i64().or_else(|| v.as_i32().map(|v| v as i64)))
            .unwrap()
            < 0;
        let a = plain
            .find_with_opts_in(
                "shop",
                "orders",
                None,
                Some(limit),
                None,
                Some(&sort),
                None,
                None,
                None,
            )
            .unwrap();
        let b = indexed
            .find_with_opts_in(
                "shop",
                "orders",
                None,
                Some(limit),
                None,
                Some(&sort),
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            key_of(&a, desc),
            key_of(&b, desc),
            "index-ordered and in-memory sorts must agree on the values for {:?}",
            sort
        );
    }
}

/// distinct() through arrays yields element values, via the index fast path
/// and via the scan path, in agreement.
#[test]
fn distinct_traverses_arrays() {
    let orders = corpus();
    let e = seed(&orders);

    // Scan path (no index).
    let scanned = e
        .distinct("shop", "orders", "items.sku", None, None)
        .unwrap();
    let expected_skus: Vec<String> = {
        let mut set: Vec<String> = (0..SKUS).map(|i| format!("SKU-{}", i)).collect();
        set.sort();
        set
    };
    let mut got: Vec<String> = scanned
        .iter()
        .filter_map(|v| v.as_str().map(|s| s.to_string()))
        .collect();
    got.sort();
    assert_eq!(got, expected_skus, "distinct over array of subdocs");

    // Force the scan path again with a filter, must agree.
    let filtered = e
        .distinct(
            "shop",
            "orders",
            "items.sku",
            Some(&doc! { "items.price": { "$gte": 0 } }),
            None,
        )
        .unwrap();
    let mut got2: Vec<String> = filtered
        .iter()
        .filter_map(|v| v.as_str().map(|s| s.to_string()))
        .collect();
    got2.sort();
    assert_eq!(got2, expected_skus, "filtered distinct over arrays");

    // With an index on the same path the fast path must produce the same set.
    let indexed = seed(&orders);
    indexed
        .create_index("shop", "orders", &doc! { "items.sku": 1 })
        .unwrap();
    let fast = indexed
        .distinct("shop", "orders", "items.sku", None, None)
        .unwrap();
    let mut got3: Vec<String> = fast
        .iter()
        .filter_map(|v| v.as_str().map(|s| s.to_string()))
        .collect();
    got3.sort();
    assert_eq!(got3, expected_skus, "index-backed distinct over arrays");
}

/// A null predicate through an array of subdocuments answers the documents
/// an ELEMENT sends it to, and nothing else.
///
/// Probed 9.0.9: `{"a.b": null}` matches a document whose element lacks `b`
/// (`{a: [{b: 1}, {}]}`) and a document whose `a` is null, a scalar or absent
/// - but not `{a: []}` or `{a: [null]}`, where the walk stops in an array
/// with no document element at all. `$exists: false` is the other side of the
/// same rule (an element carrying `b` means the field exists), and the
/// negations are its complement.
#[test]
fn a_null_predicate_through_an_array_answers_its_elements() {
    let corpus = vec![
        doc! {"_id": 1, "a": []},
        doc! {"_id": 2, "a": Bson::Null},
        doc! {"_id": 3},
        doc! {"_id": 4, "a": [Bson::Null]},
        doc! {"_id": 5, "a": 1},
        doc! {"_id": 6, "a": [{}]},
        doc! {"_id": 7, "a": [{"b": 1}]},
        doc! {"_id": 8, "a": [{"b": Bson::Null}]},
        doc! {"_id": 9, "a": [{"b": 1}, {}]},
        doc! {"_id": 10, "a": [{"c": 1}]},
        doc! {"_id": 11, "a": [[{"b": 1}]]},
        doc! {"_id": 12, "a": [{"b": []}]},
    ];
    let e = Engine::new();
    e.insert_documents("t", "c", corpus.clone()).unwrap();
    let indexed = Engine::new();
    indexed.insert_documents("t", "c", corpus).unwrap();
    indexed.create_index("t", "c", &doc! { "a.b": 1 }).unwrap();

    let cases: Vec<(Document, Vec<i32>)> = vec![
        (doc! {"a.b": Bson::Null}, vec![2, 3, 5, 6, 8, 9, 10]),
        (
            doc! {"a.b": {"$eq": Bson::Null}},
            vec![2, 3, 5, 6, 8, 9, 10],
        ),
        (
            doc! {"a.b": {"$in": [Bson::Null]}},
            vec![2, 3, 5, 6, 8, 9, 10],
        ),
        (
            doc! {"a.b": {"$exists": false}},
            vec![1, 2, 3, 4, 5, 6, 10, 11],
        ),
        (doc! {"a.b": {"$exists": true}}, vec![7, 8, 9, 12]),
        (doc! {"a.b": {"$ne": Bson::Null}}, vec![1, 4, 7, 11, 12]),
        (
            doc! {"a.b": {"$not": {"$exists": true}}},
            vec![1, 2, 3, 4, 5, 6, 10, 11],
        ),
        (
            doc! {"a.b": {"$lte": Bson::Null}},
            vec![2, 3, 5, 6, 8, 9, 10],
        ),
    ];
    for (query, want) in cases {
        for (label, engine) in [("scan", &e), ("index", &indexed)] {
            let got = engine
                .find_all_documents_in("t", "c", Some(&query), None)
                .unwrap();
            assert_eq!(ids_of(&got), want, "{label} {query:?}");
        }
    }
}
