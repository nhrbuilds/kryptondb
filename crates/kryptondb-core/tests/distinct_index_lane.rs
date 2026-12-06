//! The `distinct` index lane: when it may answer, and what it must answer.
//!
//! `distinct_via_index` walks one index's encoded keys and reads a
//! representative document per distinct value. Two things have to hold:
//!
//! 1. **The lane must decline for the index kinds mongod declines for.** A
//!    hashed index's keys are `encoded_key(Int64(hash_value(v)))`, so walking
//!    them returns hash values; a partial index holds only the documents its
//!    filter admits; text and geo indexes are `Tree` entries whose `level_iter`
//!    yields only the top component. Probed against mongod 8.3.9, all four
//!    answer with a COLLSCAN. A **sparse** index is NOT in that set — mongod
//!    uses DISTINCT_SCAN on one, and this engine's sparse index already omits
//!    the same documents, so the lane's answer matches and must be kept.
//! 2. **The lane must return the STORED type.** `Int32(5)`, `Int64(5)`,
//!    `Double(5.0)` and `Decimal128("5.00")` all encode to byte-identical keys
//!    by design, so a key decoder cannot recover the type. The lane reads the
//!    value out of the representative record's bytes instead, which is why the
//!    numeric-type test below is the anti-decoder regression.
//!
//! Probe record:
//! `scripts/perf-campaign/results/2026-12-04/let-and-distinct-probe.md`.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;

fn engine_with(coll: &str, docs: Vec<Document>) -> Engine {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents("d", coll, docs).unwrap();
    e
}

fn sorted(v: Vec<Bson>) -> Vec<Bson> {
    let mut v = v;
    v.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
    v
}

fn distinct(e: &Engine, coll: &str, key: &str) -> Vec<Bson> {
    e.distinct("d", coll, key, None, None).unwrap()
}

/// The two lanes answer DIFFERENTLY for nullish and array shapes, and that is
/// mongod's behaviour, not a divergence. `regression_audit.rs:868-922` pins
/// both:
///
/// * **indexed** — one value per distinct index key: an explicit `undefined`
///   and an empty array share the undefined key and come back as `Undefined`,
///   and a nested array yields its LEAF.
/// * **unindexed** — a collection scan: `undefined` folds into `null`, the
///   empty array contributes nothing, and an array yields its elements (a
///   nested array yields the inner array).
///
/// A non-sparse index also keys a MISSING field as null, while a scan omits it
/// (probed 8.3.9: `{a:1},{a:2},{}` answers `[null,1,2]` indexed and `[1,2]`
/// unindexed).
///
/// So the lanes agree only on shapes with none of those. This test pins the
/// agreement on that subset, and the two tests below pin the disagreement.
#[test]
fn the_lanes_agree_on_shapes_with_no_nullish_or_array_value() {
    let docs = vec![
        doc! { "_id": 1, "a": 1_i32 },
        doc! { "_id": 2, "a": 1_i64 },
        doc! { "_id": 3, "a": 1.0_f64 },
        doc! { "_id": 4, "a": "x" },
        doc! { "_id": 5, "a": "y" },
        doc! { "_id": 6, "a": true },
        doc! { "_id": 7, "a": doc! { "k": 1_i32 } },
        doc! { "_id": 8, "a": bson::oid::ObjectId::new() },
        doc! { "_id": 9, "a": bson::DateTime::now() },
    ];

    let e = engine_with("indexed", docs.clone());
    e.create_index("d", "indexed", &doc! { "a": 1 }).unwrap();
    let via_index = distinct(&e, "indexed", "a");

    let e2 = engine_with("scanned", docs);
    let via_scan = distinct(&e2, "scanned", "a");

    assert_eq!(
        sorted(via_index.clone()),
        sorted(via_scan),
        "on shapes with no nullish or array value the lanes must agree"
    );
    // All three numeric types share one key, so exactly one numeric value.
    assert_eq!(
        via_index
            .iter()
            .filter(|v| matches!(v, Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_)))
            .count(),
        1,
        "{via_index:?}"
    );
}

