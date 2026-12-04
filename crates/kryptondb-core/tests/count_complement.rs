//! `count` with `$ne`/`$nin` answered from index entries (mongod's COUNT_SCAN
//! over a complement).
//!
//! Probed against mongod 8.3.9 (`scripts/perf-campaign/probe_index_shapes.js`,
//! recorded in `scripts/perf-campaign/results/2026-12-04/index-shapes-probe.md`):
//! `count({f:{$ne:v}})` on a CLEAN index plans as
//! `COUNT > IXSCAN bounds=["[MinKey, v)", "(v, MaxKey]"]` with **no FETCH and
//! no residual**, and `$nin` of n values with n+1 intervals. So the answer is
//! "every index entry minus the entries at the excluded keys", and the whole
//! point is that no document is ever read.
//!
//! Two things make this easy to get wrong, and both are pinned here:
//!
//! * **A `null` operand excludes the null KEY only.** Probed 8.3.9 on a corpus
//!   holding an explicit `undefined`, an explicit `null` and a missing field:
//!   `{s:{$ne:null}}` returned the undefined document and a string, excluding
//!   only the null and the missing one. This engine keys a missing field as
//!   `encoded_key(Null)`, so excluding that one key covers both — and it must
//!   NOT also exclude the undefined key, or the count is one short.
//! * **A multikey index must decline.** One entry per array element means
//!   "all entries minus the excluded keys" over-counts a document holding the
//!   excluded value alongside others.

use bson::{doc, Bson, Document, Regex};
use kryptondb_core::Engine;

/// The corpus the probe actually built, so the numbers below are the ones
/// mongod was measured on. Note `_id: 13`: the probe's shell sent `undefined`,
/// which mongosh serialises as BSON **null**, so mongod stored a null there —
/// the corpus has two nulls and one missing field, and no explicit undefined.
fn probed_corpus() -> Vec<Document> {
    vec![
        doc! { "_id": 1, "s": "v0" },
        doc! { "_id": 2, "s": "v1" },
        doc! { "_id": 3, "s": "v10" },
        doc! { "_id": 4, "s": "v.1" },
        doc! { "_id": 5, "s": "éclair" },
        doc! { "_id": 6, "s": "\u{10FFFF}x" },
        doc! { "_id": 7, "s": "V1" },
        doc! { "_id": 8, "s": "xv1" },
        doc! { "_id": 9, "s": "v1\nv2" },
        doc! { "_id": 10, "s": 5 },
        doc! { "_id": 11, "s": true },
        doc! { "_id": 12, "s": Bson::Null },
        doc! { "_id": 13, "s": Bson::Null },
        doc! { "_id": 14 }, // s missing
        doc! { "_id": 15, "s": Bson::RegularExpression(Regex {
        pattern: "^v1".into(), options: String::new() }) },
        doc! { "_id": 16, "s": Bson::RegularExpression(Regex {
        pattern: "^v2".into(), options: String::new() }) },
        doc! { "_id": 17, "s": bson::DateTime::from_millis(0) },
        doc! { "_id": 18, "s": 7_i64 },
    ]
}

/// The same corpus plus array and document values, so `{s:1}` is MULTIKEY.
fn multikey_corpus() -> Vec<Document> {
    let mut docs = probed_corpus();
    docs.push(doc! { "_id": 20, "s": [] });
    docs.push(doc! { "_id": 21, "s": ["v0"] });
    docs.push(doc! { "_id": 22, "s": ["v1", "v0"] });
    docs.push(doc! { "_id": 23, "s": [Bson::Null] });
    docs.push(doc! { "_id": 24, "s": { "a": 1 } });
    docs
}

fn engine_with(docs: Vec<Document>, indexed: bool) -> Engine {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents("d", "c", docs).unwrap();
    if indexed {
        e.create_index("d", "c", &doc! { "s": 1 }).unwrap();
    }
    e
}

fn count(e: &Engine, filter: Document) -> usize {
    e.count_matching_in("d", "c", Some(&filter), None, None, None)
        .expect("count must succeed")
        .expect("the collection exists")
}

/// The shapes and answers mongod 8.3.9 was measured on, over
/// `probed_corpus` (18 documents).
fn probed_shapes() -> Vec<(Document, usize)> {
    vec![
        (doc! { "s": { "$ne": "v0" } }, 17),
        (doc! { "s": { "$ne": Bson::Null } }, 15),
        (doc! { "s": { "$ne": 5 } }, 17),
        (doc! { "s": { "$nin": ["v0", "v1"] } }, 16),
        (doc! { "s": { "$nin": [Bson::Null] } }, 15),
        (doc! { "s": { "$nin": [] } }, 18),
    ]
}

/// The headline: with a clean index the answer must be mongod's, and it must
/// be the answer the scan lane gives.
#[test]
fn a_clean_index_complement_matches_mongod_and_the_scan_lane() {
    let indexed = engine_with(probed_corpus(), true);
    let plain = engine_with(probed_corpus(), false);

    for (filter, expected) in probed_shapes() {
        let label = format!("{filter:?}");
        assert_eq!(
            count(&indexed, filter.clone()),
            expected,
            "the index lane must answer {label} the way mongod does"
        );
        assert_eq!(
            count(&plain, filter.clone()),
            expected,
            "the scan lane must answer {label} the same way"
        );
    }
}

