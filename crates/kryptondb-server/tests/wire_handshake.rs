//! Raw wire handshake test: build OP_MSG bytes, decode → router.

use std::sync::Arc;

use bson::doc;
use kryptondb_core::Engine;
use kryptondb_protocol::{MsgCodec, OpMsg};
use tokio_util::codec::Decoder;

#[tokio::test]
async fn wire_handshake_hello_and_buildinfo() {
    // Build raw OP_MSG for "hello"
    let body = doc! { "hello": 1, "$db": "admin" };
    let msg = OpMsg::with_body(body.clone(), 42, 0);
    let bytes = kryptondb_protocol::op_msg::encode_to_bytes(&msg);

    // Decode via codec
    let mut codec = MsgCodec;
    let mut buf = bytes::BytesMut::from(&bytes[..]);
    let decoded = codec.decode(&mut buf).expect("decode").expect("one msg");
    assert_eq!(decoded.request_id, 42);
    assert_eq!(decoded.body.get("hello").map(|v| v.as_i32()), Some(Some(1)));

    // Router produces ok:1 and correct wire versions
    let router = kryptondb_server::Router::new(Arc::new(Engine::new()));
    let resp = router.handle(decoded);
    assert_eq!(resp.response_to, 42);
    assert_eq!(resp.body.get_f64("ok").unwrap(), 1.0);
    // mongod 8.3.9 advertises 28 (probed live).
    assert_eq!(resp.body.get_i32("maxWireVersion").unwrap(), 28);
    assert_eq!(resp.body.get_i32("minWireVersion").unwrap(), 0);
    // mongod echoes helloOk only when the request carried it (probed).
    assert!(resp.body.get_bool("helloOk").is_err());

    // A request carrying helloOk gets it echoed.
    let with_ok = doc! { "hello": 1, "helloOk": true, "$db": "admin" };
    let resp_ok = router.handle(OpMsg::with_body(with_ok, 43, 0));
    assert!(resp_ok.body.get_bool("helloOk").unwrap());

    // buildInfo
    let bi = doc! { "buildInfo": 1, "$db": "admin" };
    let msg2 = OpMsg::with_body(bi, 7, 0);
    let bytes2 = kryptondb_protocol::op_msg::encode_to_bytes(&msg2);
    let mut buf2 = bytes::BytesMut::from(&bytes2[..]);
    let decoded2 = codec.decode(&mut buf2).expect("decode").expect("one msg");
    let resp2 = router.handle(decoded2);
    assert_eq!(resp2.body.get_str("version").unwrap(), "8.3.9");
    assert_eq!(resp2.body.get_f64("ok").unwrap(), 1.0);
}
