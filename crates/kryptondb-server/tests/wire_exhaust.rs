//! Raw OP_MSG wire behavior, pinned against mongod 9.0.9 probes:
//!
//! * `moreToCome` requests get no reply.
//! * `exhaustAllowed` (bit 16) on a `getMore` streams batches flagged
//!   `moreToCome`; the `find` that opens the cursor replies normally (probed:
//!   mongod does not flag the first batch).
//! * `checksumPresent` is echoed only when the request carried a CRC-32C, and
//!   an invalid checksum is a protocol error.
//!
//! These use a real TCP socket and hand-built frames, so nothing above the
//! byte stream (driver, codec) can hide a missing flag.

use bson::{doc, Bson, Document};
use kryptondb_protocol::op_msg::{
    crc32c, FLAG_CHECKSUM_PRESENT, FLAG_EXHAUST_ALLOWED, FLAG_MORE_TO_COME,
};
use kryptondb_protocol::OpMsg;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

async fn spawn_server() -> (Arc<kryptondb_core::Engine>, std::net::SocketAddr) {
    let engine = Arc::new(kryptondb_core::Engine::new());
    let server = kryptondb_server::Server::bind(
        engine.clone(),
        Some("127.0.0.1:0".parse().unwrap()),
        None,
        kryptondb_server::ServerOptions::default(),
    )
    .expect("bind");
    let addr = server.tcp_addr().unwrap();
    tokio::spawn(async move { server.serve(std::future::pending()).await });
    (engine, addr)
}

async fn connect(addr: std::net::SocketAddr) -> TcpStream {
    TcpStream::connect(addr).await.expect("connect")
}

async fn send(stream: &mut TcpStream, body: Document, flags: u32, rid: i32) {
    let mut msg = OpMsg::with_body(body, rid, 0);
    msg.flag_bits = flags;
    let raw = kryptondb_protocol::op_msg::encode_to_bytes(&msg);
    stream.write_all(&raw).await.expect("write");
}

/// Read one whole wire frame (header + body, checksum included).
async fn read_raw(stream: &mut TcpStream) -> Vec<u8> {
    let mut header = [0u8; 16];
    stream.read_exact(&mut header).await.expect("header");
    let len = i32::from_le_bytes(header[0..4].try_into().unwrap()) as usize;
    assert!((16..=48_000_000).contains(&len));
    let mut raw = header.to_vec();
    raw.resize(len, 0);
    stream.read_exact(&mut raw[16..]).await.expect("body");
    raw
}

fn decode(raw: &[u8]) -> OpMsg {
    kryptondb_protocol::decode_from_bytes(raw).expect("decode reply")
}

fn cursor_id(body: &Document) -> i64 {
    body.get_document("cursor")
        .ok()
        .and_then(|c| c.get("id"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
}

fn batch(body: &Document) -> Vec<Document> {
    let Some(Bson::Document(c)) = body.get("cursor") else {
        return vec![];
    };
    let Some(Bson::Array(a)) = c.get("firstBatch").or_else(|| c.get("nextBatch")) else {
        return vec![];
    };
    a.iter().filter_map(|v| v.as_document().cloned()).collect()
}

#[tokio::test]
async fn awaitable_hello_streams_at_the_requested_interval_without_blocking_ping() {
    let (_e, addr) = spawn_server().await;
    let mut monitor = connect(addr).await;
    let mut client = connect(addr).await;
    send(&mut monitor, doc! { "hello": 1, "$db": "admin" }, 0, 1).await;
    let hello = decode(&read_raw(&mut monitor).await);
    let topology = hello.body.get_document("topologyVersion").unwrap();
    send(
        &mut monitor,
        doc! {
            "hello": 1, "topologyVersion": topology.clone(),
            "maxAwaitTimeMS": 500, "$db": "admin",
        },
        FLAG_EXHAUST_ALLOWED,
        2,
    )
    .await;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), monitor.peek(&mut [0u8; 1]))
            .await
            .is_err(),
        "a current topology must wait before replying"
    );

    send(&mut client, doc! { "ping": 1, "$db": "admin" }, 0, 3).await;
    let ping = tokio::time::timeout(Duration::from_millis(300), read_raw(&mut client))
        .await
        .expect("the monitor must not block other clients");
    assert_eq!(decode(&ping).response_to, 3);

    let first = tokio::time::timeout(Duration::from_secs(2), read_raw(&mut monitor))
        .await
        .map(|raw| decode(&raw))
        .expect("first heartbeat");
    assert_eq!(first.response_to, 2);
    assert_eq!(first.flag_bits, FLAG_MORE_TO_COME);
    assert_eq!(
        first.body.get_document("topologyVersion").unwrap(),
        topology
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), monitor.peek(&mut [0u8; 1]))
            .await
            .is_err(),
        "a streamed heartbeat must wait again"
    );
    let next = tokio::time::timeout(Duration::from_secs(2), read_raw(&mut monitor))
        .await
        .map(|raw| decode(&raw))
        .expect("subsequent heartbeat");
    // Every frame of an exhaust stream answers the CLIENT's request (id 2)
    // and carries a request id of its own: a client correlates a stream by
    // the pair, so a chained or zeroed pair is uncorrelatable.
    assert_eq!(next.response_to, 2);
    assert_ne!(next.request_id, 0, "an exhaust frame carries its own id");
    assert_ne!(next.request_id, first.request_id);
    assert_eq!(next.flag_bits, FLAG_MORE_TO_COME);
    assert_eq!(
        next.body.get_i64("connectionId"),
        first.body.get_i64("connectionId")
    );
}

