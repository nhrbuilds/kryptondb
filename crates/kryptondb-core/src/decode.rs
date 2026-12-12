//! A direct BSON → `Document` decoder, and the byte-level validators the
//! storage engine shares with the wire layer.
//!
//! The `bson` crate decodes through serde, and serde's generic dispatch
//! costs ~7µs per document on a bulk-insert batch (measured: 14 ms for 2000
//! documents), more than the whole insert costs afterwards. mongod parses
//! BSON with its own reader, straight from the wire bytes into its record
//! layout; this is the same idea: read the bytes once, allocate only the
//! values that are kept.
//!
//! Every type the fast path covers is decoded here. A type it does not cover
//! (the deprecated code/symbol/dbPointer family) falls back to the `bson`
//! crate's own decoder for that document, so the semantics stay the crate's.
//! The wire layer (`kryptondb-protocol`) re-exports this module: the record store
//! and the message parser must agree on what a well-formed document is,
//! which is why the code lives below both, next to [`crate::raw`].
use bson::{oid::ObjectId, Bson, DateTime, Document};

/// How deep a document may nest before the decoder refuses it. The refusal
/// is the depth limit the parse itself enforces, the same limit mongod
/// applies (100 levels); the wire's depth scan runs only afterwards, to name
/// the offending element.
pub(crate) const MAX_DEPTH: usize = 100;

