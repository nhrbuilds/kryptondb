//! The log over a set of log files: one per database.
//!
//! The engine holds one `Log`; the log hands out one handle per
//! collection, and each handle records that collection's writes into its
//! database's file.
//!
//! One file per DATABASE, not per collection: a group commit is then one
//! write and one fsync for the whole database, not one per collection.
//! The collection a record belongs to travels inside the record (as an id
//! whose name is written once per log, see `format`).
//!
//! The files live under one root:
//!
//! ```text
//! <root>/<database>/wal.log                    the writes
//! <root>/<database>/<collection>.catalog       the collection's catalog
//! <root>/<database>/checkpoint.<generation>    a checkpoint
//! <root>/<database>/ttl                        the branch's deadline
//! <root>/<database>/state                       pin, seal, ceiling, grace
//! <root>/<database>/dropped                     the database was dropped
//! ```
//!
//! The database's name is encoded into a directory name, so a name with a
//! path separator in it cannot escape the root.
//!
//! Three of those files are lifecycle, not documents, and exist because a
//! restart must not undo them. `ttl` is a branch's deadline: without it a
//! restart hands an expired branch back, and restarts an idle branch's
//! clock. `state` is what the branch's operator said about it and what the
//! janitor is counting down: a pin, a seal, a memory ceiling, a grace
//! deadline. `dropped` is a database that was dropped while a branch was
//! still inheriting from it: the branch's base IS that database's files, so
//! they stay until no branch needs them, and the marker is what keeps the
//! dropped database itself from being restored.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use parking_lot::{Mutex, RwLock};

use kryptondb_core::journal::{CollectionLog, JournalOp, Log};

use crate::format::Record;
use crate::wal::{Durability, Wal, COMMIT_INTERVAL_MS};

/// The durable log: one file per database, under one root.
pub struct FileLog {
    inner: Arc<Inner>,
}

struct Inner {
    root: PathBuf,
    durability: Durability,
    /// The databases that have a log file.
    dbs: RwLock<HashMap<String, Arc<DbLog>>>,
    /// The handles already handed out, so a write does not allocate one.
    handles: RwLock<HashMap<(String, String), Arc<dyn CollectionLog>>>,
    /// Set when the log is shutting down: the flusher stops.
    stop: AtomicBool,
    /// How many times a database's file could not be opened.
    failures: AtomicU32,
    /// The databases whose log cannot be written right now, and why.
    ///
    /// A write the log cannot record would be lost by a restart, so the
    /// command that asked for it is refused while the entry stands. A
    /// successful flush clears it: the failure is about the log's health
    /// now, not a permanent verdict.
    broken: RwLock<HashMap<String, String>>,
}

/// One database's log file.
struct DbLog {
    /// The database's own name, for the failure it reports.
    name: String,
    wal: Wal,
    durability: Durability,
    /// The log this file belongs to, so a sync failure can be recorded
    /// where the next write looks for it. Weak: the file does not keep the
    /// log alive.
    owner: Weak<Inner>,
    /// The collection names and the ids the records use.
    colls: Mutex<HashMap<String, u32>>,
    next_id: AtomicU32,
}

/// One collection's handle: it knows its id, and its database's file.
///
/// `db` is `None` when the database's file could not be opened, a disk
/// that filled up after the log started. The handle then records nothing,
/// and the failure is counted, because a log that cannot be written must
/// not pretend it wrote.
struct CollHandle {
    db: Option<Arc<DbLog>>,
    id: u32,
}

impl FileLog {
    /// Open a durable log under `root`.
    ///
    /// The root is created if it does not exist. The databases' files are
    /// created when they are first written to, so a log that is never
    /// written to leaves nothing behind.
    pub fn open(root: impl Into<PathBuf>, durability: Durability) -> std::io::Result<Self> {
        let root = root.into();
        std::fs::create_dir_all(&root)?;
        // Prove the root is writable NOW: a log that cannot be written
        // must fail at startup, not silently drop a write later.
        let probe = root.join(".probe");
        std::fs::write(&probe, b"kryptondb")?;
        std::fs::remove_file(&probe)?;
        let inner = Arc::new(Inner {
            root,
            durability,
            dbs: RwLock::new(HashMap::new()),
            handles: RwLock::new(HashMap::new()),
            stop: AtomicBool::new(false),
            failures: AtomicU32::new(0),
            broken: RwLock::new(HashMap::new()),
        });
        // The flusher: the 100 ms timer that takes the pending bytes to
        // the disk. It holds a WEAK reference, so it never keeps the log
        // alive, the log's own drop stops it.
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new()
            .name("kryptondb-wal-flush".into())
            .spawn(move || flusher(weak))
            .expect("the flusher thread starts");
        Ok(Self { inner })
    }

    /// The root the log's files live under.
    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    /// The durability the log was opened with.
    pub fn durability(&self) -> Durability {
        self.inner.durability
    }

    /// How many times a database's file could not be opened.
    ///
    /// A non-zero count means writes were dropped: the log made no
    /// promise it could not keep.
    pub fn failed_opens(&self) -> u32 {
        self.inner.failures.load(Ordering::Relaxed)
    }

