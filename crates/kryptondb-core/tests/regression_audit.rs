//! Regression tests for the engine's sharp edges.
//!
//! Each test pins one rule the engine must keep: a secondary index that
//! stores duplicates, a value comparison that must not collide, an order
//! that must survive skip and limit, and the like. They are ordinary tests
//! of current behaviour.

use bson::{doc, Bson, Document};
use kryptondb_core::document::{cmp_values, matches};
use kryptondb_core::Engine;

fn filter1(field: &str, val: impl Into<Bson>) -> Document {
    doc! { field: val.into() }
}

// A secondary index keeps duplicate keys.
#[test]
fn index_duplicates_preserved() {
    let e = Engine::new();
    e.create_index("t", "c", &doc! {"role": 1}).unwrap();
    let docs: Vec<_> = (1..=10)
        .map(|i| doc! {"_id": i, "role": "member"})
        .collect();
    e.insert_documents("t", "c", docs).unwrap();
    let found = e
        .find_documents("t", "c", Some(&filter1("role", "member")), None, None)
        .unwrap();
    assert_eq!(
        found.len(),
        10,
        "indexed find must return all 10 duplicates"
    );
    let cnt = e
        .count_matching("t", "c", Some(&filter1("role", "member")), None, None, None)
        .unwrap();
    assert_eq!(cnt, 10, "indexed count must count docs, not keys");

    e.delete_documents("t", "c", &doc! {"_id": 1}, None)
        .unwrap();
    let found2 = e
        .find_documents("t", "c", Some(&filter1("role", "member")), None, None)
        .unwrap();
    assert_eq!(
        found2.len(),
        9,
        "deleting one of a duplicate set must keep the other 9"
    );
}

// Double(1.0) and Int64(4607182418800017408) are different values.
#[test]
fn numeric_key_no_collision() {
    let e = Engine::new();
    let collide = 4_607_182_418_800_017_408i64;
    let d1 = doc! {"_id": collide, "v": "int"};
    let d2 = doc! {"_id": Bson::Double(1.0), "v": "dbl"};
    e.insert_documents("t", "c", vec![d1]).unwrap();
    // must NOT be DuplicateKey
    e.insert_documents("t", "c", vec![d2])
        .expect("Double(1.0) must not collide with huge Int64");
    assert_eq!(e.count_documents("t", "c").unwrap(), 2);

    // Cross-type equality still holds: 1 == 1L == 1.0
    let e2 = Engine::new();
    e2.insert_documents("t", "c", vec![doc! {"_id": 1i32, "v": 1}])
        .unwrap();
    let found = e2
        .find_documents("t", "c", Some(&filter1("_id", 1i64)), None, None)
        .unwrap();
    // Note: _id lookup goes through encoded_key direction (int32 stored, int64 query)
    // which must match under cross-type numeric_key.
    assert_eq!(found.len(), 1, "Int32(1) must be found by Int64(1) query");

    // Mixed Int32/Int64/Double range order in secondary index: -2 < -1.5 < 0 < 1 < 1.5 < 2
    let e3 = Engine::new();
    e3.create_index("t", "num", &doc! {"v": 1}).unwrap();
    e3.insert_documents(
        "t",
        "num",
        vec![
            doc! {"_id": "a", "v": 2i32},
            doc! {"_id": "b", "v": 1.5f64},
            doc! {"_id": "c", "v": 1i64},
            doc! {"_id": "d", "v": 0i32},
            doc! {"_id": "e", "v": -1.5f64},
            doc! {"_id": "f", "v": -2i64},
        ],
    )
    .unwrap();
    let asc = e3
        .find_with_opts(
            "t",
            "num",
            Some(&doc! {"v": doc! {"$gte": -2i32, "$lte": 2i32}}),
            None,
            None,
            Some(&doc! {"v": 1}),
            None,
            None,
        )
        .unwrap();
    let ids: Vec<&str> = asc.iter().map(|d| d.get_str("_id").unwrap()).collect();
    assert_eq!(ids, vec!["f", "e", "d", "c", "b", "a"]);
}

