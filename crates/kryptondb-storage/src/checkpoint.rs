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
//! "KDBCKPT3"                                  the file's magic
//! [collection]  the collection's name and its catalog
//! [document]    one document: the record id, the `_id` key, the bytes
//! [index head]  one index level: its name, its facts, its entry count
//! [index page]  a bounded batch of that level's entries
//! [collection]  the next collection
//! ...
//! ```
//!
//! The documents follow their collection, in record order, so the whole
//! file is one flat sequence: it is written in one pass and read back in
//! one pass, with no sorting and no tree to rebuild. It is written
//! STRAIGHT TO THE FILE, one frame at a time, not assembled in memory
//! first: a checkpoint is as large as its database, and a store that needs
//! twice a database's memory to write it down cannot checkpoint a large
//! one at all.
//!
//! # Why the index levels are paginated
//!
//! A frame's payload is bounded ([`crate::format::MAX_PAYLOAD`]), and the
//! reader refuses a longer one: a length it could not have written is a
//! torn tail. A single-field index level has one entry per distinct key,
//! so a level of a few hundred thousand keys written as ONE frame is over
//! that bound — and a checkpoint that cannot be read back is a store that
//! never starts again, while the log it covered was already cleared. The
//! header names the level's entry count and the pages carry it in batches
//! of at most [`INDEX_FRAME_TARGET`], so a level of any size is a sequence
//! of frames that each fit. The third format is that layout; the first two
//! still read (a second-format file holds a level in one frame, and a
//! first-format file holds no levels at all, so its indexes are rebuilt
//! from the documents).

use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use kryptondb_core::snapshot::{CollectionSnapshot, DatabaseSnapshot};

use crate::format;

/// The file's magic. A file that does not start with one of these is not
/// a checkpoint.
///
/// The third generation paginates a large index level into bounded frames
/// and writes the file as it goes instead of assembling it first.
const MAGIC: &[u8; 8] = b"KDBCKPT3";
/// The second generation: documents, catalogs and whole index levels, one
/// frame per level.
const SECOND_MAGIC: &[u8; 8] = b"KDBCKPT2";
/// The first generation: documents and catalogs, no index levels. A
/// checkpoint written by it still reads, with its indexes rebuilt.
const FIRST_MAGIC: &[u8; 8] = b"KDBCKPT1";
/// Accept checkpoints written before the product rename.
const LEGACY_MAGIC: &[u8; 8] = &[0x4d, 0x47, 0x58, 0x43, 0x4b, 0x50, 0x54, 0x31];

/// The record kinds.
const KIND_COLLECTION: u8 = 1;
const KIND_DOCUMENT: u8 = 2;
/// A whole index level in one frame: what the second format wrote, and
/// what this build still reads.
const KIND_INDEX: u8 = 3;
/// An index level's header: its name, its facts and its entry count. Its
/// entry pages follow.
const KIND_INDEX_HEADER: u8 = 4;
/// A bounded batch of one index level's entries, in key order.
const KIND_INDEX_ENTRIES: u8 = 5;

/// How much of one index level a single frame carries.
///
/// Four mebibytes: large enough that a million-entry level is a handful of
/// pages, small enough that the page a writer builds in memory is a fixed
/// cost no matter how large the level is.
pub const INDEX_FRAME_TARGET: usize = 4 * 1024 * 1024;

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

/// What one checkpoint holds, counted while it is written or verified.
///
/// The counts are the file's own statements about itself: a checkpoint
/// that was written whole and a checkpoint that only looks whole are told
/// apart by reading it back and comparing these against what the snapshot
/// had.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheckpointStats {
    /// How many collections the file holds.
    pub collections: usize,
    /// How many documents it holds.
    pub documents: u64,
    /// How many index levels it holds.
    pub index_levels: usize,
    /// How many index entries those levels hold, over every page.
    pub index_entries: u64,
    /// How many frames the file holds.
    pub frames: u64,
    /// The file's length in bytes.
    pub bytes: u64,
}

impl CheckpointStats {
    /// What a checkpoint of this snapshot must hold.
    pub fn of(snapshot: &DatabaseSnapshot) -> Self {
        let mut stats = Self {
            collections: snapshot.collections.len(),
            ..Self::default()
        };
        for collection in &snapshot.collections {
            stats.documents += collection.documents.len() as u64;
            stats.index_levels += collection.indexes.len();
            for index in &collection.indexes {
                stats.index_entries += index.entries.len() as u64;
            }
        }
        stats
    }