/// A malformed document.
#[derive(Debug, PartialEq)]
pub enum DecodeError {
    /// The bytes are not a well-formed BSON document.
    Malformed(&'static str),
    /// The document nests deeper than `MAX_DEPTH`.
    TooDeep,
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::Malformed(why) => write!(f, "invalid BSON: {why}"),
            DecodeError::TooDeep => write!(f, "BSON depth limit exceeded"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Container-nesting ceiling [`scan_bson_depth`] reports. mongod parses BSON
/// iteratively and only applies semantic depth limits per command (199 for
/// inserts, probed); kryptondb's recursive parser, and the recursive engine walks
/// that follow the parse, need a hard ceiling that is comfortably above any
/// mongod-legal structure (a command wrapping a depth-199 insert nests ~204)
/// and safely inside the depth the recursive paths have been proven to handle
/// on a standard 2 MiB tokio worker stack (depth 1000 verified end-to-end on a
/// release build; the crash threshold was ~5000).
///
/// The hot path no longer runs this scan: the parser carries the depth as it
/// walks a document and refuses a document nested past its own ceiling, so a
/// well-formed message is read ONCE. The scan runs only on the error path, to
/// name the offending element the way mongod does.
pub const MAX_SCAN_DEPTH: usize = 1000;

/// Iteratively walk a raw BSON document, tracking container nesting with an
/// explicit stack. Returns `Err(dotted path)` for the first element nested
/// deeper than [`MAX_SCAN_DEPTH`], the path matches mongod's depth-error
/// format ("documents.0.v.n.n…", array positions as indices). Structurally
/// inconsistent bytes return `Ok`: the authoritative parse error comes from
/// the real parser, never from this pre-scan.
pub fn scan_bson_depth(buf: &[u8]) -> Result<(), String> {
    /// None = structurally inconsistent bytes; defer to the real parser.
    ///
    /// The scan is the error pass after a refused parse: it runs a
    /// length/type walk with ZERO allocations, and the dotted path (mongod's
    /// depth-error format, "documents.0.v.n…") is only materialized when a
    /// violation is actually found. The earlier version built a formatted
    /// String per element, measured 6.5µs/doc of pure garbage collection on
    /// 500k-doc bulk inserts, i.e. more than the parse it guards.
    fn walk(buf: &[u8]) -> Option<Result<(), String>> {
        /// One open container: scan window, depth, and the byte range of the
        /// key this container sits under (for the lazy error path).
        struct Frame {
            cursor: usize,
            end: usize,
            depth: usize,
            /// (start, nul) of this container's key cstring; root = None.
            name: Option<(usize, usize)>,
        }
        fn cstring(buf: &[u8], from: usize) -> Option<(usize, usize)> {
            let tail = buf.get(from..)?;
            let nul = from + tail.iter().position(|&b| b == 0)?;
            Some((from, nul))
        }
        /// Materialize the dotted path for a stack of container keys plus the
        /// offending element's key. Error-only: never runs on the hot path.
        fn dotted_path(buf: &[u8], stack: &[Frame], elem: (usize, usize)) -> String {
            let mut parts: Vec<&[u8]> = Vec::with_capacity(stack.len() + 1);
            for frame in stack {
                if let Some((a, b)) = frame.name {
                    parts.push(&buf[a..b]);
                }
            }
            parts.push(&buf[elem.0..elem.1]);
            let joined: Vec<std::borrow::Cow<str>> =
                parts.iter().map(|p| String::from_utf8_lossy(p)).collect();
            joined.join(".")
        }
        let root_len = i32::from_le_bytes(buf.get(0..4)?.try_into().ok()?) as usize;
        if root_len < 5 || root_len > buf.len() {
            return None;
        }
        let mut stack = vec![Frame {
            cursor: 4,
            end: root_len - 1, // exclusive position of the trailing NUL
            depth: 1,
            name: None,
        }];
        while let Some(frame) = stack.last_mut() {
            if frame.cursor >= frame.end {
                stack.pop();
                continue;
            }
            let type_byte = *buf.get(frame.cursor)?;
            frame.cursor += 1;
            let (name_start, name_nul) = cstring(buf, frame.cursor)?;
            frame.cursor = name_nul + 1;
            let vstart = frame.cursor;
            // Advance the parent's cursor past this value; note containers
            // for descent when the value itself parses.
            let mut descend: Option<(usize, usize)> = None; // (start, len)
            match type_byte {
                0x01 | 0x09 | 0x11 | 0x12 => frame.cursor = vstart.checked_add(8)?,
                0x10 => frame.cursor = vstart.checked_add(4)?,
                0x13 => frame.cursor = vstart.checked_add(16)?,
                0x07 => frame.cursor = vstart.checked_add(12)?,
                0x08 => frame.cursor = vstart.checked_add(1)?,
                0xFF | 0x7F => {}
                0x02 | 0x0D | 0x0E => {
                    // string / code / symbol: int32 len + bytes + NUL
                    let n = i32::from_le_bytes(
                        buf.get(vstart..vstart.checked_add(4)?)?.try_into().ok()?,
                    ) as usize;
                    frame.cursor = vstart.checked_add(4)?.checked_add(n)?;
                }
                0x05 => {
                    // binary: int32 len + subtype + bytes
                    let n = i32::from_le_bytes(
                        buf.get(vstart..vstart.checked_add(4)?)?.try_into().ok()?,
                    ) as usize;
                    frame.cursor = vstart.checked_add(5)?.checked_add(n)?;
                }
                0x0B => {
                    // regex: two cstrings
                    let (_, an) = cstring(buf, vstart)?;
                    let (_, bn) = cstring(buf, an.checked_add(1)?)?;
                    frame.cursor = bn.checked_add(1)?;
                }
                0x0C => {
                    // dbpointer: cstring + 12 bytes
                    let (_, pn) = cstring(buf, vstart)?;
                    frame.cursor = pn.checked_add(1)?.checked_add(12)?;
                }
                0x0F => {
                    // code w/ scope: int32 total, cstring code, document scope
                    let n = i32::from_le_bytes(
                        buf.get(vstart..vstart.checked_add(4)?)?.try_into().ok()?,
                    ) as usize;
                    frame.cursor = vstart.checked_add(n)?;
                    let (_, cn) = cstring(buf, vstart.checked_add(4)?)?;
                    let dstart = cn.checked_add(1)?;
                    let dl = i32::from_le_bytes(
                        buf.get(dstart..dstart.checked_add(4)?)?.try_into().ok()?,
                    ) as usize;
                    if dl >= 5 && dstart.checked_add(dl)? <= buf.len() {
                        descend = Some((dstart, dl));
                    }
                }
                0x03 | 0x04 => {
                    let n = i32::from_le_bytes(
                        buf.get(vstart..vstart.checked_add(4)?)?.try_into().ok()?,
                    ) as usize;
                    if n < 5 || vstart.checked_add(n)? > buf.len() {
                        return None;
                    }
                    frame.cursor = vstart.checked_add(n)?;
                    descend = Some((vstart, n));
                }
                _ => return None,
            }
            if frame.cursor > buf.len() {
                return None;
            }
            if let Some((dstart, dlen)) = descend {
                let child_depth = frame.depth + 1;
                if child_depth > MAX_SCAN_DEPTH {
                    return Some(Err(dotted_path(buf, &stack, (name_start, name_nul))));
                }
                stack.push(Frame {
                    cursor: dstart + 4,
                    end: dstart + dlen - 1,
                    depth: child_depth,
                    name: Some((name_start, name_nul)),
                });
            }
        }
        Some(Ok(()))
    }
    match walk(buf) {
        Some(r) => r,
        None => Ok(()),
    }
}

/// Decode one BSON document (with its length prefix and terminator).
pub fn decode_document(bytes: &[u8]) -> Result<Document, DecodeError> {
    let mut pos = 0usize;
    decode_document_at(bytes, &mut pos, 0)
}

/// Decode a BSON value (an array element's payload): the type byte is
/// already known, the bytes start at the value.
fn decode_value(bytes: &[u8], pos: &mut usize, ty: u8, depth: usize) -> Result<Bson, DecodeError> {
    match ty {
        0x01 => {
            // Double
            let v = read_bytes::<8>(bytes, pos)?;
            Ok(Bson::Double(f64::from_le_bytes(v)))
        }
        0x02 => {
            // String: int32 length (including the trailing NUL) + the bytes
            let len = read_i32(bytes, pos)? as usize;
            if len < 1 {
                return Err(DecodeError::Malformed("string length"));
            }
            let raw = read_slice(bytes, pos, len)?;
            // The trailing NUL is not part of the string, and it must be
            // there: mongod's validator refuses a string whose length prefix
            // does not end in NUL, and this decoder is the definition of a
            // well-formed document that the record store validates against.
            if raw[len - 1] != 0 {
                return Err(DecodeError::Malformed("string terminator"));
            }
            let s = std::str::from_utf8(&raw[..len - 1])
                .map_err(|_| DecodeError::Malformed("string is not valid UTF-8"))?;
            Ok(Bson::String(s.to_owned()))
        }
        0x03 => {
            // Embedded document
            Ok(Bson::Document(decode_document_at(bytes, pos, depth + 1)?))
        }
        0x04 => {
            // An array is a document whose keys are the element indexes.
            // mongod parses it into a vector, so kryptondb does too: the elements
            // go straight into a Vec, with no key strings and no hash table
            // built only to be thrown away.
            Ok(Bson::Array(decode_array(bytes, pos, depth + 1)?))
        }
        0x05 => {
            // Binary: int32 length + subtype + bytes
            let len = read_i32(bytes, pos)? as usize;
            let subtype = read_u8(bytes, pos)?;
            let raw = read_slice(bytes, pos, len)?;
            // The old binary subtype embeds its own length inside the
            // payload; the parsed value is the bytes WITHOUT it, what
            // serde decodes and what re-encoding expects (keeping it would
            // grow the payload on every round-trip).
            let bytes = if subtype == 0x02 {
                if len < 4 {
                    return Err(DecodeError::Malformed("binary length"));
                }
                let inner = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
                if inner != len - 4 {
                    return Err(DecodeError::Malformed("binary inner length"));
                }
                raw[4..].to_vec()
            } else {
                raw.to_vec()
            };
            Ok(Bson::Binary(bson::Binary {
                subtype: bson::spec::BinarySubtype::from(subtype),
                bytes,
            }))
        }
        0x06 => Ok(Bson::Undefined),
        0x07 => {
            // ObjectId: 12 bytes
            let raw = read_bytes::<12>(bytes, pos)?;
            Ok(Bson::ObjectId(ObjectId::from_bytes(raw)))
        }
        0x08 => {
            let v = read_u8(bytes, pos)?;
            Ok(Bson::Boolean(v != 0))
        }
        0x09 => {
            // Date: int64 milliseconds
            let v = read_bytes::<8>(bytes, pos)?;
            Ok(Bson::DateTime(DateTime::from_millis(i64::from_le_bytes(v))))
        }
        0x0A => Ok(Bson::Null),
        0x0B => {
            // Regex: two cstrings
            let pattern = read_cstring(bytes, pos)?;
            let options = read_cstring(bytes, pos)?;
            Ok(Bson::RegularExpression(bson::Regex { pattern, options }))
        }
        0x10 => {
            let v = read_i32(bytes, pos)?;
            Ok(Bson::Int32(v))
        }
        0x11 => {
            // Timestamp: a uint64 with the increment in the high half, so the
            // wire order is increment then seconds.
            let increment = read_u32(bytes, pos)?;
            let time = read_u32(bytes, pos)?;
            Ok(Bson::Timestamp(bson::Timestamp { time, increment }))
        }
        0x12 => {
            let v = read_bytes::<8>(bytes, pos)?;
            Ok(Bson::Int64(i64::from_le_bytes(v)))
        }
        0x13 => {
            // Decimal128: 16 raw bytes
            let raw = read_bytes::<16>(bytes, pos)?;
            Ok(Bson::Decimal128(bson::Decimal128::from_bytes(raw)))
        }
        _ => Err(DecodeError::Malformed("unsupported BSON type")),
    }
}

/// Decode a document that starts at `pos` (its length prefix included) and
/// leave `pos` after it.
fn decode_document_at(
    bytes: &[u8],
    pos: &mut usize,
    depth: usize,
) -> Result<Document, DecodeError> {
    if depth > MAX_DEPTH {
        return Err(DecodeError::TooDeep);
    }
    let start = *pos;
    let len = read_i32(bytes, pos)? as usize;
    if len < 5 || start + len > bytes.len() {
        return Err(DecodeError::Malformed("document length"));
    }
    let end = start + len;
    let mut doc = Document::new();
    loop {
        let ty = read_u8(bytes, pos)?;
        if ty == 0 {
            break;
        }
        let name = read_cstring(bytes, pos)?;
        let value = decode_value(bytes, pos, ty, depth)?;
        doc.insert(name, value);
    }
    if *pos != end {
        return Err(DecodeError::Malformed("document length mismatch"));
    }
    Ok(doc)
}

/// Decode an array (BSON type 0x04) into a vector.
///
/// The array's element keys are its indexes, the decoder reads past them
/// without materializing them, the way mongod reads an array.
pub(crate) fn decode_array(
    bytes: &[u8],
    pos: &mut usize,
    depth: usize,
) -> Result<Vec<Bson>, DecodeError> {
    if depth > MAX_DEPTH {
        return Err(DecodeError::TooDeep);
    }
    let start = *pos;
    let len = read_i32(bytes, pos)? as usize;
    if len < 5 || start + len > bytes.len() {
        return Err(DecodeError::Malformed("array length"));
    }
    let end = start + len;
    let mut items = Vec::new();
    loop {
        let ty = read_u8(bytes, pos)?;
        if ty == 0 {
            break;
        }
        // The element's key is its index: skip it without allocating.
        skip_cstring(bytes, pos)?;
        let value = decode_value(bytes, pos, ty, depth)?;
        items.push(value);
    }
    if *pos != end {
        return Err(DecodeError::Malformed("array length mismatch"));
    }
    Ok(items)
}

pub(crate) fn read_u8(bytes: &[u8], pos: &mut usize) -> Result<u8, DecodeError> {
    let b = *bytes.get(*pos).ok_or(DecodeError::Malformed("truncated"))?;
    *pos += 1;
    Ok(b)
}

pub(crate) fn read_i32(bytes: &[u8], pos: &mut usize) -> Result<i32, DecodeError> {
    let raw = read_bytes::<4>(bytes, pos)?;
    Ok(i32::from_le_bytes(raw))
}

pub(crate) fn read_u32(bytes: &[u8], pos: &mut usize) -> Result<u32, DecodeError> {
    let raw = read_bytes::<4>(bytes, pos)?;
    Ok(u32::from_le_bytes(raw))
}

pub(crate) fn read_bytes<const N: usize>(
    bytes: &[u8],
    pos: &mut usize,
) -> Result<[u8; N], DecodeError> {
    let end = *pos + N;
    if end > bytes.len() {
        return Err(DecodeError::Malformed("truncated"));
    }
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes[*pos..end]);
    *pos = end;
    Ok(out)
}

pub(crate) fn read_slice<'a>(
    bytes: &'a [u8],
    pos: &mut usize,
    len: usize,
) -> Result<&'a [u8], DecodeError> {
    let end = *pos + len;
    if end > bytes.len() {
        return Err(DecodeError::Malformed("truncated"));
    }
    let out = &bytes[*pos..end];
    *pos = end;
    Ok(out)
}

