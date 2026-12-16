//! The durable storage: what the engine asks of the disk.
//!
//! Two things live here: the checkpoint (the database's whole state) and
//! the fork's base (the parent's checkpoint a fork starts from).
//!
//! The fork's base is what makes a branch durable. A fork copies the
//! parent's state in O(1), a pointer bump, not an O(N) copy, so the
//! parent's documents are NOT in the fork's log. Without a base, a
//! restart would bring back the branch's own writes and nothing else:
//! the documents the branch inherited would be gone.
//!
//! # The order a checkpoint happens in
//!
//! A checkpoint is the only operation here that DESTROYS anything: it
//! empties the log it covers and deletes the generations before it. So it
//! is written, then READ BACK — every frame's checksum, the file's
//! version, the structure of its records, and the counts against the
//! snapshot that produced it — and only a checkpoint that passed that
//! read-back may clear the log or remove an older generation. A store
//! whose checkpoint cannot be read back is a store that no longer starts,
//! and the log it emptied was the only other copy of the writes.
//!
//! # Writing without copying the database
//!
//! The snapshot arrives as one owned value; this file streams it to the
//! disk frame by frame, so the memory a checkpoint needs is one frame's,
//! not the database's. (The snapshot itself is built by the engine under
//! the database's write lock; [`FileStorage`] neither builds it nor keeps
//! it alive past the call.)

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;

use kryptondb_core::engine::{PreparedCheckpoint, Storage};
use kryptondb_core::snapshot::DatabaseSnapshot;

use crate::checkpoint;
use crate::log::FileLog;

/// The durable storage the engine writes through.
pub struct FileStorage {
    root: PathBuf,
    log: Arc<FileLog>,
    /// What each database's last checkpoint was, so a database nothing has
    /// touched is not written again.
    stamps: Mutex<HashMap<String, Stamp>>,
    /// A fault the storage's own tests inject: make the read-back of a
    /// freshly written checkpoint fail, so the ordering between "the
    /// checkpoint verifies" and "the log may be emptied" can be tested on
    /// purpose rather than hoped for.
    #[cfg(test)]
    fault: Faults,
}

/// A database's last checkpoint, as the storage remembers it.
#[derive(Clone, Debug)]
struct Stamp {
    /// The generation whose file it wrote.
    generation: u64,
    /// The log's length when the checkpoint was taken, AFTER the log it
    /// covered was emptied if it was emptied. Any record written after
    /// that moved this number, so an equal number means the journaled
    /// state did not change.
    wal_len: u64,
    /// What the snapshot held.
    shape: Shape,
    /// The checkpoint's own length on the disk, so a file that was
    /// replaced or truncated underneath the store is not mistaken for the
    /// one that was verified.
    bytes: u64,
}

/// The shape of a snapshot: what makes a checkpoint's worth of work
/// change, without looking at a single document's bytes.
///
/// The bytes do not have to be here. A snapshot whose shape and journaled
/// state are both unchanged is one where nothing was written to the
/// database, and — because the skip also skips emptying the log — an
/// unexpected difference costs a stale checkpoint that the log is replayed
/// on top of, never a lost write.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shape(Vec<CollectionShape>);

#[derive(Clone, Debug, PartialEq, Eq)]
struct CollectionShape {
    name: String,
    documents: usize,
    indexes: usize,
    index_entries: usize,
}

impl Shape {
    fn of(snapshot: &DatabaseSnapshot) -> Self {
        Self(
            snapshot
                .collections
                .iter()
                .map(|collection| CollectionShape {
                    name: collection.name.clone(),
                    documents: collection.documents.len(),
                    indexes: collection.indexes.len(),
                    index_entries: collection
                        .indexes
                        .iter()
                        .map(|index| index.entries.len())
                        .sum(),
                })
                .collect(),
        )
    }
}

/// The faults [`FileStorage`]'s own tests inject.
#[cfg(test)]
#[derive(Default)]
struct Faults {
    fail_verification: std::sync::atomic::AtomicBool,
}