// Sort, then skip, then limit.
#[test]
fn sort_limit_top_n() {
    let e = Engine::new();
    let docs: Vec<_> = (1..=100).map(|i| doc! {"_id": i, "score": i}).collect();
    e.insert_documents("t", "c", docs).unwrap();
    let sort = doc! {"score": -1};
    let res = e
        .find_with_opts("t", "c", None, Some(5), None, Some(&sort), None, None)
        .unwrap();
    let scores: Vec<i64> = res
        .iter()
        .map(|d| d.get("score").unwrap().as_i32().unwrap() as i64)
        .collect();
    assert_eq!(
        scores,
        vec![100, 99, 98, 97, 96],
        "top-5 by score -1 must be 100..96, got {:?}",
        scores
    );

    let res_skip = e
        .find_with_opts("t", "c", None, Some(5), Some(5), Some(&sort), None, None)
        .unwrap();
    let scores_skip: Vec<i64> = res_skip
        .iter()
        .map(|d| d.get("score").unwrap().as_i32().unwrap() as i64)
        .collect();
    assert_eq!(
        scores_skip,
        vec![95, 94, 93, 92, 91],
        "top-5 after skip(5) by score -1 must be 95..91, got {:?}",
        scores_skip
    );
}

// ObjectId comparison and sort order.
#[test]
fn objectid_compare_and_sort() {
    use std::cmp::Ordering;
    let a = Bson::ObjectId(bson::oid::ObjectId::from_bytes([
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1,
    ]));
    let b = Bson::ObjectId(bson::oid::ObjectId::from_bytes([
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2,
    ]));
    assert_eq!(cmp_values(&a, &b), Some(Ordering::Less));
    assert_eq!(cmp_values(&b, &a), Some(Ordering::Greater));

    let mut d = Document::new();
    d.insert("_id", b.clone());
    let f = doc! {"_id": Bson::Document(doc! {"$gt": a.clone()})};
    assert!(matches(&d, &f), "$gt ObjectId must match larger ObjectId");

    // sort by _id ascending must be ordered
    let e = Engine::new();
    let oid_high = Bson::ObjectId(bson::oid::ObjectId::from_bytes([
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3,
    ]));
    let oid_low = a.clone();
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! {"_id": oid_high.clone()},
            doc! {"_id": oid_low.clone()},
        ],
    )
    .unwrap();
    let res = e
        .find_with_opts(
            "t",
            "c",
            None,
            None,
            None,
            Some(&doc! {"_id": 1}),
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        res[0].get("_id"),
        Some(&oid_low),
        "sort by _id must place small oid first"
    );
}

// Scalar-vs-array matching: a scalar matches an array holding it.
#[test]
fn array_scalar_match() {
    let mut d = Document::new();
    d.insert(
        "tags",
        Bson::Array(vec![Bson::String("rust".into()), Bson::String("db".into())]),
    );
    let f = doc! {"tags": "rust"};
    assert!(
        matches(&d, &f),
        "{{tags:'rust'}} must match tags=['rust','db']"
    );

    // $in through arrays too
    let f2 =
        doc! {"tags": Bson::Document(doc! {"$in": Bson::Array(vec![Bson::String("db".into())])})};
    assert!(matches(&d, &f2));
}

// An update that changes an indexed field moves the index entry.
#[test]
fn index_update_moves_entry() {
    let e = Engine::new();
    e.create_index("t", "c", &doc! {"status": 1}).unwrap();
    e.insert_documents("t", "c", vec![doc! {"_id": 1, "status": "pending"}])
        .unwrap();
    // update status -> done (find path goes through CollectionState::insert replace)
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$set": doc! {"status": "done"}},
            false,
            false,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 1));
    let pending = e
        .find_documents("t", "c", Some(&filter1("status", "pending")), None, None)
        .unwrap();
    let done = e
        .find_documents("t", "c", Some(&filter1("status", "done")), None, None)
        .unwrap();
    assert_eq!(
        pending.len(),
        0,
        "old index value must not linger after update"
    );
    assert_eq!(
        done.len(),
        1,
        "new index value must be findable after update"
    );
}

// Query operators that used to be silently ignored or fail-closed.
#[test]
fn nor_all_and_size_match() {
    let e = Engine::new();
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! {"_id": 1, "kind": "a", "tags": ["x", "y"]},
            doc! {"_id": 2, "kind": "b", "tags": ["y"]},
            doc! {"_id": 3, "kind": "c", "tags": []},
        ],
    )
    .unwrap();
    let nor = e
        .find_documents(
            "t",
            "c",
            Some(&doc! {"$nor": [{"kind": "a"}, {"kind": "b"}]}),
            None,
            None,
        )
        .unwrap();
    assert_eq!(nor.len(), 1);
    assert_eq!(nor[0].get_i32("_id").unwrap(), 3);

    let all = e
        .find_documents(
            "t",
            "c",
            Some(&doc! {"tags": doc! {"$all": ["x", "y"]}}),
            None,
            None,
        )
        .unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].get_i32("_id").unwrap(), 1);

    let size = e
        .find_documents(
            "t",
            "c",
            Some(&doc! {"tags": doc! {"$size": 1}}),
            None,
            None,
        )
        .unwrap();
    assert_eq!(size.len(), 1);
    assert_eq!(size[0].get_i32("_id").unwrap(), 2);
}

