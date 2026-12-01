//! The wire's byte-composed reply must answer exactly what the parsed
//! reply answers, same documents, same namespace, same shape. The two
//! lanes are only allowed to differ where mongod's differ too (the cursor
//! id is minted per find).

use std::sync::Arc;

use bson::{doc, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;

fn router(docs: Vec<Document>) -> Router {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", docs).unwrap();
    Router::new(e)
}

fn docs(n: i32) -> Vec<Document> {
    (0..n)
        .map(|i| doc! { "_id": i, "i": i, "name": format!("u{i}") })
        .collect()
}

/// The documents of a cursor reply, whichever field the batch rode in.
fn batch(reply: &Document, field: &str) -> Vec<Document> {
    reply
        .get_document("cursor")
        .and_then(|c| c.get_array(field))
        .map(|a| {
            a.iter()
                .map(|v| v.as_document().cloned().expect("document"))
                .collect()
        })
        .unwrap_or_default()
}

/// The wire lane composes the reply from the records' own bytes; the
/// parsed lane builds it from documents. They must agree.
#[tokio::test]
async fn the_wire_reply_and_the_parsed_reply_answer_the_same_thing() {
    let r = router(docs(250));
    let body = doc! {
        "find": "c",
        "filter": doc! { "i": { "$gte": 0 } },
        "batchSize": 100_i32,
        "$db": "t",
    };

    let parsed = r.handle(OpMsg::with_body(body.clone(), 1, 0)).body;
    let wire = r.handle_async(OpMsg::with_body(body, 2, 0)).await;
    let bytes = wire.raw_body.expect("the wire lane composed the reply");
    let decoded: Document = bson::from_slice(&bytes).expect("the composed bytes decode");

    assert_eq!(decoded.get("ok"), parsed.get("ok"));
    assert_eq!(
        decoded.get_document("cursor").map(|c| c.get_str("ns")),
        parsed.get_document("cursor").map(|c| c.get_str("ns"))
    );
    assert_eq!(
        batch(&decoded, "firstBatch"),
        batch(&parsed, "firstBatch"),
        "the composed batch must hold the same documents as the parsed one"
    );
}

/// A find that does not fit in one batch pages: the first batch and every
/// later batch are composed from the records the cursor still holds.
#[tokio::test]
async fn the_paged_reply_pages_from_the_records_bytes() {
    let r = router(docs(250));
    let first = r
        .handle_async(OpMsg::with_body(
            doc! { "find": "c", "filter": doc! {}, "batchSize": 100_i32, "$db": "t" },
            1,
            0,
        ))
        .await;
    let bytes = first.raw_body.expect("the wire lane composed the reply");
    let decoded: Document = bson::from_slice(&bytes).expect("decode");
    let cursor = decoded.get_document("cursor").expect("cursor");
    let cursor_id = cursor.get_i64("id").expect("cursor id");
    assert!(cursor_id != 0, "a paged find mints a cursor");
    assert_eq!(batch(&decoded, "firstBatch").len(), 100);

    // The rest of the result arrives through getMore, composed the same way.
    let mut seen = batch(&decoded, "firstBatch").len();
    let mut id = cursor_id;
    while id != 0 {
        let more = r
            .handle_async(OpMsg::with_body(
                doc! { "getMore": id, "collection": "c", "batchSize": 100_i32, "$db": "t" },
                2,
                0,
            ))
            .await;
        let bytes = more.raw_body.expect("the wire lane composed the reply");
        let decoded: Document = bson::from_slice(&bytes).expect("decode");
        let cursor = decoded.get_document("cursor").expect("cursor");
        let next = batch(&decoded, "nextBatch");
        seen += next.len();
        id = cursor.get_i64("id").expect("cursor id");
    }
    assert_eq!(seen, 250, "every document arrives across the pages");

    // The documents themselves are in order and intact.
    let first = r
        .handle_async(OpMsg::with_body(
            doc! { "find": "c", "filter": doc! {}, "batchSize": 250_i32, "$db": "t" },
            3,
            0,
        ))
        .await;
    let bytes = first.raw_body.expect("composed");
    let decoded: Document = bson::from_slice(&bytes).expect("decode");
    let all = batch(&decoded, "firstBatch");
    assert_eq!(all.len(), 250);
    for (n, d) in all.iter().enumerate() {
        assert_eq!(d.get_i32("i").unwrap(), n as i32);
        assert_eq!(d.get_str("name").unwrap(), format!("u{n}"));
    }
}

/// A cursor opened by the wire lane inside a transaction belongs to that
/// transaction: once it ends, the leftover cursor must not drain the
/// snapshot. (The parsed lane's twin lives in transactions.rs.)
#[tokio::test]
async fn a_wire_cursor_inside_a_transaction_does_not_outlive_it() {
    let r = router(docs(250));
    let lsid = doc! { "id": bson::Bson::String("s1".into()) };
    let first = r
        .handle_async(OpMsg::with_body(
            doc! {
                "find": "c",
                "batchSize": 10_i32,
                "lsid": lsid.clone(),
                "txnNumber": 1_i64,
                "startTransaction": true,
                "autocommit": false,
                "$db": "t",
            },
            1,
            0,
        ))
        .await;
    let bytes = first.raw_body.expect("the wire lane composed the reply");
    let decoded: Document = bson::from_slice(&bytes).expect("decode");
    let id = decoded
        .get_document("cursor")
        .and_then(|c| c.get_i64("id"))
        .expect("cursor id");
    assert_ne!(id, 0, "a paged find mints a cursor");

    let abort = r
        .handle_async(OpMsg::with_body(
            doc! {
                "abortTransaction": 1,
                "lsid": lsid.clone(),
                "txnNumber": 1_i64,
                "autocommit": false,
                "$db": "t",
            },
            2,
            0,
        ))
        .await;
    assert_eq!(abort.body.get_f64("ok"), Ok(1.0), "{:?}", abort.body);

    // The aborted snapshot must not be readable through the leftover cursor.
    let late = r
        .handle_async(OpMsg::with_body(
            doc! {
                "getMore": id,
                "collection": "c",
                "batchSize": 10_i32,
                "lsid": lsid,
                "txnNumber": 1_i64,
                "autocommit": false,
                "$db": "t",
            },
            3,
            0,
        ))
        .await;
    assert_eq!(
        late.body.get_i32("code"),
        Ok(43),
        "the aborted snapshot must not drain: {:?}",
        late.body
    );
}

/// A cursor opened by the wire lane is drained by the parsed lane too:
/// the records are materialized once, whoever reads them.
#[tokio::test]
async fn a_wire_cursor_drains_through_the_parsed_lane() {
    let r = router(docs(250));
    let first = r
        .handle_async(OpMsg::with_body(
            doc! { "find": "c", "filter": doc! {}, "batchSize": 100_i32, "$db": "t" },
            1,
            0,
        ))
        .await;
    let bytes = first.raw_body.expect("composed");
    let decoded: Document = bson::from_slice(&bytes).expect("decode");
    let cursor_id = decoded
        .get_document("cursor")
        .and_then(|c| c.get_i64("id"))
        .expect("cursor id");

    let more = r.handle(OpMsg::with_body(
        doc! { "getMore": cursor_id, "collection": "c", "batchSize": 100_i32, "$db": "t" },
        2,
        0,
    ));
    let parsed = more.body;
    assert_eq!(
        parsed.get("ok"),
        Some(&bson::Bson::Double(1.0)),
        "{parsed:?}"
    );
    assert_eq!(batch(&parsed, "nextBatch").len(), 100);
}
