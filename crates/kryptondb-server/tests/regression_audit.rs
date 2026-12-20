//! Router / aggregation / cursor regression tests for the audit findings.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn first_batch(resp: &Document) -> Vec<Bson> {
    match resp.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.clone(),
            _ => vec![],
        },
        _ => vec![],
    }
}

// Bug 7, $db / lsid first must still dispatch to find.
#[test]
fn dispatch_skips_metadata_keys() {
    let e = Arc::new(Engine::new());
    e.insert_documents("test", "c", vec![doc! {"_id": 1}, doc! {"_id": 2}])
        .unwrap();
    let r = Router::new(e);
    let resp = r.handle(op(doc! {"$db": "test", "find": "c", "filter": doc! {}}));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    assert_eq!(
        first_batch(&resp.body).len(),
        2,
        "$db-first find must return the 2 docs"
    );

    let resp2 = r.handle(op(doc! {"lsid": doc! {}, "find": "c", "filter": doc! {}}));
    assert_eq!(
        resp2.body.get("code"),
        Some(&Bson::Int32(40414)),
        "a command with no $db is an IDL parse error, not a default database"
    );
}

#[test]
fn find_min_max_bounds_are_applied_and_need_hint() {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents("test", "c", (0..10).map(|i| doc! { "n": i }).collect())
        .unwrap();
    engine
        .create_index("test", "c", &doc! { "n": 1_i32 })
        .unwrap();
    let router = Router::new(engine.clone());
    let resp = router.handle(op(doc! {
        "find": "c", "$db": "test", "filter": {},
        "hint": { "n": 1_i32 }, "min": { "n": 4_i32 }, "max": { "n": 7_i32 }
    }));
    let values: Vec<_> = first_batch(&resp.body)
        .iter()
        .map(|v| v.as_document().unwrap().get_i32("n").unwrap())
        .collect();
    assert_eq!(values, vec![4, 5, 6], "reply: {:?}", resp.body);

    let missing_hint = router.handle(op(doc! {
        "find": "c", "$db": "test", "filter": {}, "min": { "n": 4_i32 }
    }));
    assert_eq!(missing_hint.body.get_i32("code"), Ok(291));

    let inverted = router.handle(op(doc! {
        "find": "c", "$db": "test", "filter": {}, "hint": { "n": 1_i32 },
        "min": { "n": "after-numbers" }, "max": { "n": 10_i32 }
    }));
    assert_eq!(inverted.body.get_i32("code"), Ok(51175));
    assert_eq!(inverted.body.get_str("codeName"), Ok("Location51175"));

    engine
        .create_index("test", "c", &doc! { "n": -1_i32 })
        .unwrap();
    let descending = router.handle(op(doc! {
        "find": "c", "$db": "test", "filter": {}, "hint": { "n": -1_i32 },
        "min": { "n": 7_i32 }, "max": { "n": 4_i32 }
    }));
    let descending_values: Vec<_> = first_batch(&descending.body)
        .iter()
        .map(|v| v.as_document().unwrap().get_i32("n").unwrap())
        .collect();
    assert_eq!(descending_values, vec![7, 6, 5]);
}

// Bug 8, unknown command must be code 59, not ok:1.
#[test]
fn unknown_command_is_59() {
    let r = Router::new(Arc::new(Engine::new()));
    let resp = r.handle(op(doc! {"bogusCommandXYZ": 1, "$db": "test"}));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
    assert_eq!(resp.body.get("code"), Some(&Bson::Int32(59)));
    assert_eq!(
        resp.body.get("codeName"),
        Some(&Bson::String("CommandNotFound".into()))
    );
}

// mongod's registry accepts the all-lowercase spelling of a fixed set of
// commands (buildinfo, collstats, …). The alias carries its arguments under
// the alias key, and listCommands still lists only the canonical names.
#[test]
fn lowercase_command_spellings_answer_like_the_canonical_form() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "aliasdb",
        "t",
        vec![doc! {"_id": 1, "a": 1}, doc! {"_id": 2, "a": 2}],
    )
    .unwrap();
    let r = Router::new(e.clone());

    let buildinfo = r.handle(op(doc! {"buildInfo": 1, "$db": "admin"}));
    let buildinfo_lower = r.handle(op(doc! {"buildinfo": 1, "$db": "admin"}));
    assert_eq!(buildinfo.body.get("ok"), Some(&Bson::Double(1.0)));
    assert_eq!(buildinfo_lower.body.get("ok"), Some(&Bson::Double(1.0)));

    let dbstats = r.handle(op(doc! {"dbStats": "t", "$db": "aliasdb"}));
    let dbstats_lower = r.handle(op(doc! {"dbstats": "t", "$db": "aliasdb"}));
    assert_eq!(dbstats_lower.body.get("ok"), dbstats.body.get("ok"));
    assert_eq!(dbstats_lower.body.get("db"), dbstats.body.get("db"));

    let collstats_lower = r.handle(op(doc! {"collstats": "t", "$db": "aliasdb"}));
    assert_eq!(collstats_lower.body.get("ok"), Some(&Bson::Double(1.0)));
    // A count that fits is an Int32, the shape mongod answers with.
    assert_eq!(collstats_lower.body.get("count"), Some(&Bson::Int32(2)));

    let datasize_lower = r.handle(op(doc! {"datasize": "aliasdb.t", "$db": "aliasdb"}));
    assert_eq!(datasize_lower.body.get("ok"), Some(&Bson::Double(1.0)));

    let dbhash_lower = r.handle(op(doc! {"dbhash": 1, "$db": "aliasdb"}));
    assert_eq!(dbhash_lower.body.get("ok"), Some(&Bson::Double(1.0)));

    // mapReduce with an inline out, same body, both spellings.
    let mr_body = |name: &str| {
        doc! {
            name: "t",
            "$db": "aliasdb",
            "map": "function () { emit(this.a, 1); }",
            "reduce": "function (k, v) { return Array.sum(v); }",
            "out": {"inline": 1},
        }
    };
    let mr = r.handle(op(mr_body("mapReduce")));
    let mr_lower = r.handle(op(mr_body("mapreduce")));
    assert_eq!(mr.body.get("ok"), Some(&Bson::Double(1.0)));
    assert_eq!(mr_lower.body.get("ok"), Some(&Bson::Double(1.0)));

    let poolsync = r.handle(op(doc! {"connPoolSync": 1, "$db": "admin"}));
    let poolsync_lower = r.handle(op(doc! {"connpoolsync": 1, "$db": "admin"}));
    assert_eq!(poolsync.body.get("ok"), Some(&Bson::Double(1.0)));
    assert_eq!(poolsync_lower.body.get("ok"), Some(&Bson::Double(1.0)));

    // mongod answers flushRouterConfig with 203 on a standalone.
    let flush = r.handle(op(doc! {"flushRouterConfig": 1, "$db": "admin"}));
    let flush_lower = r.handle(op(doc! {"flushrouterconfig": 1, "$db": "admin"}));
    for resp in [&flush, &flush_lower] {
        assert_eq!(resp.body.get("code"), Some(&Bson::Int32(203)));
        assert_eq!(
            resp.body.get("errmsg"),
            Some(&Bson::String("Sharding is not enabled".into()))
        );
    }

    // listCommands still lists only the canonical names.
    let cmds = r.handle(op(doc! {"listCommands": 1, "$db": "admin"}));
    let names = cmds
        .body
        .get_document("commands")
        .map(|c| c.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    assert!(names.contains(&"buildInfo".to_string()));
    assert!(!names.contains(&"buildinfo".to_string()));
}

