//! The `$exists` fast path: the byte matcher decides presence from the
//! element's type byte, without materializing the value.
//!
//! The scan loop needed it: an unindexed `count({field: {$exists: true}})`
//! used to materialize the value and hand it to the parsed matcher for
//! every document. The fast path must answer exactly what the parsed
//! matcher answers -- on every shape, including the UNDEFINED value and
//! the operand coercions mongod does.

use bson::{doc, Bson, Document};
use kryptondb_core::document::{matches, matches_raw};
use kryptondb_core::Engine;

/// The shapes the predicate has to tell apart.
fn corpus() -> Vec<Document> {
    vec![
        doc! { "_id": 0, "a": 1 },
        doc! { "_id": 1, "a": Bson::Null },
        doc! { "_id": 2, "a": Bson::Undefined },
        doc! { "_id": 3, "a": [1, 2] },
        doc! { "_id": 4, "a": { "b": 1 } },
        doc! { "_id": 5, "b": 1 },
        doc! { "_id": 6, "n": { "x": 1 } },
        doc! { "_id": 7, "n": { "y": 2 } },
        doc! { "_id": 8, "n": {} },
        doc! { "_id": 9 },
    ]
}

/// The filters: every `$exists` shape, and the operand coercions.
fn filters() -> Vec<(&'static str, Document)> {
    vec![
        ("true", doc! { "a": { "$exists": true } }),
        ("false", doc! { "a": { "$exists": false } }),
        ("one", doc! { "a": { "$exists": 1 } }),
        ("zero", doc! { "a": { "$exists": 0 } }),
        ("truthy number", doc! { "a": { "$exists": 2 } }),
        ("truthy string", doc! { "a": { "$exists": "yes" } }),
        ("null operand", doc! { "a": { "$exists": Bson::Null } }),
        (
            "undefined operand",
            doc! { "a": { "$exists": Bson::Undefined } },
        ),
        ("dotted true", doc! { "n.x": { "$exists": true } }),
        ("dotted false", doc! { "n.x": { "$exists": false } }),
        ("beside $gt", doc! { "a": { "$exists": true, "$gt": 0 } }),
        (
            "two keys",
            doc! { "a": { "$exists": true }, "b": { "$exists": false } },
        ),
        ("missing field", doc! { "zz": { "$exists": true } }),
        ("missing field, false", doc! { "zz": { "$exists": false } }),
    ]
}

#[test]
fn the_exists_fast_path_agrees_with_the_parsed_matcher() {
    for (name, filter) in filters() {
        for doc in corpus() {
            let bytes = bson::to_vec(&doc).expect("encode");
            assert_eq!(
                matches_raw(&bytes, &filter),
                matches(&doc, &filter),
                "{name}: {doc:?} against {filter:?}"
            );
        }
    }
}

#[test]
fn the_scan_counts_what_the_parsed_matcher_selects() {
    let engine = Engine::new();
    let docs = corpus();
    engine.insert_documents("s", "c", docs.clone()).unwrap();
    for (name, filter) in filters() {
        let expected = docs.iter().filter(|d| matches(d, &filter)).count();
        let counted = engine
            .count_matching_in("s", "c", Some(&filter), None, None, None)
            .unwrap();
        assert_eq!(counted, Some(expected), "{name}: {filter:?}");
        let found = engine
            .find_documents("s", "c", Some(&filter), None, None)
            .unwrap();
        assert_eq!(found.len(), expected, "{name}: {filter:?}");
    }
}

/// The fast path only answers when `$exists` is alone in the operator
/// document; with another operator beside it, the parsed matcher's own
/// rules still decide. Both answers have to be the parsed matcher's.
#[test]
fn an_operator_beside_exists_still_answers_the_parsed_matcher() {
    let filter = doc! { "a": { "$exists": true, "$gt": 0 } };
    for doc in corpus() {
        let bytes = bson::to_vec(&doc).expect("encode");
        assert_eq!(matches_raw(&bytes, &filter), matches(&doc, &filter));
    }
}
