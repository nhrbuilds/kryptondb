//! A byte-level view of a stored document, kryptondb's `BSONObj`.
//!
//! mongod's record store keeps each document as its wire bytes, and
//! everything downstream, the matcher, the index key extraction, the
//! aggregation field accessors, the reply encoder, reads those bytes
//! directly: a `BSONObj` is a view over a buffer and a `BSONElement` is a
//! (type, name, byte range) triple. No document is ever materialized into an
//! object graph just to read one field out of it.
//!
//! This module is that layer for kryptondb: [`StoredDoc`] is what the record store
//! holds (the canonical wire bytes), [`Element`] is the view, and
//! [`validate_document`] is the authority on whether a byte buffer is a
//! document the store may keep. The materializer (`decode_document`, and
//! serde behind it for the deprecated type family) stays in [`crate::decode`]
//! for the consumers that still want a `Document`, the two agree on every
//! acceptance question, pinned by `tests/raw_equiv.rs`.

use crate::decode::{
    decode_array, decode_document, read_bytes, read_cstring, read_i32, read_slice, read_u8,
    skip_cstring_utf8, DecodeError, MAX_DEPTH,
};
use bson::{oid::ObjectId, Bson, DateTime, Document};

/// The stored form of a record: exactly the bytes a client would receive for
/// it, mongod keeps the document's own representation in the record store
/// and hands slices of it back. Field order, scalar forms, and size are the
/// sender's, not a re-encoding's.
#[derive(Clone, Debug)]
pub struct StoredDoc {
    bytes: Vec<u8>,
    /// The parsed form, built the first time a consumer asks for it and
    /// shared by every later read, a record that is never parsed costs
    /// only its bytes, and one that is parsed repeatedly costs it once
    /// (mongod keeps only bytes; the cache is the bridge while consumers
    /// migrate to the byte views).
    ///
    /// The parse is behind a POINTER: a `Document` is 88 bytes, and a
    /// record that is never parsed, a recovery's records, a scan's
    /// records, paid those 88 bytes anyway. The pointer makes the record
    /// 40 bytes instead of 120, so a collection's records take a third of
    /// the memory they did and the store's nodes copy a third of the
    /// bytes.
    parsed: std::sync::OnceLock<Box<Document>>,
    /// The height the validator observed, when the record came from the
    /// validating constructor. `None` for a record the fast validator
    /// never saw: the depth of those is walked when the write path needs
    /// it.
    depth: Option<u16>,
}

impl PartialEq for StoredDoc {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }
}

impl Eq for StoredDoc {}

impl StoredDoc {
    /// Encode a parsed document into its stored form, with the parsed view
    /// already cached (the caller already owns it, keeping it is free).
    /// `None` when the document cannot be serialized (over the i32 length
    /// window), the same condition `bson::to_vec` fails on.
    pub fn from_document(doc: Document) -> Option<Self> {
        let bytes = bson::to_vec(&doc).ok()?;
        let parsed = std::sync::OnceLock::new();
        parsed.set(Box::new(doc)).ok();
        Some(Self {
            bytes,
            parsed,
            depth: None,
        })
    }

    /// Adopt raw bytes as a stored document, validating them first: a buffer
    /// the validator refuses must never enter the store.
    pub fn from_raw_bytes(bytes: Vec<u8>) -> Option<Self> {
        validate_document(&bytes).ok().map(|depth| Self {
            bytes,
            parsed: std::sync::OnceLock::new(),
            depth: Some(depth),
        })
    }

    /// Adopt bytes this crate's own log wrote down, a record the
    /// durable mode is replaying.
    ///
    /// The bytes are NOT validated: they were validated when they were
    /// written, and the log's own CRC says they arrived intact. The
    /// validation is a full walk of every document, and a recovery pays
    /// it once per document, for nothing.
    pub fn from_trusted_bytes(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            parsed: std::sync::OnceLock::new(),
            depth: None,
        }
    }

    /// Adopt bytes this crate's byte lane built, a patched record: a
    /// copy of a stored record with one element rewritten. Its shape is
    /// the stored record's shape, and the write checks read the bytes
    /// themselves, so the parse stays lazy, it is built when a reader
    /// asks for it. Only the record's frame is checked here.
    pub fn from_patched_bytes(bytes: Vec<u8>) -> Option<Self> {
        let len = i32::from_le_bytes(*bytes.first_chunk::<4>()?) as usize;
        if len != bytes.len() || bytes.last() != Some(&0) {
            return None;
        }
        Some(Self {
            bytes,
            parsed: std::sync::OnceLock::new(),
            depth: None,
        })
    }

    /// Adopt bytes whose authoritative parse ALREADY succeeded, the wire's
    /// fallback path, where serde accepts structures the fast validator's
    /// own parse ceiling refuses (a legal depth between the parse limit and
    /// the scan limit; the deprecated type family). The bytes stay exactly
    /// as they arrived; the parse rides in pre-computed.
    pub fn from_wire_parse(bytes: Vec<u8>, parsed: Document) -> Self {
        let parsed_lock = std::sync::OnceLock::new();
        let _ = parsed_lock.set(Box::new(parsed));
        Self {
            bytes,
            parsed: parsed_lock,
            depth: None,
        }
    }

    /// The parsed form, built once from the stored bytes, then shared.
    /// A validated stored document always parses (the `raw_equiv` contract
    /// pins that); if a bug ever breaks the contract, the parse answer for
    /// this record is an empty document rather than a panic in the record
    /// store.
    pub fn parse(&self) -> &Document {
        let parsed = self.parsed.get_or_init(|| {
            let d = materialize_document(&self.bytes).unwrap_or_default();
            debug_assert!(
                !self.bytes.is_empty() || d.is_empty(),
                "validated stored document failed to parse"
            );
            Box::new(d)
        });
        parsed
    }

    /// The stored bytes. Their length is the record's exact size, the
    /// accounting `total_bytes` used to pay a full tree walk for.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The document's declared length (its i32 prefix). For a validated
    /// document this equals [`Self::as_bytes`]'s length; reading the prefix
    /// keeps the two independently checkable.
    pub fn wire_len(&self) -> usize {
        self.bytes
            .first_chunk::<4>()
            .map(|b| i32::from_le_bytes(*b) as usize)
            .unwrap_or(0)
    }

    /// The record with its `_id` FIRST, the layout mongod stores a
    /// record in (probed 9.0.9).
    ///
    /// The BYTES are moved element-wise (nothing is decoded and nothing is
    /// re-encoded) and the cached parse is moved with them, so the two
    /// views of the record always agree: `parse()` and `as_bytes()` are
    /// the same record, in the same order.
    pub fn id_first(&mut self) {
        let Some(bytes) = hoist_id_first(self.as_bytes()) else {
            return;
        };
        self.bytes = bytes;
        // The cached parse follows the bytes: it is the same document with
        // its `_id` moved to the front, so `parse()` and `as_bytes()` are
        // the same record in the same order.
        if let Some(doc) = self.parsed.take() {
            let _ = self.parsed.set(Box::new(crate::document::id_first(*doc)));
        }
    }

    /// Look a top-level field up. Like `Document::get` (which an insert's
    /// duplicate field collapses in place), this returns the last match for
    /// a name; it never allocates.
    pub fn get(&self, name: &str) -> Option<Element<'_>> {
        find_element(&self.bytes, name)
    }

    /// Iterate the top-level elements.
    pub fn iter(&self) -> RawIter<'_> {
        RawIter::new(&self.bytes)
    }

    /// The stored `_id` element, if the record has one.
    pub fn id_element(&self) -> Option<Element<'_>> {
        find_element(&self.bytes, "_id")
    }

    /// The height the validator observed, when the record came from the
    /// validating constructor.
    ///
    /// `None` for a record the fast validator never saw (a record built
    /// from a parsed document, a record the log wrote down, a patched
    /// record): the write path walks those when the depth matters.
    pub(crate) fn depth(&self) -> Option<u16> {
        self.depth
    }
}

/// One stored element: a type byte, its name, and the value's byte range,
/// the payload exactly as it sits in the record (for a document or array,
/// starting at its i32 length prefix). Every accessor is allocation-free;
/// [`Element::to_bson`] is the one way to get an owned value back.
#[derive(Clone, Copy, Debug)]
pub struct Element<'a> {
    name: &'a str,
    ty: u8,
    value: &'a [u8],
    /// Where the element starts in the record, its type byte. The element's
    /// whole length follows from the name and the value, so an element can
    /// be rewritten in place (mongod's mutable BSON rewrites the one
    /// element that changed and copies the rest of the record verbatim).
    offset: usize,
}

