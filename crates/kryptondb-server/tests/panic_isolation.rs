//! A panic in one request must not take down the server or any other agent's data.
//!
//! kryptondb hosts many agents in one process. If a single malformed request can
//! abort the process, every other agent's database dies with it. The server
//! must isolate a panic to the connection that caused it and keep serving.

use std::net::SocketAddr;
use std::sync::Arc;

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::OpMsg;
use kryptondb_server::Router;
use kryptondb_server::Server;
use kryptondb_server::ServerOptions;
use mongodb::Client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn op(body: Document) -> OpMsg {
    OpMsg::with_body(body, 1, 0)
}

/// Malformed and hostile command bodies. None of these may panic the server,
/// and none may leave the server unable to answer the next request.
fn hostile_bodies() -> Vec<Document> {
    vec![
        // Wrongly typed operands for operators that expect specific shapes.
        doc! { "aggregate": "c", "pipeline": [{ "$group": { "_id": null, "n": { "$sum": { "$bad": 1 } } } }], "$db": "t" },
        doc! { "aggregate": "c", "pipeline": [{ "$unwind": { "$bad": true } }], "$db": "t" },
        doc! { "aggregate": "c", "pipeline": [{ "$unwind": 42 }], "$db": "t" },
        doc! { "aggregate": "c", "pipeline": [{ "$project": { "a": { "$sum": 1 } } }], "$db": "t" },
        doc! { "aggregate": "c", "pipeline": [{ "$project": { "r": { "$literal": { "$binary": { "base64": "AQI=", "subType": "0" } } } } }], "$db": "t" },
        doc! { "aggregate": "c", "pipeline": [{ "$replaceRoot": { "newRoot": 42 } }], "$db": "t" },
        doc! { "aggregate": "c", "pipeline": [{ "$sort": "notadocument" }], "$db": "t" },
        doc! { "aggregate": "c", "pipeline": "notanarray", "$db": "t" },
        // Filters with malformed operator documents.
        doc! { "find": "c", "filter": { "$expr": { "$bad": true } }, "$db": "t" },
        doc! { "find": "c", "filter": { "a": { "$in": "notanarray" } }, "$db": "t" },
        doc! { "find": "c", "filter": { "a": { "$elemMatch": 42 } }, "$db": "t" },
        doc! { "find": "c", "filter": { "a": { "$not": "notadocument" } }, "$db": "t" },
        doc! { "find": "c", "filter": { "a": { "$type": "notacode" } }, "$db": "t" },
        // Writes with malformed payloads.
        doc! { "insert": "c", "documents": [{ "not": "a document" }], "$db": "t" },
        doc! { "insert": "c", "documents": "notanarray", "$db": "t" },
        doc! { "update": "c", "updates": [{ "q": { "$bad": 1 }, "u": { "$set": { "v": 1 } } }], "$db": "t" },
        doc! { "update": "c", "updates": "notanarray", "$db": "t" },
        doc! { "update": "c", "updates": [{ "q": {}, "u": { "$unknownOp": 1 } }], "$db": "t" },
        doc! { "delete": "c", "deletes": [{ "q": { "$bad": 1 }, "limit": 0 }], "$db": "t" },
        doc! { "delete": "c", "deletes": "notanarray", "$db": "t" },
        doc! { "findAndModify": "c", "query": { "$bad": 1 }, "update": { "$set": { "v": 1 } }, "$db": "t" },
        doc! { "findAndModify": "c", "query": {}, "update": { "$set": { "v": 1 } }, "sort": "notadocument", "$db": "t" },
        // Admin and index commands with malformed shapes.
        doc! { "createIndexes": "c", "indexes": "notanarray", "$db": "t" },
        doc! { "createIndexes": "c", "indexes": [{ "key": "notadocument" }], "$db": "t" },
        doc! { "create": "c", "capped": true, "$db": "t" },
        doc! { "forkDatabase": 42, "as": "x", "$db": "t" },
        doc! { "forkDatabase": "t", "$db": "t" },
        doc! { "getMore": "notanumber", "$db": "t" },
        doc! { "killCursors": "notanarray", "$db": "t" },
        doc! { "distinct": "c", "key": 42, "$db": "t" },
        doc! { "count": "c", "query": { "$bad": 1 }, "$db": "t" },
        doc! { "explain": { "find": "c", "filter": { "$bad": 1 } }, "$db": "t" },
        // An empty accumulator object, and a $slice whose end is a client
        // i64::MAX: both used to panic inside the command.
        doc! { "aggregate": "c", "pipeline": [{ "$bucket": { "groupBy": "$v", "boundaries": [0_i32, 10_i32], "output": { "n": {} } } }], "$db": "t" },
        doc! { "aggregate": "c", "pipeline": [{ "$project": { "s": { "$slice": ["$a", 0_i32, { "$literal": 9_223_372_036_854_775_807_i64 }] } } }], "$db": "t" },
        doc! { "aggregate": "c", "pipeline": [{ "$project": { "s": { "$slice": ["$a", { "$literal": -9_223_372_036_854_775_808_i64 }, { "$literal": 9_223_372_036_854_775_807_i64 }] } } }], "$db": "t" },
    ]
}