// Bug 4, real $group with accumulators.
#[test]
fn group_by_field_with_sum_and_count() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "test",
        "g",
        vec![
            doc! {"_id": 1, "cat": "a", "x": 10},
            doc! {"_id": 2, "cat": "a", "x": 20},
            doc! {"_id": 3, "cat": "b", "x": 5},
        ],
    )
    .unwrap();
    let r = Router::new(e);
    let agg = doc! {
        "aggregate": "g",
        "pipeline": [
            {"$group": {"_id": "$cat", "total": {"$sum": "$x"}, "n": {"$sum": 1}}},
        ],
        "$db": "test"
    };
    let resp = r.handle(op(agg));
    let batch = first_batch(&resp.body);
    assert_eq!(batch.len(), 2, "group by cat must produce 2 groups");
    let mut by_cat = std::collections::HashMap::new();
    for b in batch {
        if let Bson::Document(d) = b {
            // mongod keeps Int32 when every $sum operand is Int32; read
            // both widths.
            let as_i64_any = |v: &Bson| match v {
                Bson::Int32(i) => *i as i64,
                Bson::Int64(i) => *i,
                other => panic!("expected integer, got {other:?}"),
            };
            by_cat.insert(
                d.get("_id").unwrap().as_str().unwrap().to_string(),
                (
                    as_i64_any(d.get("total").unwrap()),
                    as_i64_any(d.get("n").unwrap()),
                ),
            );
        }
    }
    assert_eq!(by_cat.get("a"), Some(&(30, 2)), "cat a: sum=30 n=2");
    assert_eq!(by_cat.get("b"), Some(&(5, 1)), "cat b: sum=5 n=1");

    // _id:null group on all docs -> one bucket.
    let agg2 = doc! {
        "aggregate": "g",
        "pipeline": [
            {"$group": {"_id": Bson::Null, "total": {"$sum": "$x"}}},
        ],
        "$db": "test"
    };
    let resp2 = r.handle(op(agg2));
    let batch2 = first_batch(&resp2.body);
    assert_eq!(batch2.len(), 1);
    if let Bson::Document(d) = &batch2[0] {
        let total = match d.get("total") {
            Some(Bson::Int32(i)) => *i as i64,
            Some(Bson::Int64(i)) => *i,
            other => panic!("total is an integer, got {other:?}"),
        };
        assert_eq!(total, 35);
        assert_eq!(d.get("_id"), Some(&Bson::Null));
    }
}

// Bug 5, drop collection via router must actually remove data.
#[test]
fn drop_collection_via_router() {
    let e = Arc::new(Engine::new());
    e.insert_documents("test", "c", vec![doc! {"_id": 1}])
        .unwrap();
    let r = Router::new(e.clone());
    let resp = r.handle(op(doc! {"drop": "c", "$db": "test"}));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    assert_eq!(resp.body.get("dropped"), Some(&Bson::Boolean(true)));
    assert_eq!(
        e.count_documents("test", "c").unwrap_or(0),
        0,
        "collection must be gone after router drop"
    );
}

// Bug 10, sort+limit via handle_find (server path: engine then apply_sort).
#[test]
fn server_sort_limit() {
    let e = Arc::new(Engine::new());
    let docs: Vec<_> = (1..=100).map(|i| doc! {"_id": i, "score": i}).collect();
    e.insert_documents("test", "c", docs).unwrap();
    let r = Router::new(e);
    let resp = r.handle(op(doc! {"find": "c", "filter": doc! {}, "sort": doc! {"score": -1}, "limit": 5, "$db": "test"}));
    let batch = first_batch(&resp.body);
    let scores: Vec<i64> = batch
        .iter()
        .map(|v| {
            if let Bson::Document(d) = v {
                d.get("score")
                    .map(|s| s.as_i32().unwrap_or(0) as i64)
                    .unwrap_or(0)
            } else {
                0
            }
        })
        .collect();
    assert_eq!(
        scores,
        vec![100, 99, 98, 97, 96],
        "server top-5 must be 100..96"
    );
}