impl FileStorage {
    /// The storage over one root.
    pub fn new(root: impl Into<PathBuf>, log: Arc<FileLog>) -> Self {
        Self {
            root: root.into(),
            log,
            stamps: Mutex::new(HashMap::new()),
            #[cfg(test)]
            fault: Faults::default(),
        }
    }

    /// The root the files live under.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether a database has been written to since its last checkpoint.
    ///
    /// The periodic checkpointer asks this before it builds a snapshot:
    /// a branch nothing has touched does not have to be copied, encoded,
    /// or written. `true` is always the safe answer (a database that was
    /// not written is simply checkpointed again), so a store that cannot
    /// tell reports `true`.
    pub fn changed_since_checkpoint(&self, db: &str) -> bool {
        let stamp = match self.stamps.lock().get(db).cloned() {
            Some(s) => s,
            None => return true,
        };
        let path = checkpoint::checkpoint_path(&self.root, db, stamp.generation);
        let Ok(metadata) = std::fs::metadata(&path) else {
            return true;
        };
        if metadata.len() != stamp.bytes {
            return true;
        }
        let wal_len = match self.log.logical_len(db) {
            Ok(len) => len,
            Err(_) => return true,
        };
        wal_len != stamp.wal_len
    }

    /// The generations a database's checkpoints may not lose: the ones a
    /// fork's base points at.
    ///
    /// A fork's base names the parent's checkpoint generation it starts
    /// from, so that generation has to survive the parent's next
    /// checkpoint.
    fn pinned_generations(&self, db: &str) -> std::io::Result<Vec<(String, u64)>> {
        let pinned = pinned_by_forks(&self.root, db)?;
        Ok(pinned
            .into_iter()
            .map(|generation| (db.to_string(), generation))
            .collect())
    }

    /// Whether the database's last checkpoint still covers it, and the
    /// generation to answer with when it does.
    ///
    /// "Covers it" is three things at once, all checked here:
    ///
    /// * the checkpoint file is still the one that was verified — same
    ///   generation, same length — so the answer is about the file the
    ///   store really has;
    /// * the database's log has not grown, so no journaled write happened
    ///   since the snapshot was taken;
    /// * the snapshot's shape is the one that was written down, which is
    ///   what catches a change that writes no log record (an index build
    ///   writes its catalog, not a document).
    fn unchanged(&self, db: &str, shape: &Shape) -> Option<u64> {
        let stamp = self.stamps.lock().get(db).cloned()?;
        if stamp.shape != *shape {
            return None;
        }
        let path = checkpoint::checkpoint_path(&self.root, db, stamp.generation);
        let metadata = std::fs::metadata(&path).ok()?;
        if metadata.len() != stamp.bytes {
            return None;
        }
        match self.log.logical_len(db) {
            Ok(len) if len == stamp.wal_len => Some(stamp.generation),
            _ => None,
        }
    }

    /// Read a checkpoint back and hold it against the snapshot that was
    /// written, so the log it covers may be emptied.
    fn verify_written(
        &self,
        path: &Path,
        snapshot: &DatabaseSnapshot,
    ) -> std::io::Result<checkpoint::CheckpointStats> {
        #[cfg(test)]
        if self
            .fault
            .fail_verification
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the checkpoint verification failure the test asked for",
            ));
        }
        let stats = checkpoint::verify(path)?;
        if let Some(why) = stats.disagreement(&checkpoint::CheckpointStats::of(snapshot)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {why}", path.display()),
            ));
        }
        Ok(stats)
    }
}

/// The checkpoint generations of `db` that another database's fork base
/// points at.
///
/// A fork's base names the parent's checkpoint generation it starts from,
/// so that generation has to survive the parent's next checkpoint, and the
/// parent's files have to survive the parent's drop.
pub fn pinned_by_forks(root: &Path, db: &str) -> std::io::Result<Vec<u64>> {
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
        let path = entry.path().join("base");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };
        let Ok(doc) = bson::from_slice::<bson::Document>(&bytes) else {
            continue;
        };
        let Some(source) = doc.get_str("source").ok() else {
            continue;
        };
        if source != db {
            continue;
        }
        out.push(doc.get_i64("generation").map(|g| g as u64).unwrap_or(0));
    }
    Ok(out)
}

