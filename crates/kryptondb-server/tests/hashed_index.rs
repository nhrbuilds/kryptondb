//! Hashed index keys, mongod-probed (probe12/12b/12c/12d/12e/12f against a
//! live mongod 8.3.9). Every pinned number below is a value mongod produced.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    Router::new(Arc::new(Engine::new()))
}

fn insert(router: &Router, coll: &str, docs: Vec<Document>) {
    let r = router.handle(op(doc! {
        "insert": coll,
        "documents": docs,
        "$db": "t",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
}

fn create_index(router: &Router, spec: Document) -> bson::Document {
    router
        .handle(op(doc! {
            "createIndexes": "t",
            "indexes": [spec],
            "$db": "t",
        }))
        .body
}

fn find_ids(router: &Router, filter: Document) -> Vec<i32> {
    let r = router.handle(op(doc! {
        "find": "t",
        "filter": filter,
        "projection": { "_id": 1 },
        "batchSize": 10_000,
        "$db": "t",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    let batch = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .clone();
    let mut ids: Vec<i32> = batch
        .iter()
        .filter_map(|v| v.as_document())
        .filter_map(|d| d.get_i32("_id").ok())
        .collect();
    ids.sort();
    ids
}

fn explain_stage(router: &Router, filter: Document) -> (String, String, Option<Document>) {
    let r = router.handle(op(doc! {
        "explain": { "find": "t", "filter": filter },
        "verbosity": "queryPlanner",
        "$db": "t",
    }));
    let plan = r
        .body
        .get_document("queryPlanner")
        .unwrap()
        .get_document("winningPlan")
        .unwrap()
        .clone();
    let stage = plan.get_str("stage").unwrap_or_default().to_string();
    let (stage, input) = if let Ok(input) = plan.get_document("inputStage") {
        (
            input.get_str("stage").unwrap_or_default().to_string(),
            Some(input.clone()),
        )
    } else {
        (stage, None)
    };
    let bounds = input
        .as_ref()
        .and_then(|i| i.get_document("indexBounds").ok().cloned());
    (
        plan.get_str("stage").unwrap_or_default().to_string(),
        stage,
        bounds,
    )
}

// ------------------------------------------------------------ hash values ----

/// mongod's explain exposes the hashed value in the bounds; these are its
/// numbers (probe12c).
#[test]
fn explain_bounds_carry_mongod_hash_values() {
    let router = router();
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "a": 5 },
            doc! { "_id": 2, "a": "hello" },
            doc! { "_id": 3 },
        ],
    );
    create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed" },
    );

    let (_, _, bounds) = explain_stage(&router, doc! { "a": 5 });
    assert_eq!(
        bounds,
        Some(doc! { "a": ["[4470791281878691347, 4470791281878691347]"] }),
        "mongod: hash(int32 5) = 4470791281878691347"
    );
    let (_, _, bounds) = explain_stage(&router, doc! { "a": "hello" });
    assert_eq!(
        bounds,
        Some(doc! { "a": ["[5347277839332858538, 5347277839332858538]"] }),
        "mongod: hash(\"hello\") = 5347277839332858538"
    );
    let (_, _, bounds) = explain_stage(&router, doc! { "a": Bson::Null });
    assert_eq!(
        bounds,
        Some(doc! { "a": ["[2338878944348059895, 2338878944348059895]"] }),
        "mongod: hash(null) = 2338878944348059895"
    );
    // NaN squashes to 0's bucket.
    let (_, _, bounds) = explain_stage(&router, doc! { "a": f64::NAN });
    assert_eq!(
        bounds,
        Some(doc! { "a": ["[4854801880128277513, 4854801880128277513]"] }),
        "mongod: hash(NaN) = hash(0) = 4854801880128277513"
    );
}

#[test]
fn hashed_index_names_and_echo() {
    let router = router();
    let reply = create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed" },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let reply = router
        .handle(op(doc! { "listIndexes": "t", "$db": "t" }))
        .body;
    let batch = reply
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .clone();
    let hashed = batch
        .iter()
        .find_map(|v| {
            let d = v.as_document()?;
            (d.get_str("ok").is_err()
                && d.get_str("name").map(|s| s == "a_hashed").unwrap_or(false))
            .then(|| d.clone())
        })
        .expect("default name is a_hashed");
    assert_eq!(
        hashed.get_document("key").unwrap().get("a"),
        Some(&Bson::String("hashed".into()))
    );
}

// ------------------------------------------------------------- semantics -----

#[test]
fn cross_type_numeric_equality() {
    let router = router();
    create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed" },
    );
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "a": 5 },
            doc! { "_id": 2, "a": 5.0 },
            doc! { "_id": 3, "a": Bson::Int64(5) },
            doc! { "_id": 4, "a": Bson::Decimal128(bson::Decimal128::from_bytes({
                // NumberDecimal("5")
                let d = kryptondb_core::dec128::encode(&kryptondb_core::dec128::Dec128 {
                    neg: false, nan: false, inf: false, coeff: 5, exp: 0,
                }).unwrap();
                d.bytes()
            })) },
            doc! { "_id": 5, "a": 6 },
        ],
    );
    // mongod: find a:5 returns all four numerically-equal documents.
    assert_eq!(find_ids(&router, doc! { "a": 5 }), vec![1, 2, 3, 4]);
    assert_eq!(find_ids(&router, doc! { "a": 5.0 }), vec![1, 2, 3, 4]);
    assert_eq!(find_ids(&router, doc! { "a": 6 }), vec![5]);
}