#[tokio::test]
async fn awaitable_hello_with_a_different_process_returns_one_immediate_reply() {
    let (_e, addr) = spawn_server().await;
    let mut client = connect(addr).await;
    send(
        &mut client,
        doc! {
            "hello": 1,
            "topologyVersion": { "processId": bson::oid::ObjectId::new(), "counter": 0_i64 },
            "maxAwaitTimeMS": 10_000, "$db": "admin",
        },
        0,
        1,
    )
    .await;
    let reply = tokio::time::timeout(Duration::from_secs(2), read_raw(&mut client))
        .await
        .map(|raw| decode(&raw))
        .expect("a different process ID must return immediately");
    assert_eq!(reply.response_to, 1);
    assert_eq!(reply.flag_bits, 0);
    assert_eq!(reply.body.get_f64("ok").unwrap(), 1.0);
    send(
        &mut client,
        doc! { "hello": 1, "maxAwaitTimeMS": 500, "$db": "admin" },
        0,
        2,
    )
    .await;
    let error = decode(&read_raw(&mut client).await);
    assert_eq!(error.body.get_i32("code").unwrap(), 31368);
    assert_eq!(error.flag_bits, 0);
}

#[tokio::test]
async fn awaitable_hello_returns_when_the_topology_counter_is_stale_and_rejects_future_counters() {
    let (_e, addr) = spawn_server().await;
    let mut client = connect(addr).await;
    send(&mut client, doc! { "hello": 1, "$db": "admin" }, 0, 1).await;
    let hello = decode(&read_raw(&mut client).await);
    let topology = hello.body.get_document("topologyVersion").unwrap();
    let process_id = topology.get_object_id("processId").unwrap();
    let counter = topology.get_i64("counter").unwrap();

    send(
        &mut client,
        doc! {
            "hello": 1,
            "topologyVersion": { "processId": process_id, "counter": counter - 1 },
            "maxAwaitTimeMS": 10_000, "$db": "admin",
        },
        0,
        2,
    )
    .await;
    let stale = tokio::time::timeout(Duration::from_millis(300), read_raw(&mut client))
        .await
        .map(|raw| decode(&raw))
        .expect("a stale counter must return immediately");
    assert_eq!(stale.response_to, 2);
    assert_eq!(stale.body.get_f64("ok").unwrap(), 1.0);

    send(
        &mut client,
        doc! {
            "hello": 1,
            "topologyVersion": { "processId": process_id, "counter": counter + 1 },
            "maxAwaitTimeMS": 500, "$db": "admin",
        },
        0,
        3,
    )
    .await;
    let future = decode(&read_raw(&mut client).await);
    assert_eq!(future.response_to, 3);
    assert_eq!(future.body.get_i32("code").unwrap(), 51764);
}

#[tokio::test]
async fn more_to_come_requests_get_no_reply() {
    let (_e, addr) = spawn_server().await;
    let mut s = connect(addr).await;
    send(&mut s, doc! { "ping": 1, "$db": "admin" }, 0, 1).await;
    let first = decode(&read_raw(&mut s).await);
    assert_eq!(first.response_to, 1);

    // A fire-and-forget ping followed by a normal one: exactly one reply, and
    // it answers the second request.
    send(
        &mut s,
        doc! { "ping": 1, "$db": "admin" },
        FLAG_MORE_TO_COME,
        2,
    )
    .await;
    send(&mut s, doc! { "ping": 1, "$db": "admin" }, 0, 3).await;
    let reply = decode(&read_raw(&mut s).await);
    assert_eq!(reply.response_to, 3);
    assert_eq!(reply.body.get_f64("ok").unwrap_or(0.0), 1.0);
}

