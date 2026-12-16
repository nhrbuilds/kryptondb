//! The write-ahead log's on-disk record format.
//!
//! A log file is a sequence of records. Each record is:
//!
//! ```text
//! [u32 payload length, LE][u32 CRC-32 of the payload, LE][payload]
//! ```
//!
//! The length comes first so a reader knows how far to look; the CRC comes
//! next so a reader can tell a complete record from a torn one. A crash
//! during a write leaves the file ending in the middle of a record (the
//! tail was never completed) or with a record whose bytes did not all land
//! (the tail was partly overwritten). Both are caught the same way: the
//! length does not fit what is left, or the CRC does not match. The reader
//! stops there and the recovery truncates the file at that point, the
//! records before it are intact, and the ones after it never existed.
//!
//! The CRC is the IEEE polynomial (CRC-32), the same one zlib uses. Which
//! polynomial does not matter for a corruption check; the speed does, and
//! this one runs at memory speed.
//!
//! The payload itself is one operation:
//!
//! ```text
//! [u8 kind][kind's body]
//! ```
//!
//! Every operation names a COLLECTION BY ID, not by name. The id is
//! assigned by the writer in first-use order and the name is written once,
//! in a `DefineCollection` record, so a collection's name costs one copy
//! per log instead of one per write.

use std::io::Write;

/// The record header: the payload's length, then its CRC.
pub const HEADER_LEN: usize = 8;

/// Everything one record carries besides its document and the `_id` key:
/// the kind byte, the collection id, the record id, and the two length
/// prefixes in front of the byte strings.
pub const ENVELOPE_LEN: usize = 1 + 4 + 8 + 4 + 4;

/// The largest payload one record may carry.
///
/// A document is capped at [`kryptondb_core::engine::MAX_DOCUMENT_BYTES`],
/// and a record carries one document **plus the `_id` key it was indexed
/// under**, so the worst legitimate payload is two documents' worth plus
/// the envelope: an insert whose `_id` is most of a maximum-size document
/// produces exactly that. The bound therefore has to sit above twice the
/// document cap, not at it. Sizing it at the cap was a real store-killer:
/// a document within a few dozen bytes of 16 MiB was framed, and the
/// reader — which refuses a length above the cap — took that record (and
/// every record behind it) for a torn tail, while the checkpoint that
/// followed cleared the log.
///
/// The cap still does what it was for: it is what makes a corrupt length
/// safe, because a reader never trusts, allocates, or scans past it for a
/// single record. It is a hard bound, not a debug assertion.
pub const MAX_PAYLOAD: usize = 2 * kryptondb_core::engine::MAX_DOCUMENT_BYTES + ENVELOPE_LEN;

/// The operation kinds a payload can carry.
const KIND_DEFINE_COLLECTION: u8 = 1;
const KIND_INSERT: u8 = 2;
const KIND_REPLACE: u8 = 3;
const KIND_DELETE: u8 = 4;
const KIND_DROP_COLLECTION: u8 = 5;
const KIND_RENAME_COLLECTION: u8 = 6;

/// One record in a log file.
#[derive(Clone, Debug, PartialEq)]
pub enum Record {
    /// A collection's name, given the id the later records use.
    DefineCollection { id: u32, name: String },
    /// A record was written into the store under a new record id.
    Insert {
        coll: u32,
        rid: u64,
        id_key: Vec<u8>,
        bytes: Vec<u8>,
    },
    /// A record was replaced in place: the same record id, new bytes.
    Replace { coll: u32, rid: u64, bytes: Vec<u8> },
    /// A record was removed.
    Delete {
        coll: u32,
        rid: u64,
        id_key: Vec<u8>,
    },
    /// A collection was dropped: every record of it before this point is
    /// gone, and a replay must not rebuild them.
    DropCollection { coll: u32 },
    /// A collection was renamed: from this point on, what the log holds for
    /// `from` belongs to `to`. The documents are not re-written, the
    /// collection moved in memory, so a replay moves it too.
    RenameCollection {
        from: u32,
        to_db: String,
        to_coll: String,
    },
}