/// A NUL-terminated string.
pub(crate) fn read_cstring(bytes: &[u8], pos: &mut usize) -> Result<String, DecodeError> {
    let start = *pos;
    let end = bytes[start..]
        .iter()
        .position(|&b| b == 0)
        .map(|i| start + i)
        .ok_or(DecodeError::Malformed("unterminated cstring"))?;
    let s = std::str::from_utf8(&bytes[start..end])
        .map_err(|_| DecodeError::Malformed("cstring is not valid UTF-8"))?;
    *pos = end + 1;
    Ok(s.to_owned())
}

/// Step over a NUL-terminated field name, checking that it is valid UTF-8,
/// without materializing it.
///
/// The validator only needs to know where the name ends and that it is
/// well-formed; a String per name would put a heap allocation on every
/// field of every document the server accepts.
pub(crate) fn skip_cstring_utf8(bytes: &[u8], pos: &mut usize) -> Result<(), DecodeError> {
    let start = *pos;
    let end = bytes[start..]
        .iter()
        .position(|&b| b == 0)
        .map(|i| start + i)
        .ok_or(DecodeError::Malformed("unterminated cstring"))?;
    std::str::from_utf8(&bytes[start..end])
        .map_err(|_| DecodeError::Malformed("cstring is not valid UTF-8"))?;
    *pos = end + 1;
    Ok(())
}

