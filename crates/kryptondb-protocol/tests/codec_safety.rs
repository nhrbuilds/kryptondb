//! Wire-codec safety: deterministic regressions for the malformed-frame
//! panic paths (kind-1 sequence bounds, OP_COMPRESSED size handling,
//! signed BSON document lengths, fallible reply encoding), a positive
//! OP_QUERY/OP_REPLY round trip, and a seeded property sweep over the
//! three decode entry points asserting every mutated or truncated input
//! returns instead of panicking.

use bson::{doc, Bson, Document};
use kryptondb_protocol::compression::Compressor;
use kryptondb_protocol::op_query::{parse_op_query, try_encode_op_reply_with_cursor, OpQueryError};
use kryptondb_protocol::{decode_from_bytes, decode_op_compressed, OpMsg, OpMsgError};

// ---------------------------------------------------------------------------
// Frame builders
// ---------------------------------------------------------------------------

fn bson_bytes(d: &Document) -> Vec<u8> {
    bson::to_vec(d).unwrap()
}

/// A complete OP_MSG frame carrying `body` (kind 0 only).
fn op_msg_frame(body: &Document) -> Vec<u8> {
    let msg = OpMsg::with_body(body.clone(), 42, 0);
    kryptondb_protocol::encode_to_bytes(&msg)
}

/// A complete OP_MSG frame with a kind-1 document sequence whose
/// `sequenceSize` field is written verbatim — corrupt values let the tests
/// reach the sequence-length validation directly.
fn op_msg_frame_with_sequence_raw(
    seq_len_field: i32,
    identifier: &str,
    docs_bytes: &[u8],
) -> Vec<u8> {
    let mut seq = Vec::new();
    seq.extend_from_slice(&seq_len_field.to_le_bytes());
    seq.extend_from_slice(identifier.as_bytes());
    seq.push(0);
    seq.extend_from_slice(docs_bytes);

    let mut payload = Vec::new();
    payload.extend_from_slice(&0u32.to_le_bytes()); // flag_bits
    payload.push(0); // kind 0: body follows
    payload.extend_from_slice(&bson_bytes(&doc! {"insert": "c", "$db": "t"}));
    payload.push(1); // kind 1: sequence follows
    payload.extend_from_slice(&seq);

    let mut raw = Vec::new();
    raw.extend_from_slice(&((16 + payload.len()) as i32).to_le_bytes());
    raw.extend_from_slice(&1i32.to_le_bytes()); // request id
    raw.extend_from_slice(&0i32.to_le_bytes()); // response to
    raw.extend_from_slice(&2013i32.to_le_bytes()); // OP_MSG
    raw.extend_from_slice(&payload);
    raw
}

fn op_msg_frame_with_sequence(seq_len_field: i32, identifier: &str, docs: &[Document]) -> Vec<u8> {
    let mut docs_bytes = Vec::new();
    for d in docs {
        docs_bytes.extend_from_slice(&bson_bytes(d));
    }
    op_msg_frame_with_sequence_raw(seq_len_field, identifier, &docs_bytes)
}

/// The correct `sequenceSize` for the frames [`op_msg_frame_with_sequence`]
/// builds: the size field itself, the identifier plus its terminator, and
/// the document bytes.
fn valid_seq_len(identifier: &str, docs_bytes_len: usize) -> i32 {
    (4 + identifier.len() + 1 + docs_bytes_len) as i32
}

/// Overwrite the body document's length prefix (header 16 + flag_bits 4 +
/// section kind 1).
fn patch_body_doc_len(frame: &mut [u8], len_field: i32) {
    frame[21..25].copy_from_slice(&len_field.to_le_bytes());
}

/// A complete OP_QUERY frame.
fn op_query_frame(namespace: &str, query: &Document) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&0i32.to_le_bytes()); // flags
    payload.extend_from_slice(namespace.as_bytes());
    payload.push(0);
    payload.extend_from_slice(&0i32.to_le_bytes()); // numberToSkip
    payload.extend_from_slice(&1i32.to_le_bytes()); // numberToReturn
    payload.extend_from_slice(&bson_bytes(query));

    let mut raw = Vec::new();
    raw.extend_from_slice(&((16 + payload.len()) as i32).to_le_bytes());
    raw.extend_from_slice(&42i32.to_le_bytes()); // request id
    raw.extend_from_slice(&0i32.to_le_bytes()); // response to
    raw.extend_from_slice(&2001i32.to_le_bytes()); // OP_QUERY
    raw.extend_from_slice(&payload);
    raw
}

