//! The 8.x fusion stages and `$changeStreamSplitLargeEvent`, pinned to
//! mongod 8.3.9 probes.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn batch(resp: &Document) -> Vec<Document> {
    match resp.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    }
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1, "t": "a", "s": 5 },
            doc! { "_id": 2, "t": "b", "s": 4 },
            doc! { "_id": 3, "t": "a", "s": 3 },
        ],
    )
    .unwrap();
    Router::new(e)
}

fn agg(r: &Router, pipeline: Vec<Document>) -> Document {
    r.handle(op(
        doc! { "aggregate": "c", "pipeline": pipeline, "cursor": {}, "$db": "t" },
    ))
    .body
}

fn code(body: &Document) -> i32 {
    body.get("code")
        .and_then(|c| c.as_i64().or_else(|| c.as_i32().map(|i| i as i64)))
        .unwrap_or(0) as i32
}

#[test]
fn rank_fusion_sums_reciprocal_ranks() {
    let r = router();
    let resp = agg(
        &r,
        vec![doc! { "$rankFusion": { "input": { "pipelines": {
            "p1": [{ "$sort": { "s": -1 } }],
            "p2": [{ "$sort": { "_id": 1 } }],
        }}}}],
    );
    assert_eq!(resp.get("ok"), Some(&Bson::Double(1.0)), "{resp:?}");
    let ids: Vec<i32> = batch(&resp)
        .iter()
        .filter_map(|d| d.get("_id").and_then(|v| v.as_i32()))
        .collect();
    // Both pipelines put _id 1 first; 2 and 3 tie on reciprocal rank.
    assert_eq!(ids[0], 1);
    assert_eq!(ids.len(), 3);
}

#[test]
fn rank_fusion_requires_a_ranked_or_sorted_subpipeline() {
    let r = router();
    let resp = agg(
        &r,
        vec![doc! { "$rankFusion": { "input": { "pipelines": {
            "p1": [{ "$match": { "t": "a" } }],
        }}}}],
    );
    assert_eq!(code(&resp), 9191100);
    assert!(resp
        .get_str("errmsg")
        .unwrap_or("")
        .contains("did not contain an explicit $sort"));
    let resp = agg(
        &r,
        vec![doc! { "$rankFusion": { "input": { "pipelines": {
            "p1": [{ "$sort": { "s": -1 } }],
        }}, "scoreFieldName": "score" }}],
    );
    assert_eq!(code(&resp), 40415);
    assert!(resp
        .get_str("errmsg")
        .unwrap_or("")
        .contains("$rankFusion.scoreFieldName"));
}

#[test]
fn score_stage_and_score_fusion() {
    let r = router();
    let resp = agg(
        &r,
        vec![doc! { "$score": { "score": 1, "normalization": "sigmoid" } }],
    );
    assert_eq!(batch(&resp).len(), 3);
    let resp = agg(
        &r,
        vec![doc! { "$score": { "score": { "$meta": "textScore" } } }],
    );
    assert_eq!(code(&resp), 40218);
    let resp = agg(
        &r,
        vec![doc! { "$scoreFusion": { "input": { "pipelines": {
            "p1": [{ "$sort": { "s": -1 } }],
        }, "normalization": "sigmoid" }}}],
    );
    assert_eq!(code(&resp), 9402500);
}

#[test]
fn split_large_event_is_change_stream_only() {
    let r = router();
    let resp = agg(&r, vec![doc! { "$changeStreamSplitLargeEvent": {} }]);
    assert_eq!(code(&resp), 20);
    assert!(resp
        .get_str("errmsg")
        .unwrap_or("")
        .contains("can only be used in a $changeStream pipeline"));
}
