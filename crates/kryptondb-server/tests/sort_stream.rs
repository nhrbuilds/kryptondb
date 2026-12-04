//! The streaming sorted find must page exactly what the parsed lane orders.
//!
//! A sorted find whose sort no index serves now feeds the wire's cursor
//! the ordered record handles themselves: the first batch is composed
//! from the records' bytes and every getMore drains more handles, so a
//! no-limit sort never materializes the whole result set before paging.
//! These tests hold the stream to the parsed lane's output, the same
//! queries answered in one batch, document for document, across page
//! boundaries, on the probed edge corpus, with skip and limit riding the
//! handles; and they pin the guards that keep the parsed lane owning the
//! queries the handles cannot serve (a query-level collation, a `$meta`
//! sort).

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use std::sync::Arc;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

fn router_with(docs: Vec<Document>) -> Router {
    let e = Arc::new(Engine::new());
    let router = Router::new(e);
    let resp = router.handle(op(
        doc! { "insert": "t", "documents": docs, "$db": "sorts" },
    ));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "insert failed");
    router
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

/// Drain a sorted find through the wire lane: every page composed from the
/// records' bytes, every later page through getMore. Returns the documents
/// in arrival order, the page sizes, and whether the last cursor id was 0.
async fn drain(
    router: &Router,
    cmd: Document,
    batch_size: i32,
) -> (Vec<Document>, Vec<usize>, bool) {
    let mut body = doc! { "find": "t", "batchSize": batch_size };
    for (k, v) in cmd {
        body.insert(k, v);
    }
    body.insert("$db", "sorts");
    let first = router.handle_async(op(body)).await;
    let bytes = first
        .raw_body
        .expect("the wire lane composed the sorted reply");
    let decoded: Document = bson::from_slice(&bytes).expect("the composed bytes decode");
    let mut cursor = decoded.get_document("cursor").expect("cursor").clone();
    let mut docs = batch(&decoded, "firstBatch");
    let mut pages = vec![docs.len()];
    let mut id = cursor.get_i64("id").expect("cursor id");
    while id != 0 {
        let more = router
            .handle_async(op(doc! {
                "getMore": id,
                "collection": "t",
                "batchSize": batch_size,
                "$db": "sorts",
            }))
            .await;
        let bytes = more.raw_body.expect("the wire lane composed the page");
        let decoded: Document = bson::from_slice(&bytes).expect("decode");
        cursor = decoded.get_document("cursor").expect("cursor").clone();
        let next = batch(&decoded, "nextBatch");
        pages.push(next.len());
        docs.extend(next);
        id = cursor.get_i64("id").expect("cursor id");
    }
    (docs, pages, true)
}

/// The same find answered in one batch, the parsed lane's reference.
fn parsed(router: &Router, cmd: Document) -> Vec<Document> {
    let mut body = doc! { "find": "t", "batchSize": 100_000_i32 };
    for (k, v) in cmd {
        body.insert(k, v);
    }
    body.insert("$db", "sorts");
    let resp = router.handle(op(body));
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0, "find failed");
    batch(&resp.body, "firstBatch")
}

/// A corpus big enough to span several pages, with heavy key duplication,
/// the ties ride the pages and must keep the insertion order across every
/// boundary.
fn tied_corpus(n: i32) -> Vec<Document> {
    (0..n)
        .map(|i| {
            doc! { "_id": i, "g": i % 9, "s": format!("u{:04}", (i * 7919) % 257) }
        })
        .collect()
}

/// Every value shape the probed sort rules distinguish.
fn edge_corpus() -> Vec<Document> {
    vec![
        doc! { "_id": 1, "a": Bson::MinKey },
        doc! { "_id": 2, "a": Bson::Array(vec![]) },
        doc! { "_id": 3, "a": Bson::Undefined },
        doc! { "_id": 4 },
        doc! { "_id": 5, "a": Bson::Null },
        doc! { "_id": 6, "a": -1 },
        doc! { "_id": 7, "a": 1_i64 },
        doc! { "_id": 8, "a": 1.5 },
        doc! { "_id": 9, "a": "x" },
        doc! { "_id": 10, "a": "xs" },
        doc! { "_id": 11, "a": Bson::Document(doc! { "b": 1 }) },
        doc! { "_id": 12, "a": Bson::Array(vec![Bson::Array(vec![])]) },
        doc! { "_id": 13, "a": Bson::Array(vec![Bson::Int32(3), Bson::Int32(1)]) },
        doc! { "_id": 14, "a": true },
        doc! { "_id": 15, "a": Bson::MaxKey },
    ]
}

