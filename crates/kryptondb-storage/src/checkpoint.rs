//! The checkpoint: a flat, sorted snapshot of a database, on the disk.
//!
//! The file is a sequence of framed records, the same framing as the
//! log's: `[u32 length][u32 CRC-32][payload]`, so a checkpoint that was
//! cut short by a crash is detected the same way a torn log is, and the
//! checkpoint before it is still good.
//!
//! The records are:
//!
//! ```text
//! "KDBCKPT1"                                  the file's magic
//! [collection]  the collection's name and its catalog
//! [document]    one document: the record id, the `_id` key, the bytes
//! [collection]  the next collection
//! ...
//! ```
//!
//! The documents follow their collection, in record order, so the whole
//! file is one flat sequence: it is written in one pass and read back in
//! one pass, with no sorting and no tree to rebuild.

use std::io::Write;
use std::path::{Path, PathBuf};

use kryptondb_core::snapshot::{CollectionSnapshot, DatabaseSnapshot};

use crate::format;

/// The file's magic. A file that does not start with it is not a
/// checkpoint. The second generation added the index levels, so a level a
/// restart reads back does not have to be rebuilt from the documents.
const MAGIC: &[u8; 8] = b"KDBCKPT2";
/// The first generation: documents and catalogs, no index levels. A
/// checkpoint written by it still reads, with its indexes rebuilt.
const FIRST_MAGIC: &[u8; 8] = b"KDBCKPT1";
/// Accept checkpoints written before the product rename.
const LEGACY_MAGIC: &[u8; 8] = &[0x4d, 0x47, 0x58, 0x43, 0x4b, 0x50, 0x54, 0x31];

/// The record kinds.
const KIND_COLLECTION: u8 = 1;
const KIND_DOCUMENT: u8 = 2;
const KIND_INDEX: u8 = 3;

/// The name of a checkpoint file: `checkpoint.<generation>.ckpt`.
pub fn checkpoint_name(generation: u64) -> String {
    format!("checkpoint.{generation:016x}.ckpt")
}

/// The path of one generation's checkpoint.
pub fn checkpoint_path(root: &Path, db: &str, generation: u64) -> PathBuf {
    crate::log::db_dir(root, db).join(checkpoint_name(generation))
}

/// The generations a database has checkpoints for, oldest first.
pub fn generations(root: &Path, db: &str) -> std::io::Result<Vec<u64>> {
    let dir = crate::log::db_dir(root, db);
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(hex) = name
            .strip_prefix("checkpoint.")
            .and_then(|rest| rest.strip_suffix(".ckpt"))
        else {
            continue;
        };
        if let Ok(generation) = u64::from_str_radix(hex, 16) {
            out.push(generation);
        }
    }
    out.sort_unstable();
    Ok(out)
}

/// The newest checkpoint a database has.
pub fn latest(root: &Path, db: &str) -> std::io::Result<Option<(u64, PathBuf)>> {
    let generations = generations(root, db)?;
    Ok(generations
        .last()
        .map(|generation| (*generation, checkpoint_path(root, db, *generation))))
}