impl Record {
    /// The collection this record belongs to. `None` for the record that
    /// defines a collection's name.
    pub fn collection(&self) -> Option<u32> {
        match self {
            Record::DefineCollection { .. } => None,
            Record::Insert { coll, .. }
            | Record::Replace { coll, .. }
            | Record::Delete { coll, .. }
            | Record::DropCollection { coll } => Some(*coll),
            Record::RenameCollection { from, .. } => Some(*from),
        }
    }

    /// Frame this record into `out`, from the fields that already hold its
    /// bytes.
    ///
    /// This is the writer the log and the checkpoint use. It frames the
    /// parts as they are, so a document is copied into the log exactly
    /// once — on its way into the buffer — instead of once into a payload
    /// and again into the buffer. A record whose payload would exceed
    /// [`MAX_PAYLOAD`] is refused before a byte is written: a frame the
    /// reader would refuse must never reach the file, because the reader
    /// stops at it and the records behind it are lost with it.
    pub fn write_framed<W: Write + ?Sized>(&self, out: &mut W) -> std::io::Result<()> {
        match self {
            Record::DefineCollection { id, name } => {
                let kind = [KIND_DEFINE_COLLECTION];
                let id = id.to_le_bytes();
                let len = len_bytes(name.len());
                frame_parts(out, &[&kind, &id, &len, name.as_bytes()])
            }
            Record::Insert {
                coll,
                rid,
                id_key,
                bytes,
            } => {
                let kind = [KIND_INSERT];
                let coll = coll.to_le_bytes();
                let rid = rid.to_le_bytes();
                let key_len = len_bytes(id_key.len());
                let bytes_len = len_bytes(bytes.len());
                frame_parts(
                    out,
                    &[&kind, &coll, &rid, &key_len, id_key, &bytes_len, bytes],
                )
            }
            Record::Replace { coll, rid, bytes } => {
                let kind = [KIND_REPLACE];
                let coll = coll.to_le_bytes();
                let rid = rid.to_le_bytes();
                let bytes_len = len_bytes(bytes.len());
                frame_parts(out, &[&kind, &coll, &rid, &bytes_len, bytes])
            }
            Record::Delete { coll, rid, id_key } => {
                let kind = [KIND_DELETE];
                let coll = coll.to_le_bytes();
                let rid = rid.to_le_bytes();
                let key_len = len_bytes(id_key.len());
                frame_parts(out, &[&kind, &coll, &rid, &key_len, id_key])
            }
            Record::DropCollection { coll } => {
                let kind = [KIND_DROP_COLLECTION];
                let coll = coll.to_le_bytes();
                frame_parts(out, &[&kind, &coll])
            }
            Record::RenameCollection {
                from,
                to_db,
                to_coll,
            } => {
                let kind = [KIND_RENAME_COLLECTION];
                let from = from.to_le_bytes();
                let db_len = len_bytes(to_db.len());
                let coll_len = len_bytes(to_coll.len());
                frame_parts(
                    out,
                    &[
                        &kind,
                        &from,
                        &db_len,
                        to_db.as_bytes(),
                        &coll_len,
                        to_coll.as_bytes(),
                    ],
                )
            }
        }
    }
}

/// One record in a log file, borrowed from the buffer it was read out of.
///
/// The document's bytes are a SLICE of that buffer: reading a log does
/// not copy it. The copy happens once, where the bytes reach the store.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RecordRef<'a> {
    /// A collection's name, given the id the later records use.
    DefineCollection { id: u32, name: &'a str },
    /// A record was written into the store under a new record id.
    Insert {
        coll: u32,
        rid: u64,
        id_key: &'a [u8],
        bytes: &'a [u8],
    },
    /// A record was replaced in place: the same record id, new bytes.
    Replace {
        coll: u32,
        rid: u64,
        bytes: &'a [u8],
    },
    /// A record was removed.
    Delete {
        coll: u32,
        rid: u64,
        id_key: &'a [u8],
    },
    /// A collection was dropped.
    DropCollection { coll: u32 },
    /// A collection was renamed.
    RenameCollection {
        from: u32,
        to_db: &'a str,
        to_coll: &'a str,
    },
}