#[tokio::test]
async fn the_sorted_stream_pages_the_parsed_order() {
    let router = router_with(tied_corpus(600));
    for sort in [
        doc! { "s": 1_i32 },
        doc! { "s": -1_i32 },
        doc! { "g": 1_i32, "_id": -1_i32 },
        doc! { "_id": 1_i32, "g": -1_i32 },
    ] {
        let (streamed, pages, _) = drain(&router, doc! { "sort": sort.clone() }, 40).await;
        let reference = parsed(&router, doc! { "sort": sort });
        assert_eq!(
            streamed.len(),
            600,
            "every document arrives across the pages"
        );
        assert_eq!(
            streamed, reference,
            "the streamed pages must hold the parsed lane's order"
        );
        // Every page is the batch size except a short final remainder,
        // and an exact multiple ends on a full page.
        let remainder = 600 % 40;
        let last = pages.last().copied().unwrap();
        assert_eq!(last, if remainder == 0 { 40 } else { remainder });
        for page in &pages[..pages.len() - 1] {
            assert_eq!(*page, 40, "full pages ride the asked batch size");
        }
    }
}

/// The probed edge rules hold through the stream: MinKey first, then the
/// undefined group (the field's own empty array and the explicit `undefined`
/// TIE), then the null group (the explicit `null` and the MISSING field
/// TIE), arrays riding their extreme, MaxKey last, ascending and descending,
/// over pages of two.
///
/// The order is mongod 8.3.9's, probed with a raw OP_MSG client on
/// 2026-12-04 (`scripts/perf-campaign/probe_sort_edge_order.py`).
#[tokio::test]
async fn the_edge_corpus_streams_in_the_parsed_order() {
    let router = router_with(edge_corpus());
    for (sort, expected) in [
        (
            doc! { "a": 1_i32 },
            vec![1_i32, 2, 3, 4, 5, 6, 7, 13, 8, 9, 10, 11, 12, 14, 15],
        ),
        (
            doc! { "a": -1_i32 },
            vec![15_i32, 14, 12, 11, 10, 9, 13, 8, 7, 6, 4, 5, 2, 3, 1],
        ),
    ] {
        let (streamed, pages, _) = drain(&router, doc! { "sort": sort.clone() }, 2).await;
        let got: Vec<i32> = streamed
            .iter()
            .filter_map(|d| d.get_i32("_id").ok())
            .collect();
        assert_eq!(got, expected, "the stream must hold the probed order");
        // Fifteen documents over pages of two: seven full pages and the
        // one-document remainder.
        assert_eq!(pages, vec![2, 2, 2, 2, 2, 2, 2, 1]);
        let reference: Vec<i32> = parsed(&router, doc! { "sort": sort })
            .iter()
            .filter_map(|d| d.get_i32("_id").ok())
            .collect();
        assert_eq!(got, reference);
    }
}

/// Skip and limit ride the handles: a small limit keeps the top-k of the
/// stream, a skip steps past the head, and both answer what the parsed
/// lane answers.
#[tokio::test]
async fn skip_and_limit_ride_the_stream() {
    let router = router_with(tied_corpus(300));
    for cmd in [
        doc! { "sort": { "s": 1_i32 }, "limit": 5_i32 },
        doc! { "sort": { "s": 1_i32 }, "skip": 7_i32, "limit": 250_i32 },
        doc! { "sort": { "g": -1_i32 }, "skip": 12_i32, "limit": 9_i32 },
    ] {
        let (streamed, _, _) = drain(&router, cmd.clone(), 4).await;
        let reference = parsed(&router, cmd);
        assert_eq!(streamed, reference, "the paged sort must match the parsed");
    }
}