// findAndModify: single-document atomic update, delete and upsert.
#[test]
fn find_and_modify_round_trip() {
    let e = Arc::new(Engine::new());
    e.insert_documents("test", "c", vec![doc! {"_id": 1, "v": 1}])
        .unwrap();
    let r = Router::new(e.clone());
    let resp = r.handle(op(doc! {
        "findAndModify": "c",
        "query": {"_id": 1},
        "update": {"$inc": {"v": 1}},
        "new": true,
        "$db": "test",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let v = resp
        .body
        .get_document("value")
        .unwrap()
        .get_i32("v")
        .unwrap();
    assert_eq!(v, 2);
    let leo = resp.body.get_document("lastErrorObject").unwrap();
    assert_eq!(leo.get_i32("n").unwrap(), 1);
    assert!(leo.get_bool("updatedExisting").unwrap());

    // Projection on the returned document.
    let resp = r.handle(op(doc! {
        "findAndModify": "c",
        "query": {"_id": 1},
        "fields": {"v": 1, "_id": 0},
        "remove": true,
        "$db": "test",
    }));
    let value = resp.body.get_document("value").unwrap();
    assert!(value.get("_id").is_none());
    assert_eq!(value.get_i32("v").unwrap(), 2);
    assert_eq!(e.count_documents("test", "c").unwrap_or(0), 0);

    // Upsert reports the new _id and returns the post-image only with new:true.
    let resp = r.handle(op(doc! {
        "findAndModify": "c",
        "query": {"k": "new"},
        "update": {"$set": {"v": 7}, "$setOnInsert": {"fresh": true}},
        "upsert": true,
        "new": true,
        "$db": "test",
    }));
    let leo = resp.body.get_document("lastErrorObject").unwrap();
    assert!(leo.get("upserted").is_some());
    assert!(!leo.get_bool("updatedExisting").unwrap());
    let value = resp.body.get_document("value").unwrap();
    assert_eq!(value.get_i32("v").unwrap(), 7);
    assert!(value.get_bool("fresh").unwrap());
}

#[test]
fn invalid_query_is_bad_value_not_empty_result() {
    let e = Arc::new(Engine::new());
    e.insert_documents("test", "c", vec![doc! {"_id": 1}])
        .unwrap();
    let r = Router::new(e);
    for cmd in [
        doc! {"find": "c", "filter": {"v": {"$bogus": 1}}, "$db": "test"},
        doc! {"find": "c", "filter": {}, "sort": {"v": 2}, "$db": "test"},
    ] {
        let resp = r.handle(op(cmd.clone()));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(0.0)),
            "command {:?} must fail",
            cmd
        );
        assert_eq!(resp.body.get("code"), Some(&Bson::Int32(2)));
        assert_eq!(
            resp.body.get("codeName"),
            Some(&Bson::String("BadValue".into()))
        );
    }

    // A projection that mixes inclusion and exclusion is refused with
    // mongod's own Location31254, naming the field that broke the mode.
    let mixed = r.handle(op(
        doc! {"find": "c", "filter": {}, "projection": {"a": 1, "b": 0}, "$db": "test"},
    ));
    assert_eq!(mixed.body.get("code"), Some(&Bson::Int32(31254)));
    assert_eq!(
        mixed.body.get("codeName"),
        Some(&Bson::String("Location31254".into()))
    );

    // A failing update STATEMENT is a per-statement write error: the
    // command itself succeeds (mongod's update command contract).
    let resp = r.handle(op(doc! {
        "update": "c",
        "updates": [{"q": {}, "u": {"$bogus": {"v": 1}}}],
        "$db": "test",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let errs = resp.body.get_array("writeErrors").expect("writeErrors");
    assert_eq!(errs.len(), 1, "{:?}", resp.body);
    let err = errs[0].as_document().unwrap();
    // mongod refuses an unknown modifier while it parses the update,
    // with code 9 and its own words (probed 9.0.9).
    assert_eq!(err.get("code"), Some(&Bson::Int32(9)), "{err:?}");
    assert_eq!(
        err.get("errmsg"),
        Some(&Bson::String(
            "Unknown modifier: $bogus. Expected a valid update modifier or pipeline-style update specified as an array"
                .to_string(),
        ))
    );
    // mongod's writeErrors carry no codeName (probed 9.0.9).
    assert_eq!(err.get("codeName"), None);
}

#[test]
fn find_limit_zero_paginates_all_docs() {
    let e = Arc::new(Engine::new());
    let docs: Vec<_> = (0..250).map(|i| doc! {"_id": i}).collect();
    e.insert_documents("test", "c", docs).unwrap();
    let r = Router::new(e);
    let resp = r.handle(op(doc! {
        "find": "c", "filter": {}, "limit": 0, "batchSize": 100, "$db": "test"
    }));
    let cursor = resp.body.get_document("cursor").unwrap();
    assert_eq!(cursor.get_array("firstBatch").unwrap().len(), 100);
    let mut id = cursor.get_i64("id").unwrap();
    assert!(id > 0);
    let mut total = 100;
    while id != 0 {
        let resp = r.handle(op(doc! {"getMore": id, "batchSize": 100, "$db": "test"}));
        let cursor = resp.body.get_document("cursor").unwrap();
        total += cursor.get_array("nextBatch").unwrap().len();
        id = cursor.get_i64("id").unwrap();
    }
    assert_eq!(total, 250, "limit:0 must return every matching document");
}

#[test]
fn change_stream_applies_match_and_projection() {
    let e = Arc::new(Engine::new());
    e.insert_documents("test", "c", vec![doc! {"_id": 0}])
        .unwrap();
    let r = Router::new(e.clone());
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [
            {"$changeStream": {}},
            {"$match": {"operationType": "insert"}},
            {"$project": {"operationType": 1, "documentKey": 1}},
        ],
        "$db": "test"
    }));
    let id = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get_i64("id")
        .unwrap();
    assert!(id > 0);
    e.insert_documents("test", "c", vec![doc! {"_id": 1}])
        .unwrap();
    e.delete_documents("test", "c", &doc! {"_id": 1}, None)
        .unwrap();
    let resp = r.handle(op(doc! {"getMore": id, "batchSize": 10, "$db": "test"}));
    let batch = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("nextBatch")
        .unwrap()
        .clone();
    assert_eq!(batch.len(), 1, "$match must drop the delete event");
    let ev = batch[0].as_document().unwrap();
    assert_eq!(ev.get_str("operationType").unwrap(), "insert");
    assert!(
        ev.get("fullDocument").is_none(),
        "$project must trim fields"
    );
    assert_eq!(
        ev.get_document("documentKey")
            .unwrap()
            .get_i32("_id")
            .unwrap(),
        1
    );
}

// Bug 9, CursorStore TTL and cap.
#[test]
fn cursor_ttl_and_cap() {
    use kryptondb_server::commands::crud::CursorStore;
    use std::time::Duration;

    let store = CursorStore::with_limits(Duration::from_millis(50), 2);
    let id1 = store.store(vec![doc! {"_id": 1}]);
    let _id2 = store.store(vec![doc! {"_id": 2}]);
    std::thread::sleep(Duration::from_millis(70));
    store.reap_expired();
    assert!(store.is_empty(), "expired cursors must be reaped");

    // Cap: a third store while two cursors are LIVE is refused. The store
    // used to evict the oldest, which ended another client's iteration
    // without a word; now the caller is told (and can retry), and every
    // open cursor keeps working.
    let store2 = CursorStore::with_limits(Duration::from_secs(600), 2);
    let a = store2
        .store(vec![doc! {"_id": 10}])
        .expect("first cursor fits");
    std::thread::sleep(Duration::from_millis(5));
    let b = store2
        .store(vec![doc! {"_id": 11}])
        .expect("second cursor fits");
    std::thread::sleep(Duration::from_millis(5));
    let c = store2.store(vec![doc! {"_id": 12}]);
    assert!(c.is_none(), "a store at its cap must refuse, not evict");
    assert_eq!(
        store2.len(),
        2,
        "the refusal must leave the store as it was"
    );
    assert!(
        store2.get_more(a, 10).is_some(),
        "cursor 'a' must survive another client's refusal"
    );
    assert!(
        store2.get_more(b, 10).is_some(),
        "cursor 'b' must survive another client's refusal"
    );
    let _ = id1;
}

#[test]
fn wire_rejects_id_mutation_with_code_66() {
    let e = Arc::new(Engine::new());
    e.insert_documents("test", "c", vec![doc! {"_id": 1, "v": 1}])
        .unwrap();
    let r = Router::new(e.clone());

    // A write that changes the `_id` is refused. A write that carries the
    // value the `_id` ALREADY holds is not a change, and mongod accepts it
    // (measured on 9.0.9): it is tested on its own below.
    for update in [
        doc! {"$unset": {"_id": ""}},
        doc! {"$rename": {"_id": "moved"}},
    ] {
        let resp = r.handle(op(doc! {
            "update": "c",
            "updates": [{"q": {"_id": 1}, "u": update}],
            "$db": "test",
        }));
        // mongod reports a failing statement in writeErrors.
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "{:?}",
            resp.body
        );
        let errs = resp.body.get_array("writeErrors").expect("writeErrors");
        assert_eq!(errs.len(), 1, "{:?}", resp.body);
        let err = errs[0].as_document().unwrap();
        assert_eq!(err.get("code"), Some(&Bson::Int32(66)), "{err:?}");
        // mongod's writeErrors carry no codeName (probed 9.0.9).
        assert_eq!(err.get("codeName"), None);
    }

    for command in [
        doc! {"findAndModify": "c", "query": {"_id": 1}, "update": {"$unset": {"_id": ""}}, "$db": "test"},
        doc! {"findAndModify": "c", "query": {"_id": 1}, "update": {"$rename": {"_id": "moved"}}, "$db": "test"},
    ] {
        let resp = r.handle(op(command));
        assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
        assert_eq!(resp.body.get("code"), Some(&Bson::Int32(66)));
    }

    // The same value is not a mutation: mongod accepts the write and the
    // document keeps its `_id`.
    let resp = r.handle(op(doc! {
        "update": "c",
        "updates": [{"q": {"_id": 1}, "u": {"$set": {"_id": 1}}}],
        "$db": "test",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    assert!(
        resp.body.get("writeErrors").is_none(),
        "a write of the value the _id already holds must not be refused: {:?}",
        resp.body
    );

    let docs = e
        .find_documents("test", "c", Some(&doc! {"_id": 1}), None, None)
        .unwrap();
    assert_eq!(
        docs.len(),
        1,
        "rejected update must leave the document intact"
    );
    assert_eq!(docs[0].get_i32("_id").unwrap(), 1);
    assert_eq!(docs[0].get_i32("v").unwrap(), 1);
}

#[test]
fn wire_upsert_reply_matches_mongodb_counts() {
    let e = Arc::new(Engine::new());
    e.insert_documents("test", "c", vec![doc! {"_id": 1, "v": 1}])
        .unwrap();
    let r = Router::new(e.clone());

    // Matched update: n counts the match, nModified counts the modification.
    let matched = r.handle(op(doc! {
        "update": "c",
        "updates": [{"q": {"_id": 1}, "u": {"$inc": {"v": 1}}}],
        "$db": "test",
    }));
    assert_eq!(matched.body.get("n"), Some(&Bson::Int32(1)));
    assert_eq!(matched.body.get("nModified"), Some(&Bson::Int32(1)));
    assert!(matched.body.get("upserted").is_none());

    // Insert-by-upsert: n=1, nModified=0, one upserted entry at index 0.
    let upserted = r.handle(op(doc! {
        "update": "c",
        "updates": [{
            "q": {"k": "new"},
            "u": {"$set": {"v": 7}, "$setOnInsert": {"created": true}},
            "upsert": true,
        }],
        "$db": "test",
    }));
    assert_eq!(upserted.body.get("n"), Some(&Bson::Int32(1)));
    assert_eq!(upserted.body.get("nModified"), Some(&Bson::Int32(0)));
    let entries = upserted.body.get_array("upserted").unwrap();
    assert_eq!(entries.len(), 1);
    let entry = entries[0].as_document().unwrap();
    assert_eq!(entry.get_i32("index").unwrap(), 0);
    let new_id = entry.get("_id").unwrap().clone();
    let created = e
        .find_documents("test", "c", Some(&doc! {"_id": new_id}), None, None)
        .unwrap();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].get_i32("v").unwrap(), 7);
    assert!(created[0].get_bool("created").unwrap());

    // updateMany: n is matched, nModified is changed; no upserted entry.
    e.insert_documents(
        "test",
        "c",
        vec![
            doc! {"_id": 10, "g": 1, "v": 1},
            doc! {"_id": 11, "g": 1, "v": 1},
            doc! {"_id": 12, "g": 1, "v": 1},
        ],
    )
    .unwrap();
    let many = r.handle(op(doc! {
        "update": "c",
        "updates": [{"q": {"g": 1}, "u": {"$inc": {"v": 1}}, "multi": true}],
        "$db": "test",
    }));
    assert_eq!(many.body.get("n"), Some(&Bson::Int32(3)));
    assert_eq!(many.body.get("nModified"), Some(&Bson::Int32(3)));
    assert!(many.body.get("upserted").is_none());

    // multi:true inserts at most one document when nothing matches, and still
    // reports n=1 / nModified=0 with the inserted id.
    let many_up = r.handle(op(doc! {
        "update": "c",
        "updates": [{
            "q": {"k": "many-upsert"},
            "u": {"$set": {"v": 8}},
            "multi": true,
            "upsert": true,
        }],
        "$db": "test",
    }));
    assert_eq!(many_up.body.get("n"), Some(&Bson::Int32(1)));
    assert_eq!(many_up.body.get("nModified"), Some(&Bson::Int32(0)));
    assert_eq!(
        many_up.body.get_array("upserted").unwrap()[0]
            .as_document()
            .unwrap()
            .get_i32("index")
            .unwrap(),
        0
    );

    // The upserted index is the index within the updates array, not a counter
    // of successful upserts.
    let mixed = r.handle(op(doc! {
        "update": "c",
        "updates": [
            {"q": {"_id": 1}, "u": {"$inc": {"v": 1}}},
            {"q": {"k": "second-upsert"}, "u": {"$set": {"v": 5}}, "upsert": true},
        ],
        "$db": "test",
    }));
    assert_eq!(mixed.body.get("n"), Some(&Bson::Int32(2)));
    assert_eq!(mixed.body.get("nModified"), Some(&Bson::Int32(1)));
    assert_eq!(
        mixed.body.get_array("upserted").unwrap()[0]
            .as_document()
            .unwrap()
            .get_i32("index")
            .unwrap(),
        1
    );

    // findAndModify keeps its own reply shape but reports the same semantics.
    let fam = r.handle(op(doc! {
        "findAndModify": "c",
        "query": {"_id": 1},
        "update": {"$inc": {"v": 1}},
        "new": true,
        "$db": "test",
    }));
    let leo = fam.body.get_document("lastErrorObject").unwrap();
    assert_eq!(leo.get_i32("n").unwrap(), 1);
    assert!(leo.get_bool("updatedExisting").unwrap());
    assert_eq!(
        fam.body
            .get_document("value")
            .unwrap()
            .get_i32("v")
            .unwrap(),
        4
    );

    let fam_upsert = r.handle(op(doc! {
        "findAndModify": "c",
        "query": {"k": "fam"},
        "update": {"$set": {"v": 9}},
        "upsert": true,
        "new": true,
        "$db": "test",
    }));
    let leo = fam_upsert.body.get_document("lastErrorObject").unwrap();
    assert_eq!(leo.get_i32("n").unwrap(), 1);
    assert!(!leo.get_bool("updatedExisting").unwrap());
    assert!(leo.get("_id").is_some() || leo.get("upserted").is_some());
    assert_eq!(
        fam_upsert
            .body
            .get_document("value")
            .unwrap()
            .get_i32("v")
            .unwrap(),
        9
    );
}

// mongod strips a top-level $comment (of ANY value type) before matching,
// including inside $and/$nor clauses, and names the unknown operators with
// its own errmsgs (probed 9.0.9).
#[test]
fn top_level_comment_is_stripped_and_unknown_operators_are_named_like_mongod() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "test",
        "cm",
        vec![doc! {"_id": 1, "a": 1}, doc! {"_id": 2, "a": 2}],
    )
    .unwrap();
    let r = Router::new(e);

    let ids = |filter: Document| {
        let resp = r.handle(op(doc! {"find": "cm", "filter": filter, "$db": "test"}));
        first_batch(&resp.body)
            .into_iter()
            .filter_map(|v| v.as_document().map(|d| d.get_i32("_id").unwrap()))
            .collect::<Vec<_>>()
    };

    assert_eq!(ids(doc! {"a": 1, "$comment": "hello"}), vec![1]);
    assert_eq!(ids(doc! {"$comment": 42}), vec![1, 2]);
    assert_eq!(
        ids(doc! {"$and": [doc! {"a": 1}, doc! {"$comment": "x"}]}),
        vec![1]
    );
    // A $comment-only clause becomes {}, it matches every document, so a
    // $nor carrying one answers nothing (probed 9.0.9).
    assert_eq!(
        ids(doc! {"$nor": [doc! {"a": 2}, doc! {"$comment": "x"}]}),
        Vec::<i32>::new()
    );

    let err = |filter: Document| {
        let resp = r.handle(op(doc! {"find": "cm", "filter": filter, "$db": "test"}));
        (
            resp.body.get_i32("code").unwrap_or(-1),
            resp.body.get_str("errmsg").unwrap_or_default().to_string(),
        )
    };

    let (code, msg) = err(doc! {"a": doc! {"$comment": 1}});
    assert_eq!(code, 2);
    assert_eq!(msg, "unknown operator: $comment");

    let (code, msg) = err(doc! {"a": doc! {"$bogus": 1}});
    assert_eq!(code, 2);
    assert_eq!(msg, "unknown operator: $bogus");

    let (code, msg) = err(doc! {"$bogus": 1});
    assert_eq!(code, 2);
    assert_eq!(
        msg,
        "unknown top level operator: $bogus. If you have a field name that starts with a '$' \
         symbol, consider using $getField or $setField."
    );
}

