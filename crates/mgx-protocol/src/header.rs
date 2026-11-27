//! Wire MsgHeader: 16 bytes, little-endian.

use thiserror::Error;

pub const OP_MSG: i32 = 2013;
pub const HEADER_LEN: usize = 16;

/// mongod's wire message cap (probed 8.3.9 `hello`:
/// `maxMessageSizeBytes: 48000000`). Frames above it are a protocol error:
/// the connection is closed, exactly like mongod. The per-document cap
/// (16,777,216) is separate and enforced in the engine.
pub const MAX_MESSAGE_LEN: usize = 48_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MsgHeader {
    pub message_length: i32,
    pub request_id: i32,
    pub response_to: i32,
    pub op_code: i32,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum HeaderError {
    #[error("message too short: {0}")]
    TooShort(usize),
    #[error("invalid message length: {0}")]
    InvalidLength(i32),
    #[error("unsupported opcode: {0}")]
    UnsupportedOpCode(i32),
}

impl MsgHeader {
    pub fn parse(bytes: &[u8]) -> Result<Self, HeaderError> {
        if bytes.len() < HEADER_LEN {
            return Err(HeaderError::TooShort(bytes.len()));
        }
        let message_length = i32::from_le_bytes(bytes[0..4].try_into().unwrap());
        let request_id = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
        let response_to = i32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let op_code = i32::from_le_bytes(bytes[12..16].try_into().unwrap());
        if message_length < HEADER_LEN as i32 || message_length as usize > MAX_MESSAGE_LEN {
            return Err(HeaderError::InvalidLength(message_length));
        }
        if op_code != OP_MSG {
            return Err(HeaderError::UnsupportedOpCode(op_code));
        }
        Ok(Self {
            message_length,
            request_id,
            response_to,
            op_code,
        })
    }

    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.message_length.to_le_bytes());
        out.extend_from_slice(&self.request_id.to_le_bytes());
        out.extend_from_slice(&self.response_to.to_le_bytes());
        out.extend_from_slice(&self.op_code.to_le_bytes());
    }
}