/// A query-level collation keeps the parsed lane owning the reply: the
/// wire answers with a built body, and it holds the parsed order.
#[tokio::test]
async fn a_collated_sorted_find_stays_parsed() {
    let router = router_with(edge_corpus());
    let cmd = doc! {
        "sort": { "a": 1_i32 },
        "collation": { "locale": "simple" },
        "batchSize": 100_000_i32,
    };
    let mut body = doc! { "find": "t" };
    for (k, v) in cmd {
        body.insert(k, v);
    }
    body.insert("$db", "sorts");
    let reply = router.handle_async(op(body)).await;
    assert!(
        reply.raw_body.is_none(),
        "a collated sort stays on the parsed lane"
    );
    let got: Vec<i32> = batch(&reply.body, "firstBatch")
        .iter()
        .filter_map(|d| d.get_i32("_id").ok())
        .collect();
    assert_eq!(
        got,
        vec![1_i32, 2, 3, 4, 5, 6, 7, 13, 8, 9, 10, 11, 12, 14, 15]
    );
}

/// A `$meta` sort term keeps the parsed lane owning the reply too, the
/// two lanes must answer identically whatever that answer is.
#[tokio::test]
async fn a_meta_sorted_find_stays_parsed() {
    let router = router_with(tied_corpus(30));
    let mut body = doc! {
        "find": "t",
        "sort": { "score": { "$meta": "textScore" } },
        "batchSize": 5_i32,
    };
    body.insert("$db", "sorts");
    let wire = router.handle_async(op(body.clone())).await;
    let direct = router.handle(op(body));
    assert_eq!(
        wire.raw_body.is_none(),
        direct.raw_body.is_none(),
        "both lanes must take the same path"
    );
    assert_eq!(wire.body.get_f64("ok"), direct.body.get_f64("ok"));
}

/// A killed sorted cursor stops: the next getMore finds nothing.
#[tokio::test]
async fn a_killed_sorted_cursor_stops() {
    let router = router_with(tied_corpus(100));
    let first = router
        .handle_async(op(doc! {
            "find": "t",
            "sort": { "s": 1_i32 },
            "batchSize": 10_i32,
            "$db": "sorts",
        }))
        .await;
    let bytes = first.raw_body.expect("composed");
    let decoded: Document = bson::from_slice(&bytes).expect("decode");
    let id = decoded
        .get_document("cursor")
        .and_then(|c| c.get_i64("id"))
        .expect("cursor id");
    assert_ne!(id, 0, "a paged sorted find mints a cursor");

    let kill = router.handle(op(doc! {
        "killCursors": "t",
        "cursors": [id],
        "$db": "sorts",
    }));
    assert_eq!(kill.body.get_f64("ok").unwrap(), 1.0, "{:?}", kill.body);

    let more = router.handle(op(doc! {
        "getMore": id,
        "collection": "t",
        "batchSize": 10_i32,
        "$db": "sorts",
    }));
    assert_eq!(more.body.get_i32("code"), Ok(43), "{:?}", more.body);
}

/// A filter rides the sorted stream: only the matches drain, in order.
#[tokio::test]
async fn a_filtered_sorted_stream_pages_the_parsed_order() {
    let router = router_with(tied_corpus(400));
    let (streamed, _, _) = drain(
        &router,
        doc! { "filter": { "g": { "$lt": 5 } }, "sort": { "g": 1_i32, "_id": 1_i32 } },
        30,
    )
    .await;
    let reference = parsed(
        &router,
        doc! { "filter": { "g": { "$lt": 5 } }, "sort": { "g": 1_i32, "_id": 1_i32 } },
    );
    assert_eq!(streamed, reference);
    let matches = tied_corpus(400)
        .iter()
        .filter(|d| d.get_i32("g").unwrap() < 5)
        .count();
    assert_eq!(streamed.len(), matches, "only the matches drain");
}
