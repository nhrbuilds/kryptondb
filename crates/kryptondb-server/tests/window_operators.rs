//! The `$setWindowFields` output's operators.
//!
//! mongod accepts the window functions and `$mergeObjects` in a window
//! output, and refuses anything else with the code 9 ("Unrecognized window
//! function, $X") -- while it PARSES the stage, so an empty collection is
//! refused too (probed on mongod 8.3.9 and mongod 9.0.8, 2026-12-08).

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router() -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents(
        "t",
        "c",
        vec![
            doc! { "_id": 1, "x": "p", "a": 1, "w": { "k1": 1 } },
            doc! { "_id": 2, "x": "p", "a": 2, "w": { "k2": 2 } },
            doc! { "_id": 3, "x": "q", "a": 3, "w": { "k3": 3 } },
        ],
    )
    .unwrap();
    Router::new(e)
}

fn window(r: &Router, output: Document) -> Document {
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$setWindowFields": {
            "partitionBy": "$x",
            "sortBy": { "a": 1 },
            "output": output,
        } }],
        "$db": "t",
    }));
    resp.body
}

#[test]
fn merge_objects_merges_the_windows_documents() {
    let r = router();
    let body = window(&r, doc! { "o": { "$mergeObjects": "$w" } });
    assert_eq!(body.get("ok"), Some(&Bson::Double(1.0)), "{:?}", body);
    let rows: Vec<Document> = match body.get("cursor") {
        Some(Bson::Document(c)) => match c.get("firstBatch") {
            Some(Bson::Array(a)) => a.iter().filter_map(|v| v.as_document().cloned()).collect(),
            _ => vec![],
        },
        _ => vec![],
    };
    assert_eq!(rows.len(), 3, "{rows:?}");
    // The partition 'p' holds two rows: the merged document carries both.
    let merged = rows[0].get_document("o").expect("the merged document");
    assert_eq!(merged.get_i32("k1").ok(), Some(1), "{rows:?}");
    assert_eq!(merged.get_i32("k2").ok(), Some(2), "{rows:?}");
    // The other partition holds one row.
    let merged = rows[2].get_document("o").expect("the merged document");
    assert_eq!(merged.get_i32("k3").ok(), Some(3), "{rows:?}");
    assert!(merged.get("k1").is_none(), "{rows:?}");
}

#[test]
fn an_unknown_window_operator_is_refused_while_the_stage_is_parsed() {
    let r = router();
    let body = window(&r, doc! { "o": { "$bogusOperator": 1 } });
    assert_eq!(body.get("code"), Some(&Bson::Int32(9)), "{body:?}");
    assert_eq!(
        body.get_str("errmsg"),
        Ok("Unrecognized window function, $bogusOperator"),
        "{body:?}"
    );
    // The refusal comes before a document is read: an empty collection is
    // refused too.
    let e = Arc::new(Engine::new());
    let r = Router::new(e);
    let resp = r.handle(op(doc! {
        "aggregate": "c",
        "pipeline": [{ "$setWindowFields": {
            "partitionBy": "$x",
            "sortBy": { "a": 1 },
            "output": { "o": { "$bogusOperator": 1 } },
        } }],
        "$db": "t",
    }));
    assert_eq!(
        resp.body.get("code"),
        Some(&Bson::Int32(9)),
        "{:?}",
        resp.body
    );
}

#[test]
fn a_window_expression_is_not_a_window_function() {
    // $currentDate is an expression, not a window function: mongod refuses
    // it with the same code 9.
    let r = router();
    let body = window(&r, doc! { "o": { "$currentDate": {} } });
    assert_eq!(body.get("code"), Some(&Bson::Int32(9)), "{body:?}");
    assert_eq!(
        body.get_str("errmsg"),
        Ok("Unrecognized window function, $currentDate"),
        "{body:?}"
    );
}