/// A router-level flood of hostile bodies: every reply must be well-formed
/// (ok:0 with an error, never a hang) and the router must stay usable.
#[test]
fn hostile_commands_never_panic_the_router() {
    let e = Arc::new(Engine::new());
    e.insert_documents("t", "c", vec![doc! { "_id": 1, "v": 1 }])
        .unwrap();
    let router = Router::new(e);

    for body in hostile_bodies() {
        let resp = router.handle(op(body.clone()));
        assert!(
            resp.body.contains_key("ok"),
            "every reply must carry ok, got {:?} for {:?}",
            resp.body,
            body
        );
        if resp.body.get_f64("ok") == Ok(0.0) {
            assert!(
                resp.body.contains_key("errmsg"),
                "a failed reply must explain why, got {:?} for {:?}",
                resp.body,
                body
            );
        }
    }

    // The router must still be fully functional.
    let resp = router.handle(op(doc! { "find": "c", "$db": "t" }));
    assert_eq!(resp.body.get("ok"), Some(&Bson::Double(1.0)));
}

/// Over the wire: hostile commands must not kill the server, and the data
/// written before them must survive.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hostile_requests_do_not_kill_the_server() {
    let engine = Arc::new(Engine::new());
    let server = Server::bind(
        engine.clone(),
        Some("127.0.0.1:0".parse().unwrap()),
        None,
        ServerOptions::default(),
    )
    .expect("bind");
    let addr = server.tcp_addr().expect("bound address");
    let task = tokio::spawn(async move {
        server.serve(std::future::pending::<()>()).await;
    });
    let client = Client::with_uri_str(format!("mongodb://{}/", addr))
        .await
        .expect("client");

    engine
        .insert_documents("t", "c", vec![doc! { "_id": 1, "v": 1 }])
        .unwrap();

    for body in hostile_bodies() {
        // An error reply is fine; a dead server is not.
        let _ = client.database("t").run_command(body).await;
    }

    let pong = client
        .database("admin")
        .run_command(doc! { "ping": 1 })
        .await
        .expect("server must survive hostile requests");
    assert_eq!(pong.get_f64("ok").unwrap(), 1.0);

    let found = client
        .database("t")
        .collection::<Document>("c")
        .find_one(doc! { "_id": 1 })
        .await
        .expect("query must succeed after hostile requests")
        .expect("document must survive");
    assert_eq!(found.get_i32("v").unwrap(), 1);

    task.abort();
}

/// An oversized frame must produce a protocol error, and the server must
/// survive it and keep serving other clients.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_frame_does_not_kill_the_server() {
    let engine = Arc::new(Engine::new());
    let server = Server::bind(
        engine.clone(),
        Some("127.0.0.1:0".parse().unwrap()),
        None,
        ServerOptions::default(),
    )
    .expect("bind");
    let addr: SocketAddr = server.tcp_addr().expect("bound address");
    let task = tokio::spawn(async move {
        server.serve(std::future::pending::<()>()).await;
    });
    let client = Client::with_uri_str(format!("mongodb://{}/", addr))
        .await
        .expect("client");

    engine
        .insert_documents("t", "c", vec![doc! { "_id": 1 }])
        .unwrap();

    // Announce a frame larger than the 16 MB cap.
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let too_big: i32 = 64_000_000;
    let mut header = Vec::new();
    header.extend_from_slice(&too_big.to_le_bytes());
    header.extend_from_slice(&1i32.to_le_bytes());
    header.extend_from_slice(&0i32.to_le_bytes());
    header.extend_from_slice(&2013i32.to_le_bytes());
    let _ = stream.write_all(&header).await;

    // The server must either answer with a protocol error or close cleanly.
    let mut buf = [0u8; 256];
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), stream.read(&mut buf)).await;

    // The server must still be serving.
    let pong = client
        .database("admin")
        .run_command(doc! { "ping": 1 })
        .await
        .expect("server must survive an oversized frame");
    assert_eq!(pong.get_f64("ok").unwrap(), 1.0);

    task.abort();
}