#[test]
fn regex_elem_match_type_and_field_not() {
    let e = Engine::new();
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! {"_id": 1, "name": "Alpha", "nums": [1, 5, 9], "nested": [{"k": 1}, {"k": 7}]},
            doc! {"_id": 2, "name": "beta", "nums": [2, 4], "nested": [{"k": 2}]},
            doc! {"_id": 3, "name": "gamma", "nums": [], "nested": []},
        ],
    )
    .unwrap();

    let ids = |f: Document| -> Vec<i32> {
        let mut v: Vec<i32> = e
            .find_documents("t", "c", Some(&f), None, None)
            .unwrap()
            .iter()
            .map(|d| d.get_i32("_id").unwrap())
            .collect();
        v.sort_unstable();
        v
    };

    assert_eq!(
        ids(doc! {"name": doc! {"$regex": "^al", "$options": "i"}}),
        vec![1],
        "$regex + $options i must be case-insensitive"
    );
    assert_eq!(
        ids(doc! {"name": doc! {"$regex": "^al"}}),
        Vec::<i32>::new(),
        "case-sensitive"
    );
    assert_eq!(
        ids(doc! {"nums": doc! {"$elemMatch": doc! {"$gt": 8}}}),
        vec![1],
        "$elemMatch with operators on a scalar array"
    );
    assert_eq!(
        ids(doc! {"nested": doc! {"$elemMatch": doc! {"k": 7}}}),
        vec![1],
        "$elemMatch with a document predicate"
    );
    assert_eq!(
        ids(doc! {"nums": doc! {"$type": "array"}}),
        vec![1, 2, 3],
        "$type array"
    );
    assert_eq!(ids(doc! {"name": doc! {"$type": "string"}}), vec![1, 2, 3]);
    assert_eq!(
        ids(doc! {"name": doc! {"$not": doc! {"$regex": "^a", "$options": "i"}}}),
        vec![2, 3],
        "field-level $not must invert a predicate"
    );
    assert_eq!(
        ids(doc! {"missing": doc! {"$not": doc! {"$exists": true}}}),
        vec![1, 2, 3],
        "$not $exists must match missing fields"
    );
    // MongoDB rejects unknown flags with a query error (the old behavior
    // silently matched nothing, hiding bad queries).
    assert!(
        e.find_documents(
            "t",
            "c",
            Some(&doc! {"name": doc! {"$regex": "^a", "$options": "q"}}),
            None,
            None
        )
        .is_err(),
        "unknown $options must fail the query loudly"
    );
}

#[test]
fn unsupported_operators_are_rejected() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! {"_id": 1, "v": 1}])
        .unwrap();
    let bad_filter = doc! {"v": doc! {"$bogus": 1}};
    assert!(matches!(
        e.find_documents("t", "c", Some(&bad_filter), None, None),
        Err(kryptondb_core::EngineError::InvalidQuery(_))
    ));
    assert!(matches!(
        e.count_matching_in("t", "c", Some(&bad_filter), None, None, None),
        Err(kryptondb_core::EngineError::InvalidQuery(_))
    ));
    let bad_update = doc! {"$bogus": doc! {"v": 2}};
    // An unknown modifier is refused while the update is PARSED, with
    // mongod's own code 9 and its own words.
    match e.update_documents("t", "c", &doc! {"_id": 1}, &bad_update, false, false) {
        Err(kryptondb_core::EngineError::UpdateRejected { code, message }) => {
            assert_eq!(code, 9);
            assert_eq!(
                message,
                "Unknown modifier: $bogus. Expected a valid update modifier or pipeline-style update specified as an array"
            );
        }
        other => panic!("expected an unknown-modifier refusal, got {:?}", other),
    }
    // A large `$in` is an ordinary query: the list cap was a kryptondb-only
    // limit, and the only bound is the 16 MiB BSON query document.
    let many_in = doc! {"v": doc! {"$in": (0..1001).map(Bson::from).collect::<Vec<_>>()}};
    assert_eq!(
        e.find_documents("t", "c", Some(&many_in), None, None)
            .unwrap()
            .len(),
        1,
        "an $in over a thousand values answers, it does not refuse"
    );
}

