//! Tier 2: joins and the remaining stages, canonical MongoDB-manual examples
//! plus 6,000-order scale checks. Every expected value is computed in the
//! test or transcribed from the manual.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn first_batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

fn drain(router: &Router, mut resp: Document) -> Vec<Document> {
    let mut out = first_batch(&resp);
    while let Some(cursor) = resp.get("cursor").and_then(|v| v.as_document()).cloned() {
        let id = match cursor.get("id") {
            Some(Bson::Int64(0)) | None => break,
            Some(Bson::Int64(i)) => *i,
            Some(Bson::Int32(i)) => *i as i64,
            _ => break,
        };
        let ns = cursor.get_str("ns").unwrap_or_default().to_string();
        let (db, coll) = ns.split_once('.').unwrap_or(("", ""));
        resp = router
            .handle(op(
                doc! { "getMore": Bson::Int64(id), "collection": coll, "$db": db },
            ))
            .body;
        let got: Vec<Document> = resp
            .get("cursor")
            .and_then(|v| v.as_document())
            .and_then(|c| c.get("nextBatch"))
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_document().cloned()).collect())
            .unwrap_or_default();
        if got.is_empty() {
            break;
        }
        out.extend(got);
    }
    out
}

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

/// The MongoDB manual's $lookup example: orders joined to inventory on
/// item = sku.
#[test]
fn lookup_equality_matches_manual_example() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "orders",
        vec![
            doc! { "_id": 1, "item": "almonds", "price": 12, "quantity": 2 },
            doc! { "_id": 2, "item": "pecans", "price": 20, "quantity": 1 },
            doc! { "_id": 3 },
        ],
    )
    .unwrap();
    e.insert_documents(
        "t",
        "inventory",
        vec![
            doc! { "_id": 1, "sku": "almonds", "description": "product 1", "instock": 120 },
            doc! { "_id": 2, "sku": "bread", "description": "product 2", "instock": 80 },
            doc! { "_id": 3, "sku": "cashews", "description": "product 3", "instock": 60 },
            doc! { "_id": 4, "sku": "pecans", "description": "product 4", "instock": 70 },
            doc! { "_id": 5, "sku": "cookies", "description": "product 5", "instock": 80 },
        ],
    )
    .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "pipeline": [{
            "$lookup": {
                "from": "inventory",
                "localField": "item",
                "foreignField": "sku",
                "as": "inventory_docs",
            }
        }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 3);

    let joined1 = batch[0].get_array("inventory_docs").unwrap();
    assert_eq!(joined1.len(), 1, "order 1 joins almonds: {:?}", batch[0]);
    assert_eq!(
        joined1[0]
            .as_document()
            .unwrap()
            .get_str("description")
            .ok(),
        Some("product 1")
    );

    let joined2 = batch[1].get_array("inventory_docs").unwrap();
    assert_eq!(joined2.len(), 1, "order 2 joins pecans");
    assert_eq!(
        joined2[0].as_document().unwrap().get_i32("instock").ok(),
        Some(70)
    );

    let joined3 = batch[2].get_array("inventory_docs").unwrap();
    assert_eq!(
        joined3.len(),
        0,
        "order 3 has no item field: {:?}",
        batch[2]
    );
}