    /// Why a checkpoint that was read back is not the one that was
    /// written, or `None` when it is.
    pub fn disagreement(&self, expected: &Self) -> Option<String> {
        let mut wrong = Vec::new();
        if self.collections != expected.collections {
            wrong.push(format!(
                "{} collections, not {}",
                self.collections, expected.collections
            ));
        }
        if self.documents != expected.documents {
            wrong.push(format!(
                "{} documents, not {}",
                self.documents, expected.documents
            ));
        }
        if self.index_levels != expected.index_levels {
            wrong.push(format!(
                "{} index levels, not {}",
                self.index_levels, expected.index_levels
            ));
        }
        if self.index_entries != expected.index_entries {
            wrong.push(format!(
                "{} index entries, not {}",
                self.index_entries, expected.index_entries
            ));
        }
        if wrong.is_empty() {
            None
        } else {
            Some(format!(
                "the checkpoint that was written does not hold what was written to it: {}",
                wrong.join(", ")
            ))
        }
    }
}

/// Write a checkpoint.
///
/// The file is written to a temporary name and renamed: a crash leaves
/// either the old checkpoint or the new one, never a half-written file
/// under the name the recovery looks for. It is streamed to the file one
/// frame at a time, so the memory a checkpoint needs is one frame's, not
/// the database's.
pub fn write(path: &Path, snapshot: &DatabaseSnapshot) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    if let Some(parent) = tmp.parent() {
        let created = !parent.exists();
        std::fs::create_dir_all(parent)?;
        if created {
            // The directory that names the checkpoint is a new entry in
            // the root: it is not durable until the root is synced.
            if let Some(root) = parent.parent() {
                crate::log::fsync_dir(root)?;
            }
        }
    }
    if let Err(e) = write_whole(&tmp, snapshot) {
        // A half-written temporary file is not a checkpoint and must not
        // sit in the directory waiting to be mistaken for one.
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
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

/// Write the file's frames.
fn write_whole(path: &Path, snapshot: &DatabaseSnapshot) -> std::io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut out = BufWriter::with_capacity(256 * 1024, file);
    out.write_all(MAGIC)?;
    for collection in &snapshot.collections {
        let meta = bson::to_vec(&collection.meta)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        {
            let kind = [KIND_COLLECTION];
            let name_len = len_bytes(collection.name.len());
            let meta_len = len_bytes(meta.len());
            format::frame_parts(
                &mut out,
                &[
                    &kind,
                    &name_len,
                    collection.name.as_bytes(),
                    &meta_len,
                    &meta,
                ],
            )?;
        }
        for (rid, id_key, bytes) in &collection.documents {
            // The document's own bytes are written from the snapshot, not
            // copied into a payload first: this is the frame a checkpoint
            // has one of per document, and the copy would be the largest
            // cost of the whole write.
            let kind = [KIND_DOCUMENT];
            let rid = rid.to_le_bytes();
            let key_len = len_bytes(id_key.len());
            let bytes_len = len_bytes(bytes.len());
            format::frame_parts(
                &mut out,
                &[&kind, &rid, &key_len, id_key, &bytes_len, bytes],
            )?;
        }
        for index in &collection.indexes {
            write_index(&mut out, index)?;
        }
    }
    out.flush()?;
    let file = out.into_inner().map_err(|e| e.into_error())?;
    // The checkpoint must be on the disk before the log that it covers is
    // emptied: the caller clears the log the moment this returns.
    file.sync_all()
}

