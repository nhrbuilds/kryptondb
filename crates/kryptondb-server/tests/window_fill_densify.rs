//! `$setWindowFields`, `$fill`, `$densify`, `$redact`, `$bucketAuto`
//! granularity, through the wire, mongod manual examples and
//! deterministic-corpora expectations.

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

/// Run an aggregation and drain its cursor.
///
/// mongod's aggregate command has no `batchSize` field (it is not in
/// the command's IDL, and mongod refuses it with 40415), so the batch size
/// belongs to the `cursor` option. The cursor is drained here, the
/// way a client does it.
fn agg(router: &Router, pipeline: Vec<Document>) -> Vec<Document> {
    let resp = router.handle(op(doc! {
        "aggregate": "c", "pipeline": pipeline, "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "aggregate must succeed: {:?}",
        resp.body
    );
    let mut out = first_batch(&resp.body);
    let mut resp = resp.body;
    loop {
        let cursor = match resp.get("cursor").and_then(|v| v.as_document()).cloned() {
            Some(c) => c,
            None => break,
        };
        let id = match cursor.get("id") {
            Some(Bson::Int64(0)) | None => break,
            Some(Bson::Int64(i)) => *i,
            Some(Bson::Int32(i)) => *i as i64,
            _ => break,
        };
        let ns = cursor.get_str("ns").unwrap_or_default().to_string();
        let (db, coll) = ns.split_once('.').unwrap_or(("t", "c"));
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

fn i_of(d: &Document, k: &str) -> i64 {
    match d.get(k) {
        Some(Bson::Int32(n)) => *n as i64,
        Some(Bson::Int64(n)) => *n,
        other => panic!("{k} is an integer, got {other:?}"),
    }
}

fn f_of(d: &Document, k: &str) -> f64 {
    match d.get(k) {
        Some(Bson::Double(f)) => *f,
        Some(Bson::Int32(n)) => *n as f64,
        Some(Bson::Int64(n)) => *n as f64,
        other => panic!("{k} is a number, got {other:?}"),
    }
}

/// Manual example shape: running total of quantity per partition.
#[test]
fn set_window_fields_running_sum() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 0, "type": "strawberry", "orderDate": "2023-01-01", "quantity": 5 },
            doc! { "_id": 1, "type": "strawberry", "orderDate": "2023-01-05", "quantity": 20 },
            doc! { "_id": 2, "type": "strawberry", "orderDate": "2023-01-10", "quantity": 15 },
            doc! { "_id": 3, "type": "banana", "orderDate": "2023-01-02", "quantity": 8 },
            doc! { "_id": 4, "type": "banana", "orderDate": "2023-01-07", "quantity": 12 },
        ],
    )
    .unwrap();
    let router = Router::new(e);
    let rows = agg(
        &router,
        vec![doc! { "$setWindowFields": {
            "partitionBy": "$type",
            "sortBy": { "orderDate": 1 },
            "output": {
                "cumulativeQuantity": {
                    "$sum": "$quantity",
                    "window": { "documents": [ "unbounded", "current" ] },
                },
            },
        } }],
    );
    assert_eq!(rows.len(), 5);
    let by_id = |id: i32| -> Document {
        rows.iter()
            .find(|d| i_of(d, "_id") == id as i64)
            .unwrap()
            .clone()
    };
    // Strawberry cumulative: 5, 25, 40; banana: 8, 20.
    assert_eq!(i_of(&by_id(0), "cumulativeQuantity"), 5);
    assert_eq!(i_of(&by_id(1), "cumulativeQuantity"), 25);
    assert_eq!(i_of(&by_id(2), "cumulativeQuantity"), 40);
    assert_eq!(i_of(&by_id(3), "cumulativeQuantity"), 8);
    assert_eq!(i_of(&by_id(4), "cumulativeQuantity"), 20);
}