/// Frame one payload into `out`: the header, then the payload.
///
/// A payload over [`MAX_PAYLOAD`] is refused rather than written: the
/// reader would take such a frame for a torn tail, drop it, and drop every
/// record behind it.
pub fn frame(payload: &[u8], out: &mut Vec<u8>) -> std::io::Result<()> {
    frame_parts(out, &[payload])
}

/// Frame a payload given as parts, without joining them first.
///
/// The length and the CRC are computed over the parts as they are, so a
/// caller that already holds the bytes (a document, say) writes them
/// straight out instead of copying them into a payload buffer. The length
/// is checked before anything is written: a refused record leaves `out`
/// untouched, so a caller's buffer never ends up holding half a frame.
pub fn frame_parts<W: Write + ?Sized>(out: &mut W, parts: &[&[u8]]) -> std::io::Result<()> {
    let mut len = 0usize;
    let mut hasher = crc32fast::Hasher::new();
    for part in parts {
        len = match len.checked_add(part.len()) {
            Some(len) => len,
            None => return Err(oversize(usize::MAX)),
        };
        hasher.update(part);
    }
    if len > MAX_PAYLOAD {
        return Err(oversize(len));
    }
    out.write_all(&(len as u32).to_le_bytes())?;
    out.write_all(&hasher.finalize().to_le_bytes())?;
    for part in parts {
        out.write_all(part)?;
    }
    Ok(())
}

/// The error a record too large for a frame is refused with.
pub fn oversize(len: usize) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        format!(
            "a record of {len} bytes is over the {MAX_PAYLOAD}-byte frame limit: the reader takes \
             a longer frame for a torn tail and drops it with every record behind it"
        ),
    )
}

fn len_bytes(len: usize) -> [u8; 4] {
    (len as u32).to_le_bytes()
}

/// The records in `buf`, and the length of the valid prefix.
///
/// The records are given as the RANGE of their payload inside `buf`, the
/// payload is not copied out of it. The valid prefix ends where the first
/// incomplete or corrupt record starts: everything before it is a whole
/// record with a matching CRC, and everything after it is a torn tail that
/// never became a record.
///
/// A length beyond [`MAX_PAYLOAD`] is not a frame this writer can have
/// produced — it refuses those — so it ends the run at once and the reader
/// never trusts, allocates, or reads past a length it could not have
/// written.
pub fn unframe(buf: &[u8]) -> (Vec<(usize, usize)>, usize) {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + HEADER_LEN <= buf.len() {
        let len = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
        if len > MAX_PAYLOAD {
            break;
        }
        let crc = u32::from_le_bytes(buf[pos + 4..pos + 8].try_into().unwrap());
        let end = match pos.checked_add(HEADER_LEN).and_then(|p| p.checked_add(len)) {
            Some(end) => end,
            None => break,
        };
        if end > buf.len() {
            // The record was not finished: a torn tail.
            break;
        }
        let payload = &buf[pos + HEADER_LEN..end];
        if crc32fast::hash(payload) != crc {
            // The bytes did not all land, or they were corrupted.
            break;
        }
        out.push((pos + HEADER_LEN, end));
        pos = end;
    }
    (out, pos)
}

