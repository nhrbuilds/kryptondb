//! The recovery: reading the logs back into the engine.
//!
//! A restart replays every database's log, in the order the records were
//! written. The store comes back exactly as it was: the same records, at
//! the same record ids, in the same order.
//!
//! The replay restores the DOCUMENTS. The catalog, a collection's
//! existence, its options, its index definitions, is carried by the
//! checkpoint, which is a separate mechanism; a log alone restores the
//! documents of the collections it names.

use std::collections::HashMap;
use std::path::Path;

use kryptondb_core::Engine;

use crate::format::RecordRef;
use crate::log::db_dir;
use crate::wal;

/// What a recovery restored.
#[derive(Debug, Default)]
pub struct Recovery {
    /// The databases that were restored.
    pub databases: Vec<String>,
    /// The records that were replayed.
    pub records: usize,
    /// The documents that were restored.
    pub documents: usize,
    /// The checkpoints that were read.
    pub checkpoints: usize,
    /// The catalogs that were restored.
    pub catalogs: usize,
    /// The logs that had a torn tail, a crash during a write. Their
    /// whole records before the tear survived.
    pub torn: usize,
}

/// A recovery failure, as an I/O error: the log or the checkpoint is not
/// something this build can read.
fn invalid_data(e: kryptondb_core::EngineError) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string())
}

/// Restore every database under `root` into `engine`.
///
/// The newest checkpoint comes first, and the log is replayed on top of
/// it: the checkpoint holds everything up to the moment it was taken, and
/// the log holds what came after.
///
/// A log that cannot be read is an error: starting with a database that
/// was only half restored is worse than not starting at all.
pub fn recover_into(root: &Path, engine: &Engine) -> std::io::Result<Recovery> {
    let mut report = Recovery::default();
    // The catalogs are collected here and applied at the END: an index's
    // ENTRIES are built from the documents, so a catalog applied before
    // the documents would build empty indexes, and a query riding an
    // empty index answers wrongly.
    let mut catalogs: HashMap<(String, String), bson::Document> = HashMap::new();
    for db in crate::log::FileLog::databases(root)? {
        // The base: a forked database's base is its parent's checkpoint.
        // The parent's documents are the fork's documents, and only the
        // fork's own log holds what came after.
        if let Some((source, generation, offset)) = base(root, &db)? {
            // The parent's checkpoint: the state the parent had before
            // its log took over.
            let path = crate::checkpoint::checkpoint_path(root, &source, generation);
            if path.exists() {
                let snapshot = crate::checkpoint::read(&path)?;
                report.checkpoints += 1;
                for collection in snapshot.collections {
                    report.documents += collection.documents.len();
                    catalogs.insert(
                        (db.clone(), collection.name.clone()),
                        collection.meta.clone(),
                    );
                    // The documents are borrowed out of the snapshot and
                    // copied once, where they reach the store.
                    engine
                        .replay_documents(
                            &db,
                            &collection.name,
                            collection.documents.iter().map(|(rid, id_key, bytes)| {
                                (*rid, id_key.as_slice(), bytes.as_slice())
                            }),
                        )
                        .map_err(invalid_data)?;
                }
            }
            // The parent's catalog: the fork inherited it, so the fork's
            // index definitions are the parent's.
            for (name, meta) in self::catalogs(root, &source)? {
                catalogs.insert((db.clone(), name), meta);
            }
            // The parent's log, up to the fork: the writes the parent
            // made between the checkpoint and the fork are the fork's
            // too, and the writes it made after the fork are not.
            let parent_log = db_dir(root, &source).join("wal.log");
            replay_log(&parent_log, Some(offset), &source, &db, engine, &mut report)?;
            // The fork now holds exactly what it inherited, and nothing it
            // wrote itself. That state is its fork base: recording it here is
            // what keeps a restart from resetting every branch's base to zero
            // and charging it for the template's whole size again.
            engine.set_fork_base_from_state(&db);
        }
        // The checkpoint: the database's whole state at the moment it was
        // taken, with its catalog.
        if let Some((_generation, path)) = crate::checkpoint::latest(root, &db)? {
            let snapshot = crate::checkpoint::read(&path)?;
            report.checkpoints += 1;
            for collection in snapshot.collections {
                report.documents += collection.documents.len();
                catalogs.insert(
                    (db.clone(), collection.name.clone()),
                    collection.meta.clone(),
                );
                engine
                    .replay_documents(
                        &db,
                        &collection.name,
                        collection.documents.iter().map(|(rid, id_key, bytes)| {
                            (*rid, id_key.as_slice(), bytes.as_slice())
                        }),
                    )
                    .map_err(invalid_data)?;
            }
        }
        let path = db_dir(root, &db).join("wal.log");
        replay_log(&path, None, &db, &db, engine, &mut report)?;
        report.databases.push(db);
    }
    // The catalogs: a collection's uuid, its options and its index
    // definitions. They come LAST, because the indexes are BUILT from
    // the documents, a catalog applied before the documents would build
    // empty indexes.
    for db in crate::log::FileLog::databases(root)? {
        for (name, meta) in self::catalogs(root, &db)? {
            catalogs.insert((db.clone(), name), meta);
        }
    }
    let mut keys: Vec<(String, String)> = catalogs.keys().cloned().collect();
    keys.sort();
    for key in keys {
        let meta = &catalogs[&key];
        engine
            .replay_collection_meta(&key.0, &key.1, meta)
            .map_err(invalid_data)?;
        report.catalogs += 1;
    }
    Ok(report)
}