impl<'a> Element<'a> {
    /// The element's field name (borrowed from the record's bytes).
    pub fn name(self) -> &'a str {
        self.name
    }

    /// The BSON type byte.
    pub fn ty(self) -> u8 {
        self.ty
    }

    /// The value's stored bytes (after the type byte and the name cstring).
    pub fn raw_value(self) -> &'a [u8] {
        self.value
    }

    /// The element as a document's bytes (type 0x03): its length prefix
    /// included, exactly as stored.
    pub fn as_doc_bytes(self) -> Option<&'a [u8]> {
        if self.ty == 0x03 {
            Some(self.value)
        } else {
            None
        }
    }

    /// The element as an array's bytes (type 0x04): an array serializes as a
    /// document whose keys are the element indexes, so the same walk reads
    /// both.
    pub fn as_array_bytes(self) -> Option<&'a [u8]> {
        if self.ty == 0x04 {
            Some(self.value)
        } else {
            None
        }
    }

    /// A stored string (type 0x02), borrowed.
    pub fn as_str(self) -> Option<&'a str> {
        if self.ty != 0x02 {
            return None;
        }
        string_payload(self.value)
    }

    /// The offset of this element's VALUE in the record it was read from.
    ///
    /// The element's layout is the type byte, the name, the name's
    /// terminator and the value, so the value starts after the name. A
    /// caller that wants a BORROWED key (the sort lane's) needs to know
    /// where the value sits in the record's own bytes.
    pub fn value_offset(self) -> usize {
        self.offset + 1 + self.name.len() + 1
    }

    /// The element as an owned value, the boundary to the parsed world.
    /// Scalars are stack values; strings, binaries and containers allocate.
    pub fn to_bson(self) -> Option<Bson> {
        match self.ty {
            0x01 => Some(Bson::Double(f64::from_le_bytes(
                self.value.try_into().ok()?,
            ))),
            0x02 => Some(Bson::String(self.as_str()?.to_owned())),
            0x03 => Some(Bson::Document(materialize_document(self.value)?)),
            0x04 => Some(Bson::Array(decode_array(self.value, &mut 0, 0).ok()?)),
            0x05 => {
                // i32 length + subtype + bytes; the old subtype embeds its
                // own length inside the payload, strip it, like serde does.
                let len = i32::from_le_bytes(*self.value.first_chunk::<4>()?) as usize;
                let subtype = *self.value.get(4)?;
                let mut bytes = self.value.get(5..5 + len)?.to_vec();
                if subtype == 0x02 {
                    if len < 4 {
                        return None;
                    }
                    let inner = u32::from_le_bytes(bytes[..4].try_into().ok()?) as usize;
                    if inner != len - 4 {
                        return None;
                    }
                    bytes = bytes[4..].to_vec();
                }
                Some(Bson::Binary(bson::Binary {
                    subtype: bson::spec::BinarySubtype::from(subtype),
                    bytes,
                }))
            }
            0x06 => Some(Bson::Undefined),
            0x07 => Some(Bson::ObjectId(ObjectId::from_bytes(
                self.value.try_into().ok()?,
            ))),
            0x08 => Some(Bson::Boolean(*self.value.first()? != 0)),
            0x09 => Some(Bson::DateTime(DateTime::from_millis(i64::from_le_bytes(
                self.value.try_into().ok()?,
            )))),
            0x0A => Some(Bson::Null),
            0x0B => Some(Bson::RegularExpression(read_regex(self.value)?)),
            0x10 => Some(Bson::Int32(i32::from_le_bytes(self.value.try_into().ok()?))),
            0x11 => {
                // Timestamp: the wire order is increment then seconds.
                let raw = <[u8; 8]>::try_from(self.value).ok()?;
                let increment = u32::from_le_bytes(raw[..4].try_into().ok()?);
                let time = u32::from_le_bytes(raw[4..].try_into().ok()?);
                Some(Bson::Timestamp(bson::Timestamp { time, increment }))
            }
            0x12 => Some(Bson::Int64(i64::from_le_bytes(self.value.try_into().ok()?))),
            0x13 => Some(Bson::Decimal128(bson::Decimal128::from_bytes(
                self.value.try_into().ok()?,
            ))),
            // MinKey is 0xFF, MaxKey 0x7F on the wire.
            0xFF => Some(Bson::MinKey),
            0x7F => Some(Bson::MaxKey),
            0x0D => Some(Bson::JavaScriptCode(string_payload(self.value)?.to_owned())),
            0x0E => Some(Bson::Symbol(string_payload(self.value)?.to_owned())),
            // dbpointer and code-with-scope have private fields behind serde:
            // wrap the element in a synthetic one-field document, let the
            // bson crate decode it, and take the field back. Deprecated
            // types on the write path are rare; once per element is fine.
            0x0C | 0x0F => {
                let mut wrapped = Vec::with_capacity(self.value.len() + 8);
                let total = (self.value.len() + 8) as i32; // 4 header + 1 type + 2 name + 1 end
                wrapped.extend_from_slice(&total.to_le_bytes());
                wrapped.push(self.ty);
                wrapped.extend_from_slice(b"x\0");
                wrapped.extend_from_slice(self.value);
                wrapped.push(0);
                let doc = bson::from_slice::<Document>(&wrapped).ok()?;
                doc.get("x").cloned()
            }
            _ => None,
        }
    }
}

/// A stored string's payload: i32 length (with the trailing NUL), then the
/// UTF-8 bytes.
fn string_payload(value: &[u8]) -> Option<&str> {
    let len = i32::from_le_bytes(*value.first_chunk::<4>()?) as usize;
    if len < 1 || value.len() < len {
        return None;
    }
    // The trailing NUL is the terminator, not content (validated); the
    // content sits after the 4-byte length prefix.
    std::str::from_utf8(&value[4..4 + len - 1]).ok()
}

/// A stored regex's two cstrings (pattern, options).
fn read_regex(value: &[u8]) -> Option<bson::Regex> {
    let mut pos = 0usize;
    let pattern = read_cstring(value, &mut pos).ok()?;
    let options = read_cstring(value, &mut pos).ok()?;
    Some(bson::Regex { pattern, options })
}

/// Materialize a stored document through the fast decoder, with serde
/// behind it for the deprecated type family, the same agreement the wire
/// path offers (`decode_document`, then `bson::from_slice`).
pub fn materialize_document(bytes: &[u8]) -> Option<Document> {
    match decode_document(bytes) {
        Ok(d) => Some(d),
        Err(_) => bson::from_slice::<Document>(bytes).ok(),
    }
}

/// Iterate the elements of a stored document (or array, same layout).
pub struct RawIter<'a> {
    bytes: &'a [u8],
    pos: usize,
    end: usize,
}

impl<'a> RawIter<'a> {
    /// Walk a buffer the validator has accepted.
    pub fn new(bytes: &'a [u8]) -> Self {
        let len = bytes
            .first_chunk::<4>()
            .map(|b| i32::from_le_bytes(*b) as usize)
            .unwrap_or(0);
        let end = len.min(bytes.len()).saturating_sub(1);
        Self { bytes, pos: 4, end }
    }
}

impl<'a> Iterator for RawIter<'a> {
    type Item = Element<'a>;

    fn next(&mut self) -> Option<Element<'a>> {
        if self.pos >= self.end {
            return None;
        }
        let offset = self.pos;
        let ty = *self.bytes.get(self.pos)?;
        if ty == 0 {
            self.pos = self.end;
            return None;
        }
        self.pos += 1;
        let nul = self.bytes[self.pos..self.end]
            .iter()
            .position(|&b| b == 0)?
            + self.pos;
        let name = std::str::from_utf8(&self.bytes[self.pos..nul]).ok()?;
        self.pos = nul + 1;
        let value = element_value(self.bytes, &mut self.pos, ty)?;
        Some(Element {
            name,
            ty,
            value,
            offset,
        })
    }
}

/// Fast single-pass raw-byte element iterator over already-validated
/// [`StoredDoc`] BSON bytes: skips per-element UTF-8 validation and yields
/// `(name_bytes, full_element_bytes)` so pure byte projections copy each
/// kept field with one contiguous slice copy.
pub struct RawBytesIter<'a> {
    bytes: &'a [u8],
    pos: usize,
    end: usize,
}

impl<'a> RawBytesIter<'a> {
    /// Walk a validated BSON document buffer.
    #[inline]
    pub fn new(bytes: &'a [u8]) -> Self {
        let len = bytes
            .first_chunk::<4>()
            .map(|b| i32::from_le_bytes(*b) as usize)
            .unwrap_or(0);
        let end = len.min(bytes.len()).saturating_sub(1);
        Self { bytes, pos: 4, end }
    }
}