/// Write one index level: its header, then its entries in bounded pages.
fn write_index<W: Write>(
    out: &mut W,
    index: &kryptondb_core::snapshot::IndexSnapshot,
) -> std::io::Result<()> {
    {
        let kind = [KIND_INDEX_HEADER];
        let name_len = len_bytes(index.name.len());
        let facts = [index.numeric_types, u8::from(index.complete)];
        let count = (index.entries.len() as u64).to_le_bytes();
        format::frame_parts(
            out,
            &[&kind, &name_len, index.name.as_bytes(), &facts, &count],
        )?;
    }
    let mut page: Vec<u8> = Vec::with_capacity(INDEX_FRAME_TARGET.min(1 << 20));
    let mut entries = 0u32;
    for (key, rids) in &index.entries {
        let entry_len = 4 + key.len() + 4 + rids.len() * 8;
        if entries > 0 && page.len() + entry_len > INDEX_FRAME_TARGET {
            write_index_page(out, &mut page, &mut entries)?;
        }
        put_bytes(key, &mut page);
        page.extend_from_slice(&(rids.len() as u32).to_le_bytes());
        for rid in rids {
            page.extend_from_slice(&rid.to_le_bytes());
        }
        entries += 1;
    }
    if entries > 0 {
        write_index_page(out, &mut page, &mut entries)?;
    }
    Ok(())
}

/// Write one page of an index level, and start the next page empty.
fn write_index_page<W: Write>(
    out: &mut W,
    page: &mut Vec<u8>,
    entries: &mut u32,
) -> std::io::Result<()> {
    let kind = [KIND_INDEX_ENTRIES];
    let count = entries.to_le_bytes();
    format::frame_parts(out, &[&kind, &count, page])?;
    page.clear();
    *entries = 0;
    Ok(())
}

/// What a checkpoint's bytes say about themselves, checked as they are
/// read: the file's version, every frame's CRC, and the structure the
/// records have to have.
///
/// The file is walked with a fixed-size buffer, so verifying a checkpoint
/// costs one frame's memory however large the database is. This is what
/// the store runs on the checkpoint it just wrote, BEFORE the log it
/// covers is emptied: a checkpoint that does not read back is a log that
/// must not be cleared.
pub fn verify(path: &Path) -> std::io::Result<CheckpointStats> {
    let mut file = std::fs::File::open(path)?;
    let bytes = file.metadata()?.len();
    let mut reader = std::io::BufReader::with_capacity(256 * 1024, &mut file);
    let version = read_magic(&mut reader)?;
    let mut scratch: Vec<u8> = Vec::new();
    let mut walker = Walker::new(version);
    let mut stats = CheckpointStats {
        bytes,
        ..CheckpointStats::default()
    };
    let mut header = [0u8; format::HEADER_LEN];
    loop {
        match read_full(&mut reader, &mut header)? {
            0 => break,
            format::HEADER_LEN => {}
            _ => return Err(cut_short(path)),
        }
        let len = u32::from_le_bytes(header[0..4].try_into().expect("four bytes")) as usize;
        let crc = u32::from_le_bytes(header[4..8].try_into().expect("four bytes"));
        if len > format::MAX_PAYLOAD {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "{}: a record claims {len} bytes, over the {}-byte frame limit",
                    path.display(),
                    format::MAX_PAYLOAD
                ),
            ));
        }
        scratch.resize(len, 0);
        if read_full(&mut reader, &mut scratch)? != len {
            return Err(cut_short(path));
        }
        if crc32fast::hash(&scratch) != crc {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "{}: a record's checksum does not match its bytes",
                    path.display()
                ),
            ));
        }
        walker.record(&scratch, path)?;
        stats.frames += 1;
    }
    walker.finish(path)?;
    stats.collections = walker.collections;
    stats.documents = walker.documents;
    stats.index_levels = walker.index_levels;
    stats.index_entries = walker.index_entries;
    Ok(stats)
}

/// The first generation of the file's magic: what a reader may meet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Version {
    /// Insert documents only.
    First,
    /// Documents and whole-level index frames.
    Second,
    /// Documents and paginated index frames.
    Third,
}

/// Walk a checkpoint's records and check their structure.
///
/// It checks what a reader depends on: a document belongs to the
/// collection before it, an index belongs to a collection, a level's pages
/// carry exactly the entries its header promised, and no level is left
/// half read. A checkpoint that fails any of that cannot be restored as a
/// database, so the store must not treat it as one.
struct Walker {
    version: Version,
    collections: usize,
    documents: u64,
    index_levels: usize,
    index_entries: u64,
    /// The level whose pages are still arriving: its name, its promised
    /// entry count, and how many have been seen.
    open: Option<(String, u64, u64)>,
    in_collection: bool,
}