/// Sliding windows, rank family, $documentNumber, $shift.
#[test]
fn set_window_fields_positional_operators() {
    let e = Arc::new(Engine::new());
    let docs: Vec<Document> = (0..8)
        .map(|i| {
            doc! {
                "_id": i,
                "v": (i * 7 % 5), // 0,7,14,21,28,0,7,14 pattern variance
            }
        })
        .collect();
    e.insert_documents("t", "c", docs).unwrap();
    let router = Router::new(e);
    let rows = agg(
        &router,
        vec![
            doc! { "$sort": { "_id": 1 } },
            doc! { "$setWindowFields": {
                "sortBy": { "_id": 1 },
                "output": {
                    "rn": { "$documentNumber": {} },
                    "prev": { "$shift": { "output": "$v", "by": -1 } },
                    "movingAvgCount": {
                        "$count": {},
                        "window": { "documents": [-1, 1] },
                    },
                },
            } },
        ],
    );
    assert_eq!(rows.len(), 8);
    let by_id = |id: i32| -> Document {
        rows.iter()
            .find(|d| i_of(d, "_id") == id as i64)
            .unwrap()
            .clone()
    };
    assert_eq!(i_of(&by_id(0), "rn"), 1);
    assert_eq!(i_of(&by_id(7), "rn"), 8);
    // Edge rows have no predecessor: shift out-of-range → null.
    assert!(matches!(by_id(0).get("prev"), Some(Bson::Null)));
    assert_eq!(i_of(&by_id(3), "prev"), 4, "prev of id 3 is v(id 2)");
    // [-1,1] window: middle rows count 3, edges 2.
    assert_eq!(i_of(&by_id(4), "movingAvgCount"), 3);
    assert_eq!(i_of(&by_id(0), "movingAvgCount"), 2);
    assert_eq!(i_of(&by_id(7), "movingAvgCount"), 2);
}

/// Range window over a numeric axis; $min/$max across the range.
#[test]
fn set_window_fields_range_window() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1, "ts": 10, "v": 3 },
            doc! { "_id": 2, "ts": 20, "v": 9 },
            doc! { "_id": 3, "ts": 25, "v": 1 },
            doc! { "_id": 4, "ts": 40, "v": 7 },
        ],
    )
    .unwrap();
    let router = Router::new(e);
    let rows = agg(
        &router,
        vec![doc! { "$setWindowFields": {
            "sortBy": { "ts": 1 },
            "output": {
                "rangeSum": {
                    "$sum": "$v",
                    "window": { "range": [-10, 10] },
                },
            },
        } }],
    );
    let by_id = |id: i32| -> Document {
        rows.iter()
            .find(|d| i_of(d, "_id") == id as i64)
            .unwrap()
            .clone()
    };
    // ts=10: window [0,20] → {10,20} → 3+9=12
    assert_eq!(i_of(&by_id(1), "rangeSum"), 12);
    // ts=20: window [10,30] → {10,20,25} → 3+9+1=13
    assert_eq!(i_of(&by_id(2), "rangeSum"), 13);
    // ts=25: window [15,35] → {20,25} → 9+1=10
    assert_eq!(i_of(&by_id(3), "rangeSum"), 10);
    // ts=40: window [30,50] → {40} → 7
    assert_eq!(i_of(&by_id(4), "rangeSum"), 7);
}

