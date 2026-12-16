//! OP_QUERY (opcode 2001) + OP_REPLY (opcode 1), legacy handshake path.
//! Official drivers still open with `isMaster` via OP_QUERY before switching to OP_MSG.

use bson::Document;
use thiserror::Error;

use crate::header::{MsgHeader, MAX_MESSAGE_LEN};

pub const OP_QUERY: i32 = 2001;
pub const OP_REPLY: i32 = 1;

#[derive(Debug, Clone)]
pub struct OpQuery {
    pub request_id: i32,
    pub response_to: i32,
    pub namespace: String,
    pub query: Document,
}

#[derive(Debug, Error)]
pub enum OpQueryError {
    #[error("header: {0}")]
    Header(#[from] crate::header::HeaderError),
    #[error("bson: {0}")]
    Bson(#[from] bson::de::Error),
    #[error("bson ser: {0}")]
    BsonSer(#[from] bson::ser::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("io: {0}")]
    Msg(String),
    /// Raw nesting beyond the stack-safety scan limit (see
    /// `op_msg::scan_bson_depth`); payload is the dotted element path.
    #[error("bson depth: {0}")]
    BsonDepth(String),
    /// The reply frame would exceed the wire message cap.
    #[error("message too large")]
    TooLarge,
}

/// Parse an OP_QUERY payload (header already validated, opcode==2001).
pub fn parse_op_query(raw: &[u8]) -> Result<OpQuery, OpQueryError> {
    // Header for OP_QUERY has op_code 2001, not 2012, don't use MsgHeader::parse which rejects.
    if raw.len() < 16 {
        return Err(OpQueryError::Msg("short header".into()));
    }
    let request_id = i32::from_le_bytes(raw[4..8].try_into().unwrap());
    let response_to = i32::from_le_bytes(raw[8..12].try_into().unwrap());
    // flags i32 at 16
    let mut off = 16usize;
    if off + 4 > raw.len() {
        return Err(OpQueryError::Msg("missing flags".into()));
    }
    off += 4;
    // namespace cstring
    let start = off;
    while off < raw.len() && raw[off] != 0 {
        off += 1;
    }
    if off >= raw.len() {
        return Err(OpQueryError::Msg("unterminated namespace".into()));
    }
    let namespace = String::from_utf8_lossy(&raw[start..off]).into_owned();
    off += 1;
    // skip + return (8 bytes)
    if off + 8 > raw.len() {
        return Err(OpQueryError::Msg("missing skip/return".into()));
    }
    off += 8;
    // query document
    if off + 4 > raw.len() {
        return Err(OpQueryError::Msg("missing query".into()));
    }
    let len = i32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
    // The query length is a SIGNED i32: cast to usize before the sign
    // test, a negative value sign-extends past every later bound check and
    // `off + len` wraps, which panicked the slice below on a ~25-byte
    // frame. A well-formed document is at least 5 bytes (itself plus the
    // trailing terminator) and must end inside the frame.
    if len < 5 || off.checked_add(len as usize).is_none_or(|e| e > raw.len()) {
        return Err(OpQueryError::Msg("invalid query length".into()));
    }
    let len = len as usize;
    if let Err(path) = kryptondb_core::decode::scan_bson_depth(&raw[off..off + len]) {
        return Err(OpQueryError::BsonDepth(path));
    }
    let query = bson::from_slice::<Document>(&raw[off..off + len])?;
    Ok(OpQuery {
        request_id,
        response_to,
        namespace,
        query,
    })
}

/// Encode OP_REPLY with a single document.
pub fn encode_op_reply(request_id: i32, response_to: i32, docs: Vec<Document>) -> Vec<u8> {
    encode_op_reply_with_cursor(request_id, response_to, 0, 0, docs)
}

/// Encode OP_REPLY with an explicit cursor id and starting_from (for
/// OP_GET_MORE), reporting size and serialization failures to the caller.
/// The send path must prefer this: the infallible
/// [`encode_op_reply_with_cursor`] swallows errors and returns an empty
/// frame, which leaves a driver waiting forever, and a reply past the
/// wire cap (`MAX_MESSAGE_LEN`) can never be sent as-is — the caller must
/// split the batch instead. Never returns a frame above `MAX_MESSAGE_LEN`.
pub fn try_encode_op_reply_with_cursor(
    request_id: i32,
    response_to: i32,
    cursor_id: i64,
    starting_from: i32,
    docs: &[Document],
) -> Result<Vec<u8>, OpQueryError> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&0i32.to_le_bytes()); // response_flags
    payload.extend_from_slice(&cursor_id.to_le_bytes()); // cursor_id
    payload.extend_from_slice(&starting_from.to_le_bytes()); // starting_from
    payload.extend_from_slice(&(docs.len() as i32).to_le_bytes());
    for d in docs {
        payload.extend_from_slice(&bson::to_vec(d)?);
    }
    let total = 16 + payload.len();
    if total > MAX_MESSAGE_LEN {
        return Err(OpQueryError::TooLarge);
    }
    let mut raw = Vec::with_capacity(total);
    let header = MsgHeader {
        message_length: total as i32,
        request_id,
        response_to,
        op_code: OP_REPLY,
    };
    header.encode_into(&mut raw);
    raw.extend_from_slice(&payload);
    Ok(raw)
}

/// Encode OP_REPLY with an explicit cursor id and starting_from (for
/// OP_GET_MORE). Errors are swallowed and an empty frame is returned on
/// failure — callers on the connection path need
/// [`try_encode_op_reply_with_cursor`], which reports them instead.
pub fn encode_op_reply_with_cursor(
    request_id: i32,
    response_to: i32,
    cursor_id: i64,
    starting_from: i32,
    docs: Vec<Document>,
) -> Vec<u8> {
    try_encode_op_reply_with_cursor(request_id, response_to, cursor_id, starting_from, &docs)
        .unwrap_or_default()
}

pub fn is_op_query(raw_header: &[u8]) -> bool {
    if raw_header.len() < 16 {
        return false;
    }
    let op = i32::from_le_bytes(raw_header[12..16].try_into().unwrap());
    op == OP_QUERY
}
