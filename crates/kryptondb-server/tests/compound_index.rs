//! Compound index support: creation, prefix queries, name round-trip, listIndexes.
//!
//! A compound `createIndexes` must not be silently decomposed into one index per
//! field: the client asked for a joint ordering and must get exactly that, or a
//! clear error. It must never be told "ok" while something else was built.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn list_indexes(router: &Router, db: &str, coll: &str) -> Vec<Document> {
    let resp = router.handle(op(doc! {"listIndexes": coll, "$db": db}));
    match resp.body.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

/// The key document of a listIndexes entry, as a field -> direction map.
fn key_map(entry: &Document) -> Vec<(String, i32)> {
    match entry.get("key") {
        Some(Bson::Document(k)) => k
            .iter()
            .map(|(f, v)| {
                let dir = match v {
                    Bson::Int32(i) => *i,
                    Bson::Int64(i) => *i as i32,
                    Bson::Double(d) => *d as i32,
                    _ => 0,
                };
                (f.clone(), dir)
            })
            .collect(),
        _ => vec![],
    }
}

// A compound index must be created as ONE index with the requested key shape.
#[test]
fn compound_index_is_created_as_one_index() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "createIndexes": "c",
        "indexes": [{ "key": { "a": 1, "b": -1 }, "name": "ab_1" }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "compound createIndexes must succeed: {:?}",
        resp.body
    );
    // mongod counts the _id index: before 1, after 2, the compound key is
    // still ONE index.
    assert_eq!(
        resp.body.get("numIndexesBefore"),
        Some(&Bson::Int32(1)),
        "{:?}",
        resp.body
    );
    assert_eq!(
        resp.body.get("numIndexesAfter"),
        Some(&Bson::Int32(2)),
        "one compound index must count as one index: {:?}",
        resp.body
    );

    let idxs = list_indexes(&router, "t", "c");
    let compound: Vec<_> = idxs.iter().filter(|i| key_map(i).len() == 2).collect();
    assert_eq!(
        compound.len(),
        1,
        "exactly one compound index must exist, got {:?}",
        idxs.iter().map(key_map).collect::<Vec<_>>()
    );
    assert_eq!(
        key_map(compound[0]),
        vec![("a".to_string(), 1), ("b".to_string(), -1)],
        "the compound key must keep field order and direction"
    );
    assert_eq!(
        compound[0].get_str("name").ok(),
        Some("ab_1"),
        "the requested index name must round-trip through listIndexes"
    );
}

// Two compound indexes on the same collection must stay distinct.
#[test]
fn multiple_compound_indexes_coexist() {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);

    for (name, a, b) in [("ab_1", 1, 1), ("bc_1", -1, 1)] {
        let resp = router.handle(op(doc! {
            "createIndexes": "c",
            "indexes": [{ "key": { "a": a, "b": b }, "name": name }],
            "$db": "t",
        }));
        assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    }

    let idxs = list_indexes(&router, "t", "c");
    let names: Vec<String> = idxs
        .iter()
        .filter(|i| key_map(i).len() == 2)
        .map(|i| i.get_str("name").unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        names.len(),
        2,
        "both compound indexes must exist: {:?}",
        names
    );
    assert!(names.contains(&"ab_1".to_string()));
    assert!(names.contains(&"bc_1".to_string()));
}

// A prefix query on the leading field of a compound index must return the
// correct documents, and must agree with the unindexed scan.
#[test]
fn compound_index_prefix_query_matches_scan() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! {"_id": 1, "a": 1, "b": 10},
            doc! {"_id": 2, "a": 1, "b": 20},
            doc! {"_id": 3, "a": 2, "b": 10},
            doc! {"_id": 4, "a": 2, "b": 30},
        ],
    )
    .unwrap();

    let indexed = Arc::new(Engine::new());
    indexed
        .insert_documents(
            "t",
            "c",
            vec![
                doc! {"_id": 1, "a": 1, "b": 10},
                doc! {"_id": 2, "a": 1, "b": 20},
                doc! {"_id": 3, "a": 2, "b": 10},
                doc! {"_id": 4, "a": 2, "b": 30},
            ],
        )
        .unwrap();
    let router = Router::new(indexed);
    let resp = router.handle(op(doc! {
        "createIndexes": "c",
        "indexes": [{ "key": { "a": 1, "b": -1 }, "name": "ab_1" }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));

    for filter in [
        doc! {"a": 1},
        doc! {"a": 1, "b": 20},
        doc! {"a": doc! {"$gte": 2}},
        doc! {"a": 1, "b": doc! {"$lt": 20}},
    ] {
        let scan = e
            .find_all_documents("t", "c", Some(&filter))
            .unwrap()
            .iter()
            .map(|d| d.get_i32("_id").unwrap())
            .collect::<Vec<_>>();
        let got = router.handle(op(doc! {
            "find": "c", "filter": filter.clone(), "$db": "t",
        }));
        let batch = match got.body.get("cursor") {
            Some(Bson::Document(c)) => match c.get("firstBatch") {
                Some(Bson::Array(a)) => a.clone(),
                _ => vec![],
            },
            _ => vec![],
        };
        let mut ids: Vec<i32> = batch
            .iter()
            .filter_map(|v| v.as_document())
            .map(|d| d.get_i32("_id").unwrap())
            .collect();
        ids.sort_unstable();
        let mut expected = scan.clone();
        expected.sort_unstable();
        assert_eq!(
            ids, expected,
            "indexed and scanned results must agree for filter {:?}",
            filter
        );
    }
}

// A compound index must be usable for ordering: sorting by (a asc, b desc)
// must match the same sort computed from a full scan.
#[test]
fn compound_index_supports_joint_ordering() {
    let e = Arc::new(Engine::new());
    let docs: Vec<_> = (0..12)
        .map(|i| doc! {"_id": i, "a": i % 3, "b": i % 5})
        .collect();
    e.insert_documents("t", "c", docs.clone()).unwrap();

    let router = Router::new(e.clone());
    let resp = router.handle(op(doc! {
        "createIndexes": "c",
        "indexes": [{ "key": { "a": 1, "b": -1 }, "name": "ab_1" }],
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));

    let got = router.handle(op(doc! {
        "find": "c",
        "sort": { "a": 1, "b": -1 },
        "$db": "t",
    }));
    let batch = match got.body.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.clone(),
            _ => vec![],
        },
        _ => vec![],
    };
    let ids: Vec<i32> = batch
        .iter()
        .filter_map(|v| v.as_document())
        .map(|d| d.get_i32("_id").unwrap())
        .collect();
    let mut expected = docs.clone();
    expected.sort_by(|x, y| {
        let a = x.get_i32("a").unwrap().cmp(&y.get_i32("a").unwrap());
        if a != std::cmp::Ordering::Equal {
            return a;
        }
        y.get_i32("b").unwrap().cmp(&x.get_i32("b").unwrap())
    });
    let expected_ids: Vec<i32> = expected.iter().map(|d| d.get_i32("_id").unwrap()).collect();
    assert_eq!(
        ids, expected_ids,
        "joint (a asc, b desc) ordering must match the computed sort"
    );
}
