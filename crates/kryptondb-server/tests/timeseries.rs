//! Time-series collections: `create {timeseries: {...}}` with mongod's
//! observable semantics, measurements stored and queried individually, the
//! metaField auto-indexed, listCollections echoing `type: "timeseries"`, and
//! `expireAfterSeconds` expiring against the timeField.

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

/// create + listCollections echo + auto metaField index + listIndexes.
#[test]
fn create_and_catalog() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    create_ok(
        &router,
        doc! {
            "create": "weather",
            "timeseries": {
                "timeField": "timestamp",
                "metaField": "sensorId",
                "granularity": "minutes",
            },
            "expireAfterSeconds": 86_400_i64,
            "$db": "t",
        },
    );
    let resp = router.handle(op(doc! { "listCollections": 1_i32, "$db": "t" }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
    let batch = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .clone();
    let entry = batch
        .iter()
        .filter_map(|v| v.as_document())
        .find(|d| d.get_str("name").unwrap_or_default() == "weather")
        .expect("weather entry in listCollections");
    assert_eq!(entry.get_str("type").unwrap_or_default(), "timeseries");
    let ts_opts = entry
        .get_document("options")
        .unwrap()
        .get_document("timeseries")
        .unwrap()
        .clone();
    assert_eq!(
        ts_opts.get_str("timeField").unwrap_or_default(),
        "timestamp"
    );
    assert_eq!(ts_opts.get_str("metaField").unwrap_or_default(), "sensorId");
    assert_eq!(
        ts_opts.get_str("granularity").unwrap_or_default(),
        "minutes"
    );
    // The collection-level TTL sits BESIDE the `timeseries` document and
    // echoes as an Int64 (probed on 9.0.9, 2026-12-20: the reference answers
    // options.expireAfterSeconds = 86400 as a long, and its
    // options.timeseries carries only the bucketing fields).
    let options = entry.get_document("options").unwrap();
    assert_eq!(
        options.get("expireAfterSeconds"),
        Some(&Bson::Int64(86_400))
    );
    assert!(!ts_opts.contains_key("expireAfterSeconds"));

    // The metaField is auto-indexed and visible to listIndexes.
    let resp = router.handle(op(doc! { "listIndexes": "weather", "$db": "t" }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .clone();
    let names: Vec<String> = batch
        .iter()
        .filter_map(|v| v.as_document())
        .filter_map(|d| d.get_str("name").ok().map(|s| s.to_string()))
        .collect();
    assert!(
        names.contains(&"sensorId_1_timestamp_1".to_string()),
        "meta+time index: {:?}",
        names
    );
    assert!(
        !names.contains(&"_id_".to_string()),
        "time-series listIndexes has no _id_: {:?}",
        names
    );

    // Ordinary collections still report type "collection".
    create_ok(&router, doc! { "create": "plain", "$db": "t" });
    let resp = router.handle(op(doc! { "listCollections": 1_i32, "$db": "t" }));
    let plain = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document())
        .find(|d| d.get_str("name").unwrap_or_default() == "plain")
        .unwrap()
        .clone();
    assert_eq!(plain.get_str("type").unwrap_or_default(), "collection");
}

/// Invalid timeseries options fail loudly.
#[test]
fn create_validation() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine);
    // Missing timeField.
    let resp = router.handle(op(doc! {
        "create": "bad", "timeseries": { "metaField": "m" }, "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
    assert_eq!(resp.body.get("code"), Some(&Bson::Int32(2)));
    // Invalid granularity.
    let resp = router.handle(op(doc! {
        "create": "bad",
        "timeseries": { "timeField": "t", "granularity": "nanoseconds" },
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
    let msg = resp.body.get_str("errmsg").unwrap_or_default();
    assert!(msg.contains("granularity"), "{msg}");
    // Negative expiry.
    let resp = router.handle(op(doc! {
        "create": "bad",
        "timeseries": { "timeField": "t" },
        "expireAfterSeconds": -1_i64,
        "$db": "t",
    }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)));
}

/// Measurements are stored and queried individually: CRUD and aggregation
/// behave exactly like a normal collection (mongod presents individual
/// measurements; bucketing is its storage optimization).
#[test]
fn crud_and_aggregation() {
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
    // 60 readings across 4 sensors, deterministic.
    let docs: Vec<Document> = (0..60)
        .map(|i| {
            doc! {
                "t": Bson::DateTime(bson::DateTime::from_millis(1_700_000_000_000 + i as i64 * 60_000)),
                "sensor": format!("s{}", i % 4),
                "deg": 18 + (i * 7) % 9,
            }
        })
        .collect();
    let resp = router.handle(op(doc! {
        "insert": "temps", "documents": docs.clone(), "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    assert_eq!(resp.body.get("n"), Some(&Bson::Int32(60)));

    // Point query through the meta index.
    let got = find(&router, "temps", doc! { "sensor": "s1" });
    assert_eq!(got.len(), 15, "s1 holds every 4th reading");
    for d in &got {
        assert_eq!(d.get_str("sensor").unwrap_or_default(), "s1");
    }

    // Aggregation $group by metaField matches a hand count.
    let resp = router.handle(op(doc! {
        "aggregate": "temps",
        "pipeline": [
            { "$group": { "_id": "$sensor", "n": { "$sum": 1_i32 } } },
            { "$sort": { "_id": 1_i32 } },
        ],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );
    let batch = resp
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .clone();
    let counts: Vec<i64> = batch
        .iter()
        .filter_map(|v| v.as_document())
        .map(|d| d.get_i32("n").unwrap_or(0) as i64)
        .collect();
    assert_eq!(counts, vec![15, 15, 15, 15]);
}

/// expireAfterSeconds expires measurements against the timeField via the
/// janitor; the survivor set matches the independently computed expectation.
#[test]
fn expiry_against_timefield() {
    let engine = Arc::new(Engine::new());
    let router = router_with(engine.clone());
    create_ok(
        &router,
        doc! {
            "create": "logs",
            "timeseries": { "timeField": "t" },
            "expireAfterSeconds": 3_600_i64, // 1 hour
            "$db": "t",
        },
    );
    // The janitor's cutoff is wall-clock now, so the readings are placed
    // relative to the same real clock.
    let now_ms: i64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    // 20 readings older than the cutoff (now - 1h), 30 newer.
    let docs: Vec<Document> = (0..50)
        .map(|i| {
            let offset_ms = if i < 20 {
                -(2 * 3_600 * 1000) // 2 hours old: expired
                + i as i64 * 1000
            } else {
                -(600 * 1000) // 10 minutes old: survives
                + (i - 20) as i64 * 1000
            };
            doc! { "t": Bson::DateTime(bson::DateTime::from_millis(now_ms + offset_ms)), "i": i }
        })
        .collect();
    let resp = router.handle(op(doc! {
        "insert": "logs", "documents": docs, "$db": "t",
    }));
    assert_eq!(
        resp.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        resp.body
    );

    // The janitor runs the timeseries expiry alongside TTL indexes.
    let deleted = engine.reap_expired_documents();
    assert_eq!(deleted, 20, "the 20 two-hour-old readings expire");

    let got = find(&router, "logs", doc! {});
    assert_eq!(got.len(), 30, "survivors");
    for d in &got {
        let i = d.get_i32("i").unwrap() as i64;
        assert!(i >= 20, "expired reading {} survived", i);
    }

    // Re-running the janitor is idempotent.
    assert_eq!(engine.reap_expired_documents(), 0);
}
