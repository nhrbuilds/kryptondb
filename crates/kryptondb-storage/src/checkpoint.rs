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
/// checkpoint.
const MAGIC: &[u8; 8] = b"KDBCKPT1";
/// Accept checkpoints written before the product rename.
const LEGACY_MAGIC: &[u8; 8] = &[0x4d, 0x47, 0x58, 0x43, 0x4b, 0x50, 0x54, 0x31];

/// The record kinds.
const KIND_COLLECTION: u8 = 1;
const KIND_DOCUMENT: u8 = 2;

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
    Ok(())
}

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
    })
}

fn decode_document(payload: &[u8]) -> Option<(u64, Vec<u8>, Vec<u8>)> {
    let mut cur = Cursor::new(payload);
    let rid = cur.u64()?;
    let id_key = cur.bytes()?.to_vec();
    let bytes = cur.bytes()?.to_vec();
    Some((rid, id_key, bytes))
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
                },
                CollectionSnapshot {
                    name: "b".into(),
                    meta: doc! { "uuid": "u2", "options": {}, "indexes": [] },
                    documents: vec![(1, vec![9], vec![0])],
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
