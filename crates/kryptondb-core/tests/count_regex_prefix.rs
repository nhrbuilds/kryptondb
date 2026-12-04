//! `count` with a prefix `$regex` answered from index entries.
//!
//! Probed against mongod 8.3.9 (`scripts/perf-campaign/probe_index_shapes.js`,
//! recorded in `scripts/perf-campaign/results/2026-12-04/index-shapes-probe.md`):
//! `count({s:{$regex:/^v1/}})` on a CLEAN index plans as
//! `COUNT > IXSCAN bounds=["[\"v1\", \"v2\")", "[/^v1/, /^v1/]"]` with **no
//! FETCH and no residual**. Two intervals: the string range over the literal
//! prefix, and a regex-VALUE range that is what lets a field holding a regex
//! value match.
//!
//! The lane claims only an EXACT pattern — `^` plus a literal, at most a
//! closing `$`. Anything with more pattern after the literal (`/^v1[0-9]/`)
//! makes the range a superset the matcher must re-check, so it declines.

use bson::{doc, Bson, Document, Regex};
use kryptondb_core::Engine;

fn re(pattern: &str, options: &str) -> Bson {
    Bson::RegularExpression(Regex {
        pattern: pattern.to_string(),
        options: options.to_string(),
    })
}

/// The corpus the probe used. `_id: 15` and `_id: 16` hold regex VALUES, which
/// is what the second interval is for.
fn corpus() -> Vec<Document> {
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
        doc! { "_id": 14 },
        doc! { "_id": 15, "s": re("^v1", "") },
        doc! { "_id": 16, "s": re("^v2", "") },
        doc! { "_id": 17, "s": bson::DateTime::from_millis(0) },
        doc! { "_id": 18, "s": 7_i64 },
    ]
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

/// The shapes and answers mongod 8.3.9 was measured on, over `corpus`.
fn probed_shapes() -> Vec<(Document, usize)> {
    vec![
        (doc! { "s": { "$regex": re("^v1", "") } }, 4),
        (doc! { "s": { "$regex": re("^v1$", "") } }, 1),
        (doc! { "s": { "$regex": "^v1" } }, 4),
        (doc! { "s": re("^v1", "") }, 4),
        (doc! { "s": re("^v1$", "") }, 1),
        (doc! { "s": { "$regex": re("^v\\.1", "") } }, 1),
        (doc! { "s": { "$regex": "^é" } }, 1),
        (doc! { "s": { "$regex": re("^v2", "") } }, 1),
    ]
}