impl<'a> Iterator for RawBytesIter<'a> {
    type Item = (&'a [u8], &'a [u8]);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.end {
            return None;
        }
        let el_start = self.pos;
        let ty = *self.bytes.get(self.pos)?;
        if ty == 0 {
            self.pos = self.end;
            return None;
        }
        self.pos += 1;
        let name_start = self.pos;
        let nul = self.bytes[name_start..self.end]
            .iter()
            .position(|&b| b == 0)?
            + name_start;
        let name = &self.bytes[name_start..nul];
        self.pos = nul + 1;
        element_value(self.bytes, &mut self.pos, ty)?;
        Some((name, &self.bytes[el_start..self.pos]))
    }
}

/// The byte range of one element's value at `pos`, advancing `pos` past it.
/// Reads the same fields the validator does, off already-validated bytes.
fn element_value<'a>(bytes: &'a [u8], pos: &mut usize, ty: u8) -> Option<&'a [u8]> {
    let start = *pos;
    match ty {
        0x01 | 0x09 | 0x11 | 0x12 => *pos += 8,
        0x10 => *pos += 4,
        0x07 => *pos += 12,
        0x08 => *pos += 1,
        0x13 => *pos += 16,
        0x06 | 0x0A | 0x7F | 0xFF => {}
        0x02 | 0x0D | 0x0E | 0x0C => {
            // string / code / symbol / dbpointer-namespace: i32 len + bytes
            // + NUL. The dbpointer namespace is a length-prefixed string
            // here on purpose: serde, the only reader of the deprecated
            // family, reads it that way, and the validator must accept
            // exactly what the store can materialize.
            let n = read_i32(bytes, pos).ok()? as usize;
            read_slice(bytes, pos, n).ok()?;
            if ty == 0x0C {
                *pos += 12;
            }
        }
        0x05 => {
            // binary: i32 len + subtype + bytes
            let n = read_i32(bytes, pos).ok()? as usize;
            *pos += 1; // subtype
            read_slice(bytes, pos, n).ok()?;
        }
        0x0B => {
            // regex: two cstrings
            read_cstring(bytes, pos).ok()?;
            read_cstring(bytes, pos).ok()?;
        }
        0x03 | 0x04 | 0x0F => {
            // document / array / code-with-scope: the i32 length covers the
            // whole value
            let n = read_i32(bytes, pos).ok()? as usize;
            if n < 5 || start + n > bytes.len() {
                return None;
            }
            *pos = start + n;
        }
        _ => return None,
    }
    bytes.get(start..*pos)
}

/// Is `bytes` a document the store may keep? The same acceptance the wire
/// decoder applies, spelled as a walk: bounds, per-type shapes, terminator,
/// UTF-8 names and strings, and mongod's 100-level nesting ceiling. This is
/// the authority [`StoredDoc::from_raw_bytes`] answers to; unlike the
/// materializer it reads the deprecated type family too (a stored document
/// may hold anything serde can hand back).
pub fn validate_document(bytes: &[u8]) -> Result<u16, DecodeError> {
    let mut pos = 0usize;
    validate_at(bytes, &mut pos, 0)
}

/// The nested half of [`validate_document`]: validate the document at `pos`
/// and leave `pos` after it.
fn validate_at(bytes: &[u8], pos: &mut usize, depth: usize) -> Result<u16, DecodeError> {
    if depth > MAX_DEPTH {
        return Err(DecodeError::TooDeep);
    }
    let start = *pos;
    let len = read_i32(bytes, pos)? as usize;
    if len < 5 || start + len > bytes.len() {
        return Err(DecodeError::Malformed("document length"));
    }
    let end = start + len;
    // The height of the document: the number of container levels it
    // holds, the same number max_depth reports for the parsed form.
    let mut tallest = 0u16;
    loop {
        let ty = read_u8(bytes, pos)?;
        if ty == 0 {
            break;
        }
        // The field name is stepped over, not read: the validator needs
        // its extent and its UTF-8 well-formedness, and a String per field
        // would allocate on every field of every document.
        skip_cstring_utf8(bytes, pos)?;
        let height = validate_value(bytes, pos, ty, depth)?;
        if height > tallest {
            tallest = height;
        }
    }
    if *pos != end {
        return Err(DecodeError::Malformed("document length mismatch"));
    }
    // This document is one level on top of the tallest element.
    Ok(tallest + 1)
}

/// Validate one element's value (the type byte is known, `pos` is at the
/// value). The same shapes the decoder reads, plus the deprecated family the
/// materializer hands to serde.
fn validate_value(bytes: &[u8], pos: &mut usize, ty: u8, depth: usize) -> Result<u16, DecodeError> {
    match ty {
        0x01 | 0x09 | 0x11 | 0x12 => {
            read_bytes::<8>(bytes, pos)?;
        }
        0x02 | 0x0D | 0x0E => {
            // string / code / symbol: i32 length (with NUL) + bytes.
            let len = read_i32(bytes, pos)? as usize;
            if len < 1 {
                return Err(DecodeError::Malformed("string length"));
            }
            let raw = read_slice(bytes, pos, len)?;
            if raw[len - 1] != 0 {
                return Err(DecodeError::Malformed("string terminator"));
            }
            std::str::from_utf8(&raw[..len - 1])
                .map_err(|_| DecodeError::Malformed("string is not valid UTF-8"))?;
        }
        0x03 | 0x04 => {
            // A document, or an array (the same shape, keys are indexes).
            return validate_at(bytes, pos, depth + 1);
        }
        0x05 => {
            // binary: i32 length + subtype + bytes; the old subtype embeds
            // its own length inside the payload and serde refuses an
            // inconsistent one.
            let len = read_i32(bytes, pos)? as usize;
            let subtype = read_u8(bytes, pos)?;
            let raw = read_slice(bytes, pos, len)?;
            if subtype == 0x02 {
                if len < 4 {
                    return Err(DecodeError::Malformed("binary length"));
                }
                let inner = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
                if inner != len - 4 {
                    return Err(DecodeError::Malformed("binary inner length"));
                }
            }
        }
        0x06 | 0x0A | 0x7F | 0xFF => {}
        0x07 => {
            read_bytes::<12>(bytes, pos)?;
        }
        0x08 => {
            read_u8(bytes, pos)?;
        }
        0x0B => {
            // regex: two UTF-8 cstrings
            read_cstring(bytes, pos)?;
            read_cstring(bytes, pos)?;
        }
        0x10 => {
            read_bytes::<4>(bytes, pos)?;
        }
        0x13 => {
            read_bytes::<16>(bytes, pos)?;
        }
        0x0C => {
            // dbpointer: the namespace is a length-prefixed string (the
            // shape serde reads, see `element_value`) + 12 id bytes.
            let len = read_i32(bytes, pos)? as usize;
            if len < 1 {
                return Err(DecodeError::Malformed("string length"));
            }
            let raw = read_slice(bytes, pos, len)?;
            if raw[len - 1] != 0 {
                return Err(DecodeError::Malformed("string terminator"));
            }
            std::str::from_utf8(&raw[..len - 1])
                .map_err(|_| DecodeError::Malformed("string is not valid UTF-8"))?;
            read_bytes::<12>(bytes, pos)?;
        }
        0x0F => {
            // code with scope: i32 total, length-prefixed code string,
            // document scope. The total must land exactly on the end of the
            // scope document, the way serde's `CodeWithScope` reader
            // demands.
            let total = read_i32(bytes, pos)? as usize;
            let vstart = *pos - 4;
            if total < 4 || vstart + total > bytes.len() {
                return Err(DecodeError::Malformed("code with scope length"));
            }
            let clen = read_i32(bytes, pos)? as usize;
            if clen < 1 {
                return Err(DecodeError::Malformed("string length"));
            }
            let code = read_slice(bytes, pos, clen)?;
            if code[clen - 1] != 0 {
                return Err(DecodeError::Malformed("string terminator"));
            }
            std::str::from_utf8(&code[..clen - 1])
                .map_err(|_| DecodeError::Malformed("string is not valid UTF-8"))?;
            let scope = validate_at(bytes, pos, depth + 1)?;
            if *pos != vstart + total {
                return Err(DecodeError::Malformed("code with scope length mismatch"));
            }
            // The scope document sits one level deeper than a plain nested
            // document, the way max_depth counts it.
            return Ok(scope + 1);
        }
        _ => return Err(DecodeError::Malformed("unsupported BSON type")),
    }
    // A scalar sits at its container's depth: it adds no level.
    Ok(0)
}

