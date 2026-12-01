//! Replay and checkpoint operations for optional storage.

use super::*;

impl Engine {
    /// Restore a record the log holds.
    pub fn replay_insert(
        &self,
        db_name: &str,
        coll_name: &str,
        rid: u64,
        id_key: &[u8],
        bytes: &[u8],
    ) -> Result<(), EngineError> {
        let Some(stored) = crate::raw::StoredDoc::from_raw_bytes(bytes.to_vec()) else {
            return Err(EngineError::LogRecordInvalid(
                "a logged document does not parse".into(),
            ));
        };
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        db.ensure_collection_mut(coll_name)
            .replay_insert(rid, id_key, stored);
        Ok(())
    }

    /// Restore a record's new bytes.
    pub fn replay_replace(
        &self,
        db_name: &str,
        coll_name: &str,
        rid: u64,
        bytes: &[u8],
    ) -> Result<(), EngineError> {
        let Some(stored) = crate::raw::StoredDoc::from_raw_bytes(bytes.to_vec()) else {
            return Err(EngineError::LogRecordInvalid(
                "a logged document does not parse".into(),
            ));
        };
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        db.ensure_collection_mut(coll_name)
            .replay_replace(rid, stored);
        Ok(())
    }

    /// Restore a removal.
    pub fn replay_delete(
        &self,
        db_name: &str,
        coll_name: &str,
        rid: u64,
        id_key: &[u8],
    ) -> Result<(), EngineError> {
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        db.ensure_collection_mut(coll_name)
            .replay_delete(rid, id_key);
        Ok(())
    }

    /// Restore a batch of records the log holds.
    ///
    /// One lock for the whole batch: a recovery restores a collection's
    /// documents one at a time, and a lock per document is a lock per
    /// document.
    ///
    /// The documents are BORROWED, and the copy happens here, once, where
    /// the bytes reach the store. A recovery reads a log that holds every
    /// document of a database; the bytes are copied exactly once on the
    /// way in.
    pub fn replay_documents<'a, I>(
        &self,
        db_name: &str,
        coll_name: &str,
        documents: I,
    ) -> Result<(), EngineError>
    where
        I: IntoIterator<Item = (u64, &'a [u8], &'a [u8])>,
    {
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        let state = db.ensure_collection_mut(coll_name);
        for (rid, id_key, bytes) in documents {
            let stored = crate::raw::StoredDoc::from_trusted_bytes(bytes.to_vec());
            state.replay_insert(rid, id_key, stored);
        }
        Ok(())
    }

    /// Restore a collection's catalog: its uuid, its options, its default
    /// collation, and its indexes.
    ///
    /// The indexes are BUILT, not copied: their entries come from the
    /// documents, so they are built the way `createIndex` builds them,
    /// one walk per distinct key, not the incremental path's
    /// lookup-then-insert double walk. The documents must already be in
    /// the store when this is called.
    pub fn replay_collection_meta(
        &self,
        db_name: &str,
        coll_name: &str,
        meta: &bson::Document,
    ) -> Result<(), EngineError> {
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        let state = db.ensure_collection_mut(coll_name);
        let Some(specs) = crate::catalog::apply_collection_meta(state, meta) else {
            return Err(EngineError::LogRecordInvalid(
                "a collection's catalog cannot be restored".into(),
            ));
        };
        for spec in specs {
            state.create_index_with_options(&spec);
        }
        Ok(())
    }

    /// Make every recorded write durable, the `fsync` command's barrier.
    ///
    /// mongod's `fsync` really flushes (probed: with it, an acknowledged
    /// write survives a `kill -9` immediately; without it, everything
    /// inside the 100 ms window is lost), so a durable log that did not
    /// flush would promise something it cannot deliver.
    ///
    /// In the disposable mode there is nothing to make durable, and the
    /// call succeeds.
    pub fn sync_log(&self) -> Result<(), EngineError> {
        if let Some(log) = &self.log {
            log.sync().map_err(|e| EngineError::LogIo(e.to_string()))?;
        }
        Ok(())
    }

    // ---------------------------------------------------------------------
    // The checkpoint
    //
    // A checkpoint is a flat, sorted snapshot of a database: its
    // collections, their metadata, and their documents. It is what the
    // log is replayed on top of, and what makes the log bounded, a
    // checkpoint covers everything the log holds, so the log can be
    // emptied.
    //
    // The snapshot is taken UNDER the database's write lock and the
    // checkpointer is called under that same lock: a write that slipped
    // between the snapshot and the log's emptying would be lost, and a
    // write cannot slip in while the lock is held.
    // ---------------------------------------------------------------------

    /// Set the durable storage. `None` disables checkpointing: the log
    /// then grows, and a restart replays all of it.
    pub fn set_storage(&mut self, storage: Option<Arc<dyn Storage>>) {
        self.storage = storage;
    }

    /// Write a checkpoint of one database.
    ///
    /// `false` when there is no checkpointer, or no such database.
    pub fn checkpoint_database(&self, db_name: &str) -> std::io::Result<bool> {
        let Some(storage) = &self.storage else {
            return Ok(false);
        };
        let Some(handle) = self.get_handle(db_name) else {
            return Ok(false);
        };
        // The write lock: no write to this database can happen while the
        // snapshot is taken and the checkpoint is written.
        let db = handle.write();
        let snapshot = DatabaseSnapshot::of(&db);
        storage.checkpoint(db_name, &snapshot)?;
        Ok(true)
    }

    /// Write a checkpoint of every database. Returns how many were
    /// written.
    pub fn checkpoint_all(&self) -> std::io::Result<usize> {
        let names: Vec<String> = self.databases.read().keys().cloned().collect();
        let mut written = 0;
        for name in names {
            if self.checkpoint_database(&name)? {
                written += 1;
            }
        }
        Ok(written)
    }
}
