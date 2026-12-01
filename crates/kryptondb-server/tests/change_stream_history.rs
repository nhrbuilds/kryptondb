//! Change-stream history options and pipeline stage rules. Every expectation
//! here was produced against a live mongod 8.3.9 replica set (probe 18):
//! startAfter/resumeAfter pin the stream after a known token without replaying
//! consumed events; a past startAtOperationTime REPLAYS the retained history;
//! the stage whitelist is $match/$project/$addFields/$set/$unset/$replaceRoot/
//! $replaceWith/$redact, everything else is rejected, known stages with code
//! 20 IllegalOperation, unknown ones with 40324, and a drop delivers a "drop"
//! event BEFORE the invalidate.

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

fn open_watch(
    router: &Router,
    coll: &str,
    spec: Document,
) -> Result<(i64, Vec<Document>), Document> {
    let resp = router.handle(op(doc! {
        "aggregate": coll,
        "pipeline": [{ "$changeStream": spec }],
        "$db": "cs",
    }));
    let body = resp.body;
    if body.get("ok") != Some(&Bson::Double(1.0)) {
        return Err(body.clone());
    }
    let c = body.get("cursor").unwrap().as_document().unwrap();
    let batch = c
        .get("firstBatch")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_document().cloned())
        .collect();
    Ok((c.get("id").unwrap().as_i64().unwrap(), batch))
}

fn get_more(router: &Router, id: i64, coll: &str) -> Vec<Document> {
    let resp = router.handle(op(doc! {
        "getMore": id, "collection": coll, "$db": "cs",
    }));
    resp.body
        .get("cursor")
        .and_then(|c| c.as_document())
        .and_then(|c| c.get("nextBatch"))
        .and_then(|b| b.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_document().cloned()).collect())
        .unwrap_or_default()
}

fn token_of(ev: &Document) -> Document {
    ev.get_document("_id").unwrap().clone()
}

// A real token pins the stream AFTER that event: the consumed event is not
// replayed, the next one is (probe 18: startAfter AND resumeAfter both).
#[test]
fn start_after_pins_after_the_token() {
    let router = router();
    router.handle(op(
        doc! { "insert": "p", "documents": [{ "_id": 1 }], "$db": "cs" },
    ));
    let (id, batch) = open_watch(&router, "p", doc! {}).unwrap();
    router.handle(op(
        doc! { "insert": "p", "documents": [{ "_id": 2 }], "$db": "cs" },
    ));
    let evs = get_more(&router, id, "p");
    assert_eq!(evs.len(), 1, "{batch:?}");
    router.handle(op(
        doc! { "insert": "p", "documents": [{ "_id": 3 }], "$db": "cs" },
    ));
    let evs3 = get_more(&router, id, "p");
    assert_eq!(evs3.len(), 1);
    // The token of the LAST consumed event: starting after it replays nothing.
    let token = token_of(&evs3[0]);

    for (i, opt) in ["startAfter", "resumeAfter"].into_iter().enumerate() {
        let (id2, batch2) = open_watch(&router, "p", doc! { opt: token.clone() }).unwrap();
        // Whatever is already pending (101 from the previous iteration) may
        // arrive in the first batch, but nothing at or before the token ever
        // replays.
        for ev in &batch2 {
            let did = ev
                .get_document("documentKey")
                .unwrap()
                .get_i64("_id")
                .ok()
                .or_else(|| {
                    ev.get_document("documentKey")
                        .unwrap()
                        .get_i32("_id")
                        .ok()
                        .map(|v| v as i64)
                })
                .unwrap();
            assert!(did > 3, "{opt} replayed a consumed event: {ev:?}");
        }
        let fresh = 100 + (i as i64) * 10 + 1;
        router.handle(op(
            doc! { "insert": "p", "documents": [{ "_id": fresh }], "$db": "cs" },
        ));
        let evs2 = get_more(&router, id2, "p");
        assert_eq!(evs2.len(), 1, "{opt}: the next event is delivered");
        assert_eq!(
            evs2[0]
                .get_document("documentKey")
                .unwrap()
                .get_i64("_id")
                .ok()
                .or_else(|| evs2[0]
                    .get_document("documentKey")
                    .unwrap()
                    .get_i32("_id")
                    .ok()
                    .map(|v| v as i64)),
            Some(fresh)
        );
    }
}

