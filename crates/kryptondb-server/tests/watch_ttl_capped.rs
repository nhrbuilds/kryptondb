//! Enterprise features: change streams, TTL indexes, capped, GridFS, snapshots.

use bson::{doc, Bson};
use kryptondb_core::{gridfs, Engine};
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(b: bson::Document) -> OpMsg {
    OpMsg::with_body(b, 1, 0)
}

#[test]
fn watch_insert_update_delete_stream() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! {"_id": 1, "v": 1}])
        .unwrap();
    let reg = e.watch_registry();
    let s1 = reg.latest_seq();
    let r = Router::new(e.clone());
    let resp = r.handle(op(
        doc! {"aggregate": "c", "pipeline": [{"$changeStream": {}}], "$db": "t"},
    ));
    let c = resp.body.get("cursor").unwrap().as_document().unwrap();
    assert_eq!(c.get("tailable"), Some(&Bson::Boolean(true)));
    let cursor_id = c.get("id").unwrap().as_i64().unwrap();
    assert!(cursor_id > 0, "change stream must return a live cursor");
    assert!(
        c.get("firstBatch").unwrap().as_array().unwrap().is_empty(),
        "change streams deliver only future events"
    );
    e.insert_documents("t", "c", vec![doc! {"_id": 2, "v": 2}])
        .unwrap();
    e.update_documents(
        "t",
        "c",
        &doc! {"_id": 1},
        &doc! {"$set": doc! {"v": 10}},
        false,
        false,
    )
    .unwrap();
    e.delete_documents("t", "c", &doc! {"_id": 1}, None)
        .unwrap();
    let (events, lagged) = reg.events_after(s1, 100);
    assert!(!lagged);
    assert_eq!(
        events.len(),
        3,
        "3 mutations -> 3 events, got {:?}",
        events.iter().map(|e| &e.op).collect::<Vec<_>>()
    );
    assert_eq!(events[0].op, "insert");
    assert_eq!(events[1].op, "update");
    assert_eq!(events[2].op, "delete");
    // getMore on the live change cursor delivers the three events.
    let resp2 = r.handle(op(doc! {"getMore": cursor_id, "batchSize": 10, "$db": "t"}));
    let c2 = resp2.body.get("cursor").unwrap().as_document().unwrap();
    let batch = c2.get("nextBatch").unwrap().as_array().unwrap();
    assert_eq!(batch.len(), 3, "getMore must deliver the 3 events");
    assert!(c2.get("postBatchResumeToken").is_some());
    let first = batch[0].as_document().unwrap();
    assert_eq!(
        first
            .get("ns")
            .unwrap()
            .as_document()
            .unwrap()
            .get_str("db")
            .unwrap(),
        "t",
        "change event ns must be a {{db, coll}} document"
    );
}

#[test]
fn change_stream_getmore_does_not_skip_the_event_at_a_batch_boundary() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "batch", vec![doc! {"_id": -1}])
        .unwrap();
    let r = Router::new(e.clone());
    let opened = r.handle(op(
        doc! {"aggregate": "batch", "pipeline": [{"$changeStream": {}}], "$db": "t"},
    ));
    let cursor = opened.body.get_document("cursor").unwrap();
    let cursor_id = cursor.get_i64("id").unwrap();
    assert!(cursor.get_array("firstBatch").unwrap().is_empty());

    e.insert_documents("t", "batch", (0..250).map(|id| doc! {"_id": id}).collect())
        .unwrap();

    let mut ids = Vec::new();
    for _ in 0..3 {
        let response = r.handle(op(doc! {
            "getMore": cursor_id,
            "batchSize": 100_i32,
            "$db": "t",
        }));
        let cursor = response.body.get_document("cursor").unwrap();
        for event in cursor.get_array("nextBatch").unwrap() {
            let event = event.as_document().unwrap();
            let key = event.get_document("documentKey").unwrap();
            ids.push(key.get_i32("_id").unwrap());
        }
    }
    assert_eq!(ids, (0..250).collect::<Vec<_>>());
}