/// A nullish complement drops the null key (which covers an explicit null AND
/// a missing field) and keeps everything else.
#[test]
fn a_null_complement_drops_null_and_missing_and_keeps_the_rest() {
    let indexed = engine_with(probed_corpus(), true);
    let plain = engine_with(probed_corpus(), false);

    // 18 documents: two nulls (12, 13) and one missing (14).
    assert_eq!(count(&indexed, doc! {}), 18);
    assert_eq!(count(&indexed, doc! { "s": { "$exists": true } }), 17);
    assert_eq!(count(&indexed, doc! { "s": { "$exists": false } }), 1);
    assert_eq!(
        count(&indexed, doc! { "s": Bson::Null }),
        3,
        "null + missing"
    );

    for filter in [
        doc! { "s": { "$ne": Bson::Null } },
        doc! { "s": { "$nin": [Bson::Null] } },
    ] {
        let label = format!("{filter:?}");
        assert_eq!(
            count(&indexed, filter.clone()),
            15,
            "{label}: 18 minus the two nulls and the missing field"
        );
        assert_eq!(count(&plain, filter), 15, "{label} in the scan lane");
    }

    // A non-nullish complement keeps every nullish entry.
    assert_eq!(count(&indexed, doc! { "s": { "$ne": "v0" } }), 17);
    assert_eq!(count(&plain, doc! { "s": { "$ne": "v0" } }), 17);
}

/// A multikey index must decline the complement and fall back to the scan,
/// because one entry per array element breaks the subtraction.
#[test]
fn a_multikey_index_declines_the_complement() {
    let indexed = engine_with(multikey_corpus(), true);
    let plain = engine_with(multikey_corpus(), false);

    for filter in [
        doc! { "s": { "$ne": "v0" } },
        doc! { "s": { "$ne": Bson::Null } },
        doc! { "s": { "$ne": 5 } },
        doc! { "s": { "$nin": ["v0", "v1"] } },
        doc! { "s": { "$nin": [] } },
        doc! { "s": { "$nin": [Bson::Null] } },
    ] {
        let label = format!("{filter:?}");
        assert_eq!(
            count(&indexed, filter.clone()),
            count(&plain, filter),
            "a multikey complement must agree with the scan lane for {label}"
        );
    }
}

/// A document holding the excluded value inside an array must be excluded,
/// which is exactly what the multikey decline above protects.
#[test]
fn an_array_holding_the_excluded_value_is_excluded() {
    let e = engine_with(multikey_corpus(), true);
    // `_id: 1` is `"v0"`, `_id: 21` is `["v0"]`, `_id: 22` is `["v1","v0"]`.
    // The empty array (20) and `[null]` (23) hold no "v0" and must stay.
    let all = count(&e, doc! {});
    let not_v0 = count(&e, doc! { "s": { "$ne": "v0" } });
    assert_eq!(
        all - not_v0,
        3,
        "exactly the three documents holding \"v0\" must be excluded, got {}",
        all - not_v0
    );
}

/// The shapes the complement must NOT claim: an array or a document operand is
/// not a multikey lookup (mongod COLLSCANs them), so the index lane has to
/// decline and the scan lane answers.
#[test]
fn an_array_or_document_operand_declines_the_complement() {
    let indexed = engine_with(probed_corpus(), true);
    let plain = engine_with(probed_corpus(), false);

    for filter in [
        doc! { "s": { "$ne": ["v0"] } },
        doc! { "s": { "$ne": { "a": 1 } } },
        doc! { "s": { "$nin": [["v0"]] } },
        doc! { "s": { "$nin": [{ "a": 1 }] } },
    ] {
        let label = format!("{filter:?}");
        assert_eq!(
            count(&indexed, filter.clone()),
            count(&plain, filter),
            "{label} must agree between the lanes"
        );
    }
}

/// A complement ANDed with another operator on the same field must decline
/// too — the subtraction cannot express the intersection.
#[test]
fn a_complement_anded_with_another_operator_declines() {
    let indexed = engine_with(probed_corpus(), true);
    let plain = engine_with(probed_corpus(), false);

    for filter in [
        doc! { "s": { "$ne": "v0", "$gt": "v" } },
        doc! { "s": { "$ne": "v0", "$exists": true } },
        doc! { "s": { "$nin": ["v0"], "$ne": "v1" } },
    ] {
        let label = format!("{filter:?}");
        assert_eq!(
            count(&indexed, filter.clone()),
            count(&plain, filter),
            "{label} must agree between the lanes"
        );
    }
}

/// A complement on a compound index must decline: the subtraction is only
/// exact at the root of the tree.
#[test]
fn a_complement_on_a_compound_index_declines() {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents("d", "c", probed_corpus()).unwrap();
    e.create_index("d", "c", &doc! { "s": 1, "_id": 1 })
        .unwrap();

    let plain = engine_with(probed_corpus(), false);
    for filter in [
        doc! { "s": { "$ne": "v0" } },
        doc! { "s": { "$ne": Bson::Null } },
        doc! { "s": { "$nin": ["v0", "v1"] } },
    ] {
        let label = format!("{filter:?}");
        assert_eq!(
            count(&e, filter.clone()),
            count(&plain, filter),
            "a compound-index complement must agree with the scan lane for {label}"
        );
    }
}