// mongod's regex surface: `u` is a legal $options flag (PCRE's UTF mode),
// the inline (?u)/(?-u) spellings are unrecognized group openings (51091),
// and PCRE's (?'name'…) named-group spelling is accepted. A bad flag is
// 51108, whose assertion text carries a leading space (probed 9.0.9).
#[test]
fn query_regex_flags_and_spellings_match_mongod() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "test",
        "rx",
        vec![doc! {"_id": 1, "s": "abc"}, doc! {"_id": 2, "s": "ABC"}],
    )
    .unwrap();
    let r = Router::new(e);

    let ids = |filter: Document| {
        let resp = r.handle(op(doc! {"find": "rx", "filter": filter, "$db": "test"}));
        first_batch(&resp.body)
            .into_iter()
            .filter_map(|v| v.as_document().map(|d| d.get_i32("_id").unwrap()))
            .collect::<Vec<_>>()
    };
    let err = |filter: Document| {
        let resp = r.handle(op(doc! {"find": "rx", "filter": filter, "$db": "test"}));
        (
            resp.body.get_i32("code").unwrap_or(-1),
            resp.body
                .get_str("codeName")
                .unwrap_or_default()
                .to_string(),
            resp.body.get_str("errmsg").unwrap_or_default().to_string(),
        )
    };

    // u in the options, alone and combined.
    assert_eq!(
        ids(doc! {"s": doc! {"$regex": "abc", "$options": "u"}}),
        vec![1]
    );
    assert_eq!(
        ids(doc! {"s": doc! {"$regex": "abc", "$options": "iu"}}),
        vec![1, 2]
    );
    assert_eq!(
        ids(doc! {"s": doc! {"$regex": "abc", "$options": "ux"}}),
        vec![1]
    );

    // Inline (?u) and (?-u): mongod's unrecognized-group assertion.
    let (code, name, msg) = err(doc! {"s": doc! {"$regex": "(?u)abc"}});
    assert_eq!(code, 51091);
    assert_eq!(name, "Location51091");
    assert_eq!(
        msg,
        "Regular expression is invalid: unrecognized character after (? or (?-"
    );
    let (code, _, msg) = err(doc! {"s": doc! {"$regex": "(?-u)abc"}});
    assert_eq!(code, 51091);
    assert_eq!(
        msg,
        "Regular expression is invalid: unrecognized character after (? or (?-"
    );

    // PCRE's named-group spelling compiles and matches.
    assert_eq!(ids(doc! {"s": doc! {"$regex": "(?'n'abc)"}}), vec![1]);

    // A bad flag: 51108, leading space in the text.
    let (code, name, msg) = err(doc! {"s": doc! {"$regex": "abc", "$options": "q"}});
    assert_eq!(code, 51108);
    assert_eq!(name, "Location51108");
    assert_eq!(msg, " invalid flag in regex options: q");
}

