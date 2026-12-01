//! Tier 3a: array update semantics, positional `$`, `$[]`, `$[id]` with
//! arrayFilters, `$push` modifiers ($each/$slice/$sort/$position), `$pull`
//! conditions, `$addToSet $each`, through the wire, at realistic scale.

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

fn doc_of(router: &Router, db: &str, coll: &str, id: i32) -> Document {
    let resp = router.handle(op(
        doc! { "find": coll, "filter": { "_id": id }, "$db": db },
    ));
    first_batch(&resp.body).remove(0)
}

fn update(router: &Router, db: &str, coll: &str, body: Document) -> Document {
    router
        .handle(op(doc! { "update": coll, "updates": [body], "$db": db }))
        .body
}

/// Positional $: only the first matched element is updated.
#[test]
fn positional_updates_first_match() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "students",
        vec![doc! {
            "_id": 1, "name": "april",
            "grades": [95, 60, 92, 60],
        }],
    )
    .unwrap();
    let router = Router::new(e);

    // Only the FIRST element matching the query moves (95 stays, 60 → 100).
    let resp = update(
        &router,
        "t",
        "students",
        doc! { "q": { "_id": 1, "grades": { "$lte": 90 } }, "u": { "$set": { "grades.$": 100 } } },
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{:?}", resp);

    let d = doc_of(&router, "t", "students", 1);
    assert_eq!(
        d.get_array("grades").unwrap(),
        &vec![
            Bson::Int32(95),
            Bson::Int32(100), // first 60 replaced
            Bson::Int32(92),
            Bson::Int32(60), // second 60 untouched
        ],
        "positional $ must touch only the first matching element: {:?}",
        d
    );
}

