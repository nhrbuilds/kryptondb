//! The 8.x window operators and `$meta` sort/index keys, pinned to live
//! mongod 9.0.9 probes (probe_window*.js, probe_meta.js).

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

fn router(docs: Vec<Document>, index: Option<Document>) -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", docs).unwrap();
    if let Some(key) = index {
        e.create_index("t", "c", &key).unwrap();
    }
    Router::new(e)
}

fn agg(r: &Router, pipeline: Vec<Document>) -> Result<Vec<Document>, (i32, String)> {
    let resp = r.handle(op(doc! {
        "aggregate": "c", "pipeline": pipeline, "cursor": {}, "$db": "t",
    }));
    if resp.body.get("ok") != Some(&Bson::Double(1.0)) {
        return Err((code(&resp.body), msg(&resp.body)));
    }
    Ok(first_batch(&resp.body))
}

fn find(r: &Router, body: Document) -> Result<Vec<Document>, (i32, String)> {
    let resp = r.handle(op(body));
    if resp.body.get("ok") != Some(&Bson::Double(1.0)) {
        return Err((code(&resp.body), msg(&resp.body)));
    }
    Ok(first_batch(&resp.body))
}

fn code(body: &Document) -> i32 {
    body.get("code")
        .and_then(|c| c.as_i64().or_else(|| c.as_i32().map(|i| i as i64)))
        .unwrap_or(0) as i32
}

fn msg(body: &Document) -> String {
    body.get("errmsg")
        .and_then(|m| m.as_str())
        .unwrap_or("")
        .to_string()
}

fn windowed(r: &Router, output: Document) -> Vec<Document> {
    agg(
        r,
        vec![doc! { "$setWindowFields": {
            "partitionBy": "$g", "sortBy": { "t": 1 }, "output": output,
        }}],
    )
    .unwrap_or_else(|e| panic!("aggregate failed: {e:?}"))
}

fn values(docs: &[Document]) -> Vec<Bson> {
    docs.iter()
        .map(|d| d.get("e").cloned().unwrap_or(Bson::Null))
        .collect()
}

#[test]
fn exp_moving_avg_matches_probed_values() {
    let r = router(
        vec![
            doc! { "_id": 1, "g": "a", "t": 1, "v": 10 },
            doc! { "_id": 2, "g": "a", "t": 2, "v": Bson::Null },
            doc! { "_id": 3, "g": "a", "t": 3, "v": 30 },
            doc! { "_id": 4, "g": "a", "t": 4, "v": Bson::Null },
            doc! { "_id": 5, "g": "a", "t": 5, "v": 50 },
        ],
        None,
    );
    let docs = windowed(
        &r,
        doc! { "e": { "$expMovingAvg": { "input": "$v", "N": 2 } } },
    );
    assert_eq!(
        values(&docs),
        vec![
            Bson::Double(10.0),
            Bson::Double(10.0),
            Bson::Double(23.333333333333332),
            Bson::Double(23.333333333333332),
            Bson::Double(41.111111111111114),
        ]
    );
    let docs = windowed(
        &r,
        doc! { "e": { "$expMovingAvg": { "input": "$v", "alpha": 0.5 } } },
    );
    assert_eq!(
        values(&docs),
        vec![
            Bson::Double(10.0),
            Bson::Double(10.0),
            Bson::Double(20.0),
            Bson::Double(20.0),
            Bson::Double(35.0),
        ]
    );
}

#[test]
fn exp_moving_avg_validates_its_spec() {
    let r = router(vec![doc! { "_id": 1, "g": "a", "t": 1, "v": 10 }], None);
    let err = agg(
        &r,
        vec![
            doc! { "$setWindowFields": { "sortBy": { "t": 1 }, "output": {
                "e": { "$expMovingAvg": { "input": "$v", "N": 2, "alpha": 0.5 } },
            }}},
        ],
    )
    .unwrap_err();
    assert_eq!(err.0, 9);
    assert!(err.1.contains("exactly two fields"));
    let err = agg(
        &r,
        vec![
            doc! { "$setWindowFields": { "sortBy": { "t": 1 }, "output": {
                "e": { "$expMovingAvg": { "input": "$v", "alpha": 1.5 } },
            }}},
        ],
    )
    .unwrap_err();
    assert_eq!(err.0, 9);
    assert!(err.1.contains("must be between 0 and 1"));
}