// mongod's `$type` argument check: the codes are BadValue for an unknown
// code or alias, TypeMismatch for an argument that is neither a number nor
// a string, and FailedToParse for an empty type list, which names the
// field it applies to (probed 9.0.9).
#[test]
fn type_arguments_are_validated_the_way_mongod_validates_them() {
    let e = Arc::new(Engine::new());
    e.insert_documents("test", "ty", vec![doc! {"_id": 1, "a": 1}])
        .unwrap();
    let r = Router::new(e);

    let err = |filter: Document| {
        let resp = r.handle(op(doc! {"find": "ty", "filter": filter, "$db": "test"}));
        (
            resp.body.get_i32("code").unwrap_or(-1),
            resp.body.get_str("errmsg").unwrap_or_default().to_string(),
        )
    };
    let ok = |filter: Document| {
        let resp = r.handle(op(doc! {"find": "ty", "filter": filter, "$db": "test"}));
        resp.body.get_f64("ok").unwrap()
    };

    // An invalid numerical code is a BadValue.
    let (code, msg) = err(doc! {"a": doc! {"$type": 99}});
    assert_eq!(code, 2);
    assert_eq!(msg, "Invalid numerical type code: 99");
    let (code, msg) = err(doc! {"a": doc! {"$type": 0}});
    assert_eq!(code, 2);
    assert_eq!(
        msg,
        "Invalid numerical type code: 0. Instead use {$exists:false}."
    );
    let (code, msg) = err(doc! {"a": doc! {"$type": "nosuch"}});
    assert_eq!(code, 2);
    assert_eq!(msg, "Unknown type name alias: nosuch");

    // An argument that is neither a number nor a string is a type
    // mismatch.
    let (code, msg) = err(doc! {"a": doc! {"$type": true}});
    assert_eq!(code, 14);
    assert_eq!(msg, "type must be represented as a number or a string");

    // An empty type list fails to parse, and names the field it applies
    // to, the field inside an $elemMatch, and "(None)" for the
    // operator form.
    let (code, msg) = err(doc! {"a": doc! {"$type": []}});
    assert_eq!(code, 9);
    assert_eq!(msg, "a must match at least one type");
    let (code, msg) = err(doc! {"a": doc! {"$elemMatch": doc! {"b": doc! {"$type": []}}}});
    assert_eq!(code, 9);
    assert_eq!(msg, "b must match at least one type");
    let (code, msg) = err(doc! {"a": doc! {"$elemMatch": doc! {"$type": []}}});
    assert_eq!(code, 9);
    assert_eq!(msg, "(None) must match at least one type");
    let (code, msg) = err(doc! {"a": doc! {"$not": doc! {"$type": []}}});
    assert_eq!(code, 9);
    assert_eq!(msg, "a must match at least one type");

    // The legal arguments are accepted.
    assert_eq!(ok(doc! {"a": doc! {"$type": 1}}), 1.0);
    assert_eq!(ok(doc! {"a": doc! {"$type": "number"}}), 1.0);
    assert_eq!(ok(doc! {"a": doc! {"$type": [1, "string"]}}), 1.0);
    assert_eq!(ok(doc! {"a": doc! {"$type": 2.0}}), 1.0);
}

