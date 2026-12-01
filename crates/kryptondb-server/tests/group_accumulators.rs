//! $group accumulator completeness and mongod edge semantics, at scale.
//!
//! The 6,000-order corpus is grouped by customer and every accumulator's
//! output is cross-checked against values computed in the test. Error codes
//! follow mongod (15955 missing _id, 40234 non-accumulator, 40238 multi-op).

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
const CUSTOMERS: usize = 40;

struct Order {
    customer: usize,
    amount: i64,
    channel: String,
}

fn corpus() -> Vec<Order> {
    let channels = ["web", "retail", "partner"];
    let mut rng = Lcg(0x5EED);
    (0..N_ORDERS)
        .map(|_| {
            let items = 1 + (rng.next() % 4) as i64;
            let amount: i64 = (0..items)
                .map(|_| (5 + rng.next() % 196) as i64 * (1 + rng.next() % 5) as i64)
                .sum();
            Order {
                customer: (rng.next() % CUSTOMERS as u64) as usize,
                amount,
                channel: channels[(rng.next() % 3) as usize].to_string(),
            }
        })
        .collect()
}

fn router_with(orders: &[Order]) -> Router {
    let e = Arc::new(Engine::new());
    let docs: Vec<Document> = orders
        .iter()
        .enumerate()
        .map(|(i, o)| {
            doc! {
                "_id": i as i32,
                "customer": format!("cust-{:02}", o.customer),
                "amount": o.amount as i32,
                "channel": o.channel.clone(),
            }
        })
        .collect();
    e.insert_documents("shop", "orders", docs).unwrap();
    Router::new(e)
}

fn num(d: &Document, k: &str) -> f64 {
    match d.get(k) {
        Some(Bson::Int32(i)) => *i as f64,
        Some(Bson::Int64(i)) => *i as f64,
        Some(Bson::Double(f)) => *f,
        other => panic!("expected numeric {:?} at {}: {:?}", other, k, d),
    }
}

/// Every statistical accumulator must match values computed from the corpus.
#[test]
fn stats_at_scale_match_computed() {
    let orders = corpus();
    let router = router_with(&orders);

    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "pipeline": [{ "$group": {
            "_id": "$customer",
            "revenue": { "$sum": "$amount" },
            "avg": { "$avg": "$amount" },
            "min": { "$min": "$amount" },
            "max": { "$max": "$amount" },
            "n": { "$count": {} },
            "spread": { "$stdDevPop": "$amount" },
            "spreadSample": { "$stdDevSamp": "$amount" },
        } }],
        "$db": "shop",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    assert_eq!(
        batch.len(),
        CUSTOMERS,
        "one row per customer: {:?}",
        batch.len()
    );

    // Expected values per customer, computed in the test.
    let mut by_cust: Vec<Vec<i64>> = vec![Vec::new(); CUSTOMERS];
    for o in &orders {
        by_cust[o.customer].push(o.amount);
    }
    let mut checked = 0;
    for row in &batch {
        let idx = match row.get("_id") {
            Some(Bson::String(s)) => s.trim_start_matches("cust-").parse::<usize>().unwrap(),
            other => panic!("string _id expected: {:?}", other),
        };
        let vals = &by_cust[idx];
        let sum: i64 = vals.iter().sum();
        let min = *vals.iter().min().unwrap();
        let max = *vals.iter().max().unwrap();
        assert_eq!(num(row, "revenue"), sum as f64, "customer {} sum", idx);
        assert_eq!(num(row, "n"), vals.len() as f64, "customer {} count", idx);
        assert_eq!(num(row, "min"), min as f64, "customer {} min", idx);
        assert_eq!(num(row, "max"), max as f64, "customer {} max", idx);
        let mean = sum as f64 / vals.len() as f64;
        assert!(
            (num(row, "avg") - mean).abs() < 1e-9,
            "customer {} avg",
            idx
        );
        let var_pop: f64 =
            vals.iter().map(|v| (*v as f64 - mean).powi(2)).sum::<f64>() / vals.len() as f64;
        assert!(
            (num(row, "spread") - var_pop.sqrt()).abs() < 1e-9,
            "customer {} stdDevPop",
            idx
        );
        if vals.len() > 1 {
            let var_samp: f64 = vals.iter().map(|v| (*v as f64 - mean).powi(2)).sum::<f64>()
                / (vals.len() - 1) as f64;
            assert!(
                (num(row, "spreadSample") - var_samp.sqrt()).abs() < 1e-9,
                "customer {} stdDevSamp: engine={} test={} n={}",
                idx,
                num(row, "spreadSample"),
                var_samp.sqrt(),
                vals.len()
            );
        }
        checked += 1;
    }
    assert_eq!(checked, CUSTOMERS);
}

