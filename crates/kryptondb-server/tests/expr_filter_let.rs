//! `$expr` and `let` must work end-to-end at realistic scale.
//!
//! Field-vs-field comparison is impossible without `$expr`; applications do it
//! constantly (`amount > paid`, `end > start`). These tests generate a
//! deterministic 6,000-order corpus, compute the expected answer in the test,
//! and hold the wire path to that exact number.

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

/// getMore replies carry `nextBatch`; `find` replies carry `firstBatch`.
fn any_batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor").and_then(|v| v.as_document()) {
        Some(c) => match (c.get("nextBatch"), c.get("firstBatch")) {
            (Some(Bson::Array(a)), _) | (None, Some(Bson::Array(a))) => {
                a.iter().filter_map(|v| v.as_document().cloned()).collect()
            }
            _ => vec![],
        },
        None => vec![],
    }
}

/// A real driver pages a cursor with getMore until it is exhausted. Find
/// responses default to a 101-doc firstBatch; drain the rest.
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
        let got = any_batch(&resp);
        if got.is_empty() {
            break;
        }
        out.extend(got);
    }
    out
}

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

const N_ORDERS: i64 = 6000;

/// 6,000 realistic orders: 1–4 line items, amount = Σ price·qty, partial
/// payments, four statuses, three channels, created over the last ~8 days.
fn order_corpus(now0_millis: i64) -> Vec<(Document, OrderFacts)> {
    let channels = ["web", "retail", "partner"];
    let statuses = ["open", "shipped", "delivered", "cancelled"];
    let mut rng = Lcg(0xDEADBEEF);
    let mut out = Vec::with_capacity(N_ORDERS as usize);
    for i in 0..N_ORDERS {
        let n_items = 1 + (rng.next() % 4) as i64;
        let mut items = Vec::new();
        let mut amount = 0i64;
        for _ in 0..n_items {
            let price = 5 + (rng.next() % 196) as i64;
            let qty = 1 + (rng.next() % 5) as i64;
            amount += price * qty;
            items.push(doc! {
                "sku": format!("SKU-{}", rng.next() % 1000),
                "price": price as i32,
                "qty": qty as i32,
            });
        }
        let fully_paid = rng.next() % 100 < 70;
        let paid = if fully_paid {
            amount
        } else {
            (amount * ((rng.next() % 80 + 10) as i64)) / 100
        };
        let status = statuses[(rng.next() % 4) as usize];
        let channel = channels[(rng.next() % 3) as usize];
        // Ages 0..12,000 minutes (i·2): just under the 7-day boundary for the
        // newest 960 docs.
        let created_ms = now0_millis - (i % 9000) * 2 * 60_000;
        let d = doc! {
            "_id": i as i32,
            "customer": format!("cust-{}", i % 40),
            "channel": channel,
            "status": status,
            "items": items,
            "amount": amount as i32,
            "paid": paid as i32,
            "created_at": Bson::DateTime(bson::DateTime::from_millis(created_ms)),
        };
        out.push((
            d,
            OrderFacts {
                amount,
                paid,
                status: status.to_string(),
                channel: channel.to_string(),
            },
        ));
    }
    out
}

#[derive(Clone)]
struct OrderFacts {
    amount: i64,
    paid: i64,
    status: String,
    channel: String,
}

fn corpus_router() -> (Router, Vec<OrderFacts>, i64) {
    let e = Arc::new(Engine::new());
    let now0 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let pairs = order_corpus(now0);
    let facts: Vec<OrderFacts> = pairs.iter().map(|(_, f)| f.clone()).collect();
    let docs: Vec<Document> = pairs.into_iter().map(|(d, _)| d).collect();
    e.insert_documents("shop", "orders", docs).unwrap();
    (Router::new(e), facts, now0)
}