// mongod's `$all`: the FIRST element decides the mode. An `$elemMatch`
// clause first means every clause is one ("$all/$elemMatch has to be
// consistent" otherwise), and a plain value first means every element is
// a value, a document whose first field is a query operator is refused
// ("no $ expressions in $all"). An empty `$all` is legal and matches
// nothing (probed 9.0.9).
#[test]
fn all_takes_mongods_elements_and_each_clause_finds_its_own() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "test",
        "al",
        vec![
            doc! {"_id": 1, "a": [{"x": 1}, 2]},
            doc! {"_id": 2, "a": [1, 2]},
        ],
    )
    .unwrap();
    let r = Router::new(e);

    let ids = |filter: Document| {
        let resp = r.handle(op(doc! {"find": "al", "filter": filter, "$db": "test"}));
        first_batch(&resp.body)
            .into_iter()
            .filter_map(|v| v.as_document().map(|d| d.get_i32("_id").unwrap()))
            .collect::<Vec<_>>()
    };
    let err = |filter: Document| {
        let resp = r.handle(op(doc! {"find": "al", "filter": filter, "$db": "test"}));
        (
            resp.body.get_i32("code").unwrap_or(-1),
            resp.body.get_str("errmsg").unwrap_or_default().to_string(),
        )
    };

    // An empty $all matches nothing.
    assert_eq!(ids(doc! {"a": doc! {"$all": []}}), Vec::<i32>::new());

    // A plain value first: the elements are values, and a document is
    // matched by exact equality.
    assert_eq!(ids(doc! {"a": doc! {"$all": [1, 2]}}), vec![2]);
    assert_eq!(ids(doc! {"a": doc! {"$all": [{"x": 1}]}}), vec![1]);

    // An $elemMatch clause first: every clause is one, and each clause
    // may be satisfied by a different element of the array.
    assert_eq!(
        ids(doc! {"a": doc! {"$all": [
            doc! {"$elemMatch": doc! {"x": 1}},
            doc! {"$elemMatch": doc! {"$eq": 2}},
        ]}}),
        vec![1]
    );

    // The mode is fixed by the first element.
    let (code, msg) = err(doc! {"a": doc! {"$all": [doc! {"$elemMatch": doc! {"x": 1}}, 3]}});
    assert_eq!(code, 2);
    assert_eq!(msg, "$all/$elemMatch has to be consistent");
    let (code, msg) = err(doc! {"a": doc! {"$all": [3, doc! {"$elemMatch": doc! {"x": 1}}]}});
    assert_eq!(code, 2);
    assert_eq!(msg, "no $ expressions in $all");
    let (code, msg) = err(doc! {"a": doc! {"$all": [doc! {"$gt": 1}]}});
    assert_eq!(code, 2);
    assert_eq!(msg, "no $ expressions in $all");
    let (code, msg) = err(doc! {"a": doc! {"$all": "notarray"}});
    assert_eq!(code, 2);
    assert_eq!(msg, "$all needs an array");
}

// mongod reads `$not`'s argument as an operator document: a field name
// in it is an unknown operator, an empty object is refused, and a
// top-level `$not` is mongod's "unknown top level operator" (probed
// 9.0.9).
#[test]
fn not_reads_mongods_argument() {
    let e = Arc::new(Engine::new());
    e.insert_documents("test", "nt", vec![doc! {"_id": 1, "a": 1}])
        .unwrap();
    let r = Router::new(e);

    let err = |filter: Document| {
        let resp = r.handle(op(doc! {"find": "nt", "filter": filter, "$db": "test"}));
        (
            resp.body.get_i32("code").unwrap_or(-1),
            resp.body.get_str("errmsg").unwrap_or_default().to_string(),
        )
    };

    let (code, msg) = err(doc! {"a": doc! {"$not": doc! {"b": 1}}});
    assert_eq!(code, 2);
    assert_eq!(msg, "unknown operator: b");
    let (code, msg) = err(doc! {"a": doc! {"$not": doc! {"$gt": 1, "x": 2}}});
    assert_eq!(code, 2);
    assert_eq!(msg, "unknown operator: x");
    let (code, msg) = err(doc! {"a": doc! {"$not": doc! {}}});
    assert_eq!(code, 2);
    assert_eq!(msg, "$not argument must be a non-empty object");
    let (code, msg) = err(doc! {"a": doc! {"$not": "x"}});
    assert_eq!(code, 2);
    assert_eq!(msg, "$not argument must be a regex or an object");
    let (code, msg) = err(doc! {"$not": doc! {"a": 1}});
    assert_eq!(code, 2);
    assert_eq!(
        msg,
        "unknown top level operator: $not. If you are trying to negate an entire expression, \
         use $nor."
    );
}

// A $-prefixed element under `$in`/`$nin` is refused by name (probed
// 9.0.9).
#[test]
fn a_dollar_element_under_in_is_refused_by_name() {
    let e = Arc::new(Engine::new());
    e.insert_documents("test", "in", vec![doc! {"_id": 1, "a": 1}])
        .unwrap();
    let r = Router::new(e);

    let err = |filter: Document| {
        let resp = r.handle(op(doc! {"find": "in", "filter": filter, "$db": "test"}));
        (
            resp.body.get_i32("code").unwrap_or(-1),
            resp.body.get_str("errmsg").unwrap_or_default().to_string(),
        )
    };

    let (code, msg) = err(doc! {"a": doc! {"$in": [doc! {"$gt": 1}]}});
    assert_eq!(code, 2);
    assert_eq!(msg, "cannot nest $ under $in");
    let (code, msg) = err(doc! {"a": doc! {"$nin": [doc! {"$gt": 1}]}});
    assert_eq!(code, 2);
    assert_eq!(msg, "cannot nest $ under $in");
}

// mongod's $and/$or/$nor argument messages: an empty array, an entry that
// is not an object, and an argument that is not an array (probed 9.0.9).
#[test]
fn and_or_nor_answer_with_mongods_argument_messages() {
    let e = Arc::new(Engine::new());
    e.insert_documents("test", "ao", vec![doc! {"_id": 1, "a": 1}])
        .unwrap();
    let r = Router::new(e);

    let err = |filter: Document| {
        let resp = r.handle(op(doc! {"find": "ao", "filter": filter, "$db": "test"}));
        (
            resp.body.get_i32("code").unwrap_or(-1),
            resp.body.get_str("errmsg").unwrap_or_default().to_string(),
        )
    };

    for op in ["$and", "$or", "$nor"] {
        let mut empty = Document::new();
        empty.insert(op, Bson::Array(Vec::new()));
        let (code, msg) = err(empty);
        assert_eq!(code, 2);
        assert_eq!(msg, format!("{op} argument must be a non-empty array"));

        let mut entry = Document::new();
        entry.insert(op, Bson::Array(vec![Bson::Int32(1)]));
        let (code, msg) = err(entry);
        assert_eq!(code, 2);
        assert_eq!(msg, format!("{op} argument's entries must be objects"));

        let mut not_array = Document::new();
        not_array.insert(op, Bson::String("x".into()));
        let (code, msg) = err(not_array);
        assert_eq!(code, 2);
        assert_eq!(msg, format!("{op} argument must be an array"));
    }
}

