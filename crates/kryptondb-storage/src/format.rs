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

/// The record header: the payload's length, then its CRC.
pub const HEADER_LEN: usize = 8;

/// The largest payload one record may carry.
///
/// MongoDB caps a document at 16 MB, and a record is one document plus a
/// few fields, so nothing legitimate comes close. The cap is what makes a
/// corrupt length safe: a reader never allocates more than this for one
/// record.
pub const MAX_PAYLOAD: usize = 16 * 1024 * 1024;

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
pub fn frame(payload: &[u8], out: &mut Vec<u8>) {
    debug_assert!(payload.len() <= MAX_PAYLOAD);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc32fast::hash(payload).to_le_bytes());
    out.extend_from_slice(payload);
}

/// The records in `buf`, and the length of the valid prefix.
///
/// The records are given as the RANGE of their payload inside `buf`, the
/// payload is not copied out of it. The valid prefix ends where the first
/// incomplete or corrupt record starts: everything before it is a whole
/// record with a matching CRC, and everything after it is a torn tail that
/// never became a record.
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
            let payload = encode(record);
            frame(&payload, &mut out);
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
            frame(&encode(record), &mut buf);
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