    /// How many bytes one database's log holds, pending ones included.
    pub fn logical_len(&self, db: &str) -> std::io::Result<u64> {
        match self.inner.dbs.read().get(db) {
            Some(db_log) => Ok(db_log.wal.len()),
            None => Ok(0),
        }
    }

    /// Empty one database's log.
    ///
    /// The caller must have written a checkpoint that covers the log
    /// first: the log's records are the only record of the writes the
    /// checkpoint does not hold.
    pub fn clear(&self, db: &str) -> std::io::Result<()> {
        if let Some(db_log) = self.inner.dbs.read().get(db) {
            db_log.wal.clear()?;
            // The collection names are written again: they are the log's
            // own table, and a record that names a collection the log
            // never named cannot be placed when the log is read back.
            let colls = db_log.colls.lock();
            for (name, &id) in colls.iter() {
                if let Err(e) = db_log.wal.append(&Record::DefineCollection {
                    id,
                    name: name.clone(),
                }) {
                    self.inner.fail(db, &e);
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    /// Write one database's pending bytes out and return the length of the
    /// log's valid prefix on the disk, in one step.
    ///
    /// This is a fork's base offset: the boundary the parent's log really
    /// has, measured under the lock that orders writes into it. The
    /// database's log is opened if this is the first thing to touch it in
    /// this process, which is what makes the offset the file's real length
    /// rather than zero.
    pub fn flushed_mark(&self, db: &str) -> u64 {
        match self.inner.open_db(db) {
            Ok(db_log) => db_log.wal.flushed_mark(),
            Err(e) => {
                self.inner.fail(db, &e);
                0
            }
        }
    }

    /// The database names that have a log file under the root.
    ///
    /// The recovery reads them: a database with a log file is a database
    /// that was written to.
    pub fn databases(root: &Path) -> std::io::Result<Vec<String>> {
        let mut out = Vec::new();
        let entries = match std::fs::read_dir(root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = entry?;
            if !entry.path().is_dir() {
                continue;
            }
            let raw = match entry.file_name().to_str().map(str::to_string) {
                Some(name) => name,
                None => continue,
            };
            // The dropped databases' records are not a database.
            if raw == DROPPED_DIR {
                continue;
            }
            out.push(decode_name(&raw));
        }
        Ok(out)
    }
}

impl Inner {
    /// The log file of one database, opened on first use.
    fn db(self: &Arc<Self>, db: &str) -> std::io::Result<Arc<DbLog>> {
        match self.open_db(db) {
            // A database that opens is not proof the disk takes writes: a
            // leftover failure is cleared by a flush that succeeds, in
            // `check`.
            Ok(db_log) => Ok(db_log),
            Err(e) => {
                self.fail(db, &e);
                Err(e)
            }
        }
    }

    fn open_db(self: &Arc<Self>, db: &str) -> std::io::Result<Arc<DbLog>> {
        if let Some(existing) = self.dbs.read().get(db) {
            return Ok(Arc::clone(existing));
        }
        let mut dbs = self.dbs.write();
        // Another writer may have opened it while this one waited.
        if let Some(existing) = dbs.get(db) {
            return Ok(Arc::clone(existing));
        }
        let dir = db_dir(&self.root, db);
        // A directory this call creates is a new entry in the root, and a
        // directory entry is not durable until the directory that holds it
        // is synced: a log whose directory a power loss forgets is a log
        // that was never written.
        let dir_created = !dir.exists();
        let path = dir.join("wal.log");
        // A database that is written to again after it was dropped is a NEW
        // database with the same name: the drop marker has to go, or the
        // next restart would drop it a second time.
        clear_drop_marker(&self.root, db);
        // The file may already hold records from an earlier run. Two
        // things follow from that:
        //
        // * a torn tail (a crash during a write) must go, or every later
        //   append would sit behind bytes that never became a record;
        // * the collection ids the file already uses must be continued,
        //   or the replay would read the wrong collection for a record.
        let existing = crate::wal::recover(&path)?;
        if existing.torn {
            crate::wal::truncate(&path, existing.valid_len as u64)?;
        }
        let mut colls: HashMap<String, u32> = HashMap::new();
        let mut next_id = 0u32;
        for record in existing.records() {
            if let crate::format::RecordRef::DefineCollection { id, name } = record {
                colls.insert(name.to_string(), id);
                next_id = next_id.max(id + 1);
            }
        }
        let wal = Wal::open(&path)?;
        if dir_created {
            fsync_dir(&self.root)?;
        }
        let db_log = Arc::new(DbLog {
            name: db.to_string(),
            wal,
            durability: self.durability,
            owner: Arc::downgrade(self),
            colls: Mutex::new(colls),
            next_id: AtomicU32::new(next_id),
        });
        dbs.insert(db.to_string(), Arc::clone(&db_log));
        Ok(db_log)
    }

    /// Note that one database's log cannot be written, and why.
    fn fail(&self, db: &str, e: &std::io::Error) {
        let mut broken = self.broken.write();
        if broken.get(db).is_none() {
            self.failures.fetch_add(1, Ordering::Relaxed);
            eprintln!("KryptonDB: the durable log cannot write the database {db}: {e}");
        }
        broken.insert(db.to_string(), e.to_string());
    }

    /// Whether the log is known to be unable to write a database.
    fn broken(&self, db: &str) -> Option<String> {
        self.broken.read().get(db).cloned()
    }

    /// Forget a database's file handles: the database is gone.
    fn forget(&self, db: &str) {
        self.handles
            .write()
            .retain(|(handle_db, _), _| handle_db != db);
        self.dbs.write().remove(db);
        self.broken.write().remove(db);
    }

    /// Forget one collection's handle: the collection was renamed, so a
    /// write under its old name is a different collection.
    fn forget_handle(&self, db: &str, coll: &str) {
        self.handles
            .write()
            .remove(&(db.to_string(), coll.to_string()));
    }

    /// Write one database's pending bytes to the disk, and make them
    /// durable.
    ///
    /// A failure is recorded against the database: the writes already
    /// acknowledged are in the pending buffer and go out with a later
    /// attempt, and writes that arrive while the failure stands are
    /// refused rather than acknowledged.
    fn flush_one(&self, db: &str, db_log: &DbLog) -> std::io::Result<()> {
        match db_log.wal.sync() {
            Ok(()) => {
                self.broken.write().remove(db);
                Ok(())
            }
            Err(e) => {
                self.fail(db, &e);
                Err(e)
            }
        }
    }

    /// Write every database's pending bytes to the disk, and make them
    /// durable.
    fn flush_all(&self) -> std::io::Result<()> {
        let dbs: Vec<(String, Arc<DbLog>)> = self
            .dbs
            .read()
            .iter()
            .map(|(name, log)| (name.clone(), Arc::clone(log)))
            .collect();
        let mut first: Option<std::io::Error> = None;
        for (name, db_log) in dbs {
            if let Err(e) = self.flush_one(&name, &db_log) {
                if first.is_none() {
                    first = Some(e);
                }
            }
        }
        match first {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // The last handle is gone: stop the flusher and take what is
        // pending to the disk. A clean shutdown loses nothing.
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.flush_all();
    }
}

/// The flusher: mongod's 100 ms journal interval.
fn flusher(weak: Weak<Inner>) {
    let tick = Duration::from_millis(COMMIT_INTERVAL_MS);
    loop {
        std::thread::sleep(tick);
        let Some(inner) = weak.upgrade() else {
            // The log is gone: nothing left to flush.
            return;
        };
        if inner.stop.load(Ordering::Relaxed) {
            return;
        }
        // A log that cannot be written cannot promise anything, and a
        // write it acknowledged would be lost without saying so. The
        // failure is recorded against its database, so the next write to
        // that database is refused with the error instead of being
        // acknowledged; the pending bytes stay buffered and go out with a
        // later attempt once the disk comes back.
        //
        // mongod's answer to a journal that cannot be flushed is to die
        // (probed: capping the journal's file size killed mongod with
        // SIGXFSZ, and the client saw a dropped connection). A client that
        // gets an error reply can retry, so kryptondb answers the write
        // instead of the process.
        let _ = inner.flush_all();
    }
}

impl Log for FileLog {
    fn collection(&self, db: &str, coll: &str) -> Arc<dyn CollectionLog> {
        let key = (db.to_string(), coll.to_string());
        if let Some(existing) = self.inner.handles.read().get(&key) {
            return Arc::clone(existing);
        }
        let mut handles = self.inner.handles.write();
        if let Some(existing) = handles.get(&key) {
            return Arc::clone(existing);
        }
        let db_log = match self.inner.db(db) {
            Ok(db_log) => db_log,
            Err(_) => {
                // The database's file cannot be opened, the disk filled
                // up, or the root went away. There is no handle that can
                // record anything, so the handle records nothing; `db`
                // recorded the failure against the database, and the
                // engine refuses writes to it until the log recovers.
                return Arc::new(CollHandle { db: None, id: 0 });
            }
        };
        // The collection's id: assigned in first-use order, and its name
        // written once, so a write does not carry the name.
        let id = match collection_id(&db_log, coll) {
            Ok(id) => id,
            Err(e) => {
                // The log could not even name the collection. A handle
                // that recorded nothing would acknowledge writes a
                // restart loses, so the failure is recorded and the
                // handle records nothing; `check` refuses the write.
                self.inner.fail(db, &e);
                return Arc::new(CollHandle { db: None, id: 0 });
            }
        };
        let handle: Arc<dyn CollectionLog> = Arc::new(CollHandle {
            db: Some(db_log),
            id,
        });
        handles.insert(key, Arc::clone(&handle));
        handle
    }

    fn sync(&self) -> std::io::Result<()> {
        // The `fsync` command's barrier: every recorded write is on the
        // disk when this returns. mongod's `fsync` is a real barrier too
        // (probed), and a durable log that did not would promise
        // something it cannot deliver.
        self.inner.flush_all()
    }

    fn check(&self, db: &str) -> std::io::Result<()> {
        // Open the database's file: a full disk, a read-only root or a
        // vanished directory is seen here, before the write it would have
        // swallowed.
        let db_log = self.inner.open_db(db)?;
        if self.inner.broken(db).is_some() {
            // The log was failing. Nothing is written out of a check, so
            // the retry is the pending bytes: a flush that succeeds clears
            // the failure, and one that fails keeps it.
            self.inner.flush_one(db, &db_log)?;
            if let Some(message) = self.inner.broken(db) {
                return Err(std::io::Error::other(message));
            }
        }
        Ok(())
    }

    fn drop_database(&self, db: &str) -> std::io::Result<()> {
        let root = self.inner.root.clone();
        let dir = db_dir(&root, db);
        // The record of the drop is durable BEFORE a single file is
        // removed. The removal is a recursive unlink, not a logged
        // operation, so without the record a crash can land in the middle
        // of it and leave a database that is neither dropped nor intact:
        // its catalogs still there, its documents and checkpoints gone. The
        // mark makes the two observable states the only two: a crash before
        // it leaves the database, a crash after it is finished by the
        // recovery.
        if dir.is_dir() {
            drop_marker(&root, db)?;
        }
        // A live branch's base IS this database's checkpoint, so the files
        // stay while a fork names them, and the marker is what keeps the
        // dropped database itself from being restored: a restart brings
        // back the branch, not the database it was forked from.
        //
        // The pins are read AFTER the mark: a fork that recorded its base
        // in the meantime must not lose the files it names.
        if crate::storage::pinned_by_forks(&root, db)?.is_empty() {
            // The handles go before the files: a write to the same name
            // after the drop has to start a fresh log, and the flush thread
            // must stop appending to a file that is about to be unlinked.
            self.inner.forget(db);
            // The removal walks a directory another thread writes into (a
            // checkpoint renaming a file in, a deadline being rewritten),
            // which it reports as "Directory not empty". The drop is
            // already durable, so a walk that meets a writer is a slowdown,
            // not a failure.
            remove_db_dir(&dir);
            // The removal is made durable BEFORE the record can be cleared
            // (`sweep_dropped` below clears it once the directory is gone).
            // The other order has a hole: a power loss that kept the
            // removal but lost the record's removal would be harmless, and
            // one that lost the removal but kept the record's removal would
            // bring back an unmarked, half-removed directory - the state
            // this batch exists to make impossible.
            fsync_dir(&root)?;
        }
        self.inner.forget(db);
        sweep_dropped(&root);
        Ok(())
    }

    fn drop_collection(&self, db: &str, coll: &str) -> std::io::Result<()> {
        let dir = db_dir(&self.inner.root, db);
        // The catalog is what makes the collection exist after a restart:
        // with it gone there is nothing to rebuild the documents into, and
        // the record below clears the ones the log still holds.
        match std::fs::remove_file(dir.join(format!("{}.catalog", encode_name(coll)))) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        // A collection the log never named was never written: nothing in
        // the log belongs to it.
        let db_log = self.inner.dbs.read().get(db).cloned();
        let Some(db_log) = db_log else {
            return Ok(());
        };
        let id = db_log.colls.lock().get(coll).copied();
        let Some(id) = id else {
            return Ok(());
        };
        if let Err(e) = db_log.wal.append(&Record::DropCollection { coll: id }) {
            self.inner.fail(db, &e);
            return Err(e);
        }
        if db_log.durability.is_fsync() {
            if let Err(e) = db_log.wal.sync() {
                self.inner.fail(db, &e);
                return Err(e);
            }
        }
        Ok(())
    }

    fn set_ttl(&self, db: &str, deadline_ms: i64, duration_ms: i64) -> std::io::Result<()> {
        write_ttl(&self.inner.root, db, deadline_ms, duration_ms)
    }

    fn rename_collection(
        &self,
        from_db: &str,
        from_coll: &str,
        to_db: &str,
        to_coll: &str,
    ) -> std::io::Result<()> {
        // The catalog follows the collection: the uuid, the options and the
        // index definitions are what make the target the same collection
        // under a new name, and a target that moved without them would come
        // back with its documents and no indexes.
        let root = &self.inner.root;
        let from_dir = db_dir(root, from_db);
        let to_dir = db_dir(root, to_db);
        let from_catalog = from_dir.join(format!("{}.catalog", encode_name(from_coll)));
        let to_catalog = to_dir.join(format!("{}.catalog", encode_name(to_coll)));
        std::fs::create_dir_all(&to_dir)?;
        // A rename replaces whatever the target's name held, catalog file
        // included: `fs::rename` overwrites, so a dropped target's catalog
        // cannot survive under the new name.
        match std::fs::rename(&from_catalog, &to_catalog) {
            Ok(()) => fsync_dir(&to_dir)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        // The record: whatever the log holds under the source's id belongs
        // to the target from here on.
        let db_log = self.inner.db(from_db)?;
        let from = match collection_id(&db_log, from_coll) {
            Ok(id) => id,
            Err(e) => {
                self.inner.fail(from_db, &e);
                return Err(e);
            }
        };
        if let Err(e) = db_log.wal.append(&Record::RenameCollection {
            from,
            to_db: to_db.to_string(),
            to_coll: to_coll.to_string(),
        }) {
            self.inner.fail(from_db, &e);
            return Err(e);
        }
        if db_log.durability.is_fsync() {
            if let Err(e) = db_log.wal.sync() {
                self.inner.fail(from_db, &e);
                return Err(e);
            }
        }
        // The source's id is finished: a later write to the same name is a
        // NEW collection with a new id, so a replay cannot place its records
        // in the renamed one.
        let _ = db_log.colls.lock().remove(from_coll);
        self.inner.forget_handle(from_db, from_coll);
        Ok(())
    }

    fn database_state(&self, db: &str, state: &bson::Document) -> std::io::Result<()> {
        write_state(&self.inner.root, db, state)
    }

    fn catalog(&self, db: &str, coll: &str, meta: &bson::Document) -> std::io::Result<()> {
        // The catalog's own file, one per collection.
        //
        // It is written whole and renamed into place: a crash leaves
        // either the old catalog or the new one, never half of one. The
        // catalog is small (a collection's uuid, its options and its
        // index definitions), so writing it whole costs nothing, and it
        // is the only way an index created a moment before a restart
        // survives it.
        let dir = db_dir(&self.inner.root, db);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.catalog", encode_name(coll)));
        let tmp = path.with_extension("catalog.tmp");
        let bytes = bson::to_vec(meta)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        {
            let mut file = std::fs::File::create(&tmp)?;
            use std::io::Write;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, &path)?;
        fsync_dir(&dir)?;
        Ok(())
    }
}

/// A collection's id in one database's log: the id it already has, or a
/// fresh one whose name is written once.
fn collection_id(db_log: &DbLog, coll: &str) -> Result<u32, std::io::Error> {
    let mut colls = db_log.colls.lock();
    match colls.get(coll) {
        Some(&id) => Ok(id),
        None => {
            let id = db_log.next_id.fetch_add(1, Ordering::Relaxed);
            db_log.wal.append(&Record::DefineCollection {
                id,
                name: coll.to_string(),
            })?;
            colls.insert(coll.to_string(), id);
            Ok(id)
        }
    }
}

impl CollectionLog for CollHandle {
    fn append(&self, op: &JournalOp) {
        let Some(db) = &self.db else {
            return;
        };
        let record = match op {
            JournalOp::Insert { rid, id_key, bytes } => Record::Insert {
                coll: self.id,
                rid: *rid,
                id_key: id_key.clone(),
                bytes: bytes.clone(),
            },
            JournalOp::Replace { rid, bytes } => Record::Replace {
                coll: self.id,
                rid: *rid,
                bytes: bytes.clone(),
            },
            JournalOp::Delete { rid, id_key } => Record::Delete {
                coll: self.id,
                rid: *rid,
                id_key: id_key.clone(),
            },
        };
        // A record the framer refuses is a record this log cannot hold:
        // writing it anyway would put a frame the reader takes for a torn
        // tail in front of every record that follows it. The refusal is
        // recorded against the database, so the writes that follow are
        // refused with it instead of being acknowledged.
        if let Err(e) = db.wal.append(&record) {
            if let Some(owner) = db.owner.upgrade() {
                owner.fail(&db.name, &e);
            }
            return;
        }
        if db.durability.is_fsync() {
            // mongod's `j:true`: the write is on the disk before the ack.
            // A sync that fails means the write is NOT durable, so the
            // failure is recorded against the database and the engine
            // refuses the writes that follow until the log recovers.
            if let Err(e) = db.wal.sync() {
                if let Some(owner) = db.owner.upgrade() {
                    owner.fail(&db.name, &e);
                }
            }
        }
    }
}

/// The directory one database's files live in.
///
/// The name is encoded, so a database named `../evil` cannot write outside
/// the root.
pub fn db_dir(root: &Path, db: &str) -> PathBuf {
    root.join(encode_name(db))
}

/// Encode a database name into a directory name.
pub fn encode_name(db: &str) -> String {
    let mut out = String::with_capacity(db.len());
    for byte in db.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Decode a directory name back into a database name.
pub fn decode_name(name: &str) -> String {
    let bytes = name.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// Lifecycle state: a dropped database, and a branch's deadline
// ---------------------------------------------------------------------------

/// The directory that holds the record of every dropped database.
///
/// It is a SIBLING of the databases, never part of one: a drop removes the
/// database's own directory, so a record inside it would be unlinked by the
/// very walk it has to survive, and a removal that fails halfway would take
/// its own record with it and leave a database nothing knows was dropped.
///
/// The name cannot collide with a database: `%` is escaped by
/// [`encode_name`], so no database name encodes to this.
pub const DROPPED_DIR: &str = "%dropped";

/// The file that records one database's drop.
fn drop_marker_path(root: &Path, db: &str) -> PathBuf {
    root.join(DROPPED_DIR).join(encode_name(db))
}

/// Write whole bytes and rename them into place, so a crash leaves either
/// the old file or the new one.
///
/// The rename itself is made durable via the directory: on POSIX a rename
/// that has not reached the directory is a rename a power loss can undo, and
/// every file here (a branch's deadline, a drop marker, a database's state)
/// exists precisely because the next start has to see it.
fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = temp_beside(path);
    {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        fsync_dir(dir)?;
    }
    Ok(())
}

/// A temporary name beside `path`, unique to this write.
///
/// Two writes of the same file can be in flight at once — a database dropped
/// by a client while the janitor drops the same expired branch writes its
/// record twice — and a shared temporary name makes the second write's
/// rename find nothing to rename. The file name a write is finally renamed
/// onto is the same either way, so the uniqueness costs nothing.
fn temp_beside(path: &Path) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!(".{name}.{}.{serial}.tmp", std::process::id()))
}

/// Make a directory's own entries durable.
///
/// A new file's bytes are durable once the file is synced, but the DIRECTORY
/// entry that names it is not. After a power loss the file can be gone while
/// its contents were written, which is why every "rename into place" in this
/// crate is followed by this call.
///
/// Best effort where the platform has no way to say it: Windows has no
/// directory handle that can be flushed (and no rename that needs one), so
/// this is a no-op there and a rename is durable when it returns.
pub(crate) fn fsync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        match std::fs::File::open(dir) {
            Ok(handle) => handle.sync_all(),
            // The directory went away between the rename and here: the
            // rename's own durability is moot, and the caller's next step
            // reports whatever is really wrong.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// The file that holds a database's process-independent lifecycle state.
pub fn state_path(root: &Path, db: &str) -> PathBuf {
    db_dir(root, db).join("state")
}

/// Record a database's lifecycle state: the pins, the seal, the memory
/// ceiling and the grace deadline that are not documents and not the TTL.
///
/// One file, written whole and renamed into place. An empty document removes
/// it: a database with no state of its own holds nothing.
pub fn write_state(root: &Path, db: &str, state: &bson::Document) -> std::io::Result<()> {
    let path = state_path(root, db);
    if state.is_empty() {
        match std::fs::remove_file(&path) {
            Ok(()) => {
                if let Some(dir) = path.parent() {
                    fsync_dir(dir)?;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        return Ok(());
    }
    let dir = db_dir(root, db);
    std::fs::create_dir_all(&dir)?;
    let bytes = bson::to_vec(state)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    write_whole(&path, &bytes)
}

/// A database's lifecycle state, when it has one.
pub fn read_state(root: &Path, db: &str) -> std::io::Result<Option<bson::Document>> {
    let bytes = match std::fs::read(state_path(root, db)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let doc: bson::Document = bson::from_slice(&bytes).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("the lifecycle state of {db} cannot be read: {e}"),
        )
    })?;
    Ok(Some(doc))
}

/// Record that a database was dropped, durably, before anything is removed.
fn drop_marker(root: &Path, db: &str) -> std::io::Result<()> {
    let dir = root.join(DROPPED_DIR);
    if !dir.is_dir() {
        std::fs::create_dir_all(&dir)?;
        fsync_dir(root)?;
    }
    write_whole(&drop_marker_path(root, db), b"dropped")
}

/// Forget a database's drop: it has a name again, or its files are gone.
/// Best effort, and deliberately not synced: a record left behind for a
/// directory that is gone is the same statement the next sweep makes again.
fn clear_drop_marker(root: &Path, db: &str) {
    let _ = std::fs::remove_file(drop_marker_path(root, db));
    let _ = std::fs::remove_file(db_dir(root, db).join("dropped"));
}

/// Whether a database was dropped.
///
/// The record used to live inside the database's own directory, which a
/// drop's removal would unlink along with the files it was about; a store
/// written by that build still carries one, and it is read as the same
/// statement.
pub fn is_dropped(root: &Path, db: &str) -> bool {
    drop_marker_path(root, db).exists() || db_dir(root, db).join("dropped").exists()
}

/// Remove a dropped database's directory, tolerating a writer still in it.
///
/// The removal walks the tree, and an entry that appears while it walks —
/// the checkpoint writer renaming a file into the directory, a branch
/// deadline being rewritten — makes the walk report "Directory not empty".
/// The database is marked dropped before this runs, so that is no longer a
/// failure of the drop, only the reclamation of its files: retry briefly
/// against a writer that is finishing, and leave whatever is left to the
/// sweep, which runs on every drop and at every start.
///
/// A removal that cannot complete is therefore not an error of the drop:
/// the drop is what the marker says, and the next sweep collects the rest.
fn remove_db_dir(dir: &Path) {
    let mut last: Option<std::io::Error> = None;
    for attempt in 0..4u32 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(1 << attempt));
        }
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => last = Some(e),
        }
    }
    if let Some(e) = last {
        eprintln!(
            "KryptonDB: the dropped database {} was removed later; {e}",
            dir.display()
        );
    }
}

/// Remove the directories of dropped databases nothing needs any more: a
/// database kept only because a branch's base pointed at it goes away with
/// the last branch that pointed at it.
///
/// Best effort: a directory that cannot be removed now is removed by a
/// later sweep, and the drop itself already happened.
pub fn sweep_dropped(root: &Path) {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name == DROPPED_DIR {
            continue;
        }
        let db = decode_name(name);
        if !is_dropped(root, &db) {
            continue;
        }
        match crate::storage::pinned_by_forks(root, &db) {
            Ok(pinned) if pinned.is_empty() => {}
            _ => continue,
        }
        remove_db_dir(&entry.path());
        // The record goes only once the files are really gone: a removal
        // that a writer keeps alive is still a drop, and the record is what
        // the next sweep needs to finish it.
        if !db_dir(root, &db).exists() {
            clear_drop_marker(root, &db);
        }
    }
    // A record whose directory is gone has nothing left to finish. A write
    // that is in flight is not a record and must not be swept: its temporary
    // is named with a leading dot, which no database name encodes to, and
    // removing it would make the writer's rename find nothing to rename.
    for entry in std::fs::read_dir(root.join(DROPPED_DIR))
        .into_iter()
        .flatten()
        .flatten()
    {
        let Some(raw) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if raw.starts_with('.') {
            continue;
        }
        let name = decode_name(&raw);
        if !db_dir(root, &name).exists() {
            clear_drop_marker(root, &name);
        }
    }
}

/// Whether a directory holds anything that makes it a database.
///
/// The files that do are the log, a catalog, a checkpoint, a fork's base,
/// lifecycle state, and the drop marker. A directory with none of them
/// cannot come back as anything a client ever wrote: every way a database
/// comes to exist writes one of these first, so such a directory is the
/// remains of an operation that was interrupted before it was
/// acknowledged.
fn holds_a_database(dir: &Path) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Ok(true);
        };
        if matches!(name, "wal.log" | "state" | "dropped" | "base")
            || name.ends_with(".catalog")
            || name.starts_with("checkpoint.")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Remove the directories that cannot be a database: what an interrupted
/// fork or drop leaves behind.
///
/// A fork creates its branch directory before it records the base, so a
/// fork killed in between leaves an empty directory; a branch deadline
/// written for a branch a drop had just removed leaves one holding a
/// single `ttl`. Left in place they are the worst kind of leftover: an
/// empty branch registered as a database makes a later connect to the same
/// `template__token` name find a database and skip the fork, so the client
/// is handed an empty database instead of a branch of the template.
///
/// Best effort, like the dropped sweep: a directory that cannot be removed
/// now is removed by the next start.
pub fn sweep_orphan_dirs(root: &Path) {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if path.file_name().is_some_and(|name| name == DROPPED_DIR) {
            continue;
        }
        match holds_a_database(&path) {
            Ok(false) => {}
            _ => continue,
        }
        if let Err(e) = std::fs::remove_dir_all(&path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "KryptonDB: the orphan directory {} could not be removed: {e}",
                    path.display()
                );
            }
        }
    }
}