// mongod compares an embedded document field by field, IN ORDER: a query
// for `{x: 1, y: 2}` does not match a document whose field is
// `{y: 2, x: 1}` (probed 9.0.9).
#[test]
fn an_embedded_document_compares_in_field_order() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "test",
        "do",
        vec![
            doc! {"_id": 1, "a": {"x": 1, "y": 2}},
            doc! {"_id": 2, "a": {"y": 2, "x": 1}},
        ],
    )
    .unwrap();
    let r = Router::new(e);

    let ids = |filter: Document| {
        let resp = r.handle(op(doc! {"find": "do", "filter": filter, "$db": "test"}));
        first_batch(&resp.body)
            .into_iter()
            .filter_map(|v| v.as_document().map(|d| d.get_i32("_id").unwrap()))
            .collect::<Vec<_>>()
    };

    assert_eq!(ids(doc! {"a": doc! {"x": 1, "y": 2}}), vec![1]);
    assert_eq!(ids(doc! {"a": doc! {"y": 2, "x": 1}}), vec![2]);
    assert_eq!(
        ids(doc! {"a": doc! {"$eq": doc! {"x": 1, "y": 2}}}),
        vec![1]
    );
    assert_eq!(
        ids(doc! {"a": doc! {"$in": [doc! {"x": 1, "y": 2}]}}),
        vec![1]
    );
    assert_eq!(
        ids(doc! {"a": doc! {"$nin": [doc! {"y": 2, "x": 1}]}}),
        vec![1]
    );
}

// The `_id_` index serves a range: the documents come back in the `_id`
// order, not the insertion order, and a comparison is bracketed by type
// (probed 9.0.9).
#[test]
fn an_id_range_answers_in_the_id_order() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "test",
        "c",
        vec![
            doc! { "_id": 9 },
            doc! { "_id": 3 },
            doc! { "_id": 7 },
            doc! { "_id": 1 },
            doc! { "_id": 5 },
            doc! { "_id": 2 },
            doc! { "_id": "abc" },
        ],
    )
    .unwrap();
    let r = Router::new(e);
    let ids = |filter: Document| -> Vec<String> {
        let resp = r.handle(op(doc! { "$db": "test", "find": "c", "filter": filter }));
        assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
        first_batch(&resp.body)
            .iter()
            .map(|d| {
                let id = d.as_document().unwrap().get("_id").unwrap();
                match id {
                    Bson::Int32(v) => v.to_string(),
                    Bson::String(s) => s.clone(),
                    other => format!("{other:?}"),
                }
            })
            .collect()
    };

    // The walk's order is the `_id` order, not the insertion order.
    assert_eq!(ids(doc! { "_id": { "$gt": 5 } }), vec!["7", "9"]);
    assert_eq!(ids(doc! { "_id": { "$gte": 5 } }), vec!["5", "7", "9"]);
    assert_eq!(ids(doc! { "_id": { "$lt": 5 } }), vec!["1", "2", "3"]);
    assert_eq!(ids(doc! { "_id": { "$lte": 5 } }), vec!["1", "2", "3", "5"]);
    assert_eq!(
        ids(doc! { "_id": { "$gt": 2, "$lt": 8 } }),
        vec!["3", "5", "7"]
    );
    // A small page is taken from the ordered range walk without changing
    // the index's order; skip is applied before the limit.
    let page = r.handle(op(doc! {
        "$db": "test", "find": "c", "filter": { "_id": { "$gte": 1 } },
        "skip": 2, "limit": 2,
    }));
    let page_ids: Vec<String> = first_batch(&page.body)
        .iter()
        .map(|d| d.as_document().unwrap().get_i32("_id").unwrap().to_string())
        .collect();
    assert_eq!(page_ids, vec!["3", "5"]);
    // A comparison is bracketed by type: the string `_id` is not in the
    // numeric range.
    assert_eq!(ids(doc! { "_id": { "$gt": "a" } }), vec!["abc"]);
    // A range that can hold no value holds none.
    assert!(ids(doc! { "_id": { "$gt": 9, "$lt": 5 } }).is_empty());
}

#[test]
fn id_range_skips_lower_type_tags_like_null_and_minkey() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "test",
        "c",
        vec![
            doc! { "_id": Bson::MinKey },
            doc! { "_id": Bson::Null },
            doc! { "_id": 1_i32 },
            doc! { "_id": 2_i32 },
            doc! { "_id": 3_i32 },
            doc! { "_id": "alpha" },
            doc! { "_id": "beta" },
            doc! { "_id": true },
            doc! { "_id": Bson::MaxKey },
        ],
    )
    .unwrap();
    let r = Router::new(e);
    let ids = |filter: Document| -> Vec<Bson> {
        let resp = r.handle(op(doc! { "$db": "test", "find": "c", "filter": filter }));
        assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
        first_batch(&resp.body)
            .iter()
            .map(|d| d.as_document().unwrap().get("_id").unwrap().clone())
            .collect()
    };
    let cnt = |filter: Document| -> i64 {
        let resp = r.handle(op(doc! { "$db": "test", "count": "c", "query": filter }));
        assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
        match resp.body.get("n").unwrap() {
            Bson::Int32(n) => i64::from(*n),
            Bson::Int64(n) => *n,
            other => panic!("unexpected count: {other:?}"),
        }
    };

    // Numeric $lt/$lte/$gt/$gte must skip MinKey and Null and stop before String.
    assert_eq!(ids(doc! { "_id": { "$lt": 2 } }), vec![Bson::Int32(1)]);
    assert_eq!(
        ids(doc! { "_id": { "$lte": 2 } }),
        vec![Bson::Int32(1), Bson::Int32(2)]
    );
    assert_eq!(ids(doc! { "_id": { "$gt": 2 } }), vec![Bson::Int32(3)]);
    assert_eq!(
        ids(doc! { "_id": { "$gte": 2 } }),
        vec![Bson::Int32(2), Bson::Int32(3)]
    );
    assert_eq!(
        ids(doc! { "_id": { "$gt": 0, "$lt": 3 } }),
        vec![Bson::Int32(1), Bson::Int32(2)]
    );
    // String $lt/$lte must skip MinKey, Null, and numbers.
    assert_eq!(
        ids(doc! { "_id": { "$lt": "beta" } }),
        vec![Bson::String("alpha".into())]
    );
    assert_eq!(
        ids(doc! { "_id": { "$lte": "beta" } }),
        vec![Bson::String("alpha".into()), Bson::String("beta".into())]
    );
    // Count path agrees with find path when Null/MinKey precede numeric keys.
    assert_eq!(cnt(doc! { "_id": { "$lt": 2 } }), 1);
    assert_eq!(cnt(doc! { "_id": { "$lte": 2 } }), 2);
    assert_eq!(cnt(doc! { "_id": { "$gt": 2 } }), 1);
    assert_eq!(cnt(doc! { "_id": { "$gte": 2 } }), 2);
}