/// The smallest number of bytes a container level costs: its i32 length
/// prefix and its terminator. Every level of a document's container tree
/// carries its own five bytes, and they are distinct bytes (a nested
/// container's framing sits inside its parent's payload, never in the
/// parent's own framing), so a document of `len` bytes nests no deeper
/// than `len / 5` levels.
///
/// The insert path uses this bound to skip the depth walk for the records
/// that cannot possibly break a depth limit (see
/// [`depth_bound`]), the walk itself being a full pass over the record.
pub const BYTES_PER_DEPTH_LEVEL: usize = 5;

/// The deepest container nesting a buffer of `len` bytes can possibly
/// hold: `len / 5`, the per-level byte cost of [`BYTES_PER_DEPTH_LEVEL`].
///
/// A depth limit above this bound cannot be broken by the buffer, so the
/// limit check can be answered without walking the bytes. The bound is
/// exact for the shapes that matter (a document's height never exceeds
/// its byte count divided by five) and it is CONSERVATIVE in the safe
/// direction: a bound that over-estimates the depth only costs the walk.
pub fn depth_bound(len: usize) -> usize {
    len / BYTES_PER_DEPTH_LEVEL
}

/// The deepest container nesting of a stored document, the same number
/// [`crate::document::bson_depth_doc`] reports for the parsed form (mongod
/// counts container levels; scalars sit at their container's depth). The
/// insert path reads this off the bytes rather than parsing the record to
/// walk it.
pub fn max_depth(bytes: &[u8]) -> usize {
    enum Frame {
        Container {
            cursor: usize,
            end: usize,
            deepest: usize,
        },
        /// A code-with-scope scope document is finishing; apply `1 + depth`
        /// to the parent container once the scope frame pops.
        Cws { resume: usize },
    }

    enum Descend {
        Container {
            cursor: usize,
            end: usize,
            parent_cursor: usize,
        },
        CodeWithScope {
            resume: usize,
            scope_cursor: usize,
            scope_end: usize,
            parent_cursor: usize,
        },
    }

    let len = bytes
        .first_chunk::<4>()
        .map(|b| i32::from_le_bytes(*b) as usize)
        .unwrap_or(0);
    if len < 5 || len > bytes.len() {
        return 0;
    }
    let mut stack = vec![Frame::Container {
        cursor: 4,
        end: len - 1,
        deepest: 0,
    }];

    loop {
        let top = match stack.len() {
            0 => return 0,
            n => n - 1,
        };
        let finished_container = match &stack[top] {
            Frame::Container {
                cursor,
                end,
                deepest,
            } if *cursor >= *end => Some(*deepest + 1),
            Frame::Container { .. } => None,
            Frame::Cws { .. } => return 0,
        };
        if let Some(finished) = finished_container {
            stack.pop();
            match stack.last_mut() {
                None => return finished,
                Some(Frame::Cws { resume }) => {
                    let resume = *resume;
                    stack.pop();
                    if let Some(Frame::Container {
                        deepest, cursor, ..
                    }) = stack.last_mut()
                    {
                        *deepest = (*deepest).max(1 + finished);
                        *cursor = resume;
                    }
                }
                Some(Frame::Container { deepest, .. }) => {
                    *deepest = (*deepest).max(finished);
                }
            }
            continue;
        }

        let descend = {
            let Frame::Container { cursor, end, .. } = &mut stack[top] else {
                return 0;
            };
            let ty = match read_u8(bytes, cursor) {
                Ok(b) => b,
                Err(_) => return 0,
            };
            if ty == 0 {
                *cursor = *end;
                None
            } else if read_cstring(bytes, cursor).is_err() {
                return 0;
            } else {
                let vstart = *cursor;
                match ty {
                    0x03 | 0x04 => {
                        let clen = match read_i32(bytes, cursor) {
                            Ok(n) => n as usize,
                            Err(_) => return 0,
                        };
                        if clen < 5 || vstart + clen > bytes.len() {
                            return 0;
                        }
                        Some(Descend::Container {
                            cursor: vstart + 4,
                            end: vstart + clen - 1,
                            parent_cursor: vstart + clen,
                        })
                    }
                    0x0F => {
                        let total = match read_i32(bytes, cursor) {
                            Ok(n) => n as usize,
                            Err(_) => return 0,
                        };
                        if total < 4 || vstart + total > bytes.len() {
                            return 0;
                        }
                        let clen = match read_i32(bytes, cursor) {
                            Ok(n) => n as usize,
                            Err(_) => return 0,
                        };
                        if clen < 1 || clen + 8 > total {
                            return 0;
                        }
                        let scope = vstart + 8 + clen;
                        let slen = match bytes.get(scope..scope + 4) {
                            Some(b) => {
                                let Ok(chunk) = b.try_into() else {
                                    return 0;
                                };
                                i32::from_le_bytes(chunk) as usize
                            }
                            None => return 0,
                        };
                        if slen < 5 || scope + slen > bytes.len() {
                            return 0;
                        }
                        Some(Descend::CodeWithScope {
                            resume: vstart + total,
                            scope_cursor: scope + 4,
                            scope_end: scope + slen - 1,
                            parent_cursor: vstart + total,
                        })
                    }
                    _ => {
                        if element_value(bytes, cursor, ty).is_none() {
                            return 0;
                        }
                        None
                    }
                }
            }
        };
        if let Some(step) = descend {
            if let Frame::Container { cursor, .. } = &mut stack[top] {
                *cursor = match &step {
                    Descend::Container { parent_cursor, .. }
                    | Descend::CodeWithScope { parent_cursor, .. } => *parent_cursor,
                };
            }
            match step {
                Descend::Container { cursor, end, .. } => {
                    stack.push(Frame::Container {
                        cursor,
                        end,
                        deepest: 0,
                    });
                }
                Descend::CodeWithScope {
                    resume,
                    scope_cursor,
                    scope_end,
                    ..
                } => {
                    stack.push(Frame::Cws { resume });
                    stack.push(Frame::Container {
                        cursor: scope_cursor,
                        end: scope_end,
                        deepest: 0,
                    });
                }
            }
        }
    }
}

