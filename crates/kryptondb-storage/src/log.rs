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
//! <root>/<database>/wal.log
//! ```
//!
//! The database's name is encoded into a directory name, so a name with a
//! path separator in it cannot escape the root.

use std::collections::HashMap;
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
}

/// One database's log file.
struct DbLog {
    wal: Wal,
    durability: Durability,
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
                db_log.wal.append(&Record::DefineCollection {
                    id,
                    name: name.clone(),
                });
            }
        }
        Ok(())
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
            let name = match entry.file_name().to_str() {
                Some(name) => decode_name(name),
                None => continue,
            };
            out.push(name);
        }
        Ok(out)
    }
}

impl Inner {
    /// The log file of one database, opened on first use.
    fn db(&self, db: &str) -> std::io::Result<Arc<DbLog>> {
        if let Some(existing) = self.dbs.read().get(db) {
            return Ok(Arc::clone(existing));
        }
        let mut dbs = self.dbs.write();
        // Another writer may have opened it while this one waited.
        if let Some(existing) = dbs.get(db) {
            return Ok(Arc::clone(existing));
        }
        let path = db_dir(&self.root, db).join("wal.log");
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
        let db_log = Arc::new(DbLog {
            wal,
            durability: self.durability,
            colls: Mutex::new(colls),
            next_id: AtomicU32::new(next_id),
        });
        dbs.insert(db.to_string(), Arc::clone(&db_log));
        Ok(db_log)
    }

    /// Write every database's pending bytes to the disk, and make them
    /// durable.
    fn flush_all(&self) -> std::io::Result<()> {
        for db in self.dbs.read().values() {
            db.wal.sync()?;
        }
        Ok(())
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
        if let Err(e) = inner.flush_all() {
            // A log that cannot be written cannot promise anything, and
            // the writes that were already acknowledged would be lost
            // without saying so.
            //
            // mongod's answer to a journal that cannot be flushed is to
            // DIE (probed: capping the journal's file size killed mongod
            // with SIGXFSZ, and the client saw a dropped connection, not
            // an error reply). kryptondb answers the same way, there is no
            // error shape to match, because there is no server left to
            // send one.
            eprintln!("FATAL: the durable log could not be flushed: {e}");
            std::process::exit(1);
        }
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
            Err(e) => {
                // The database's file cannot be opened, the disk filled
                // up, or the root went away. There is no handle that can
                // record anything, so the handle records nothing and the
                // failure is counted. The engine keeps working: a log
                // that cannot be written makes no promise, and saying so
                // is better than pretending.
                self.inner.failures.fetch_add(1, Ordering::Relaxed);
                eprintln!("KryptonDB: the durable log could not open the database {db}: {e}");
                return Arc::new(CollHandle { db: None, id: 0 });
            }
        };
        // The collection's id: assigned in first-use order, and its name
        // written once, so a write does not carry the name.
        let id = {
            let mut colls = db_log.colls.lock();
            match colls.get(coll) {
                Some(&id) => id,
                None => {
                    let id = db_log.next_id.fetch_add(1, Ordering::Relaxed);
                    colls.insert(coll.to_string(), id);
                    db_log.wal.append(&Record::DefineCollection {
                        id,
                        name: coll.to_string(),
                    });
                    id
                }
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
        Ok(())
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
        db.wal.append(&record);
        if db.durability.is_fsync() {
            // mongod's `j:true`: the write is on the disk before the ack.
            let _ = db.wal.sync();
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