#[tokio::test]
async fn checksum_is_echoed_only_when_requested_and_validated() {
    let (_e, addr) = spawn_server().await;

    // No checksum on the request: none on the reply (mongod probe).
    let mut s = connect(addr).await;
    send(&mut s, doc! { "ping": 1, "$db": "admin" }, 0, 1).await;
    let raw = read_raw(&mut s).await;
    let flags = u32::from_le_bytes(raw[16..20].try_into().unwrap());
    assert_eq!(flags & FLAG_CHECKSUM_PRESENT, 0);
    decode(&raw);

    // Checksum requested: reply carries one, and its CRC covers the frame.
    send(
        &mut s,
        doc! { "ping": 1, "$db": "admin" },
        FLAG_CHECKSUM_PRESENT,
        2,
    )
    .await;
    let raw = read_raw(&mut s).await;
    let flags = u32::from_le_bytes(raw[16..20].try_into().unwrap());
    assert_ne!(flags & FLAG_CHECKSUM_PRESENT, 0, "reply checksum missing");
    let n = raw.len();
    let stored = u32::from_le_bytes(raw[n - 4..].try_into().unwrap());
    assert_eq!(stored, crc32c(&raw[..n - 4]), "reply checksum mismatch");
    decode(&raw);

    // A corrupted request checksum closes the connection without a reply.
    let mut bad = connect(addr).await;
    let msg = {
        let mut m = OpMsg::with_body(doc! { "ping": 1, "$db": "admin" }, 3, 0);
        m.flag_bits = FLAG_CHECKSUM_PRESENT;
        kryptondb_protocol::op_msg::encode_to_bytes(&m)
    };
    let mut corrupt = msg.clone();
    let last = corrupt.len() - 1;
    corrupt[last] ^= 0xFF;
    bad.write_all(&corrupt).await.expect("write");
    let mut buf = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(2), bad.read(&mut buf)).await;
    assert!(
        matches!(read, Ok(Ok(0)) | Ok(Err(_))),
        "corrupt checksum should close the socket, got {read:?}"
    );
}

#[tokio::test]
async fn exhaust_get_more_streams_more_to_come_batches() {
    let (engine, addr) = spawn_server().await;
    engine
        .create_collection("w", "cap", Some((1_000_000, None)), None)
        .unwrap();
    engine
        .insert_documents(
            "w",
            "cap",
            vec![doc! { "_id": 1 }, doc! { "_id": 2 }, doc! { "_id": 3 }],
        )
        .unwrap();

    let mut s = connect(addr).await;
    send(&mut s, doc! { "ping": 1, "$db": "admin" }, 0, 10).await;
    decode(&read_raw(&mut s).await);

    send(
        &mut s,
        doc! {
            "find": "cap", "filter": {}, "batchSize": 1,
            "tailable": true, "awaitData": true, "$db": "w",
        },
        FLAG_EXHAUST_ALLOWED,
        11,
    )
    .await;
    let find = decode(&read_raw(&mut s).await);
    let flags = find.flag_bits;
    assert_eq!(
        flags & FLAG_MORE_TO_COME,
        0,
        "mongod does not flag the opening find"
    );
    let id = cursor_id(&find.body);
    assert_ne!(id, 0);
    assert_eq!(batch(&find.body).len(), 1);

    send(
        &mut s,
        doc! {
            "getMore": id, "collection": "cap", "batchSize": 1, "$db": "w",
        },
        FLAG_EXHAUST_ALLOWED,
        12,
    )
    .await;

    let mut seen = 0usize;
    let mut streamed_frames = 0usize;
    let mut last_id: Option<i32> = None;
    loop {
        let raw = tokio::time::timeout(Duration::from_secs(5), read_raw(&mut s))
            .await
            .expect("exhaust reply timed out");
        let msg = decode(&raw);
        // Every frame answers the getMore request (id 12) and names itself,
        // so a client can place each batch of the stream.
        assert_eq!(msg.response_to, 12, "an exhaust frame answers the request");
        assert_ne!(msg.request_id, 0, "an exhaust frame carries its own id");
        assert_ne!(Some(msg.request_id), last_id, "ids must not repeat");
        last_id = Some(msg.request_id);
        let docs = batch(&msg.body);
        seen += docs.len();
        let more = msg.flag_bits & FLAG_MORE_TO_COME != 0;
        if more {
            streamed_frames += 1;
        }
        if docs.is_empty() && !more {
            break;
        }
        assert!(more, "non-final exhaust reply must set moreToCome");
        if seen >= 2 {
            // The next internal getMore drains empty; keep reading until the
            // final unflagged empty batch.
        }
    }
    assert_eq!(
        seen, 2,
        "both remaining docs arrive over the exhaust stream"
    );
    assert!(
        streamed_frames >= 1,
        "at least one exhaust reply must set moreToCome"
    );
}