/// The file that holds a database's TTL deadline.
pub fn ttl_path(root: &Path, db: &str) -> PathBuf {
    db_dir(root, db).join("ttl")
}

/// Record a database's TTL deadline: milliseconds since the Unix epoch,
/// and the TTL it counts down.
///
/// A deadline is written only into a database that is on the disk. Creating
/// its directory for one that is not is how a branch a drop had just
/// removed came back as a directory holding nothing but `ttl`: a deadline
/// belongs to files that exist, and there is nothing for it to outlive once
/// they are gone, so a database with no files has nothing to come back to
/// either.
pub fn write_ttl(root: &Path, db: &str, deadline_ms: i64, duration_ms: i64) -> std::io::Result<()> {
    let dir = db_dir(root, db);
    if !dir.is_dir() {
        return Ok(());
    }
    let doc = bson::doc! { "deadline": deadline_ms, "duration": duration_ms };
    let bytes = bson::to_vec(&doc)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    match write_whole(&ttl_path(root, db), &bytes) {
        Ok(()) => Ok(()),
        // The database went away between the check and the write: the
        // deadline has nothing left to apply to.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// A database's TTL deadline and duration, when it has one.
pub fn read_ttl(root: &Path, db: &str) -> std::io::Result<Option<(i64, i64)>> {
    let bytes = match std::fs::read(ttl_path(root, db)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let doc: bson::Document = bson::from_slice(&bytes).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("the TTL state of {db} cannot be read: {e}"),
        )
    })?;
    let deadline = doc.get_i64("deadline").unwrap_or(0);
    let duration = doc.get_i64("duration").unwrap_or(0);
    Ok(Some((deadline, duration)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kryptondb-storage-log-{}-{}",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_write_reaches_the_file() {
        let dir = temp_dir("write");
        let log = FileLog::open(&dir, Durability::Buffered).unwrap();
        let handle = log.collection("app", "users");
        handle.append(&JournalOp::Insert {
            rid: 1,
            id_key: vec![1, 2],
            bytes: vec![3, 4, 5],
        });
        log.sync().unwrap();

        let path = db_dir(dir.as_path(), "app").join("wal.log");
        let recovered = crate::wal::recover(&path).unwrap();
        assert_eq!(recovered.record_count(), 2, "the collection and the write");
        assert_eq!(
            recovered.records().next(),
            Some(crate::format::RecordRef::DefineCollection {
                id: 0,
                name: "users"
            })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_database_name_with_a_separator_stays_inside_the_root() {
        let dir = temp_dir("escape");
        let log = FileLog::open(&dir, Durability::Buffered).unwrap();
        let handle = log.collection("../evil", "users");
        handle.append(&JournalOp::Delete {
            rid: 1,
            id_key: vec![1],
        });
        log.sync().unwrap();
        assert!(
            !dir.join("..").join("evil").exists(),
            "the database's files stay under the root"
        );
        let names = FileLog::databases(dir.as_path()).unwrap();
        assert_eq!(names, vec!["../evil".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_collection_name_is_written_once() {
        let dir = temp_dir("once");
        let log = FileLog::open(&dir, Durability::Buffered).unwrap();
        let handle = log.collection("app", "users");
        for rid in 0..5 {
            handle.append(&JournalOp::Insert {
                rid,
                id_key: vec![rid as u8],
                bytes: vec![1],
            });
        }
        log.sync().unwrap();
        let path = db_dir(dir.as_path(), "app").join("wal.log");
        let recovered = crate::wal::recover(&path).unwrap();
        let defines = recovered
            .records()
            .filter(|r| matches!(r, crate::format::RecordRef::DefineCollection { .. }))
            .count();
        assert_eq!(defines, 1, "the name is written once, not once per write");
        assert_eq!(recovered.record_count(), 6);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_restart_continues_the_collection_ids_the_file_already_uses() {
        let dir = temp_dir("restart");
        {
            let log = FileLog::open(&dir, Durability::Buffered).unwrap();
            let users = log.collection("app", "users");
            let orders = log.collection("app", "orders");
            users.append(&JournalOp::Insert {
                rid: 1,
                id_key: vec![],
                bytes: vec![1],
            });
            orders.append(&JournalOp::Insert {
                rid: 2,
                id_key: vec![],
                bytes: vec![2],
            });
            log.sync().unwrap();
        }
        // A second run: the ids must not restart at zero, or the replay
        // would read one collection's records as another's.
        let log = FileLog::open(&dir, Durability::Buffered).unwrap();
        let ledger = log.collection("app", "ledger");
        ledger.append(&JournalOp::Insert {
            rid: 3,
            id_key: vec![],
            bytes: vec![3],
        });
        log.sync().unwrap();

        let path = db_dir(dir.as_path(), "app").join("wal.log");
        let recovered = crate::wal::recover(&path).unwrap();
        let names: Vec<&str> = recovered
            .records()
            .filter_map(|r| match r {
                crate::format::RecordRef::DefineCollection { name, .. } => Some(name),
                _ => None,
            })
            .collect();
        assert_eq!(names, vec!["users", "orders", "ledger"]);
        let ids: Vec<u32> = recovered
            .records()
            .filter_map(|r| match r {
                crate::format::RecordRef::DefineCollection { id, .. } => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec![0, 1, 2], "the ids continue where they left off");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torn_tail_is_cut_before_the_next_write() {
        let dir = temp_dir("tornwrite");
        let path = db_dir(dir.as_path(), "app").join("wal.log");
        {
            let log = FileLog::open(&dir, Durability::Buffered).unwrap();
            log.collection("app", "users").append(&JournalOp::Insert {
                rid: 1,
                id_key: vec![],
                bytes: vec![1],
            });
            log.sync().unwrap();
        }
        // A half-written record, as a crash would leave it.
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(&[0x40, 0x00, 0x00, 0x00, 0x01, 0x02])
            .unwrap();
        drop(file);

        // The next run writes to the same file: the torn bytes must be
        // gone, or they would sit in front of the new record.
        let log = FileLog::open(&dir, Durability::Buffered).unwrap();
        log.collection("app", "users").append(&JournalOp::Insert {
            rid: 2,
            id_key: vec![],
            bytes: vec![2],
        });
        log.sync().unwrap();

        let recovered = crate::wal::recover(&path).unwrap();
        assert!(!recovered.torn, "the torn tail is gone");
        assert_eq!(recovered.record_count(), 3, "two collections, two writes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_database_names_are_found_under_the_root() {
        let dir = temp_dir("names");
        let log = FileLog::open(&dir, Durability::Buffered).unwrap();
        let handle = log.collection("app", "users");
        handle.append(&JournalOp::Insert {
            rid: 1,
            id_key: vec![],
            bytes: vec![1],
        });
        log.sync().unwrap();
        let mut names = FileLog::databases(dir.as_path()).unwrap();
        names.sort();
        assert_eq!(names, vec!["app".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