/// An excluded value no document holds must leave the total untouched.
#[test]
fn the_complement_subtracts_only_the_keys_that_are_present() {
    let indexed = engine_with(probed_corpus(), true);

    assert_eq!(
        count(&indexed, doc! { "s": { "$ne": "absent" } }),
        18,
        "an excluded key no document holds subtracts nothing"
    );
    assert_eq!(
        count(
            &indexed,
            doc! { "s": { "$nin": ["absent", "also-absent"] } }
        ),
        18
    );
    assert_eq!(
        count(&indexed, doc! { "s": { "$ne": Bson::Boolean(true) } }),
        17,
        "exactly one document holds `true`"
    );
    assert_eq!(
        count(
            &indexed,
            doc! { "s": { "$nin": ["v0", "v1", "v10", "v.1"] } }
        ),
        14,
        "four documents hold those four strings"
    );
}

/// Every complement shape must agree with the scan lane, over enough values
/// that a mistake in one branch cannot hide in another.
#[test]
fn every_complement_shape_agrees_with_the_scan_lane() {
    let indexed = engine_with(probed_corpus(), true);
    let plain = engine_with(probed_corpus(), false);

    let values = [
        Bson::String("v0".into()),
        Bson::String("v1".into()),
        Bson::String("absent".into()),
        Bson::Int32(5),
        Bson::Int64(7),
        Bson::Boolean(true),
        Bson::Boolean(false),
        Bson::Null,
        bson::DateTime::from_millis(0).into(),
    ];
    for v in &values {
        let filter = doc! { "s": { "$ne": v.clone() } };
        assert_eq!(
            count(&indexed, filter.clone()),
            count(&plain, filter),
            "$ne {v:?}"
        );
    }
    // Every pair, to exercise the deduplication and the multi-key subtraction.
    for a in &values {
        for b in &values {
            let filter = doc! { "s": { "$nin": [a.clone(), b.clone()] } };
            assert_eq!(
                count(&indexed, filter.clone()),
                count(&plain, filter),
                "$nin [{a:?}, {b:?}]"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// An `undefined` operand is refused by mongod before it compares anything.
// ---------------------------------------------------------------------------

/// Probed 8.3.9 with a raw OP_MSG client (mongosh cannot send a real BSON
/// `undefined` — it serialises JavaScript `undefined` as null):
/// `{$eq|$ne|$gt|$gte|$lt|$lte: undefined}` and a bare `undefined` raise code
/// 2 "cannot compare to undefined"; an `$in`/`$nin` element raises code 2
/// "cannot insert undefined into InListData"; an `$all` element raises the
/// first message.
#[test]
fn an_undefined_operand_is_refused() {
    let e = engine_with(probed_corpus(), false);

    let compare_cases = [
        doc! { "s": Bson::Undefined },
        doc! { "s": { "$eq": Bson::Undefined } },
        doc! { "s": { "$ne": Bson::Undefined } },
        doc! { "s": { "$gt": Bson::Undefined } },
        doc! { "s": { "$gte": Bson::Undefined } },
        doc! { "s": { "$lt": Bson::Undefined } },
        doc! { "s": { "$lte": Bson::Undefined } },
        doc! { "s": { "$all": [Bson::Undefined] } },
    ];
    for filter in compare_cases {
        let label = format!("{filter:?}");
        let err = e
            .count_matching_in("d", "c", Some(&filter), None, None, None)
            .expect_err(&format!("{label} must be refused"));
        let msg = format!("{err:?}");
        assert!(
            msg.contains("cannot compare to undefined"),
            "{label} must carry mongod's message, got {msg}"
        );
    }

    for filter in [
        doc! { "s": { "$in": [Bson::Undefined] } },
        doc! { "s": { "$nin": [Bson::Undefined] } },
        doc! { "s": { "$in": ["v0", Bson::Undefined] } },
    ] {
        let label = format!("{filter:?}");
        let err = e
            .count_matching_in("d", "c", Some(&filter), None, None, None)
            .expect_err(&format!("{label} must be refused"));
        let msg = format!("{err:?}");
        assert!(
            msg.contains("Cannot insert undefined into InListData"),
            "{label} must carry mongod's message and casing, got {msg}"
        );
    }
}

/// `$exists` is the exception: it coerces its operand to a bool, so
/// `$exists: undefined` answers like `$exists: false`.
#[test]
fn exists_accepts_an_undefined_operand() {
    let e = engine_with(probed_corpus(), false);
    assert_eq!(
        count(&e, doc! { "s": { "$exists": Bson::Undefined } }),
        1,
        "only the missing field, like `$exists: false`"
    );
    assert_eq!(
        count(&e, doc! { "s": { "$exists": Bson::Boolean(false) } }),
        1
    );
}