/// Replay one log into the engine.
///
/// `limit` stops the replay at a byte offset, the fork's base needs the
/// parent's log only up to the moment of the fork, and the parent's later
/// writes are not the fork's.
#[allow(clippy::too_many_arguments)]
fn replay_log(
    path: &Path,
    limit: Option<u64>,
    owner: &str,
    into: &str,
    engine: &Engine,
    report: &mut Recovery,
) -> std::io::Result<()> {
    let recovered = wal::recover(path)?;
    if recovered.torn {
        report.torn += 1;
    }
    // The collection names: the ids the records use are named by the
    // records that came before them. The name is read out of the log's
    // own bytes, no copy of the document, one string per collection.
    let mut names: HashMap<u32, String> = HashMap::new();
    for (start, end) in recovered.ranges() {
        let payload = &recovered.bytes()[*start..*end];
        if let Some((id, name)) = crate::format::defined_collection(payload) {
            names.insert(id, name.to_string());
        }
    }
    // The pending batch of inserts: a run of inserts for one collection
    // goes in as a batch, one lock for the whole run.
    //
    // The batch BORROWS the log's bytes: a record's document is a slice
    // of the file, and the copy happens once, where it reaches the
    // store.
    let mut batch: Vec<(u64, &[u8], &[u8])> = Vec::new();
    let mut batch_coll: Option<String> = None;
    for (index, record) in recovered.records().enumerate() {
        // The fork's base stops at the offset: the parent's writes after
        // the fork are not the fork's.
        if let Some(limit) = limit {
            if recovered.ends.get(index).copied().unwrap_or(0) > limit {
                break;
            }
        }
        match record {
            RecordRef::DefineCollection { .. } => continue,
            RecordRef::Insert {
                coll,
                rid,
                id_key,
                bytes,
            } => {
                let coll = collection_name(&names, coll, owner)?;
                if batch_coll.as_deref() != Some(coll) {
                    flush_batch(&mut batch, &mut batch_coll, into, engine)?;
                    batch_coll = Some(coll.to_string());
                }
                batch.push((rid, id_key, bytes));
                report.records += 1;
                report.documents += 1;
            }
            RecordRef::Replace { coll, rid, bytes } => {
                let coll = collection_name(&names, coll, owner)?;
                flush_batch(&mut batch, &mut batch_coll, into, engine)?;
                engine
                    .replay_replace(into, coll, rid, bytes)
                    .map_err(invalid_data)?;
                report.records += 1;
                report.documents += 1;
            }
            RecordRef::Delete { coll, rid, id_key } => {
                let coll = collection_name(&names, coll, owner)?;
                flush_batch(&mut batch, &mut batch_coll, into, engine)?;
                engine
                    .replay_delete(into, coll, rid, id_key)
                    .map_err(invalid_data)?;
                report.records += 1;
            }
        }
    }
    flush_batch(&mut batch, &mut batch_coll, into, engine)?;
    Ok(())
}

/// The name of the collection a record belongs to.
///
/// A record whose collection was never named means the log is
/// inconsistent, and a record that cannot be placed cannot be restored.
fn collection_name<'a>(
    names: &'a HashMap<u32, String>,
    coll: u32,
    owner: &str,
) -> std::io::Result<&'a str> {
    names.get(&coll).map(String::as_str).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("the durable log of {owner} holds a record for an unnamed collection"),
        )
    })
}

/// Put a pending batch of inserts into the store.
///
/// The batch's bytes are copied once, here, where they reach the store.
///
/// A failure is the recovery's failure: a batch that cannot be restored
/// is a database that would come up with documents missing, and a
/// database that comes up missing documents answers wrongly.
fn flush_batch<'a>(
    batch: &mut Vec<(u64, &'a [u8], &'a [u8])>,
    batch_coll: &mut Option<String>,
    into: &str,
    engine: &Engine,
) -> std::io::Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    if let Some(coll) = batch_coll.take() {
        engine
            .replay_documents(into, &coll, std::mem::take(batch))
            .map_err(invalid_data)?;
    }
    batch.clear();
    Ok(())
}

/// A database's base: the parent's name and the parent's checkpoint
/// generation the fork starts from.
fn base(root: &Path, db: &str) -> std::io::Result<Option<(String, u64, u64)>> {
    let path = db_dir(root, db).join("base");
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let doc: bson::Document = bson::from_slice(&bytes).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("the base of {db} cannot be read"),
        )
    })?;
    let source = doc
        .get_str("source")
        .ok()
        .map(str::to_string)
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("the base of {db} names no source"),
            )
        })?;
    let generation = doc.get_i64("generation").map(|g| g as u64).unwrap_or(0);
    let offset = doc.get_i64("offset").map(|o| o as u64).unwrap_or(0);
    Ok(Some((source, generation, offset)))
}

/// A database's collections' catalogs: the collection's name and its
/// metadata.
fn catalogs(root: &Path, db: &str) -> std::io::Result<Vec<(String, bson::Document)>> {
    let dir = crate::log::db_dir(root, db);
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let Some(encoded) = file_name.strip_suffix(".catalog") else {
            continue;
        };
        let bytes = std::fs::read(entry.path())?;
        let Ok(meta) = bson::from_slice::<bson::Document>(&bytes) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("the catalog of {db}.{encoded} cannot be read"),
            ));
        };
        out.push((crate::log::decode_name(encoded), meta));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}