/// The generation a database's next checkpoint gets.
pub fn next_generation(root: &Path, db: &str) -> std::io::Result<u64> {
    Ok(checkpoint::generations(root, db)?
        .last()
        .copied()
        .unwrap_or(0)
        + 1)
}

impl Storage for FileStorage {
    fn changed_since_checkpoint(&self, db: &str) -> bool {
        FileStorage::changed_since_checkpoint(self, db)
    }

    fn prepare_checkpoint(
        &self,
        db: &str,
        snapshot: &DatabaseSnapshot,
    ) -> std::io::Result<Option<PreparedCheckpoint>> {
        let shape = Shape::of(snapshot);
        if self.unchanged(db, &shape).is_some() {
            return Ok(None);
        }
        let generation = next_generation(&self.root, db)?;
        let path = checkpoint::checkpoint_path(&self.root, db, generation);
        checkpoint::write(&path, snapshot)?;
        let written = match self.verify_written(&path, snapshot) {
            Ok(stats) => stats,
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                return Err(e);
            }
        };
        Ok(Some(PreparedCheckpoint {
            generation,
            bytes: written.bytes,
        }))
    }

    fn finalize_checkpoint(
        &self,
        db: &str,
        prepared: PreparedCheckpoint,
        snapshot: &DatabaseSnapshot,
        clear_log: bool,
    ) -> std::io::Result<()> {
        let shape = Shape::of(snapshot);
        if clear_log && !self.has_forks(db) {
            self.log.clear(db)?;
        }
        let wal_len = if clear_log {
            self.log.logical_len(db)?
        } else {
            // Concurrent writes landed while the snapshot was being written:
            // keep the WAL intact and mark the stamp dirty so the next
            // checkpoint compacts it once writes quiet down.
            u64::MAX
        };
        self.stamps.lock().insert(
            db.to_string(),
            Stamp {
                generation: prepared.generation,
                wal_len,
                shape,
                bytes: prepared.bytes,
            },
        );
        let pinned = self.pinned_generations(db)?;
        for older in checkpoint::generations(&self.root, db)? {
            if older >= prepared.generation {
                continue;
            }
            if pinned.iter().any(|(_, g)| *g == older) {
                continue;
            }
            let _ = std::fs::remove_file(checkpoint::checkpoint_path(&self.root, db, older));
        }
        Ok(())
    }

    fn checkpoint(&self, db: &str, snapshot: &DatabaseSnapshot) -> std::io::Result<u64> {
        let shape = Shape::of(snapshot);
        // An unchanged database is not written again: the checkpoint on
        // the disk already covers it, and rewriting a whole branch every
        // minute is the cost this store was paying for nothing. Nothing is
        // destroyed on this path (no log emptied, no generation removed),
        // so the answer is only ever "the file you already have".
        if let Some(generation) = self.unchanged(db, &shape) {
            return Ok(generation);
        }

        let generation = next_generation(&self.root, db)?;
        let path = checkpoint::checkpoint_path(&self.root, db, generation);
        checkpoint::write(&path, snapshot)?;
        // The read-back: checksums, frame structure, the file's version,
        // and the counts against the snapshot. This is the point of no
        // return — past it the log is emptied — so it is the last thing
        // that can refuse.
        let written = match self.verify_written(&path, snapshot) {
            Ok(stats) => stats,
            Err(e) => {
                // Not a checkpoint this store can trust, and the log still
                // holds everything it would have covered. Take the file
                // out of the way (the recovery reads the LATEST generation,
                // and it must not be this one) and refuse.
                let _ = std::fs::remove_file(&path);
                return Err(e);
            }
        };
        // The log of a database a fork was taken from cannot be emptied:
        // the fork's base needs the records between the checkpoint and
        // the fork.
        if !self.has_forks(db) {
            self.log.clear(db)?;
        }
        self.stamps.lock().insert(
            db.to_string(),
            Stamp {
                generation,
                wal_len: self.log.logical_len(db)?,
                shape,
                bytes: written.bytes,
            },
        );
        // The older checkpoints are no longer needed, except the ones a
        // fork's base points at. Only now: the new generation is whole and
        // the log behind it is empty.
        let pinned = self.pinned_generations(db)?;
        for older in checkpoint::generations(&self.root, db)? {
            if older == generation {
                continue;
            }
            if pinned.iter().any(|(_, g)| *g == older) {
                continue;
            }
            let _ = std::fs::remove_file(checkpoint::checkpoint_path(&self.root, db, older));
        }
        Ok(generation)
    }

    fn base_of(&self, db: &str) -> (u64, u64) {
        // The latest checkpoint's generation, and how far the log has got
        // in the file. The offset is taken under the log's own write lock,
        // after its pending bytes are written out, so it is a record
        // boundary the file really has: a replay that stops there stops
        // between two records, never inside one, and never past the end.
        let generation = checkpoint::generations(&self.root, db)
            .ok()
            .and_then(|generations| generations.last().copied())
            .unwrap_or(0);
        let offset = self.log.flushed_mark(db);
        (generation, offset)
    }

    fn has_forks(&self, db: &str) -> bool {
        self.pinned_generations(db)
            .map(|pinned| !pinned.is_empty())
            .unwrap_or(false)
    }

    fn fork_base(
        &self,
        target: &str,
        source: &str,
        generation: u64,
        offset: u64,
    ) -> std::io::Result<()> {
        let dir = crate::log::db_dir(&self.root, target);
        std::fs::create_dir_all(&dir)?;
        let doc = bson::doc! {
            "source": source,
            "generation": generation as i64,
            "offset": offset as i64,
        };
        let path = dir.join("base");
        let tmp = dir.join("base.tmp");
        let bytes = bson::to_vec(&doc)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        {
            use std::io::Write;
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, &path)?;
        crate::log::fsync_dir(&dir)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wal::Durability;
    use bson::doc;
    use kryptondb_core::Log;
    use std::sync::atomic::Ordering;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kryptondb-storage-store-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn storage(dir: &Path) -> (Arc<FileLog>, Arc<FileStorage>) {
        let log = Arc::new(FileLog::open(dir, Durability::Buffered).unwrap());
        let storage = Arc::new(FileStorage::new(dir, log.clone()));
        (log, storage)
    }

    fn generations_of(dir: &Path, db: &str) -> Vec<u64> {
        checkpoint::generations(dir, db).unwrap()
    }

    #[test]
    fn a_fork_records_its_base() {
        let dir = temp("base");
        let (log, storage) = storage(&dir);
        let mut engine = kryptondb_core::Engine::new();
        engine.set_log(Some(log.clone()));
        engine.set_storage(Some(storage));
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        // The parent's checkpoint: the fork's base is it, plus the log
        // that came after.
        engine.checkpoint_database("app").unwrap();
        engine.fork_database("app", "branch").unwrap();

        // The branch's base names the parent's checkpoint.
        let base = dir.join("branch").join("base");
        assert!(base.exists(), "the fork's base is recorded");
        let doc: bson::Document = bson::from_slice(&std::fs::read(&base).unwrap()).unwrap();
        assert_eq!(doc.get_str("source").unwrap(), "app");
        assert!(doc.get_i64("generation").unwrap() >= 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_fork_s_base_offset_is_a_record_boundary_the_file_has() {
        let dir = temp("base-offset");
        let (log, storage) = storage(&dir);
        let mut engine = kryptondb_core::Engine::new();
        engine.set_log(Some(log.clone()));
        engine.set_storage(Some(storage.clone()));
        engine
            .insert_documents(
                "app",
                "users",
                (0..10).map(|i| doc! { "_id": i }).collect::<Vec<_>>(),
            )
            .unwrap();
        engine.checkpoint_database("app").unwrap();
        engine
            .insert_documents(
                "app",
                "users",
                (10..20).map(|i| doc! { "_id": i }).collect::<Vec<_>>(),
            )
            .unwrap();
        // The writes are still in the log's pending buffer: the offset the
        // fork takes has to be a boundary of the file, so the base is the
        // length AFTER them and the replay stops between two records.
        let (generation, offset) = storage.base_of("app");
        assert!(generation >= 1);
        let recovered = crate::wal::recover(&dir.join("app").join("wal.log")).unwrap();
        assert_eq!(
            recovered.valid_len as u64, offset,
            "the base is the file's valid prefix, not a number in the middle of a record"
        );
        assert!(!recovered.torn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unchanged_database_is_not_written_again() {
        let dir = temp("unchanged");
        let (log, storage) = storage(&dir);
        let mut engine = kryptondb_core::Engine::new();
        engine.set_log(Some(log.clone()));
        engine.set_storage(Some(storage.clone()));
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        let first = engine.checkpoint_database("app").unwrap() as u64;
        assert!(first >= 1);
        assert!(!storage.changed_since_checkpoint("app"));

        // Nothing was written: the same generation answers, and no second
        // file appears.
        let again = storage
            .checkpoint("app", &snapshot(&engine, "app"))
            .unwrap();
        assert_eq!(again, first, "the checkpoint on the disk still covers it");
        assert_eq!(generations_of(&dir, "app"), vec![first]);

        // A write moves it, and the next checkpoint is a new generation.
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 2 }])
            .unwrap();
        assert!(storage.changed_since_checkpoint("app"));
        let next = storage
            .checkpoint("app", &snapshot(&engine, "app"))
            .unwrap();
        assert_eq!(next, first + 1);
        assert_eq!(generations_of(&dir, "app"), vec![first + 1]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The snapshot the engine would hand the checkpointer.
    fn snapshot(engine: &kryptondb_core::Engine, db: &str) -> DatabaseSnapshot {
        let handle = engine.get_handle(db).unwrap();
        let state = handle.write();
        DatabaseSnapshot::of(&state)
    }

    #[test]
    fn a_checkpoint_that_does_not_verify_leaves_the_log_and_the_older_generation() {
        let dir = temp("verify-failure");
        let (log, storage) = storage(&dir);
        let mut engine = kryptondb_core::Engine::new();
        engine.set_log(Some(log.clone()));
        engine.set_storage(Some(storage.clone()));
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 1 }])
            .unwrap();
        let first = engine.checkpoint_database("app").unwrap() as u64;
        // A write the checkpoint does not hold, sitting in the log.
        engine
            .insert_documents("app", "users", vec![doc! { "_id": 2 }])
            .unwrap();
        log.sync().unwrap();
        let wal = dir.join("app").join("wal.log");
        let before = crate::wal::recover(&wal).unwrap();

        // The read-back fails, which is what a disk that mangled the write
        // or a build that disagrees with its own format looks like.
        storage
            .fault
            .fail_verification
            .store(true, Ordering::Relaxed);
        let snapshot = snapshot(&engine, "app");
        let error = storage
            .checkpoint("app", &snapshot)
            .expect_err("a checkpoint that does not verify is refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        storage
            .fault
            .fail_verification
            .store(false, Ordering::Relaxed);

        // The log is untouched: every record the checkpoint would have
        // covered is still there.
        let after = crate::wal::recover(&wal).unwrap();
        assert_eq!(
            after.record_count(),
            before.record_count(),
            "the log is not emptied"
        );
        assert_eq!(after.valid_len, before.valid_len);
        // The generation that was written is gone, and the one that was
        // good is still the latest: a restart reads a checkpoint it can
        // trust.
        assert_eq!(generations_of(&dir, "app"), vec![first]);
        // And the same checkpoint, verified this time, works.
        let written = storage.checkpoint("app", &snapshot).unwrap();
        assert_eq!(written, first + 1);
        assert!(checkpoint::verify(&checkpoint::checkpoint_path(&dir, "app", written,)).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
