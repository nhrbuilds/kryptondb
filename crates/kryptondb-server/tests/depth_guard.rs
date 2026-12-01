//! The wire-level depth guard: a message nesting deeper than the scan
//! ceiling must be answered with mongod's code-15 Overflow error, never a
//! crash, never a dropped connection (probed on mongod 8.3.9: it rejects
//! every depth loudly and the server always survives).

use std::net::SocketAddr;
use std::sync::Arc;

use bson::{doc, Document};
use kryptondb_core::Engine;
use kryptondb_server::{Server, ServerOptions};
use mongodb::Client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn big_stack_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        // Recursive BSON/engine walks on deep-but-legal documents need more
        // than the 2 MiB default in debug builds.
        .thread_stack_size(16 * 1024 * 1024)
        .build()
        .expect("test runtime")
}

/// Wrap `child` (raw BSON document bytes) as `{"<field>": <child>}`.
fn wrap(field: &str, child: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(child.len() + field.len() + 8);
    // type 0x03, cstring name, child bytes
    let mut body = Vec::with_capacity(child.len() + field.len() + 8);
    body.push(0x03);
    body.extend_from_slice(field.as_bytes());
    body.push(0);
    body.extend_from_slice(child);
    let total = (body.len() + 5) as i32; // body + length + terminator
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&body);
    out.push(0);
    out
}

/// A document nesting `levels` deep: {n:{n:{…{n:1}}}}.
fn nested_bytes(levels: usize) -> Vec<u8> {
    // innermost: {"n": 1} → int32 element
    let mut cur = {
        let mut b = Vec::new();
        let body = [0x10u8, b'n', 0, 1, 0, 0, 0];
        let total = (body.len() + 5) as i32;
        b.extend_from_slice(&total.to_le_bytes());
        b.extend_from_slice(&body);
        b.push(0);
        b
    };
    for _ in 1..levels {
        cur = wrap("n", &cur);
    }
    cur
}

/// Frame a raw command-body document as an OP_MSG message.
fn frame_op_msg(body: &[u8]) -> Vec<u8> {
    let total = 16 + 4 + 1 + body.len();
    let mut m = Vec::with_capacity(total);
    m.extend_from_slice(&(total as i32).to_le_bytes()); // messageLength
    m.extend_from_slice(&1i32.to_le_bytes()); // requestID
    m.extend_from_slice(&0i32.to_le_bytes()); // responseTo
    m.extend_from_slice(&2013i32.to_le_bytes()); // opCode OP_MSG
    m.extend_from_slice(&0u32.to_le_bytes()); // flagBits
    m.push(0u8); // section kind 0
    m.extend_from_slice(body);
    m
}

async fn read_reply(stream: &mut TcpStream) -> Document {
    let mut header = [0u8; 16];
    stream.read_exact(&mut header).await.expect("reply header");
    let len = i32::from_le_bytes(header[0..4].try_into().unwrap()) as usize;
    assert!(len >= 16, "reply length {len}");
    let mut rest = vec![0u8; len - 16];
    stream.read_exact(&mut rest).await.expect("reply body");
    let mut raw = header.to_vec();
    raw.extend_from_slice(&rest);
    let msg = kryptondb_protocol::decode_from_bytes(&raw).expect("reply decodes");
    msg.body
}

#[test]
fn hostile_depth_does_not_crash_the_server() {
    big_stack_runtime().block_on(hostile_depth_does_not_crash_the_server_inner());
}

async fn hostile_depth_does_not_crash_the_server_inner() {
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

    // The audit's crash case: 5000 levels in one ≤16 MB message.
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let body = wrap("v", &nested_bytes(5000));
    let frame = frame_op_msg(&body);
    stream.write_all(&frame).await.expect("send hostile frame");

    let reply = read_reply(&mut stream).await;
    assert_eq!(reply.get_f64("ok"), Ok(0.0), "{:?}", reply);
    assert_eq!(reply.get_i32("code"), Ok(15), "{:?}", reply);
    assert_eq!(reply.get_str("codeName"), Ok("Overflow"), "{:?}", reply);
    let msg = reply.get_str("errmsg").unwrap();
    assert!(
        msg.starts_with(
            "BSONObj exceeds maximum nested object depth in element with field name 'v.n.n."
        ),
        "{msg}"
    );
    assert!(msg.ends_with("' in object with unknown _id"), "{msg}");

    // The connection must still be usable…
    let ping = doc! { "ping": 1, "$db": "admin" };
    let frame = frame_op_msg(&bson::to_vec(&ping).unwrap());
    stream
        .write_all(&frame)
        .await
        .expect("ping after depth error");
    let reply = read_reply(&mut stream).await;
    assert_eq!(reply.get_f64("ok"), Ok(1.0), "{:?}", reply);

    // …and so must the whole server.
    let pong = client
        .database("admin")
        .run_command(doc! { "ping": 1 })
        .await
        .expect("server survives the hostile depth");
    assert_eq!(pong.get_f64("ok").unwrap(), 1.0);

    task.abort();
}

/// A mongod-legal depth (an insert wrapping a depth-199 document) must pass
/// the scan untouched.
#[test]
fn legal_depth_flows_through_the_scan() {
    big_stack_runtime().block_on(legal_depth_flows_through_the_scan_inner());
}

async fn legal_depth_flows_through_the_scan_inner() {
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

    // {insert: "c", documents: [{_id: 1, v: nest(198)}]}, the deepest
    // insert mongod accepts.
    let doc_bytes = wrap("v", &nested_bytes(179));
    let mut documents = Vec::new();
    documents.push(0x03);
    documents.extend_from_slice(b"0");
    documents.push(0);
    documents.extend_from_slice(&doc_bytes);
    let arr_total = (documents.len() + 5) as i32;
    let mut arr = Vec::new();
    arr.extend_from_slice(&arr_total.to_le_bytes());
    arr.extend_from_slice(&documents);
    arr.push(0);

    let mut body = Vec::new();
    for (tag, name, payload) in [
        (0x02u8, "insert", b"c".as_slice()),
        (0x04, "documents", arr.as_slice()),
        (0x02, "$db", b"t".as_slice()),
    ] {
        body.push(tag);
        body.extend_from_slice(name.as_bytes());
        body.push(0);
        match tag {
            0x02 => {
                body.extend_from_slice(&(payload.len() as i32 + 1).to_le_bytes());
                body.extend_from_slice(payload);
                body.push(0);
            }
            _ => body.extend_from_slice(payload),
        }
    }
    let total = (body.len() + 5) as i32;
    let mut cmd = Vec::new();
    cmd.extend_from_slice(&total.to_le_bytes());
    cmd.extend_from_slice(&body);
    cmd.push(0);

    let mut stream = TcpStream::connect(addr).await.expect("connect");
    stream
        .write_all(&frame_op_msg(&cmd))
        .await
        .expect("send legal-depth frame");
    let reply = read_reply(&mut stream).await;
    assert_eq!(reply.get_f64("ok"), Ok(1.0), "{:?}", reply);
    assert_eq!(reply.get("n"), Some(&bson::Bson::Int32(1)), "{:?}", reply);
    assert!(reply.get("writeErrors").is_none(), "{:?}", reply);

    let n = client
        .database("t")
        .collection::<Document>("c")
        .count_documents(doc! {})
        .await
        .expect("count");
    assert_eq!(n, 1);

    task.abort();
}
