//! Index power features: unique enforcement (mongod's E11000 shape), sparse,
//! partialFilterExpression, wildcard `$**` indexes, and the dropIndexes
//! command. Every expectation is computed independently of the engine,
//! the scan results with and without each index must be identical.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_with(engine: Arc<Engine>) -> Router {
    Router::new(engine)
}

fn batch(resp: &Document) -> Vec<Document> {
    resp.get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document().cloned())
        .collect()
}

/// The per-document write error at `index`, as mongod reports it.
fn write_error(reply: &Document, index: usize) -> Document {
    reply
        .get_array("writeErrors")
        .unwrap_or_else(|_| panic!("no writeErrors in {reply:?}"))
        .iter()
        .filter_map(|v| v.as_document())
        .find(|d| d.get_i32("index").ok() == Some(index as i32))
        .unwrap_or_else(|| panic!("no writeError at index {index} in {reply:?}"))
        .clone()
}

fn insert(router: &Router, coll: &str, docs: Vec<Document>) -> Document {
    router
        .handle(op(doc! {
            "insert": coll, "documents": docs, "$db": "t",
        }))
        .body
}

fn find_all(router: &Router, coll: &str, filter: Document, sort: Document) -> Vec<i64> {
    let resp = router.handle(op(doc! {
        "find": coll, "filter": filter, "sort": sort,
        "batchSize": 10_000, "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    batch(&resp.body)
        .iter()
        .filter_map(|d| d.get_i32("_id").ok().map(|v| v as i64))
        .collect()
}

/// unique: duplicate _id-free keys fail with mongod's E11000 shape; updates
/// that would create a duplicate fail; distinct values are fine.
#[test]
fn unique_enforcement() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    let resp = router.handle(op(doc! {
        "createIndexes": "users",
        "indexes": [{ "key": { "email": 1_i32 }, "name": "email_1", "unique": true }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );

    // First insert passes.
    let reply = insert(
        &router,
        "users",
        vec![doc! { "_id": 1_i32, "email": "a@x.io" }],
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);

    // Duplicate fails with the E11000 collection/index/dup-key shape. A write
    // command itself succeeds (ok:1); the failure is a per-document
    // writeError, exactly like mongod.
    let reply = insert(
        &router,
        "users",
        vec![doc! { "_id": 2_i32, "email": "a@x.io" }],
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert_eq!(reply.get("n"), Some(&Bson::Int32(0)), "{:?}", reply);
    let err = write_error(&reply, 0);
    assert_eq!(err.get("code"), Some(&Bson::Int32(11000)));
    // mongod's writeErrors never carry a codeName; the dup error instead
    // carries the index's key pattern and the offending values (probed
    // 9.0.9).
    assert!(err.get("codeName").is_none(), "{:?}", err);
    assert_eq!(
        err.get_document("keyPattern").ok(),
        Some(&doc! { "email": 1_i32 })
    );
    assert_eq!(
        err.get_document("keyValue").ok(),
        Some(&doc! { "email": "a@x.io" })
    );
    let msg = err.get_str("errmsg").unwrap_or_default();
    assert!(msg.starts_with("E11000 duplicate key error"), "{msg}");
    assert!(msg.contains("collection: t.users"), "{msg}");
    assert!(msg.contains("index: email_1"), "{msg}");
    assert!(msg.contains("dup key: { email: \"a@x.io\" }"), "{msg}");

    // A different value passes and the row count confirms no partial write.
    let reply = insert(
        &router,
        "users",
        vec![doc! { "_id": 3_i32, "email": "b@x.io" }],
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    let resp = router.handle(op(doc! { "count": "users", "$db": "t" }));
    assert_eq!(resp.body.get("n"), Some(&Bson::Int32(2)), "{:?}", resp.body);

    // Update onto an existing address fails and leaves the doc untouched.
    let reply = router
        .handle(op(doc! {
            "update": "users",
            "updates": [{ "q": { "_id": 3_i32 }, "u": { "$set": { "email": "a@x.io" } } }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    assert_eq!(
        write_error(&reply, 0).get("code"),
        Some(&Bson::Int32(11000))
    );
    let resp = router.handle(op(
        doc! { "find": "users", "filter": { "_id": 3_i32 }, "$db": "t" },
    ));
    assert_eq!(
        batch(&resp.body)[0].get_str("email").unwrap_or_default(),
        "b@x.io",
        "failed update must not mutate"
    );

    // findAndModify upsert onto an existing unique value fails.
    let reply = router
        .handle(op(doc! {
            "findAndModify": "users",
            "query": { "email": "a@x.io" },
            "update": { "$set": { "hit": true } },
            "upsert": true,
            "$db": "t",
        }))
        .body;
    // This matches the existing doc (not an upsert), legal.
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);

    // Cross-type uniqueness: 5 and 5.0 are the same key (unified encoding).
    let resp = router.handle(op(doc! {
        "createIndexes": "nums",
        "indexes": [{ "key": { "v": 1_i32 }, "name": "v_1", "unique": true }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let reply = insert(
        &router,
        "nums",
        vec![
            doc! { "_id": 1_i32, "v": 5_i32 },
            doc! { "_id": 2_i32, "v": 5.0 },
        ],
    );
    // MongoDB compares numeric types by value, so 5 and 5.0 are the SAME
    // unique key.
    assert_eq!(reply.get("n"), Some(&Bson::Int32(1)), "{:?}", reply);
    let err = write_error(&reply, 1);
    assert_eq!(
        err.get("code"),
        Some(&Bson::Int32(11000)),
        "5 == 5.0 under unique"
    );
    let msg = err.get_str("errmsg").unwrap_or_default();
    assert!(msg.contains("dup key: { v: 5"), "{msg}");
}

/// unique + sparse: documents missing the key are outside the index and its
/// uniqueness.
#[test]
fn unique_sparse() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    let resp = router.handle(op(doc! {
        "createIndexes": "s",
        "indexes": [{
            "key": { "handle": 1_i32 }, "name": "handle_1",
            "unique": true, "sparse": true,
        }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));

    // Many docs without the key: all fine (unique would reject the second).
    let reply = insert(
        &router,
        "s",
        vec![
            doc! { "_id": 1_i32, "note": "no handle" },
            doc! { "_id": 2_i32, "note": "also none" },
        ],
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    // One doc with the key; a second with the same key still fails.
    let reply = insert(&router, "s", vec![doc! { "_id": 3_i32, "handle": "x" }]);
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)));
    let reply = insert(&router, "s", vec![doc! { "_id": 4_i32, "handle": "x" }]);
    assert_eq!(
        write_error(&reply, 0).get("code"),
        Some(&Bson::Int32(11000))
    );

    // Sparse find correctness: queries on the field still return the right
    // rows (missing-field docs are excluded from the index, so the planner
    // must not use it for predicates that can match missing docs).
    let got = find_all(&router, "s", doc! { "handle": "x" }, doc! { "_id": 1_i32 });
    assert_eq!(got, vec![3]);
    let got = find_all(
        &router,
        "s",
        doc! { "handle": { "$exists": false } },
        doc! { "_id": 1_i32 },
    );
    assert_eq!(got, vec![1, 2], "$exists:false must see the unindexed docs");
}

/// partialFilterExpression: only matching documents are indexed; uniqueness
/// applies within the partial subset; queries that don't imply the partial
/// filter must still see everything (planner gate).
#[test]
fn partial_filter_expression() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    let resp = router.handle(op(doc! {
        "createIndexes": "tasks",
        "indexes": [{
            "key": { "slug": 1_i32 }, "name": "slug_1",
            "unique": true,
            "partialFilterExpression": { "active": true },
        }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));

    // Same slug allowed while inactive.
    let reply = insert(
        &router,
        "tasks",
        vec![
            doc! { "_id": 1_i32, "slug": "launch", "active": false },
            doc! { "_id": 2_i32, "slug": "launch", "active": false },
        ],
    );
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{:?}", reply);
    // Duplicate among active docs fails.
    let reply = insert(
        &router,
        "tasks",
        vec![
            doc! { "_id": 3_i32, "slug": "launch", "active": true },
            doc! { "_id": 4_i32, "slug": "launch", "active": true },
        ],
    );
    // The first document is written; the second is a duplicate. mongod's
    // ordered batch stops there.
    assert_eq!(reply.get("n"), Some(&Bson::Int32(1)), "{:?}", reply);
    assert_eq!(
        write_error(&reply, 1).get("code"),
        Some(&Bson::Int32(11000))
    );
    let resp = router.handle(op(doc! { "count": "tasks", "$db": "t" }));
    assert_eq!(resp.body.get("n"), Some(&Bson::Int32(3)), "{:?}", resp.body);

    // Query correctness: a query that does NOT imply the partial filter
    // cannot use the partial index, the inactive documents are not in it,
    // so they must still be found by a scan.
    let got = find_all(
        &router,
        "tasks",
        doc! { "slug": "launch" },
        doc! { "_id": 1_i32 },
    );
    assert_eq!(got, vec![1, 2, 3], "inactive docs must be findable");
    // A query that DOES imply the partial filter uses it, same answer.
    let got = find_all(
        &router,
        "tasks",
        doc! { "slug": "launch", "active": true },
        doc! { "_id": 1_i32 },
    );
    assert_eq!(got, vec![3]);
}

/// Wildcard `$**`: equality and range through the wildcard index agree with
/// a scan over a deterministic corpus, at scale.
#[test]
fn wildcard_index_agreement() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    let mut rng = 0xABCD_EF01_u64;
    let mut next = || {
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (rng >> 33) as i64
    };
    let docs: Vec<Document> = (0..2000)
        .map(|i| {
            let mut d = doc! { "_id": i, "score": (next() % 100) as i32 };
            if i % 3 == 0 {
                d.insert("tag", format!("t{}", next() % 12));
            }
            if i % 5 == 0 {
                d.insert("meta", doc! { "depth": (next() % 7) as i32 });
            }
            d
        })
        .collect();
    engine.insert_documents("t", "w", docs.clone()).unwrap();

    // Build the wildcard index AFTER the data: exercises the build path.
    let resp = router.handle(op(doc! {
        "createIndexes": "w",
        "indexes": [{ "key": { "$**": 1_i32 }, "name": "$**_1" }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );

    // Equality on a wildcard-covered leaf, must match the hand-computed set.
    let got = find_all(&router, "w", doc! { "tag": "t3" }, doc! { "_id": 1_i32 });
    let mut expected: Vec<i64> = (0..2000)
        .filter(|i| i % 3 == 0)
        .filter(|i| docs[*i as usize].get_str("tag").ok() == Some("t3"))
        .collect();
    expected.sort_unstable();
    assert_eq!(got, expected, "wildcard equality on tag");

    // Nested leaf.
    let got = find_all(
        &router,
        "w",
        doc! { "meta.depth": 2_i32 },
        doc! { "_id": 1_i32 },
    );
    let mut expected: Vec<i64> = (0..2000)
        .filter(|i| {
            i % 5 == 0
                && docs[*i as usize]
                    .get_document("meta")
                    .ok()
                    .and_then(|m| m.get_i32("depth").ok())
                    == Some(2)
        })
        .collect();
    expected.sort_unstable();
    assert_eq!(got, expected, "wildcard equality on nested leaf");

    // Range on a wildcard-covered leaf.
    let got = find_all(
        &router,
        "w",
        doc! { "score": { "$gte": 90_i32 } },
        doc! { "_id": 1_i32 },
    );
    let mut expected: Vec<i64> = (0..2000)
        .filter(|i| docs[*i as usize].get_i32("score").ok().map(|v| v >= 90) == Some(true))
        .collect();
    expected.sort_unstable();
    assert_eq!(got, expected, "wildcard range on score");

    // A path that never exists returns nothing, like a scan.
    assert!(find_all(&router, "w", doc! { "nope": 1_i32 }, doc! { "_id": 1_i32 }).is_empty());
}

/// dropIndexes: by name, by key pattern, and `*` (all but _id), with mongod's
/// errors for unknown indexes and the protected _id.
#[test]
fn drop_indexes_command() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    for spec in [
        doc! { "key": { "a": 1_i32 }, "name": "a_1" },
        doc! { "key": { "b": -1_i32 }, "name": "b_-1" },
        doc! { "key": { "c": 1_i32, "d": 1_i32 }, "name": "c_1_d_1" },
    ] {
        let resp = router.handle(op(doc! {
            "createIndexes": "c", "indexes": [spec], "$db": "t",
        }));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "{:?}",
            resp.body
        );
    }

    // Drop by name.
    let resp = router.handle(op(doc! {
        "dropIndexes": "c", "index": "a_1", "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );

    // Drop by key pattern.
    let resp = router.handle(op(doc! {
        "dropIndexes": "c", "index": { "b": -1_i32 }, "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );

    // Unknown name → code 27 IndexNotFound.
    let resp = router.handle(op(doc! {
        "dropIndexes": "c", "index": "nope", "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(resp.body.get("code"), Some(&Bson::Int32(27)));

    // _id is protected.
    let resp = router.handle(op(doc! {
        "dropIndexes": "c", "index": "_id_", "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(resp.body.get("code"), Some(&Bson::Int32(72)));

    // `*` drops everything else.
    let resp = router.handle(op(doc! {
        "dropIndexes": "c", "index": "*", "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let resp = router.handle(op(doc! { "listIndexes": "c", "$db": "t" }));
    let names: Vec<String> = batch(&resp.body)
        .iter()
        .filter_map(|d| d.get_str("name").ok().map(|s| s.to_string()))
        .collect();
    assert_eq!(names, vec!["_id_"], "only _id remains: {:?}", names);
}

/// listIndexes echoes the full spec mongod reports.
#[test]
fn list_indexes_echo() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    let resp = router.handle(op(doc! {
        "createIndexes": "c",
        "indexes": [{
            "key": { "email": 1_i32 }, "name": "email_1",
            "unique": true, "sparse": true,
            "partialFilterExpression": { "verified": true },
        }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let resp = router.handle(op(doc! { "listIndexes": "c", "$db": "t" }));
    let specs = batch(&resp.body);
    let email = specs
        .iter()
        .find(|d| d.get_str("name") == Ok("email_1"))
        .expect("email_1 in listIndexes");
    assert_eq!(email.get("unique"), Some(&Bson::Boolean(true)));
    assert_eq!(email.get("sparse"), Some(&Bson::Boolean(true)));
    assert_eq!(
        email.get_document("partialFilterExpression").unwrap(),
        &doc! { "verified": true }
    );
    // _id index stays plain.
    let id_spec = specs
        .iter()
        .find(|d| d.get_str("name") == Ok("_id_"))
        .unwrap();
    assert!(id_spec.get("unique").is_none());
}

/// Wildcard indexes cannot be unique (mongod rejects the combination).
#[test]
fn wildcard_unique_rejected() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    let resp = router.handle(op(doc! {
        "createIndexes": "c",
        "indexes": [{ "key": { "$**": 1_i32 }, "name": "w", "unique": true }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    assert!(resp.body.get("code").is_some());
}

/// A unique build over already-violating data fails like mongod's index
/// build, and the collection's rows are untouched.
#[test]
fn unique_build_fails_on_violations() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    insert(
        &router,
        "dup",
        vec![
            doc! { "_id": 1_i32, "k": 7_i32 },
            doc! { "_id": 2_i32, "k": 7_i32 },
        ],
    );
    let resp = router.handle(op(doc! {
        "createIndexes": "dup",
        "indexes": [{ "key": { "k": 1_i32 }, "name": "k_1", "unique": true }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(resp.body.get("code"), Some(&Bson::Int32(11000)));
    let msg = resp.body.get_str("errmsg").unwrap_or_default();
    assert!(msg.contains("duplicate key"), "{msg}");
    // The index must NOT exist after the failed build.
    let resp = router.handle(op(doc! { "listIndexes": "dup", "$db": "t" }));
    let names: Vec<String> = batch(&resp.body)
        .iter()
        .filter_map(|d| d.get_str("name").ok().map(|s| s.to_string()))
        .collect();
    assert_eq!(
        names,
        vec!["_id_"],
        "failed build leaves no index: {:?}",
        names
    );
}
/// A plain range over a multikey index must return what a scan returns: the
/// operators may be satisfied by DIFFERENT array elements, so intersected
/// bounds would lose the document. `$elemMatch` keeps same-element semantics.
#[test]
fn multikey_range_agrees_with_scan() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    insert(
        &router,
        "m",
        vec![
            doc! { "_id": 1_i32, "arr": [1_i32, 5] },
            doc! { "_id": 2_i32, "arr": [1_i32, 2, 5] },
        ],
    );
    let range = doc! { "arr": { "$gte": 2_i32, "$lte": 3_i32 } };
    let unindexed = find_all(&router, "m", range.clone(), doc! { "_id": 1_i32 });
    assert_eq!(
        unindexed,
        vec![1, 2],
        "the scan matches [1, 5] through different elements"
    );
    let resp = router.handle(op(doc! {
        "createIndexes": "m",
        "indexes": [{ "key": { "arr": 1_i32 }, "name": "arr_1" }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    assert_eq!(
        find_all(&router, "m", range.clone(), doc! { "_id": 1_i32 }),
        unindexed,
        "the indexed range must agree with the scan"
    );
    let resp = router.handle(op(
        doc! { "count": "m", "query": range.clone(), "$db": "t" },
    ));
    assert_eq!(resp.body.get("n"), Some(&Bson::Int32(2)), "{:?}", resp.body);
    let em = doc! { "arr": { "$elemMatch": { "$gte": 2_i32, "$lte": 3_i32 } } };
    assert_eq!(
        find_all(&router, "m", em, doc! { "_id": 1_i32 }),
        vec![2],
        "$elemMatch is same-element"
    );
}

/// A sorted read must not answer from a partial index the query does not
/// imply: a document outside the filter is not in the index at all.
#[test]
fn partial_index_does_not_drop_rows_on_sorted_read() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    insert(&router, "p", vec![doc! { "_id": 1_i32 }]);
    let resp = router.handle(op(doc! {
        "createIndexes": "p",
        "indexes": [{
            "key": { "a": 1_i32 }, "name": "a_1",
            "partialFilterExpression": { "a": {} },
        }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let unsorted = find_all(&router, "p", doc! {}, doc! {});
    assert_eq!(unsorted, vec![1]);
    let sorted = find_all(&router, "p", doc! {}, doc! { "a": 1_i32 });
    assert_eq!(
        sorted, unsorted,
        "the sorted read must not lose the document"
    );
}

/// `unique`/`sparse` given as truthy non-booleans are coerced and enforced,
/// like mongod: duplicates are refused and a sparse unique index admits
/// documents that lack the field.
#[test]
fn truthy_index_options_are_enforced() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    let resp = router.handle(op(doc! {
        "createIndexes": "u",
        "indexes": [{ "key": { "a": 1_i32 }, "name": "a_1", "unique": 1_i32 }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    insert(&router, "u", vec![doc! { "_id": 1_i32, "a": 1_i32 }]);
    let reply = insert(&router, "u", vec![doc! { "_id": 2_i32, "a": 1_i32 }]);
    assert_eq!(
        write_error(&reply, 0).get("code"),
        Some(&Bson::Int32(11000))
    );

    let resp = router.handle(op(doc! {
        "createIndexes": "s",
        "indexes": [{
            "key": { "s": 1_i32 }, "name": "s_1",
            "unique": 1_i32, "sparse": 1_i32,
        }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    insert(&router, "s", vec![doc! { "_id": 1_i32 }]);
    let reply = insert(&router, "s", vec![doc! { "_id": 2_i32 }]);
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    assert!(reply.get("writeErrors").is_none(), "{reply:?}");

    insert(
        &router,
        "b",
        vec![
            doc! { "_id": 1_i32, "k": 7_i32 },
            doc! { "_id": 2_i32, "k": 7_i32 },
        ],
    );
    let resp = router.handle(op(doc! {
        "createIndexes": "b",
        "indexes": [{ "key": { "k": 1_i32 }, "name": "k_1", "unique": 1_i32 }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(resp.body.get("code"), Some(&Bson::Int32(11000)));
}