// A past startAtOperationTime REPLAYS the ring's retained events (probe 18:
// a watch opened at T-100s received every event since T-100s).
#[test]
fn past_operation_time_replays_history() {
    let router = router();
    router.handle(op(
        doc! { "insert": "h", "documents": [{ "_id": 1 }, { "_id": 2 }], "$db": "cs" },
    ));
    let past = Bson::Timestamp(bson::Timestamp {
        time: (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 100) as u32,
        increment: 1,
    });
    let (id, batch) = open_watch(&router, "h", doc! { "startAtOperationTime": past }).unwrap();
    let ids: Vec<i64> = batch
        .iter()
        .map(|d| {
            d.get_document("documentKey")
                .unwrap()
                .get_i64("_id")
                .ok()
                .or_else(|| {
                    d.get_document("documentKey")
                        .unwrap()
                        .get_i32("_id")
                        .ok()
                        .map(|v| v as i64)
                })
                .unwrap()
        })
        .collect();
    assert_eq!(ids, vec![1, 2], "history replays: {batch:?}");
    // And the stream still sees new events afterwards.
    router.handle(op(
        doc! { "insert": "h", "documents": [{ "_id": 3 }], "$db": "cs" },
    ));
    let evs = get_more(&router, id, "h");
    assert_eq!(evs.len(), 1);
}

// startAfter takes precedence when both it and startAtOperationTime are given
// (probe 18: they open together without error, no replay), and a fabricated
// token OPENS the stream (mongod does not validate it at open).
#[test]
fn start_after_beats_operation_time_and_fake_tokens_open() {
    let router = router();
    let (id, batch) = open_watch(&router, "f", doc! {}).unwrap();
    assert!(batch.is_empty());
    router.handle(op(
        doc! { "insert": "f", "documents": [{ "_id": 1 }], "$db": "cs" },
    ));
    let evs = get_more(&router, id, "f");
    assert_eq!(evs.len(), 1);
    router.handle(op(
        doc! { "insert": "f", "documents": [{ "_id": 2 }], "$db": "cs" },
    ));
    // The token of the LAST consumed event: starting after it replays nothing.
    let evs2 = get_more(&router, id, "f");
    assert_eq!(evs2.len(), 1);
    let token = token_of(&evs2[0]);

    let past = Bson::Timestamp(bson::Timestamp {
        time: (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 100) as u32,
        increment: 1,
    });
    let (id2, batch2) = open_watch(
        &router,
        "f",
        doc! { "startAfter": token.clone(), "startAtOperationTime": past },
    )
    .unwrap();
    assert!(batch2.is_empty(), "token wins, no replay: {batch2:?}");
    router.handle(op(
        doc! { "insert": "f", "documents": [{ "_id": 3 }], "$db": "cs" },
    ));
    assert_eq!(get_more(&router, id2, "f").len(), 1);

    let fake = doc! { "startAfter": { "_data": "8264FA0B1E000000012B022C0100296E5A1004AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAF0418264FA0B1E10" } };
    let (id3, _) = open_watch(&router, "f", fake).unwrap();
    assert_ne!(id3, 0, "a fabricated token still opens the stream");
}

// The probed stage whitelist: the 8 permitted stages open; every other known
// aggregation stage is code 20 IllegalOperation with mongod's exact message
// ($count names its internal $group); an unknown name is 40324.
#[test]
fn stage_whitelist_matches_mongod() {
    let router = router();
    router.handle(op(
        doc! { "insert": "w", "documents": [{ "_id": 1 }], "$db": "cs" },
    ));
    for ok_stage in [
        doc! { "$match": { "operationType": "insert" } },
        doc! { "$project": { "operationType": 1 } },
        doc! { "$addFields": { "x": 1 } },
        doc! { "$set": { "x": 1 } },
        doc! { "$unset": "x" },
        doc! { "$replaceRoot": { "newRoot": { "a": 1 } } },
        doc! { "$replaceWith": { "a": 1 } },
        doc! { "$redact": "$$KEEP" },
    ] {
        let resp = router.handle(op(doc! {
            "aggregate": "w",
            "pipeline": [{ "$changeStream": {} }, ok_stage.clone()],
            "$db": "cs",
        }));
        assert_eq!(
            resp.body.get("ok"),
            Some(&Bson::Double(1.0)),
            "{ok_stage} must be permitted: {:?}",
            resp.body
        );
    }
    for (bad, reported) in [
        (doc! { "$group": { "_id": null } }, "$group"),
        (doc! { "$limit": 1 }, "$limit"),
        (doc! { "$skip": 1 }, "$skip"),
        (doc! { "$sort": { "x": 1 } }, "$sort"),
        (
            doc! { "$lookup": { "from": "w", "localField": "a", "foreignField": "b", "as": "j" } },
            "$lookup",
        ),
        (doc! { "$count": "n" }, "$group"),
    ] {
        let resp = router.handle(op(doc! {
            "aggregate": "w",
            "pipeline": [{ "$changeStream": {} }, bad.clone()],
            "$db": "cs",
        }));
        assert_eq!(resp.body.get("ok"), Some(&Bson::Double(0.0)), "{bad:?}");
        assert_eq!(
            resp.body.get("code").and_then(|v| v.as_i32()),
            Some(20),
            "{bad:?}: {:?}",
            resp.body
        );
        assert_eq!(
            resp.body.get_str("errmsg").ok(),
            Some(format!("{reported} is not permitted in a $changeStream pipeline").as_str()),
            "{bad:?}"
        );
    }
    let resp = router.handle(op(doc! {
        "aggregate": "w",
        "pipeline": [{ "$changeStream": {} }, { "$bogus": {} }],
        "$db": "cs",
    }));
    assert_eq!(resp.body.get("code").and_then(|v| v.as_i32()), Some(40324));
    assert_eq!(
        resp.body.get_str("errmsg").ok(),
        Some("Unrecognized pipeline stage name: '$bogus'")
    );
}

