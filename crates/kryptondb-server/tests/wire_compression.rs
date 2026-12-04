//! Wire compression: OP_COMPRESSED frames through the codec and through a
//! live TCP connection, negotiation via `hello`, compressed replies, and
//! every implemented compressor round-tripping.

use bson::{doc, Bson, Document};
use kryptondb_core::Engine;
use kryptondb_protocol::compression::{decode_op_compressed, encode_op_compressed, Compressor};
use kryptondb_protocol::{MsgCodec, OpMsg};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::codec::Decoder;

fn sample_msg() -> OpMsg {
    // A body big enough that every compressor actually shrinks it.
    let filler = "the quick brown fox jumps over the lazy dog. ".repeat(64);
    OpMsg::with_body(
        doc! { "find": "c", "filter": {}, "filler": filler, "$db": "t" },
        42,
        0,
    )
}

/// Every implemented compressor round-trips through the OP_COMPRESSED codec.
#[test]
fn op_compressed_round_trips_all_compressors() {
    for compressor in [Compressor::Snappy, Compressor::Zlib, Compressor::Zstd] {
        let msg = sample_msg();
        let frame = encode_op_compressed(&msg, compressor).expect("encode");
        // The outer opcode is OP_COMPRESSED.
        let op_code = i32::from_le_bytes(frame[12..16].try_into().unwrap());
        assert_eq!(op_code, 2012, "{compressor:?}");
        // And the frame is smaller than the uncompressed OP_MSG.
        let plain = kryptondb_protocol::encode_to_bytes(&msg);
        assert!(
            frame.len() < plain.len(),
            "{compressor:?}: compressed {} vs plain {}",
            frame.len(),
            plain.len()
        );
        let decoded = decode_op_compressed(&frame).expect("decode");
        assert_eq!(decoded.request_id, 42);
        assert_eq!(decoded.body, msg.body);
    }
}

/// A no-op compressor carries the frame verbatim.
#[test]
fn noop_carries_the_frame() {
    let msg = sample_msg();
    let frame = encode_op_compressed(&msg, Compressor::NoOp).expect("encode");
    let decoded = decode_op_compressed(&frame).expect("decode");
    assert_eq!(decoded.body, msg.body);
}

/// Unknown compressor ids and non-OP_MSG payloads are loud errors.
#[test]
fn malformed_op_compressed_fails_loudly() {
    let msg = sample_msg();
    let mut frame = encode_op_compressed(&msg, Compressor::Zlib).expect("encode");
    frame[24] = 99; // unknown compressorId
    assert!(decode_op_compressed(&frame).is_err());

    let mut frame = encode_op_compressed(&msg, Compressor::Zlib).expect("encode");
    // Claim the payload carries a legacy opcode.
    frame[16..20].copy_from_slice(&2001_i32.to_le_bytes());
    assert!(decode_op_compressed(&frame).is_err());

    // Truncated frame.
    assert!(decode_op_compressed(&frame[..20]).is_err());
}

/// mongod's negotiation rule: the first compressor of the client's list that
/// the server also supports.
#[test]
fn negotiation_picks_the_first_mutual_compressor() {
    let pick = |client: &[&str]| -> Option<Compressor> {
        Compressor::negotiate(
            &client
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<String>>(),
        )
    };
    assert_eq!(pick(&["zstd", "zlib"]), Some(Compressor::Zstd));
    assert_eq!(pick(&["unknown", "snappy"]), Some(Compressor::Snappy));
    assert_eq!(pick(&["unknown1", "unknown2"]), None);
    assert_eq!(pick(&[]), None);
}

/// A message that is not a document body still round-trips via the codec.
#[test]
fn codec_still_decodes_plain_op_msg() {
    let msg = sample_msg();
    let mut buf = bytes::BytesMut::from(&kryptondb_protocol::encode_to_bytes(&msg)[..]);
    let mut codec = MsgCodec;
    let decoded = codec.decode(&mut buf).expect("decode").expect("msg");
    assert_eq!(decoded.body, msg.body);
}

// ---------------------------------------------------------- live server ----

async fn start_server() -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let engine = Arc::new(Engine::new());
    tokio::spawn(async move { kryptondb_server::run_server(engine, Some(addr), None).await });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    addr
}

async fn read_frame(stream: &mut tokio::net::TcpStream) -> Vec<u8> {
    let mut header = [0u8; 16];
    stream.read_exact(&mut header).await.expect("header");
    let len = i32::from_le_bytes(header[0..4].try_into().unwrap()) as usize;
    let mut frame = header.to_vec();
    let mut rest = vec![0u8; len - 16];
    stream.read_exact(&mut rest).await.expect("body");
    frame.extend_from_slice(&rest);
    frame
}