#[test]
fn linear_fill_interpolates_by_sort_value() {
    let r = router(
        vec![
            doc! { "_id": 1, "g": "a", "t": 1, "v": 10 },
            doc! { "_id": 2, "g": "a", "t": 2, "v": Bson::Null },
            doc! { "_id": 3, "g": "a", "t": 3, "v": 30 },
            doc! { "_id": 4, "g": "a", "t": 4, "v": Bson::Null },
            doc! { "_id": 5, "g": "a", "t": 5, "v": 50 },
        ],
        None,
    );
    let docs = windowed(&r, doc! { "e": { "$linearFill": "$v" } });
    assert_eq!(
        values(&docs),
        vec![
            Bson::Int32(10),
            Bson::Double(20.0),
            Bson::Int32(30),
            Bson::Double(40.0),
            Bson::Int32(50),
        ]
    );

    let r = router(
        vec![
            doc! { "_id": 1, "g": "a", "t": 1, "v": 0 },
            doc! { "_id": 2, "g": "a", "t": 3, "v": Bson::Null },
            doc! { "_id": 3, "g": "a", "t": 7, "v": 100 },
        ],
        None,
    );
    let docs = windowed(&r, doc! { "e": { "$linearFill": "$v" } });
    assert_eq!(values(&docs)[1], Bson::Double(33.333333333333336));
}

#[test]
fn linear_fill_needs_one_sort_field() {
    let r = router(vec![doc! { "_id": 1, "g": "a", "v": 1 }], None);
    let err = agg(
        &r,
        vec![doc! { "$setWindowFields": {
            "partitionBy": "$g", "output": { "e": { "$linearFill": "$v" } },
        }}],
    )
    .unwrap_err();
    assert_eq!(err.0, 605001);
    assert!(err
        .1
        .contains("top level sortBy expression with exactly one element"));
}

#[test]
fn min_max_scaler_matches_probed_values_and_errors() {
    let docs = vec![
        doc! { "_id": 1, "g": "a", "t": 1, "v": 10 },
        doc! { "_id": 2, "g": "a", "t": 2, "v": 30 },
        doc! { "_id": 3, "g": "a", "t": 3, "v": 50 },
        doc! { "_id": 4, "g": "a", "t": 4, "v": 70 },
    ];
    let r = router(docs.clone(), None);
    let out = windowed(&r, doc! { "e": { "$minMaxScaler": { "input": "$v" } } });
    assert_eq!(
        values(&out),
        vec![
            Bson::Double(0.0),
            Bson::Double(0.3333333333333333),
            Bson::Double(0.6666666666666666),
            Bson::Double(1.0),
        ]
    );
    let r = router(docs, None);
    let out = agg(
        &r,
        vec![doc! { "$setWindowFields": {
            "partitionBy": "$g", "sortBy": { "t": 1 },
            "output": { "e": { "$minMaxScaler": { "input": "$v" }, "window": { "documents": ["unbounded", "current"] } } },
        }}],
    )
    .unwrap();
    assert_eq!(
        values(&out),
        vec![
            Bson::Double(0.0),
            Bson::Double(1.0),
            Bson::Double(1.0),
            Bson::Double(1.0)
        ]
    );

    let r = router(
        vec![
            doc! { "_id": 1, "g": "a", "t": 1, "v": 7 },
            doc! { "_id": 2, "g": "a", "t": 2, "v": 7 },
        ],
        None,
    );
    let out = windowed(&r, doc! { "e": { "$minMaxScaler": { "input": "$v" } } });
    assert_eq!(values(&out), vec![Bson::Double(0.0), Bson::Double(0.0)]);

    let r = router(
        vec![
            doc! { "_id": 1, "g": "a", "t": 1, "v": 10 },
            doc! { "_id": 2, "g": "a", "t": 2, "v": Bson::Null },
        ],
        None,
    );
    let err = windowed_err(&r, doc! { "e": { "$minMaxScaler": { "input": "$v" } } });
    assert_eq!(err.0, 10487001);
    assert!(err.1.contains("must evaluate to a numeric type, got: null"));
}

fn windowed_err(r: &Router, output: Document) -> (i32, String) {
    agg(
        r,
        vec![doc! { "$setWindowFields": {
            "partitionBy": "$g", "sortBy": { "t": 1 }, "output": output,
        }}],
    )
    .unwrap_err()
}

#[test]
fn set_union_accumulates_the_partition() {
    let r = router(
        vec![
            doc! { "_id": 1, "g": "a", "t": 1, "arr": [1, 2] },
            doc! { "_id": 2, "g": "a", "t": 2, "arr": [2, 3] },
            doc! { "_id": 3, "g": "a", "t": 3, "arr": [3, 4] },
        ],
        None,
    );
    let out = windowed(&r, doc! { "e": { "$setUnion": "$arr" } });
    for v in values(&out) {
        let Bson::Array(items) = v else {
            panic!("expected an array");
        };
        let mut ints: Vec<i32> = items.iter().filter_map(|b| b.as_i32()).collect();
        ints.sort_unstable();
        assert_eq!(ints, vec![1, 2, 3, 4]);
    }
    // A moving window unions only the rows it covers.
    let out = agg(
        &r,
        vec![doc! { "$setWindowFields": {
            "partitionBy": "$g", "sortBy": { "t": 1 },
            "output": { "e": { "$setUnion": "$arr", "window": { "documents": [-1, 0] } } },
        }}],
    )
    .unwrap();
    let sets: Vec<Vec<i32>> = values(&out)
        .into_iter()
        .map(|v| {
            let Bson::Array(items) = v else {
                panic!("expected an array")
            };
            let mut ints: Vec<i32> = items.iter().filter_map(|b| b.as_i32()).collect();
            ints.sort_unstable();
            ints
        })
        .collect();
    assert_eq!(sets, vec![vec![1, 2], vec![1, 2, 3], vec![2, 3, 4]]);

    // mongod names the VALUE it could not read, not the position of the
    // document in the window: probed on mongod 9.0.9, 2026-12-12, the first
    // row's `$t` is `1` and mongod answers "input 1 is of type int" (the
    // shipped build said "input 0").
    let err = windowed_err(&r, doc! { "e": { "$setUnion": "$t" } });
    assert_eq!(err.0, 14);
    assert!(err
        .1
        .contains("$setUnion requires array inputs, but input 1 is of type int"));
}