#[test]
fn upsert_applies_set_on_insert_once() {
    let e = Engine::new();
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"name": "a"},
            &doc! {"$set": doc! {"v": 1}, "$setOnInsert": doc! {"created": true}},
            false,
            true,
        )
        .unwrap();
    assert_eq!((matched, modified), (0, 1));
    let doc = e
        .find_documents("t", "c", Some(&doc! {"name": "a"}), None, None)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(doc.get_i32("v").unwrap(), 1);
    assert!(doc.get_bool("created").unwrap());

    // A second upsert matches: $setOnInsert must not reset `created`.
    e.update_documents(
        "t",
        "c",
        &doc! {"name": "a"},
        &doc! {"$set": doc! {"v": 2}, "$setOnInsert": doc! {"created": false}},
        false,
        true,
    )
    .unwrap();
    let after = e
        .find_documents("t", "c", Some(&doc! {"name": "a"}), None, None)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(after.get_i32("v").unwrap(), 2);
    assert!(after.get_bool("created").unwrap());
}

#[test]
fn extended_update_operators() {
    let e = Engine::new();
    e.insert_documents(
        "t",
        "c",
        vec![doc! {"_id": 1, "n": 5, "old": "v", "arr": [1, 2, 3, 4]}],
    )
    .unwrap();
    e.update_documents(
        "t",
        "c",
        &doc! {"_id": 1},
        &doc! {
            "$mul": doc! {"n": 3},
            "$rename": doc! {"old": "renamed"},
            "$pop": doc! {"arr": 1},
        },
        false,
        false,
    )
    .unwrap();
    let d = e
        .find_documents("t", "c", None, None, None)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(d.get_i32("n").unwrap(), 15);
    assert!(d.get("old").is_none());
    assert_eq!(d.get_str("renamed").unwrap(), "v");
    assert_eq!(d.get_array("arr").unwrap().len(), 3);

    e.update_documents(
        "t",
        "c",
        &doc! {"_id": 1},
        &doc! {"$pullAll": doc! {"arr": [1, 4]}, "$currentDate": doc! {"seen": true}},
        false,
        false,
    )
    .unwrap();
    let d = e
        .find_documents("t", "c", None, None, None)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(
        d.get_array("arr").unwrap(),
        &vec![Bson::Int32(2), Bson::Int32(3)]
    );
    assert!(matches!(d.get("seen"), Some(Bson::DateTime(_))));
}

/// A query must return the same documents whether or not an index exists.
#[test]
fn indexed_and_scan_results_match() {
    let e = Engine::new();
    e.create_index("t", "c", &doc! {"tags": 1}).unwrap();
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! {"_id": 1, "tags": ["a", "b"]},
            doc! {"_id": 2, "tags": "a"},
            doc! {"_id": 3, "tags": ["b"]},
            doc! {"_id": 4, "tags": []},
            doc! {"_id": 5},
        ],
    )
    .unwrap();
    let filters = vec![
        doc! {"tags": "a"},
        doc! {"tags": "b"},
        doc! {"tags": ["a", "b"]},
        doc! {"tags": doc! {"$in": ["a", "b"]}},
        doc! {"tags": doc! {"$ne": "a"}},
        doc! {"tags": doc! {"$exists": false}},
        doc! {"tags": doc! {"$size": 0}},
    ];
    for f in filters {
        let indexed: Vec<i32> = {
            let mut ids: Vec<i32> = e
                .find_documents("t", "c", Some(&f), None, None)
                .unwrap()
                .iter()
                .map(|d| d.get_i32("_id").unwrap())
                .collect();
            ids.sort_unstable();
            ids
        };
        // Drop + recreate without the index to force a collection scan.
        let e2 = Engine::new();
        e2.insert_documents(
            "t",
            "c",
            vec![
                doc! {"_id": 1, "tags": ["a", "b"]},
                doc! {"_id": 2, "tags": "a"},
                doc! {"_id": 3, "tags": ["b"]},
                doc! {"_id": 4, "tags": []},
                doc! {"_id": 5},
            ],
        )
        .unwrap();
        let mut scanned: Vec<i32> = e2
            .find_documents("t", "c", Some(&f), None, None)
            .unwrap()
            .iter()
            .map(|d| d.get_i32("_id").unwrap())
            .collect();
        scanned.sort_unstable();
        assert_eq!(indexed, scanned, "index/scan mismatch for filter {:?}", f);
    }
}

#[test]
fn memory_limit_covers_updates() {
    let e = Engine::with_limits(2_000, 0);
    e.insert_documents("t", "c", vec![doc! {"_id": 1, "v": "small"}])
        .unwrap();
    let big = "x".repeat(8_000);
    let err = e.update_documents(
        "t",
        "c",
        &doc! {"_id": 1},
        &doc! {"$set": doc! {"v": big}},
        false,
        false,
    );
    assert!(
        matches!(err, Err(kryptondb_core::EngineError::OutOfMemory(_))),
        "update that exceeds the DB cap must fail, got {:?}",
        err
    );
    // The failed update must not have been applied.
    let d = e
        .find_documents("t", "c", None, None, None)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(d.get_str("v").unwrap(), "small");
}