impl Walker {
    fn new(version: Version) -> Self {
        Self {
            version,
            collections: 0,
            documents: 0,
            index_levels: 0,
            index_entries: 0,
            open: None,
            in_collection: false,
        }
    }

    fn record(&mut self, payload: &[u8], path: &Path) -> std::io::Result<()> {
        let Some((&kind, body)) = payload.split_first() else {
            return Err(corrupt(path, "an empty record"));
        };
        match kind {
            KIND_COLLECTION => {
                self.close_level(path)?;
                let Some((_name, _meta)) = decode_collection_head(body) else {
                    return Err(corrupt(path, "a collection record that cannot be read"));
                };
                self.collections += 1;
                self.in_collection = true;
            }
            KIND_DOCUMENT => {
                if !self.in_collection {
                    return Err(corrupt(path, "a document outside a collection"));
                }
                if body.len() < 8 {
                    return Err(corrupt(path, "a document record that cannot be read"));
                }
                let mut pos = 8usize;
                for _ in 0..2 {
                    let Some(next) = skip_bytes(body, pos) else {
                        return Err(corrupt(path, "a document record that cannot be read"));
                    };
                    pos = next;
                }
                if pos != body.len() {
                    return Err(corrupt(path, "a document record with trailing bytes"));
                }
                self.documents += 1;
            }
            KIND_INDEX => {
                // The second format: one frame holds the whole level.
                if self.version != Version::Second {
                    return Err(corrupt(
                        path,
                        "a whole index level in a checkpoint that does not write them",
                    ));
                }
                if !self.in_collection {
                    return Err(corrupt(path, "an index outside a collection"));
                }
                self.close_level(path)?;
                let Some((name, entries)) = parse_whole_level(body) else {
                    return Err(corrupt(path, "an index record that cannot be read"));
                };
                let _ = name;
                self.index_levels += 1;
                self.index_entries += entries;
            }
            KIND_INDEX_HEADER => {
                if !self.in_collection {
                    return Err(corrupt(path, "an index outside a collection"));
                }
                if self.version != Version::Third {
                    return Err(corrupt(
                        path,
                        "a paginated index level in a checkpoint that predates them",
                    ));
                }
                self.close_level(path)?;
                let Some((name, _numeric_types, _complete, count)) = parse_level_head(body) else {
                    return Err(corrupt(path, "an index header that cannot be read"));
                };
                self.index_levels += 1;
                self.open = Some((name, count, 0));
            }
            KIND_INDEX_ENTRIES => {
                if self.version != Version::Third {
                    return Err(corrupt(
                        path,
                        "an index page in a checkpoint that predates them",
                    ));
                }
                let Some((name, expected, seen)) = self.open.as_mut() else {
                    return Err(corrupt(path, "an index page with no level before it"));
                };
                let Some((count, entries)) = parse_level_page(body) else {
                    return Err(corrupt(path, "an index page that cannot be read"));
                };
                let _ = name;
                *seen += entries;
                if *seen > *expected {
                    return Err(corrupt(
                        path,
                        "an index level with more entries than it promised",
                    ));
                }
                self.index_entries += entries;
                let _ = count;
            }
            other => {
                return Err(corrupt(
                    path,
                    &format!("a record of an unknown kind ({other})"),
                ))
            }
        }
        Ok(())
    }

    fn close_level(&mut self, path: &Path) -> std::io::Result<()> {
        if let Some((name, expected, seen)) = self.open.take() {
            if seen != expected {
                return Err(corrupt(
                    path,
                    &format!("the index level {name} holds {seen} of its {expected} entries"),
                ));
            }
        }
        Ok(())
    }

    fn finish(&mut self, path: &Path) -> std::io::Result<()> {
        self.close_level(path)
    }
}

/// The magic at the start of a checkpoint, and which generation it is.
fn read_magic<R: Read>(reader: &mut R) -> std::io::Result<Version> {
    let mut magic = [0u8; 8];
    if read_full(reader, &mut magic)? != magic.len() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the file is not a checkpoint: it is shorter than a magic",
        ));
    }
    let version = version_of(&magic).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the file is not a checkpoint",
        )
    })?;
    Ok(version)
}