/// A message over the 48 MB wire cap is a protocol error: mongod stops
/// reading and closes the connection mid-send (probed 9.0.9, the client's
/// write fails or reads EOF) while the server itself stays healthy.
#[tokio::test]
async fn message_over_the_wire_cap_closes_the_connection() {
    let (_engine, addr) = spawn_server().await;
    let mut stream = connect(addr).await;

    // 49 MB declared in the header, the body following behind it.
    let body_len = 49_000_000 - 16;
    let mut frame = Vec::with_capacity(49_000_000);
    frame.extend_from_slice(&49_000_000i32.to_le_bytes());
    frame.extend_from_slice(&1i32.to_le_bytes());
    frame.extend_from_slice(&0i32.to_le_bytes());
    frame.extend_from_slice(&2013i32.to_le_bytes());
    frame.extend_from_slice(&0u32.to_le_bytes());
    frame.push(0u8);
    frame.resize(frame.len() + body_len - 5, b'x');
    frame[20] = 0x10; // int32 element type, so the header at least parses

    // The server either rejects the write (EPIPE) or closes on read; either
    // way the connection is gone after the oversized frame.
    let write = stream.write_all(&frame).await;
    match write {
        Ok(()) => {
            let mut reply = [0u8; 16];
            let read = stream.read_exact(&mut reply).await;
            assert!(read.is_err(), "connection must not survive: {read:?}");
        }
        Err(e) => assert!(
            e.kind() == std::io::ErrorKind::BrokenPipe
                || e.kind() == std::io::ErrorKind::ConnectionReset,
            "{e}"
        ),
    }
    drop(stream);

    // The server itself is fine: a fresh connection pings normally.
    let mut fresh = connect(addr).await;
    send(&mut fresh, doc! { "ping": 1, "$db": "admin" }, 0, 7).await;
    let reply = decode(&read_raw(&mut fresh).await);
    assert_eq!(reply.body.get_f64("ok"), Ok(1.0), "{:?}", reply.body);
}

/// A structurally broken body is answered with mongod's InvalidBSON shape
/// and the connection stays alive (probed 9.0.9), never a silent drop.
#[tokio::test]
async fn malformed_body_gets_invalid_bson_and_keeps_the_connection() {
    let (_engine, addr) = spawn_server().await;
    let mut stream = connect(addr).await;

    // A sub-document whose declared length (20) runs past its actual
    // bytes (13), the kind of structural break mongod answers with
    // InvalidBSON.
    let mut subdoc = Vec::new();
    subdoc.extend_from_slice(&20i32.to_le_bytes()); // declared: 20 bytes
    subdoc.push(0x10);
    subdoc.extend_from_slice(b"v\0");
    subdoc.extend_from_slice(&9_999i32.to_le_bytes());
    subdoc.push(0); // actual: 13 bytes, so parsing must fail

    let mut elem = Vec::new();
    elem.push(0x03); // document element
    elem.extend_from_slice(b"v\0");
    elem.extend_from_slice(&subdoc);
    // outer body document: length + element + terminator
    let body_len = (4 + elem.len() + 1) as i32;
    let mut body = Vec::new();
    body.extend_from_slice(&body_len.to_le_bytes());
    body.extend_from_slice(&elem);
    body.push(0);

    let total = (16 + 4 + 1 + body.len()) as i32;
    let mut frame = Vec::new();
    frame.extend_from_slice(&total.to_le_bytes());
    frame.extend_from_slice(&1i32.to_le_bytes());
    frame.extend_from_slice(&0i32.to_le_bytes());
    frame.extend_from_slice(&2013i32.to_le_bytes());
    frame.extend_from_slice(&0u32.to_le_bytes());
    frame.push(0u8); // section kind 0
    frame.extend_from_slice(&body);

    stream.write_all(&frame).await.expect("send broken frame");
    let reply = decode(&read_raw(&mut stream).await);
    assert_eq!(reply.body.get_f64("ok"), Ok(0.0), "{:?}", reply.body);
    assert_eq!(reply.body.get_i32("code"), Ok(22), "{:?}", reply.body);
    assert_eq!(
        reply.body.get_str("codeName"),
        Ok("InvalidBSON"),
        "{:?}",
        reply.body
    );

    // Same connection still works.
    send(&mut stream, doc! { "ping": 1, "$db": "admin" }, 0, 9).await;
    let reply = decode(&read_raw(&mut stream).await);
    assert_eq!(reply.body.get_f64("ok"), Ok(1.0), "{:?}", reply.body);
}