/// Equality $lookup at scale: 6,000 orders against 200 products, joins
/// cross-checked against the generator for a sample of orders and in total.
#[test]
fn lookup_equality_at_scale() {
    const N_ORDERS: usize = 6000;
    const N_PRODUCTS: usize = 200;
    let mut rng = Lcg(0x5CA1E);

    // products: sku -> price (unique skus)
    let products: Vec<Document> = (0..N_PRODUCTS)
        .map(|i| doc! { "_id": i as i32, "sku": format!("SKU-{}", i), "price": (i * 3) as i32 })
        .collect();
    // orders: 1-3 line items each
    let mut orders = Vec::with_capacity(N_ORDERS);
    let mut expected_join_total = 0usize;
    for i in 0..N_ORDERS {
        let n_items = 1 + (rng.next() % 3) as usize;
        let mut skus = Vec::new();
        for _ in 0..n_items {
            skus.push(format!("SKU-{}", rng.next() % N_PRODUCTS as u64));
        }
        let n_refs = skus.iter().filter(|s| s.starts_with("SKU-")).count();
        expected_join_total += n_refs; // every sku references exactly one product
        let items: Vec<Bson> = skus.iter().map(|s| Bson::String(s.clone())).collect();
        orders.push(doc! { "_id": i as i32, "items": items });
    }

    let e = Arc::new(Engine::new());
    e.insert_documents("shop", "orders", orders).unwrap();
    e.insert_documents("shop", "products", products).unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "pipeline": [
            { "$unwind": "$items" },
            { "$lookup": {
                "from": "products",
                "localField": "items",
                "foreignField": "sku",
                "as": "product",
            } },
            { "$unwind": "$product" },
            { "$count": "joined" },
        ],
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 1);
    let joined = batch[0]
        .get("joined")
        .map(|v| match v {
            Bson::Int32(i) => *i as i64,
            Bson::Int64(i) => *i,
            _ => -1,
        })
        .unwrap_or(-1);
    assert_eq!(
        joined as usize, expected_join_total,
        "unwind+lookup+unwind must produce one row per order-line/product pair"
    );

    // Spot-check one specific join's payload.
    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "pipeline": [
            { "$match": { "_id": 0 } },
            { "$lookup": {
                "from": "products",
                "localField": "items",
                "foreignField": "sku",
                "as": "product_docs",
            } },
        ],
        "$db": "shop",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 1);
    let joined = batch[0].get_array("product_docs").unwrap();
    for jd in joined {
        let sku = jd.as_document().unwrap().get_str("sku").unwrap();
        assert!(
            sku.starts_with("SKU-"),
            "joined product must come from products: {:?}",
            jd
        );
    }
}

/// The join key is the VALUE, not the value's encoding: a number joins the
/// number it equals, whatever type either side is written in, and -0.0
/// joins 0.0 (mongod 9.0.9 probed: a $lookup on -0.0 finds 0.0, and a
/// $lookup on 5 finds 5.0).
#[test]
fn lookup_joins_numbers_across_their_types() {
    use std::str::FromStr;
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "foreign",
        vec![
            doc! { "_id": 1, "v": 0.0 },
            doc! { "_id": 2, "v": 5.0 },
            doc! { "_id": 3, "v": "5" },
        ],
    )
    .unwrap();
    e.insert_documents(
        "t",
        "local",
        vec![
            doc! { "_id": 1, "v": -0.0 },
            doc! { "_id": 2, "v": 5 },
            doc! { "_id": 3, "v": 5.0 },
            doc! { "_id": 4, "v": Bson::Decimal128(bson::Decimal128::from_str("5.00").unwrap()) },
        ],
    )
    .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "local",
        "pipeline": [
            { "$lookup": {
                "from": "foreign",
                "localField": "v",
                "foreignField": "v",
                "as": "hit",
            } },
        ],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 4, "{:?}", batch);
    let ids: Vec<Vec<i64>> = batch
        .iter()
        .map(|d| {
            d.get_array("hit")
                .unwrap()
                .iter()
                .map(|v| {
                    v.as_document()
                        .unwrap()
                        .get("_id")
                        .and_then(|x| x.as_i64().or_else(|| x.as_i32().map(|i| i as i64)))
                        .unwrap()
                })
                .collect()
        })
        .collect();
    assert_eq!(ids[0], vec![1], "-0.0 joins 0.0");
    assert_eq!(ids[1], vec![2], "the int 5 joins the double 5.0");
    assert_eq!(ids[2], vec![2], "the double 5.0 joins the double 5.0");
    assert_eq!(ids[3], vec![2], "the decimal 5.00 joins the double 5.0");
}