/// Encode a record as a payload.
pub fn encode(record: &Record) -> Vec<u8> {
    let mut out = Vec::new();
    match record {
        Record::DefineCollection { id, name } => {
            out.push(KIND_DEFINE_COLLECTION);
            out.extend_from_slice(&id.to_le_bytes());
            put_bytes(name.as_bytes(), &mut out);
        }
        Record::Insert {
            coll,
            rid,
            id_key,
            bytes,
        } => {
            out.push(KIND_INSERT);
            out.extend_from_slice(&coll.to_le_bytes());
            out.extend_from_slice(&rid.to_le_bytes());
            put_bytes(id_key, &mut out);
            put_bytes(bytes, &mut out);
        }
        Record::Replace { coll, rid, bytes } => {
            out.push(KIND_REPLACE);
            out.extend_from_slice(&coll.to_le_bytes());
            out.extend_from_slice(&rid.to_le_bytes());
            put_bytes(bytes, &mut out);
        }
        Record::Delete { coll, rid, id_key } => {
            out.push(KIND_DELETE);
            out.extend_from_slice(&coll.to_le_bytes());
            out.extend_from_slice(&rid.to_le_bytes());
            put_bytes(id_key, &mut out);
        }
        Record::DropCollection { coll } => {
            out.push(KIND_DROP_COLLECTION);
            out.extend_from_slice(&coll.to_le_bytes());
        }
        Record::RenameCollection {
            from,
            to_db,
            to_coll,
        } => {
            out.push(KIND_RENAME_COLLECTION);
            out.extend_from_slice(&from.to_le_bytes());
            put_bytes(to_db.as_bytes(), &mut out);
            put_bytes(to_coll.as_bytes(), &mut out);
        }
    }
    out
}

/// Decode a payload into a record. `None` when the payload is not a record
/// this build understands, a corrupt record, or one written by a newer
/// version.
pub fn decode(payload: &[u8]) -> Option<Record> {
    let mut cur = Cursor::new(payload);
    let kind = cur.u8()?;
    match kind {
        KIND_DEFINE_COLLECTION => {
            let id = cur.u32()?;
            let name = cur.string()?;
            cur.finish()?;
            Some(Record::DefineCollection { id, name })
        }
        KIND_INSERT => {
            let coll = cur.u32()?;
            let rid = cur.u64()?;
            let id_key = cur.bytes()?;
            let bytes = cur.bytes()?;
            cur.finish()?;
            Some(Record::Insert {
                coll,
                rid,
                id_key: id_key.to_vec(),
                bytes: bytes.to_vec(),
            })
        }
        KIND_REPLACE => {
            let coll = cur.u32()?;
            let rid = cur.u64()?;
            let bytes = cur.bytes()?;
            cur.finish()?;
            Some(Record::Replace {
                coll,
                rid,
                bytes: bytes.to_vec(),
            })
        }
        KIND_DELETE => {
            let coll = cur.u32()?;
            let rid = cur.u64()?;
            let id_key = cur.bytes()?;
            cur.finish()?;
            Some(Record::Delete {
                coll,
                rid,
                id_key: id_key.to_vec(),
            })
        }
        KIND_DROP_COLLECTION => {
            let coll = cur.u32()?;
            cur.finish()?;
            Some(Record::DropCollection { coll })
        }
        KIND_RENAME_COLLECTION => {
            let from = cur.u32()?;
            let to_db = cur.string()?;
            let to_coll = cur.string()?;
            cur.finish()?;
            Some(Record::RenameCollection {
                from,
                to_db,
                to_coll,
            })
        }
        _ => None,
    }
}

