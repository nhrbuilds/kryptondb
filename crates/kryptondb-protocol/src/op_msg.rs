//! OP_MSG (opcode 2012) sections, flags, and payloads. Zero-copy-ish codec.

use bson::Document;
use bytes::BytesMut;
use thiserror::Error;
use tokio_util::codec::{Decoder, Encoder};

use crate::header::{MsgHeader, MAX_MESSAGE_LEN, OP_MSG};
use kryptondb_core::decode::scan_bson_depth;

/// `checksumPresent`: the message ends with a CRC-32C of everything before it.
pub const FLAG_CHECKSUM_PRESENT: u32 = 1 << 0;
/// `moreToCome`: the sender will send another reply; the receiver must not
/// respond to this message.
pub const FLAG_MORE_TO_COME: u32 = 1 << 1;
/// `exhaustAllowed`: the client permits an exhaust stream of replies
/// (probed on mongod 9.0.9: bit 16, not bit 4).
pub const FLAG_EXHAUST_ALLOWED: u32 = 1 << 16;

/// CRC-32C (Castagnoli), the OP_MSG checksum polynomial.
pub fn crc32c(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0x82F6_3B78 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

#[derive(Debug, Clone)]
pub struct OpMsg {
    pub request_id: i32,
    pub response_to: i32,
    pub flag_bits: u32,
    pub body: Document,
    /// extra document sequences (kind 1): (identifier, records). A record
    /// is the document's own wire bytes, validated but never parsed, the
    /// insert path stores them as-is, and a command that needs a parsed
    /// view of a sequence document (update/delete specs) reads it back off
    /// the record.
    pub sequences: Vec<(String, Vec<kryptondb_core::raw::StoredDoc>)>,
    /// A pre-encoded body (the find byte lane composes the reply from the
    /// record store's own bytes, as mongod's output builder does). When set,
    /// the encoder writes these bytes verbatim and `body` is ignored,
    /// readers that must look inside a reply (the exhaust loop's cursor-id
    /// read) scan the composed bytes instead.
    pub raw_body: Option<Vec<u8>>,
}

impl OpMsg {
    pub fn new(body: Document) -> Self {
        Self {
            request_id: 0,
            response_to: 0,
            flag_bits: 0,
            body,
            sequences: Vec::new(),
            raw_body: None,
        }
    }

    pub fn with_body(body: Document, request_id: i32, response_to: i32) -> Self {
        Self {
            request_id,
            response_to,
            flag_bits: 0,
            body,
            sequences: Vec::new(),
            raw_body: None,
        }
    }

    pub fn with_raw_body(raw_body: Vec<u8>, request_id: i32, response_to: i32) -> Self {
        Self {
            request_id,
            response_to,
            flag_bits: 0,
            body: Document::new(),
            sequences: Vec::new(),
            raw_body: Some(raw_body),
        }
    }

    pub fn first_key(&self) -> String {
        self.body.keys().next().cloned().unwrap_or_default()
    }

    /// Encode this message to a complete wire frame, reporting size and
    /// serialization failures to the caller. The send path must prefer
    /// this over [`encode_to_bytes`], which swallows the error and returns
    /// an empty frame: a driver that reads a zero-length message waits on
    /// it forever. An accepted frame never exceeds `MAX_MESSAGE_LEN`
    /// bytes.
    pub fn try_encode_to_bytes(&self) -> Result<Vec<u8>, OpMsgError> {
        let mut out = Vec::new();
        encode_op_msg(self, &mut out)?;
        Ok(out)
    }
}

#[derive(Debug, Error)]
pub enum OpMsgError {
    #[error("header: {0}")]
    Header(#[from] crate::header::HeaderError),
    #[error("bson: {0}")]
    BsonDe(#[from] bson::de::Error),
    #[error("bson ser: {0}")]
    BsonSer(#[from] bson::ser::Error),
    #[error(transparent)]
    IoError(#[from] std::io::Error),
    #[error("io: {0}")]
    Io(String),
    #[error("message too large")]
    TooLarge,
    /// The trailing CRC-32C does not match the payload (or is missing): a
    /// wire-integrity failure. mongod closes the connection on one, it is
    /// never answered with a command reply (probed 9.0.9).
    #[error("checksum mismatch")]
    ChecksumMismatch,
    /// The raw bytes nest deeper than the stack-safety scan limit; the
    /// payload is the dotted path of the offending element. The parse
    /// refuses a document nested past its own ceiling first, so a hostile
    /// message can never overflow the worker stack; the scan then names the
    /// offending element.
    #[error("bson depth: {0}")]
    BsonDepth(String),
}

/// Validate the length prefix of the BSON document that starts at
/// `offset` and return it as a byte count. The prefix is a SIGNED i32:
/// cast to `usize` before the sign test, a negative value sign-extends
/// past every later bound check, and `offset + len` then wraps (release)
/// or overflows (debug) — a ~25-byte frame could panic the slice below.
/// A well-formed document is at least 5 bytes (itself plus the trailing
/// terminator) and must end inside `bytes`.
fn bson_doc_len(bytes: &[u8], offset: usize) -> Result<usize, OpMsgError> {
    if offset.checked_add(4).is_none_or(|h| h > bytes.len()) {
        return Err(OpMsgError::Io("short doc header".into()));
    }
    let len = i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    if len < 5
        || offset
            .checked_add(len as usize)
            .is_none_or(|e| e > bytes.len())
    {
        return Err(OpMsgError::Io("invalid doc length".into()));
    }
    Ok(len as usize)
}

/// Read one sequence record: the document's own bytes, validated and owned,
/// no parse. A refused buffer gets mongod's dotted-path depth error when
/// nesting is the problem (the scan runs on this error path only); anything
/// else is the generic short/invalid shape the body reader reports.
fn read_bson_record(
    bytes: &[u8],
    offset: usize,
) -> Result<(kryptondb_core::raw::StoredDoc, usize), OpMsgError> {
    let len = bson_doc_len(bytes, offset)?;
    let slice = &bytes[offset..offset + len];
    match kryptondb_core::raw::StoredDoc::from_raw_bytes(slice.to_vec()) {
        Some(stored) => Ok((stored, len)),
        None => {
            // The validator refused the bytes, but "legal depth between the
            // parse ceiling and the scan ceiling" must still flow, the
            // authoritative parse is serde's, and the depth scan only names
            // a nest past ITS ceiling (mongod's error shape).
            if let Err(path) = scan_bson_depth(slice) {
                return Err(OpMsgError::BsonDepth(path));
            }
            match bson::from_slice::<Document>(slice) {
                Ok(doc) => Ok((
                    kryptondb_core::raw::StoredDoc::from_wire_parse(slice.to_vec(), doc),
                    len,
                )),
                Err(_) => Err(OpMsgError::Io("invalid doc length".into())),
            }
        }
    }
}

// helpers for parsing BSON from a slice, using length prefix.
fn read_bson_doc(bytes: &[u8], offset: usize) -> Result<(Document, usize), OpMsgError> {
    let len = bson_doc_len(bytes, offset)?;
    // The direct decoder reads the bytes once; the crate's serde path is the
    // fallback for the types it does not cover (the deprecated
    // code/symbol/dbPointer family).
    //
    // The nesting ceiling is enforced BY THE PARSE, the way mongod does it:
    // the decoder carries the depth as it walks the document, so the hot
    // path needs no second pass over the bytes. The depth SCAN is still
    // there, but it runs only when the parse refused the document, it
    // turns the refusal into mongod's dotted-path depth error.
    let doc = match crate::decode::decode_document(&bytes[offset..offset + len]) {
        Ok(d) => d,
        Err(_) => {
            // A nesting violation is reported with mongod's dotted path, so
            // the scan runs here (error path only) to build it.
            if let Err(path) = scan_bson_depth(&bytes[offset..offset + len]) {
                return Err(OpMsgError::BsonDepth(path));
            }
            bson::from_slice::<Document>(&bytes[offset..offset + len])?
        }
    };
    Ok((doc, len))
}

fn parse_op_msg(raw: &[u8]) -> Result<OpMsg, OpMsgError> {
    if raw.len() > MAX_MESSAGE_LEN {
        return Err(OpMsgError::TooLarge);
    }
    let header = MsgHeader::parse(raw)?;
    // strip checksum if flag says present (last 4 bytes)
    let mut end = raw.len();
    let mut offset = 16usize;
    if offset + 4 > end {
        return Err(OpMsgError::Io("short flag_bits".into()));
    }
    let flag_bits = u32::from_le_bytes(raw[offset..offset + 4].try_into().unwrap());
    offset += 4;
    if flag_bits & FLAG_CHECKSUM_PRESENT != 0 {
        // checksumPresent requires at least 4 bytes after header+flags
        if end >= 4 && end - 4 >= offset {
            end -= 4;
            let expected = u32::from_le_bytes(raw[end..end + 4].try_into().unwrap());
            let actual = crc32c(&raw[..end]);
            if expected != actual {
                return Err(OpMsgError::ChecksumMismatch);
            }
        } else {
            return Err(OpMsgError::ChecksumMismatch);
        }
    }
    // Section Kind 0 (body) must be first
    if offset >= end {
        return Err(OpMsgError::Io("missing body section".into()));
    }
    let kind = raw[offset];
    offset += 1;
    if kind != 0 {
        return Err(OpMsgError::Io(format!(
            "expected body section kind 0, got {}",
            kind
        )));
    }
    let (mut body, consumed) = read_bson_doc(raw, offset)?;
    offset += consumed;
    // A filter that names the same field twice: mongod ANDs the two
    // predicates, a map keeps only the last one. The bytes are patched into
    // the explicit `$and` form before the command is parsed, so the rest of
    // the server sees the filter mongod's matcher would see.
    //
    // `filter` carries the predicate of `find`, `update` and `delete`;
    // `query` carries the predicate of `count`, `distinct` and
    // `findAndModify`.
    let body_start = offset - consumed;
    if let Some(patched) = kryptondb_core::dupkeys::normalize_command_filters(
        &raw[body_start..offset],
        &["filter", "query"],
    ) {
        if let Some(parsed) = kryptondb_core::raw::materialize_document(&patched) {
            body = parsed;
        }
    }

    let mut sequences = Vec::new();
    while offset < end {
        let skind = raw[offset];
        offset += 1;
        if skind == 1 {
            // Document sequence layout (public wire framing):
            // int32 sequenceSize (counting from the size field itself) +
            // cstring identifier + sequence documents.
            if offset.checked_add(4).is_none_or(|s| s > end) {
                return Err(OpMsgError::Io("short sequence length".into()));
            }
            let len_pos = offset;
            let seq_len = i32::from_le_bytes(raw[offset..offset + 4].try_into().unwrap());
            offset += 4;
            // The size is signed and counts itself, so it must be at least
            // the size field and the identifier terminator, and the whole
            // sequence must end inside THIS frame's section area. Cast
            // before either check, a negative value sign-extends past both
            // and `len_pos + seq_len` wraps, which made the identifier scan
            // below index out of bounds: a ~40-byte frame killed the
            // connection task.
            if seq_len < 4
                || len_pos
                    .checked_add(seq_len as usize)
                    .is_none_or(|e| e > end)
            {
                return Err(OpMsgError::Io("invalid sequence length".into()));
            }
            let seq_end = len_pos + seq_len as usize;
            // identifier cstring after size
            let start = offset;
            while offset < seq_end && raw[offset] != 0 {
                offset += 1;
            }
            if offset >= seq_end {
                return Err(OpMsgError::Io("unterminated identifier".into()));
            }
            let identifier = String::from_utf8_lossy(&raw[start..offset]).into_owned();
            offset += 1; // null
            let seq_start = offset;
            let mut docs = Vec::new();
            let mut cur = 0usize;
            while seq_start + cur < seq_end {
                let (doc, len) = read_bson_record(raw, seq_start + cur)?;
                docs.push(doc);
                cur += len;
            }
            sequences.push((identifier, docs));
            offset = seq_end;
        } else {
            return Err(OpMsgError::Io(format!(
                "unsupported section kind {}",
                skind
            )));
        }
    }
    Ok(OpMsg {
        request_id: header.request_id,
        response_to: header.response_to,
        flag_bits,
        body,
        sequences,
        raw_body: None,
    })
}

fn encode_op_msg(msg: &OpMsg, out: &mut Vec<u8>) -> Result<(), OpMsgError> {
    let mut payload = Vec::with_capacity(1024);
    payload.extend_from_slice(&msg.flag_bits.to_le_bytes());
    payload.push(0u8);
    if let Some(raw) = &msg.raw_body {
        // The composed body rides as-is, the batch's stored bytes are
        // already wire form, and no reply ever re-encodes them.
        payload.extend_from_slice(raw);
    } else {
        payload.extend_from_slice(&bson::to_vec(&msg.body)?);
    }
    for (id, docs) in &msg.sequences {
        payload.push(1u8);
        let mut seq_body = Vec::new();
        seq_body.extend_from_slice(id.as_bytes());
        seq_body.push(0u8);
        if seq_body.len() > 1024 {
            return Err(OpMsgError::Io("identifier too long".into()));
        }
        for d in docs {
            // A stored record IS its wire bytes, the encode appends them,
            // no serialization.
            seq_body.extend_from_slice(d.as_bytes());
            if seq_body.len() > MAX_MESSAGE_LEN {
                return Err(OpMsgError::TooLarge);
            }
        }
        let seq_len = 4 + seq_body.len();
        payload.extend_from_slice(&(seq_len as i32).to_le_bytes());
        payload.extend_from_slice(&seq_body);
    }
    let checksum = msg.flag_bits & FLAG_CHECKSUM_PRESENT != 0;
    let total_len = 16 + payload.len() + if checksum { 4 } else { 0 };
    if total_len > MAX_MESSAGE_LEN {
        return Err(OpMsgError::TooLarge);
    }
    let header = MsgHeader {
        message_length: total_len as i32,
        request_id: msg.request_id,
        response_to: msg.response_to,
        op_code: OP_MSG,
    };
    let start = out.len();
    header.encode_into(out);
    out.extend_from_slice(&payload);
    if checksum {
        let sum = crc32c(&out[start..]);
        out.extend_from_slice(&sum.to_le_bytes());
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct MsgCodec;

impl Decoder for MsgCodec {
    type Item = OpMsg;
    type Error = OpMsgError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        if src.len() < 16 {
            return Ok(None);
        }
        let message_length = i32::from_le_bytes(src[0..4].try_into().unwrap());
        if message_length < 16 {
            return Err(OpMsgError::Io(format!("invalid length {}", message_length)));
        }
        if message_length as usize > MAX_MESSAGE_LEN {
            return Err(OpMsgError::TooLarge);
        }
        if src.len() < message_length as usize {
            return Ok(None);
        }
        let raw = src.split_to(message_length as usize);
        let msg = parse_op_msg(&raw)?;
        Ok(Some(msg))
    }
}

impl Encoder<OpMsg> for MsgCodec {
    type Error = OpMsgError;

    fn encode(&mut self, item: OpMsg, dst: &mut BytesMut) -> Result<(), Self::Error> {
        let mut raw = Vec::new();
        encode_op_msg(&item, &mut raw)?;
        dst.extend_from_slice(&raw);
        Ok(())
    }
}

/// Encode a single OpMsg to bytes (for tests / raw client). Errors are
/// swallowed and a minimal (empty) frame is returned on failure — callers
/// on the connection path need [`OpMsg::try_encode_to_bytes`], which
/// reports them instead.
pub fn encode_to_bytes(msg: &OpMsg) -> Vec<u8> {
    let mut out = Vec::new();
    // On error return minimal header-only frame to avoid panic; callers check via decode path.
    let _ = encode_op_msg(msg, &mut out);
    out
}

/// Decode bytes that contain exactly one message.
pub fn decode_from_bytes(bytes: &[u8]) -> Result<OpMsg, OpMsgError> {
    parse_op_msg(bytes)
}

/// Helper used by CLI raw client: build OP_MSG bytes for a given Document body.
pub fn build_msg_bytes(body: &Document, request_id: i32) -> Vec<u8> {
    let msg = OpMsg::with_body(body.clone(), request_id, 0);
    encode_to_bytes(&msg)
}

#[cfg(test)]
mod depth_scan_tests {
    use super::scan_bson_depth;
    use kryptondb_core::decode::MAX_SCAN_DEPTH;

    /// {n:{n:{…{n:1}}}} nesting `levels` container levels, built bottom-up
    /// (iteratively, the builder must not recurse either).
    fn nested_bytes(levels: usize) -> Vec<u8> {
        let mut cur = {
            let body = [0x10u8, b'n', 0, 1, 0, 0, 0];
            let mut b = Vec::new();
            b.extend_from_slice(&((body.len() + 5) as i32).to_le_bytes());
            b.extend_from_slice(&body);
            b.push(0);
            b
        };
        for _ in 1..levels {
            let mut body = Vec::new();
            body.push(0x03);
            body.extend_from_slice(b"n");
            body.push(0);
            body.extend_from_slice(&cur);
            let mut b = Vec::new();
            b.extend_from_slice(&((body.len() + 5) as i32).to_le_bytes());
            b.extend_from_slice(&body);
            b.push(0);
            cur = b;
        }
        cur
    }

    fn wrap(field: &str, child: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.push(0x03);
        body.extend_from_slice(field.as_bytes());
        body.push(0);
        body.extend_from_slice(child);
        let mut b = Vec::new();
        b.extend_from_slice(&((body.len() + 5) as i32).to_le_bytes());
        b.extend_from_slice(&body);
        b.push(0);
        b
    }

    #[test]
    fn scan_accepts_mongod_legal_depths() {
        // A command wrapping the deepest insert mongod accepts (~depth 204).
        let doc = wrap("v", &nested_bytes(198));
        let cmd = wrap("documents", &wrap("0", &doc));
        assert_eq!(scan_bson_depth(&cmd), Ok(()));
    }

    #[test]
    fn scan_rejects_and_names_the_path() {
        let deep = nested_bytes(MAX_SCAN_DEPTH);
        let cmd = wrap("documents", &wrap("0", &wrap("v", &deep)));
        let err = scan_bson_depth(&cmd).expect_err("too deep");
        assert!(err.starts_with("documents.0.v.n.n."), "{err}");
    }

    #[test]
    fn scan_counts_arrays_as_levels_with_index_paths() {
        // {a: [ {b: nest(MAX-2)} ]}: a→L2, 0→L3, b's value nests from L4, so
        // MAX-2 containers land at depth MAX+1, one past the ceiling.
        // {"a": [{"b": nest(MAX-2)}]}, a→L2, the array element→L3, b's
        // value nests from L4, so MAX-2 containers land at MAX+1.
        let inner = nested_bytes(MAX_SCAN_DEPTH - 2);
        let bdoc = wrap("b", &inner);
        let mut arr_body = Vec::new();
        arr_body.push(0x03); // element 0 is a document
        arr_body.extend_from_slice(b"0");
        arr_body.push(0);
        arr_body.extend_from_slice(&bdoc);
        let mut arr = Vec::new();
        arr.extend_from_slice(&((arr_body.len() + 5) as i32).to_le_bytes());
        arr.extend_from_slice(&arr_body);
        arr.push(0);
        let cmd = wrap("a", &arr);
        let err = scan_bson_depth(&cmd).expect_err("array depth counts");
        assert!(err.starts_with("a.0.b.n."), "{err}");
    }

    #[test]
    fn scan_defers_malformed_bytes_to_the_parser() {
        // Truncated / nonsensical input is the real parser's business.
        assert_eq!(scan_bson_depth(&[]), Ok(()));
        assert_eq!(scan_bson_depth(&[9, 0, 0, 0]), Ok(()));
        let mut junk = nested_bytes(10);
        junk[0] = 0xFF; // corrupt the root length
        assert_eq!(scan_bson_depth(&junk), Ok(()));
    }
}