// The permitted stages actually TRANSFORM the events, in order.
#[test]
fn permitted_stages_transform_events() {
    let router = router();
    router.handle(op(
        doc! { "insert": "t", "documents": [{ "_id": 1, "k": "keep" }, { "_id": 2, "k": "drop" }], "$db": "cs" },
    ));
    // $match + $addFields + $unset + $project in one pipeline.
    let (id, _) = open_watch(&router, "t", doc! {}).unwrap();
    let _ = get_more(&router, id, "t"); // drain the two seed inserts

    let (id2, _) = open_watch(&router, "t", doc! {}).unwrap();
    let _ = id2;

    let resp = router
        .handle(op(doc! {
            "aggregate": "t",
            "pipeline": [
                { "$changeStream": {} },
                { "$match": { "operationType": "insert" } },
                { "$addFields": { "extra": "yes" } },
                { "$unset": "ns" },
                { "$project": { "operationType": 1, "documentKey": 1, "extra": 1 } },
            ],
            "$db": "cs",
        }))
        .body;
    let cid = resp
        .get("cursor")
        .unwrap()
        .as_document()
        .unwrap()
        .get("id")
        .unwrap()
        .as_i64()
        .unwrap();
    router.handle(op(
        doc! { "insert": "t", "documents": [{ "_id": 9, "k": "new" }], "$db": "cs" },
    ));
    let evs = get_more(&router, cid, "t");
    assert_eq!(evs.len(), 1, "{evs:?}");
    let ev = &evs[0];
    assert!(ev.get("ns").is_none(), "$unset removed ns: {ev:?}");
    assert_eq!(ev.get_str("extra").ok(), Some("yes"), "{ev:?}");
    assert!(
        ev.get("clusterTime").is_none(),
        "$project limited fields: {ev:?}"
    );
    assert!(ev.get_document("documentKey").is_ok(), "{ev:?}");

    // $replaceWith reshapes the event entirely.
    let resp = router
        .handle(op(doc! {
            "aggregate": "t",
            "pipeline": [
                { "$changeStream": {} },
                { "$replaceWith": { "op": "$operationType" } },
            ],
            "$db": "cs",
        }))
        .body;
    let cid = resp
        .get("cursor")
        .unwrap()
        .as_document()
        .unwrap()
        .get("id")
        .unwrap()
        .as_i64()
        .unwrap();
    router.handle(op(
        doc! { "insert": "t", "documents": [{ "_id": 10 }], "$db": "cs" },
    ));
    let evs = get_more(&router, cid, "t");
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].get_str("op").ok(), Some("insert"), "{:?}", evs[0]);
    assert!(evs[0].get("documentKey").is_none());
}

// A drop of the watched collection delivers a "drop" event and THEN the
// invalidate (probe 18: ["drop", "invalidate"]).
#[test]
fn drop_delivers_drop_then_invalidate() {
    let router = router();
    let (id, _) = open_watch(&router, "gone", doc! {}).unwrap();
    router.handle(op(
        doc! { "insert": "gone", "documents": [{ "a": 1 }], "$db": "cs" },
    ));
    let _ = get_more(&router, id, "gone"); // consume the insert
    router.handle(op(doc! { "drop": "gone", "$db": "cs" }));
    let evs = get_more(&router, id, "gone");
    let kinds: Vec<&str> = evs
        .iter()
        .filter_map(|d| d.get_str("operationType").ok())
        .collect();
    assert_eq!(kinds, vec!["drop", "invalidate"], "{evs:?}");
}