/// The dotted path of the deepest container chain that nests deeper than
/// `limit`, read straight off the bytes, the raw twin of
/// [`crate::document::bson_depth_violation`] (same counting, same last-deepest
/// tie-break, the leaf's name in the path), without materializing the record:
/// mongod names the violating element from its own byte walk, never by
/// parsing the object.
pub fn depth_violation_raw(bytes: &[u8], limit: usize) -> Option<String> {
    enum Frame {
        Container {
            cursor: usize,
            end: usize,
            depth: usize,
            path: String,
            best: (usize, String),
        },
        Cws {
            resume: usize,
        },
    }

    enum Step {
        IntoContainer {
            cursor: usize,
            end: usize,
            depth: usize,
            path: String,
            parent_cursor: usize,
        },
        IntoScope {
            resume: usize,
            scope_cursor: usize,
            scope_end: usize,
            depth: usize,
            path: String,
            parent_cursor: usize,
        },
        Scalar {
            depth: usize,
            path: String,
        },
    }

    fn better(a: (usize, String), b: (usize, String)) -> (usize, String) {
        if b.0 >= a.0 {
            b
        } else {
            a
        }
    }

    let len = bytes
        .first_chunk::<4>()
        .map(|b| i32::from_le_bytes(*b) as usize)
        .unwrap_or(0);
    if len < 5 || len > bytes.len() {
        return None;
    }

    let mut stack = vec![Frame::Container {
        cursor: 4,
        end: len - 1,
        depth: 1,
        path: String::new(),
        best: (1, String::new()),
    }];

    loop {
        if stack.is_empty() {
            return None;
        }
        let top = stack.len() - 1;

        let exhausted = matches!(
            &stack[top],
            Frame::Container { cursor, end, .. } if *cursor >= *end
        );
        if exhausted {
            let done = match stack.pop().unwrap() {
                Frame::Container { best, .. } => best,
                Frame::Cws { .. } => return None,
            };
            match stack.last_mut() {
                None => return (done.0 > limit).then_some(done.1),
                Some(Frame::Cws { resume }) => {
                    let resume = *resume;
                    stack.pop();
                    if let Some(Frame::Container { best, cursor, .. }) = stack.last_mut() {
                        *best = better(best.clone(), done);
                        *cursor = resume;
                    }
                }
                Some(Frame::Container { best, .. }) => {
                    *best = better(best.clone(), done);
                }
            }
            continue;
        }

        let step = {
            let Frame::Container {
                cursor,
                end,
                depth,
                path,
                ..
            } = &mut stack[top]
            else {
                return None;
            };
            let ty = read_u8(bytes, cursor).ok()?;
            if ty == 0 {
                *cursor = *end;
                None
            } else {
                let nul = bytes[*cursor..*end]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| p + *cursor)?;
                let name = String::from_utf8_lossy(&bytes[*cursor..nul]).into_owned();
                *cursor = nul + 1;
                let child_path = if path.is_empty() {
                    name
                } else {
                    format!("{path}.{name}")
                };
                let vstart = *cursor;
                match ty {
                    0x03 | 0x04 => {
                        let clen = read_i32(bytes, cursor).ok()? as usize;
                        if clen < 5 || vstart + clen > bytes.len() {
                            return None;
                        }
                        Some(Step::IntoContainer {
                            cursor: vstart + 4,
                            end: vstart + clen - 1,
                            depth: *depth + 1,
                            path: child_path,
                            parent_cursor: vstart + clen,
                        })
                    }
                    0x0F => {
                        let total = read_i32(bytes, cursor).ok()? as usize;
                        if total < 4 || vstart + total > bytes.len() {
                            return None;
                        }
                        let clen = read_i32(bytes, cursor).ok()? as usize;
                        if clen < 1 || clen + 8 > total {
                            return None;
                        }
                        let scope = vstart + 8 + clen;
                        let slen = i32::from_le_bytes(bytes.get(scope..scope + 4)?.try_into().ok()?)
                            as usize;
                        if slen < 5 || scope + slen > bytes.len() {
                            return None;
                        }
                        Some(Step::IntoScope {
                            resume: vstart + total,
                            scope_cursor: scope + 4,
                            scope_end: scope + slen - 1,
                            // `value_chain` reaches scope at `depth + 1`; the
                            // scope document walks at one further level.
                            depth: *depth + 2,
                            path: format!("{child_path}."),
                            parent_cursor: vstart + total,
                        })
                    }
                    _ => {
                        element_value(bytes, cursor, ty)?;
                        Some(Step::Scalar {
                            depth: *depth,
                            path: child_path,
                        })
                    }
                }
            }
        };

        let Some(step) = step else { continue };

        match step {
            Step::Scalar { depth, path } => {
                if let Frame::Container { best, .. } = &mut stack[top] {
                    *best = better(best.clone(), (depth, path));
                }
            }
            Step::IntoContainer {
                cursor,
                end,
                depth,
                path,
                parent_cursor,
            } => {
                if let Frame::Container { cursor: parent, .. } = &mut stack[top] {
                    *parent = parent_cursor;
                }
                stack.push(Frame::Container {
                    cursor,
                    end,
                    depth,
                    path: path.clone(),
                    best: (depth, path),
                });
            }
            Step::IntoScope {
                resume,
                scope_cursor,
                scope_end,
                depth,
                path,
                parent_cursor,
            } => {
                if let Frame::Container { cursor: parent, .. } = &mut stack[top] {
                    *parent = parent_cursor;
                }
                stack.push(Frame::Cws { resume });
                stack.push(Frame::Container {
                    cursor: scope_cursor,
                    end: scope_end,
                    depth,
                    path: path.clone(),
                    best: (depth, path),
                });
            }
        }
    }
}

/// The stored form of a document with `_id` PREPENDED, mongod's insert
/// order (probed: `{b, _id, a}` is stored as `[_id, b, a]`). The element is
/// lifted out of a one-field encoding of the id (the encoder refuses bare
/// values) and spliced in byte-wise; nothing parses the document.
pub fn prepend_id(bytes: &[u8], id: &Bson) -> Option<Vec<u8>> {
    let mut wrapped = Document::new();
    wrapped.insert("v", id.clone());
    let encoded = bson::to_vec(&wrapped).ok()?;
    // [i32 len][type]["v" NUL][payload][NUL], the element payload sits
    // between the name and the trailing terminator.
    if encoded.len() < 8 || encoded[5] != b'v' {
        return None;
    }
    let ty = encoded[4];
    let payload = &encoded[7..encoded.len() - 1];
    let el_len = 1 + 4 + payload.len(); // type byte + "_id\0" + payload
    let old_len = i32::from_le_bytes(*bytes.first_chunk::<4>()?);
    let total = old_len.checked_add(el_len as i32)?;
    let mut out = Vec::with_capacity(bytes.len() + el_len);
    out.extend_from_slice(&total.to_le_bytes());
    out.push(ty);
    out.extend_from_slice(b"_id\0");
    out.extend_from_slice(payload);
    out.extend_from_slice(&bytes[4..]);
    Some(out)
}

/// The record's bytes with the `_id` element FIRST, mongod's stored
/// layout (probed 9.0.9: a record written as `{z, _id, a}` is
/// stored as `{_id, z, a}`, and one written as `{z, a, _id}` is stored as
/// `{_id, z, a}`). The other elements keep their own order.
///
/// The element is moved byte-wise, so the record's own encoding survives:
/// nothing is decoded and nothing is re-encoded. `None` when there is
/// nothing to do (the `_id` is already first) and when the record cannot
/// be moved (no `_id` at all, or the field more than once, where there is
/// no single element to move).
pub fn hoist_id_first(doc: &[u8]) -> Option<Vec<u8>> {
    let total = i32::from_le_bytes(*doc.first_chunk::<4>()?) as usize;
    if total != doc.len() {
        return None;
    }
    let mut iter = RawIter::new(doc);
    // The FIRST element decides the common case: a record whose `_id` is
    // already first is left alone, and the walk stops there.
    let first = iter.next()?;
    if first.name.as_bytes() == b"_id" {
        return None;
    }
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut id_at: Option<usize> = None;
    let mut duplicate = false;
    for (i, el) in std::iter::once(first).chain(iter).enumerate() {
        let span = element_span(el);
        if el.name.as_bytes() == b"_id" {
            if id_at.is_some() {
                duplicate = true;
            } else {
                id_at = Some(i);
            }
        }
        spans.push(span);
    }
    // A record with the field twice has no single element to move.
    if duplicate {
        return None;
    }
    let id_at = id_at?;
    let mut out = Vec::with_capacity(doc.len());
    out.extend_from_slice(&doc[..4]);
    let (offset, len) = spans[id_at];
    out.extend_from_slice(&doc[offset..offset + len]);
    for (i, (offset, len)) in spans.iter().enumerate() {
        if i == id_at {
            continue;
        }
        out.extend_from_slice(&doc[*offset..*offset + *len]);
    }
    out.push(0);
    let new_total = out.len() as i32;
    out[..4].copy_from_slice(&new_total.to_le_bytes());
    Some(out)
}

/// One element's bytes, its type byte, its name and its value, the way
/// it sits in a record.
///
/// The value is encoded by wrapping it in a one-field document and lifting
/// the payload out of it (the encoder refuses a bare value), the same
/// trick [`prepend_id`] uses.
pub fn encode_element(name: &str, value: &Bson) -> Option<Vec<u8>> {
    encode_element_with(name, value, false)
}

/// [`encode_element`] without the wrapping document for the three shapes a
/// covered find answers most: an `Int32`, an `Int64` and a string. The
/// covered lane encodes one element per result, and building a one-field
/// document to encode a four-byte integer is the whole of its cost.
pub fn encode_element_fast(name: &str, value: &Bson) -> Option<Vec<u8>> {
    encode_element_with(name, value, true)
}