/// Step over a NUL-terminated string without materializing it.
pub(crate) fn skip_cstring(bytes: &[u8], pos: &mut usize) -> Result<(), DecodeError> {
    let start = *pos;
    let end = bytes[start..]
        .iter()
        .position(|&b| b == 0)
        .map(|i| start + i)
        .ok_or(DecodeError::Malformed("unterminated cstring"))?;
    *pos = end + 1;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    fn roundtrip(d: &Document) {
        let bytes = bson::to_vec(d).unwrap();
        let back = decode_document(&bytes).unwrap();
        assert_eq!(&back, d);
    }

    #[test]
    fn every_type_roundtrips() {
        roundtrip(&doc! {
            "d": 1.5, "s": "hi", "doc": { "a": 1 }, "arr": [1, "x", { "b": 2 }],
            "bin": bson::Binary { subtype: bson::spec::BinarySubtype::Generic, bytes: vec![1, 2, 3] },
            "und": Bson::Undefined, "oid": bson::oid::ObjectId::from_bytes([7u8; 12]),
            "b": true, "date": bson::DateTime::from_millis(1234), "n": Bson::Null,
            "re": bson::Regex { pattern: "a.*".into(), options: "i".into() },
            "i32": 5i32, "ts": bson::Timestamp { time: 3, increment: 4 },
            "i64": 6i64, "dec": bson::Decimal128::from_bytes([1u8; 16]),
        });
    }

    #[test]
    fn nested_documents_and_arrays() {
        roundtrip(&doc! {
            "a": [[1, 2], [3]],
            "b": { "c": { "d": [ { "e": 1 } ] } },
        });
    }

    #[test]
    fn malformed_input_is_refused() {
        assert!(decode_document(&[]).is_err());
        assert!(decode_document(&[1, 0, 0, 0]).is_err());
        // A length that runs past the buffer.
        assert!(decode_document(&[99, 0, 0, 0, 0]).is_err());
    }
}