#[test]
fn wire_names_the_plan_executor_that_refused_the_write() {
    // The update modifiers refuse a write against a field that is not
    // an array, and the command that refuses it names the plan executor
    // (probed on 9.0.9): the update says "during update",
    // findAndModify says "during findAndModify".
    let e = Arc::new(Engine::new());
    e.insert_documents("test", "c", vec![doc! {"_id": 1, "f": 5}])
        .unwrap();
    let r = Router::new(e.clone());

    let resp = r.handle(op(doc! {
        "update": "c",
        "updates": [{"q": {"_id": 1}, "u": {"$push": {"f": 1}}}],
        "$db": "test",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let errs = resp.body.get_array("writeErrors").expect("writeErrors");
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get("code"), Some(&Bson::Int32(2)));
    assert_eq!(
        err.get("errmsg"),
        Some(&Bson::String(
            "Plan executor error during update :: caused by :: The field 'f' must be an array but is of type int in document {_id: 1}"
                .to_string(),
        ))
    );
    // a writeError carries no codeName (probed 9.0.9).
    assert_eq!(err.get("codeName"), None);

    let resp = r.handle(op(doc! {
        "findAndModify": "c",
        "query": {"_id": 1},
        "update": {"$push": {"f": 1}},
        "$db": "test",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
    assert_eq!(resp.body.get("code"), Some(&Bson::Int32(2)));
    assert_eq!(
        resp.body.get("codeName"),
        Some(&Bson::String("BadValue".to_string()))
    );
    assert_eq!(
        resp.body.get("errmsg"),
        Some(&Bson::String(
            "Plan executor error during findAndModify :: caused by :: The field 'f' must be an array but is of type int in document {_id: 1}"
                .to_string(),
        ))
    );
}

#[test]
fn wire_refuses_a_path_that_cannot_be_used() {
    // A write whose path runs into a value that is not a document is
    // refused with the code 28 (PathNotViable), and the command that
    // refuses it names the plan executor (probed on 9.0.9).
    let e = Arc::new(Engine::new());
    e.insert_documents("test", "c", vec![doc! {"_id": 1, "a": 5}])
        .unwrap();
    let r = Router::new(e.clone());

    let resp = r.handle(op(doc! {
        "update": "c",
        "updates": [{"q": {"_id": 1}, "u": {"$set": {"a.b": 1}}}],
        "$db": "test",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let errs = resp.body.get_array("writeErrors").expect("writeErrors");
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get("code"), Some(&Bson::Int32(28)));
    assert_eq!(
        err.get("errmsg"),
        Some(&Bson::String(
            "Plan executor error during update :: caused by :: Cannot create field 'b' in element {a: 5}"
                .to_string(),
        ))
    );

    let resp = r.handle(op(doc! {
        "findAndModify": "c",
        "query": {"_id": 1},
        "update": {"$set": {"a.b": 1}},
        "$db": "test",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
    assert_eq!(resp.body.get("code"), Some(&Bson::Int32(28)));
    assert_eq!(
        resp.body.get("codeName"),
        Some(&Bson::String("PathNotViable".to_string()))
    );
    assert_eq!(
        resp.body.get("errmsg"),
        Some(&Bson::String(
            "Plan executor error during findAndModify :: caused by :: Cannot create field 'b' in element {a: 5}"
                .to_string(),
        ))
    );
}

/// The BSON bytes of {z: 1, _id: 5, a: 2}: the _id in the MIDDLE, which a
/// driver never sends (a driver hoists it before it encodes). Hand-built, so
/// the wire carries the document exactly as it is written.
fn a_document_with_its_id_in_the_middle() -> Vec<u8> {
    fn element(name: &str, value: i32) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(0x10); // int32
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.extend_from_slice(&value.to_le_bytes());
        out
    }
    let mut body = Vec::new();
    body.extend_from_slice(&element("z", 1));
    body.extend_from_slice(&element("_id", 5));
    body.extend_from_slice(&element("a", 2));
    let mut out = Vec::new();
    out.extend_from_slice(&((body.len() as i32) + 5).to_le_bytes());
    out.extend_from_slice(&body);
    out.push(0);
    out
}

#[test]
fn wire_stores_the_id_first() {
    // The RECORD LAYOUT: a stored record carries its _id FIRST, whatever
    // order the write carried the fields in (probed on 9.0.9).
    let e = Arc::new(Engine::new());
    let r = Router::new(e.clone());

    let bytes = a_document_with_its_id_in_the_middle();
    let stored =
        kryptondb_core::raw::StoredDoc::from_raw_bytes(bytes).expect("the document is valid BSON");
    let mut msg = op(doc! {"insert": "c", "$db": "test"});
    msg.sequences = vec![("documents".to_string(), vec![stored])];

    let resp = r.handle(msg);
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    assert_eq!(resp.body.get("n"), Some(&Bson::Int32(1)));

    let found = e
        .find_documents("test", "c", None, None, None)
        .expect("the collection reads");
    let record = found.first().expect("the stored record");
    assert_eq!(
        record.keys().cloned().collect::<Vec<_>>(),
        vec!["_id", "z", "a"],
        "the stored record carries its _id first"
    );
}

// N-1: a DBRef value is a literal document, not an operator expression.
#[test]
fn dbref_query_value_is_matched_literally() {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "test",
        "c",
        vec![
            doc! {"_id": 1, "v": {"$ref": "doc", "$id": 1}},
            doc! {"_id": 2, "v": {"$ref": "doc", "$id": 2}},
            doc! {"_id": 3, "v": {"$ref": "other", "$id": 1, "$db": "d"}},
        ],
    )
    .unwrap();
    e.create_index("test", "c", &doc! {"v": 1}).unwrap();
    let r = Router::new(e);
    for (filter, want) in [
        (doc! {"v": {"$ref": "doc", "$id": 1}}, vec![1]),
        (doc! {"v": {"$ref": "doc", "$id": 2}}, vec![2]),
        (doc! {"v": {"$ref": "other", "$id": 1, "$db": "d"}}, vec![3]),
        (doc! {"v": {"$ref": "doc", "$id": 9}}, vec![]),
    ] {
        let resp = r
            .handle(op(doc! {"find": "c", "filter": filter, "$db": "test"}))
            .body;
        let ids: Vec<i32> = first_batch(&resp)
            .iter()
            .filter_map(|b| b.as_document().and_then(|d| d.get_i32("_id").ok()))
            .collect();
        assert_eq!(ids, want, "{resp:?}");
    }
    // A genuinely unknown operator is still refused.
    let resp = r
        .handle(op(
            doc! {"find": "c", "filter": {"v": {"$bogus": 1}}, "$db": "test"},
        ))
        .body;
    assert_eq!(resp.get_i32("code").ok(), Some(2), "{resp:?}");
}
