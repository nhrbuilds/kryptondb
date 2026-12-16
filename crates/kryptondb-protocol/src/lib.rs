#![allow(
    clippy::too_many_arguments,
    clippy::len_without_is_empty,
    clippy::new_without_default,
    clippy::len_zero,
    clippy::needless_borrow,
    clippy::collapsible_if,
    clippy::needless_return,
    clippy::unnecessary_cast,
    clippy::collapsible_match
)]
//! MongoDB Wire Protocol parser/serializer for `kryptondb`.
//!
//! Implements `OP_MSG (2013)` sections (Kind 0 body, Kind 1 document sequences,
//! `flag_bits` incl. `checksumPresent`), `OP_QUERY (2001/2004)` handshake, and
//! `OP_REPLY (1)`. No C dependencies; little-endian throughout.
//!
//! ```rust
//! use kryptondb_protocol::{OpMsg, MsgCodec};
//! use bson::doc;
//! use tokio_util::codec::Decoder;
//! use bytes::BytesMut;
//! let msg = OpMsg::with_body(doc! {"hello": 1, "$db": "admin"}, 42, 0);
//! let mut buf = BytesMut::from(&kryptondb_protocol::op_msg::encode_to_bytes(&msg)[..]);
//! let mut codec = MsgCodec::default();
//! assert!(codec.decode(&mut buf).unwrap().is_some());
//! ```
//!
//! # Limits
//!
//! `OP_COMPRESSED (2012)` wraps OP_MSG with snappy/zlib/zstd (negotiated
//! through `hello`); legacy `OP_GET_MORE/OP_KILL_CURSORS` are handled as
//! no-ops. Message cap is `MAX_MESSAGE_LEN` (48,000,000 bytes, the
//! `maxMessageSizeBytes` the handshake advertises).

pub mod compression;
pub mod handshake;
pub mod header;
pub mod op_msg;
pub mod op_query;

// The BSON document decoder lives in kryptondb-core, below the wire layer, so the
// record store and this parser share one definition of a well-formed
// document. Re-exported here: `kryptondb_protocol::decode` keeps working.
pub use kryptondb_core::decode;

pub use compression::{decode_op_compressed, encode_op_compressed, Compressor};
pub use header::MsgHeader;
pub use op_msg::{MsgCodec, OpMsg, OpMsgError};
pub use op_query::{OpQuery, OP_QUERY, OP_REPLY};

/// The protocol error type: an alias of [`OpMsgError`], the one error every
/// wire codec in this crate reports. The explicit name reads better on the
/// fallible encoders (`OpMsg::try_encode_to_bytes`,
/// `op_query::try_encode_op_reply_with_cursor`).
pub use op_msg::OpMsgError as ProtocolError;

pub fn encode_to_bytes(msg: &OpMsg) -> Vec<u8> {
    op_msg::encode_to_bytes(msg)
}

pub fn decode_from_bytes(bytes: &[u8]) -> Result<OpMsg, OpMsgError> {
    op_msg::decode_from_bytes(bytes)
}
