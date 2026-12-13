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

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kryptondb_core::engine::Storage;
use kryptondb_core::snapshot::DatabaseSnapshot;

use crate::checkpoint;
use crate::log::FileLog;

/// The durable storage the engine writes through.
pub struct FileStorage {
    root: PathBuf,
    log: Arc<FileLog>,
}

impl FileStorage {
    /// The storage over one root.
    pub fn new(root: impl Into<PathBuf>, log: Arc<FileLog>) -> Self {
        Self {
            root: root.into(),
            log,
        }
    }

    /// The root the files live under.
    pub fn root(&self) -> &Path {
        &self.root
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
    fn checkpoint(&self, db: &str, snapshot: &DatabaseSnapshot) -> std::io::Result<u64> {
        let generation = next_generation(&self.root, db)?;
        let path = checkpoint::checkpoint_path(&self.root, db, generation);
        // The checkpoint is on the disk before the log is emptied: the
        // log's records are the only record of the writes the checkpoint
        // does not hold.
        checkpoint::write(&path, snapshot)?;
        // The log of a database a fork was taken from cannot be emptied:
        // the fork's base needs the records between the checkpoint and
        // the fork.
        if !self.has_forks(db) {
            self.log.clear(db)?;
        }
        // The older checkpoints are no longer needed, except the ones a
        // fork's base points at.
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
        // on the disk. The log's PENDING bytes are not durable yet, so
        // they are not part of a base.
        let generation = checkpoint::generations(&self.root, db)
            .ok()
            .and_then(|generations| generations.last().copied())
            .unwrap_or(0);
        // The log's LOGICAL length: the pending bytes are in it, and a
        // recovery that finds a shorter file simply stops there, the
        // parent's writes that were not durable are the parent's loss,
        // not the fork's.
        let offset = self.log.logical_len(db).unwrap_or(0);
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
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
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

    #[test]
    fn a_fork_records_its_base() {
        let dir = std::env::temp_dir().join(format!("kryptondb-base-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = Arc::new(FileLog::open(&dir, Durability::Buffered).unwrap());
        let storage = FileStorage::new(dir.clone(), log.clone());
        let mut engine = kryptondb_core::Engine::new();
        engine.set_log(Some(log.clone()));
        engine.set_storage(Some(Arc::new(storage)));
        engine
            .insert_documents("app", "users", vec![bson::doc! { "_id": 1 }])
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
}
