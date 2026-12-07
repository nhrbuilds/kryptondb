//! MongoDB conformance: a full application-shaped workload.
//!
//! This suite runs the kind of mixed workload an existing MongoDB
//! application performs, schema-less inserts, compound-indexed queries,
//! $expr filters with let bindings, joins, facet dashboards, array updates
//! with arrayFilters, cursor pagination and change-safe aggregation, and
//! audits every answer against values computed by the test. It is the
//! end-to-end gate for "an existing MongoDB app must run unchanged".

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

fn num(d: &Document, k: &str) -> f64 {
    match d.get(k) {
        Some(Bson::Int32(i)) => *i as f64,
        Some(Bson::Int64(i)) => *i as f64,
        Some(Bson::Double(f)) => *f,
        other => panic!("numeric expected at {}: {:?}", k, other),
    }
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

/// An application corpus: 40 products, 200 customers, 5,000 orders with
/// line items, statuses and partial payments.
/// One seeded order: (customer, status, [(sku, price, qty)], paid).
type SeededOrder = (usize, String, Vec<(usize, i64, i64)>, i64);

struct Shop {
    router: Router,
    orders: Vec<SeededOrder>,
}

impl Shop {
    fn seed() -> Shop {
        let e = Arc::new(Engine::new());
        let mut rng = Lcg(0xABCD);
        let statuses = ["open", "shipped", "delivered", "cancelled"];
        let products: Vec<i64> = (0..40).map(|i| 5 + i as i64 * 7 % 190).collect();
        let product_docs: Vec<Document> = products
            .iter()
            .enumerate()
            .map(|(sku, price)| doc! { "_id": sku as i32, "sku": format!("SKU-{}", sku), "price": *price as i32 })
            .collect();
        let customer_docs: Vec<Document> = (0..200)
            .map(|i| {
                doc! { "_id": i, "name": format!("cust-{:03}", i),
                "tier": if i % 10 == 0 { "gold" } else { "standard" },
                "credit": (i as i64 * 13 % 900 + 100) as i32 }
            })
            .collect();

        let mut orders = Vec::with_capacity(5000);
        let mut order_docs = Vec::with_capacity(5000);
        for i in 0..5000 {
            let customer = (rng.next() % 200) as usize;
            let status = statuses[(rng.next() % 4) as usize];
            let n_items = 1 + (rng.next() % 4) as usize;
            let mut items = Vec::with_capacity(n_items);
            let mut amount = 0i64;
            for _ in 0..n_items {
                let sku = (rng.next() % 40) as usize;
                let qty = 1 + (rng.next() % 5) as i64;
                amount += products[sku] * qty;
                items.push((sku, products[sku], qty));
            }
            let paid = if rng.next() % 100 < 60 {
                amount
            } else {
                amount * ((rng.next() % 70 + 10) as i64) / 100
            };
            let items_bson: Vec<Bson> = items
                .iter()
                .map(|(sku, price, qty)| {
                    Bson::Document(doc! {
                        "sku": format!("SKU-{}", sku),
                        "price": *price as i32,
                        "qty": *qty as i32,
                    })
                })
                .collect();
            order_docs.push(doc! {
                "_id": i,
                "customer": format!("cust-{:03}", customer),
                "status": status,
                "items": items_bson,
                "amount": amount as i32,
                "paid": paid as i32,
            });
            orders.push((customer, status.to_string(), items, paid));
        }
        e.insert_documents("shop", "orders", order_docs).unwrap();
        e.insert_documents("shop", "products", product_docs)
            .unwrap();
        e.insert_documents("shop", "customers", customer_docs)
            .unwrap();
        // The application's indexes.
        e.create_index("shop", "orders", &doc! { "customer": 1, "status": 1 })
            .unwrap();
        e.create_index("shop", "orders", &doc! { "items.sku": 1 })
            .unwrap();
        e.create_index("shop", "products", &doc! { "sku": 1 })
            .unwrap();
        Shop {
            router: Router::new(e),
            orders,
        }
    }
}

/// The whole application in one test: if any stage of this passes, the
/// corresponding real-world pattern works.
#[test]
fn application_workload_end_to_end() {
    let shop = Shop::seed();
    let router = &shop.router;

    // ---- 1. Dashboard: revenue by status with statistical accumulators.
    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "pipeline": [
            { "$match": { "status": { "$ne": "cancelled" } } },
            { "$group": {
                "_id": "$status",
                "revenue": { "$sum": "$amount" },
                "outstanding": { "$sum": { "$subtract": ["$amount", "$paid"] } },
                "avgOrder": { "$avg": "$amount" },
                "n": { "$count": {} },
                "biggest": { "$max": "$amount" },
            } },
            { "$sort": { "_id": 1 } },
        ],
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let rows = first_batch(&resp.body);
    let mut expected: Vec<(String, i64, i64, usize, i64)> = Vec::new();
    for (customer, status, items, paid) in &shop.orders {
        let _ = customer;
        if status == "cancelled" {
            continue;
        }
        let amount: i64 = items.iter().map(|(_, p, q)| p * q).sum();
        let entry = expected.iter_mut().find(|(s, _, _, _, _)| s == status);
        match entry {
            Some((_, rev, out, n, big)) => {
                *rev += amount;
                *out += amount - paid;
                *n += 1;
                *big = (*big).max(amount);
            }
            None => expected.push((status.clone(), amount, amount - paid, 1, amount)),
        }
    }
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(rows.len(), expected.len(), "one row per live status");
    for (row, (status, rev, out, n, big)) in rows.iter().zip(&expected) {
        assert_eq!(row.get_str("_id").ok(), Some(status.as_str()));
        assert_eq!(num(row, "revenue"), *rev as f64, "revenue for {}", status);
        assert_eq!(
            num(row, "outstanding"),
            *out as f64,
            "outstanding for {}",
            status
        );
        assert_eq!(num(row, "n"), *n as f64);
        assert_eq!(num(row, "biggest"), *big as f64);
    }

    // ---- 2. Join: top customers with their lifetime order totals, ranked.
    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "pipeline": [
            { "$group": { "_id": "$customer", "spend": { "$sum": "$amount" } } },
            { "$sort": { "spend": -1 } },
            { "$limit": 5 },
            { "$lookup": {
                "from": "customers",
                "localField": "_id",
                "foreignField": "name",
                "as": "profile",
            } },
            { "$unwind": "$profile" },
            { "$project": { "name": "$_id", "spend": 1, "tier": "profile.tier" } },
        ],
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let top5 = first_batch(&resp.body);
    let mut by_customer: Vec<(String, i64)> = Vec::new();
    for (customer, _, items, _) in &shop.orders {
        let amount: i64 = items.iter().map(|(_, p, q)| p * q).sum();
        let name = format!("cust-{:03}", customer);
        match by_customer.iter_mut().find(|(c, _)| *c == name) {
            Some((_, s)) => *s += amount,
            None => by_customer.push((name, amount)),
        }
    }
    by_customer.sort_by_key(|a| std::cmp::Reverse(a.1));
    assert_eq!(top5.len(), 5);
    for (row, (name, spend)) in top5.iter().zip(&by_customer[..5]) {
        assert_eq!(row.get_str("name").ok(), Some(name.as_str()));
        assert_eq!(num(row, "spend"), *spend as f64);
        assert!(
            row.get("profile").is_none(),
            "$project replaced the field map"
        );
    }

    // ---- 3. $expr + let: unpaid balance above a let-bound threshold.
    let threshold = 500i64;
    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "let": { "minDue": threshold as i32 },
        "pipeline": [
            { "$match": { "$expr": { "$gt": [ { "$subtract": ["$amount", "$paid"] }, "$$minDue" ] } } },
            { "$count": "n" },
        ],
        "$db": "shop",
    }));
    let rows = first_batch(&resp.body);
    let expected_n = shop
        .orders
        .iter()
        .filter(|(c, s, items, paid)| {
            let amount: i64 = items.iter().map(|(_, p, q)| p * q).sum();
            let _ = (c, s);
            amount - paid > threshold
        })
        .count();
    let got_n = match rows[0].get("n") {
        Some(Bson::Int32(i)) => *i as i64,
        Some(Bson::Int64(i)) => *i,
        other => panic!("expected count row, got {:?}", other),
    };
    assert_eq!(got_n, expected_n as i64, "$expr with let-bound threshold");

    // ---- 4. Facet dashboard over one input pass.
    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "pipeline": [{ "$facet": {
            "byStatus": [
                { "$group": { "_id": "$status", "n": { "$sum": 1 } } },
                { "$sort": { "_id": 1 } },
            ],
            "expensive": [
                { "$match": { "amount": { "$gte": 900 } } },
                { "$count": "n" },
            ],
        } }],
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let facet_row = &first_batch(&resp.body)[0];
    let by_status = facet_row.get_array("byStatus").unwrap();
    assert_eq!(by_status.len(), 4, "one bucket per status");
    let expensive = facet_row.get_array("expensive").unwrap();
    let expected_expensive = shop
        .orders
        .iter()
        .filter(|(_, _, items, _)| {
            let amount: i64 = items.iter().map(|(_, p, q)| p * q).sum();
            amount >= 900
        })
        .count();
    let got_expensive = match expensive[0].as_document().unwrap().get("n") {
        Some(Bson::Int32(i)) => *i as i64,
        Some(Bson::Int64(i)) => *i,
        other => panic!("expected n, got {:?}", other),
    };
    assert_eq!(got_expensive, expected_expensive as i64);

    // ---- 5. Array update with arrayFilters: restock every line item of a
    // product family through the wire.
    let resp = router.handle(op(doc! {
        "update": "orders",
        "updates": [{
            "q": { "status": "shipped", "items.sku": "SKU-0" },
            "u": { "$set": { "items.$[line].audited": true } },
            "multi": true,
            // mongod reads the array filters from the update STATEMENT.
            "arrayFilters": [{ "line.sku": { "$eq": "SKU-0" } }],
        }],
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    // Verify: every shipped order containing SKU-0 has that line audited,
    // and no other line carries the flag.
    let orders = router.handle(op(doc! {
        "find": "orders", "filter": { "status": "shipped" }, "batchSize": 10000, "$db": "shop",
    }));
    for d in drain(router, orders.body) {
        let has_sku0 = d
            .get_array("items")
            .unwrap()
            .iter()
            .any(|v| v.as_document().unwrap().get_str("sku").ok() == Some("SKU-0"));
        for line in d.get_array("items").unwrap() {
            let line = line.as_document().unwrap();
            let is_sku0 = line.get_str("sku").ok() == Some("SKU-0");
            assert_eq!(
                line.get("audited").is_some(),
                has_sku0 && is_sku0,
                "audit flag placement for {:?} in order {:?}",
                line.get_str("sku"),
                d.get("_id")
            );
        }
    }

    // ---- 6. $merge builds a summary collection without clobbering.
    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "pipeline": [
            { "$group": { "_id": "$customer", "orders": { "$sum": 1 } } },
            { "$merge": { "into": "customer_stats", "whenMatched": "replace", "whenNotMatched": "insert" } },
        ],
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let stats = router.handle(op(doc! {
        "find": "customer_stats", "batchSize": 10000, "$db": "shop",
    }));
    let rows = drain(router, stats.body);
    assert_eq!(
        rows.len(),
        by_customer.len(),
        "one summary row per customer"
    );
    for row in &rows {
        let name = row.get_str("_id").unwrap();
        let expected_orders = shop
            .orders
            .iter()
            .filter(|(c, _, _, _)| format!("cust-{:03}", c) == *name)
            .count() as i64;
        // $sum over Int32 `1` operands keeps mongod's Int32 width; read
        // width-agnostically.
        let actual_orders = match row.get("orders") {
            Some(Bson::Int32(i)) => *i as i64,
            Some(Bson::Int64(i)) => *i,
            other => panic!("orders is an integer, got {other:?}"),
        };
        assert_eq!(actual_orders, expected_orders, "order count for {}", name);
    }

    // ---- 7. Pagination: a dashboard query pages through getMore with a
    // sort and a computed projection.
    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "pipeline": [
            { "$sort": { "amount": -1 } },
            { "$project": { "amount": 1, "due": { "$subtract": ["$amount", "$paid"] } } },
        ],
        "cursor": { "batchSize": 777 },
        "$db": "shop",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let all = drain(router, resp.body);
    assert_eq!(all.len(), 5000, "full result across pages");
    let amounts: Vec<i64> = all.iter().map(|d| num(d, "amount") as i64).collect();
    let mut sorted_amounts = amounts.clone();
    sorted_amounts.sort_unstable_by(|a, b| b.cmp(a));
    assert_eq!(
        amounts, sorted_amounts,
        "global order preserved across getMore"
    );
    for row in &all {
        let id = row.get_i32("_id").expect("_id survives computed $project") as usize;
        let (customer, _, items, paid) = &shop.orders[id];
        let amount: i64 = items.iter().map(|(_, p, q)| p * q).sum();
        assert_eq!(num(row, "amount"), amount as f64, "order of {}", customer);
        assert_eq!(
            num(row, "due"),
            (amount - paid) as f64,
            "computed due field"
        );
        assert!(
            row.get("items").is_none(),
            "computed $project excludes unlisted fields"
        );
    }

    // ---- 8. Mixed read-modify-write: $inc + positional in one update.
    let resp = router.handle(op(doc! {
        "update": "orders",
        "updates": [{
            "q": { "_id": 0, "items.sku": "SKU-1" },
            "u": { "$inc": { "items.$.qty": 1, "amount": 0 } },
        }],
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let d = router.handle(op(
        doc! { "find": "orders", "filter": { "_id": 0 }, "$db": "shop" },
    ));
    let d = first_batch(&d.body).remove(0);
    let order0 = &shop.orders[0];
    if let Some((_, p, _)) = order0.2.iter().find(|(sku, _, _)| *sku == 1) {
        let idx = order0.2.iter().position(|(sku, _, _)| *sku == 1).unwrap();
        let qty_after = d.get_array("items").unwrap()[idx]
            .as_document()
            .unwrap()
            .get_i32("qty")
            .unwrap();
        assert_eq!(
            qty_after as i64,
            p + 1,
            "positional $inc on the matched line"
        );
    }
}

/// Conformance for the loud-failure contract: unsupported features must
/// produce shaped errors, never silent wrong answers.
#[test]
fn unsupported_features_fail_loudly() {
    let router = {
        let e = Arc::new(Engine::new());
        e.insert_documents("t", "c", vec![doc! { "_id": 1, "loc": [1.0, 2.0] }])
            .unwrap();
        Router::new(e)
    };

    let cases = [
        // geospatial
        doc! {
            "find": "c",
            "filter": { "loc": { "$near": { "$geometry": { "type": "Point", "coordinates": [0.0, 0.0] } } } },
            "$db": "t",
        },
        // $text without a text index
        doc! { "find": "c", "filter": { "$text": { "$search": "x" } }, "$db": "t" },
    ];
    for body in cases {
        let resp = router.handle(op(body));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(0.0)),
            "unsupported feature must fail loudly: {:?}",
            resp.body
        );
        assert!(
            resp.body.get("code").is_some() || resp.body.get_str("errmsg").is_ok(),
            "error must carry a code or message: {:?}",
            resp.body
        );
    }
}