/// N-selectors and top/bottom accumulate over sorted buckets.
#[test]
fn n_selectors_and_top_bottom() {
    let e = Arc::new(Engine::new());
    let scores = [
        ("alice", 90),
        ("alice", 70),
        ("alice", 85),
        ("alice", 60),
        ("bob", 55),
        ("bob", 95),
        ("bob", 40),
    ];
    let docs: Vec<Document> = scores
        .iter()
        .enumerate()
        .map(|(i, (name, score))| doc! { "_id": i as i32, "name": name, "score": score })
        .collect();
    e.insert_documents("t", "scores", docs).unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "scores",
        "pipeline": [{ "$group": {
            "_id": "$name",
            "top2": { "$maxN": { "n": 2, "input": "$score" } },
            "bottom2": { "$minN": { "n": 2, "input": "$score" } },
            "first2": { "$firstN": { "n": 2, "input": "$score" } },
            "last2": { "$lastN": { "n": 2, "input": "$score" } },
            "best": { "$top": { "sortBy": { "score": -1 }, "output": "$score" } },
            "worst": { "$bottom": { "sortBy": { "score": -1 }, "output": "$score" } },
            "top2docs": { "$topN": { "n": 2, "sortBy": { "score": -1 }, "output": "$score" } },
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
    assert_eq!(batch.len(), 2);

    let arr = |d: &Document, k: &str| -> Vec<i64> {
        d.get_array(k)
            .unwrap()
            .iter()
            .map(|v| match v {
                Bson::Int32(i) => *i as i64,
                Bson::Int64(i) => *i,
                Bson::Double(f) => *f as i64,
                _ => -1,
            })
            .collect()
    };
    for row in &batch {
        let name = row.get_str("_id").unwrap();
        if name == "alice" {
            // Insertion order: 90, 70, 85, 60.
            assert_eq!(arr(row, "top2"), vec![90, 85], "maxN sorted desc");
            assert_eq!(arr(row, "bottom2"), vec![60, 70], "minN sorted asc");
            assert_eq!(arr(row, "first2"), vec![90, 70], "firstN preserves order");
            assert_eq!(arr(row, "last2"), vec![85, 60], "lastN preserves order");
            assert_eq!(num(row, "best"), 90.0, "$top returns one value");
            assert_eq!(num(row, "worst"), 60.0, "$bottom returns one value");
            assert_eq!(arr(row, "top2docs"), vec![90, 85], "topN by sortBy");
        } else {
            // Insertion order: 55, 95, 40.
            assert_eq!(arr(row, "top2"), vec![95, 55]);
            assert_eq!(arr(row, "bottom2"), vec![40, 55]);
            assert_eq!(arr(row, "first2"), vec![55, 95]);
            assert_eq!(arr(row, "last2"), vec![95, 40]);
            assert_eq!(num(row, "best"), 95.0);
            assert_eq!(num(row, "worst"), 40.0);
        }
    }
}

/// $mergeObjects folds subdocuments; $percentile/$median interpolate exactly.
#[test]
fn merge_objects_and_percentiles() {
    let e = Arc::new(Engine::new());
    // 9 values so discrete and continuous percentile answers are clean.
    let vals = [10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0];
    let docs: Vec<Document> = vals
        .iter()
        .enumerate()
        .map(|(i, v)| {
            doc! { "_id": i as i32, "grp": 1, "v": *v,
            "meta": { "src": "sensor", "idx": i as i32 } }
        })
        .collect();
    e.insert_documents("t", "m", docs).unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "m",
        "pipeline": [{ "$group": {
            "_id": "$grp",
            "merged": { "$mergeObjects": "$meta" },
            // mongod's `p` values are FRACTIONS in [0.0, 1.0] and the
            // only method is "approximate" (probed 8.3.9).
            "p25": { "$percentile": { "input": "$v", "p": [0.25, 0.5], "method": "approximate" } },
            "med": { "$median": { "input": "$v", "method": "approximate" } },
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
    let merged = row.get_document("merged").unwrap();
    assert_eq!(merged.get_str("src").ok(), Some("sensor"));
    assert_eq!(merged.get_i32("idx").ok(), Some(8), "later docs win");
    let ps = row
        .get_array("p25")
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect::<Vec<_>>();
    // mongod's rank: max(0, ceil(n * p) - 1) → ceil(2.25)-1 = 2 → 30;
    // ceil(4.5)-1 = 4 → 50. The median is the 0.5 percentile.
    assert_eq!(ps, vec![30.0, 50.0], "percentiles");
    assert_eq!(row.get_f64("med").ok(), Some(50.0), "median");
}

/// mongod's `$count` answers an Int32, in the stage form and as the
/// group accumulator (probed 8.3.9).
#[test]
fn count_answers_an_int32() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "m",
        vec![doc! { "_id": 1, "v": 1.0 }, doc! { "_id": 2, "v": 2.0 }],
    )
    .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "m",
        "pipeline": [{ "$count": "n" }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch[0].get("n"), Some(&Bson::Int32(2)), "{:?}", batch[0]);

    let resp = router.handle(op(doc! {
        "aggregate": "m",
        "pipeline": [{ "$group": { "_id": null, "n": { "$count": {} } } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch[0].get("n"), Some(&Bson::Int32(2)), "{:?}", batch[0]);
}

/// mongod's percentile validation (probed 8.3.9): the IDL requires
/// `method` and `input`, `p` must be an array of fractions in [0.0, 1.0],
/// and only "approximate" is implemented.
#[test]
fn percentile_validation_matches_mongod() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "m", vec![doc! { "_id": 1, "v": 1.0 }])
        .unwrap();
    let router = Router::new(e);

    for (acc, code, errmsg) in [
        (
            doc! { "$percentile": { "p": [0.5], "input": "$v" } },
            40414,
            "BSON field '$percentile.method' is missing but a required field",
        ),
        (
            doc! { "$percentile": { "p": [0.5], "method": "approximate" } },
            40414,
            "BSON field '$percentile.input' is missing but a required field",
        ),
        (
            doc! { "$percentile": { "input": "$v", "method": "approximate" } },
            40414,
            "BSON field '$percentile.p' is missing but a required field",
        ),
        (
            doc! { "$percentile": { "p": 0.5, "input": "$v", "method": "approximate" } },
            7750301,
            "The $percentile 'p' field must be an array of numbers from [0.0, 1.0], but found: 0.5",
        ),
        (
            doc! { "$percentile": { "p": [50.0], "input": "$v", "method": "approximate" } },
            7750303,
            "The $percentile 'p' field must be an array of numbers from [0.0, 1.0], but found: 50",
        ),
        (
            doc! { "$percentile": { "p": [0.5], "input": "$v", "method": "exact" } },
            2,
            "Currently only 'approximate' can be used as a percentile 'method'.",
        ),
    ] {
        let resp = router.handle(op(doc! {
            "aggregate": "m",
            "pipeline": [{ "$group": { "_id": null, "v": acc } }],
            "$db": "t",
        }));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(0.0)),
            "{:?}",
            resp.body
        );
        assert_eq!(resp.body.get_i32("code"), Ok(code), "{:?}", resp.body);
        assert_eq!(resp.body.get_str("errmsg"), Ok(errmsg), "{:?}", resp.body);
    }
}

/// mongod's expression form of the percentile operators: the accumulator
/// over the input expression's value (an array is expanded).
#[test]
fn percentile_expression_form_matches_mongod() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "m",
        vec![doc! { "_id": 1, "v": 1.0 }, doc! { "_id": 2, "v": 2.0 }],
    )
    .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "m",
        "pipeline": [{ "$project": {
            "p": { "$percentile": { "p": [0.5], "input": "$v", "method": "approximate" } },
            "med": { "$median": { "input": "$v", "method": "approximate" } },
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
    assert_eq!(batch.len(), 2, "{:?}", batch);
    // One document at a time: the percentile of a single value is itself.
    assert_eq!(
        batch[0].get_array("p").unwrap(),
        &vec![Bson::Double(1.0)],
        "{:?}",
        batch[0]
    );
    assert_eq!(batch[0].get_f64("med").ok(), Some(1.0), "{:?}", batch[0]);
    assert_eq!(batch[1].get_f64("med").ok(), Some(2.0), "{:?}", batch[1]);

    // An array input is expanded into the accumulator's values.
    let resp = router.handle(op(doc! {
        "aggregate": "m",
        "pipeline": [{ "$project": {
            "p": { "$percentile": { "p": [0.5], "input": [1.0, 2.0, 3.0], "method": "approximate" } },
        } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(
        batch[0].get_array("p").unwrap(),
        &vec![Bson::Double(2.0)],
        "{:?}",
        batch[0]
    );
}

/// mongod's edge semantics: missing _id → 15955, non-accumulator → 40234,
/// multi-op accumulator → 40238, empty-input constant _id → one row of empty
/// accumulations, doc-referencing _id → no rows.
#[test]
fn group_edge_semantics() {
    let router = {
        let e = Arc::new(Engine::new());
        e.insert_documents("t", "empty", vec![]).unwrap();
        e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": 5 }])
            .unwrap();
        Router::new(e)
    };

    // Missing _id.
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$group": { "total": { "$sum": "$v" } } }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(15955)),
        "{:?}",
        resp.body
    );

    // Non-document accumulator value.
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$group": { "_id": null, "total": 5 } }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(40234)),
        "{:?}",
        resp.body
    );

    // Multi-operator accumulator.
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$group": { "_id": null, "x": { "$sum": 1, "$max": 2 } } }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(40238)),
        "{:?}",
        resp.body
    );

    // Empty input + constant _id → one row of empty accumulations.
    let resp = router.handle(op(doc! {
        "aggregate": "empty",
        "pipeline": [{ "$group": {
            "_id": null,
            "sum": { "$sum": "$v" },
            "avg": { "$avg": "$v" },
            "min": { "$min": "$v" },
            "max": { "$max": "$v" },
            "first": { "$first": "$v" },
            "pushed": { "$push": "$v" },
            "set": { "$addToSet": "$v" },
            "n": { "$count": {} },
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
    assert_eq!(
        batch.len(),
        1,
        "constant _id emits one empty row: {:?}",
        batch
    );
    let row = &batch[0];
    assert_eq!(row.get("_id"), Some(&Bson::Null));
    assert_eq!(num(row, "sum"), 0.0, "$sum of nothing is 0");
    assert_eq!(row.get("avg"), Some(&Bson::Null));
    assert_eq!(row.get("min"), Some(&Bson::Null));
    assert_eq!(row.get("max"), Some(&Bson::Null));
    assert_eq!(row.get("first"), Some(&Bson::Null));
    assert_eq!(row.get_array("pushed").unwrap(), &vec![]);
    assert_eq!(row.get_array("set").unwrap(), &vec![]);
    assert_eq!(num(row, "n"), 0.0);

    // Empty input + constant expression _id ({$add: [1,2]}) → one row.
    let resp = router.handle(op(doc! {
        "aggregate": "empty",
        "pipeline": [{ "$group": { "_id": { "$add": [1, 2] }, "n": { "$count": {} } } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 1, "{:?}", batch);
    assert_eq!(batch[0].get("_id"), Some(&Bson::Int32(3)));

    // Empty input + _id referencing the document → no rows.
    let resp = router.handle(op(doc! {
        "aggregate": "empty",
        "pipeline": [{ "$group": { "_id": "$v", "n": { "$count": {} } } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(
        batch.len(),
        0,
        "doc-referencing _id emits nothing on empty input"
    );

    // Empty input + $$NOW _id → one row ($$NOW is a constant).
    let resp = router.handle(op(doc! {
        "aggregate": "empty",
        "pipeline": [{ "$group": { "_id": "$$NOW", "n": { "$count": {} } } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 1, "$$NOW is constant: {:?}", batch);
    assert!(matches!(batch[0].get("_id"), Some(Bson::DateTime(_))));
}

/// Cross-type $min/$max follow MongoDB's canonical order: Null < Numbers <
/// String < Object < Array < ObjectId < Boolean < Date.
#[test]
fn min_max_cross_type_canonical_order() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "mixed",
        vec![
            doc! { "_id": 1, "g": 1, "v": Bson::DateTime(bson::DateTime::from_millis(1000)) },
            doc! { "_id": 2, "g": 1, "v": Bson::Null },
            doc! { "_id": 3, "g": 1, "v": 42 },
            doc! { "_id": 4, "g": 1, "v": "abc" },
        ],
    )
    .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "aggregate": "mixed",
        "pipeline": [{ "$group": { "_id": "$g", "lo": { "$min": "$v" }, "hi": { "$max": "$v" } } }],
        "$db": "t",
    }));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 1);
    assert_eq!(
        batch[0].get("lo"),
        Some(&Bson::Null),
        "null sorts below numbers"
    );
    assert!(
        matches!(batch[0].get("hi"), Some(Bson::DateTime(_))),
        "dates sort above strings/numbers/bools: {:?}",
        batch[0]
    );
}

#[test]
fn unary_set_accumulators_81() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "g",
        "c",
        vec![
            doc! { "_id": 1, "arr": [1, 2] },
            doc! { "_id": 2, "arr": [2, 3] },
            doc! { "_id": 3, "arr": [] },
        ],
    )
    .unwrap();
    let r = Router::new(e);
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$group": {
            "_id": Bson::Null,
            "u": { "$setUnion": "$arr" },
            "c": { "$concatArrays": "$arr" },
        } }],
        "cursor": {},
        "$db": "g",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = first_batch(&resp.body);
    let row = &batch[0];
    let mut union: Vec<i32> = row
        .get_array("u")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_i32())
        .collect();
    union.sort_unstable();
    assert_eq!(union, vec![1, 2, 3]);
    let concat: Vec<i32> = row
        .get_array("c")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_i32())
        .collect();
    assert_eq!(concat, vec![1, 2, 2, 3]);

    // Non-array input is 40234, like mongod's typed accumulator errors.
    let e = Arc::new(Engine::new());
    e.insert_documents("g", "c", vec![doc! { "_id": 1, "arr": 5 }])
        .unwrap();
    let r = Router::new(e);
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$group": { "_id": Bson::Null, "u": { "$setUnion": "$arr" } } }],
        "cursor": {},
        "$db": "g",
    }));
    assert_eq!(resp.body.get_i32("code"), Ok(40234), "{:?}", resp.body);
}

/// $sum's lanes, transcribed from mongod 8.3.9 (probe52/52b): the
/// DoubleDoubleSummation with `_sum`-only getDouble, the Int32→Long→Double
/// total-type ladder with the fitsLong addend boundary, and the decimal
/// join `decimalTotal.add(nonDecimalTotal.getDecimal())`.
#[test]
fn sum_lanes_match_mongod() {
    let router = Router::new(Arc::new(Engine::new()));
    let group = |vals: Vec<Bson>| -> Bson {
        let docs: Vec<Document> = vals
            .iter()
            .enumerate()
            .map(|(i, v)| doc! { "_id": i as i32, "x": v.clone() })
            .collect();
        router.handle(op(doc! { "drop": "orders", "$db": "t" }));
        let ins = router.handle(op(doc! {
            "insert": "orders", "documents": docs, "ordered": false, "$db": "t",
        }));
        assert_eq!(ins.body.get_f64("ok"), Ok(1.0), "{:?}", ins.body);
        let resp = router.handle(op(doc! {
            "aggregate": "orders",
            "pipeline": [{ "$group": { "_id": null, "v": { "$sum": "$x" } } }],
            "cursor": {},
            "$db": "t",
        }));
        let batch = first_batch(&resp.body);
        batch[0].get("v").cloned().unwrap_or(Bson::Null)
    };
    let long = |l: i64| Bson::Int64(l);

    // Compensated double summation: naive f64 gives 0.9999999999999999.
    assert_eq!(
        group((0..10).map(|_| Bson::Double(0.1)).collect()),
        Bson::Double(1.0)
    );
    // The addend survives an exact cancellation but not a _sum-only one.
    assert_eq!(
        group(vec![
            Bson::Double(1e16),
            Bson::Double(1.0),
            Bson::Double(1.0),
            Bson::Double(-1e16)
        ]),
        Bson::Double(2.0)
    );
    assert_eq!(
        group(vec![
            Bson::Double(1e100),
            Bson::Double(1.0),
            Bson::Double(-1e100)
        ]),
        Bson::Double(0.0)
    );
    assert_eq!(
        group(vec![
            Bson::Double(1e100),
            Bson::Double(1.0),
            Bson::Double(-1e100),
            Bson::Double(1.0)
        ]),
        Bson::Double(2.0)
    );

    // Int32 values wrap through the lane and emit Long past Int32's range.
    assert_eq!(
        group(vec![Bson::Int32(2_147_483_647), Bson::Int32(1)]),
        long(2_147_483_648)
    );
    assert_eq!(
        group(vec![
            Bson::Int32(2_147_483_647),
            Bson::Int32(1),
            Bson::Int32(-1)
        ]),
        Bson::Int32(2_147_483_647)
    );

    // A Long sum that overflows becomes a Double; a later correction that
    // brings it back inside Long's range becomes a Long again (the addend
    // boundary check).
    assert_eq!(
        group(vec![long(i64::MAX), long(1)]),
        Bson::Double(9_223_372_036_854_776_000.0)
    );
    assert_eq!(
        group(vec![long(i64::MAX), long(1), long(-1)]),
        long(i64::MAX)
    );

    // A decimal input promotes the whole total to Decimal128 with the
    // non-decimal lane converted at 34 digits: 1 + 0.5 + 2 + D("0.5") is
    // the decimal 4.0.
    let mixed = group(vec![
        Bson::Int32(1),
        Bson::Double(0.5),
        long(2),
        Bson::Decimal128("0.5".parse::<bson::Decimal128>().unwrap()),
    ]);
    let Bson::Decimal128(raw) = mixed else {
        panic!("expected a decimal total, got {mixed:?}")
    };
    let view = kryptondb_core::dec128::decode(&raw);
    assert_eq!(view.coeff, 40, "{view:?}");
    assert_eq!(view.exp, -1, "{view:?}");

    // Empty and non-numeric groups are Int32 zero.
    assert_eq!(group(vec![Bson::Null, Bson::Null]), Bson::Int32(0));
}

/// $stdDevPop/$stdDevSamp are Welford's online algorithm with the
/// delta != 0 guard (accumulator_std_dev.cpp), bit-parity with mongod's
/// probed values.
#[test]
fn stddev_is_welford_like_mongod() {
    let router = Router::new(Arc::new(Engine::new()));
    let sd = |op_name: &str, vals: Vec<Bson>| -> Bson {
        let docs: Vec<Document> = vals
            .iter()
            .enumerate()
            .map(|(i, v)| doc! { "_id": i as i32, "x": v.clone() })
            .collect();
        router.handle(op(doc! { "drop": "orders", "$db": "t" }));
        let ins = router.handle(op(doc! {
            "insert": "orders", "documents": docs, "ordered": false, "$db": "t",
        }));
        assert_eq!(ins.body.get_f64("ok"), Ok(1.0), "{:?}", ins.body);
        let resp = router.handle(op(doc! {
            "aggregate": "orders",
            "pipeline": [{ "$group": { "_id": null, "v": { op_name: "$x" } } }],
            "cursor": {},
            "$db": "t",
        }));
        let batch = first_batch(&resp.body);
        batch[0].get("v").cloned().unwrap_or(Bson::Null)
    };

    assert_eq!(
        sd("$stdDevPop", (1..=4).map(Bson::Int32).collect()),
        Bson::Double(1.118_033_988_749_895)
    );
    assert_eq!(
        sd("$stdDevSamp", (1..=4).map(Bson::Int32).collect()),
        Bson::Double(1.290_994_448_735_805_6)
    );
    // Ten identical doubles: variance 0.
    assert_eq!(
        sd("$stdDevPop", (0..10).map(|_| Bson::Double(0.1)).collect()),
        Bson::Double(0.0)
    );
    // Welford's compensation on a catastrophic corpus.
    assert_eq!(
        sd(
            "$stdDevPop",
            vec![Bson::Double(1e16), Bson::Double(1.0), Bson::Double(-1e16)]
        ),
        Bson::Double(8_164_965_809_277_260.0)
    );
    // Samp of one value and pop of nothing are null.
    assert_eq!(sd("$stdDevSamp", vec![Bson::Int32(1)]), Bson::Null);
    assert_eq!(sd("$stdDevSamp", vec![Bson::Null]), Bson::Null);
}

/// $covariancePop/$covarianceSamp are window functions only: a $group
/// usage fails with mongod's 40237, and the $setWindowFields form
/// accumulates the co-moment through DD-backed means (probe52d).
#[test]
fn covariance_is_window_only_and_matches_mongod() {
    let router = router_with(&[]);

    let resp = router.handle(op(doc! {
        "aggregate": "orders",
        "pipeline": [
            { "$group": { "_id": null, "v": { "$covariancePop": "$x" } } },
        ],
        "cursor": {},
        "$db": "t",
    }));
    assert_eq!(resp.body.get_f64("ok"), Ok(0.0), "{:?}", resp.body);
    assert_eq!(resp.body.get_i32("code"), Ok(40_237), "{:?}", resp.body);
    assert_eq!(
        resp.body.get_str("errmsg"),
        Ok("The $covariancePop accumulator is a unary operator")
    );

    // The window form over three collinear pairs: pop = 4/3, samp = 4/2.
    let pairs: Vec<Bson> = vec![
        Bson::Array(vec![Bson::Int32(1), Bson::Int32(2)]),
        Bson::Array(vec![Bson::Int32(2), Bson::Int32(4)]),
        Bson::Array(vec![Bson::Int32(3), Bson::Int32(6)]),
    ];
    let docs: Vec<Document> = pairs
        .iter()
        .enumerate()
        .map(|(i, p)| doc! { "_id": i as i32, "p": p.clone() })
        .collect();
    let r = Router::new(Arc::new(Engine::new()));
    for d in &docs {
        let ins = r.handle(op(doc! {
            "insert": "orders", "documents": [d.clone()], "$db": "t",
        }));
        assert_eq!(ins.body.get_f64("ok"), Ok(1.0), "{:?}", ins.body);
    }
    for (acc, expected) in [
        ("$covariancePop", Bson::Double(4.0 / 3.0)),
        ("$covarianceSamp", Bson::Double(2.0)),
    ] {
        let resp = r.handle(op(doc! {
            "aggregate": "orders",
            "pipeline": [{
                "$setWindowFields": {
                    "sortBy": { "_id": 1_i32 },
                    "output": { "w": { acc: "$p", "window": { "documents": [-100_i32, 100_i32] } } },
                },
            }],
            "cursor": {},
            "$db": "t",
        }));
        let batch = first_batch(&resp.body);
        assert_eq!(batch.len(), 3, "{:?}", resp.body);
        assert_eq!(batch[0].get("w"), Some(&expected), "{:?}", resp.body);
    }

    // A single pair: pop is exactly 0.0, samp null.
    let r2 = Router::new(Arc::new(Engine::new()));
    let one = doc! { "_id": 0_i32, "p": Bson::Array(vec![Bson::Int32(1), Bson::Int32(1)]) };
    r2.handle(op(
        doc! { "insert": "orders", "documents": [one], "$db": "t" },
    ));
    for (acc, expected) in [
        ("$covariancePop", Bson::Double(0.0)),
        ("$covarianceSamp", Bson::Null),
    ] {
        let resp = r2.handle(op(doc! {
            "aggregate": "orders",
            "pipeline": [{
                "$setWindowFields": {
                    "sortBy": { "_id": 1_i32 },
                    "output": { "w": { acc: "$p", "window": { "documents": [-100_i32, 100_i32] } } },
                },
            }],
            "cursor": {},
            "$db": "t",
        }));
        let batch = first_batch(&resp.body);
        assert_eq!(batch[0].get("w"), Some(&expected), "{:?}", resp.body);
    }
}

/// The driver `count_documents` fast path must reply with mongod's exact
/// `$group` output, `[{"_id": <constant>, <field>: Int32(n)}]`, with a
/// trailing pure include/exclude `$project` applied, because a user-issued
/// `$group {_id: null, n: {$sum: 1}}` is indistinguishable from the driver's
/// pipeline. Shapes and types probed on live mongod 8.3.9.
#[test]
fn count_documents_pipelines_reply_with_mongod_group_shape() {
    let router = Router::new(Arc::new(Engine::new()));
    router.handle(op(doc! {
        "insert": "c",
        "documents": [
            doc! { "a": "x", "v": 1_i32 },
            doc! { "a": "y", "v": 2_i32 },
        ],
        "$db": "t",
    }));

    let run = |pipeline: Vec<Document>| {
        let resp = router.handle(op(doc! {
            "aggregate": "c",
            "pipeline": pipeline,
            "cursor": {},
            "$db": "t",
        }));
        first_batch(&resp.body)
    };

    // $sum:1 / $count over a constant _id: Int32 count, constant echoed.
    assert_eq!(
        run(vec![
            doc! { "$group": { "_id": Bson::Null, "n": { "$sum": 1_i32 } } }
        ]),
        [doc! { "_id": Bson::Null, "n": Bson::Int32(2) }],
    );
    assert_eq!(
        run(vec![
            doc! { "$group": { "_id": 1_i32, "n": { "$sum": 1_i32 } } }
        ]),
        [doc! { "_id": Bson::Int32(1), "n": Bson::Int32(2) }],
    );
    assert_eq!(
        run(vec![
            doc! { "$group": { "_id": "x", "n": { "$sum": 1_i32 } } }
        ]),
        [doc! { "_id": "x", "n": Bson::Int32(2) }],
    );
    assert_eq!(
        run(vec![
            doc! { "$group": { "_id": Bson::Null, "c": { "$count": {} } } }
        ]),
        [doc! { "_id": Bson::Null, "c": Bson::Int32(2) }],
    );

    // The driver's own $project {_id: 0, n: 1} strips the _id.
    assert_eq!(
        run(vec![
            doc! { "$group": { "_id": 1_i32, "n": { "$sum": 1_i32 } } },
            doc! { "$project": { "_id": 0_i32, "n": 1_i32 } },
        ]),
        [doc! { "n": Bson::Int32(2) }],
    );

    // No documents: no groups (a missing namespace aggregates to []).
    let resp = router.handle(op(doc! {
        "aggregate": "nope",
        "pipeline": [doc! { "$group": { "_id": Bson::Null, "n": { "$sum": 1_i32 } } }],
        "cursor": {},
        "$db": "t",
    }));
    assert!(first_batch(&resp.body).is_empty(), "{:?}", resp.body);

    // A computed $project does not ride the fast path, the full executor
    // answers it (mongod's shape for the same pipeline, probed).
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [
            doc! { "$group": { "_id": 1_i32, "n": { "$sum": 1_i32 } } },
            doc! { "$project": { "n": { "$add": ["$n", 0_i32] } } },
        ],
        "cursor": {},
        "$db": "t",
    }));
    assert_eq!(
        first_batch(&resp.body),
        [doc! { "_id": Bson::Int32(1), "n": Bson::Int32(2) }],
    );
}

/// A `$match` in front of a `$group` reads the record's BYTES: the byte
/// matcher answers the filter, and the group reads the same bytes for its
/// key and its accumulators. The answers must not move.
#[test]
fn a_match_in_front_of_a_group_reads_the_bytes() {
    let router = Router::new(Arc::new(Engine::new()));
    router.handle(op(doc! {
        "insert": "c",
        "documents": [
            doc! { "_id": 1, "g": "a", "n": 10_i32, "t": [1_i32, 2_i32] },
            doc! { "_id": 2, "g": "a", "n": 20_i32, "t": [3_i32] },
            doc! { "_id": 3, "g": "b", "n": 30_i32 },
            doc! { "_id": 4, "g": "b", "n": 40_i32, "d": doc! { "x": 5_i32 } },
            doc! { "_id": 5, "g": "c", "n": 50.5 },
            doc! { "_id": 6, "g": "c", "n": 60_i32, "s": "str" },
        ],
        "$db": "t",
    }));

    let run = |pipeline: Vec<Document>| {
        let resp = router.handle(op(doc! {
            "aggregate": "c",
            "pipeline": pipeline,
            "cursor": {},
            "$db": "t",
        }));
        first_batch(&resp.body)
    };

    // An equality filter.
    assert_eq!(
        run(vec![
            doc! { "$match": { "g": "a" } },
            doc! { "$group": { "_id": "$g", "total": { "$sum": "$n" }, "c": { "$count": {} } } },
        ]),
        [doc! { "_id": "a", "total": Bson::Int32(30), "c": Bson::Int32(2) }],
    );

    // A range filter, over a corpus that mixes integers and a double.
    assert_eq!(
        run(vec![
            doc! { "$match": { "n": { "$gte": 40 } } },
            doc! { "$group": { "_id": "$g", "total": { "$sum": "$n" } } },
        ]),
        [
            doc! { "_id": "b", "total": Bson::Int32(40) },
            doc! { "_id": "c", "total": 110.5 },
        ],
    );

    // A dotted path, and a path that reaches into an array.
    assert_eq!(
        run(vec![
            doc! { "$match": { "d.x": 5_i32 } },
            doc! { "$group": { "_id": "$g", "c": { "$count": {} } } },
        ]),
        [doc! { "_id": "b", "c": Bson::Int32(1) }],
    );
    assert_eq!(
        run(vec![
            doc! { "$match": { "t": 3_i32 } },
            doc! { "$group": { "_id": "$g", "c": { "$count": {} } } },
        ]),
        [doc! { "_id": "a", "c": Bson::Int32(1) }],
    );

    // A filter on a field some documents do not have, and a filter that
    // matches nothing at all.
    assert_eq!(
        run(vec![
            doc! { "$match": { "s": { "$exists": true } } },
            doc! { "$group": { "_id": "$g", "c": { "$count": {} } } },
        ]),
        [doc! { "_id": "c", "c": Bson::Int32(1) }],
    );
    assert_eq!(
        run(vec![
            doc! { "$match": { "n": { "$lt": 0 } } },
            doc! { "$group": { "_id": "$g", "c": { "$count": {} } } },
        ]),
        [] as [Document; 0],
    );

    // The filter and the group must see the same documents: the count the
    // filtered group sees is the count a find with the same filter sees.
    for filter in [
        doc! { "g": "a" },
        doc! { "n": { "$gte": 40 } },
        doc! { "d.x": 5_i32 },
        doc! { "t": 3_i32 },
        doc! { "s": { "$exists": true } },
        doc! { "g": { "$in": ["a", "c"] } },
        doc! { "n": { "$ne": 10_i32 } },
    ] {
        let grouped = run(vec![
            doc! { "$match": filter.clone() },
            doc! { "$group": { "_id": Bson::Null, "c": { "$count": {} } } },
        ]);
        let grouped_count = grouped
            .first()
            .and_then(|d| d.get_i32("c").ok())
            .unwrap_or(0) as usize;
        let found = router.handle(op(doc! {
            "find": "c",
            "filter": filter.clone(),
            "$db": "t",
        }));
        let found_count = first_batch(&found.body).len();
        assert_eq!(
            grouped_count, found_count,
            "the filtered group and the find see the same documents for {filter:?}"
        );
    }
}