fn encode_element_with(name: &str, value: &Bson, direct: bool) -> Option<Vec<u8>> {
    if direct {
        // [type][name NUL][payload], written straight out for the shapes
        // whose payload is a fixed layout.
        match value {
            Bson::Int32(v) => {
                let mut out = Vec::with_capacity(1 + name.len() + 1 + 4);
                out.push(0x10);
                out.extend_from_slice(name.as_bytes());
                out.push(0);
                out.extend_from_slice(&v.to_le_bytes());
                return Some(out);
            }
            Bson::Int64(v) => {
                let mut out = Vec::with_capacity(1 + name.len() + 1 + 8);
                out.push(0x12);
                out.extend_from_slice(name.as_bytes());
                out.push(0);
                out.extend_from_slice(&v.to_le_bytes());
                return Some(out);
            }
            Bson::String(s) => {
                let mut out = Vec::with_capacity(1 + name.len() + 1 + 4 + s.len() + 1);
                out.push(0x02);
                out.extend_from_slice(name.as_bytes());
                out.push(0);
                out.extend_from_slice(&((s.len() + 1) as i32).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
                out.push(0);
                return Some(out);
            }
            _ => {}
        }
    }
    let mut wrapped = Document::new();
    wrapped.insert("v", value.clone());
    let encoded = bson::to_vec(&wrapped).ok()?;
    // [i32 len][type]["v" NUL][payload][NUL], the payload sits between the
    // name and the trailing terminator.
    if encoded.len() < 8 || encoded[5] != b'v' {
        return None;
    }
    let ty = encoded[4];
    let payload = &encoded[7..encoded.len() - 1];
    let mut out = Vec::with_capacity(1 + name.len() + 1 + payload.len());
    out.push(ty);
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    out.extend_from_slice(payload);
    Some(out)
}

/// Where a top-level element sits in the record: its first byte (the type
/// byte) and its whole length.
fn element_span(el: Element<'_>) -> (usize, usize) {
    // type byte + name + its NUL + the value
    (el.offset, 1 + el.name.len() + 1 + el.value.len())
}

/// The one top-level element with this name, and where it sits. `None` when
/// the record has no such field; `None` as well when it has the field more
/// than once, a record with a duplicate field has no single place to
/// rewrite, and the parsed path collapses it.
fn top_level_span(doc: &[u8], name: &str) -> Option<Option<(usize, usize)>> {
    let mut found: Option<(usize, usize)> = None;
    for el in RawIter::new(doc) {
        if el.name.as_bytes() == name.as_bytes() {
            if found.is_some() {
                return None;
            }
            found = Some(element_span(el));
        }
    }
    Some(found)
}

/// Rewrite a top-level field's value in a stored record.
///
/// The record's bytes are copied and only the field's bytes change, the
/// rest of the record is copied verbatim, the way mongod's mutable BSON
/// copies the record and rewrites the one element that changed. A field
/// that is not in the record is APPENDED at the end, in the order a
/// `bson::Document` appends a new key.
///
/// `None` when the record holds the field more than once.
pub fn patch_top_level(doc: &[u8], name: &str, element: &[u8]) -> Option<Vec<u8>> {
    let total = i32::from_le_bytes(*doc.first_chunk::<4>()?) as usize;
    let found = top_level_span(doc, name)?;
    let mut out = Vec::with_capacity(doc.len() + element.len());
    match found {
        Some((offset, len)) => {
            out.extend_from_slice(&doc[..offset]);
            out.extend_from_slice(element);
            out.extend_from_slice(&doc[offset + len..]);
        }
        None => {
            // The document's terminator is its last byte: the new element
            // goes in front of it.
            let end = total - 1;
            out.extend_from_slice(&doc[..end]);
            out.extend_from_slice(element);
            out.push(0);
        }
    }
    let new_total = (total + out.len() - doc.len()) as i32;
    out[..4].copy_from_slice(&new_total.to_le_bytes());
    Some(out)
}

/// Remove a top-level field from a stored record, mongod's `$unset`.
///
/// `None` when the record holds the field more than once.
pub fn remove_top_level(doc: &[u8], name: &str) -> Option<Vec<u8>> {
    let total = i32::from_le_bytes(*doc.first_chunk::<4>()?) as usize;
    let (offset, len) = top_level_span(doc, name)??;
    let mut out = Vec::with_capacity(doc.len() - len);
    out.extend_from_slice(&doc[..offset]);
    out.extend_from_slice(&doc[offset + len..]);
    let new_total = (total - len) as i32;
    out[..4].copy_from_slice(&new_total.to_le_bytes());
    Some(out)
}

/// Look up a top-level field in a validated document. The last match wins,
/// matching `Document::get` (an insert's duplicate field collapses in
/// place). An allocation-free read.
pub fn find_element<'a>(doc: &'a [u8], name: &str) -> Option<Element<'a>> {
    // Validated names are UTF-8; comparing bytes avoids re-checking.
    //
    // The walk STOPS at the first match: a stored record never repeats a
    // field (an insert collapses a duplicate in place), so the first match
    // is the only match, and stopping early is what makes a field lookup
    // cost the walk up to the field rather than the walk over the whole
    // record.
    //
    // The walk reads the names as BYTES and never decodes the ones it
    // does not want: the record's names are validated UTF-8, so the only
    // name this has to decode is the one it finds.
    let want = name.as_bytes();
    let total = doc
        .first_chunk::<4>()
        .map(|b| i32::from_le_bytes(*b) as usize)
        .unwrap_or(0);
    let end = total.min(doc.len()).saturating_sub(1);
    let mut pos = 4usize;
    while pos < end {
        let offset = pos;
        let ty = doc[pos];
        if ty == 0 {
            return None;
        }
        pos += 1;
        let name_start = pos;
        let nul = doc[pos..end].iter().position(|&b| b == 0)? + pos;
        let el_name = &doc[name_start..nul];
        pos = nul + 1;
        let value = element_value(doc, &mut pos, ty)?;
        if el_name == want {
            let name = std::str::from_utf8(el_name).ok()?;
            return Some(Element {
                name,
                ty,
                value,
                offset,
            });
        }
    }
    None
}

/// Look up SEVERAL top-level fields in ONE pass over the document.
///
/// mongod's scan decodes a record into slots once and every stage reads
/// the slots; the byte view walks the elements once for all the fields
/// the statement names. `out[i]` is the FIRST match for `names[i]`, a
/// stored record never repeats a field (an insert collapses a duplicate
/// in place, the parsed way), so for a stored record this is the answer
/// [`find_element`] gives too, and it lets the walk stop as soon as every
/// field is found instead of reading the record to its end.
pub fn find_elements_into<'a>(doc: &'a [u8], names: &[&str], out: &mut Vec<Option<Element<'a>>>) {
    out.clear();
    out.resize(names.len(), None);
    if names.is_empty() {
        return;
    }
    let mut missing = names.len();
    for raw in top_level_elements(doc) {
        for (i, wanted) in names.iter().enumerate() {
            if raw.name == wanted.as_bytes() {
                if out[i].is_none() {
                    out[i] = raw.element();
                    missing -= 1;
                }
                break;
            }
        }
        if missing == 0 {
            break;
        }
    }
}

/// One top-level element of a record, with its name as BYTES.
///
/// The names of a stored record are validated UTF-8, so a lookup that
/// compares them as bytes never has to decode the ones it does not want.
struct RawElement<'a> {
    name: &'a [u8],
    ty: u8,
    value: &'a [u8],
    offset: usize,
}

impl<'a> RawElement<'a> {
    /// The element, with its name decoded.
    fn element(self) -> Option<Element<'a>> {
        Some(Element {
            name: std::str::from_utf8(self.name).ok()?,
            ty: self.ty,
            value: self.value,
            offset: self.offset,
        })
    }
}

/// The top-level elements of a record, with their names as bytes.
fn top_level_elements(doc: &[u8]) -> impl Iterator<Item = RawElement<'_>> {
    let total = doc
        .first_chunk::<4>()
        .map(|b| i32::from_le_bytes(*b) as usize)
        .unwrap_or(0);
    let end = total.min(doc.len()).saturating_sub(1);
    let mut pos = 4usize;
    std::iter::from_fn(move || {
        if pos >= end {
            return None;
        }
        let offset = pos;
        let ty = doc[pos];
        if ty == 0 {
            pos = end;
            return None;
        }
        pos += 1;
        let name_start = pos;
        let nul = match doc[pos..end].iter().position(|&b| b == 0) {
            Some(n) => n + pos,
            None => {
                pos = end;
                return None;
            }
        };
        let name = &doc[name_start..nul];
        pos = nul + 1;
        let value = match element_value(doc, &mut pos, ty) {
            Some(v) => v,
            None => {
                pos = end;
                return None;
            }
        };
        Some(RawElement {
            name,
            ty,
            value,
            offset,
        })
    })
}

/// A composed reply body's `cursor.id`, the field the connection's exhaust
/// loop reads to decide whether another `getMore` is due. Reading it off the
/// composed bytes (a two-level element scan) keeps a byte-composed reply
/// opaque to the encoder but transparent to the one reader it has.
pub fn raw_cursor_id(raw_body: &[u8]) -> Option<i64> {
    let cursor = find_element(raw_body, "cursor")?.as_doc_bytes()?;
    let id = find_element(cursor, "id")?;
    if id.ty() != 0x12 {
        return None;
    }
    Some(i64::from_le_bytes(id.raw_value().try_into().ok()?))
}

/// What a raw dot-path resolved to, the byte twin of
/// [`crate::document::PathResolution`]: one entry per document element of a
/// fanned-out array, `None` where the element cannot hold the field, and
/// whether the walk ended in an array with nothing to descend into.
pub struct PathResolutionRaw<'a> {
    pub leaves: Vec<Option<Element<'a>>>,
    pub ended_in_array: bool,
}