/// Write a checkpoint.
///
/// The file is written to a temporary name and renamed: a crash leaves
/// either the old checkpoint or the new one, never a half-written file
/// under the name the recovery looks for.
pub fn write(path: &Path, snapshot: &DatabaseSnapshot) -> std::io::Result<()> {
    let mut buf: Vec<u8> = Vec::with_capacity(1 << 16);
    buf.extend_from_slice(MAGIC);
    for collection in &snapshot.collections {
        let mut payload = Vec::with_capacity(256);
        payload.push(KIND_COLLECTION);
        put_bytes(collection.name.as_bytes(), &mut payload);
        let meta = bson::to_vec(&collection.meta)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        put_bytes(&meta, &mut payload);
        format::frame(&payload, &mut buf);

        for (rid, id_key, bytes) in &collection.documents {
            let mut payload = Vec::with_capacity(bytes.len() + 32);
            payload.push(KIND_DOCUMENT);
            payload.extend_from_slice(&rid.to_le_bytes());
            put_bytes(id_key, &mut payload);
            put_bytes(bytes, &mut payload);
            format::frame(&payload, &mut buf);
        }
        // The built index levels, after the documents they were built from:
        // a restart reads them back instead of walking every document once
        // per index to produce the same keys again.
        for index in &collection.indexes {
            let mut payload = Vec::with_capacity(64 + index.entries.len() * 40);
            payload.push(KIND_INDEX);
            put_bytes(index.name.as_bytes(), &mut payload);
            payload.push(index.numeric_types);
            payload.push(u8::from(index.complete));
            payload.extend_from_slice(&(index.entries.len() as u32).to_le_bytes());
            for (key, rids) in &index.entries {
                put_bytes(key, &mut payload);
                payload.extend_from_slice(&(rids.len() as u32).to_le_bytes());
                for rid in rids {
                    payload.extend_from_slice(&rid.to_le_bytes());
                }
            }
            format::frame(&payload, &mut buf);
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(&buf)?;
        // The checkpoint must be on the disk before the log that it
        // covers is emptied.
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    // The file's bytes are durable, the directory entry that names it is
    // not: a power loss between the rename and the directory's own sync
    // loses the checkpoint. The log still holds the writes, so that costs a
    // slower start rather than data, and it is still a checkpoint the server
    // promised to have written.
    if let Some(dir) = path.parent() {
        crate::log::fsync_dir(dir)?;
    }
    Ok(())
}

/// A checkpoint read back as a map, not a load.
///
/// The file's bytes are read once and the documents are then slices of that
/// one buffer: decoding a checkpoint by copying a `Vec` per document is the
/// largest single cost of a restart, and it buys nothing, because the store
/// copies a document exactly once on its way in. A caller walks
/// [`Loaded::collections`] and hands each collection's [`documents`] iterator
/// to the engine, which copies what it needs.
///
/// [`documents`]: LoadedCollection::documents
pub struct Loaded {
    buf: Vec<u8>,
    collections: Vec<LoadedCollection>,
}

/// One collection of a [`Loaded`] checkpoint: its metadata, and where its
/// documents sit in the buffer.
pub struct LoadedCollection {
    /// The collection's name.
    pub name: String,
    /// The collection's metadata: its uuid, its options, its default
    /// collation and its index definitions.
    pub meta: bson::Document,
    /// Where each document sits: its record id, the range of its `_id` key,
    /// and the range of its record.
    docs: Vec<(u64, std::ops::Range<usize>, std::ops::Range<usize>)>,
    /// The built index levels the file holds for this collection.
    indexes: Vec<LoadedIndex>,
}

/// One index level a checkpoint holds: its name, the facts the build derived
/// from the documents, and where its entries sit in the buffer.
pub struct LoadedIndex {
    /// The index's name.
    pub name: String,
    /// The numeric BSON types the level's keys hold.
    pub numeric_types: u8,
    /// Whether every document that should be in the level is in it.
    pub complete: bool,
    /// (key, record ids as little-endian `u64`s), in key order.
    entries: Vec<(std::ops::Range<usize>, std::ops::Range<usize>)>,
}

impl LoadedIndex {
    /// The level's entries: the encoded key and its record ids as raw
    /// little-endian `u64`s, in key order, borrowed out of the buffer.
    pub fn entries<'a>(
        &'a self,
        loaded: &'a Loaded,
    ) -> impl Iterator<Item = (&'a [u8], &'a [u8])> + 'a {
        let buf = loaded.buf.as_slice();
        self.entries
            .iter()
            .map(move |(key, rids)| (&buf[key.start..key.end], &buf[rids.start..rids.end]))
    }

    /// How many distinct keys the level holds.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the level holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Loaded {
    /// Read a checkpoint.
    ///
    /// The whole file is checked as it is walked: a frame that does not add
    /// up, or a file that ends inside a frame, is refused rather than
    /// restored as far as it goes. A checkpoint is renamed into place only
    /// once it is whole, so a checkpoint that does not frame exactly is a
    /// checkpoint this build cannot trust.
    pub fn load(path: &Path) -> std::io::Result<Loaded> {
        let buf = std::fs::read(path)?;
        let header_len = if buf.starts_with(MAGIC) {
            MAGIC.len()
        } else if buf.starts_with(FIRST_MAGIC) {
            FIRST_MAGIC.len()
        } else if buf.starts_with(LEGACY_MAGIC) {
            LEGACY_MAGIC.len()
        } else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the file is not a checkpoint",
            ));
        };
        let body = &buf[header_len..];
        let (ranges, valid) = format::unframe(body);
        if valid != body.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the checkpoint is cut short: its last record is not whole",
            ));
        }
        let mut collections: Vec<LoadedCollection> = Vec::new();
        for (start, end) in ranges {
            let payload = &buf[header_len + start..header_len + end];
            let Some(kind) = payload.first() else {
                continue;
            };
            match *kind {
                KIND_COLLECTION => {
                    let Some((name, meta)) = decode_collection_head(&payload[1..]) else {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "a checkpoint's collection record cannot be read",
                        ));
                    };
                    collections.push(LoadedCollection {
                        name,
                        meta,
                        docs: Vec::new(),
                        indexes: Vec::new(),
                    });
                }
                KIND_DOCUMENT => {
                    let Some(collection) = collections.last_mut() else {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "a checkpoint holds a document outside a collection",
                        ));
                    };
                    let Some((rid, id_key, bytes)) =
                        locate_document(&payload[1..], header_len + start)
                    else {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "a checkpoint's document record cannot be read",
                        ));
                    };
                    collection.docs.push((rid, id_key, bytes));
                }
                KIND_INDEX => {
                    let Some(collection) = collections.last_mut() else {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "a checkpoint holds an index outside a collection",
                        ));
                    };
                    let Some(index) = locate_index(&payload[1..], header_len + start) else {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "a checkpoint's index record cannot be read",
                        ));
                    };
                    collection.indexes.push(index);
                }
                _ => {}
            }
        }
        Ok(Loaded { buf, collections })
    }

    /// The collections, in the order the file holds them.
    pub fn collections(&self) -> &[LoadedCollection] {
        &self.collections
    }
}