#[test]
fn nan_buckets_with_zero_but_matches_only_nan() {
    let router = router();
    create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed" },
    );
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "a": f64::NAN }, doc! { "_id": 2, "a": 0 }],
    );
    // The index scan reaches both (same bucket); the matcher filters.
    assert_eq!(find_ids(&router, doc! { "a": 0 }), vec![2]);
    assert_eq!(find_ids(&router, doc! { "a": f64::NAN }), vec![1]);
}

#[test]
fn null_matches_missing_and_null() {
    let router = router();
    create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed" },
    );
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "a": Bson::Null },
            doc! { "_id": 2, "b": 1 },
            doc! { "_id": 3, "a": 5 },
        ],
    );
    assert_eq!(find_ids(&router, doc! { "a": Bson::Null }), vec![1, 2]);
    // mongod: $exists:false rides the hash(null) bounds and the matcher
    // keeps only genuinely missing fields.
    assert_eq!(
        find_ids(&router, doc! { "a": { "$exists": false } }),
        vec![2]
    );
    // $exists:true is a full index scan; the matcher keeps present values
    // (null counts as present).
    assert_eq!(
        find_ids(&router, doc! { "a": { "$exists": true } }),
        vec![1, 3]
    );
}

#[test]
fn in_uses_one_bucket_per_element() {
    let router = router();
    create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed" },
    );
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "a": 5 },
            doc! { "_id": 2, "a": "hello" },
            doc! { "_id": 3, "a": 7 },
        ],
    );
    assert_eq!(
        find_ids(&router, doc! { "a": { "$in": [5, "hello"] } }),
        vec![1, 2]
    );
    // mongod: hash(int32 5) then hash("hello") in the bounds.
    let (_, stage, bounds) = explain_stage(&router, doc! { "a": { "$in": [5, "hello"] } });
    assert_eq!(stage, "IXSCAN");
    assert_eq!(
        bounds,
        Some(doc! { "a": [
            "[4470791281878691347, 4470791281878691347]",
            "[5347277839332858538, 5347277839332858538]",
        ] })
    );
}

/// mongod's hashed bounds for an ARRAY query value are the raw unhashed
/// values, which match nothing: even a document whose field equals an element
/// is not returned through the index path (probe12b).
#[test]
fn array_query_matches_nothing() {
    let router = router();
    create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed" },
    );
    insert(&router, "t", vec![doc! { "_id": 5, "a": 1 }]);
    assert_eq!(find_ids(&router, doc! { "a": [1, 2] }), Vec::<i32>::new());
    assert_eq!(find_ids(&router, doc! { "a": 1 }), vec![5]);
}

/// Ranges, $ne, regex and friends cannot be answered from a hashed index,
/// mongod collection-scans. The results must still be exactly the matcher's.
#[test]
fn non_equality_predicates_scan_and_stay_correct() {
    let router = router();
    create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed" },
    );
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "a": 1 },
            doc! { "_id": 2, "a": 5 },
            doc! { "_id": 3, "a": 9 },
        ],
    );
    let (_, stage, _) = explain_stage(&router, doc! { "a": { "$gt": 1 } });
    assert_eq!(stage, "COLLSCAN", "mongod: range queries collscan");
    assert_eq!(find_ids(&router, doc! { "a": { "$gt": 1 } }), vec![2, 3]);
    assert_eq!(find_ids(&router, doc! { "a": { "$ne": 5 } }), vec![1, 3]);
    assert_eq!(
        find_ids(&router, doc! { "a": { "$regex": "ell" } }),
        Vec::<i32>::new()
    );
    // mongod: sort on the hashed field never rides the index.
    let r = router.handle(op(doc! {
        "find": "t", "filter": { "a": 5 }, "sort": { "a": 1 }, "$db": "t",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)));
}