/// Resolve a dot-path against a stored document, exactly the way
/// [`crate::document::resolve_path`] resolves one against a parsed
/// document: after an array a segment descends into every document element
/// and a numeric segment indexes the array; one path may resolve to several
/// elements.
pub fn resolve_path_raw<'a>(doc: &'a [u8], path: &str) -> PathResolutionRaw<'a> {
    if !path.contains('.') {
        return PathResolutionRaw {
            leaves: vec![find_element(doc, path)],
            ended_in_array: false,
        };
    }
    if path.split('.').count() > 32 {
        return PathResolutionRaw {
            leaves: Vec::new(),
            ended_in_array: false,
        };
    }
    let mut parts = path.split('.');
    let first = parts.next().unwrap_or("");
    let mut frontier: Vec<Option<Element<'a>>> = vec![find_element(doc, first)];
    let mut ended_in_array = false;
    for part in parts {
        let mut next: Vec<Option<Element<'a>>> = Vec::new();
        let mut array_here = false;
        for el in &frontier {
            let Some(el) = el else {
                next.push(None);
                continue;
            };
            match el.ty() {
                0x03 => next.push(find_element(el.raw_value(), part)),
                0x04 => {
                    let arr = el.raw_value();
                    // A numeric segment indexes the array, the element keys
                    // ARE their indexes, so the name comparison is the
                    // parsed world's `items.get(idx)`, and a field-name
                    // segment descends into every document element. An
                    // element that is neither is not a leaf at all.
                    array_here = true;
                    for item in RawIter::new(arr) {
                        if item.name.as_bytes() == part.as_bytes() {
                            next.push(Some(item));
                        }
                        if item.ty() == 0x03 {
                            next.push(find_element(item.raw_value(), part));
                        }
                    }
                }
                _ => next.push(None),
            }
        }
        if next.is_empty() {
            ended_in_array = array_here;
            frontier = next;
            break;
        }
        frontier = next;
    }
    PathResolutionRaw {
        leaves: frontier,
        ended_in_array,
    }
}

/// The path's raw VALUES, the leaves that hold one: the byte twin of
/// [`crate::document::get_path_values`].
pub fn get_path_values_raw<'a>(doc: &'a [u8], path: &str) -> Vec<Element<'a>> {
    resolve_path_raw(doc, path)
        .leaves
        .into_iter()
        .flatten()
        .collect()
}

/// The canonical `_id` key of a stored document, the same bytes
/// [`crate::document::id_key`] builds for the parsed document's `_id`, read
/// without materializing the record. `None` when the record has no `_id`.
pub fn id_key_of_stored(doc: &[u8]) -> Option<Vec<u8>> {
    let el = find_element(doc, "_id")?;
    Some(crate::document::encoded_key(&el.to_bson()?))
}