/// `$expr` field-vs-field comparison in `find` must return exactly the docs
/// where amount > paid among open orders, at 6,000-doc scale.
#[test]
fn expr_find_field_vs_field_at_scale() {
    let (router, facts, _) = corpus_router();

    let resp = router.handle(op(doc! {
        "find": "orders",
        "filter": { "status": "open", "$expr": { "$gt": ["$amount", "$paid"] } },
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = drain(&router, resp.body);

    let expected: Vec<&OrderFacts> = facts
        .iter()
        .filter(|f| f.status == "open" && f.amount > f.paid)
        .collect();
    assert_eq!(
        batch.len() as i64,
        expected.len() as i64,
        "find with $expr must return exactly the matching docs"
    );
    // Every returned doc must genuinely satisfy the predicate.
    for d in &batch {
        let (amount, paid) = (
            d.get_i32("amount").unwrap_or_default() as i64,
            d.get_i32("paid").unwrap_or_default() as i64,
        );
        assert!(
            amount > paid,
            "returned doc violates $expr predicate: {:?}",
            d
        );
        assert_eq!(d.get_str("status").ok(), Some("open"));
    }
    // And the count command must agree.
    let resp = router.handle(op(doc! {
        "count": "orders",
        "query": { "status": "open", "$expr": { "$gt": ["$amount", "$paid"] } },
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(
        resp.body.get("n").and_then(as_i64_pub),
        Some(expected.len() as i64),
        "count with $expr must agree with find: {:?}",
        resp.body
    );
}

/// `let` bindings must flow through aggregate `$match` `$expr`, including
/// bindings computed by arithmetic inside `let` itself.
#[test]
fn expr_aggregate_match_with_let_at_scale() {
    let (router, facts, _) = corpus_router();

    // minAmount is *computed* in let: 40 × 5 = 200. mongod allows expressions
    // in let, not just literals.
    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "let": { "minAmount": { "$multiply": [40, 5] }, "chan": "web" },
        "pipeline": [
            { "$match": { "$expr": { "$and": [
                { "$gte": ["$amount", "$$minAmount"] },
                { "$eq": ["$channel", "$$chan"] },
            ] } } },
            { "$count": "n" },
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

    let expected = facts
        .iter()
        .filter(|f| f.amount >= 200 && f.channel == "web")
        .count();
    assert_eq!(batch.len(), 1, "expected one $count doc, got {:?}", batch);
    let n = batch[0]
        .get("n")
        .map(|v| match v {
            Bson::Int32(i) => *i as i64,
            Bson::Int64(i) => *i,
            _ => -1,
        })
        .unwrap_or(-1);
    assert_eq!(
        n as usize, expected,
        "$match with let-bound $expr must filter exactly the matching docs"
    );

    // A full $group over the same let-bound match must agree too.
    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "let": { "minAmount": { "$multiply": [40, 5] }, "chan": "web" },
        "pipeline": [
            { "$match": { "$expr": { "$and": [
                { "$gte": ["$amount", "$$minAmount"] },
                { "$eq": ["$channel", "$$chan"] },
            ] } } },
            { "$group": { "_id": null, "revenue": { "$sum": "$amount" } } },
        ],
        "$db": "shop",
    }));
    let batch = first_batch(&resp.body);
    let expected_revenue: i64 = facts
        .iter()
        .filter(|f| f.amount >= 200 && f.channel == "web")
        .map(|f| f.amount)
        .sum();
    assert_eq!(batch.len(), 1);
    let revenue = batch[0]
        .get("revenue")
        .map(|v| match v {
            Bson::Int32(i) => *i as i64,
            Bson::Int64(i) => *i,
            _ => -1,
        })
        .unwrap_or(-1);
    assert_eq!(revenue, expected_revenue, "$sum over let-filtered docs");
}

/// `let` with `$$NOW` arithmetic: Date − number must yield a Date (mongod
/// semantics), so a 7-day cutoff can be computed server-side.
#[test]
fn let_with_now_date_arithmetic() {
    let e = Arc::new(Engine::new());
    let now0 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    e.insert_documents(
        "shop",
        "events",
        vec![
            doc! { "_id": 1, "name": "ancient",
            "at": Bson::DateTime(bson::DateTime::from_millis(now0 - 30 * 86_400_000)) },
            doc! { "_id": 2, "name": "recent",
            "at": Bson::DateTime(bson::DateTime::from_millis(now0 - 60_000)) },
        ],
    )
    .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "find": "events",
        "let": { "cutoff": { "$subtract": ["$$NOW", 7 * 86_400_000] } },
        "filter": { "$expr": { "$lt": ["$at", "$$cutoff"] } },
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    let names: Vec<&str> = batch
        .iter()
        .filter_map(|d| d.get_str("name").ok())
        .collect();
    assert_eq!(
        names,
        vec!["ancient"],
        "$$NOW − 7d cutoff must select only the 30-day-old doc: {:?}",
        batch
    );
}

/// `$expr` coerces to boolean like mongod: false, 0, null and missing are
/// falsy; true and 1 are truthy.
#[test]
fn expr_truthiness_matches_mongod() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "flags",
        vec![
            doc! { "_id": 1, "f": true },
            doc! { "_id": 2, "f": false },
            doc! { "_id": 3, "f": 0 },
            doc! { "_id": 4, "f": 1 },
            doc! { "_id": 5, "f": Bson::Null },
            doc! { "_id": 6 },
        ],
    )
    .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "find": "flags",
        "filter": { "$expr": "$f" },
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    let mut ids: Vec<i32> = batch.iter().filter_map(|d| d.get_i32("_id").ok()).collect();
    ids.sort();
    assert_eq!(
        ids,
        vec![1, 4],
        "$expr truthiness must match mongod: {:?}",
        batch
    );
}

/// An unknown operator inside `$expr` must fail validation loudly, in find
/// and in aggregate $match, never silently match nothing.
#[test]
fn expr_rejects_unknown_operator() {
    let (router, _, _) = corpus_router();

    for body in [
        doc! {
            "find": "orders",
            "filter": { "$expr": { "$definitelyNotAnOp": 1 } },
            "$db": "shop",
        },
        doc! {
            "aggregate": "orders",
            "pipeline": [{ "$match": { "$expr": { "$definitelyNotAnOp": 1 } } }],
            "$db": "shop",
        },
    ] {
        let resp = router.handle(op(body));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(0.0)),
            "unknown operator in $expr must fail loudly: {:?}",
            resp.body
        );
    }
}

/// `let` must also reach the aggregate `count_documents` fast path: the
/// shortcut pipeline still honors `$expr` filters bound from `let`.
#[test]
fn let_reaches_count_documents_path() {
    let (router, facts, _) = corpus_router();

    let expected = facts.iter().filter(|f| f.amount > f.paid).count();
    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "let": { "zero": 0 },
        "pipeline": [
            { "$match": { "$expr": { "$gt": ["$amount", { "$add": ["$paid", "$$zero"] }] } } },
            { "$group": { "_id": null, "n": { "$sum": 1 } } },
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
    let n = batch[0]
        .get("n")
        .map(|v| match v {
            Bson::Int32(i) => *i as i64,
            Bson::Int64(i) => *i,
            _ => -1,
        })
        .unwrap_or(-1);
    assert_eq!(n as usize, expected);
}

/// Small helper mirroring `common::as_i64` for reading counts of either int
/// width out of replies.
fn as_i64_pub(v: &Bson) -> Option<i64> {
    match v {
        Bson::Int32(i) => Some(*i as i64),
        Bson::Int64(i) => Some(*i),
        Bson::Double(d) => Some(*d as i64),
        _ => None,
    }
}