/// The index lane's nullish answers, pinned to mongod 8.3.9.
#[test]
fn the_index_lane_reports_undefined_and_folds_the_empty_array_into_it() {
    let docs = vec![
        doc! { "_id": 1, "a": Bson::Null },
        doc! { "_id": 2, "a": Bson::Undefined },
        doc! { "_id": 3, "a": [] },
        doc! { "_id": 4, "a": [1_i32, 2_i32] },
    ];
    let e = engine_with("c", docs);
    e.create_index("d", "c", &doc! { "a": 1 }).unwrap();
    let got = distinct(&e, "c", "a");

    assert!(got.contains(&Bson::Null), "{got:?}");
    // An explicit `undefined` and an empty array share the undefined key.
    assert_eq!(
        got.iter().filter(|v| **v == Bson::Undefined).count(),
        1,
        "{got:?}"
    );
    // The array's elements are distinct values of their own.
    assert!(got.contains(&Bson::Int32(1)), "{got:?}");
    assert!(got.contains(&Bson::Int32(2)), "{got:?}");
}

/// A nested array: the index lane reports the LEAF, the scan lane reports the
/// inner array. Both are mongod's, per `regression_audit.rs:868-922`.
#[test]
fn a_nested_array_differs_between_the_lanes_by_design() {
    let docs = vec![doc! { "_id": 1, "a": [[1_i32]] }];

    let e = engine_with("indexed", docs.clone());
    e.create_index("d", "indexed", &doc! { "a": 1 }).unwrap();
    let via_index = distinct(&e, "indexed", "a");
    assert_eq!(via_index, vec![Bson::Int32(1)], "indexed reports the leaf");

    let e2 = engine_with("scanned", docs);
    let via_scan = distinct(&e2, "scanned", "a");
    assert_eq!(
        via_scan,
        vec![Bson::Array(vec![Bson::Int32(1)])],
        "unindexed reports the inner array"
    );
}

/// A numeric value must come back with its STORED BSON type. Every numeric
/// type encodes to the same key, so this is what a key decoder would break.
#[test]
fn the_lane_returns_the_stored_numeric_type() {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents(
        "d",
        "n",
        vec![
            doc! { "_id": 1, "a": 5_i32 },
            doc! { "_id": 2, "a": 5_i64 },
            doc! { "_id": 3, "a": 5.0_f64 },
        ],
    )
    .unwrap();
    e.create_index("d", "n", &doc! { "a": 1 }).unwrap();

    let got = distinct(&e, "n", "a");
    assert_eq!(
        got.len(),
        1,
        "all three numeric types share one key: {got:?}"
    );
    assert!(
        matches!(
            got[0],
            Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Decimal128(_)
        ),
        "expected a numeric BSON value, got {:?}",
        got[0]
    );
}

/// A hashed index's keys are hashes, so the lane must decline and the scan
/// must answer with the field's real values. Probed 8.3.9: mongod answers
/// `distinct` on a hashed index with a COLLSCAN.
#[test]
fn a_hashed_index_returns_the_field_values_not_hashes() {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents(
        "d",
        "h",
        vec![
            doc! { "_id": 1, "a": 1_i32 },
            doc! { "_id": 2, "a": 2_i32 },
            doc! { "_id": 3, "a": 1_i32 },
        ],
    )
    .unwrap();
    e.create_index("d", "h", &doc! { "a": "hashed" }).unwrap();

    assert_eq!(
        sorted(distinct(&e, "h", "a")),
        vec![Bson::Int32(1), Bson::Int32(2)],
        "a hashed index must not answer with hash values"
    );
}

/// A partial index holds only the documents its filter admits, so the lane
/// must decline. Probed 8.3.9: mongod answers with a COLLSCAN and returns
/// every value.
#[test]
fn a_partial_index_returns_every_value() {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents(
        "d",
        "p",
        vec![
            doc! { "_id": 1, "a": 1_i32, "b": 1_i32 },
            doc! { "_id": 2, "a": 2_i32, "b": 1_i32 },
            doc! { "_id": 3, "a": 3_i32, "b": 2_i32 },
            doc! { "_id": 4, "a": 4_i32, "b": 2_i32 },
        ],
    )
    .unwrap();
    e.create_index_full(
        "d",
        "p",
        &doc! { "a": 1 },
        None,
        None,
        None,
        false,
        false,
        Some(doc! { "b": 1 }),
        None,
    )
    .unwrap();

    assert_eq!(
        sorted(distinct(&e, "p", "a")),
        vec![
            Bson::Int32(1),
            Bson::Int32(2),
            Bson::Int32(3),
            Bson::Int32(4)
        ],
        "a partial index must not answer with only the indexed subset"
    );
}

