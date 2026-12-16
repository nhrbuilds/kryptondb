//! `$changeStreamSplitLargeEvent`: the 16 MiB fragmentation shape and the
//! placement rule, pinned to mongod 9.0.9 probes.
//!
//! A probe on a single-node replica set recorded an update event with a
//! pre-image and a post-image near 16 MiB each. mongod delivered three
//! fragments: the metadata and `fullDocument` first, then
//! `fullDocumentBeforeChange`, then `updateDescription`. Every fragment was
//! below 16 MiB and carried its own resume token. A full-size insert event
//! (no optional image fields) was not fragmented.

use std::sync::Arc;

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;

const MAX_EVENT_SIZE: usize = 16 * 1024 * 1024;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn open(router: &Router, body: Document) -> Document {
    router.handle(op(body)).body
}

fn code(body: &Document) -> i32 {
    match body.get("code") {
        Some(Bson::Int32(c)) => *c,
        Some(Bson::Int64(c)) => *c as i32,
        _ => 0,
    }
}

fn batch(router: &Router, id: i64) -> Vec<Document> {
    let resp = open(
        router,
        doc! { "getMore": id, "batchSize": 1000_i32, "$db": "t" },
    );
    resp.get_document("cursor")
        .ok()
        .and_then(|c| c.get_array("nextBatch").ok())
        .map(|a| a.iter().filter_map(|v| v.as_document().cloned()).collect())
        .unwrap_or_default()
}

#[test]
fn oversized_events_split_into_mongods_three_fragments() {
    let engine = Arc::new(Engine::new());
    let router = Router::new(engine.clone());
    open(
        &router,
        doc! {
            "create": "c",
            "changeStreamPreAndPostImages": { "enabled": true },
            "$db": "t",
        },
    );
    let payload = 16 * 1024 * 1024 - 1024;
    engine
        .insert_documents(
            "t",
            "c",
            vec![doc! { "_id": 1, "payload": "a".repeat(payload) }],
        )
        .unwrap();
    let resp = open(
        &router,
        doc! {
            "aggregate": "c",
            "pipeline": [
                { "$changeStream": {
                    "fullDocument": "whenAvailable",
                    "fullDocumentBeforeChange": "whenAvailable",
                }},
                { "$changeStreamSplitLargeEvent": {} },
            ],
            "$db": "t",
        },
    );
    let id = resp
        .get_document("cursor")
        .and_then(|c| c.get_i64("id"))
        .expect("a cursor id");
    engine
        .update_documents(
            "t",
            "c",
            &doc! { "_id": 1 },
            &doc! { "$set": { "payload": "b".repeat(payload) } },
            false,
            false,
        )
        .unwrap();
    let events = batch(&router, id);
    assert_eq!(events.len(), 3, "mongod's three fragments: {events:?}");

    let split = |event: &Document| event.get_document("splitEvent").unwrap().clone();
    assert_eq!(split(&events[0]).get_i32("fragment"), Ok(1));
    assert_eq!(split(&events[0]).get_i32("of"), Ok(3));
    assert!(events[0].get_document("fullDocument").is_ok());
    assert!(events[0].get("fullDocumentBeforeChange").is_none());
    assert!(events[0].get("updateDescription").is_none());
    assert_eq!(
        events[0].get_str("operationType"),
        Ok("update"),
        "fragment 1 keeps the metadata"
    );

    assert_eq!(split(&events[1]).get_i32("fragment"), Ok(2));
    assert!(events[1].get_document("fullDocumentBeforeChange").is_ok());
    assert!(events[1].get("fullDocument").is_none());
    assert!(events[1].get("updateDescription").is_none());

    assert_eq!(split(&events[2]).get_i32("fragment"), Ok(3));
    assert!(events[2].get_document("updateDescription").is_ok());
    assert!(events[2].get("fullDocument").is_none());
    assert!(events[2].get("fullDocumentBeforeChange").is_none());

    // A distinct resume token per fragment, like mongod.
    let tokens: Vec<&Bson> = events.iter().map(|e| e.get("_id").unwrap()).collect();
    assert_ne!(tokens[0], tokens[1]);
    assert_ne!(tokens[1], tokens[2]);
    for event in &events {
        let size = bson::to_vec(event).unwrap().len();
        assert!(size <= MAX_EVENT_SIZE, "fragment is {size} bytes");
    }

    // mongod resumes from a fragment token inside the original event and
    // delivers the remaining fragments (probed: resuming from fragment 1
    // returned fragments 2 and 3).
    let resumed = open(
        &router,
        doc! {
            "aggregate": "c",
            "pipeline": [{
                "$changeStream": {
                    "fullDocument": "whenAvailable",
                    "fullDocumentBeforeChange": "whenAvailable",
                    "resumeAfter": events[0].get("_id").unwrap().clone(),
                }
            }, { "$changeStreamSplitLargeEvent": {} }],
            "$db": "t",
        },
    );
    assert_eq!(resumed.get("ok"), Some(&Bson::Double(1.0)), "{resumed:?}");
    let resumed_batch: Vec<Document> = resumed
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document().cloned())
        .collect();
    assert_eq!(resumed_batch.len(), 2, "{resumed_batch:?}");
    assert_eq!(
        resumed_batch[0]
            .get_document("splitEvent")
            .unwrap()
            .get_i32("fragment"),
        Ok(2)
    );
    assert_eq!(
        resumed_batch[1]
            .get_document("splitEvent")
            .unwrap()
            .get_i32("fragment"),
        Ok(3)
    );
}

#[test]
fn split_large_event_must_be_the_last_stage() {
    let engine = Arc::new(Engine::new());
    engine
        .insert_documents("t", "c", vec![doc! { "_id": 1 }])
        .unwrap();
    let router = Router::new(engine);
    let resp = open(
        &router,
        doc! {
            "aggregate": "c",
            "pipeline": [
                { "$changeStream": {} },
                { "$changeStreamSplitLargeEvent": {} },
                { "$match": { "operationType": "insert" } },
            ],
            "$db": "t",
        },
    );
    assert_eq!(code(&resp), 7_182_802, "{resp:?}");
    assert_eq!(resp.get_str("codeName"), Ok("Location7182802"), "{resp:?}");
    assert_eq!(
        resp.get_str("errmsg"),
        Ok("$changeStreamSplitLargeEvent must be the last stage in the pipeline")
    );
}