/// Which generation of the format this magic belongs to.
fn version_of(magic: &[u8]) -> Option<Version> {
    if magic == MAGIC {
        Some(Version::Third)
    } else if magic == SECOND_MAGIC {
        Some(Version::Second)
    } else if magic == FIRST_MAGIC || magic == LEGACY_MAGIC {
        Some(Version::First)
    } else {
        None
    }
}

/// Read until `buf` is full or the reader ends, and say how much landed.
fn read_full<R: Read>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

fn cut_short(path: &Path) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!(
            "{}: the checkpoint is cut short: its last record is not whole",
            path.display()
        ),
    )
}

fn corrupt(path: &Path, what: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("{}: the checkpoint holds {what}", path.display()),
    )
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
    /// The entries the level's header promised.
    expected: u64,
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
    /// up, a file that ends inside a frame, or an index level whose pages
    /// do not add up to the count its header promised is refused rather
    /// than restored as far as it goes. A checkpoint is renamed into place
    /// only once it is whole, so a checkpoint that does not frame exactly is
    /// a checkpoint this build cannot trust.
    pub fn load(path: &Path) -> std::io::Result<Loaded> {
        let buf = std::fs::read(path)?;
        let version = buf.get(0..8).and_then(version_of).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the file is not a checkpoint",
            )
        })?;
        let header_len = 8usize;
        let body = &buf[header_len..];
        let (ranges, valid) = format::unframe(body);
        if valid != body.len() {
            return Err(cut_short(path));
        }
        let mut collections: Vec<LoadedCollection> = Vec::new();
        for (start, end) in ranges {
            let payload = &buf[header_len + start..header_len + end];
            let Some(kind) = payload.first() else {
                return Err(corrupt(path, "an empty record"));
            };
            match *kind {
                KIND_COLLECTION => {
                    let Some((name, meta)) = decode_collection_head(&payload[1..]) else {
                        return Err(corrupt(path, "a collection record that cannot be read"));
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
                        return Err(corrupt(path, "a document outside a collection"));
                    };
                    let Some((rid, id_key, bytes)) =
                        locate_document(&payload[1..], header_len + start)
                    else {
                        return Err(corrupt(path, "a document record that cannot be read"));
                    };
                    collection.docs.push((rid, id_key, bytes));
                }
                KIND_INDEX => {
                    if version != Version::Second {
                        return Err(corrupt(
                            path,
                            "a whole index level in a checkpoint that does not write them",
                        ));
                    }
                    let Some(collection) = collections.last_mut() else {
                        return Err(corrupt(path, "an index outside a collection"));
                    };
                    let Some(index) = locate_index(&payload[1..], header_len + start) else {
                        return Err(corrupt(path, "an index record that cannot be read"));
                    };
                    collection.indexes.push(index);
                }
                KIND_INDEX_HEADER => {
                    if version != Version::Third {
                        return Err(corrupt(
                            path,
                            "a paginated index level in a checkpoint that predates them",
                        ));
                    }
                    let Some(collection) = collections.last_mut() else {
                        return Err(corrupt(path, "an index outside a collection"));
                    };
                    let Some((name, numeric_types, complete, expected)) =
                        parse_level_head(&payload[1..])
                    else {
                        return Err(corrupt(path, "an index header that cannot be read"));
                    };
                    collection.indexes.push(LoadedIndex {
                        name,
                        numeric_types,
                        complete,
                        expected,
                        entries: Vec::new(),
                    });
                }
                KIND_INDEX_ENTRIES => {
                    if version != Version::Third {
                        return Err(corrupt(
                            path,
                            "an index page in a checkpoint that predates them",
                        ));
                    }
                    // A level's pages follow its header, and the header
                    // follows the collection it belongs to: the page is the
                    // last level of the last collection, or the file is not
                    // one this writer produced.
                    let Some(index) = collections
                        .last_mut()
                        .and_then(|collection| collection.indexes.last_mut())
                    else {
                        return Err(corrupt(path, "an index page with no level before it"));
                    };
                    let Some((_count, entries)) =
                        locate_level_page(&payload[1..], header_len + start)
                    else {
                        return Err(corrupt(path, "an index page that cannot be read"));
                    };
                    index.entries.extend(entries);
                }
                other => {
                    return Err(corrupt(
                        path,
                        &format!("a record of an unknown kind ({other})"),
                    ))
                }
            }
        }
        for collection in &collections {
            for_index_levels(collection, path)?;
        }
        Ok(Loaded { buf, collections })
    }

    /// The collections, in the order the file holds them.
    pub fn collections(&self) -> &[LoadedCollection] {
        &self.collections
    }
}

