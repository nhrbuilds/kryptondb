//! OP_COMPRESSED (opcode 2012): the wire-compression wrapper around OP_MSG.
//!
//! Frame layout after the 16-byte header: `originalOpcode: i32`,
//! `uncompressedSize: i32`, `compressorId: u8`, then the compressed payload.
//! Compressor ids follow the MongoDB spec: 0 noop, 1 snappy, 2 zlib,
//! 3 zstd. Compression is negotiated per connection through `hello`:
//! the client sends a `compression` list, the server picks the first
//! compressor both sides support and answers every request of that
//! connection with the same one.

use crate::op_msg::{decode_from_bytes, encode_to_bytes, OpMsg, OpMsgError};

pub const OP_COMPRESSED: i32 = 2012;

/// The compressor ids kryptondb implements, in spec order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compressor {
    NoOp,
    Snappy,
    Zlib,
    Zstd,
}

impl Compressor {
    /// The spec's id byte for this compressor.
    pub fn id(self) -> u8 {
        match self {
            Compressor::NoOp => 0,
            Compressor::Snappy => 1,
            Compressor::Zlib => 2,
            Compressor::Zstd => 3,
        }
    }

    /// The name drivers use in the `hello` `compression` list.
    pub fn name(self) -> &'static str {
        match self {
            Compressor::NoOp => "noop",
            Compressor::Snappy => "snappy",
            Compressor::Zlib => "zlib",
            Compressor::Zstd => "zstd",
        }
    }

    /// Parse a driver-side compressor name.
    pub fn parse(name: &str) -> Option<Compressor> {
        match name {
            "noop" => Some(Compressor::NoOp),
            "snappy" => Some(Compressor::Snappy),
            "zlib" => Some(Compressor::Zlib),
            "zstd" => Some(Compressor::Zstd),
            _ => None,
        }
    }

    /// The compressors kryptondb supports, in preference order.
    pub const SUPPORTED: [Compressor; 3] = [Compressor::Snappy, Compressor::Zlib, Compressor::Zstd];

    /// mongod's rule: the first compressor of the client's list that the
    /// server also supports.
    pub fn negotiate(client_list: &[String]) -> Option<Compressor> {
        for name in client_list {
            if let Some(c) = Compressor::parse(name) {
                if Compressor::SUPPORTED.contains(&c) {
                    return Some(c);
                }
            }
        }
        None
    }

    fn compress(self, data: &[u8]) -> Result<Vec<u8>, String> {
        match self {
            Compressor::NoOp => Ok(data.to_vec()),
            Compressor::Snappy => {
                // The wire protocol uses RAW snappy blocks, not the framed
                // stream format.
                snap::raw::Encoder::new()
                    .compress_vec(data)
                    .map_err(|e| format!("snappy: {e}"))
            }
            Compressor::Zlib => {
                let mut out = Vec::with_capacity(data.len());
                flate2::write::ZlibEncoder::new(&mut out, flate2::Compression::default())
                    .write_all(data)
                    .map_err(|e| format!("zlib: {e}"))?;
                Ok(out)
            }
            Compressor::Zstd => zstd::encode_all(data, 0).map_err(|e| format!("zstd: {e}")),
        }
    }

    fn decompress(self, data: &[u8], uncompressed_size: usize) -> Result<Vec<u8>, String> {
        match self {
            Compressor::NoOp => Ok(data.to_vec()),
            Compressor::Snappy => {
                // snap can size the buffer from the frame header itself.
                snap::raw::Decoder::new()
                    .decompress_vec(data)
                    .map_err(|e| format!("snappy: {e}"))
            }
            Compressor::Zlib => {
                let mut out = Vec::with_capacity(uncompressed_size);
                flate2::read::ZlibDecoder::new(data)
                    .read_to_end(&mut out)
                    .map_err(|e| format!("zlib: {e}"))?;
                Ok(out)
            }
            Compressor::Zstd => zstd::decode_all(data).map_err(|e| format!("zstd: {e}")),
        }
    }
}