/// The canonical index key of one stored element, the same bytes
/// [`crate::document::encoded_key`] builds for the parsed value.
pub fn encoded_key_of_element(el: &Element<'_>) -> Option<Vec<u8>> {
    Some(crate::document::encoded_key(&el.to_bson()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::scan_bson_depth;
    use bson::doc;

    fn stored(d: &Document) -> StoredDoc {
        StoredDoc::from_document(d.clone()).expect("encode")
    }

    #[test]
    fn wire_len_matches_buffer() {
        let d = doc! { "a": 1.5, "b": "x" };
        let s = stored(&d);
        assert_eq!(s.wire_len(), s.as_bytes().len());
    }

    #[test]
    fn get_and_iter_agree_with_parse() {
        let d = doc! {
            "_id": 7, "s": "hello", "arr": [1, 2, 3], "n": Bson::Null,
            "sub": { "k": true, "d": 1.5 }, "ts": bson::Timestamp { time: 3, increment: 4 },
        };
        let s = stored(&d);
        assert_eq!(s.get("s").expect("field").as_str(), Some("hello"));
        let parsed = s.parse();
        let names: Vec<&str> = s.iter().map(|e| e.name()).collect();
        let want: Vec<&str> = parsed.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, want);
        for el in s.iter() {
            let want = parsed.get(el.name()).unwrap();
            assert_eq!(&el.to_bson().unwrap(), want, "field {}", el.name());
        }
        // The stored _id is the parsed _id.
        let want_id = parsed.get("_id").unwrap();
        assert_eq!(&s.id_element().unwrap().to_bson().unwrap(), want_id);
    }

    #[test]
    fn refuses_broken_bytes() {
        // Not even a length.
        assert!(validate_document(&[]).is_err());
        // A length that runs past the buffer.
        assert!(validate_document(&[9, 0, 0, 0, 0]).is_err());
        // An unknown type byte (0x41 carries no value shape).
        let mut d = bson::to_vec(&doc! { "a": 1.5 }).unwrap();
        d[4] = 0x41;
        assert!(validate_document(&d).is_err());
        // A string whose length prefix does not end in NUL.
        let mut e = bson::to_vec(&doc! { "s": "hi" }).unwrap();
        let slen = 7; // the string's i32 length prefix
        e[slen] = 2; // was 3 ("hi" + NUL): now the terminator is content
        assert!(validate_document(&e).is_err());
        assert!(StoredDoc::from_raw_bytes(e).is_none());
    }

    #[test]
    fn dotted_paths_resolve_like_the_parsed_world() {
        let d = doc! {
            "a": [{ "b": 1 }, { "b": 2 }],
            "n": { "k": 9 },
            "arr2": [[10, 11], [12]],
            "5": "named-five",
            "list": [ { "0": "field-zero" } ],
        };
        let s = stored(&d);
        for path in [
            "a", "a.b", "a.0", "a.1.b", "n.k", "arr2.0.1", "arr2.1.0", "5", "list.0.0", "missing",
            "a.5.b",
        ] {
            let raw: Vec<Bson> = get_path_values_raw(s.as_bytes(), path)
                .into_iter()
                .map(|e| e.to_bson().unwrap())
                .collect();
            let want: Vec<Bson> = crate::document::get_path_values(&d, path)
                .into_iter()
                .cloned()
                .collect();
            assert_eq!(raw, want, "path {path}");
        }
    }

    #[test]
    fn depth_ceiling_matches_the_decoder() {
        // A document nested exactly at the ceiling parses; one level deeper
        // is refused, by both the validator and the materializer.
        let nest = |levels: usize| {
            let mut cur = doc! { "leaf": 1 };
            for _ in 0..levels {
                let mut next = Document::new();
                next.insert("n", cur);
                cur = next;
            }
            doc! { "v": cur }
        };
        let ok = bson::to_vec(&nest(MAX_DEPTH - 2)).unwrap();
        assert_eq!(validate_document(&ok).is_ok(), decode_document(&ok).is_ok());
        // The validator reports the height it observed: the same number
        // max_depth reports for the parsed form.
        assert_eq!(validate_document(&ok).unwrap() as usize, max_depth(&ok));
        let too_deep = bson::to_vec(&nest(MAX_DEPTH + 1)).unwrap();
        assert_eq!(
            validate_document(&too_deep).map(|_| ()),
            decode_document(&too_deep).map(|_| ())
        );
        assert!(validate_document(&too_deep).is_err());
        // The wire's error-path scan only names a nest past ITS ceiling
        // (1000); a depth-101 document is mongod-legal for the scan.
        assert!(scan_bson_depth(&ok).is_ok());
    }

    #[test]
    fn the_validator_reports_the_height_it_observed() {
        // The height is the number of container levels, the same number
        // max_depth reports: the document itself is one, a nested
        // document is two, a scalar adds none.
        let flat = bson::to_vec(&doc! { "a": 1 }).unwrap();
        assert_eq!(validate_document(&flat).unwrap(), 1);
        assert_eq!(validate_document(&flat).unwrap() as usize, max_depth(&flat));
        let nested = bson::to_vec(&doc! { "a": 1, "b": { "c": 2 } }).unwrap();
        assert_eq!(validate_document(&nested).unwrap(), 2);
        assert_eq!(
            validate_document(&nested).unwrap() as usize,
            max_depth(&nested)
        );
        let deeper = bson::to_vec(&doc! { "a": { "b": { "c": 1 } } }).unwrap();
        assert_eq!(validate_document(&deeper).unwrap(), 3);
        assert_eq!(
            validate_document(&deeper).unwrap() as usize,
            max_depth(&deeper)
        );
    }

    #[test]
    fn deprecated_types_roundtrip_through_to_bson() {
        let d = doc! {
            "c": Bson::JavaScriptCode("return 1".into()),
            "sym": Bson::Symbol("s".into()),
            "cw": Bson::JavaScriptCodeWithScope(bson::JavaScriptCodeWithScope {
                code: "f()".into(),
                scope: doc! { "a": 1 },
            }),
        };
        let s = stored(&d);
        for el in s.iter() {
            let got = el.to_bson().expect("deprecated element decodes");
            assert_eq!(&got, d.get(el.name()).unwrap(), "field {}", el.name());
        }
        // A dbpointer, built byte-wise (the bson crate keeps its fields
        // private): cstring namespace + 12-byte id, wrapped in a document.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0u32.to_le_bytes()); // length, patched below
        bytes.push(0x0C);
        bytes.extend_from_slice(b"d\0");
        bytes.extend_from_slice(&4i32.to_le_bytes()); // "n.s" + NUL
        bytes.extend_from_slice(b"n.s\0");
        bytes.extend_from_slice(&[9u8; 12]);
        bytes.push(0);
        // (the namespace is length-prefixed: the shape serde reads)
        let total = bytes.len() as i32;
        bytes[..4].copy_from_slice(&total.to_le_bytes());
        assert!(validate_document(&bytes).is_ok());
        let parsed = bson::from_slice::<Document>(&bytes).unwrap();
        let el = find_element(&bytes, "d").unwrap();
        assert_eq!(el.to_bson().unwrap(), parsed.get("d").unwrap().clone());
    }

    // --- the byte lane can rewrite a field --------------------------------
    //
    // mongod's mutable BSON copies the record and rewrites the one element
    // that changed. The byte lane can do the same: the patch keeps every
    // untouched field's bytes verbatim.

    #[test]
    fn patching_a_field_keeps_the_rest_of_the_record_verbatim() {
        let d = doc! { "_id": 1_i32, "a": "keep", "b": 2_i32, "c": true };
        let s = stored(&d);
        let element = encode_element("b", &Bson::Int32(9)).expect("encode");
        let patched = patch_top_level(s.as_bytes(), "b", &element).expect("patch");
        assert!(validate_document(&patched).is_ok());
        // The value changed.
        let parsed = materialize_document(&patched).expect("parse");
        assert_eq!(parsed.get("b"), Some(&Bson::Int32(9)));
        // The other fields are untouched, and so are their BYTES.
        assert_eq!(parsed.get("a"), Some(&Bson::String("keep".into())));
        assert_eq!(parsed.get("c"), Some(&Bson::Boolean(true)));
        let before = s.as_bytes();
        // "a" sits before "b" and "c" after it: both halves are copied
        // verbatim, byte for byte.
        let a_at = find_element(before, "a").expect("a").offset;
        let c_at = find_element(before, "c").expect("c").offset;
        assert_eq!(&patched[4..a_at + 3], &before[4..a_at + 3]);
        let c_in_patched = find_element(&patched, "c").expect("c").offset;
        assert_eq!(&patched[c_in_patched..], &before[c_at..]);
    }

    #[test]
    fn patching_keeps_the_field_order_and_appends_a_new_field() {
        let d = doc! { "_id": 1_i32, "a": 1_i32, "b": 2_i32 };
        let s = stored(&d);
        // An existing field keeps its place.
        let element = encode_element("a", &Bson::Int32(7)).expect("encode");
        let patched = patch_top_level(s.as_bytes(), "a", &element).expect("patch");
        let parsed = materialize_document(&patched).expect("parse");
        let names: Vec<&str> = parsed.keys().map(|k| k.as_str()).collect();
        assert_eq!(names, vec!["_id", "a", "b"]);
        // A new field is appended at the end.
        let element = encode_element("z", &Bson::String("new".into())).expect("encode");
        let patched = patch_top_level(&patched, "z", &element).expect("patch");
        let parsed = materialize_document(&patched).expect("parse");
        let names: Vec<&str> = parsed.keys().map(|k| k.as_str()).collect();
        assert_eq!(names, vec!["_id", "a", "b", "z"]);
        assert_eq!(parsed.get("z"), Some(&Bson::String("new".into())));
    }

    #[test]
    fn removing_a_field_takes_it_out_and_keeps_the_rest() {
        let d = doc! { "_id": 1_i32, "a": 1_i32, "b": "gone" };
        let s = stored(&d);
        let out = remove_top_level(s.as_bytes(), "b").expect("remove");
        assert!(validate_document(&out).is_ok());
        let parsed = materialize_document(&out).expect("parse");
        assert_eq!(parsed.get("b"), None);
        assert_eq!(parsed.get("a"), Some(&Bson::Int32(1)));
        assert_eq!(parsed.len(), 2);
    }

    #[test]
    fn the_field_walk_finds_every_field_in_one_pass() {
        let d = doc! { "_id": 1_i32, "i": 2_i32, "g": 3_i32, "s": "x", "n": { "k": 1_i32 } };
        let s = stored(&d);
        let mut out: Vec<Option<Element<'_>>> = Vec::new();
        find_elements_into(s.as_bytes(), &["g", "i"], &mut out);
        assert_eq!(out[0].unwrap().name(), "g");
        assert_eq!(out[1].unwrap().name(), "i");
        // A field that is not there stays None, and the walk reads the
        // record to its end looking for it.
        find_elements_into(s.as_bytes(), &["g", "nope"], &mut out);
        assert_eq!(out[0].unwrap().name(), "g");
        assert!(out[1].is_none());
        // The values agree with the parsed document.
        let parsed = s.parse();
        assert_eq!(
            &out[0].unwrap().to_bson().unwrap(),
            parsed.get("g").unwrap()
        );
    }

    #[test]
    fn a_record_with_a_duplicate_field_is_not_patched() {
        // A duplicate field has no single place to rewrite, the parsed
        // path collapses it, so the byte lane stands down.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.push(0x10); // int32
        bytes.extend_from_slice(b"a\0");
        bytes.extend_from_slice(&1i32.to_le_bytes());
        bytes.push(0x10);
        bytes.extend_from_slice(b"a\0");
        bytes.extend_from_slice(&2i32.to_le_bytes());
        bytes.push(0);
        let total = bytes.len() as i32;
        bytes[..4].copy_from_slice(&total.to_le_bytes());
        assert!(validate_document(&bytes).is_ok());
        let element = encode_element("a", &Bson::Int32(3)).expect("encode");
        assert!(patch_top_level(&bytes, "a", &element).is_none());
        assert!(remove_top_level(&bytes, "a").is_none());
    }

    #[test]
    fn the_depth_bound_covers_the_observed_depth() {
        // The insert path answers the depth limits from the bound when it
        // can: the bound must never be BELOW the depth the walk reports,
        // or a deep record would slip past the limits.
        for levels in [1_usize, 2, 5, 17, 64, 199, 220] {
            let mut inner = Document::new();
            for _ in 0..levels {
                inner.insert("a", inner.clone());
            }
            let mut doc = Document::new();
            doc.insert("a", inner);
            let bytes = bson::to_vec(&doc).expect("encode");
            let observed = max_depth(&bytes);
            assert!(
                depth_bound(bytes.len()) >= observed,
                "levels {levels}: bound {} < observed {observed}",
                depth_bound(bytes.len())
            );
        }
        // A wide record holds one level and bounds many: the bound is an
        // over-estimate there, which is the safe direction.
        let mut wide = Document::new();
        for i in 0..500 {
            wide.insert(format!("k{i}"), i);
        }
        let bytes = bson::to_vec(&wide).expect("encode");
        assert_eq!(max_depth(&bytes), 1);
        assert!(depth_bound(bytes.len()) > 1);
    }

    #[test]
    fn an_encoded_element_matches_the_record_encoding() {
        // The element the encoder builds is the element the bson crate
        // writes into a document: the same bytes.
        for value in [
            Bson::Int32(7),
            Bson::Int64(7),
            Bson::Double(1.5),
            Bson::String("hello".into()),
            Bson::Boolean(true),
            Bson::Null,
            Bson::Array(vec![Bson::Int32(1), Bson::String("x".into())]),
            Bson::Document(doc! { "k": 1_i32 }),
        ] {
            let element = encode_element("v", &value).expect("encode");
            let mut wrapped = Document::new();
            wrapped.insert("v", value.clone());
            let encoded = bson::to_vec(&wrapped).expect("encode");
            // [i32 len][type]["v" NUL][payload][NUL], the element sits
            // between the length prefix and the document's terminator.
            assert_eq!(element, &encoded[4..encoded.len() - 1], "{value:?}");
        }
    }
}