#[test]
fn ttl_index_expires_docs() {
    let e = Engine::new();
    e.create_index_with_options("t", "otp", &doc! {"codes": 1}, None, Some(1))
        .unwrap();
    let now = bson::datetime::DateTime::now();
    e.insert_documents(
        "t",
        "otp",
        vec![
            doc! {"_id": 1, "codes": 1234, "exp": now}, // will expire after 1s window? exp field is codes? use field codes which is Int32 -> not Date -> never expires
        ],
    )
    .unwrap();
    // Use a Date field for TTL
    e.create_index_with_options("t", "otp2", &doc! {"exp": 1}, None, Some(3600))
        .unwrap();
    let past = bson::datetime::DateTime::from_millis(1);
    e.insert_documents(
        "t",
        "otp2",
        vec![
            doc! {"_id": 1, "exp": past},
            doc! {"_id": 2, "exp": bson::datetime::DateTime::now()},
        ],
    )
    .unwrap();
    let n = e.reap_expired_documents();
    assert!(n >= 1, "expired docs reaped, got {}", n);
    let count = e.count_documents("t", "otp2").unwrap();
    assert_eq!(count, 1, "only the fresh doc remains, got {}", count);
    // Empty-query correctness: non-date TTL field never expires
    assert_eq!(e.count_documents("t", "otp").unwrap(), 1);
}

#[test]
fn capped_evicts_oldest() {
    let e = Engine::new();
    e.create_collection("t", "log", Some((500, Some(3))), None)
        .unwrap();
    e.insert_documents(
        "t",
        "log",
        (0..10)
            .map(|i| doc! {"_id": i, "v": "x".repeat(50)})
            .collect(),
    )
    .unwrap();
    let n = e.count_documents("t", "log").unwrap();
    assert!(n <= 3, "capped max=3 must hold, got {}", n);
    let docs = e.find_documents("t", "log", None, None, None).unwrap();
    let ids: Vec<i32> = docs
        .iter()
        .map(|d| d.get("_id").unwrap().as_i32().unwrap())
        .collect();
    assert!(ids.contains(&9), "newest must survive: {:?}", ids);
    assert!(!ids.contains(&0), "oldest must be evicted: {:?}", ids);
    // fork preserves cap
    e.fork_database("t", "logforked").unwrap();
    let r = e.insert_documents("t", "log", vec![doc! {"_id": 100, "v": "y".repeat(50)}]);
    r.unwrap();
    assert!(
        e.count_documents("logforked", "log").unwrap() <= 3,
        "forked db keeps capped collection"
    );
}

#[test]
fn gridfs_roundtrip() {
    let id = bson::oid::ObjectId::new();
    let data = (0..700_000u32).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    let (file, chunks) = gridfs::split_file(id, "big.bin", None, &data);
    let e = Engine::new();
    e.insert_documents("t", "fs.files", vec![file]).unwrap();
    e.insert_documents("t", "fs.chunks", chunks).unwrap();
    assert_eq!(e.count_documents("t", "fs.chunks").unwrap(), 3); // 700k / 256k = 3
    let fetched = e
        .find_documents(
            "t",
            "fs.chunks",
            Some(&doc! {"files_id": Bson::ObjectId(id)}),
            None,
            None,
        )
        .unwrap();
    let joined = gridfs::join_chunks(fetched);
    assert_eq!(joined, data);
    // bucket helper
    let (f, ch) = gridfs::bucket_collections("fs");
    assert_eq!((f.as_str(), ch.as_str()), ("fs.files", "fs.chunks"));
}

#[test]
fn snapshot_session_isolation() {
    let e = Engine::new();
    e.insert_documents("t", "c", vec![doc! {"_id": 1}]).unwrap();
    e.start_session("s1".to_string(), &["t"]).unwrap();
    // write after snapshot
    e.insert_documents("t", "c", vec![doc! {"_id": 2}]).unwrap();
    // snapshot must not see _id 2, live must
    let snap = e.session_snapshot("s1", "t").unwrap();
    let coll = snap.get_collection("c").unwrap();
    let in_snap = !coll.find(Some(&doc! {"_id": 2}), None, None).is_empty();
    let live = e.count_documents("t", "c").unwrap();
    assert!(!in_snap, "snapshot must not see post-snapshot write");
    assert_eq!(live, 2, "live engine sees both");
    e.end_session("s1");
    assert!(e.session_snapshot("s1", "t").is_none());
}