// drop_collection removes the collection and its rows.
#[test]
fn drop_collection_removes_data() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! {"_id": 1}, doc! {"_id": 2}])
        .unwrap();
    assert!(
        e.drop_collection("t", "c").unwrap(),
        "first drop must return true"
    );
    assert!(
        !e.drop_collection("t", "c").unwrap(),
        "second drop must return false"
    );
    let n = e.count_documents("t", "c").unwrap_or(0);
    assert_eq!(n, 0, "collection must be gone after drop");
    e.insert_documents("t", "c", vec![doc! {"_id": 3}]).unwrap();
    assert_eq!(
        e.count_documents("t", "c").unwrap(),
        1,
        "re-create after drop must work"
    );
}

#[test]
fn immutable_id_is_refused_per_document() {
    let e = Engine::new();
    e.insert_documents(
        "t",
        "c",
        vec![doc! {"_id": 1, "v": 1, "old": "x", "arr": [1, 2], "nested": {"_id": 1}}],
    )
    .unwrap();

    // mongod lets a write touch the `_id` only when it leaves the stored
    // value as it was (probed 9.0.9). The refusal is per
    // document, and its code and message are mongod's.
    let refusals: Vec<(Document, i32, &str)> = vec![
        (
            doc! {"$set": {"_id": 2}},
            66,
            "Performing an update on the path '_id' would modify the immutable field '_id'",
        ),
        (
            doc! {"$set": {"_id.x": 2}},
            28,
            "Cannot create field 'x' in element {_id: 1}",
        ),
        (
            doc! {"$unset": {"_id": ""}},
            66,
            "Performing an update on the path '_id' would modify the immutable field '_id'",
        ),
        (
            doc! {"$rename": {"_id": "moved"}},
            66,
            "Performing an update on the path '_id' would modify the immutable field '_id'",
        ),
        (
            doc! {"$rename": {"old": "_id"}},
            66,
            "Performing an update on the path '_id' would modify the immutable field '_id'",
        ),
        (
            doc! {"$rename": {"old": "_id.x"}},
            28,
            "Cannot create field 'x' in element {_id: 1}",
        ),
        (
            doc! {"$inc": {"_id": 1}},
            66,
            "Performing an update on the path '_id' would modify the immutable field '_id'",
        ),
        (
            doc! {"$mul": {"_id": 2}},
            66,
            "Performing an update on the path '_id' would modify the immutable field '_id'",
        ),
        (
            doc! {"$min": {"_id": 0}},
            66,
            "Performing an update on the path '_id' would modify the immutable field '_id'",
        ),
        (
            doc! {"$max": {"_id": 2}},
            66,
            "Performing an update on the path '_id' would modify the immutable field '_id'",
        ),
        (
            doc! {"$currentDate": {"_id": true}},
            66,
            "Performing an update on the path '_id' would modify the immutable field '_id'",
        ),
    ];

    for (update, code, message) in refusals {
        let result = e.update_documents("t", "c", &doc! {"_id": 1}, &update, false, false);
        match result {
            Err(kryptondb_core::EngineError::IdRefused {
                code: got,
                message: got_message,
            }) => {
                assert_eq!(got, code, "update {:?}", update);
                assert_eq!(got_message, message, "update {:?}", update);
            }
            other => panic!(
                "update must be refused as immutable: {:?} -> {:?}",
                update, other
            ),
        }
    }

    // The writes that leave the `_id` as it was are accepted, and they
    // change nothing (probed 9.0.9: n 1, nModified 0).
    for update in [
        doc! {"$set": {"_id": 1}},
        doc! {"$unset": {"_id.x": ""}},
        doc! {"$bit": {"_id": {"and": 1}}},
    ] {
        let (matched, modified) = e
            .update_documents("t", "c", &doc! {"_id": 1}, &update, false, false)
            .unwrap();
        assert_eq!((matched, modified), (1, 0), "update {:?}", update);
    }

    // No rejected update may have changed the primary key or the document.
    let docs = e
        .find_documents("t", "c", Some(&doc! {"_id": 1}), None, None)
        .unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].get_i32("_id").unwrap(), 1);
    assert_eq!(docs[0].get_i32("v").unwrap(), 1);
    assert_eq!(docs[0].get_str("old").unwrap(), "x");
    assert_eq!(docs[0].get_array("arr").unwrap().len(), 2);

    // Only the top-level `_id` is immutable. A field literally named `_id`
    // inside an embedded document is an ordinary field; blocking it in the
    // operator implementation would silently report the update as applied.
    let (_, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$set": {"nested._id": 9}},
            false,
            false,
        )
        .unwrap();
    assert_eq!(modified, 1);
    let docs = e
        .find_documents("t", "c", Some(&doc! {"_id": 1}), None, None)
        .unwrap();
    assert_eq!(
        docs[0]
            .get_document("nested")
            .unwrap()
            .get_i32("_id")
            .unwrap(),
        9
    );
}

