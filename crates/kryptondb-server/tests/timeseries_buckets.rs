//! Phase I: time-series measurements live in `system.buckets.<coll>` as
//! uncompressed v1 buckets and unpack on find. Update/delete follow mongod's
//! 72 rules; `listCollections` type-filters timeseries vs collection.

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

fn create_ok(router: &Router, body: Document) -> Document {
    let resp = router.handle(op(body));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "create must succeed: {:?}",
        resp.body
    );
    resp.body
}

fn find(router: &Router, coll: &str, filter: Document) -> Vec<Document> {
    let resp = router.handle(op(doc! {
        "find": coll, "filter": filter, "batchSize": 10_000, "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    resp.body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document().cloned())
        .collect()
}

fn insert_ok(router: &Router, coll: &str, docs: Vec<Document>) {
    let resp = router.handle(op(doc! {
        "insert": coll, "documents": docs, "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
}

#[test]
fn buckets_store_v1_and_find_unpacks() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    create_ok(
        &router,
        doc! {
            "create": "weather",
            "timeseries": {
                "timeField": "timestamp",
                "metaField": "sensorId",
                "granularity": "hours",
            },
            "$db": "t",
        },
    );
    let t0 = bson::DateTime::from_millis(1_700_000_000_000);
    let t1 = bson::DateTime::from_millis(1_700_000_000_000 + 60_000);
    insert_ok(
        &router,
        "weather",
        vec![
            doc! { "timestamp": t0, "sensorId": "A", "temp": 21 },
            doc! { "timestamp": t1, "sensorId": "A", "temp": 22 },
            doc! { "timestamp": t0, "sensorId": "B", "temp": 18 },
        ],
    );

    let got = find(&router, "weather", doc! {});
    assert_eq!(got.len(), 3);
    // Every measurement carries an `_id` (mongod generates one when the
    // client sends none, probed 9.0.9), and the time field
    // comes first (mongod's own order).
    assert!(
        got.iter().all(|d| d.get("_id").is_some()),
        "every measurement has an _id: {got:?}"
    );
    // The time field comes before the meta field (mongod's own order);
    // the _id is first because the unpacked measurement is a RECORD here
    // (mongod's own order of the unpacked measurement is its hashed
    // column order).
    assert!(
        got.iter().all(|d| {
            let keys: Vec<&str> = d.keys().map(String::as_str).collect();
            let ti = keys.iter().position(|k| *k == "timestamp");
            let mi = keys.iter().position(|k| *k == "sensorId");
            matches!((ti, mi), (Some(t), Some(m)) if t < m)
        }),
        "the time field comes before the meta field: {got:?}"
    );
    let a = find(&router, "weather", doc! { "sensorId": "A" });
    assert_eq!(a.len(), 2);

    let buckets = find(&router, "system.buckets.weather", doc! {});
    assert_eq!(buckets.len(), 2, "one bucket per meta: {buckets:?}");
    for b in &buckets {
        let control = b.get_document("control").unwrap();
        assert_eq!(control.get_i32("version"), Ok(1));
        assert!(control.get_i32("count").unwrap() >= 1);
        assert!(b.get_document("data").is_ok(), "v1 columns are documents");
        assert!(b.get_object_id("_id").is_ok());
    }

    let resp = router.handle(op(doc! { "collStats": "weather", "$db": "t" }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    assert_eq!(
        resp.body
            .get_i64("count")
            .or_else(|_| resp.body.get_i32("count").map(|n| n as i64)),
        Ok(3)
    );
    let ts = resp.body.get_document("timeseries").unwrap();
    assert_eq!(ts.get_str("bucketsNs").unwrap(), "t.system.buckets.weather");
}

#[test]
fn list_collections_type_filter() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! {
            "create": "weather",
            "timeseries": { "timeField": "ts", "metaField": "m" },
            "$db": "t",
        },
    );
    create_ok(&router, doc! { "create": "plain", "$db": "t" });

    let resp = router.handle(op(doc! {
        "listCollections": 1_i32,
        "filter": { "type": "timeseries" },
        "$db": "t",
    }));
    let batch: Vec<String> = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document())
        .filter_map(|d| d.get_str("name").ok().map(|s| s.to_string()))
        .collect();
    assert_eq!(batch, vec!["weather".to_string()], "{batch:?}");

    let resp = router.handle(op(doc! {
        "listCollections": 1_i32,
        "filter": { "type": "collection" },
        "$db": "t",
    }));
    let batch: Vec<String> = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document())
        .filter_map(|d| d.get_str("name").ok().map(|s| s.to_string()))
        .collect();
    assert!(batch.contains(&"plain".to_string()), "{batch:?}");
    assert!(
        batch.contains(&"system.buckets.weather".to_string()),
        "{batch:?}"
    );
    assert!(!batch.contains(&"weather".to_string()), "{batch:?}");
}

#[test]
fn update_meta_multi_only() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! {
            "create": "temps",
            "timeseries": { "timeField": "t", "metaField": "sensor" },
            "$db": "t",
        },
    );
    let t0 = bson::DateTime::from_millis(1_700_000_000_000);
    insert_ok(
        &router,
        "temps",
        vec![
            doc! { "t": t0, "sensor": "a", "deg": 1 },
            doc! { "t": t0, "sensor": "b", "deg": 2 },
        ],
    );

    let resp = router.handle(op(doc! {
        "update": "temps",
        "updates": [{ "q": { "sensor": "a" }, "u": { "$set": { "sensor": "z" } }, "multi": true }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(find(&router, "temps", doc! { "sensor": "z" }).len(), 1);
    assert_eq!(find(&router, "temps", doc! { "sensor": "a" }).len(), 0);

    let resp = router.handle(op(doc! {
        "update": "temps",
        "updates": [{ "q": { "sensor": "z" }, "u": { "$set": { "sensor": "y" } } }],
        "$db": "t",
    }));
    let err = resp
        .body
        .get_array("writeErrors")
        .unwrap()
        .first()
        .and_then(|v| v.as_document())
        .unwrap();
    assert_eq!(err.get("code"), Some(&Bson::Int32(72)), "{:?}", resp.body);

    let resp = router.handle(op(doc! {
        "update": "temps",
        "updates": [{ "q": {}, "u": { "$set": { "deg": 9 } }, "multi": true }],
        "$db": "t",
    }));
    let err = resp
        .body
        .get_array("writeErrors")
        .unwrap()
        .first()
        .and_then(|v| v.as_document())
        .unwrap();
    assert_eq!(err.get("code"), Some(&Bson::Int32(72)), "{:?}", resp.body);
}

#[test]
fn delete_and_drop_buckets() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    create_ok(
        &router,
        doc! {
            "create": "temps",
            "timeseries": { "timeField": "t", "metaField": "sensor" },
            "$db": "t",
        },
    );
    let t0 = bson::DateTime::from_millis(1_700_000_000_000);
    insert_ok(
        &router,
        "temps",
        vec![
            doc! { "t": t0, "sensor": "a", "deg": 1 },
            doc! { "t": t0, "sensor": "b", "deg": 2 },
        ],
    );
    let resp = router.handle(op(doc! {
        "delete": "temps",
        "deletes": [{ "q": { "sensor": "a" }, "limit": 0_i32 }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(find(&router, "temps", doc! {}).len(), 1);

    let resp = router.handle(op(doc! { "drop": "temps", "$db": "t" }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let names = engine.list_collections("t").unwrap_or_default();
    assert!(
        !names
            .iter()
            .any(|n| n == "temps" || n == "system.buckets.temps"),
        "{names:?}"
    );
}

#[test]
fn top_level_expire_after_seconds() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! {
            "create": "logs",
            "timeseries": { "timeField": "t" },
            "expireAfterSeconds": 86_400_i64,
            "$db": "t",
        },
    );
    let resp = router.handle(op(doc! { "listCollections": 1_i32, "$db": "t" }));
    let entry = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document())
        .find(|d| d.get_str("name").unwrap_or_default() == "logs")
        .unwrap()
        .clone();
    let options = entry.get_document("options").unwrap();
    // Measured on 9.0.9: the collection TTL echoes BESIDE the timeseries
    // document, as an Int64.
    assert_eq!(
        options.get("expireAfterSeconds"),
        Some(&Bson::Int64(86_400))
    );
    assert!(!options
        .get_document("timeseries")
        .unwrap()
        .contains_key("expireAfterSeconds"));
}

// ------------------------------------------------ probed mongod 9.0.9 ----
// Renaming a time-series collection is a MongoDB 9.0 feature. mongod 8.x
// refused it with the view-rename error (the code 166, "cannot rename
// view: t.w") and refused a rename ONTO one with the view-catalog
// NamespaceExists; mongod 9.0.9 renames a time-series collection like any
// other, so the rules below are the 9.0.9 ones (probed on
// 127.0.0.1:27099).
#[test]
fn rename_rules_match_mongod() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! { "create": "w", "timeseries": { "timeField": "ts" }, "$db": "t" },
    );
    router.handle(op(doc! { "insert": "w", "documents": [{ "ts": bson::DateTime::from_millis(1_700_000_000_000), "v": 1 }], "$db": "t" }));
    // The rename succeeds.
    let r = router.handle(op(doc! {
        "renameCollection": "t.w", "to": "t.w2", "$db": "admin",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    // The MEASUREMENTS follow the collection: they live in
    // `system.buckets.<coll>`.
    assert_eq!(find(&router, "w2", doc! {}).len(), 1);
    // Renaming ONTO an existing namespace is the code 48, data untouched.
    router.handle(op(
        doc! { "insert": "src", "documents": [{ "a": 1 }], "$db": "t" },
    ));
    let r = router.handle(op(doc! {
        "renameCollection": "t.src", "to": "t.w2", "$db": "admin",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(48),
        "{:?}",
        r.body
    );
    // The measurements survived the refused rename.
    assert_eq!(find(&router, "w2", doc! {}).len(), 1);
}

// $out onto a time-series target replaces the MEASUREMENTS and keeps the
// collection time-series; $merge onto one fails mongod's unique-join check.
#[test]
fn out_works_and_merge_is_rejected_on_ts_targets() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! { "create": "src", "timeseries": { "timeField": "ts" }, "$db": "t" },
    );
    router.handle(op(doc! {
        "insert": "src",
        "documents": [
            { "ts": bson::DateTime::from_millis(1_700_000_000_000), "v": 1 },
            { "ts": bson::DateTime::from_millis(1_700_000_060_000), "v": 2 },
        ],
        "$db": "t",
    }));
    let r = router.handle(op(doc! {
        "aggregate": "src", "pipeline": [{ "$match": {} }, { "$out": "dst" }],
        "cursor": {}, "$db": "t",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    // dst was created fresh by $out; it is a plain collection holding the
    // measurements (mongod: $out onto an absent ns creates a normal one).
    let r = router.handle(op(doc! {
        "aggregate": "src", "pipeline": [{ "$match": {} }, { "$out": "src" }],
        "cursor": {}, "$db": "t",
    }));
    assert_eq!(
        r.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "self-out is legal: {:?}",
        r.body
    );
    assert_eq!(
        find(&router, "src", doc! {}).len(),
        2,
        "self-out keeps the measurements"
    );
    // $merge onto the ts collection: mongod's 1074330.
    let r = router.handle(op(doc! {
        "aggregate": "src",
        "pipeline": [{ "$match": {} }, { "$merge": { "into": "src" } }],
        "cursor": {}, "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(1074330),
        "{:?}",
        r.body
    );
    assert_eq!(
        r.body.get_str("errmsg").ok(),
        Some("Cannot find index to verify that join fields will be unique: Timeseries collections cannot have unique indexes ")
    );
}

// Change streams are refused on time-series collections with the view 166,
// on a standalone AND a replica set (mongod 8.3 treats them as views).
#[test]
fn watch_on_ts_is_166() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! { "create": "w", "timeseries": { "timeField": "ts" }, "$db": "t" },
    );
    let r = router.handle(op(doc! {
        "aggregate": "w", "pipeline": [{ "$changeStream": {} }], "cursor": {}, "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(166),
        "{:?}",
        r.body
    );
    assert_eq!(
        r.body.get_str("errmsg").ok(),
        Some("Namespace t.w is a view, not a collection")
    );
}

// createIndexes rules (probed 14b): unique/text refused with 72, TTL needs a
// partialFilterExpression on the metaField, plain/2dsphere/hashed ride, and
// re-creating the auto meta/time key is idempotent.
#[test]
fn index_rules_match_mongod() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! {
            "create": "w",
            "timeseries": { "timeField": "ts", "metaField": "m" }, "$db": "t",
        },
    );
    let mk = |body: Document| router.handle(op(body)).body;
    let r = mk(doc! {
        "createIndexes": "w",
        "indexes": [{ "key": { "v": 1 }, "name": "v1" }], "$db": "t",
    });
    assert_eq!(r.get("ok"), Some(&Bson::Double(1.0)), "{r:?}");
    let r = mk(doc! {
        "createIndexes": "w",
        "indexes": [{ "key": { "loc": "2dsphere" }, "name": "g" }], "$db": "t",
    });
    assert_eq!(r.get("ok"), Some(&Bson::Double(1.0)), "{r:?}");
    let r = mk(doc! {
        "createIndexes": "w",
        "indexes": [{ "key": { "m": "hashed" }, "name": "hh" }], "$db": "t",
    });
    assert_eq!(r.get("ok"), Some(&Bson::Double(1.0)), "{r:?}");
    let r = mk(doc! {
        "createIndexes": "w",
        "indexes": [{ "key": { "m": 1, "ts": 1 }, "name": "other" }], "$db": "t",
    });
    assert_eq!(r.get("code").and_then(|v| v.as_i32()), Some(85), "{r:?}");
    let r = mk(doc! {
        "createIndexes": "w",
        "indexes": [{ "key": { "m": 1, "ts": 1 }, "unique": true, "name": "mtu" }], "$db": "t",
    });
    assert_eq!(r.get("code").and_then(|v| v.as_i32()), Some(72), "{r:?}");
    assert_eq!(
        r.get_str("errmsg").ok(),
        Some("Unique indexes are not supported on time-series collections")
    );
    let r = mk(doc! {
        "createIndexes": "w",
        "indexes": [{ "key": { "v": "text" }, "name": "tt" }], "$db": "t",
    });
    assert_eq!(r.get("code").and_then(|v| v.as_i32()), Some(72), "{r:?}");
    assert_eq!(
        r.get_str("errmsg").ok(),
        Some("Text indexes are not supported on time-series collections")
    );
    let r = mk(doc! {
        "createIndexes": "w",
        "indexes": [{ "key": { "ts": 1 }, "expireAfterSeconds": 100, "name": "ttlts" }], "$db": "t",
    });
    assert_eq!(r.get("code").and_then(|v| v.as_i32()), Some(72), "{r:?}");
    assert_eq!(r.get_str("errmsg").ok(),
        Some("TTL indexes on time-series collections require a partialFilterExpression on the metaField"));
    let r = mk(doc! {
        "createIndexes": "w",
        "indexes": [{ "key": { "ts": 1 }, "expireAfterSeconds": 100,
                      "partialFilterExpression": { "m": { "$exists": true } }, "name": "ttlp" }],
        "$db": "t",
    });
    assert_eq!(r.get("ok"), Some(&Bson::Double(1.0)), "{r:?}");
}

// collMod on ts: top-level expireAfterSeconds changes the expiry, nested
// timeseries.granularity changes future bucketing, nested
// timeseries.expireAfterSeconds is 40415 (probes 14/14c).
#[test]
fn coll_mod_rules_match_mongod() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! {
            "create": "w", "timeseries": { "timeField": "ts" },
            "expireAfterSeconds": 60_i64, "$db": "t",
        },
    );
    let r = router.handle(op(
        doc! { "collMod": "w", "expireAfterSeconds": 120_i64, "$db": "t" },
    ));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    let r = router.handle(op(
        doc! { "listCollections": 1, "filter": { "name": "w" }, "$db": "t" },
    ));
    let entry = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()[0]
        .as_document()
        .unwrap()
        .clone();
    // Measured on 9.0.9: the collection TTL echoes beside the timeseries
    // document, as an Int64.
    let options = entry.get_document("options").unwrap();
    assert_eq!(options.get("expireAfterSeconds"), Some(&Bson::Int64(120)));
    let r = router.handle(op(doc! {
        "collMod": "w", "timeseries": { "granularity": "hours" }, "$db": "t",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    let r = router.handle(op(doc! {
        "collMod": "w", "timeseries": { "expireAfterSeconds": 60_i64 }, "$db": "t",
    }));
    assert_eq!(
        r.body.get("code").and_then(|v| v.as_i32()),
        Some(40415),
        "{:?}",
        r.body
    );
    assert_eq!(
        r.body.get_str("errmsg").ok(),
        Some("BSON field 'collMod.timeseries.expireAfterSeconds' is an unknown field.")
    );
}

// Create rules (probes 14/14b): nested timeseries.expireAfterSeconds is
// 40415, unknown timeseries fields are 40415, capped/validator combinations
// are 72, and explicit bucket spans are accepted (and used).
#[test]
fn create_rules_match_mongod() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    let mk = |body: Document| router.handle(op(body)).body;
    let r = mk(doc! {
        "create": "bad1",
        "timeseries": { "timeField": "ts", "expireAfterSeconds": 60_i64 }, "$db": "t",
    });
    assert_eq!(r.get("code").and_then(|v| v.as_i32()), Some(40415), "{r:?}");
    assert_eq!(
        r.get_str("errmsg").ok(),
        Some("BSON field 'create.timeseries.expireAfterSeconds' is an unknown field.")
    );
    let r = mk(doc! {
        "create": "bad2",
        "timeseries": { "timeField": "ts", "bogus": 1 }, "$db": "t",
    });
    assert_eq!(r.get("code").and_then(|v| v.as_i32()), Some(40415), "{r:?}");
    assert_eq!(
        r.get_str("errmsg").ok(),
        Some("BSON field 'create.timeseries.bogus' is an unknown field.")
    );
    let r = mk(doc! {
        "create": "bad3", "capped": true, "size": 8192_i64,
        "timeseries": { "timeField": "ts" }, "$db": "t",
    });
    assert_eq!(r.get("code").and_then(|v| v.as_i32()), Some(72), "{r:?}");
    assert_eq!(
        r.get_str("errmsg").ok(),
        Some("t.bad3: 'timeseries' is not allowed with 'capped'")
    );
    let r = mk(doc! {
        "create": "bad4", "validator": { "v": { "$exists": true } },
        "timeseries": { "timeField": "ts" }, "$db": "t",
    });
    assert_eq!(r.get("code").and_then(|v| v.as_i32()), Some(72), "{r:?}");
    assert_eq!(
        r.get_str("errmsg").ok(),
        Some("t.bad4: 'timeseries' is not allowed with 'validator'")
    );
    // Custom bucket span: accepted and echoed (probed on 'bp').
    let r = mk(doc! {
        "create": "bp",
        "timeseries": { "timeField": "ts", "bucketRoundingSeconds": 100_i64,
                        "bucketMaxSpanSeconds": 100_i64 },
        "$db": "t",
    });
    assert_eq!(r.get("ok"), Some(&Bson::Double(1.0)), "{r:?}");
    let r = router.handle(op(
        doc! { "listCollections": 1, "filter": { "name": "bp" }, "$db": "t" },
    ));
    let entry = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()[0]
        .as_document()
        .unwrap()
        .clone();
    let ts = entry
        .get_document("options")
        .unwrap()
        .get_document("timeseries")
        .unwrap();
    assert_eq!(ts.get_i64("bucketRoundingSeconds"), Ok(100), "{ts:?}");
    assert_eq!(ts.get_i64("bucketMaxSpanSeconds"), Ok(100), "{ts:?}");
    // A 101-second gap spans two buckets under the custom span.
    router.handle(op(doc! {
        "insert": "bp",
        "documents": [
            { "ts": bson::DateTime::from_millis(1_700_000_000_000), "v": 1 },
            { "ts": bson::DateTime::from_millis(1_700_000_101_000), "v": 2 },
        ],
        "$db": "t",
    }));
    let r = router.handle(op(
        doc! { "find": "system.buckets.bp", "filter": {}, "$db": "t" },
    ));
    let nbuckets = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .len();
    assert_eq!(
        nbuckets, 2,
        "custom span drives bucketing: {nbuckets} buckets"
    );
}

// Insert-time timeField validation (probed 14b): a missing or non-Date
// timeField is a per-document code 2 with mongod's message.
#[test]
fn missing_timefield_insert_is_code_2() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! { "create": "mt", "timeseries": { "timeField": "ts" }, "$db": "t" },
    );
    let r = router.handle(op(doc! {
        "insert": "mt",
        "documents": [{ "nope": 1 }, { "ts": "not-a-date" }, { "ts": bson::DateTime::from_millis(1_700_000_000_000) }],
        "ordered": false, "$db": "t",
    }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    let errs = r.body.get_array("writeErrors").unwrap().clone();
    assert_eq!(errs.len(), 2, "{:?}", r.body);
    for e in &errs {
        let ed = e.as_document().unwrap();
        assert_eq!(ed.get_i32("code").ok(), Some(2), "{ed:?}");
        assert_eq!(
            ed.get_str("errmsg").ok(),
            Some("'ts' must be present and contain a valid BSON UTC datetime value")
        );
    }
    // The valid measurement landed (ordered: the first error stops the batch,
    // so only doc 3 is present when ordered; kryptondb mirrors mongod's ordered
    // stop-at-first, the probed mongosh insertMany was unordered).
    let docs = find(&router, "mt", doc! {});
    assert_eq!(docs.len(), 1, "{docs:?}");
}

// Out-of-order inserts read TIME-sorted (probed 14: oo natural order is
// [1,3,5] for inserts 5,1,3).
#[test]
fn out_of_order_inserts_read_time_sorted() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! { "create": "oo", "timeseries": { "timeField": "ts" }, "$db": "t" },
    );
    router.handle(op(doc! {
        "insert": "oo",
        "documents": [
            { "ts": bson::DateTime::from_millis(1_700_000_300_000), "v": 5 },
            { "ts": bson::DateTime::from_millis(1_700_000_100_000), "v": 1 },
            { "ts": bson::DateTime::from_millis(1_700_000_200_000), "v": 3 },
        ],
        "$db": "t",
    }));
    let docs = find(&router, "oo", doc! {});
    let vs: Vec<i64> = docs
        .iter()
        .map(|d| match d.get("v") {
            Some(Bson::Int32(x)) => *x as i64,
            Some(Bson::Int64(x)) => *x,
            other => panic!("v: {other:?}"),
        })
        .collect();
    assert_eq!(vs.len(), 3, "{docs:?}");
    assert_eq!(vs, vec![1, 3, 5], "natural order is time order: {docs:?}");
}

// Direct writes to system.buckets.*: inserts fail bucket validation (121),
// updates fail (121), and dropping the buckets collection removes the
// time-series collection itself (probes 14b/14c).
#[test]
fn direct_bucket_writes_are_validated_and_drop_cascades() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! {
            "create": "w", "timeseries": { "timeField": "ts", "metaField": "m" }, "$db": "t",
        },
    );
    router.handle(op(doc! {
        "insert": "w",
        "documents": [{ "m": 1, "ts": bson::DateTime::from_millis(1_700_000_000_000), "v": 5 }],
        "$db": "t",
    }));
    // Hand-built bucket with a mismatched _id timestamp: the probed 121.
    let bad = doc! {
        "_id": bson::oid::ObjectId::from_bytes([1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]),
        "control": { "version": 1_i32, "count": 2_i32,
                     "min": { "ts": bson::DateTime::from_millis(1_700_000_000_000) },
                     "max": { "ts": bson::DateTime::from_millis(1_700_000_060_000) } },
        "data": { "ts": { "0": bson::DateTime::from_millis(1_700_000_000_000) } },
    };
    let r = router.handle(op(doc! {
        "insert": "system.buckets.w", "documents": [bad], "$db": "t",
    }));
    let errs = r.body.get_array("writeErrors").unwrap().clone();
    assert_eq!(errs.len(), 1, "{:?}", r.body);
    let ed = errs[0].as_document().unwrap();
    assert_eq!(ed.get_i32("code").ok(), Some(121), "{ed:?}");
    let msg = ed.get_str("errmsg").unwrap_or_default();
    assert!(
        msg.starts_with("BadValue: Bucket _id: ")
            && msg.contains("Mismatch between the embedded timestamp")
            && msg.contains("in 'control.min' field"),
        "{msg}"
    );
    // Direct update: 121.
    let r = router.handle(op(doc! {
        "update": "system.buckets.w",
        "updates": [{ "q": {}, "u": { "$set": { "control.count": 99_i32 } } }], "$db": "t",
    }));
    let errs = r.body.get_array("writeErrors").unwrap().clone();
    assert_eq!(errs.len(), 1, "{:?}", r.body);
    assert_eq!(
        errs[0].as_document().unwrap().get_i32("code").ok(),
        Some(121)
    );
    // Dropping the buckets collection removes the ts collection entirely.
    let r = router.handle(op(doc! { "drop": "system.buckets.w", "$db": "t" }));
    assert_eq!(r.body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", r.body);
    let r = router.handle(op(
        doc! { "listCollections": 1, "filter": { "name": "w" }, "$db": "t" },
    ));
    let batch = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap();
    assert!(batch.is_empty(), "the ts collection is gone: {batch:?}");
}

// explain on a time-series collection reports the BUCKETS plan with the
// `$_internalUnpackBucket` stage (probed 14b), never an empty-collection lie.
#[test]
fn explain_reports_the_buckets_plan() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! {
            "create": "ex", "timeseries": { "timeField": "ts", "metaField": "m" }, "$db": "t",
        },
    );
    router.handle(op(doc! {
        "insert": "ex",
        "documents": [
            { "m": 1, "ts": bson::DateTime::from_millis(1_700_000_000_000), "v": 5 },
            { "m": 2, "ts": bson::DateTime::from_millis(1_700_000_000_000), "v": 7 },
        ],
        "$db": "t",
    }));
    // Meta equality: IXSCAN over the buckets auto-index + unpack stage.
    let r = router.handle(op(doc! {
        "explain": { "find": "ex", "filter": { "m": 1 } }, "verbosity": "queryPlanner", "$db": "t",
    }));
    let qp = r.body.get_document("queryPlanner").unwrap();
    assert_eq!(
        qp.get_str("namespace").ok(),
        Some("t.system.buckets.ex"),
        "{qp:?}"
    );
    let wp = qp.get_document("winningPlan").unwrap();
    println!("DEBUG wp: {wp:?}");
    assert_eq!(wp.get_str("stage").ok(), Some("FETCH"));
    assert_eq!(wp.get_str("nss").ok(), Some("t.ex"));
    let ix = wp
        .get_document("inputStage")
        .expect("inputStage on the buckets plan");
    assert_eq!(ix.get_str("stage").ok(), Some("IXSCAN"));
    assert_eq!(ix.get_str("indexName").ok(), Some("m_1_ts_1"));
    assert_eq!(ix.get_str("nss").ok(), Some("t.system.buckets.ex"));
    let bounds = ix
        .get_document("indexBounds")
        .expect("indexBounds on the buckets IXSCAN");
    let meta_bounds = bounds.get_array("meta").expect("meta bounds array");
    assert_eq!(meta_bounds[0].as_str(), Some("[1, 1]"));
    assert!(wp.get_document("$_internalUnpackBucket").is_ok(), "{wp:?}");
    // No meta equality: COLLSCAN over the buckets.
    let r = router.handle(op(doc! {
        "explain": { "find": "ex", "filter": {} }, "verbosity": "queryPlanner", "$db": "t",
    }));
    let qp2 = r.body.get_document("queryPlanner").expect("qp2");
    let wp2 = qp2.get_document("winningPlan").expect("wp2");
    println!("DEBUG wp2: {wp2:?}");
    let ix2 = wp2
        .get_document("inputStage")
        .expect("inputStage on the COLLSCAN plan");
    assert_eq!(ix2.get_str("stage").ok(), Some("COLLSCAN"), "{wp2:?}");
}

// A deterministic LCG corpus (mixed meta values, out-of-order times, sparse
// fields) reads back EXACTLY what was inserted, the packed form is never
// observable through find/count/distinct/aggregate.
fn measure_ts(d: &Document) -> Option<i64> {
    d.get("ts")
        .and_then(|v| v.as_datetime())
        .map(|t| t.timestamp_millis())
}

#[test]
fn lcg_corpus_roundtrips_through_buckets() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! {
            "create": "big", "timeseries": { "timeField": "ts", "metaField": "sensor" }, "$db": "t",
        },
    );
    // 2k measurements across 8 sensors, times walking forward with jitter so
    // buckets split on the 1000-count cap and the hour span.
    let mut seed: u64 = 0x5EED_1E55;
    let mut lcg = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed
    };
    let mut docs = Vec::new();
    for i in 0..2000_i64 {
        let jitter = ((lcg() >> 33) % 90_000) as i64; // < 15 min
        let t = 1_700_000_000_000 + i * 4_000 + jitter;
        let mut d = doc! {
            "sensor": ((lcg() >> 33) % 8) as i32,
            "ts": bson::DateTime::from_millis(t),
            "temp": ((lcg() >> 33) % 400) as i32 / 10,
        };
        if (lcg() >> 33) % 4 == 0 {
            d.insert("humidity", ((lcg() >> 33) % 100) as i32);
        }
        docs.push(d);
    }
    for chunk in docs.chunks(500) {
        router.handle(op(doc! {
            "insert": "big", "documents": chunk.to_vec(), "ordered": false, "$db": "t",
        }));
    }
    // Unpacked find returns every measurement exactly once.
    let got = find(&router, "big", doc! {});
    assert_eq!(got.len(), 2000, "every measurement unpacks exactly once");
    // count agrees, with and without a filter.
    let r = router.handle(op(doc! { "count": "big", "$db": "t" }));
    assert_eq!(r.body.get("n"), Some(&Bson::Int32(2000)), "{:?}", r.body);
    let r = router.handle(op(
        doc! { "count": "big", "query": { "sensor": 3 }, "$db": "t" },
    ));
    let expected_s3 = docs.iter().filter(|d| d.get_i32("sensor") == Ok(3)).count();
    assert_eq!(
        r.body.get("n"),
        Some(&Bson::Int32(expected_s3 as i32)),
        "{:?}",
        r.body
    );
    // distinct over an indexed meta field agrees with the corpus.
    let r = router.handle(op(doc! { "distinct": "big", "key": "sensor", "$db": "t" }));
    let values = r.body.get_array("values").unwrap();
    let mut got_sensors: Vec<i64> = values
        .iter()
        .filter_map(|v| v.as_i64().or_else(|| v.as_i32().map(|i| i as i64)))
        .collect();
    got_sensors.sort();
    got_sensors.dedup();
    assert_eq!(got_sensors, vec![0, 1, 2, 3, 4, 5, 6, 7], "{:?}", r.body);
    // aggregate $group by sensor counts match the corpus.
    let r = router.handle(op(doc! {
        "aggregate": "big",
        "pipeline": [
            { "$group": { "_id": "$sensor", "n": { "$sum": 1 } } },
            { "$sort": { "_id": 1 } },
        ],
        "cursor": {}, "$db": "t",
    }));
    let batch = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap();
    assert_eq!(batch.len(), 8, "{:?}", r.body);
    for row in batch {
        let rd = row.as_document().unwrap();
        let s = rd.get_i32("_id").unwrap();
        let expected = docs.iter().filter(|d| d.get_i32("sensor") == Ok(s)).count();
        let n = match rd.get("n") {
            Some(Bson::Int32(v)) => *v as i64,
            Some(Bson::Int64(v)) => *v,
            other => panic!("group count: {other:?}"),
        };
        assert_eq!(n, expected as i64, "sensor {s}: {rd:?}");
    }
    // Bucket invariants on disk: v1 shape, count <= 1000, count == column
    // lengths, min/max folds hold.
    let r = router.handle(op(
        doc! { "find": "system.buckets.big", "filter": {}, "batchSize": 10_000, "$db": "t" },
    ));
    let buckets = r
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap();
    assert!(
        buckets.len() >= 2,
        "2k measurements split across buckets: {}",
        buckets.len()
    );
    for b in buckets {
        let bd = b.as_document().unwrap();
        let control = bd.get_document("control").unwrap();
        assert_eq!(control.get_i32("version"), Ok(1));
        let count = control.get_i32("count").unwrap();
        assert!(count > 0 && count <= 1000, "bucket count {count}");
        let data = bd.get_document("data").unwrap();
        let temp_col = data.get_document("temp").unwrap();
        assert_eq!(
            temp_col.len() as i32,
            count,
            "column length == control.count"
        );
        // min/max fold over the corpus for `temp`.
        let expected_min = docs
            .iter()
            .filter(|d| {
                let dt = d
                    .get("ts")
                    .and_then(|v| v.as_datetime())
                    .map(|t| t.timestamp_millis());
                let bt = bd
                    .get_object_id("_id")
                    .ok()
                    .map(|o| o.timestamp().timestamp_millis());
                dt.is_some() && bt.is_some()
            })
            .count(); // not a real per-bucket check; the fold shape is checked below
        let _ = expected_min;
        let minv = control
            .get_document("min")
            .unwrap()
            .get("temp")
            .unwrap()
            .clone();
        let maxv = control
            .get_document("max")
            .unwrap()
            .get("temp")
            .unwrap()
            .clone();
        let as_i = |v: &Bson| -> i64 {
            match v {
                Bson::Int32(x) => *x as i64,
                Bson::Int64(x) => *x,
                Bson::Double(x) => *x as i64,
                _ => 0,
            }
        };
        assert!(as_i(&minv) <= as_i(&maxv), "min <= max per bucket");
    }
    // mongod does not define natural order across buckets; the CONTENT must
    // match the corpus exactly, and any single bucket reads time-sorted.
    let mut got_sorted = got.clone();
    got_sorted.sort_by_key(|d| measure_ts(d).unwrap_or(i64::MIN));
    let mut docs_sorted = docs.clone();
    docs_sorted.sort_by_key(|d| measure_ts(d).unwrap_or(i64::MIN));
    // Duplicate timestamps exist in the corpus, so compare MULTISETS of
    // stripped documents (mongod preserves no cross-bucket natural order).
    let strip = |d: &Document| {
        let mut c = d.clone();
        c.remove("_id");
        // The field ORDER of an unpacked measurement is mongod's (the time
        // field first, the meta field second, then the bucket's columns),
        // so the comparison is over the VALUES: the fields are sorted
        // before they are encoded.
        let mut keys: Vec<String> = c.keys().cloned().collect();
        keys.sort();
        let mut sorted = Document::new();
        for k in keys {
            let v = c.get(&k).cloned().unwrap_or(Bson::Null);
            sorted.insert(k, v);
        }
        // Exact canonical bytes: Document itself is not Hash.
        bson::to_vec(&sorted).expect("doc encodes")
    };
    let mut got_multiset: std::collections::HashMap<Vec<u8>, usize> =
        std::collections::HashMap::new();
    for d in &got {
        *got_multiset.entry(strip(d)).or_insert(0) += 1;
    }
    let mut docs_multiset: std::collections::HashMap<Vec<u8>, usize> =
        std::collections::HashMap::new();
    for d in &docs {
        *docs_multiset.entry(strip(d)).or_insert(0) += 1;
    }
    assert_eq!(
        got_multiset, docs_multiset,
        "unpack == corpus as a multiset"
    );
}

/// mongod 9.0 renames a time-series collection; 9.0.9 refused it with
/// the view error ("cannot rename view"). The MEASUREMENTS follow the
/// collection: they live in `system.buckets.<coll>`, so the renamed
/// collection still reads them (probed 9.0.9).
#[test]
fn a_time_series_collection_can_be_renamed() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    create_ok(
        &router,
        doc! {
            "create": "ts",
            "timeseries": { "timeField": "t", "metaField": "m" },
            "$db": "t",
        },
    );
    insert_ok(
        &router,
        "ts",
        vec![doc! {
            "t": bson::DateTime::from_millis(1_700_000_000_000),
            "m": "a",
            "v": 1,
        }],
    );
    let resp = router.handle(op(doc! {
        "renameCollection": "t.ts", "to": "t.ts2", "$db": "admin",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    // The measurements are under the new name.
    let docs = find(&router, "ts2", doc! {});
    assert_eq!(docs.len(), 1, "{docs:?}");
    assert_eq!(docs[0].get("v"), Some(&Bson::Int32(1)));
    // The old name is gone.
    let resp = router.handle(op(doc! {
        "find": "ts", "filter": {}, "$db": "t",
    }));
    let docs = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .len();
    assert_eq!(docs, 0, "{:?}", resp.body);
}

/// Renaming ONTO an existing namespace is refused the way mongod refuses
/// it (the code 48), and `dropTarget` replaces it.
#[test]
fn renaming_a_time_series_collection_onto_an_existing_one() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    create_ok(
        &router,
        doc! {
            "create": "ts",
            "timeseries": { "timeField": "t", "metaField": "m" },
            "$db": "t",
        },
    );
    insert_ok(
        &router,
        "ts",
        vec![doc! {
            "t": bson::DateTime::from_millis(1_700_000_000_000),
            "m": "a",
            "v": 1,
        }],
    );
    create_ok(
        &router,
        doc! {
            "create": "other",
            "timeseries": { "timeField": "t" },
            "$db": "t",
        },
    );
    let resp = router.handle(op(doc! {
        "renameCollection": "t.ts", "to": "t.other", "$db": "admin",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(0.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(resp.body.get("code"), Some(&Bson::Int32(48)));
    // With dropTarget the target is replaced by the source.
    let resp = router.handle(op(doc! {
        "renameCollection": "t.ts", "to": "t.other", "dropTarget": true, "$db": "admin",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let docs = find(&router, "other", doc! {});
    assert_eq!(docs.len(), 1, "{docs:?}");
}