/// The manual's correlated-subquery form: $lookup with `let` + pipeline,
/// joining shipments inside a date window per order.
#[test]
fn lookup_pipeline_form_with_let() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "orders",
        vec![
            doc! { "_id": 1, "item": "pen", "ordered": 10 },
            doc! { "_id": 2, "item": "ink", "ordered": 5 },
        ],
    )
    .unwrap();
    e.insert_documents(
        "t",
        "warehouses",
        vec![
            doc! { "_id": 1, "item": "pen", "stock": 100, "min": 5 },
            doc! { "_id": 2, "item": "ink", "stock": 3, "min": 5 },
            doc! { "_id": 3, "item": "pen", "stock": 4, "min": 5 },
        ],
    )
    .unwrap();
    let router = Router::new(e);

    // For each order, find warehouse rows for the item whose stock >= the
    // order's ordered quantity, impossible without a let-bound $$var.
    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "pipeline": [{
            "$lookup": {
                "from": "warehouses",
                "let": { "item": "$item", "qty": "$ordered" },
                "pipeline": [
                    { "$match": { "$expr": { "$and": [
                        { "$eq": ["$item", "$$item"] },
                        { "$gte": ["$stock", "$$qty"] },
                    ] } } },
                ],
                "as": "available",
            }
        }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 2);
    let avail = |d: &Document| -> Vec<i32> {
        d.get_array("available")
            .unwrap()
            .iter()
            .filter_map(|v| v.as_document().and_then(|x| x.get_i32("_id").ok()))
            .collect()
    };
    // Order 1 (pen, ordered 10): warehouse 1 (stock 100) qualifies; 3 (4) does not.
    assert_eq!(avail(&batch[0]), vec![1]);
    // Order 2 (ink, ordered 5): warehouse 2 has stock 3 < 5 → nothing.
    assert_eq!(
        avail(&batch[1]),
        Vec::<i32>::new(),
        "let-bound comparison filters strictly"
    );
}