#[test]
fn set_on_insert_may_choose_the_upsert_id_but_not_another_one() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! {"_id": 1, "v": 1}])
        .unwrap();

    // Matched document: non-_id $setOnInsert fields are inert on update, so
    // the write changes nothing and counts no modification (probed 9.0.9
    // and 9.0.9: n 1, nModified 0).
    let (matched, modified) = e
        .update_documents(
            "t",
            "c",
            &doc! {"_id": 1},
            &doc! {"$setOnInsert": {"created": true}},
            false,
            true,
        )
        .unwrap();
    assert_eq!((matched, modified), (1, 0));
    let existing = e
        .find_documents("t", "c", Some(&doc! {"_id": 1}), None, None)
        .unwrap();
    assert_eq!(existing.len(), 1);
    assert_eq!(existing[0].get_i32("_id").unwrap(), 1);
    assert!(existing[0].get("created").is_none());

    // A `$setOnInsert` may choose the `_id` of an upsert when the filter
    // names none (probed 9.0.9: the upsert stores `_id` 7).
    let (matched, modified, upserted) = e
        .update_documents_reporting_upsert(
            "t",
            "c",
            &doc! {"k": "new"},
            &doc! {"$setOnInsert": {"_id": 7, "created": true}},
            false,
            true,
            &Document::new(),
            None,
        )
        .unwrap();
    assert_eq!((matched, modified), (0, 0));
    assert_eq!(upserted, Some(Bson::Int32(7)));

    // A `$setOnInsert` that names another `_id` than the filter's is
    // refused (probed 9.0.9: code 66).
    let rejected = e.update_documents(
        "t",
        "c",
        &doc! {"_id": 99},
        &doc! {"$setOnInsert": {"_id": 2}},
        false,
        true,
    );
    assert!(matches!(
        rejected,
        Err(kryptondb_core::EngineError::IdRefused { code: 66, .. })
    ));

    let (matched, modified, upserted) = e
        .update_documents_reporting_upsert(
            "t",
            "c",
            &doc! {"_id": 42},
            &doc! {"$setOnInsert": {"created": true}},
            false,
            true,
            &Document::new(),
            None,
        )
        .unwrap();
    assert_eq!((matched, modified), (0, 0));
    assert_eq!(upserted, Some(Bson::Int32(42)));
    let created = e
        .find_documents("t", "c", Some(&doc! {"_id": 42}), None, None)
        .unwrap();
    assert_eq!(created.len(), 1);
    assert!(created[0].get_bool("created").unwrap());
}

/// mongod walks an index backward for a descending sort, which reverses an
/// equal-key leaf's records: indexed ties come back rid-DESCENDING while the
/// unindexed sort ties rid-ascending (probed 9.0.9, the full sort and the
/// capped top-N both follow the index order).
#[test]
fn indexed_descending_ties_reverse_record_order() {
    let docs: Vec<Document> = (1..=9).map(|id| doc! {"_id": id, "a": id % 3}).collect();
    let expected_asc = vec![3, 6, 9, 1, 4, 7, 2, 5, 8];
    let expected_desc = vec![8, 5, 2, 7, 4, 1, 9, 6, 3];
    // Indexed collection: the ordered walk serves the sort in both
    // directions (and its capped form too).
    let e = Engine::new();
    e.create_index("t", "c", &doc! {"a": 1}).unwrap();
    e.insert_documents("t", "c", docs.clone()).unwrap();
    let ids = |limit: Option<i64>, sort: Document| -> Vec<i32> {
        e.find_with_opts("t", "c", None, limit, None, Some(&sort), None, None)
            .unwrap()
            .iter()
            .map(|d| d.get_i32("_id").unwrap())
            .collect()
    };
    assert_eq!(ids(None, doc! {"a": 1}), expected_asc);
    assert_eq!(ids(None, doc! {"a": -1}), expected_desc);
    assert_eq!(ids(Some(5), doc! {"a": 1}), vec![3, 6, 9, 1, 4]);
    assert_eq!(ids(Some(5), doc! {"a": -1}), vec![8, 5, 2, 7, 4]);
    // The unindexed sort ties rid-ascending in BOTH directions (mongod's
    // SORT stage), which kryptondb's stable sort already does.
    let e2 = Engine::new();
    e2.insert_documents("t", "c2", docs).unwrap();
    let ids2 = |sort: Document| -> Vec<i32> {
        e2.find_with_opts("t", "c2", None, None, None, Some(&sort), None, None)
            .unwrap()
            .iter()
            .map(|d| d.get_i32("_id").unwrap())
            .collect()
    };
    assert_eq!(ids2(doc! {"a": 1}), expected_asc);
    assert_eq!(ids2(doc! {"a": -1}), vec![2, 5, 8, 1, 4, 7, 3, 6, 9]);
}

