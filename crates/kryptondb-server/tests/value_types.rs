//! The BSON types mongod answers, where KryptonDB answered another type.
//!
//! Three families were measured on mongod 8.3.9 and mongod 9.0.8
//! (2026-12-08):
//!
//! * a percentile is always a DOUBLE, whatever the input's type is -- an
//!   integer input answers 7.0, a decimal input answers 3.5;
//! * a `$bucketAuto` bucket's `_id.max` is the largest key of the bucket
//!   (the last bucket's is the largest key of all, not null), and its
//!   `count` is an Int32;
//! * the counters of `$collStats`'s `latencyStats` and of `$indexStats`'s
//!   `accesses.ops` are plain numbers (Int64), not a three-field
//!   document.

use bson::{doc, Bson, Decimal128, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::str::FromStr;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1, "i": 5, "d": 5.5, "dec": Decimal128::from_str("5.5").unwrap() },
            doc! { "_id": 2, "i": 7, "d": 1.5, "dec": Decimal128::from_str("1.5").unwrap() },
            doc! { "_id": 3, "i": 9, "d": 3.5, "dec": Decimal128::from_str("3.5").unwrap() },
        ],
    )
    .unwrap();
    Router::new(e)
}

/// The documents of a pipeline.
fn batch(r: &Router, pipeline: Vec<Document>) -> Vec<Document> {
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": pipeline,
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    match resp.body.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

#[test]
fn a_percentile_is_always_a_double() {
    let r = router();
    for field in ["i", "d", "dec"] {
        let input = format!("${}", field);
        let rows = batch(
            &r,
            vec![doc! {
                "$group": {
                    "_id": null,
                    "p": { "$percentile": { "p": [0.5], "input": input.clone(), "method": "approximate" } },
                }
            }],
        );
        let values = rows[0].get_array("p").expect("the percentile array");
        match values.first() {
            Some(Bson::Double(_)) => {}
            other => {
                panic!("the percentile of {} is not a double: {:?}", field, other)
            }
        }
        let rows = batch(
            &r,
            vec![doc! {
                "$group": {
                    "_id": null,
                    "m": { "$median": { "input": input.clone(), "method": "approximate" } },
                }
            }],
        );
        match rows[0].get("m") {
            Some(Bson::Double(_)) => {}
            other => {
                panic!("the median of {} is not a double: {:?}", field, other)
            }
        }
    }
}

#[test]
fn a_bucket_auto_bucket_has_a_max_and_an_int32_count() {
    let r = router();
    let rows = batch(
        &r,
        vec![doc! { "$bucketAuto": { "groupBy": "$i", "buckets": 2 } }],
    );
    assert_eq!(rows.len(), 2, "{rows:?}");
    // The buckets are [min, max): the first covers 5 and 7, the last one
    // holds 9 and is closed -- its max is 9, not null.
    assert_eq!(
        rows[0].get_document("_id").unwrap().get("min"),
        Some(&Bson::Int32(5))
    );
    assert_eq!(
        rows[0].get_document("_id").unwrap().get("max"),
        Some(&Bson::Int32(9))
    );
    assert_eq!(
        rows[1].get_document("_id").unwrap().get("min"),
        Some(&Bson::Int32(9))
    );
    assert_eq!(
        rows[1].get_document("_id").unwrap().get("max"),
        Some(&Bson::Int32(9)),
        "the last bucket's max is the largest key, not null: {rows:?}"
    );
    // The count is an Int32, like mongod's.
    assert_eq!(rows[0].get("count"), Some(&Bson::Int32(2)), "{rows:?}");
    assert_eq!(rows[1].get("count"), Some(&Bson::Int32(1)), "{rows:?}");
}

#[test]
fn the_stat_counters_are_numbers() {
    let r = router();
    // $collStats' latencyStats: the counters are plain Int64 numbers.
    let rows = batch(&r, vec![doc! { "$collStats": { "latencyStats": {} } }]);
    let stats = &rows[0];
    let latency = stats.get_document("latencyStats").expect("latencyStats");
    for block in ["commands", "reads", "writes", "transactions"] {
        let inner = latency.get_document(block).expect(block);
        for counter in ["latency", "ops", "queryableEncryptionLatencyMicros"] {
            assert!(
                matches!(inner.get(counter), Some(Bson::Int64(_))),
                "{block}.{counter} is not a number: {:?}",
                inner.get(counter)
            );
        }
    }
    // $indexStats' accesses.ops is a number too.
    let rows = batch(&r, vec![doc! { "$indexStats": {} }]);
    assert!(!rows.is_empty(), "the index statistics");
    for row in &rows {
        let accesses = row.get_document("accesses").expect("accesses");
        assert!(
            matches!(accesses.get("ops"), Some(Bson::Int64(_))),
            "accesses.ops is not a number: {:?}",
            accesses.get("ops")
        );
    }
}