impl LoadedCollection {
    /// This collection's documents: the record id, the `_id` key and the
    /// record's own bytes, borrowed out of the checkpoint's buffer.
    pub fn documents<'a>(
        &'a self,
        loaded: &'a Loaded,
    ) -> impl Iterator<Item = (u64, &'a [u8], &'a [u8])> + 'a {
        let buf = loaded.buf.as_slice();
        self.docs.iter().map(move |(rid, id_key, bytes)| {
            (
                *rid,
                &buf[id_key.start..id_key.end],
                &buf[bytes.start..bytes.end],
            )
        })
    }

    /// The built index levels the checkpoint holds for this collection.
    pub fn indexes(&self) -> &[LoadedIndex] {
        &self.indexes
    }

    /// How many documents the collection holds.
    pub fn len(&self) -> usize {
        self.docs.len()
    }

    /// Whether the collection holds no documents.
    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }
}

/// Read a checkpoint back as materialised snapshots.
/// Read a checkpoint back.
pub fn read(path: &Path) -> std::io::Result<DatabaseSnapshot> {
    let buf = std::fs::read(path)?;
    let header_len = if buf.starts_with(MAGIC) {
        MAGIC.len()
    } else if buf.starts_with(LEGACY_MAGIC) {
        LEGACY_MAGIC.len()
    } else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the file is not a checkpoint",
        ));
    };
    let body = &buf[header_len..];
    let (ranges, _valid) = format::unframe(body);
    let mut snapshot = DatabaseSnapshot::default();
    let mut current: Option<CollectionSnapshot> = None;
    for (start, end) in ranges {
        let payload = &body[start..end];
        let Some(kind) = payload.first() else {
            continue;
        };
        match *kind {
            KIND_COLLECTION => {
                if let Some(collection) = current.take() {
                    snapshot.collections.push(collection);
                }
                let Some(collection) = decode_collection(&payload[1..]) else {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "a checkpoint's collection record cannot be read",
                    ));
                };
                current = Some(collection);
            }
            KIND_DOCUMENT => {
                let Some(collection) = current.as_mut() else {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "a checkpoint holds a document outside a collection",
                    ));
                };
                let Some((rid, id_key, bytes)) = decode_document(&payload[1..]) else {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "a checkpoint's document record cannot be read",
                    ));
                };
                collection.documents.push((rid, id_key, bytes));
            }
            KIND_INDEX => {
                let Some(collection) = current.as_mut() else {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "a checkpoint holds an index outside a collection",
                    ));
                };
                let Some(index) = decode_index(&payload[1..]) else {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "a checkpoint's index record cannot be read",
                    ));
                };
                collection.indexes.push(index);
            }
            _ => {}
        }
    }
    if let Some(collection) = current.take() {
        snapshot.collections.push(collection);
    }
    Ok(snapshot)
}