// ----------------------------------------------------------- write rules -----

#[test]
fn insert_array_fails_the_ordered_write() {
    let router = router();
    create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed" },
    );
    let reply = router
        .handle(op(doc! {
            "insert": "t",
            "documents": [doc! { "_id": 1, "a": 1 }, doc! { "_id": 2, "a": [9] }, doc! { "_id": 3, "a": 3 }],
            "ordered": true,
            "$db": "t",
        }))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(16766),
        "{reply:?}"
    );
    assert!(
        reply
            .get_str("errmsg")
            .unwrap_or_default()
            .contains("hashed indexes do not currently support array values"),
        "{reply:?}"
    );
    // mongod: the documents before the failing one stay inserted.
    assert_eq!(find_ids(&router, doc! {}), vec![1]);
}

/// mongod's quirk: an UNORDERED batch inserts the array document but leaves
/// the hashed index entry out (probe12d: all of 1, 2, 3 acknowledged).
#[test]
fn unordered_insert_swallows_the_array_error() {
    let router = router();
    create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed" },
    );
    let reply = router
        .handle(op(doc! {
            "insert": "t",
            "documents": [doc! { "_id": 1, "a": 1 }, doc! { "_id": 2, "a": [9] }, doc! { "_id": 3, "a": 3 }],
            "ordered": false,
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    assert_eq!(find_ids(&router, doc! {}), vec![1, 2, 3]);
    // The array document is invisible to hashed equality, like mongod's.
    assert!(find_ids(&router, doc! { "a": 9 }).is_empty());
}

/// mongod: updates do NOT enforce the hashed array rule, setting an array
/// through an update succeeds (probe12d).
#[test]
fn update_to_array_succeeds() {
    let router = router();
    create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed" },
    );
    insert(&router, "t", vec![doc! { "_id": 1, "a": 1 }]);
    let reply = router
        .handle(op(doc! {
            "update": "t",
            "updates": [{ "q": { "_id": 1 }, "u": { "$set": { "a": [5] } } }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    let n = reply.get_i32("nModified").ok().unwrap_or(0);
    assert_eq!(n, 1, "the update applied");
}

/// Building a hashed index over documents that already hold arrays fails the
/// createIndexes command (mongod's IndexBuildFailed, code 16766).
#[test]
fn build_over_array_docs_fails() {
    let router = router();
    insert(&router, "t", vec![doc! { "_id": 1, "a": [1, 2] }]);
    let reply = create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed" },
    );
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(16766),
        "{reply:?}"
    );
    // No index is left behind.
    let reply = router
        .handle(op(doc! { "listIndexes": "t", "$db": "t" }))
        .body;
    let names: Vec<String> = reply
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document())
        .filter_map(|d| d.get_str("name").ok().map(|s| s.to_string()))
        .collect();
    assert_eq!(names, vec!["_id_"]);
}

// --------------------------------------------------------- create rules -----

#[test]
fn create_rejects_unique_and_double_hashed() {
    let router = router();
    let reply = create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed", "unique": true },
    );
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(16764),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg").unwrap_or_default(),
        "Currently hashed indexes cannot guarantee uniqueness. Use a regular index."
    );
    let reply = create_index(
        &router,
        doc! { "key": { "a": "hashed", "b": "hashed" }, "name": "hh" },
    );
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(31303),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg").unwrap_or_default(),
        "A maximum of one index field is allowed to be hashed but found 2 for 'key' { a: \"hashed\", b: \"hashed\" }"
    );
}