/// Overwrite the query document's length prefix of an `admin.$cmd`
/// OP_QUERY frame (header 16 + flags 4 + namespace 10 + terminator 1 +
/// skip/return 8).
fn patch_query_doc_len(frame: &mut [u8], len_field: i32) {
    frame[39..43].copy_from_slice(&len_field.to_le_bytes());
}

/// A complete OP_COMPRESSED frame whose `uncompressedSize` field and
/// payload are written verbatim.
fn op_compressed_frame(compressor_id: u8, declared_uncompressed: i32, payload: &[u8]) -> Vec<u8> {
    let mut raw = Vec::new();
    raw.extend_from_slice(&((16 + 9 + payload.len()) as i32).to_le_bytes());
    raw.extend_from_slice(&7i32.to_le_bytes()); // request id
    raw.extend_from_slice(&0i32.to_le_bytes()); // response to
    raw.extend_from_slice(&2012i32.to_le_bytes()); // OP_COMPRESSED
    raw.extend_from_slice(&2013i32.to_le_bytes()); // original opcode: OP_MSG
    raw.extend_from_slice(&declared_uncompressed.to_le_bytes());
    raw.push(compressor_id);
    raw.extend_from_slice(payload);
    raw
}

fn zlib_payload(inner: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    enc.write_all(inner).unwrap();
    enc.finish().unwrap()
}

// ---------------------------------------------------------------------------
// Positive controls: the corpus really is valid, the builders above only
// poison what they name.
// ---------------------------------------------------------------------------

#[test]
fn valid_frames_still_decode() {
    let plain = op_msg_frame(&doc! {"hello": 1, "$db": "admin"});
    let msg = decode_from_bytes(&plain).unwrap();
    assert_eq!(msg.first_key(), "hello");
    assert_eq!(msg.request_id, 42);

    let docs = [doc! {"_id": 1i32}, doc! {"_id": 2i32}];
    let with_seq = op_msg_frame_with_sequence(
        valid_seq_len("documents", docs.iter().map(|d| bson_bytes(d).len()).sum()),
        "documents",
        &docs,
    );
    let msg = decode_from_bytes(&with_seq).unwrap();
    assert_eq!(msg.sequences.len(), 1);
    assert_eq!(msg.sequences[0].0, "documents");
    assert_eq!(msg.sequences[0].1.len(), 2);

    let q = parse_op_query(&op_query_frame("admin.$cmd", &doc! {"isMaster": 1})).unwrap();
    assert_eq!(q.namespace, "admin.$cmd");
    assert_eq!(q.query.get("isMaster"), Some(&Bson::Int32(1)));

    let body = op_msg_frame(&doc! {"ping": 1});
    for c in [
        Compressor::NoOp,
        Compressor::Snappy,
        Compressor::Zlib,
        Compressor::Zstd,
    ] {
        let frame = kryptondb_protocol::encode_op_compressed(&decode_from_bytes(&body).unwrap(), c)
            .unwrap();
        let msg = decode_op_compressed(&frame).unwrap();
        assert_eq!(msg.first_key(), "ping", "{c:?}");
        assert_eq!(msg.request_id, 42);
    }
}

// ---------------------------------------------------------------------------
// K6: kind-1 sequence bounds
// ---------------------------------------------------------------------------

#[test]
fn k6_negative_sequence_size_is_refused() {
    let frame = op_msg_frame_with_sequence_raw(-1, "documents", &[]);
    match decode_from_bytes(&frame) {
        Err(OpMsgError::Io(msg)) => assert!(msg.contains("sequence length"), "{msg}"),
        other => panic!("expected sequence-length refusal, got {other:?}"),
    }
}

#[test]
fn k6_underflowing_sequence_size_is_refused() {
    for seq_len in [0i32, 1, 3] {
        let frame = op_msg_frame_with_sequence_raw(seq_len, "documents", &[]);
        assert!(
            decode_from_bytes(&frame).is_err(),
            "sequenceSize {seq_len} must be refused"
        );
    }
}