use std::io::{Read, Write};

/// Wrap an OP_MSG frame in OP_COMPRESSED. `msg.request_id` and
/// `msg.response_to` carry over; the inner opcode is OP_MSG.
pub fn encode_op_compressed(msg: &OpMsg, compressor: Compressor) -> Result<Vec<u8>, String> {
    let inner = encode_to_bytes(msg);
    let payload = compressor.compress(&inner)?;
    let mut out = Vec::with_capacity(16 + 9 + payload.len());
    let total = (16 + 9 + payload.len()) as i32;
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&msg.request_id.to_le_bytes());
    out.extend_from_slice(&msg.response_to.to_le_bytes());
    out.extend_from_slice(&OP_COMPRESSED.to_le_bytes());
    out.extend_from_slice(&crate::header::OP_MSG.to_le_bytes());
    out.extend_from_slice(&(inner.len() as i32).to_le_bytes());
    out.push(compressor.id());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Unwrap an OP_COMPRESSED frame into the OP_MSG it carries.
pub fn decode_op_compressed(raw: &[u8]) -> Result<OpMsg, OpMsgError> {
    if raw.len() < 16 + 9 {
        return Err(OpMsgError::Io("OP_COMPRESSED frame too short".into()));
    }
    let original_opcode = i32::from_le_bytes(raw[16..20].try_into().unwrap());
    if original_opcode != crate::header::OP_MSG {
        return Err(OpMsgError::Io(format!(
            "OP_COMPRESSED carries opcode {original_opcode}, only OP_MSG is accepted"
        )));
    }
    let uncompressed_size = i32::from_le_bytes(raw[20..24].try_into().unwrap()) as usize;
    let compressor_id = raw[24];
    let compressor = match compressor_id {
        0 => Compressor::NoOp,
        1 => Compressor::Snappy,
        2 => Compressor::Zlib,
        3 => Compressor::Zstd,
        other => return Err(OpMsgError::Io(format!("unknown compressorId {other}"))),
    };
    let payload = &raw[25..];
    let inner = compressor
        .decompress(payload, uncompressed_size)
        .map_err(OpMsgError::Io)?;
    // The decompressed frame is a full OP_MSG (header + body); keep the
    // request ids from the ORIGINAL header so replies route back correctly.
    let mut msg = decode_from_bytes(&inner)?;
    let request_id = i32::from_le_bytes(raw[4..8].try_into().unwrap());
    let response_to = i32::from_le_bytes(raw[8..12].try_into().unwrap());
    msg.request_id = request_id;
    msg.response_to = response_to;
    Ok(msg)
}

/// The `compression` field of a hello reply, or `None` when the key must be
/// omitted entirely.
///
/// mongod's rule, probed against 8.3.9 (see
/// `scripts/perf-campaign/results/2026-12-04/hello-compression-probe.md`): the
/// reply carries **the client's requested list filtered to the names the server
/// supports**, preserving client order and duplicates — and the key is **omitted
/// when that filtered list is empty**. It is NOT the single negotiated
/// compressor: `["zstd","zlib"]` comes back as both names.
///
/// Three details the filter must get right:
///
/// * `noop` is never in the reply (`["zlib","noop"]` → `["zlib"]`), which
///   matches [`Compressor::SUPPORTED`] excluding `NoOp`.
/// * Matching is case-sensitive (`["ZSTD"]` negotiates nothing).
/// * Duplicates survive (`["zlib","zlib"]` → `["zlib","zlib"]`).
pub fn hello_compression_field(client_list: &[String]) -> Option<bson::Bson> {
    let names: Vec<bson::Bson> = client_list
        .iter()
        .filter(|name| Compressor::parse(name).is_some_and(|c| Compressor::SUPPORTED.contains(&c)))
        .map(|name| bson::Bson::String(name.clone()))
        .collect();
    if names.is_empty() {
        None
    } else {
        Some(bson::Bson::Array(names))
    }
}
