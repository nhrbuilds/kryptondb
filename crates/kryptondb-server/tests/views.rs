//! Views: catalog storage in system.views, read-through, write rejection,
//! collMod, drop semantics, every shape probed against a live mongod 8.3.9
//! (probe13/13b/13c + the replset watch probe).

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

fn seed() -> Router {
    let router = router();
    router.handle(op(doc! {
        "insert": "c",
        "documents": [
            { "_id": 1, "v": 10, "t": "x" },
            { "_id": 2, "v": 20, "t": "y" },
            { "_id": 3, "v": 30, "t": "x" },
        ],
        "$db": "t",
    }));
    router
}

fn find_ids(router: &Router, coll: &str, filter: Document) -> Vec<i32> {
    let r = router.handle(op(doc! {
        "find": coll, "filter": filter, "projection": { "_id": 1 },
        "batchSize": 10_000, "$db": "t",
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

fn get_collection_infos(router: &Router, name: &str) -> Vec<Document> {
    let r = router.handle(op(doc! {
        "listCollections": 1, "filter": { "name": name }, "$db": "t",
    }));
    r.body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document().cloned())
        .collect()
}

// ------------------------------------------------------------ lifecycle ------

#[test]
fn create_and_query_a_view() {
    let router = seed();
    let reply = router
        .handle(op(doc! {
            "create": "pos", "viewOn": "c",
            "pipeline": [{ "$match": { "v": { "$gt": 10 } } }],
            "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    // The read goes through the view's pipeline.
    assert_eq!(find_ids(&router, "pos", doc! {}), vec![2, 3]);
    assert_eq!(find_ids(&router, "pos", doc! { "v": 20 }), vec![2]);
    // sort/limit apply after the view pipeline.
    let r = router.handle(op(doc! {
        "find": "pos", "filter": {}, "sort": { "v": -1 }, "limit": 1,
        "projection": { "_id": 1 }, "$db": "t",
    }));
    let batch = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .clone();
    let ids: Vec<i32> = batch
        .iter()
        .filter_map(|v| v.as_document())
        .filter_map(|d| d.get_i32("_id").ok())
        .collect();
    assert_eq!(ids, vec![3]);
}

#[test]
fn list_collections_shows_views() {
    let router = seed();
    router.handle(op(doc! {
        "create": "pos", "viewOn": "c", "pipeline": [{ "$match": { "v": { "$gt": 10 } } }],
        "$db": "t",
    }));
    let infos = get_collection_infos(&router, "pos");
    assert_eq!(infos.len(), 1);
    let info = &infos[0];
    assert_eq!(info.get_str("type").ok(), Some("view"));
    let options = info.get_document("options").unwrap();
    assert_eq!(options.get_str("viewOn").ok(), Some("c"));
    assert_eq!(
        options.get_array("pipeline").unwrap().len(),
        1,
        "the pipeline echoes, like mongod"
    );
    assert_eq!(
        info.get_document("info").unwrap().get("readOnly"),
        Some(&Bson::Boolean(true)),
        "mongod marks views readOnly"
    );
    // mongod's type filter works.
    let r = router.handle(op(doc! {
        "listCollections": 1, "filter": { "type": "view" }, "$db": "t",
    }));
    let names: Vec<String> = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document())
        .filter_map(|d| d.get_str("name").ok().map(|s| s.to_string()))
        .collect();
    assert_eq!(names, vec!["pos"]);
    let r = router.handle(op(doc! {
        "listCollections": 1, "filter": { "type": "collection" }, "$db": "t",
    }));
    let names: Vec<String> = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document())
        .filter_map(|d| d.get_str("name").ok().map(|s| s.to_string()))
        .collect();
    assert!(!names.contains(&"pos".to_string()), "{names:?}");
}

#[test]
fn system_views_holds_the_catalog() {
    let router = seed();
    router.handle(op(doc! {
        "create": "pos", "viewOn": "c", "pipeline": [{ "$match": { "v": { "$gt": 10 } } }],
        "$db": "t",
    }));
    // mongod's catalog row shape.
    let r = router.handle(op(
        doc! { "find": "system.views", "filter": {}, "$db": "t" },
    ));
    let batch = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .clone();
    assert_eq!(batch.len(), 1);
    let row = batch[0].as_document().unwrap();
    assert_eq!(row.get_str("_id").ok(), Some("t.pos"));
    assert_eq!(row.get_str("viewOn").ok(), Some("c"));
    // Writes to the catalog are mongod's 73.
    let r = router.handle(op(doc! {
        "insert": "system.views", "documents": [{ "_id": "t.bogus" }], "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(73),
        "{:?}",
        r.body
    );
    assert_eq!(
        r.body.get_str("errmsg").ok(),
        Some("cannot write to t.system.views")
    );
    // And so are updates/deletes (probed).
    let r = router.handle(op(doc! {
        "update": "system.views", "updates": [{ "q": {}, "u": { "$set": { "z": 1 } } }], "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(73),
        "{:?}",
        r.body
    );
    // Dropping the catalog drops the views (probed).
    let r = router.handle(op(doc! { "drop": "system.views", "$db": "t" }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)));
    let infos = get_collection_infos(&router, "pos");
    assert!(infos.is_empty(), "the view is gone with its catalog row");
    // A find on the vanished view is an empty batch, not an error.
    assert!(find_ids(&router, "pos", doc! {}).is_empty());
}

#[test]
fn views_resolve_dynamically() {
    let router = seed();
    router.handle(op(
        doc! { "create": "dep", "viewOn": "c", "pipeline": [], "$db": "t" },
    ));
    // Drop the source: the view remains listed and reads empty (probed).
    router.handle(op(doc! { "drop": "c", "$db": "t" }));
    assert_eq!(get_collection_infos(&router, "dep").len(), 1);
    assert!(find_ids(&router, "dep", doc! {}).is_empty());
    // Recreate the source: the view resolves against the new documents.
    router.handle(op(doc! {
        "insert": "c", "documents": [{ "_id": 9, "v": 99 }], "$db": "t",
    }));
    assert_eq!(find_ids(&router, "dep", doc! {}), vec![9]);
}

#[test]
fn nested_views_compose() {
    let router = seed();
    router.handle(op(doc! {
        "create": "pos", "viewOn": "c", "pipeline": [{ "$match": { "v": { "$gt": 10 } } }],
        "$db": "t",
    }));
    router.handle(op(doc! {
        "create": "nested", "viewOn": "pos",
        "pipeline": [{ "$match": { "v": { "$gt": 25 } } }],
        "$db": "t",
    }));
    assert_eq!(find_ids(&router, "nested", doc! {}), vec![3]);
    // mongod's depth limit is 20 (code 165) and a self-view is a cycle (5).
    let reply = router
        .handle(op(
            doc! { "create": "selfv", "viewOn": "selfv", "pipeline": [], "$db": "t" },
        ))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(5),
        "{reply:?}"
    );
    assert!(
        reply
            .get_str("errmsg")
            .ok()
            .unwrap_or_default()
            .starts_with("View cycle detected: t.selfv => t.selfv => t.selfv"),
        "{reply:?}"
    );
    let mut prev = "c".to_string();
    let mut depth_reply = None;
    for i in 0..25 {
        let reply = router.handle(op(doc! {
            "create": format!("ch{i}"), "viewOn": prev.clone(), "pipeline": [], "$db": "t",
        }));
        if reply.body.get("ok") != Some(&Bson::Double(1.0)) {
            depth_reply = Some(reply);
            break;
        }
        prev = format!("ch{i}");
    }
    let reply = depth_reply.expect("the chain must fail within 25 views");
    assert_eq!(
        reply.body.get("code").and_then(|v| v.as_i32()),
        Some(165),
        "{:?}",
        reply.body
    );
    assert_eq!(
        reply.body.get_str("errmsg").ok(),
        Some("View depth limit exceeded; maximum depth is 20")
    );
}

// ----------------------------------------------------------- write rules -----

#[test]
fn writes_to_a_view_are_rejected() {
    let router = seed();
    router.handle(op(doc! {
        "create": "pos", "viewOn": "c", "pipeline": [], "$db": "t",
    }));
    // insert: per-document writeErrors (mongod's shape).
    let r = router.handle(op(doc! {
        "insert": "pos", "documents": [{ "_id": 9 }, { "_id": 10 }], "ordered": false, "$db": "t",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    let errs = r.body.get_array("writeErrors").unwrap().clone();
    assert_eq!(errs.len(), 2, "unordered: every document errors");
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get_i32("code").ok(), Some(166));
    assert_eq!(
        err.get_str("errmsg").ok(),
        Some("Namespace t.pos is a view, not a collection")
    );
    // ordered stops after the first.
    let r = router.handle(op(doc! {
        "insert": "pos", "documents": [{ "_id": 9 }, { "_id": 10 }], "ordered": true, "$db": "t",
    }));
    let errs = r.body.get_array("writeErrors").unwrap().clone();
    assert_eq!(errs.len(), 1, "ordered stops at the first");
    // update / delete: per-statement writeErrors.
    let r = router.handle(op(doc! {
        "update": "pos", "updates": [{ "q": {}, "u": { "$set": { "z": 1 } } }], "$db": "t",
    }));
    let errs = r.body.get_array("writeErrors").unwrap().clone();
    assert_eq!(errs.len(), 1);
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get_i32("code").ok(), Some(166));
    // upserts are rejected too (probed).
    let r = router.handle(op(doc! {
        "update": "pos",
        "updates": [{ "q": {}, "u": { "$set": { "z": 1 } }, "upsert": true }],
        "$db": "t",
    }));
    let errs = r.body.get_array("writeErrors").unwrap().clone();
    assert_eq!(errs.len(), 1, "{:?}", r.body);
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get_i32("code").ok(), Some(166), "{err:?}");
    let r = router.handle(op(doc! {
        "delete": "pos", "deletes": [{ "q": {}, "limit": 1 }], "$db": "t",
    }));
    let errs = r.body.get_array("writeErrors").unwrap().clone();
    assert_eq!(errs.len(), 1);
    // findAndModify and createIndexes are COMMAND errors.
    let r = router.handle(op(doc! {
        "findAndModify": "pos", "query": {}, "update": { "$set": { "z": 1 } }, "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(166),
        "{:?}",
        r.body
    );
    let r = router.handle(op(doc! {
        "createIndexes": "pos", "indexes": [{ "key": { "v": 1 }, "name": "v_1" }], "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(166),
        "{:?}",
        r.body
    );
}

// ------------------------------------------------------------ collisions -----

#[test]
fn view_name_collisions_match_mongod() {
    let router = seed();
    // View over an existing COLLECTION name (48).
    let reply = router
        .handle(op(
            doc! { "create": "c", "viewOn": "c", "pipeline": [], "$db": "t" },
        ))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(48),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some("namespace 't.c' already exists, but is a collection rather than a view")
    );
    router.handle(op(
        doc! { "create": "pos", "viewOn": "c", "pipeline": [], "$db": "t" },
    ));
    // Collection over an existing VIEW name (48).
    let reply = router.handle(op(doc! { "create": "pos", "$db": "t" })).body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(48),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some("namespace 't.pos' already exists, but is a view")
    );
    // Same view name, different pipeline (48 with both echoed).
    let reply = router
        .handle(op(doc! {
            "create": "pos", "viewOn": "c", "pipeline": [{ "$match": { "v": 10 } }], "$db": "t",
        }))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(48),
        "{reply:?}"
    );
    assert!(
        reply
            .get_str("errmsg")
            .ok()
            .unwrap_or_default()
            .contains("already exists, but with pipeline"),
        "{reply:?}"
    );
    // Identical re-create is idempotent.
    let reply = router
        .handle(op(
            doc! { "create": "pos", "viewOn": "c", "pipeline": [], "$db": "t" },
        ))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
}

#[test]
fn create_field_rules_match_mongod() {
    let router = seed();
    // pipeline without viewOn (72).
    let reply = router
        .handle(op(doc! { "create": "nv", "pipeline": [], "$db": "t" }))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(72),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some("'pipeline' requires 'viewOn' to also be specified")
    );
    // viewOn wrong type (14).
    let reply = router
        .handle(op(
            doc! { "create": "nv", "viewOn": 5, "pipeline": [], "$db": "t" },
        ))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(14),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some("BSON field 'create.viewOn' is the wrong type 'int', expected type 'string'")
    );
    // pipeline wrong type (14).
    let reply = router
        .handle(op(
            doc! { "create": "nv", "viewOn": "c", "pipeline": {}, "$db": "t" },
        ))
        .body;
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some("BSON field 'create.pipeline' is the wrong type 'object', expected type 'array'"),
        "{reply:?}"
    );
    // Pipeline restrictions (probed codes and texts).
    let reply = router
        .handle(op(doc! {
            "create": "bad1", "viewOn": "c", "pipeline": [{ "$out": "zz" }], "$db": "t",
        }))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(167),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some(
            "Invalid pipeline for view t.bad1 :: caused by :: The aggregation stage $out in location 0 of the pipeline cannot be used in the view definition of t.bad1 because it writes to disk"
        )
    );
    let reply = router
        .handle(op(doc! {
            "create": "bad2", "viewOn": "c", "pipeline": [{ "$merge": { "into": "zz" } }], "$db": "t",
        }))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(167),
        "{reply:?}"
    );
    let reply = router
        .handle(op(doc! {
            "create": "bad3", "viewOn": "c", "pipeline": [{ "$bogus": 1 }], "$db": "t",
        }))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(40324),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some("Unrecognized pipeline stage name: '$bogus'")
    );
    // $documents has its own message.
    let reply = router
        .handle(op(doc! {
            "create": "bad4", "viewOn": "c", "pipeline": [{ "$documents": [{ "x": 1 }] }], "$db": "t",
        }))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(73),
        "{reply:?}"
    );
    // A view over a missing source is a fine (ghost) view.
    let reply = router
        .handle(op(
            doc! { "create": "ghost", "viewOn": "nosuch", "pipeline": [], "$db": "t" },
        ))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    assert!(find_ids(&router, "ghost", doc! {}).is_empty());
}