#[test]
fn k6_sequence_past_frame_end_is_refused() {
    // A positive size that reaches past the frame used to walk the
    // identifier scan straight out of the buffer.
    for seq_len in [0x7FFF_FFFF, 10_000, 1_000] {
        let frame = op_msg_frame_with_sequence_raw(seq_len, "documents", &[]);
        assert!(
            decode_from_bytes(&frame).is_err(),
            "sequenceSize {seq_len} must be refused"
        );
    }
}

// ---------------------------------------------------------------------------
// K7: OP_COMPRESSED size handling and bounded decompression
// ---------------------------------------------------------------------------

#[test]
fn k7_negative_uncompressed_size_is_refused() {
    let frame = op_compressed_frame(2, -1, &[1, 2, 3, 4]);
    match decode_op_compressed(&frame) {
        Err(OpMsgError::Io(msg)) => assert!(msg.contains("uncompressedSize"), "{msg}"),
        other => panic!("expected uncompressedSize refusal, got {other:?}"),
    }
    for declared in [i32::MIN, -48_000_000] {
        let frame = op_compressed_frame(2, declared, &[1, 2, 3, 4]);
        assert!(
            decode_op_compressed(&frame).is_err(),
            "uncompressedSize {declared} must be refused"
        );
    }
}

#[test]
fn k7_oversized_uncompressed_size_is_refused() {
    for declared in [i32::MAX, 48_000_001, 100_000_000] {
        let frame = op_compressed_frame(2, declared, &[1, 2, 3, 4]);
        match decode_op_compressed(&frame) {
            Err(OpMsgError::Io(msg)) => assert!(msg.contains("uncompressedSize"), "{msg}"),
            other => panic!("expected uncompressedSize refusal, got {other:?}"),
        }
    }
}

#[test]
fn k7_compression_bomb_is_bounded() {
    // 49 MB of a single byte deflates to a few dozen KB: the declared size
    // below passes the header check, so the refusal must come from the
    // streaming cap, and the payload must never materialize.
    let big = vec![0x7au8; 49_000_000];
    let payload = zlib_payload(&big);
    assert!(payload.len() < 100_000, "test precondition: bomb is small");
    let frame = op_compressed_frame(2, 48_000_000, &payload);
    match decode_op_compressed(&frame) {
        Err(OpMsgError::Io(msg)) => assert!(msg.contains("maximum message size"), "{msg}"),
        other => panic!("expected compression-bomb refusal, got {other:?}"),
    }
}

#[test]
fn k7_truncated_zlib_stream_is_refused() {
    let payload = zlib_payload(&op_msg_frame(&doc! {"ping": 1}));
    let frame = op_compressed_frame(2, 100, &payload[..payload.len() - 4]);
    assert!(decode_op_compressed(&frame).is_err());
}

// ---------------------------------------------------------------------------
// K11: signed BSON document lengths
// ---------------------------------------------------------------------------

#[test]
fn k11_negative_body_doc_len_is_refused() {
    for len_field in [-1i32, i32::MIN, -5] {
        let mut frame = op_msg_frame(&doc! {"ping": 1});
        patch_body_doc_len(&mut frame, len_field);
        match decode_from_bytes(&frame) {
            Err(OpMsgError::Io(msg)) => assert!(msg.contains("invalid doc length"), "{msg}"),
            other => panic!("expected doc-length refusal, got {other:?}"),
        }
    }
}

#[test]
fn k11_underflowing_body_doc_len_is_refused() {
    for len_field in [0i32, 1, 4] {
        let mut frame = op_msg_frame(&doc! {"ping": 1});
        patch_body_doc_len(&mut frame, len_field);
        assert!(
            decode_from_bytes(&frame).is_err(),
            "len {len_field} refused"
        );
    }
}

#[test]
fn k11_overflowing_body_doc_len_is_refused() {
    // Positive but past the frame: the sum must be checked, not the parts.
    for len_field in [i32::MAX, 100_000_000] {
        let mut frame = op_msg_frame(&doc! {"ping": 1});
        patch_body_doc_len(&mut frame, len_field);
        assert!(
            decode_from_bytes(&frame).is_err(),
            "len {len_field} refused"
        );
    }
}