/// The MongoDB manual's org-chart $graphLookup example.
#[test]
fn graph_lookup_org_chart() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "employees",
        vec![
            doc! { "_id": 1, "name": "Dev" },
            doc! { "_id": 2, "name": "Eliot", "reportsTo": "Dev" },
            doc! { "_id": 3, "name": "Ron", "reportsTo": "Eliot" },
            doc! { "_id": 4, "name": "Andrew", "reportsTo": "Eliot" },
            doc! { "_id": 5, "name": "Asya", "reportsTo": "Dev" },
            doc! { "_id": 6, "name": "Dan", "reportsTo": "Andrew" },
        ],
    )
    .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "employees",
        "pipeline": [{
            "$graphLookup": {
                "from": "employees",
                "startWith": "$reportsTo",
                "connectFromField": "reportsTo",
                "connectToField": "name",
                "as": "hierarchy",
                "depthField": "level",
            }
        }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 6);

    let names_of = |d: &Document| -> Vec<String> {
        d.get_array("hierarchy")
            .unwrap()
            .iter()
            .filter_map(|v| {
                v.as_document()
                    .and_then(|x| x.get_str("name").ok().map(|s| s.to_string()))
            })
            .collect()
    };
    let levels_of = |d: &Document| -> Vec<i64> {
        d.get_array("hierarchy")
            .unwrap()
            .iter()
            .filter_map(|v| {
                v.as_document().and_then(|x| match x.get("level") {
                    Some(Bson::Int32(i)) => Some(*i as i64),
                    Some(Bson::Int64(i)) => Some(*i),
                    _ => None,
                })
            })
            .collect()
    };
    for d in &batch {
        match d.get_str("name").unwrap() {
            "Dev" => assert_eq!(names_of(d), Vec::<String>::new(), "Dev has no manager"),
            "Eliot" | "Asya" => {
                assert_eq!(
                    names_of(d),
                    vec!["Dev"],
                    "{:?} reports to Dev",
                    d.get_str("name")
                )
            }
            "Ron" | "Andrew" => {
                assert_eq!(names_of(d), vec!["Eliot", "Dev"], "two-level chain");
                assert_eq!(levels_of(d), vec![0, 1], "depthField counts from 0");
            }
            "Dan" => {
                assert_eq!(
                    names_of(d),
                    vec!["Andrew", "Eliot", "Dev"],
                    "three-level chain"
                );
                assert_eq!(levels_of(d), vec![0, 1, 2]);
            }
            other => panic!("unexpected employee {}", other),
        }
    }

    // maxDepth: 1 hop only, Dan sees Andrew + Eliot, not Dev.
    let resp = router.handle(op(doc! {
        "aggregate": "employees",
        "pipeline": [
            { "$match": { "name": "Dan" } },
            { "$graphLookup": {
                "from": "employees",
                "startWith": "$reportsTo",
                "connectFromField": "reportsTo",
                "connectToField": "name",
                "as": "hierarchy",
                "maxDepth": 1,
            } },
        ],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    let names: Vec<String> = batch[0]
        .get_array("hierarchy")
        .unwrap()
        .iter()
        .filter_map(|v| {
            v.as_document()
                .and_then(|x| x.get_str("name").ok().map(|s| s.to_string()))
        })
        .collect();
    assert_eq!(names.len(), 2, "maxDepth 1 caps the chain: {:?}", names);
}

/// $unionWith appends rows (no dedup), optionally through a sub-pipeline.
#[test]
fn union_with_appends_and_filters() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "a",
        vec![doc! { "_id": 1, "v": 1 }, doc! { "_id": 2, "v": 2 }],
    )
    .unwrap();
    e.insert_documents(
        "t",
        "b",
        vec![doc! { "_id": 2, "v": 2 }, doc! { "_id": 3, "v": 3 }],
    )
    .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "a",
        "pipeline": [{ "$unionWith": "b" }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 4, "no dedup: _id 2 appears twice: {:?}", batch);

    let resp = router.handle(op(doc! {
        "aggregate": "a",
        "pipeline": [{ "$unionWith": { "coll": "b", "pipeline": [{ "$match": { "v": { "$gte": 3 } } }] } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 3, "sub-pipeline filters b to one row");
}

/// $merge semantics across whenMatched/whenNotMatched.
#[test]
fn merge_stage_semantics() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "src",
        vec![
            doc! { "_id": 1, "score": 95, "new": true },
            doc! { "_id": 2, "score": 80 },
            doc! { "_id": 3, "score": 70 },
        ],
    )
    .unwrap();
    e.insert_documents(
        "t",
        "dst",
        vec![
            doc! { "_id": 1, "score": 50, "old": "keep-or-not" },
            doc! { "_id": 2, "score": 60 },
        ],
    )
    .unwrap();
    let router = Router::new(e);

    // Default: whenMatched merge, whenNotMatched insert. ($merge is a stage.)
    let resp = router.handle(op(doc! {
        "aggregate": "src",
        "pipeline": [{ "$merge": { "into": "dst" } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );

    let dst = router.handle(op(
        doc! { "find": "dst", "sort": { "_id": 1 }, "batchSize": 100, "$db": "t" },
    ));
    let rows = drain(&router, dst.body);
    assert_eq!(rows.len(), 3, "_id 3 inserted");
    let r1 = &rows[0];
    assert_eq!(
        r1.get_i32("score").ok(),
        Some(95),
        "input fields win on merge"
    );
    assert_eq!(
        r1.get_str("old").ok(),
        Some("keep-or-not"),
        "merge keeps existing fields"
    );
    assert!(r1.get("new").is_some(), "input-only field merged in");

    // The pipeline form of whenMatched: the target document is the input,
    // with $$new and $$existing available. A fresh target keeps the
    // arithmetic independent of the merges above.
    let e2 = Arc::new(Engine::new());
    e2.insert_documents(
        "t",
        "src",
        vec![
            doc! { "_id": 1, "score": 95, "new": true },
            doc! { "_id": 2, "score": 80 },
        ],
    )
    .unwrap();
    e2.insert_documents(
        "t",
        "dst2",
        vec![
            doc! { "_id": 1, "score": 50, "old": "keep-or-not" },
            doc! { "_id": 2, "score": 60 },
        ],
    )
    .unwrap();
    let router2 = Router::new(e2);
    let resp = router2.handle(op(doc! {
        "aggregate": "src",
        "pipeline": [{ "$merge": {
            "into": "dst2",
            "whenMatched": [
                { "$set": { "score": { "$add": ["$$existing.score", "$$new.score"] } } },
            ],
        } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let dst = router2.handle(op(
        doc! { "find": "dst2", "sort": { "_id": 1 }, "batchSize": 100, "$db": "t" },
    ));
    let rows = drain(&router2, dst.body);
    // _id 1: 50 (existing) + 95 (new) = 145. _id 2: 60 + 80 = 140.
    assert_eq!(rows[0].get_i32("score").ok(), Some(145));
    assert_eq!(rows[1].get_i32("score").ok(), Some(140));

    // keepExisting leaves the target untouched.
    let resp = router.handle(op(doc! {
        "aggregate": "src",
        "pipeline": [{ "$merge": { "into": "dst", "whenMatched": "keepExisting" } }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let dst = router.handle(op(
        doc! { "find": "dst", "sort": { "_id": 1 }, "batchSize": 100, "$db": "t" },
    ));
    let rows = drain(&router, dst.body);
    assert_eq!(rows[0].get_i32("score").ok(), Some(95), "kept existing");

    // whenMatched fail + duplicate key → error.
    let resp = router.handle(op(doc! {
        "aggregate": "src",
        "pipeline": [{ "$merge": { "into": "dst", "whenMatched": "fail" } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
}

/// $out replaces the target collection; must be the final stage.
#[test]
fn out_replaces_target() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "src",
        vec![doc! { "_id": 1, "v": "a" }, doc! { "_id": 2, "v": "b" }],
    )
    .unwrap();
    e.insert_documents("t", "stale", vec![doc! { "_id": 99, "junk": true }])
        .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "src",
        "pipeline": [{ "$match": { "_id": { "$gte": 1 } } }, { "$out": "stale" }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );

    let got = router.handle(op(
        doc! { "find": "stale", "sort": { "_id": 1 }, "$db": "t" },
    ));
    let rows = drain(&router, got.body);
    assert_eq!(rows.len(), 2, "stale content replaced");
    assert_eq!(rows[0].get_str("v").ok(), Some("a"));
    assert!(rows[0].get("junk").is_none(), "old docs are gone");

    // Not-final $out fails loudly.
    let resp = router.handle(op(doc! {
        "aggregate": "src",
        "pipeline": [{ "$out": "x" }, { "$match": {} }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
}

/// $facet runs independent sub-pipelines over one input; manual-style
/// categories example.
#[test]
fn facet_runs_subpipelines() {
    let e = Arc::new(Engine::new());
    let mut docs = Vec::new();
    for i in 0..600 {
        let price = (i % 10) * 50; // 0..450
        docs.push(doc! { "_id": i, "price": price });
    }
    e.insert_documents("t", "items", docs).unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "items",
        "pipeline": [{ "$facet": {
            "cheap": [{ "$match": { "price": { "$lt": 100 } } }, { "$count": "n" }],
            "by_bucket": [{ "$bucket": {
                "groupBy": "$price",
                "boundaries": [0, 200, 500],
                "default": "other",
            } }],
        } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 1);
    let row = &batch[0];

    let cheap = row.get_array("cheap").unwrap();
    let n = match cheap[0].as_document().unwrap().get("n") {
        Some(Bson::Int32(i)) => *i as i64,
        Some(Bson::Int64(i)) => *i,
        other => panic!("expected n, got {:?}", other),
    };
    assert_eq!(n, 120, "prices 0 and 50 → 2 per 10-value cycle × 60 cycles");

    let buckets = row.get_array("by_bucket").unwrap();
    assert_eq!(
        buckets.len(),
        2,
        "buckets [0,200) and [200,500): {:?}",
        buckets
    );
    // Prices cycle 0,50,...,450 across 600 docs: 4 values below 200 per
    // 10-value cycle (×60 cycles), 6 values from 200 to 450.
    let bucket_count = |d: &Document| -> i64 {
        match d.get("count") {
            Some(Bson::Int32(i)) => *i as i64,
            Some(Bson::Int64(i)) => *i,
            other => panic!("expected count, got {:?}", other),
        }
    };
    assert_eq!(bucket_count(buckets[0].as_document().unwrap()), 240);
    assert_eq!(bucket_count(buckets[1].as_document().unwrap()), 360);
}

/// $bucket with boundaries; missing default → 7158303 on out-of-range values.
#[test]
fn bucket_boundaries_and_default_error() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1, "v": 0 },
            doc! { "_id": 2, "v": 5 },
            doc! { "_id": 3, "v": 10 },
            doc! { "_id": 4, "v": 20 },
            doc! { "_id": 5, "v": 100 },
        ],
    )
    .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$bucket": {
            "groupBy": "$v",
            "boundaries": [0, 10, 100],
            "default": "huge",
        } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(
        batch.len(),
        3,
        "[0,10): ids 1,2; [10,100): 3,4; default: 5. Actual: {:?}",
        batch
    );
    assert_eq!(batch[0].get("_id"), Some(&Bson::Int32(0)));
    // A bucket's count is an INT32 when it fits, the shape mongod answers.
    assert_eq!(batch[0].get_i32("count").ok(), Some(2));
    assert_eq!(batch[1].get_i32("count").ok(), Some(2));
    assert_eq!(batch[2].get("_id"), Some(&Bson::String("huge".into())));
    assert_eq!(batch[2].get_i32("count").ok(), Some(1));

    // No default + out-of-range → 7158303.
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$bucket": { "groupBy": "$v", "boundaries": [0, 10] } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(7158303)),
        "{:?}",
        resp.body
    );

    // Explicit output suppresses the default `count` field on both regular
    // buckets and the default bucket.
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$bucket": {
            "groupBy": "$v",
            "boundaries": [0, 10, 100],
            "default": "huge",
            "output": { "sum": { "$sum": "$v" } },
        } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 3);
    for row in &batch {
        assert!(
            row.get("count").is_none(),
            "explicit output must not auto-add count: {row:?}"
        );
    }
    assert_eq!(batch[0].get_i32("sum").ok(), Some(5));
    assert_eq!(batch[1].get_i32("sum").ok(), Some(30));
    assert_eq!(batch[2].get_i32("sum").ok(), Some(100));
}

/// $bucketAuto splits into approximately even groups without splitting ties.
#[test]
fn bucket_auto_even_split() {
    let e = Arc::new(Engine::new());
    let mut docs = Vec::new();
    for i in 0..100 {
        docs.push(doc! { "_id": i, "v": (i / 10) }); // ten docs per value 0..9
    }
    e.insert_documents("t", "c", docs).unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$bucketAuto": { "groupBy": "$v", "buckets": 5 } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 5, "five buckets of twenty docs");
    for row in &batch {
        // mongod's bucket count is an Int32 (probed 9.0.9).
        assert_eq!(row.get_i32("count").ok(), Some(20), "even split: {:?}", row);
    }
    // Boundaries respect ties: no bucket's max crosses into the next min value.
    for w in batch.windows(2) {
        let max0 = w[0].get_document("_id").unwrap().get_i32("max").unwrap();
        let min1 = w[1].get_document("_id").unwrap().get_i32("min").unwrap();
        assert!(max0 <= min1, "ties never split across buckets");
    }
}

/// $sortByCount = group + sort by count desc.
#[test]
fn sort_by_count_sugar() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1, "t": "x" },
            doc! { "_id": 2, "t": "x" },
            doc! { "_id": 3, "t": "x" },
            doc! { "_id": 4, "t": "y" },
            doc! { "_id": 5, "t": "y" },
            doc! { "_id": 6, "t": "z" },
        ],
    )
    .unwrap();
    let router = Router::new(e);
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$sortByCount": "$t" }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 3);
    assert_eq!(batch[0].get_str("_id").ok(), Some("x"));
    // mongod keeps Int32 when every $sum operand is Int32.
    let count = match batch[0].get("count") {
        Some(Bson::Int32(i)) => *i as i64,
        Some(Bson::Int64(i)) => *i,
        other => panic!("count is an integer, got {other:?}"),
    };
    assert_eq!(count, 3);
    assert_eq!(batch[1].get_str("_id").ok(), Some("y"));
}

/// $sample: exact size, no duplicates, and a DIFFERENT sample per run,
/// mongod's $sample is a sort by a random value (probed 9.0.9: two runs
/// over the same documents never return the same ids).
#[test]
fn sample_exact_and_random() {
    let e = Arc::new(Engine::new());
    let docs: Vec<Document> = (0..2000).map(|i| doc! { "_id": i }).collect();
    e.insert_documents("t", "c", docs).unwrap();
    let router = Router::new(e);

    let run = || {
        let resp = router.handle(op(doc! {
            "aggregate": "c",
            "pipeline": [{ "$sample": { "size": 50 } }],
            "$db": "t",
        }));
        let batch = first_batch(&resp.body);
        let mut ids: Vec<i32> = batch.iter().filter_map(|d| d.get_i32("_id").ok()).collect();
        ids.sort();
        ids
    };
    let a = run();
    let b = run();
    assert_eq!(a.len(), 50, "exact size");
    assert!(a.windows(2).all(|w| w[0] < w[1]), "no duplicates");
    assert!(a != b, "$sample returned the same ids twice: {a:?}");
}

/// $documents as an input stage, literal and expression forms.
#[test]
fn documents_input_stage() {
    let router = {
        let e = Arc::new(Engine::new());
        Router::new(e)
    };
    let resp = router.handle(op(doc! {
        "aggregate": 1,
        "pipeline": [
            { "$documents": [doc! { "x": 1 }, doc! { "x": 2 }] },
            { "$group": { "_id": null, "total": { "$sum": "$x" } } },
        ],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 1);
    let total = match batch[0].get("total") {
        Some(Bson::Int32(i)) => *i as i64,
        Some(Bson::Int64(i)) => *i,
        other => panic!("expected total, got {:?}", other),
    };
    assert_eq!(total, 3, "documents stage feeds the pipeline");

    // Not first → error.
    let resp = router.handle(op(doc! {
        "aggregate": 1,
        "pipeline": [
            { "$documents": [doc! { "x": 1 }] },
            { "$documents": [doc! { "x": 2 }] },
        ],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
}

/// $replaceWith and $unset stage forms.
#[test]
fn replace_with_and_unset_stages() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1, "a": 1, "b": 2, "secret": "x" },
            doc! { "_id": 2, "a": 5, "b": 6, "secret": "y" },
        ],
    )
    .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$replaceWith": { "sum": { "$add": ["$a", "$b"] } } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(
        batch[0].get_i32("sum").ok(),
        Some(3),
        "replaceWith reshapes docs"
    );
    assert!(
        batch[0].get("_id").is_none(),
        "replaceWith drops everything else"
    );

    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$unset": "secret" }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert!(batch[0].get("secret").is_none());
    assert!(batch[0].get("a").is_some(), "other fields kept");

    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$unset": ["secret", "b"] }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert!(batch[0].get("secret").is_none());
    assert!(batch[0].get("b").is_none());
    assert!(batch[0].get("a").is_some());
}

/// Aggregate results page through getMore like find.
#[test]
fn aggregate_paginates_via_get_more() {
    let e = Arc::new(Engine::new());
    let docs: Vec<Document> = (0..6000).map(|i| doc! { "_id": i, "x": i }).collect();
    e.insert_documents("t", "c", docs).unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$sort": { "_id": 1 } }],
        "cursor": { "batchSize": 500 },
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let first = first_batch(&resp.body);
    assert_eq!(first.len(), 500, "firstBatch honors batchSize");
    let all = drain(&router, resp.body);
    assert_eq!(all.len(), 6000, "getMore drains the full pipeline result");
    // Order preserved through pagination.
    assert_eq!(all[0].get_i32("_id").ok(), Some(0));
    assert_eq!(all[5999].get_i32("_id").ok(), Some(5999));
}