/// The headline: with a clean index the answer must be mongod's, and it must
/// be the answer the scan lane gives.
#[test]
fn a_clean_index_prefix_regex_matches_mongod_and_the_scan_lane() {
    let indexed = engine_with(corpus(), true);
    let plain = engine_with(corpus(), false);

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

/// The second interval is what makes a field holding a regex value count.
#[test]
fn the_regex_value_interval_is_counted() {
    let indexed = engine_with(corpus(), true);
    let plain = engine_with(corpus(), false);

    // `_id: 15` holds `/^v1/`, `_id: 16` holds `/^v2/`.
    assert_eq!(
        count(&indexed, doc! { "s": { "$regex": re("^v1", "") } }),
        4,
        "three strings plus the stored regex of the same pattern"
    );
    assert_eq!(
        count(&indexed, doc! { "s": { "$regex": re("^v2", "") } }),
        1,
        "only the stored regex of that exact pattern"
    );
    // A different pattern that still matches the string "v1" must not pick up
    // the stored `/^v1/`.
    assert_eq!(
        count(&indexed, doc! { "s": { "$regex": re("^v1$", "") } }),
        1
    );
    assert_eq!(count(&plain, doc! { "s": { "$regex": re("^v1$", "") } }), 1);
}

/// An escaped metacharacter is a literal in the prefix (probed: `/^v\.1/`
/// bounds `["v.1", "v.2")`).
#[test]
fn an_escaped_metacharacter_is_a_literal_in_the_prefix() {
    let indexed = engine_with(corpus(), true);
    let plain = engine_with(corpus(), false);
    // Only `_id: 4` holds "v.1"; `_id: 2` holds "v1" and must not match.
    for filter in [
        doc! { "s": { "$regex": re("^v\\.1", "") } },
        doc! { "s": re("^v\\.1", "") },
    ] {
        assert_eq!(count(&indexed, filter.clone()), 1, "{filter:?}");
        assert_eq!(count(&plain, filter.clone()), 1, "{filter:?}");
    }
}

/// The successor bound is over CODE POINTS, not bytes (probed: `/^é/` gives
/// `["é", "ê")`).
#[test]
fn the_successor_bound_is_over_code_points() {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents(
        "d",
        "c",
        vec![
            doc! { "_id": 1, "s": "éclair" },
            doc! { "_id": 2, "s": "êclair" },
            doc! { "_id": 3, "s": "èclair" },
            doc! { "_id": 4, "s": "eclair" },
        ],
    )
    .unwrap();
    let plain = Engine::new();
    plain.create_database("d").unwrap();
    plain
        .insert_documents(
            "d",
            "c",
            vec![
                doc! { "_id": 1, "s": "éclair" },
                doc! { "_id": 2, "s": "êclair" },
                doc! { "_id": 3, "s": "èclair" },
                doc! { "_id": 4, "s": "eclair" },
            ],
        )
        .unwrap();
    e.create_index("d", "c", &doc! { "s": 1 }).unwrap();

    let filter = doc! { "s": { "$regex": "^é" } };
    assert_eq!(count(&e, filter.clone()), 1, "only é, not ê or è");
    assert_eq!(count(&plain, filter), 1);
}

/// A prefix whose last code point has no successor must decline rather than
/// guess — mongosh cannot send U+10FFFF, so this bound is unverified against
/// mongod and the lane must fall back.
#[test]
fn a_prefix_with_no_successor_declines() {
    let indexed = engine_with(corpus(), true);
    let plain = engine_with(corpus(), false);
    // `_id: 6` holds "\u{10FFFF}x"; the prefix has no successor.
    let filter = doc! { "s": { "$regex": "^\u{10FFFF}" } };
    assert_eq!(
        count(&indexed, filter.clone()),
        count(&plain, filter),
        "the lanes must agree when the lane declines"
    );
}

/// The shapes the lane must NOT claim, each of which must still agree with
/// the scan lane.
#[test]
fn the_shapes_the_lane_declines_still_agree() {
    let indexed = engine_with(corpus(), true);
    let plain = engine_with(corpus(), false);

    for filter in [
        // Options change what the pattern means.
        doc! { "s": { "$regex": re("^v1", "i") } },
        doc! { "s": { "$regex": re("^v1", "m") } },
        doc! { "s": { "$regex": re("^v1", "s") } },
        doc! { "s": { "$regex": re("^v1", "x") } },
        doc! { "s": { "$regex": "^v1", "$options": "i" } },
        // Not `^`-anchored.
        doc! { "s": { "$regex": re("v1", "") } },
        // An empty prefix.
        doc! { "s": { "$regex": re("^", "") } },
        // More pattern after the literal: the range is a superset.
        doc! { "s": { "$regex": re("^v[01]", "") } },
        doc! { "s": { "$regex": re("^(v1|v2)", "") } },
        doc! { "s": { "$regex": re("^v1[0-9]", "") } },
        doc! { "s": { "$regex": re("^v1.", "") } },
        // A class escape ends the prefix and is not a literal.
        doc! { "s": { "$regex": re("^v\\d", "") } },
        // `$regex` beside another operator.
        doc! { "s": { "$regex": re("^v1", ""), "$exists": true } },
    ] {
        let label = format!("{filter:?}");
        assert_eq!(
            count(&indexed, filter.clone()),
            count(&plain, filter),
            "{label} must agree between the lanes"
        );
    }
}

/// A multikey index must decline: one entry per array element.
#[test]
fn a_multikey_index_declines() {
    let mut docs = corpus();
    docs.push(doc! { "_id": 20, "s": ["v1"] });
    docs.push(doc! { "_id": 21, "s": ["v1", "v0"] });
    let indexed = engine_with(docs.clone(), true);
    let plain = engine_with(docs, false);

    for filter in [
        doc! { "s": { "$regex": re("^v1", "") } },
        doc! { "s": { "$regex": re("^v1$", "") } },
        doc! { "s": re("^v1", "") },
    ] {
        let label = format!("{filter:?}");
        assert_eq!(
            count(&indexed, filter.clone()),
            count(&plain, filter),
            "a multikey prefix regex must agree with the scan lane for {label}"
        );
    }
}

/// A compound index must decline: the bound is only exact at the root.
#[test]
fn a_compound_index_declines() {
    let e = Engine::new();
    e.create_database("d").unwrap();
    e.insert_documents("d", "c", corpus()).unwrap();
    e.create_index("d", "c", &doc! { "s": 1, "_id": 1 })
        .unwrap();

    let plain = engine_with(corpus(), false);
    for filter in [
        doc! { "s": { "$regex": re("^v1", "") } },
        doc! { "s": { "$regex": re("^v1$", "") } },
    ] {
        let label = format!("{filter:?}");
        assert_eq!(
            count(&e, filter.clone()),
            count(&plain, filter),
            "a compound-index prefix regex must agree with the scan lane for {label}"
        );
    }
}

/// Every probed prefix shape must agree with the scan lane over a wider
/// corpus, so a mistake in the bound cannot hide.
#[test]
fn every_prefix_shape_agrees_with_the_scan_lane() {
    let indexed = engine_with(corpus(), true);
    let plain = engine_with(corpus(), false);

    for pattern in [
        "^v", "^v0", "^v1", "^v10", "^v.1", "^V", "^x", "^é", "^v2", "^v1$", "^v10$", "^v\\.1",
        "^v\\.1$", "^xv", "^v1\\n", "^", "^v1[0-9]", "v1", "^$",
    ] {
        for filter in [
            doc! { "s": { "$regex": re(pattern, "") } },
            doc! { "s": { "$regex": pattern } },
            doc! { "s": re(pattern, "") },
        ] {
            assert_eq!(
                count(&indexed, filter.clone()),
                count(&plain, filter),
                "pattern {pattern:?}"
            );
        }
    }
}