#[test]
fn create_rejects_plugin_and_spec_violations() {
    let router = router();
    // One plugin per index (mongod 67).
    let reply = create_index(
        &router,
        doc! { "key": { "t": "text", "a": "hashed" }, "name": "th" },
    );
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(67),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg").unwrap_or_default(),
        "Error in specification { key: { t: \"text\", a: \"hashed\" }, name: \"th\" } :: caused by :: Can't use more than one index plugin for a single index."
    );
    // Unknown plugin.
    let reply = create_index(&router, doc! { "key": { "a": "bogus" }, "name": "bog" });
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(67),
        "{reply:?}"
    );
    assert!(
        reply
            .get_str("errmsg")
            .unwrap_or_default()
            .ends_with("Unknown index plugin 'bogus'"),
        "{reply:?}"
    );
    // Unknown spec field (mongod 197).
    let reply = create_index(
        &router,
        doc! { "key": { "a": 1 }, "name": "u", "unknownField": 1 },
    );
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(197),
        "{reply:?}"
    );
    assert!(
        reply
            .get_str("errmsg")
            .unwrap_or_default()
            .contains("The field 'unknownField' is not valid for an index specification"),
        "{reply:?}"
    );
    // Required name (mongod 9).
    let reply = router
        .handle(op(doc! {
            "createIndexes": "t",
            "indexes": [{ "key": { "a": 1 } }],
            "$db": "t",
        }))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(9),
        "{reply:?}"
    );
    assert!(
        reply
            .get_str("errmsg")
            .unwrap_or_default()
            .contains("The 'name' field is a required property of an index specification"),
        "{reply:?}"
    );
    // NaN key value (mongod 67).
    let reply = create_index(
        &router,
        doc! { "key": { "a": f64::NAN }, "name": "nan_idx" },
    );
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(67),
        "{reply:?}"
    );
    assert!(
        reply
            .get_str("errmsg")
            .unwrap_or_default()
            .contains("Values in the index key pattern cannot be NaN"),
        "{reply:?}"
    );
    // A boolean key value (mongod 67).
    let reply = create_index(&router, doc! { "key": { "a": true }, "name": "bool_idx" });
    assert!(
        reply
            .get_str("errmsg")
            .unwrap_or_default()
            .contains("Values in v:2 index key pattern cannot be of type bool"),
        "{reply:?}"
    );
    // Wildcard hashed (mongod 67).
    let reply = create_index(&router, doc! { "key": { "$**": "hashed" }, "name": "wc" });
    assert!(
        reply
            .get_str("errmsg")
            .unwrap_or_default()
            .contains("Index key contains an illegal field name"),
        "{reply:?}"
    );
}

#[test]
fn compound_hashed_and_idempotent_recreate() {
    let router = router();
    let reply = create_index(
        &router,
        doc! { "key": { "x": 1, "y": "hashed" }, "name": "x_1_y_hashed" },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    assert_eq!(
        reply.get_i32("numIndexesBefore").ok(),
        Some(1),
        "mongod counts the _id index"
    );
    assert_eq!(reply.get_i32("numIndexesAfter").ok(), Some(2));
    // Default name renders the key values, like mongod.
    let reply = router
        .handle(op(doc! { "listIndexes": "t", "$db": "t" }))
        .body;
    let names: Vec<String> = reply
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document())
        .filter_map(|d| d.get_str("name").ok().map(|s| s.to_string()))
        .collect();
    assert!(names.contains(&"x_1_y_hashed".to_string()), "{names:?}");

    // {x:1} rides the index; {y:...} alone collscans (mongod's planner), but
    // results stay correct.
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "x": 1, "y": 3 },
            doc! { "_id": 2, "x": 1, "y": 9 },
        ],
    );
    let (_, stage, _) = explain_stage(&router, doc! { "x": 1 });
    assert_eq!(stage, "IXSCAN");
    assert_eq!(find_ids(&router, doc! { "x": 1 }), vec![1, 2]);
    assert_eq!(find_ids(&router, doc! { "y": 3 }), vec![1]);
    let (_, stage, _) = explain_stage(&router, doc! { "x": 1, "y": 3 });
    assert_eq!(stage, "IXSCAN");
    assert_eq!(find_ids(&router, doc! { "x": 1, "y": 3 }), vec![1]);

    // Idempotent re-create: mongod's note.
    let reply = create_index(
        &router,
        doc! { "key": { "x": 1, "y": "hashed" }, "name": "x_1_y_hashed" },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)));
    assert_eq!(
        reply.get_str("note").ok(),
        Some("all indexes already exist"),
        "{reply:?}"
    );
}