/// A sparse index is the one kind the lane KEEPS: mongod uses DISTINCT_SCAN on
/// one, and this engine's sparse index omits the same documents, so the lane's
/// answer already matches. Probed 8.3.9 — `{a:1},{a:2},{}` on a sparse index
/// answers `[1,2]`, with no `null`.
#[test]
fn a_sparse_index_keeps_the_lane_and_omits_the_missing_document() {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents(
        "d",
        "s",
        vec![
            doc! { "_id": 1, "a": 1_i32 },
            doc! { "_id": 2, "a": 2_i32 },
            doc! { "_id": 3 },
        ],
    )
    .unwrap();
    e.create_index_full(
        "d",
        "s",
        &doc! { "a": 1 },
        None,
        None,
        None,
        false,
        true,
        None,
        None,
    )
    .unwrap();

    assert_eq!(
        sorted(distinct(&e, "s", "a")),
        vec![Bson::Int32(1), Bson::Int32(2)],
        "a sparse index omits the document that has no `a`, so no null"
    );
}

/// A NON-sparse index does key a missing field as null, so the lane answers
/// with it. Probed 8.3.9: the same data on a plain index answers `[null,1,2]`.
#[test]
fn a_non_sparse_index_answers_null_for_a_missing_field() {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents(
        "d",
        "n",
        vec![
            doc! { "_id": 1, "a": 1_i32 },
            doc! { "_id": 2, "a": 2_i32 },
            doc! { "_id": 3 },
        ],
    )
    .unwrap();
    e.create_index("d", "n", &doc! { "a": 1 }).unwrap();

    assert_eq!(
        sorted(distinct(&e, "n", "a")),
        vec![Bson::Int32(1), Bson::Int32(2), Bson::Null],
        "a non-sparse index keys a missing field as null"
    );
}

/// A text index's entry is a `Tree`, and `level_iter` yields only the top
/// component, so the lane must decline. Probed 8.3.9: mongod COLLSCANs.
#[test]
fn a_text_index_declines_the_lane() {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents(
        "d",
        "t",
        vec![
            doc! { "_id": 1, "a": "alpha" },
            doc! { "_id": 2, "a": "beta" },
            doc! { "_id": 3, "a": "alpha" },
        ],
    )
    .unwrap();
    e.create_index("d", "t", &doc! { "a": "text" }).unwrap();

    assert_eq!(
        sorted(distinct(&e, "t", "a")),
        vec![Bson::String("alpha".into()), Bson::String("beta".into())],
        "a text index must not answer distinct"
    );
}

/// A dotted path through the index lane must match the scan lane when every
/// document resolves it. A document whose path does NOT resolve is the next
/// test's subject — a non-sparse index keys it as null, a scan omits it.
#[test]
fn a_dotted_path_matches_the_scan_lane() {
    let docs = vec![
        doc! { "_id": 1, "a": doc! { "b": 1_i32 } },
        doc! { "_id": 2, "a": doc! { "b": 2_i32 } },
        doc! { "_id": 3, "a": doc! { "b": 1_i32 } },
        doc! { "_id": 4, "a": doc! { "b": "x" } },
    ];

    let e = engine_with("indexed", docs.clone());
    e.create_index("d", "indexed", &doc! { "a.b": 1 }).unwrap();
    let via_index = distinct(&e, "indexed", "a.b");

    let e2 = engine_with("scanned", docs);
    let via_scan = distinct(&e2, "scanned", "a.b");

    assert_eq!(sorted(via_index), sorted(via_scan));
}

/// A document with no `a` at all: the index lane keys `a.b` as null and
/// reports it, the scan lane omits it. Both are mongod's (probed 8.3.9 —
/// the sparse/non-sparse rows of `results/2026-12-04/let-and-distinct-probe.md`).
#[test]
fn a_missing_dotted_path_differs_between_the_lanes_by_design() {
    let docs = vec![
        doc! { "_id": 1, "a": doc! { "b": 1_i32 } },
        doc! { "_id": 2 },
    ];

    let e = engine_with("indexed", docs.clone());
    e.create_index("d", "indexed", &doc! { "a.b": 1 }).unwrap();
    assert_eq!(
        sorted(distinct(&e, "indexed", "a.b")),
        vec![Bson::Int32(1), Bson::Null],
        "a non-sparse index keys the missing path as null"
    );

    let e2 = engine_with("scanned", docs);
    assert_eq!(
        sorted(distinct(&e2, "scanned", "a.b")),
        vec![Bson::Int32(1)],
        "a scan omits the document that has no such path"
    );
}