/// Decode a payload into a record that BORROWS the payload.
///
/// The document's bytes are a slice of the buffer they were read from,
/// so reading a log does not copy it. The copy happens once, where the
/// bytes reach the store.
pub fn decode_ref<'a>(payload: &'a [u8]) -> Option<RecordRef<'a>> {
    let mut cur = Cursor::new(payload);
    let kind = cur.u8()?;
    match kind {
        KIND_DEFINE_COLLECTION => {
            let id = cur.u32()?;
            let name = cur.str()?;
            cur.finish()?;
            Some(RecordRef::DefineCollection { id, name })
        }
        KIND_INSERT => {
            let coll = cur.u32()?;
            let rid = cur.u64()?;
            let id_key = cur.bytes()?;
            let bytes = cur.bytes()?;
            cur.finish()?;
            Some(RecordRef::Insert {
                coll,
                rid,
                id_key,
                bytes,
            })
        }
        KIND_REPLACE => {
            let coll = cur.u32()?;
            let rid = cur.u64()?;
            let bytes = cur.bytes()?;
            cur.finish()?;
            Some(RecordRef::Replace { coll, rid, bytes })
        }
        KIND_DELETE => {
            let coll = cur.u32()?;
            let rid = cur.u64()?;
            let id_key = cur.bytes()?;
            cur.finish()?;
            Some(RecordRef::Delete { coll, rid, id_key })
        }
        KIND_DROP_COLLECTION => {
            let coll = cur.u32()?;
            cur.finish()?;
            Some(RecordRef::DropCollection { coll })
        }
        KIND_RENAME_COLLECTION => {
            let from = cur.u32()?;
            let to_db = cur.str()?;
            let to_coll = cur.str()?;
            cur.finish()?;
            Some(RecordRef::RenameCollection {
                from,
                to_db,
                to_coll,
            })
        }
        _ => None,
    }
}

/// The collection a payload defines, if it defines one.
///
/// The name a log gives a collection is written once, in its own record.
/// Reading it out is cheap: a payload that is not that record is
/// recognised by its first byte.
pub fn defined_collection(payload: &[u8]) -> Option<(u32, &str)> {
    if payload.first()? != &KIND_DEFINE_COLLECTION {
        return None;
    }
    let mut cur = Cursor::new(&payload[1..]);
    let id = cur.u32()?;
    let name = cur.str()?;
    Some((id, name))
}

