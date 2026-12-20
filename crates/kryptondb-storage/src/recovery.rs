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

use std::collections::{HashMap, HashSet};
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
    /// The branches that came back with a TTL deadline.
    pub ttls: usize,
    /// The branches whose TTL ran out while the server was down. They are
    /// dropped here, during the restart, rather than handed back to a
    /// client that connects before the janitor's next tick.
    pub expired: Vec<String>,
    /// The databases that came back with lifecycle state of their own: a
    /// pin, a seal, a memory ceiling or a grace deadline.
    pub states: usize,
    /// The renamed collections that were moved to their new name.
    pub renames: usize,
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
    // The remains of an interrupted fork or drop go BEFORE anything reads
    // the store: an empty branch directory that reaches the replay is
    // registered as a database, and a client connecting to that
    // `template__token` name then finds a database and skips the fork.
    crate::log::sweep_orphan_dirs(root);
    // A drop that was interrupted after its record was durable is finished
    // here, for the same reason: the database it removed is not restored,
    // and a directory no fork needs must not survive the start either.
    crate::log::sweep_dropped(root);
    // The catalogs are collected here and applied at the END: an index's
    // ENTRIES are built from the documents, so a catalog applied before
    // the documents would build empty indexes, and a query riding an
    // empty index answers wrongly.
    let mut catalogs: HashMap<(String, String), bson::Document> = HashMap::new();
    // The checkpoints still open, so the index levels they hold can be
    // applied once the catalogs are: a level needs its collection's
    // definition, and the definitions arrive after every document.
    let mut held: Vec<(String, crate::checkpoint::Loaded)> = Vec::new();
    // The index levels a checkpoint wrote down, per database and collection.
    let mut restored_levels: HashMap<(String, String), HashSet<String>> = HashMap::new();
    let mut dropped: Vec<String> = Vec::new();
    let mut deadlines: Vec<(String, i64, i64)> = Vec::new();
    for db in crate::log::FileLog::databases(root)? {
        // A database that was dropped stays dropped. Its files may still
        // BE a live branch's base, so they are read below where a fork
        // asks for them, but the database itself is not restored.
        if crate::log::is_dropped(root, &db) {
            dropped.push(db);
            continue;
        }
        // The base: a forked database's base is its parent's checkpoint.
        // The parent's documents are the fork's documents, and only the
        // fork's own log holds what came after.
        if let Some((source, generation, offset)) = base(root, &db)? {
            // The parent's checkpoint: the state the parent had before
            // its log took over.
            let path = crate::checkpoint::checkpoint_path(root, &source, generation);
            if path.exists() {
                // Read as a map, not a load: the documents stay slices of
                // the file's own buffer and are copied once, where they
                // reach the store.
                let loaded = crate::checkpoint::Loaded::load(&path)?;
                report.checkpoints += 1;
                for collection in loaded.collections() {
                    report.documents += collection.len();
                    catalogs.insert(
                        (db.clone(), collection.name.clone()),
                        collection.meta.clone(),
                    );
                    engine
                        .replay_documents(&db, &collection.name, collection.documents(&loaded))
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
            let _ = replay_log(&parent_log, Some(offset), &source, &db, engine, &mut report)?;
            // The fork now holds exactly what it inherited, and nothing it
            // wrote itself. That state is its fork base: recording it here is
            // what keeps a restart from resetting every branch's base to zero
            // and charging it for the template's whole size again.
            engine.set_fork_base_from_state(&db);
        }
        // The checkpoint: the database's whole state at the moment it was
        // taken, with its catalog.
        if let Some((_generation, path)) = crate::checkpoint::latest(root, &db)? {
            let loaded = crate::checkpoint::Loaded::load(&path)?;
            report.checkpoints += 1;
            for collection in loaded.collections() {
                report.documents += collection.len();
                catalogs.insert(
                    (db.clone(), collection.name.clone()),
                    collection.meta.clone(),
                );
                if !collection.indexes().is_empty() {
                    let names = restored_levels
                        .entry((db.clone(), collection.name.clone()))
                        .or_default();
                    for index in collection.indexes() {
                        names.insert(index.name.clone());
                    }
                }
                engine
                    .replay_documents(&db, &collection.name, collection.documents(&loaded))
                    .map_err(invalid_data)?;
            }
            held.push((db.clone(), loaded));
        }
        let path = db_dir(root, &db).join("wal.log");
        if replay_log(&path, None, &db, &db, engine, &mut report)? {
            // The log holds writes the checkpoint does not: the level in the
            // checkpoint is a state behind the documents, so this database's
            // indexes are rebuilt from the documents that were just
            // restored. A checkpoint that emptied the log is the normal
            // case, and that is the one that reads its levels back.
            restored_levels.retain(|(name, _), _| name != &db);
            held.retain(|(name, _)| name != &db);
        }
        // The branch's deadline is restored at the END, after every
        // replay: a replay touches the database, and activity extends a
        // deadline, so restoring it first would restart its clock.
        if let Some((deadline_ms, duration_ms)) = crate::log::read_ttl(root, &db)? {
            deadlines.push((db.clone(), deadline_ms, duration_ms));
            report.ttls += 1;
        }
        report.databases.push(db);
    }
    // The catalogs: a collection's uuid, its options and its index
    // definitions. They come LAST, because the indexes are BUILT from
    // the documents, a catalog applied before the documents would build
    // empty indexes.
    for db in crate::log::FileLog::databases(root)? {
        if dropped.contains(&db) {
            continue;
        }
        for (name, meta) in self::catalogs(root, &db)? {
            catalogs.insert((db.clone(), name), meta);
        }
    }
    let mut keys: Vec<(String, String)> = catalogs.keys().cloned().collect();
    keys.sort();
    for key in keys {
        let meta = &catalogs[&key];
        let empty = HashSet::new();
        let levels = restored_levels.get(&key).unwrap_or(&empty);
        engine
            .replay_collection_meta(&key.0, &key.1, meta, levels)
            .map_err(invalid_data)?;
        report.catalogs += 1;
    }
    // The index levels, once their collections have their definitions: the
    // keys come back exactly as the build produced them, so the entries a
    // restart installs are the entries that were written down.
    for (db, loaded) in &held {
        for collection in loaded.collections() {
            for index in collection.indexes() {
                engine
                    .replay_index_level(
                        db,
                        &collection.name,
                        &index.name,
                        index.numeric_types,
                        index.complete,
                        index.entries(loaded),
                    )
                    .map_err(invalid_data)?;
            }
        }
    }
    for (db, deadline_ms, duration_ms) in deadlines {
        engine.restore_ttl(
            &db,
            std::time::Duration::from_millis(duration_ms.max(0) as u64),
            deadline_ms,
        );
    }
    // The lifecycle state: a pin, a seal, a memory ceiling, a grace
    // deadline. Restored with the TTLs, after every replay: a replay is
    // activity, and activity cancels a grace.
    report.states = restore_states(root, engine, &dropped)?;
    // A branch whose TTL passed while the server was down is dropped now,
    // not after the first client has already been handed it.
    report.expired = engine.reap_expired_ttl();
    // A dropped database kept only as a branch's base goes away with the
    // last branch that needed it.
    crate::log::sweep_dropped(root);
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
) -> std::io::Result<bool> {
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
    let mut applied = false;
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
                applied = true;
                report.records += 1;
                report.documents += 1;
            }
            RecordRef::Replace { coll, rid, bytes } => {
                let coll = collection_name(&names, coll, owner)?;
                flush_batch(&mut batch, &mut batch_coll, into, engine)?;
                engine
                    .replay_replace(into, coll, rid, bytes)
                    .map_err(invalid_data)?;
                applied = true;
                report.records += 1;
                report.documents += 1;
            }
            RecordRef::Delete { coll, rid, id_key } => {
                let coll = collection_name(&names, coll, owner)?;
                flush_batch(&mut batch, &mut batch_coll, into, engine)?;
                engine
                    .replay_delete(into, coll, rid, id_key)
                    .map_err(invalid_data)?;
                applied = true;
                report.records += 1;
            }
            RecordRef::DropCollection { coll } => {
                let coll = collection_name(&names, coll, owner)?;
                flush_batch(&mut batch, &mut batch_coll, into, engine)?;
                engine.replay_drop_collection(into, coll);
                report.records += 1;
            }
            RecordRef::RenameCollection { from, to_coll, .. } => {
                let from = collection_name(&names, from, owner)?;
                flush_batch(&mut batch, &mut batch_coll, into, engine)?;
                // The move lands in the database being restored: a
                // cross-database rename never reaches this record (the engine
                // writes the documents into the target's own log for that),
                // and a replay of a parent's log into a fork applies the move
                // inside the fork.
                engine.replay_rename_collection(into, from, to_coll);
                report.records += 1;
                report.renames += 1;
            }
        }
    }
    flush_batch(&mut batch, &mut batch_coll, into, engine)?;
    // Whether the log held anything of its own: a record after the
    // checkpoint that wrote a level means the level is a state behind the
    // documents, and the collection's indexes are rebuilt from the documents
    // instead.
    Ok(applied)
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

/// Restore every database's lifecycle state.
///
/// A database that is gone has none: a dropped database is not restored, and
/// its files may still be a live branch's base, so its state is not read.
fn restore_states(root: &Path, engine: &Engine, dropped: &[String]) -> std::io::Result<usize> {
    let mut restored = 0usize;
    let mut now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if now_ms < 0 {
        now_ms = 0;
    }
    for db in crate::log::FileLog::databases(root)? {
        if dropped.contains(&db) {
            continue;
        }
        let Some(state) = crate::log::read_state(root, &db)? else {
            continue;
        };
        engine.restore_database_state(&db, &state, now_ms);
        restored += 1;
    }
    Ok(restored)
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