/// A live connection: hello with a compression list negotiates, and every
/// later reply comes back as OP_COMPRESSED with the chosen compressor.
#[tokio::test]
async fn live_connection_negotiates_and_compresses_replies() {
    let addr = start_server().await;
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");

    // hello asking for zstd first (the server picks it).
    let hello = OpMsg::with_body(
        doc! { "hello": 1, "compression": ["zstd", "zlib"], "$db": "admin" },
        1,
        0,
    );
    stream
        .write_all(&kryptondb_protocol::encode_to_bytes(&hello))
        .await
        .expect("write hello");
    let frame = read_frame(&mut stream).await;
    let op_code = i32::from_le_bytes(frame[12..16].try_into().unwrap());
    assert_eq!(op_code, 2012, "the hello reply is compressed");
    let reply = decode_op_compressed(&frame).expect("decode hello reply");
    assert_eq!(reply.body.get_f64("ok").map(|v| v as i32), Ok(1));
    // mongod echoes the client's list FILTERED to the names the server
    // supports, in client order — not the single negotiated compressor.
    // Probed 8.3.9: `["zstd","zlib"]` comes back as both names. See
    // `scripts/perf-campaign/results/2026-12-04/hello-compression-probe.md`.
    assert_eq!(
        reply.body.get_array("compression").unwrap(),
        &[
            Bson::String("zstd".to_string()),
            Bson::String("zlib".to_string())
        ]
    );

    // A later request (also compressed) gets a compressed reply.
    let find = OpMsg::with_body(doc! { "find": "c", "filter": {}, "$db": "t" }, 2, 0);
    let frame = encode_op_compressed(&find, Compressor::Zstd).expect("encode");
    stream.write_all(&frame).await.expect("write find");
    let frame = read_frame(&mut stream).await;
    let op_code = i32::from_le_bytes(frame[12..16].try_into().unwrap());
    assert_eq!(op_code, 2012, "find replies are compressed too");
    let reply = decode_op_compressed(&frame).expect("decode find reply");
    assert_eq!(reply.body.get_f64("ok").map(|v| v as i32), Ok(1));
    assert!(reply.body.contains_key("cursor"));
}

/// Without a compression list, nothing changes: uncompressed OP_MSG frames.
#[tokio::test]
async fn plain_connection_stays_uncompressed() {
    let addr = start_server().await;
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");

    let hello = OpMsg::with_body(doc! { "hello": 1, "$db": "admin" }, 1, 0);
    stream
        .write_all(&kryptondb_protocol::encode_to_bytes(&hello))
        .await
        .expect("write hello");
    let frame = read_frame(&mut stream).await;
    let op_code = i32::from_le_bytes(frame[12..16].try_into().unwrap());
    assert_eq!(op_code, 2013, "no negotiation, no compression");
    let mut buf = bytes::BytesMut::from(&frame[..]);
    let mut codec = MsgCodec;
    let reply = codec.decode(&mut buf).expect("decode").expect("msg");
    assert_eq!(reply.body.get_f64("ok").map(|v| v as i32), Ok(1));
    // mongod OMITS `compression` entirely when nothing in the client's list is
    // supported — it does not answer an empty array. Probed 8.3.9; see
    // `scripts/perf-campaign/results/2026-12-04/hello-compression-probe.md`.
    assert!(
        !reply.body.contains_key("compression"),
        "the key must be absent, got {:?}",
        reply.body.get("compression")
    );
    let _ = Document::new();
}

/// The reply's `compression` is the client's list filtered to the supported
/// names, order- and duplicate-preserving, and `noop` never survives.
#[tokio::test]
async fn the_hello_reply_filters_the_clients_list_to_supported_names() {
    use kryptondb_protocol::compression::hello_compression_field;

    let names = |v: &[&str]| -> Vec<String> { v.iter().map(|s| s.to_string()).collect() };
    let field = |v: &[&str]| hello_compression_field(&names(v));

    // Every row probed against mongod 8.3.9.
    for (client, expected) in [
        (vec!["zlib"], Some(vec!["zlib"])),
        (vec!["zstd", "zlib"], Some(vec!["zstd", "zlib"])),
        (vec!["zlib", "snappy"], Some(vec!["zlib", "snappy"])),
        (vec!["zlib", "zlib"], Some(vec!["zlib", "zlib"])),
        (vec!["zlib", "bogus"], Some(vec!["zlib"])),
        (vec!["bogus", "zlib"], Some(vec!["zlib"])),
        (
            vec!["zstd", "bogus", "snappy"],
            Some(vec!["zstd", "snappy"]),
        ),
        (vec!["zlib", "noop"], Some(vec!["zlib"])),
        (vec!["noop", "snappy", "zlib"], Some(vec!["snappy", "zlib"])),
        (vec!["bogus"], None),
        (vec!["noop"], None),
        (vec!["ZSTD", "ZLIB"], None),
        (vec![], None),
    ] {
        let got = field(&client);
        match expected {
            None => assert!(got.is_none(), "{client:?} must omit the key, got {got:?}"),
            Some(want) => {
                let arr = got.expect("key present").as_array().unwrap().clone();
                let got_names: Vec<String> = arr
                    .iter()
                    .map(|b| b.as_str().unwrap().to_string())
                    .collect();
                assert_eq!(got_names, want, "client list {client:?}");
            }
        }
    }
}