/// Refuse a level whose pages do not add up to the count its header
/// promised: restoring it would install a level that answers as if the
/// missing keys did not exist.
fn for_index_levels(collection: &LoadedCollection, path: &Path) -> std::io::Result<()> {
    for index in &collection.indexes {
        if index.entries.len() as u64 != index.expected {
            return Err(corrupt(
                path,
                &format!(
                    "the index level {} holds {} of its {} entries",
                    index.name,
                    index.entries.len(),
                    index.expected
                ),
            ));
        }
    }
    Ok(())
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

/// Read a checkpoint back.
pub fn read(path: &Path) -> std::io::Result<DatabaseSnapshot> {
    let loaded = Loaded::load(path)?;
    let mut snapshot = DatabaseSnapshot::default();
    for collection in loaded.collections() {
        let mut out = CollectionSnapshot {
            name: collection.name.clone(),
            meta: collection.meta.clone(),
            documents: Vec::with_capacity(collection.len()),
            indexes: Vec::with_capacity(collection.indexes().len()),
        };
        for (rid, id_key, bytes) in collection.documents(&loaded) {
            out.documents.push((rid, id_key.to_vec(), bytes.to_vec()));
        }
        for index in collection.indexes() {
            let mut entries = Vec::with_capacity(index.len());
            for (key, rids) in index.entries(&loaded) {
                let rids = rids
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|chunk| u64::from_le_bytes(*chunk))
                    .collect();
                entries.push((key.to_vec(), rids));
            }
            out.indexes.push(kryptondb_core::snapshot::IndexSnapshot {
                name: index.name.clone(),
                numeric_types: index.numeric_types,
                complete: index.complete,
                entries,
            });
        }
        snapshot.collections.push(out);
    }
    Ok(snapshot)
}

fn decode_collection_head(payload: &[u8]) -> Option<(String, bson::Document)> {
    let mut cur = Cursor::new(payload);
    let name = cur.string()?;
    let meta = cur.bytes()?;
    let meta: bson::Document = bson::from_slice(meta).ok()?;
    cur.finish()?;
    Some((name, meta))
}

/// One index level, located in the file: its name, the facts the build
/// derived from the documents, and the ranges of its entries.
fn locate_index(payload: &[u8], start: usize) -> Option<LoadedIndex> {
    let mut cur = Cursor::new(payload);
    let name = cur.string()?;
    let numeric_types = cur.u8()?;
    let complete = cur.u8()? != 0;
    // The second format counted a level's entries in a `u32`: a level was
    // one frame, so it could not outgrow one.
    let count = cur.u32()? as u64;
    let base = start + 1;
    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let key = cur.take_range()?;
        let rids = cur.take_rids()?;
        entries.push((
            base + key.start..base + key.end,
            base + rids.start..base + rids.end,
        ));
    }
    cur.finish()?;
    Some(LoadedIndex {
        name,
        numeric_types,
        complete,
        expected: count,
        entries,
    })
}

/// An index level's header: its name, its facts, and its entry count.
fn parse_level_head(payload: &[u8]) -> Option<(String, u8, bool, u64)> {
    let mut cur = Cursor::new(payload);
    let name = cur.string()?;
    let numeric_types = cur.u8()?;
    let complete = cur.u8()? != 0;
    let count = cur.u64()?;
    cur.finish()?;
    Some((name, numeric_types, complete, count))
}

/// Where one entry's key and record ids sit in the file.
type EntryRanges = (std::ops::Range<usize>, std::ops::Range<usize>);

/// One page of an index level: how many entries it holds, and where they
/// sit.
fn locate_level_page(payload: &[u8], start: usize) -> Option<(u32, Vec<EntryRanges>)> {
    let mut cur = Cursor::new(payload);
    let count = cur.u32()?;
    let base = start + 1;
    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let key = cur.take_range()?;
        let rids = cur.take_rids()?;
        entries.push((
            base + key.start..base + key.end,
            base + rids.start..base + rids.end,
        ));
    }
    cur.finish()?;
    Some((count, entries))
}