/// $fill: fixed value, locf, linear, the manual's examples plus a
/// deterministic interpolation check.
#[test]
fn fill_methods() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1, "v": Bson::Null },
            doc! { "_id": 2, "v": 10 },
            doc! { "_id": 3, "v": Bson::Null },
            doc! { "_id": 4, "v": Bson::Null },
            doc! { "_id": 5, "v": 20 },
            doc! { "_id": 6, "v": Bson::Null },
        ],
    )
    .unwrap();
    let router = Router::new(e);

    // Fixed value.
    let rows = agg(
        &router,
        vec![doc! { "$fill": {
            "output": { "v": { "value": -1 } },
        } }],
    );
    assert_eq!(rows.len(), 6);
    for d in &rows {
        assert!(i_of(d, "v") >= -1);
    }

    // locf: carry the last observation forward (sorted by _id).
    let rows = agg(
        &router,
        vec![doc! { "$fill": {
            "sortBy": { "_id": 1 },
            "output": { "v": { "method": "locf" } },
        } }],
    );
    let by_id = |id: i32| -> Document {
        rows.iter()
            .find(|d| i_of(d, "_id") == id as i64)
            .unwrap()
            .clone()
    };
    // _id 1 stays null (nothing before it), 3 and 4 carry 10, 6 carries 20.
    assert!(matches!(by_id(1).get("v"), Some(Bson::Null)));
    assert_eq!(i_of(&by_id(3), "v"), 10);
    assert_eq!(i_of(&by_id(4), "v"), 10);
    assert_eq!(i_of(&by_id(6), "v"), 20);

    // linear: interpolate between 10 and 20 across the two holes.
    let rows = agg(
        &router,
        vec![doc! { "$fill": {
            "sortBy": { "_id": 1 },
            "output": { "v": { "method": "linear" } },
        } }],
    );
    let by_id = |id: i32| -> Document {
        rows.iter()
            .find(|d| i_of(d, "_id") == id as i64)
            .unwrap()
            .clone()
    };
    // Holes at 1 (no left anchor → stays null), 3 and 4 interpolate.
    assert!(matches!(by_id(1).get("v"), Some(Bson::Null)));
    assert!(
        (f_of(&by_id(3), "v") - 13.333_3).abs() < 0.01,
        "{}",
        f_of(&by_id(3), "v")
    );
    assert!(
        (f_of(&by_id(4), "v") - 16.666_6).abs() < 0.01,
        "{}",
        f_of(&by_id(4), "v")
    );
    assert!(
        matches!(by_id(6).get("v"), Some(Bson::Null)),
        "no right anchor"
    );
}

/// $densify: fill the numeric grid between min and max.
#[test]
fn densify_numeric_range() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1, "v": 0 },
            doc! { "_id": 2, "v": 2 },
            doc! { "_id": 3, "v": 6 },
        ],
    )
    .unwrap();
    let router = Router::new(e);
    let rows = agg(
        &router,
        vec![doc! { "$densify": {
            "field": "v",
            "range": { "step": 2, "bounds": "full" },
        } }],
    );
    // Values 0, 2, 4, 6, one synthetic doc for 4.
    let mut vals: Vec<i64> = rows
        .iter()
        .filter_map(|d| {
            d.get("v")
                .and_then(kryptondb_core::document::as_f64)
                .map(|f| f as i64)
        })
        .collect();
    vals.sort();
    assert_eq!(vals, vec![0, 2, 4, 6], "densified grid: {:?}", rows);
    // The synthetic doc (v=4) carries only the densified field.
    let four = rows.iter().find(|d| f_of(d, "v") == 4.0).unwrap();
    assert!(four.get("_id").is_none(), "synthetic doc has no _id");
}

/// $redact: prune subdocuments the expression rejects ($$PRUNE on a
/// sensitive field).
#[test]
fn redact_prunes_levels() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! {
                "_id": 1,
                "level": 1,
                "details": { "public": "ok", "level": 5 },
            },
            doc! {
                "_id": 2,
                "level": 5,
                "details": { "public": "fine", "level": 1 },
            },
        ],
    )
    .unwrap();
    let router = Router::new(e);
    let rows = agg(
        &router,
        vec![doc! { "$redact": {
            "$cond": {
                "if": { "$gte": ["$level", 5] },
                "then": "$$PRUNE",
                "else": "$$DESCEND",
            }
        } }],
    );
    // mongod $$PRUNE at a level removes that level entirely: doc 1's
    // details (level 5) is pruned whole; doc 2's top level is pruned.
    assert_eq!(rows.len(), 1);
    assert_eq!(i_of(&rows[0], "_id"), 1);
    assert!(rows[0].get("details").is_none(), "pruned details field");
}