fn put_bytes(bytes: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

/// A reader over one payload.
struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn u8(&mut self) -> Option<u8> {
        let b = *self.buf.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn u32(&mut self) -> Option<u32> {
        let end = self.pos.checked_add(4)?;
        let bytes = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        let end = self.pos.checked_add(8)?;
        let bytes = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(u64::from_le_bytes(bytes.try_into().ok()?))
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let len = self.u32()? as usize;
        let end = self.pos.checked_add(len)?;
        let bytes = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(bytes)
    }

    fn string(&mut self) -> Option<String> {
        let bytes = self.bytes()?;
        std::str::from_utf8(bytes).ok().map(str::to_string)
    }

    /// A string borrowed from the payload: no copy.
    fn str(&mut self) -> Option<&'a str> {
        let bytes = self.bytes()?;
        std::str::from_utf8(bytes).ok()
    }

    /// The payload must be consumed exactly: a record with trailing bytes
    /// is not a record this build wrote.
    fn finish(self) -> Option<()> {
        if self.pos == self.buf.len() {
            Some(())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framed(records: &[Record]) -> Vec<u8> {
        let mut out = Vec::new();
        for record in records {
            record.write_framed(&mut out).unwrap();
        }
        out
    }

    #[test]
    fn a_record_round_trips() {
        let record = Record::Insert {
            coll: 3,
            rid: 42,
            id_key: vec![1, 2, 3],
            bytes: vec![4, 5, 6, 7],
        };
        let payload = encode(&record);
        assert_eq!(decode(&payload), Some(record));
    }

    #[test]
    fn every_kind_round_trips() {
        let records = vec![
            Record::DefineCollection {
                id: 0,
                name: "users".into(),
            },
            Record::Insert {
                coll: 0,
                rid: 1,
                id_key: vec![9],
                bytes: vec![1, 2],
            },
            Record::Replace {
                coll: 0,
                rid: 1,
                bytes: vec![3, 4],
            },
            Record::Delete {
                coll: 0,
                rid: 1,
                id_key: vec![9],
            },
            Record::DropCollection { coll: 0 },
            Record::RenameCollection {
                from: 0,
                to_db: "app".into(),
                to_coll: "people".into(),
            },
        ];
        let mut buf = Vec::new();
        for record in &records {
            record.write_framed(&mut buf).unwrap();
        }
        let (ranges, valid) = unframe(&buf);
        assert_eq!(valid, buf.len());
        let decoded: Vec<Record> = ranges
            .iter()
            .map(|(start, end)| decode(&buf[*start..*end]).unwrap())
            .collect();
        assert_eq!(decoded, records);
    }

    #[test]
    fn the_borrowed_decode_agrees_with_the_owned_one() {
        let records = vec![
            Record::DefineCollection {
                id: 0,
                name: "users".into(),
            },
            Record::Insert {
                coll: 0,
                rid: 1,
                id_key: vec![9],
                bytes: vec![1, 2],
            },
            Record::Replace {
                coll: 0,
                rid: 1,
                bytes: vec![3, 4],
            },
            Record::Delete {
                coll: 0,
                rid: 1,
                id_key: vec![9],
            },
            Record::DropCollection { coll: 0 },
            Record::RenameCollection {
                from: 0,
                to_db: "app".into(),
                to_coll: "people".into(),
            },
        ];
        for record in &records {
            let payload = encode(record);
            assert_eq!(own(decode_ref(&payload).unwrap()), *record);
        }
    }

    #[test]
    fn the_borrowed_record_points_into_the_payload_it_was_read_from() {
        let payload = encode(&Record::Insert {
            coll: 1,
            rid: 2,
            id_key: vec![7],
            bytes: vec![8, 9],
        });
        let Some(RecordRef::Insert { bytes, .. }) = decode_ref(&payload) else {
            panic!("the payload is an insert");
        };
        assert!(
            payload.as_ptr_range().contains(&bytes.as_ptr()),
            "the record borrows the payload; it does not copy it"
        );
    }

    /// The owned form of a borrowed record, for the comparison.
    fn own(record: RecordRef<'_>) -> Record {
        match record {
            RecordRef::DefineCollection { id, name } => Record::DefineCollection {
                id,
                name: name.to_string(),
            },
            RecordRef::Insert {
                coll,
                rid,
                id_key,
                bytes,
            } => Record::Insert {
                coll,
                rid,
                id_key: id_key.to_vec(),
                bytes: bytes.to_vec(),
            },
            RecordRef::Replace { coll, rid, bytes } => Record::Replace {
                coll,
                rid,
                bytes: bytes.to_vec(),
            },
            RecordRef::Delete { coll, rid, id_key } => Record::Delete {
                coll,
                rid,
                id_key: id_key.to_vec(),
            },
            RecordRef::DropCollection { coll } => Record::DropCollection { coll },
            RecordRef::RenameCollection {
                from,
                to_db,
                to_coll,
            } => Record::RenameCollection {
                from,
                to_db: to_db.to_string(),
                to_coll: to_coll.to_string(),
            },
        }
    }

    #[test]
    fn a_torn_tail_stops_the_reader_and_leaves_the_rest_intact() {
        let mut buf = framed(&[Record::Insert {
            coll: 0,
            rid: 1,
            id_key: vec![],
            bytes: vec![1, 2, 3],
        }]);
        let whole = buf.len();
        // Half a record: the length says there are more bytes than there
        // are.
        buf.extend_from_slice(&[0x10, 0x00, 0x00, 0x00, 0xde, 0xad, 0xbe, 0xef]);
        buf.extend_from_slice(&[1, 2, 3]);
        let (ranges, valid) = unframe(&buf);
        assert_eq!(ranges.len(), 1, "the record before the tear survives");
        assert_eq!(valid, whole, "the valid prefix ends at the tear");
    }

    #[test]
    fn a_corrupt_record_stops_the_reader() {
        let mut buf = framed(&[Record::Insert {
            coll: 0,
            rid: 1,
            id_key: vec![],
            bytes: vec![1, 2, 3],
        }]);
        // Flip a byte of the payload: the CRC no longer matches.
        let last = buf.len() - 1;
        buf[last] ^= 0xff;
        let (ranges, valid) = unframe(&buf);
        assert!(ranges.is_empty(), "a corrupt record is not a record");
        assert_eq!(valid, 0, "nothing before it can be trusted");
    }

    #[test]
    fn an_absurd_length_is_refused_without_allocating() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&(MAX_PAYLOAD as u32 + 1).to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(b"not a record");
        let (ranges, valid) = unframe(&buf);
        assert!(ranges.is_empty());
        assert_eq!(valid, 0);
    }

    #[test]
    fn the_framed_writer_and_the_encoder_write_the_same_bytes() {
        // Two writers, one layout: the encoder is the readable statement of
        // the format and the framer is the path the log takes, so a change
        // to either that the other does not follow shows up here.
        let records = vec![
            Record::DefineCollection {
                id: 7,
                name: "users".into(),
            },
            Record::Insert {
                coll: 7,
                rid: 42,
                id_key: vec![1, 2, 3],
                bytes: vec![4, 5, 6, 7],
            },
            Record::Replace {
                coll: 7,
                rid: 42,
                bytes: vec![8, 9],
            },
            Record::Delete {
                coll: 7,
                rid: 42,
                id_key: vec![1, 2, 3],
            },
            Record::DropCollection { coll: 7 },
            Record::RenameCollection {
                from: 7,
                to_db: "app".into(),
                to_coll: "people".into(),
            },
        ];
        for record in &records {
            let payload = encode(record);
            let mut expected = Vec::new();
            frame(&payload, &mut expected).unwrap();
            let mut written = Vec::new();
            record.write_framed(&mut written).unwrap();
            assert_eq!(written, expected, "{record:?} frames the same both ways");
        }
    }

    #[test]
    fn a_payload_over_the_frame_limit_is_refused_and_leaves_the_buffer_alone() {
        // A document within a few dozen bytes of 16 MiB was the real shape
        // of this bug: `21 + _id key + document` is over the document cap,
        // the release build wrote the frame anyway, and the reader took it
        // for a torn tail. The writer refuses what it cannot frame.
        let mut out = Vec::new();
        let oversized = vec![0u8; MAX_PAYLOAD + 1];
        let err = frame(&oversized, &mut out).expect_err("an over-long frame is refused");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(out.is_empty(), "a refused frame writes nothing");

        // A maximum-size document plus its `_id` key is NOT refused: that
        // is a legitimate record, and it is why the cap sits above the
        // document cap.
        let document = vec![0u8; kryptondb_core::engine::MAX_DOCUMENT_BYTES];
        let mut out = Vec::new();
        record_with(&document).write_framed(&mut out).unwrap();
        assert!(out.len() > kryptondb_core::engine::MAX_DOCUMENT_BYTES);
        let (ranges, valid) = unframe(&out);
        assert_eq!(valid, out.len(), "the reader takes the max-size record");
        assert_eq!(ranges.len(), 1);
    }

    /// A maximum-size insert: a document at the cap, under an `_id` key
    /// that is itself most of another document.
    fn record_with(document: &[u8]) -> Record {
        Record::Insert {
            coll: 0,
            rid: 1,
            id_key: vec![7u8; kryptondb_core::engine::MAX_DOCUMENT_BYTES - HEADER_LEN],
            bytes: document.to_vec(),
        }
    }

    #[test]
    fn a_payload_with_trailing_bytes_is_not_a_record() {
        let mut payload = encode(&Record::Delete {
            coll: 0,
            rid: 1,
            id_key: vec![1],
        });
        payload.push(0);
        assert_eq!(decode(&payload), None);
    }
}