fn decode_collection(payload: &[u8]) -> Option<CollectionSnapshot> {
    let mut cur = Cursor::new(payload);
    let name = cur.string()?;
    let meta = cur.bytes()?;
    let meta: bson::Document = bson::from_slice(meta).ok()?;
    Some(CollectionSnapshot {
        name,
        meta,
        documents: Vec::new(),
        indexes: Vec::new(),
    })
}

fn decode_collection_head(payload: &[u8]) -> Option<(String, bson::Document)> {
    let mut cur = Cursor::new(payload);
    let name = cur.string()?;
    let meta = cur.bytes()?;
    let meta: bson::Document = bson::from_slice(meta).ok()?;
    Some((name, meta))
}

/// One index level, located in the file: its name, the facts the build
/// derived from the documents, and the ranges of its entries.
fn locate_index(payload: &[u8], start: usize) -> Option<LoadedIndex> {
    let mut cur = Cursor::new(payload);
    let name = cur.string()?;
    let numeric_types = cur.u8()?;
    let complete = cur.u8()? != 0;
    let count = cur.u32()? as usize;
    let base = start + 1;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let key = cur.take_range()?;
        let rids = cur.take_rids()?;
        entries.push((
            base + key.start..base + key.end,
            base + rids.start..base + rids.end,
        ));
    }
    Some(LoadedIndex {
        name,
        numeric_types,
        complete,
        entries,
    })
}

/// Where a document record's two byte strings sit in the file, given the
/// payload's absolute start in it.
fn locate_document(
    payload: &[u8],
    start: usize,
) -> Option<(u64, std::ops::Range<usize>, std::ops::Range<usize>)> {
    let rid = u64::from_le_bytes(payload.first_chunk::<8>()?.to_owned());
    let mut pos = 8usize;
    let take = |pos: &mut usize| -> Option<std::ops::Range<usize>> {
        let len_end = pos.checked_add(4)?;
        let len = u32::from_le_bytes(payload.get(*pos..len_end)?.try_into().ok()?) as usize;
        let from = len_end;
        let to = from.checked_add(len)?;
        payload.get(from..to)?;
        *pos = to;
        let base = start + 1;
        Some((base + from)..(base + to))
    };
    let id_key = take(&mut pos)?;
    let bytes = take(&mut pos)?;
    Some((rid, id_key, bytes))
}

fn decode_document(payload: &[u8]) -> Option<(u64, Vec<u8>, Vec<u8>)> {
    let mut cur = Cursor::new(payload);
    let rid = cur.u64()?;
    let id_key = cur.bytes()?.to_vec();
    let bytes = cur.bytes()?.to_vec();
    Some((rid, id_key, bytes))
}