#[test]
fn find_meta_sort_key_and_index_key() {
    let r = router(
        vec![
            doc! { "_id": 1, "a": 1, "b": 5 },
            doc! { "_id": 2, "a": 2, "b": 4 },
            doc! { "_id": 3, "a": 3, "b": 3 },
        ],
        Some(doc! { "a": 1 }),
    );
    let docs = find(
        &r,
        doc! {
            "find": "c", "filter": {},
            "projection": { "sk": { "$meta": "sortKey" }, "_id": 0 },
            "sort": { "a": 1 }, "$db": "t",
        },
    )
    .unwrap();
    assert_eq!(
        docs,
        vec![doc! { "sk": [1] }, doc! { "sk": [2] }, doc! { "sk": [3] },]
    );
    let docs = find(
        &r,
        doc! {
            "find": "c", "filter": { "a": { "$gte": 1 } },
            "projection": { "ik": { "$meta": "indexKey" }, "_id": 0 },
            "$db": "t",
        },
    )
    .unwrap();
    assert_eq!(
        docs,
        vec![
            doc! { "ik": { "a": 1 } },
            doc! { "ik": { "a": 2 } },
            doc! { "ik": { "a": 3 } },
        ]
    );
    // No sort: mongod rejects sortKey (BadValue 2).
    let err = find(
        &r,
        doc! {
            "find": "c", "filter": {},
            "projection": { "sk": { "$meta": "sortKey" } }, "$db": "t",
        },
    )
    .unwrap_err();
    assert_eq!(err.0, 2);
    assert!(err.1.contains("without a sort"));
    // No usable index: indexKey is silently omitted.
    let docs = find(
        &r,
        doc! {
            "find": "c", "filter": { "b": { "$gte": 1 } },
            "projection": { "ik": { "$meta": "indexKey" }, "_id": 0 },
            "$db": "t",
        },
    )
    .unwrap();
    assert_eq!(
        docs,
        vec![
            doc! { "a": 1, "b": 5 },
            doc! { "a": 2, "b": 4 },
            doc! { "a": 3, "b": 3 },
        ]
    );
}

#[test]
fn covariance_accumulators_match_probed_values() {
    let r = router(
        vec![
            doc! { "_id": 1, "g": "a", "t": 1, "x": 1, "y": 2 },
            doc! { "_id": 2, "g": "a", "t": 2, "x": 2, "y": 4 },
            doc! { "_id": 3, "g": "a", "t": 3, "x": 3, "y": 6 },
        ],
        None,
    );
    let full = doc! { "documents": ["unbounded", "unbounded"] };

    let out = windowed(
        &r,
        doc! { "e": { "$covariancePop": ["$x", "$y"], "window": full.clone() } },
    );
    for v in values(&out) {
        let Bson::Double(d) = v else {
            panic!("expected a double, got {v:?}");
        };
        assert!((d - 4.0 / 3.0).abs() < 1e-12, "population covariance: {d}");
    }

    let out = windowed(
        &r,
        doc! { "e": { "$covarianceSamp": ["$x", "$y"], "window": full } },
    );
    for v in values(&out) {
        let Bson::Double(d) = v else {
            panic!("expected a double, got {v:?}");
        };
        assert!((d - 2.0).abs() < 1e-12, "sample covariance: {d}");
    }

    // One row has no sample covariance, and a missing/non-numeric pair is
    // ignored rather than treated as zero.
    let r = router(
        vec![
            doc! { "_id": 1, "g": "a", "t": 1, "x": 1, "y": Bson::Null },
            doc! { "_id": 2, "g": "a", "t": 2, "x": 2, "y": 4 },
        ],
        None,
    );
    let out = windowed(
        &r,
        doc! { "e": { "$covarianceSamp": ["$x", "$y"], "window": { "documents": ["unbounded", "unbounded"] } } },
    );
    assert!(values(&out).iter().all(|v| v == &Bson::Null));
}