#[test]
fn k11_negative_sequence_record_len_is_refused() {
    // A kind-1 sequence whose first record carries a negative length: the
    // record reader must refuse it, not sign-extend into the slice.
    let mut record = Vec::new();
    record.extend_from_slice(&(-1i32).to_le_bytes());
    let frame = op_msg_frame_with_sequence_raw(
        valid_seq_len("documents", record.len()),
        "documents",
        &record,
    );
    match decode_from_bytes(&frame) {
        Err(OpMsgError::Io(msg)) => assert!(msg.contains("invalid doc length"), "{msg}"),
        other => panic!("expected doc-length refusal, got {other:?}"),
    }
}

#[test]
fn k11_negative_query_doc_len_is_refused() {
    for len_field in [-1i32, i32::MIN, 0, 4, i32::MAX] {
        let mut frame = op_query_frame("admin.$cmd", &doc! {"isMaster": 1});
        patch_query_doc_len(&mut frame, len_field);
        assert!(
            parse_op_query(&frame).is_err(),
            "query length {len_field} must be refused"
        );
    }
}

// ---------------------------------------------------------------------------
// K8: fallible encoding
// ---------------------------------------------------------------------------

#[test]
fn k8_try_encode_rejects_oversized_message() {
    let msg = OpMsg::with_raw_body(vec![0x41u8; 48_000_001], 1, 0);
    match msg.try_encode_to_bytes() {
        Err(OpMsgError::TooLarge) => {}
        other => panic!("expected TooLarge, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn k8_try_encode_round_trips_small_message() {
    let msg = OpMsg::with_body(doc! {"find": "c", "$db": "t"}, 9, 5);
    let bytes = msg.try_encode_to_bytes().unwrap();
    let decoded = decode_from_bytes(&bytes).unwrap();
    assert_eq!(decoded.first_key(), "find");
    assert_eq!(decoded.request_id, 9);
    assert_eq!(decoded.response_to, 5);
}

#[test]
fn k8_try_encode_reply_rejects_oversized_batch() {
    let huge = Bson::String("a".repeat(48_000_001));
    let docs = vec![doc! {"s": huge}];
    match try_encode_op_reply_with_cursor(1, 2, 0, 0, &docs) {
        Err(OpQueryError::TooLarge) => {}
        other => panic!("expected TooLarge, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn k8_try_encode_reply_matches_legacy_frame() {
    let docs = vec![doc! {"ok": 1.0, "ismaster": true}];
    let fallible = try_encode_op_reply_with_cursor(7, 42, 99, 3, &docs).unwrap();
    let legacy =
        kryptondb_protocol::op_query::encode_op_reply_with_cursor(7, 42, 99, 3, docs.clone());
    assert_eq!(fallible, legacy);
    assert_eq!(
        fallible.len(),
        i32::from_le_bytes(fallible[0..4].try_into().unwrap()) as usize
    );
}

// ---------------------------------------------------------------------------
// OP_QUERY / OP_REPLY positive round trip
// ---------------------------------------------------------------------------

#[test]
fn op_query_op_reply_round_trip() {
    let query = op_query_frame("admin.$cmd", &doc! {"isMaster": 1, "$db": "admin"});
    let q = parse_op_query(&query).unwrap();
    assert_eq!(q.request_id, 42);
    assert_eq!(q.response_to, 0);
    assert_eq!(q.namespace, "admin.$cmd");
    assert_eq!(q.query.get("isMaster"), Some(&Bson::Int32(1)));

    let reply = kryptondb_protocol::op_query::encode_op_reply(
        7,
        42,
        vec![doc! {
            "ismaster": true,
            "ok": 1.0,
        }],
    );

    // Header: the reply answers the query's request id with the OP_REPLY opcode.
    assert_eq!(
        i32::from_le_bytes(reply[0..4].try_into().unwrap()) as usize,
        reply.len()
    );
    assert_eq!(i32::from_le_bytes(reply[4..8].try_into().unwrap()), 7);
    assert_eq!(i32::from_le_bytes(reply[8..12].try_into().unwrap()), 42);
    assert_eq!(i32::from_le_bytes(reply[12..16].try_into().unwrap()), 1);

    // Reply payload: flags, cursor id, startingFrom, document count, documents.
    assert_eq!(i32::from_le_bytes(reply[16..20].try_into().unwrap()), 0);
    assert_eq!(i64::from_le_bytes(reply[20..28].try_into().unwrap()), 0);
    assert_eq!(i32::from_le_bytes(reply[28..32].try_into().unwrap()), 0);
    assert_eq!(i32::from_le_bytes(reply[32..36].try_into().unwrap()), 1);
    let doc_back: Document = bson::from_slice(&reply[36..]).unwrap();
    assert_eq!(doc_back.get("ismaster"), Some(&Bson::Boolean(true)));
    assert_eq!(doc_back.get("ok"), Some(&Bson::Double(1.0)));

    // The getMore variant carries the cursor coordinates through.
    let paged = kryptondb_protocol::op_query::encode_op_reply_with_cursor(
        7,
        42,
        1234i64,
        5,
        vec![doc! {"_id": 1}],
    );
    assert_eq!(i64::from_le_bytes(paged[20..28].try_into().unwrap()), 1234);
    assert_eq!(i32::from_le_bytes(paged[28..32].try_into().unwrap()), 5);
    assert_eq!(i32::from_le_bytes(paged[32..36].try_into().unwrap()), 1);
}

// ---------------------------------------------------------------------------
// Property / fuzz sweep
// ---------------------------------------------------------------------------

/// A tiny deterministic generator (splitmix64): the sweep must be
/// reproducible from the pinned seeds without a random-number dependency.
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn byte(&mut self) -> u8 {
        self.next_u64() as u8
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

/// Length fields the sweeps keep injecting, covering the values that used
/// to slip past the signed/overflow guards.
const POISON_LEN_FIELDS: [i32; 8] = [
    -1,
    0,
    4,
    i32::MIN,
    i32::MAX,
    100_000_000,
    -100_000_000,
    0x0100_0000,
];

fn mutate(frame: &[u8], rng: &mut SplitMix64) -> Vec<u8> {
    let mut m = frame.to_vec();
    match rng.below(6) {
        0 => {
            if !m.is_empty() {
                let i = rng.below(m.len());
                m[i] ^= 1 << rng.below(8);
            }
        }
        1 => {
            if !m.is_empty() {
                let i = rng.below(m.len());
                m[i] = rng.byte();
            }
        }
        2 => m.truncate(rng.below(m.len() + 1)),
        3 => {
            if m.len() >= 4 {
                let i = rng.below(m.len() - 3);
                let poison = POISON_LEN_FIELDS[rng.below(POISON_LEN_FIELDS.len())];
                m[i..i + 4].copy_from_slice(&poison.to_le_bytes());
            }
        }
        4 => {
            let n = rng.below(64);
            for _ in 0..n {
                m.push(rng.byte());
            }
        }
        _ => {
            let n = 1 + rng.below(96);
            m = (0..n).map(|_| rng.byte()).collect();
        }
    }
    m
}

fn assert_no_panic(
    seed: u64,
    iteration: usize,
    entry: &str,
    input: &[u8],
    f: std::panic::AssertUnwindSafe<impl FnOnce()>,
) {
    if std::panic::catch_unwind(f).is_err() {
        panic!(
            "entry={entry} seed={seed:#018x} iteration={iteration}: decode panicked on {} bytes: {}",
            input.len(),
            input.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
    }
}

fn valid_corpus() -> Vec<Vec<u8>> {
    let docs = [doc! {"_id": 1i32}, doc! {"_id": 2i32}];
    let docs_bytes: usize = docs.iter().map(|d| bson_bytes(d).len()).sum();
    let seq_frame =
        op_msg_frame_with_sequence(valid_seq_len("documents", docs_bytes), "documents", &docs);

    let mut corpus = vec![
        op_msg_frame(&doc! {"hello": 1, "$db": "admin"}),
        op_msg_frame(&doc! {"find": "c", "$db": "t", "filter": doc! {"a": 1}}),
        seq_frame.clone(),
        op_query_frame("admin.$cmd", &doc! {"isMaster": 1}),
        op_query_frame("t.c", &doc! {"find": "c"}),
    ];
    // Real compressed frames for every compressor, over a body-only and a
    // sequence-carrying message.
    let inner = decode_from_bytes(&op_msg_frame(&doc! {"ping": 1})).unwrap();
    for c in [
        Compressor::NoOp,
        Compressor::Snappy,
        Compressor::Zlib,
        Compressor::Zstd,
    ] {
        corpus.push(kryptondb_protocol::encode_op_compressed(&inner, c).unwrap());
    }
    let with_seq = decode_from_bytes(&seq_frame).unwrap();
    corpus.push(kryptondb_protocol::encode_op_compressed(&with_seq, Compressor::Zlib).unwrap());
    corpus
}

#[test]
fn fuzz_sweep_never_panics() {
    let corpus = valid_corpus();
    let seeds = [0x0DEA_0BEE, 0x1234_5678, 0x9E37_79B9, 0x517C_C1B7];
    for &seed in &seeds {
        let mut rng = SplitMix64::new(seed);
        for i in 0..1_000usize {
            let base = &corpus[rng.below(corpus.len())];
            let m = mutate(base, &mut rng);
            assert_no_panic(
                seed,
                i,
                "op_msg",
                &m,
                std::panic::AssertUnwindSafe(|| {
                    let _ = decode_from_bytes(&m);
                }),
            );
            assert_no_panic(
                seed,
                i,
                "op_compressed",
                &m,
                std::panic::AssertUnwindSafe(|| {
                    let _ = decode_op_compressed(&m);
                }),
            );
            assert_no_panic(
                seed,
                i,
                "op_query",
                &m,
                std::panic::AssertUnwindSafe(|| {
                    let _ = parse_op_query(&m);
                }),
            );
        }
    }
}

#[test]
fn fuzz_compressed_payloads_never_panic() {
    let inner = decode_from_bytes(&op_msg_frame(&doc! {"ping": 1})).unwrap();
    let mut rng = SplitMix64::new(0x000F_00D1);
    for i in 0..1_000usize {
        let c = [
            Compressor::NoOp,
            Compressor::Snappy,
            Compressor::Zlib,
            Compressor::Zstd,
        ][rng.below(4)];
        let frame = kryptondb_protocol::encode_op_compressed(&inner, c).unwrap();
        let mut m = frame.clone();
        // Keep the 25-byte frame prefix (sizes + compressor id) intact so
        // the mutations reach the decompressors, wreck the payload.
        for _ in 0..(1 + rng.below(12)) {
            if m.len() > 25 {
                let i = 25 + rng.below(m.len() - 25);
                m[i] = rng.byte();
            }
        }
        if rng.below(2) == 0 && m.len() > 25 {
            m.truncate(25 + rng.below(m.len() - 25));
        }
        assert_no_panic(0x000F_00D1, i, "op_compressed_payload", &m, {
            std::panic::AssertUnwindSafe(|| {
                let _ = decode_op_compressed(&m);
            })
        });
    }
}

#[test]
fn fuzz_op_compressed_headers_never_panic() {
    let mut rng = SplitMix64::new(0x00BA_DA55);
    let payload = zlib_payload(&op_msg_frame(&doc! {"ping": 1}));
    for i in 0..1_000usize {
        let compressor_id = [0u8, 1, 2, 3, 4, 0xFF][rng.below(6)];
        let declared = match rng.below(4) {
            0 => -1,
            1 => i32::MAX,
            2 => POISON_LEN_FIELDS[rng.below(POISON_LEN_FIELDS.len())],
            _ => rng.next_u64() as i32,
        };
        let mut m = op_compressed_frame(compressor_id, declared, &payload);
        // Corrupt a random byte of the original opcode / size area too.
        if rng.below(2) == 0 {
            let i = 16 + rng.below(9);
            m[i] = rng.byte();
        }
        assert_no_panic(0x00BA_DA55, i, "op_compressed_header", &m, {
            std::panic::AssertUnwindSafe(|| {
                let _ = decode_op_compressed(&m);
            })
        });
    }
}