#[test]
fn index_conflicts_match_mongod() {
    let router = router();
    assert_eq!(
        create_index(&router, doc! { "key": { "aa": 1 }, "name": "base1" }).get("ok"),
        Some(&Bson::Double(1.0))
    );
    // Same key, different name: mongod 85.
    let reply = create_index(&router, doc! { "key": { "aa": 1 }, "name": "base2" });
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(85),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg").unwrap_or_default(),
        "Index already exists with a different name: base1"
    );
    // Same name, different key: mongod 86 with the echoed specs.
    let reply = create_index(&router, doc! { "key": { "bb": 1 }, "name": "base1" });
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(86),
        "{reply:?}"
    );
    assert!(
        reply
            .get_str("errmsg")
            .unwrap_or_default()
            .starts_with("An existing index has the same name as the requested index"),
        "{reply:?}"
    );
    // A new UNIQUE index on an existing key may coexist (mongod allows it).
    let reply = create_index(
        &router,
        doc! { "key": { "aa": 1 }, "name": "base3", "unique": true },
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
}

// --------------------------------------------------- sparse + collation ------

#[test]
fn sparse_hashed_skips_missing_and_null_queries() {
    let router = router();
    create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed", "sparse": true },
    );
    insert(
        &router,
        "t",
        vec![
            doc! { "_id": 1, "a": 5 },
            doc! { "_id": 2, "b": 1 },
            doc! { "_id": 3, "a": Bson::Null },
        ],
    );
    assert_eq!(find_ids(&router, doc! { "a": 5 }), vec![1]);
    // mongod collscans null queries on sparse hashed indexes; results are
    // the matcher's either way.
    assert_eq!(find_ids(&router, doc! { "a": Bson::Null }), vec![2, 3]);
    assert_eq!(
        find_ids(&router, doc! { "a": { "$exists": false } }),
        vec![2]
    );
}

#[test]
fn collated_hashed_matches_through_the_sort_key() {
    let router = router();
    let reply = router
        .handle(op(doc! {
            "createIndexes": "t",
            "indexes": [{
                "key": { "a": "hashed" }, "name": "a_hashed",
                "collation": { "locale": "en", "strength": 2 },
            }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    insert(
        &router,
        "t",
        vec![doc! { "_id": 1, "a": "ABC" }, doc! { "_id": 2, "a": "abc" }],
    );
    // A plain query cannot use the collated index (mongod collscans), but
    // the collated query matches case-insensitively through the index.
    let r = router.handle(op(doc! {
        "find": "t", "filter": { "a": "abc" },
        "collation": { "locale": "en", "strength": 2 },
        "projection": { "_id": 1 }, "$db": "t",
    }));
    let batch = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .clone();
    let mut ids: Vec<i32> = batch
        .iter()
        .filter_map(|v| v.as_document())
        .filter_map(|d| d.get_i32("_id").ok())
        .collect();
    ids.sort();
    assert_eq!(ids, vec![1, 2]);
}

// ------------------------------------------------------- LCG differential ----

/// The index/matcher agreement invariant: for a generated corpus, hashed
/// equality queries return exactly what a collection scan returns.
#[test]
fn hashed_equality_agrees_with_the_matcher_at_scale() {
    // Deterministic LCG corpus (matches the established test style).
    let mut state: u64 = 0x2F1E_D1C0_1234_5678;
    let mut next = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state
    };
    let router = router();
    let mut docs = Vec::new();
    for i in 0..3_000i32 {
        let pick = next() % 5;
        let doc = match pick {
            0 => doc! { "_id": i, "a": (next() % 50) as i32 },
            1 => doc! { "_id": i, "a": format!("s{}", next() % 30) },
            2 => doc! { "_id": i, "a": Bson::Null },
            3 => doc! { "_id": i, "a": ((next() % 1000) as f64) / 8.0 },
            _ => doc! { "_id": i, "b": (next() % 50) as i32 },
        };
        docs.push(doc);
    }
    // One shared query list so both routers answer the SAME queries.
    let queries: Vec<Document> = (0..200)
        .map(|_| {
            let pick = next() % 4;
            match pick {
                0 => doc! { "a": (next() % 50) as i32 },
                1 => doc! { "a": format!("s{}", next() % 30) },
                2 => doc! { "a": Bson::Null },
                _ => doc! { "a": ((next() % 1000) as f64) / 8.0 },
            }
        })
        .collect();
    // With the hashed index.
    create_index(
        &router,
        doc! { "key": { "a": "hashed" }, "name": "a_hashed" },
    );
    insert(&router, "t", docs.clone());
    // Without the index.
    let plain = Router::new(Arc::new(Engine::new()));
    insert(&plain, "t", docs);
    for (i, filter) in queries.iter().enumerate() {
        assert_eq!(
            find_ids(&router, filter.clone()),
            find_ids(&plain, filter.clone()),
            "hashed index disagreed with the matcher for query #{i}: {filter:?}"
        );
    }
}