/// A whole index level in one frame (the second format), counted.
fn parse_whole_level(payload: &[u8]) -> Option<(String, u64)> {
    let mut cur = Cursor::new(payload);
    let name = cur.string()?;
    cur.u8()?;
    cur.u8()?;
    let count = cur.u32()? as u64;
    for _ in 0..count {
        cur.take_range()?;
        cur.take_rids()?;
    }
    cur.finish()?;
    Some((name, count))
}

/// Count the entries one index page carries, checking its framing.
fn parse_level_page(payload: &[u8]) -> Option<(u32, u64)> {
    let mut cur = Cursor::new(payload);
    let count = cur.u32()?;
    for _ in 0..count {
        cur.take_range()?;
        cur.take_rids()?;
    }
    cur.finish()?;
    Some((count, count as u64))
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

/// Step over one length-prefixed byte string, without looking inside it.
fn skip_bytes(payload: &[u8], pos: usize) -> Option<usize> {
    let len_end = pos.checked_add(4)?;
    let len = u32::from_le_bytes(payload.get(pos..len_end)?.try_into().ok()?) as usize;
    let end = len_end.checked_add(len)?;
    payload.get(len_end..end)?;
    Some(end)
}

fn put_bytes(bytes: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn len_bytes(len: usize) -> [u8; 4] {
    (len as u32).to_le_bytes()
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

    fn u64(&mut self) -> Option<u64> {
        let end = self.pos.checked_add(8)?;
        let bytes = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(u64::from_le_bytes(bytes.try_into().ok()?))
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

    /// The payload must be consumed exactly: a record with trailing bytes
    /// is not a record this build wrote.
    fn finish(&self) -> Option<()> {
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
    use bson::doc;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("kryptondb-ckpt-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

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
        let dir = temp("roundtrip");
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
    fn a_checkpoint_verifies_against_its_snapshot() {
        let dir = temp("verify");
        let path = dir.join("checkpoint.ckpt");
        let mut snapshot = snapshot();
        snapshot.collections[0].indexes = vec![kryptondb_core::snapshot::IndexSnapshot {
            name: "n_1".into(),
            numeric_types: 0b1,
            complete: true,
            entries: vec![(vec![1], vec![1, 2]), (vec![2], vec![3])],
        }];
        write(&path, &snapshot).unwrap();
        let stats = verify(&path).unwrap();
        assert_eq!(stats.disagreement(&CheckpointStats::of(&snapshot)), None);
        assert_eq!(stats.documents, 3);
        assert_eq!(stats.index_levels, 1);
        assert_eq!(stats.index_entries, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_checkpoint_from_before_the_rename_still_reads() {
        let dir = temp("legacy");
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
        let dir = temp("bad");
        let path = dir.join("checkpoint.ckpt");
        std::fs::write(&path, b"not a checkpoint").unwrap();
        assert!(read(&path).is_err());
        assert!(verify(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_generations_are_listed_oldest_first() {
        let dir = temp("gen");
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

    /// A level too large for one frame: the pager splits it, the reader
    /// joins it back, and nothing about it is ambiguous.
    #[test]
    fn an_index_level_larger_than_a_frame_is_paginated() {
        let dir = temp("paged");
        let path = dir.join("checkpoint.ckpt");
        // 400 000 entries of a 40-byte key: about 20 MiB, past both the
        // 16 MiB frame the store used to cap at and the 4 MiB page size.
        let entries: Vec<(Vec<u8>, Vec<u64>)> = (0..400_000u64)
            .map(|i| {
                let mut key = vec![0x0fu8; 32];
                key[..8].copy_from_slice(&i.to_be_bytes());
                (key, vec![i])
            })
            .collect();
        let mut snapshot = snapshot();
        snapshot.collections[0].indexes = vec![kryptondb_core::snapshot::IndexSnapshot {
            name: "big_1".into(),
            numeric_types: 0,
            complete: true,
            entries: entries.clone(),
        }];
        write(&path, &snapshot).unwrap();

        let stats = verify(&path).unwrap();
        assert_eq!(stats.index_entries, 400_000);
        assert!(
            stats.frames > 6,
            "the level is several pages, not one frame: {} frames",
            stats.frames
        );

        let loaded = Loaded::load(&path).unwrap();
        let level = &loaded.collections()[0].indexes()[0];
        assert_eq!(level.len(), 400_000);
        let first = level.entries(&loaded).next().unwrap();
        assert_eq!(first.0, entries[0].0.as_slice());
        let last = level.entries(&loaded).last().unwrap();
        assert_eq!(last.0, entries[399_999].0.as_slice());
        // Every key, in order: a page boundary that dropped or repeated an
        // entry would show up here.
        for (index, (key, rids)) in level.entries(&loaded).enumerate() {
            assert_eq!(key, entries[index].0.as_slice(), "entry {index}");
            assert_eq!(
                u64::from_le_bytes(rids.as_chunks::<8>().0[0]),
                entries[index].1[0],
                "entry {index}'s record id"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_format_checkpoint_still_reads_its_whole_level() {
        let dir = temp("v2");
        let path = dir.join("checkpoint.ckpt");
        let mut snapshot = snapshot();
        snapshot.collections[0].indexes = vec![kryptondb_core::snapshot::IndexSnapshot {
            name: "n_1".into(),
            numeric_types: 2,
            complete: false,
            entries: vec![(vec![7], vec![1]), (vec![8], vec![2])],
        }];
        write(&path, &snapshot).unwrap();

        // Rewrite the file the way the second format wrote one: one frame
        // per level, and the older magic.
        let bytes = std::fs::read(&path).unwrap();
        let mut old = Vec::with_capacity(bytes.len());
        old.extend_from_slice(SECOND_MAGIC);
        let mut pos = 8usize;
        let mut pages: Option<Vec<u8>> = None;
        while pos + 8 <= bytes.len() {
            let len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
            let end = pos + 8 + len;
            if end > bytes.len() {
                break;
            }
            let payload = &bytes[pos + 8..end];
            match payload[0] {
                KIND_INDEX_HEADER => {
                    // Hold the head back: its pages are joined into it.
                    pages = Some(payload[1..].to_vec());
                }
                KIND_INDEX_ENTRIES => {
                    let head = pages.as_mut().expect("a page follows its header");
                    head.extend_from_slice(&payload[5..]);
                }
                _ => {
                    if let Some(head) = pages.take() {
                        let whole = second_format_level(&head);
                        old.extend_from_slice(&(whole.len() as u32).to_le_bytes());
                        old.extend_from_slice(&crc32fast::hash(&whole).to_le_bytes());
                        old.extend_from_slice(&whole);
                    }
                    old.extend_from_slice(&bytes[pos..end]);
                }
            }
            pos = end;
        }
        if let Some(head) = pages.take() {
            let whole = second_format_level(&head);
            old.extend_from_slice(&(whole.len() as u32).to_le_bytes());
            old.extend_from_slice(&crc32fast::hash(&whole).to_le_bytes());
            old.extend_from_slice(&whole);
        }
        std::fs::write(&path, &old).unwrap();

        let loaded = Loaded::load(&path).unwrap();
        let level = &loaded.collections()[0].indexes()[0];
        assert_eq!(level.len(), 2);
        assert_eq!(level.numeric_types, 2);
        assert!(!level.complete);
        let keys: Vec<&[u8]> = level.entries(&loaded).map(|(key, _)| key).collect();
        assert_eq!(keys, vec![vec![7].as_slice(), vec![8].as_slice()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One level written the second format's way: kind 3, the entry count
    /// as a `u32`, then every entry.
    fn second_format_level(head: &[u8]) -> Vec<u8> {
        let mut out = vec![KIND_INDEX];
        // The name, the level's two fact bytes, then the entry count in
        // the four bytes the second format gave it.
        let name_len = u32::from_le_bytes(head[0..4].try_into().unwrap()) as usize;
        out.extend_from_slice(&head[..4 + name_len]);
        out.extend_from_slice(&head[4 + name_len..6 + name_len]);
        let count = u64::from_le_bytes(head[6 + name_len..14 + name_len].try_into().unwrap());
        out.extend_from_slice(&(count as u32).to_le_bytes());
        out.extend_from_slice(&head[14 + name_len..]);
        out
    }
}