// ---------------------------------------------------------------- collMod ----

#[test]
fn coll_mod_redefines_a_view() {
    let router = seed();
    router.handle(op(doc! {
        "create": "pos", "viewOn": "c", "pipeline": [{ "$match": { "v": { "$gt": 10 } } }],
        "$db": "t",
    }));
    // Pipeline-only collMod keeps the source (probed).
    let reply = router
        .handle(op(doc! {
            "collMod": "pos", "pipeline": [{ "$match": { "v": { "$gt": 20 } } }], "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    assert_eq!(find_ids(&router, "pos", doc! {}), vec![3]);
    // viewOn + pipeline replaces both.
    let reply = router
        .handle(op(doc! {
            "collMod": "pos", "viewOn": "c", "pipeline": [{ "$match": { "v": 10 } }], "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)));
    assert_eq!(find_ids(&router, "pos", doc! {}), vec![1]);
    // The definition echo reflects the change.
    let infos = get_collection_infos(&router, "pos");
    let options = infos[0].get_document("options").unwrap();
    assert_eq!(options.get_str("viewOn").ok(), Some("c"));
    // validator on a view: mongod's 72.
    let reply = router
        .handle(op(
            doc! { "collMod": "pos", "validator": { "v": { "$gt": 0 } }, "$db": "t" },
        ))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(72),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some("option not supported on a view: validator")
    );
    // viewOn on a REAL collection: mongod's other 72.
    let reply = router
        .handle(op(
            doc! { "collMod": "c", "viewOn": "c", "pipeline": [], "$db": "t" },
        ))
        .body;
    assert_eq!(
        reply.get("code").and_then(|v| v.as_i32()),
        Some(72),
        "{reply:?}"
    );
    assert_eq!(
        reply.get_str("errmsg").ok(),
        Some("option only supported on a view: pipeline")
    );
}

// ------------------------------------------------------------------ reads ----

#[test]
fn count_distinct_aggregate_and_lookup_on_views() {
    let router = seed();
    router.handle(op(doc! {
        "create": "pos", "viewOn": "c", "pipeline": [{ "$match": { "v": { "$gt": 10 } } }],
        "$db": "t",
    }));
    // count (probed: n=2).
    let r = router.handle(op(doc! { "count": "pos", "$db": "t" }));
    assert_eq!(r.body.get("n"), Some(&Bson::Int32(2)), "{:?}", r.body);
    let r = router.handle(op(
        doc! { "count": "pos", "query": { "v": 20 }, "$db": "t" },
    ));
    assert_eq!(r.body.get("n"), Some(&Bson::Int32(1)));
    // distinct (probed).
    let r = router.handle(op(doc! { "distinct": "pos", "key": "t", "$db": "t" }));
    let values = r.body.get_array("values").unwrap().clone();
    assert_eq!(values.len(), 2, "{:?}", r.body);
    // aggregate on a view.
    let r = router.handle(op(doc! {
        "aggregate": "pos", "pipeline": [{ "$group": { "_id": None::<String>, "n": { "$sum": 1 } } }],
        "cursor": {}, "$db": "t",
    }));
    let batch = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .clone();
    assert_eq!(batch.len(), 1);
    // $lookup with a view as the foreign side (probed).
    let r = router.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [
            { "$match": { "_id": 1 } },
            { "$lookup": { "from": "pos", "localField": "t", "foreignField": "t", "as": "m" } },
            { "$project": { "m": 1 } },
        ],
        "cursor": {}, "$db": "t",
    }));
    let batch = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .clone();
    let first = batch[0].as_document().unwrap();
    let m = first.get_array("m").unwrap();
    assert_eq!(m.len(), 1, "the view's foreign docs resolve: {:?}", first);
}

#[test]
fn text_on_a_view_is_mongod_s_27() {
    let router = seed();
    router.handle(op(doc! {
        "createIndexes": "c",
        "indexes": [{ "key": { "t": "text" }, "name": "t_text" }],
        "$db": "t",
    }));
    router.handle(op(
        doc! { "create": "tv", "viewOn": "c", "pipeline": [], "$db": "t" },
    ));
    let r = router.handle(op(doc! {
        "find": "tv", "filter": { "$text": { "$search": "hello" } }, "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(27),
        "{:?}",
        r.body
    );
    assert_eq!(
        r.body.get_str("errmsg").ok(),
        Some("text index required for $text query (no such collection 't.tv')")
    );
}

// --------------------------------------------------------------- collation ---

#[test]
fn view_collation_is_the_default_and_cannot_be_overridden() {
    let router = seed();
    let reply = router
        .handle(op(doc! {
            "create": "colv", "viewOn": "c", "pipeline": [],
            "collation": { "locale": "en", "strength": 2 }, "$db": "t",
        }))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");
    // The view's collation applies: "X" matches "x" at strength 2.
    assert_eq!(find_ids(&router, "colv", doc! { "t": "X" }), vec![1, 3]);
    // An explicit DIFFERENT collation is mongod's 167.
    let r = router.handle(op(doc! {
        "find": "colv", "filter": { "t": "X" },
        "collation": { "locale": "fr" }, "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(167),
        "{:?}",
        r.body
    );
    assert_eq!(
        r.body.get_str("errmsg").ok(),
        Some("Cannot override a view's default collation")
    );
}

// --------------------------------------------------------- $out and watch ----

#[test]
fn out_and_merge_onto_a_view_fail() {
    let router = seed();
    router.handle(op(
        doc! { "create": "pos", "viewOn": "c", "pipeline": [], "$db": "t" },
    ));
    let r = router.handle(op(doc! {
        "aggregate": "c", "pipeline": [{ "$out": "pos" }], "cursor": {}, "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(166),
        "{:?}",
        r.body
    );
    assert!(
        r.body
            .get_str("errmsg")
            .ok()
            .unwrap_or_default()
            .contains("Executor error during aggregate command on namespace: t.c :: caused by :: Namespace t.pos is a view, not a collection"),
        "{:?}",
        r.body
    );
    let r = router.handle(op(doc! {
        "aggregate": "c", "pipeline": [{ "$merge": { "into": "pos" } }], "cursor": {}, "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(166),
        "{:?}",
        r.body
    );
    // The view is untouched.
    assert_eq!(get_collection_infos(&router, "pos").len(), 1);
}

#[test]
fn rename_rules_match_mongod() {
    let router = seed();
    router.handle(op(
        doc! { "create": "rv", "viewOn": "c", "pipeline": [], "$db": "t" },
    ));
    // Renaming a view: mongod's 166.
    let r = router.handle(op(doc! {
        "renameCollection": "t.rv", "to": "t.rv2", "$db": "admin",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(166),
        "{:?}",
        r.body
    );
    assert_eq!(
        r.body.get_str("errmsg").ok(),
        Some("cannot rename view: t.rv")
    );
    // Renaming ONTO a view name replaces the view (probed ok:1).
    let r = router.handle(op(doc! {
        "renameCollection": "t.c", "to": "t.rv", "$db": "admin",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    let infos = get_collection_infos(&router, "rv");
    assert_eq!(
        infos[0].get_str("type").ok(),
        Some("collection"),
        "{infos:?}"
    );
    let r = router.handle(op(doc! { "find": "rv", "filter": {}, "$db": "t" }));
    let n = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .len();
    assert_eq!(n, 3, "the documents moved with the rename");
}

#[test]
fn watch_on_a_view_is_166() {
    let router = seed();
    router.handle(op(
        doc! { "create": "pos", "viewOn": "c", "pipeline": [], "$db": "t" },
    ));
    let r = router.handle(op(doc! {
        "aggregate": "pos", "pipeline": [{ "$changeStream": {} }], "cursor": {}, "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(166),
        "{:?}",
        r.body
    );
    assert_eq!(
        r.body.get_str("errmsg").ok(),
        Some("Namespace t.pos is a view, not a collection")
    );
}

#[test]
fn explain_on_a_view_is_a_collscan() {
    let router = seed();
    router.handle(op(
        doc! { "create": "pos", "viewOn": "c", "pipeline": [], "$db": "t" },
    ));
    let r = router.handle(op(doc! {
        "explain": { "find": "pos", "filter": { "v": 20 } },
        "verbosity": "queryPlanner", "$db": "t",
    }));
    let plan = r.body.get_document("queryPlanner").unwrap();
    let winning = plan.get_document("winningPlan").unwrap();
    assert_eq!(winning.get_str("stage").ok(), Some("COLLSCAN"));
    assert_eq!(winning.get_str("nss").ok(), Some("t.pos"));
}

// ------------------------------------------------- collation on all reads ----

// A view with a default collation governs EVERY read, not only find: count,
// distinct and aggregate match under it, and an explicit different collation
// is mongod's 167 on each command.
#[test]
fn view_collation_governs_count_distinct_and_aggregate() {
    let router = router();
    router.handle(op(doc! {
        "insert": "c",
        "documents": [
            { "_id": 1, "t": "abc" },
            { "_id": 2, "t": "ABC" },
            { "_id": 3, "t": "abd" },
        ],
        "$db": "t",
    }));
    let make = |name: &str, pipeline: Document| {
        let mut body = doc! {
            "create": name, "viewOn": "c",
            "pipeline": [{ "$match": {} }],
            "collation": { "locale": "en", "strength": 2 },
            "$db": "t",
        };
        if !pipeline.is_empty() {
            body.insert("pipeline", Bson::Array(vec![Bson::Document(pipeline)]));
        }
        let r = router.handle(op(body));
        assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    };
    make("v2", doc! {});
    // count matches "abc" case-insensitively (strength 2): 2 docs.
    let r = router.handle(op(
        doc! { "count": "v2", "query": { "t": "ABC" }, "$db": "t" },
    ));
    assert_eq!(r.body.get("n"), Some(&Bson::Int32(2)), "{:?}", r.body);
    // distinct: values sort and dedup under the collation; the query matches 2.
    let r = router.handle(op(doc! {
        "distinct": "v2", "key": "t", "query": { "t": "ABC" }, "$db": "t",
    }));
    let values = r.body.get_array("values").unwrap().clone();
    assert_eq!(
        values.len(),
        2,
        "both cases come back, deduped by sort: {:?}",
        r.body
    );
    // aggregate $match under the view's collation.
    let r = router.handle(op(doc! {
        "aggregate": "v2",
        "pipeline": [{ "$match": { "t": "ABC" } }, { "$count": "n" }],
        "cursor": {}, "$db": "t",
    }));
    let batch = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .clone();
    assert_eq!(batch.len(), 1);
    let row = batch[0].as_document().unwrap();
    let n = match row.get("n") {
        Some(Bson::Int32(v)) => *v as i64,
        Some(Bson::Int64(v)) => *v,
        other => panic!("count row: {other:?}"),
    };
    assert_eq!(n, 2, "{row:?}");
    // An explicit DIFFERENT collation is 167 on count, distinct, aggregate.
    for mut cmd in [
        doc! { "count": "v2", "query": {}, "collation": { "locale": "de" }, "$db": "t" },
        doc! { "distinct": "v2", "key": "t", "collation": { "locale": "de" }, "$db": "t" },
        doc! { "aggregate": "v2", "pipeline": [], "collation": { "locale": "de" },
        "cursor": {}, "$db": "t" },
    ] {
        cmd.insert("$db", Bson::String("t".into()));
        let r = router.handle(op(cmd));
        assert_eq!(
            r.body.get("code").and_then(|v| v.as_i32()),
            Some(167),
            "{:?}",
            r.body
        );
        assert_eq!(
            r.body.get_str("errmsg").ok(),
            Some("Cannot override a view's default collation")
        );
    }
    // The SAME collation explicitly is accepted.
    let r = router.handle(op(doc! {
        "count": "v2", "query": {},
        "collation": { "locale": "en", "strength": 2 }, "$db": "t",
    }));
    assert_eq!(r.body.get("n"), Some(&Bson::Int32(3)), "{:?}", r.body);
}

// A collMod that only redefines the pipeline keeps the view's stored
// collation (mongod: the collation is part of the catalog row).
#[test]
fn coll_mod_keeps_the_stored_collation() {
    let router = router();
    router.handle(op(doc! {
        "insert": "c",
        "documents": [ { "_id": 1, "t": "abc" }, { "_id": 2, "t": "ABC" } ],
        "$db": "t",
    }));
    router.handle(op(doc! {
        "create": "v", "viewOn": "c", "pipeline": [],
        "collation": { "locale": "en", "strength": 2 }, "$db": "t",
    }));
    let r = router.handle(op(doc! {
        "collMod": "v", "pipeline": [{ "$match": { "t": { "$exists": true } } }],
        "$db": "t",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    // The view collation survives: case-insensitive matching still applies,
    // and overriding is still 167.
    let r = router.handle(op(doc! {
        "count": "v", "query": { "t": "ABC" }, "$db": "t",
    }));
    assert_eq!(r.body.get("n"), Some(&Bson::Int32(2)), "{:?}", r.body);
    let r = router.handle(op(doc! {
        "count": "v", "query": {}, "collation": { "locale": "de" }, "$db": "t",
    }));
    assert_eq!(r.body.get("code").and_then(|v| v.as_i32()), Some(167));
}

// collMod validates the NEW chain when it runs: a self-reference and a chain
// beyond depth 20 are rejected at collMod time (never stored for a later
// read-time failure).
#[test]
fn coll_mod_rejects_cycles_and_depth_at_coll_mod_time() {
    let router = router();
    // Two views + one source.
    for name in ["a", "b"] {
        router.handle(op(doc! {
            "create": name, "viewOn": "src", "pipeline": [], "$db": "t",
        }));
    }
    router.handle(op(
        doc! { "create": "src", "viewOn": "c2", "pipeline": [], "$db": "t" },
    ));
    router.handle(op(doc! { "create": "c2", "pipeline": [], "$db": "t" }));
    // collMod b -> a would form src->a->b? no: a -> src -> a is a cycle once
    // b points INTO the chain it sits on. Point a at b's name: a->b->src->a.
    let r = router.handle(op(doc! {
        "collMod": "a", "viewOn": "b", "pipeline": [], "$db": "t",
    }));
    // a -> b -> src, and src is a plain collection here: NO cycle yet.
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    // Now b -> a closes the cycle a -> b -> a; collMod must reject NOW.
    let r = router.handle(op(doc! {
        "collMod": "b", "viewOn": "a", "pipeline": [], "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(5),
        "{:?}",
        r.body
    );
    assert!(
        r.body
            .get_str("errmsg")
            .ok()
            .unwrap_or_default()
            .starts_with("View cycle detected:"),
        "{:?}",
        r.body
    );
    // Depth: build a 20-long chain ending at c2, then a 21st collMod fails.
    for i in 0..19 {
        let from = format!("d{i}");
        let to = if i == 0 {
            "src".to_string()
        } else {
            format!("d{}", i - 1)
        };
        let r = router.handle(op(doc! {
            "create": from, "viewOn": to, "pipeline": [], "$db": "t",
        }));
        assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    }
    // d18 -> ... -> d0 -> src: depth 21 already. Creating one more fails at
    // CREATE; and collMod of an existing unrelated view onto d18 fails too.
    let r = router.handle(op(doc! {
        "create": "d19", "viewOn": "d18", "pipeline": [], "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(165),
        "{:?}",
        r.body
    );
    let r = router.handle(op(doc! {
        "collMod": "b", "viewOn": "d18", "pipeline": [], "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(165),
        "{:?}",
        r.body
    );
}