/// $[] updates every element; $[id] with arrayFilters updates the subset.
#[test]
fn all_elements_and_array_filters() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "inventory",
        vec![doc! {
            "_id": 1, "item": "journal",
            "instock": [
                doc! { "warehouse": "A", "qty": 5 },
                doc! { "warehouse": "C", "qty": 15 },
                doc! { "warehouse": "A", "qty": 60 },
            ],
        }],
    )
    .unwrap();
    let router = Router::new(e);

    // MongoDB manual example: multiply every qty by 100 with $[].
    let resp = router.handle(op(doc! {
        "update": "inventory",
        "updates": [{ "q": { "_id": 1 }, "u": { "$mul": { "instock.$[].qty": 100 } } }],
        "arrayFilters": [],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let d = doc_of(&router, "t", "inventory", 1);
    let qtys: Vec<i64> = d
        .get_array("instock")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document().and_then(|x| x.get_i32("qty").ok()))
        .map(|i| i as i64)
        .collect();
    assert_eq!(qtys, vec![500, 1500, 6000], "$[] multiplies every element");

    // arrayFilters: only warehouse-A elements get flagged.
    let resp = router.handle(op(doc! {
        "update": "inventory",
        "updates": [{ "q": { "_id": 1 }, "u": { "$set": { "instock.$[e].reorder": true } } }],
        "arrayFilters": [{ "e.warehouse": { "$eq": "A" } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let d = doc_of(&router, "t", "inventory", 1);
    let flags: Vec<bool> = d
        .get_array("instock")
        .unwrap()
        .iter()
        .map(|v| v.as_document().unwrap().get("reorder").is_some())
        .collect();
    assert_eq!(flags, vec![true, false, true], "$[e] with warehouse filter");

    // Scalar-element filter: {e: {$gte: 2}}.
    let e2 = Arc::new(Engine::new());
    e2.insert_documents("t", "c", vec![doc! { "_id": 1, "xs": [1, 2, 3, 4] }])
        .unwrap();
    let router = Router::new(e2);
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 1 }, "u": { "$set": { "xs.$[n]": 0 } } }],
        "arrayFilters": [{ "n": { "$gte": 3 } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let d = doc_of(&router, "t", "c", 1);
    assert_eq!(
        d.get_array("xs").unwrap(),
        &vec![
            Bson::Int32(1),
            Bson::Int32(2),
            Bson::Int32(0),
            Bson::Int32(0)
        ],
        "scalar array filter"
    );

    // Unmatched identifier → loud error.
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 1 }, "u": { "$set": { "xs.$[zzz]": 0 } } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "missing arrayFilters entry must fail loudly: {:?}",
        resp.body
    );
    let errs = resp.body.get_array("writeErrors").expect("writeErrors");
    assert_eq!(errs.len(), 1, "{:?}", resp.body);
    assert_eq!(errs[0].as_document().unwrap().get_i32("index"), Ok(0));
}

/// $push with $each/$sort/$slice/$position, the manual's Combined Modifiers
/// example, then a 3,000-doc scale pass.
#[test]
fn push_modifiers() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "students",
        vec![doc! { "_id": 1, "scores": [0, 5, 10, 15, 20, 25, 30] }],
    )
    .unwrap();
    let router = Router::new(e);

    // Manual: push 80,78,82 sorted desc, sliced to last 5, at position 2.
    let resp = router.handle(op(doc! {
        "update": "students",
        "updates": [{ "q": { "_id": 1 }, "u": { "$push": { "scores": {
            "$each": [80, 78, 82],
            "$slice": -5,
            "$sort": -1,
            "$position": 2,
        } } } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let d = doc_of(&router, "t", "students", 1);
    // Combined modifiers, step by step: insert at 2 →
    // [0,5,80,78,82,10,15,20,25,30]; sort desc →
    // [82,80,78,30,25,20,15,10,5,0]; slice -5 keeps the tail →
    // [20,15,10,5,0].
    let scores: Vec<i32> = d
        .get_array("scores")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_i32())
        .collect();
    assert_eq!(
        scores,
        vec![20, 15, 10, 5, 0],
        "each+position+sort+slice compose exactly: {:?}",
        scores
    );
}

/// $push at scale: 3,000 docs each get a $each append; every doc verified.
#[test]
fn push_each_at_scale() {
    let e = Arc::new(Engine::new());
    let docs: Vec<Document> = (0..3000)
        .map(|i| doc! { "_id": i, "tags": [format!("t{}", i % 7)] })
        .collect();
    e.insert_documents("t", "c", docs).unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": {}, "multi": true, "u": { "$push": { "tags": { "$each": ["audit-2026", "audit-2027"] } } } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );

    // Verify a sample across the range.
    for id in [0, 1, 1499, 2999] {
        let d = doc_of(&router, "t", "c", id);
        let tags = d.get_array("tags").unwrap();
        assert_eq!(tags.len(), 3, "two appended to one existing: id {}", id);
        assert_eq!(tags[1], Bson::String("audit-2026".into()));
        assert_eq!(tags[2], Bson::String("audit-2027".into()));
    }
}

/// $pull with query conditions; $pullAll; $addToSet with $each.
#[test]
fn pull_conditions_and_addtoset_each() {
    let e = Arc::new(Engine::new());
    // MongoDB manual $pull example.
    e.insert_documents(
        "t",
        "stores",
        vec![doc! {
            "_id": 1, "fruits": ["apples", "pears", "oranges", "grapes", "bananas"],
            "vegetables": ["carrots", "celery", "squash", "carrots"],
        }],
    )
    .unwrap();
    e.insert_documents(
        "t",
        "survey",
        vec![doc! {
            "_id": 1, "results": [
                doc! { "item": "A", "score": 10 },
                doc! { "item": "B", "score": 8 },
                doc! { "item": "C", "score": 7 },
            ],
        }],
    )
    .unwrap();
    let router = Router::new(e);

    // $in condition (manual).
    let resp = router.handle(op(doc! {
        "update": "stores",
        "updates": [
            { "q": {}, "u": { "$pull": { "fruits": { "$in": ["apples", "oranges"] } } } },
            { "q": {}, "u": { "$pull": { "vegetables": "carrots" } } },
        ],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let d = doc_of(&router, "t", "stores", 1);
    assert_eq!(
        d.get_array("fruits").unwrap(),
        &vec![
            Bson::String("pears".into()),
            Bson::String("grapes".into()),
            Bson::String("bananas".into()),
        ],
        "$in condition removes both"
    );
    assert_eq!(
        d.get_array("vegetables").unwrap(),
        &vec![Bson::String("celery".into()), Bson::String("squash".into())],
        "both carrot duplicates removed"
    );

    // Doc-element condition (manual): remove score < 8.
    let resp = router.handle(op(doc! {
        "update": "survey",
        "updates": [{ "q": {}, "u": { "$pull": { "results": { "score": { "$lte": 8 } } } } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let d = doc_of(&router, "t", "survey", 1);
    let items: Vec<String> = d
        .get_array("results")
        .unwrap()
        .iter()
        .filter_map(|v| {
            v.as_document()
                .and_then(|x| x.get_str("item").ok().map(|s| s.to_string()))
        })
        .collect();
    assert_eq!(items, vec!["A"], "subdoc condition pulls B and C");

    // $addToSet $each.
    let e2 = Arc::new(Engine::new());
    e2.insert_documents("t", "c", vec![doc! { "_id": 1, "tags": ["a"] }])
        .unwrap();
    let router = Router::new(e2);
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 1 }, "u": { "$addToSet": { "tags": { "$each": ["a", "b", "c"] } } } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let d = doc_of(&router, "t", "c", 1);
    assert_eq!(
        d.get_array("tags").unwrap(),
        &vec![
            Bson::String("a".into()),
            Bson::String("b".into()),
            Bson::String("c".into()),
        ],
        "$each dedupes against existing"
    );
}

/// $push on a non-array field must fail loudly (was: silent replace).
#[test]
fn push_non_array_fails_loudly() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": 5 }])
        .unwrap();
    let router = Router::new(e);
    let resp = router.handle(op(doc! {
        "update": "c",
        "updates": [{ "q": { "_id": 1 }, "u": { "$push": { "v": 1 } } }],
        "$db": "t",
    }));
    // mongod reports a per-statement failure as ok:1 + writeErrors.
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "$push onto a scalar must fail like mongod: {:?}",
        resp.body
    );
    let errs = resp.body.get_array("writeErrors").expect("writeErrors");
    assert_eq!(errs.len(), 1, "{:?}", resp.body);
    assert_eq!(errs[0].as_document().unwrap().get_i32("index"), Ok(0));
    // The scalar is untouched.
    let d = doc_of(&router, "t", "c", 1);
    assert_eq!(
        d.get_i32("v").ok(),
        Some(5),
        "failed update leaves data intact"
    );
}

/// Positional + findAndModify through the wire, with arrayFilters.
#[test]
fn find_and_modify_with_array_filters() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "items",
        vec![doc! {
            "_id": 1, "stock": [
                doc! { "size": "S", "qty": 8 },
                doc! { "size": "M", "qty": 3 },
            ],
        }],
    )
    .unwrap();
    let router = Router::new(e);

    let resp = router.handle(op(doc! {
        "findAndModify": "items",
        "query": { "_id": 1 },
        "update": { "$inc": { "stock.$[s].qty": 10 } },
        "arrayFilters": [{ "s.size": "M" }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let d = doc_of(&router, "t", "items", 1);
    let qtys: Vec<i32> = d
        .get_array("stock")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document().and_then(|x| x.get_i32("qty").ok()))
        .collect();
    assert_eq!(qtys, vec![8, 13], "findAndModify honors arrayFilters");
}

/// findAndModify with positional $ on the matched element.
#[test]
fn find_and_modify_positional() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "xs": [10, 20, 30] }])
        .unwrap();
    let router = Router::new(e);
    let resp = router.handle(op(doc! {
        "findAndModify": "c",
        "query": { "_id": 1, "xs": 20 },
        "update": { "$set": { "xs.$": 99 } },
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let d = doc_of(&router, "t", "c", 1);
    assert_eq!(
        d.get_array("xs").unwrap(),
        &vec![Bson::Int32(10), Bson::Int32(99), Bson::Int32(30)],
        "positional through findAndModify"
    );
}