/// mongod's key-set parity (probed 9.0.9): a non-sparse index keys an empty
/// array as UNDEFINED (distinct: undefined first, below null's key), keeps
/// {a: []} in a SPARSE index too (the field exists), and the two orders
/// mongod keeps apart are reproduced:
///
/// - the INDEX order (undefined and null are DISTINCT keys, the empty array
///   shares undefined's key): `sort {a: 1}` gives
///   [11, 1, 2, 3, 4, 10, 5, 8, 12, 9, 6, 7] and `sort {a: -1}` reverses it
///   (the backward scan reverses an equal-key leaf, so the null key comes
///   before the reversed undefined leaf: 3, 2, 1);
/// - the VALUE order (the empty array TIES with an explicit `undefined`, and
///   that pair sorts strictly BELOW the null group): `sort {a: -1}` gives
///   [..., 4, 3, 1, 2, 11] — the null key first, then the undefined group in
///   INSERTION order (1, 2), because a tie keeps the insertion order in both
///   directions.
///
/// Both vectors were re-probed against mongod 9.0.9 with a raw OP_MSG client
/// on 2026-12-04 (`scripts/perf-campaign/probe_sort_edge_order.py`); the value
/// order used
/// to put `undefined` where mongod puts `null`, because the sort encoded
/// `undefined` as null.
#[test]
fn index_key_set_parity_undefined_null_empty_array() {
    let docs: Vec<Document> = vec![
        doc! { "_id": 1, "a": [] },
        doc! { "_id": 2, "a": Bson::Undefined },
        doc! { "_id": 3, "a": Bson::Null },
        doc! { "_id": 4, "a": -5 },
        doc! { "_id": 5, "a": "x" },
        doc! { "_id": 6, "a": true },
        doc! { "_id": 7, "a": Bson::DateTime(bson::DateTime::from_millis(1000)) },
        doc! { "_id": 8, "a": doc! { "b": 1 } },
        doc! { "_id": 9, "a": Bson::ObjectId(bson::oid::ObjectId::from_bytes([1u8; 12])) },
        doc! { "_id": 10, "a": 2.5 },
        doc! { "_id": 11, "a": Bson::MinKey },
        doc! { "_id": 12, "a": vec![vec![1i32]] },
    ];
    let asc = vec![11, 1, 2, 3, 4, 10, 5, 8, 12, 9, 6, 7];
    let desc = vec![7, 6, 9, 12, 8, 5, 10, 4, 3, 2, 1, 11];
    let e = Engine::new();
    e.create_index("u", "ci", &doc! { "a": 1 }).unwrap();
    e.insert_documents("u", "ci", docs.clone()).unwrap();
    let ids = |coll: &str, sort: Document| -> Vec<i32> {
        e.find_with_opts("u", coll, None, None, None, Some(&sort), None, None)
            .unwrap()
            .iter()
            .map(|d| d.get_i32("_id").unwrap())
            .collect()
    };
    assert_eq!(ids("ci", doc! { "a": 1 }), asc, "indexed sort asc");
    assert_eq!(ids("ci", doc! { "a": -1 }), desc, "indexed sort desc");
    // The same corpus without an index sorts by VALUE order: the empty array
    // TIES with the explicit `undefined` (the tie keeps the scan order) and
    // that pair sorts strictly BELOW the null group, so descending puts the
    // null key first and the undefined group last.
    let e2 = Engine::new();
    e2.insert_documents("u", "c2", docs.clone()).unwrap();
    let unindexed = |sort: Document| -> Vec<i32> {
        e2.find_with_opts("u", "c2", None, None, None, Some(&sort), None, None)
            .unwrap()
            .iter()
            .map(|d| d.get_i32("_id").unwrap())
            .collect()
    };
    assert_eq!(
        unindexed(doc! { "a": 1 }),
        vec![11, 1, 2, 3, 4, 10, 5, 8, 12, 9, 6, 7],
        "unindexed sort asc"
    );
    assert_eq!(
        unindexed(doc! { "a": -1 }),
        vec![7, 6, 9, 12, 8, 5, 10, 4, 3, 1, 2, 11],
        "unindexed sort desc"
    );
    // The index probes BOTH nullish keys, and the matcher re-checks the
    // candidates: `{a: null}` keeps the explicit null and drops the explicit
    // undefined, which is mongod's answer. The empty array stays out of both.
    let eq = |f: Document| -> Vec<i32> {
        let mut v: Vec<i32> = e
            .find_documents("u", "ci", Some(&f), None, None)
            .unwrap()
            .iter()
            .map(|d| d.get_i32("_id").unwrap())
            .collect();
        v.sort_unstable();
        v
    };
    // `{a: null}` matches the explicit null and NOT the explicit undefined.
    // Probed 9.0.9 with a raw OP_MSG client — mongosh serialises JavaScript
    // `undefined` as BSON null, so no shell probe reaches this. It used to
    // answer `[2, 3]` because core BSON equality treated the two as equal.
    assert_eq!(eq(doc! { "a": Bson::Null }), vec![3]);
    // An `undefined` OPERAND is refused by mongod before it compares anything
    // (same raw probe): code 2 BadValue, "cannot compare to undefined".
    assert!(
        e.find_documents("u", "ci", Some(&doc! { "a": Bson::Undefined }), None, None)
            .is_err(),
        "a bare undefined operand must be refused"
    );
    // The empty array and the array holding one both carry the undefined
    // key, so the index serves them to the matcher.
    assert_eq!(eq(doc! { "a": Bson::Array(vec![]) }), vec![1]);
    // Indexed distinct (probed 9.0.9): one value per distinct index key, in
    // value order, MinKey first, then the undefined key (the empty array
    // and the explicit undefined share it), then null, then the numbers
    // (-5, the leaf of the nested array, 2.5), the string, the object, the
    // oid, the bool and the date.
    let dv = e.distinct("u", "ci", "a", None, None).unwrap();
    let kinds: Vec<&str> = dv
        .iter()
        .map(|v| match v {
            Bson::Undefined => "undefined",
            Bson::Null => "null",
            Bson::MinKey => "minkey",
            Bson::Int32(_) | Bson::Double(_) => "number",
            Bson::String(_) => "string",
            Bson::Document(_) => "object",
            Bson::Boolean(_) => "bool",
            Bson::DateTime(_) => "date",
            Bson::ObjectId(_) => "oid",
            _ => "other",
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            "minkey",
            "undefined",
            "null",
            "number",
            "number",
            "number",
            "string",
            "object",
            "oid",
            "bool",
            "date"
        ],
        "indexed distinct order {dv:?}"
    );
    // Unindexed distinct (probed 9.0.9 with a raw OP_MSG client — mongosh
    // serialises JavaScript `undefined` as BSON null, so no shell probe
    // reaches this): a collection scan, but `undefined` and `null` stay APART,
    // exactly like the indexed lane. This used to fold undefined into null.
    let dv2 = e2.distinct("u", "c2", "a", None, None).unwrap();
    assert!(
        dv2.iter().any(|v| matches!(v, Bson::Undefined)),
        "unindexed distinct keeps undefined {dv2:?}"
    );
    assert!(
        dv2.iter().any(|v| matches!(v, Bson::Null)),
        "unindexed distinct keeps null {dv2:?}"
    );
    assert!(
        !dv2.iter()
            .any(|v| matches!(v, Bson::Array(x) if x.is_empty())),
        "unindexed distinct drops the empty array"
    );
    assert!(
        dv2.iter()
            .any(|v| matches!(v, Bson::Array(x) if x.len() == 1)),
        "unindexed distinct yields the array's element {dv2:?}"
    );
    // Sparse index still holds {a: []} (the field exists) but excludes the
    // missing field.
    let s = Engine::new();
    s.create_index_with_raw_spec(
        "u",
        "sp",
        &doc! { "a": 1 },
        None,
        None,
        None,
        false,
        true, // sparse
        None,
        None,
        None,
        None,
    )
    .unwrap();
    s.insert_documents(
        "u",
        "sp",
        vec![
            doc! { "_id": 1, "a": Bson::Array(vec![]) },
            doc! { "_id": 2 },
        ],
    )
    .unwrap();
    let hit = s
        .find_documents(
            "u",
            "sp",
            Some(&doc! { "a": Bson::Array(vec![]) }),
            None,
            None,
        )
        .unwrap();
    assert_eq!(hit.len(), 1, "sparse index keeps the empty array");
}