/// $bucketAuto granularity: POWERSOF2 boundaries snap to powers of two.
#[test]
fn bucket_auto_granularity_pow2() {
    let e = Arc::new(Engine::new());
    let docs: Vec<Document> = (1..=50).map(|i| doc! { "_id": i, "x": (i * 3) }).collect();
    e.insert_documents("t", "c", docs).unwrap();
    let router = Router::new(e);
    let rows = agg(
        &router,
        vec![doc! { "$bucketAuto": {
            "groupBy": "$x",
            "buckets": 4,
            "granularity": "POWERSOF2",
        } }],
    );
    assert!(!rows.is_empty(), "granularity buckets produced: {:?}", rows);
    // Every boundary min/max is a power of two.
    for r in &rows {
        let bounds = r.get_document("_id").unwrap();
        for k in ["min", "max"] {
            let Some(v) = bounds.get(k).and_then(kryptondb_core::document::as_f64) else {
                // The final bucket's upper edge is unbounded (null).
                continue;
            };
            assert!(
                v > 0.0 && v.log2().fract().abs() < 1e-9,
                "{k}={v} is a power of two"
            );
        }
    }
    // Counts sum to the corpus.
    let total: i64 = rows.iter().map(|r| i_of(r, "count")).sum();
    assert_eq!(total, 50);
}

/// Unknown granularity strings fail loudly with mongod's list.
#[test]
fn bucket_auto_granularity_invalid_fails() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "x": 5 }])
        .unwrap();
    let router = Router::new(e);
    let resp = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [doc! { "$bucketAuto": {
            "groupBy": "$x", "buckets": 2, "granularity": "R3",
        } }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
    let msg = resp.body.get_str("errmsg").unwrap_or_default();
    assert!(msg.contains("R5"), "error lists valid series: {msg}");
}

/// Scale: window functions over a 2,000-row corpus with exact expectations
/// computed from the generator.
#[test]
fn window_functions_at_scale() {
    let e = Arc::new(Engine::new());
    // Deterministic pseudo-random values via an LCG.
    let mut rng = 0x1234_5678u64;
    let mut next = || {
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (rng >> 33) as i64
    };
    let docs: Vec<Document> = (0..2000)
        .map(|i| {
            doc! {
                "_id": i,
                "part": (i % 4),
                "ts": i,
                "v": (next() % 100) as i32,
            }
        })
        .collect();
    e.insert_documents("t", "c", docs.clone()).unwrap();
    let router = Router::new(e);

    // Compute expected cumulative sums per partition in doc order.
    let mut cumsum: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
    let mut running = [0i64; 4];
    let raw: Vec<i64> = docs.iter().map(|d| i_of(d, "v")).collect();
    for (i, d) in docs.iter().enumerate() {
        let part = i_of(d, "part") as usize % 4;
        running[part] += raw[i];
        cumsum.insert(i as i64, running[part]);
    }

    let rows = agg(
        &router,
        vec![doc! { "$setWindowFields": {
            "partitionBy": "$part",
            "sortBy": { "ts": 1 },
            "output": {
                "cum": { "$sum": "$v", "window": { "documents": ["unbounded", "current"] } },
                "rowNum": { "$documentNumber": {} },
            },
        } }],
    );
    assert_eq!(rows.len(), 2000);
    for d in &rows {
        let id = i_of(d, "_id");
        assert_eq!(i_of(d, "cum"), cumsum[&id], "cumulative for {}", id);
        // Document number within the partition: id/4 rounded down + 1.
        assert_eq!(i_of(d, "rowNum"), id / 4 + 1, "docnum for {}", id);
    }
}