fn decode_index(payload: &[u8]) -> Option<kryptondb_core::snapshot::IndexSnapshot> {
    let mut cur = Cursor::new(payload);
    let name = cur.string()?;
    let numeric_types = cur.u8()?;
    let complete = cur.u8()? != 0;
    let count = cur.u32()? as usize;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let key = cur.take_range()?;
        let rids = cur.take_rids()?;
        let rids = payload[rids]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|chunk| u64::from_le_bytes(*chunk))
            .collect();
        entries.push((payload[key].to_vec(), rids));
    }
    Some(kryptondb_core::snapshot::IndexSnapshot {
        name,
        numeric_types,
        complete,
        entries,
    })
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
        let byte = *self.buf.get(self.pos)?;
        self.pos += 1;
        Some(byte)
    }

    fn u32(&mut self) -> Option<u32> {
        let end = self.pos.checked_add(4)?;
        let bytes = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    /// The range of the length-prefixed byte string the cursor is on,
    /// without copying it.
    fn take_range(&mut self) -> Option<std::ops::Range<usize>> {
        let end = self.pos.checked_add(4)?;
        let len = u32::from_le_bytes(self.buf.get(self.pos..end)?.try_into().ok()?) as usize;
        self.pos = end;
        let end = self.pos.checked_add(len)?;
        self.buf.get(self.pos..end)?;
        let range = self.pos..end;
        self.pos = end;
        Some(range)
    }

    /// The range of `count` record ids the cursor is on, without copying
    /// them.
    fn take_rids(&mut self) -> Option<std::ops::Range<usize>> {
        let count = self.u32()? as usize;
        let len = count.checked_mul(8)?;
        let end = self.pos.checked_add(len)?;
        self.buf.get(self.pos..end)?;
        let range = self.pos..end;
        self.pos = end;
        Some(range)
    }

    fn u64(&mut self) -> Option<u64> {
        let end = self.pos.checked_add(8)?;
        let bytes = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(u64::from_le_bytes(bytes.try_into().ok()?))
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(4)?;
        let len = u32::from_le_bytes(self.buf.get(self.pos..end)?.try_into().ok()?) as usize;
        self.pos = end;
        let end = self.pos.checked_add(len)?;
        let bytes = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(bytes)
    }

    fn string(&mut self) -> Option<String> {
        std::str::from_utf8(self.bytes()?).ok().map(str::to_string)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    fn snapshot() -> DatabaseSnapshot {
        DatabaseSnapshot {
            collections: vec![
                CollectionSnapshot {
                    name: "a".into(),
                    meta: doc! { "uuid": "u1", "options": {}, "indexes": [] },
                    documents: vec![(1, vec![1, 2], vec![3, 4]), (2, vec![5, 6], vec![7, 8])],
                    indexes: vec![],
                },
                CollectionSnapshot {
                    name: "b".into(),
                    meta: doc! { "uuid": "u2", "options": {}, "indexes": [] },
                    documents: vec![(1, vec![9], vec![0])],
                    indexes: vec![],
                },
            ],
        }
    }

    #[test]
    fn a_checkpoint_round_trips() {
        let dir = std::env::temp_dir().join(format!("kryptondb-ckpt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("checkpoint.ckpt");
        write(&path, &snapshot()).unwrap();
        let back = read(&path).unwrap();
        assert_eq!(back.collections.len(), 2);
        assert_eq!(back.collections[0].name, "a");
        assert_eq!(back.collections[0].documents.len(), 2);
        assert_eq!(back.collections[0].documents[0].0, 1);
        assert_eq!(back.collections[0].documents[0].2, vec![3, 4]);
        assert_eq!(back.collections[1].name, "b");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_checkpoint_from_before_the_rename_still_reads() {
        let dir =
            std::env::temp_dir().join(format!("kryptondb-ckpt-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("checkpoint.ckpt");
        write(&path, &snapshot()).unwrap();

        let mut bytes = std::fs::read(&path).unwrap();
        bytes[..LEGACY_MAGIC.len()].copy_from_slice(LEGACY_MAGIC);
        std::fs::write(&path, bytes).unwrap();

        let back = read(&path).unwrap();
        assert_eq!(back.collections.len(), 2);
        assert_eq!(back.collections[0].name, "a");
        assert_eq!(back.collections[0].documents.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_is_not_a_checkpoint_is_refused() {
        let dir = std::env::temp_dir().join(format!("kryptondb-ckpt-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("checkpoint.ckpt");
        std::fs::write(&path, b"not a checkpoint").unwrap();
        assert!(read(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_generations_are_listed_oldest_first() {
        let dir = std::env::temp_dir().join(format!("kryptondb-ckpt-gen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db_dir = crate::log::db_dir(&dir, "app");
        std::fs::create_dir_all(&db_dir).unwrap();
        for generation in [3u64, 1, 2] {
            std::fs::write(db_dir.join(checkpoint_name(generation)), b"").unwrap();
        }
        assert_eq!(generations(&dir, "app").unwrap(), vec![1, 2, 3]);
        let (generation, path) = latest(&dir, "app").unwrap().unwrap();
        assert_eq!(generation, 3);
        assert!(path.ends_with(checkpoint_name(3)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
