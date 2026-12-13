//! The durable log's seam: what a write records, and where.
//!
//! The engine owns no file. A store adds a write-ahead log beside it —
//! `.kryptondb/data` under the project is the suggested path, named with
//! `--data-dir`, and the default mode has no log at all — and this module is
//! the boundary between the two: the store says WHAT happened to a record,
//! and the log decides how that is written down.
//!
//! Every mechanism here was probed on a live mongod 9.0.9 first (the
//! probes are in `<probe-workspace>/probes/`, the findings in
//! `docs/perf-campaign.md`):
//!
//! - **mongod's journal is per-document, not per-batch.** A batch large
//!   enough to span the journal's flush window, killed mid-batch, left
//!   a contiguous *prefix* of the batch on disk (100 500 of 200 000
//!   documents, ids 0..100 499). A per-batch record could not produce a
//!   prefix. So one write here is one document, and a batch that fails
//!   half way leaves the documents before the failure in the log.
//!
//! - **mongod's journal reaches the disk on a timer**
//!   (`journalCommitInterval` = 100 ms), not on the write. A write
//!   acknowledged inside that window can be lost by a crash, and only
//!   `j: true` is safe unconditionally.
//!
//! - **mongod's `fsync` is a real barrier.** With it, a write survives a
//!   `kill -9` immediately; without it, everything inside the 100 ms
//!   window is lost. kryptondb's `fsync` is currently a documented no-op, which
//!   is honest in RAM and would be a lie in a durable mode.
//!
//! The seam is deliberately cheap: with no log attached, recording a
//! write is a single `Option` test and nothing else. The in-memory mode
//! must stay byte-identical to today's.

use std::sync::Arc;

/// What one write did to the store.
///
/// The log records these per DOCUMENT, not per batch, mongod's journal is
/// per-document too (probed: a batch large enough to span the journal's
/// flush window, killed mid-batch, left a contiguous PREFIX of the batch
/// on disk, 100 500 of 200 000 documents, ids 0..100 499). A per-batch
/// record could not produce a prefix.
///
/// A document write carries the record's own bytes, the log stores what
/// the store holds, so a replay restores the record exactly, not a
/// re-encoding of it.
///
/// The `_id` key rides along because the `_id` index is a map from that
/// key to the record id, and a replay has to rebuild it. The key is
/// stored rather than recomputed because the tagged encoding is what
/// gives kryptondb mongod's cross-type numeric equality (`_id: 1` and
/// `_id: 1.0` are the same key), recomputing it from the bytes would
/// work today, but storing what the index actually holds cannot drift.
#[derive(Clone, Debug, PartialEq)]
pub enum JournalOp {
    /// A record was written into the store under a new record id.
    Insert {
        rid: u64,
        id_key: Vec<u8>,
        bytes: Vec<u8>,
    },
    /// A record was replaced in place: the same record id, the same `_id`
    /// key, new bytes. mongod's update replaces the record in place and
    /// keeps both, so the `_id` index entry is unchanged and the key does
    /// not ride along.
    Replace { rid: u64, bytes: Vec<u8> },
    /// A record was removed.
    Delete { rid: u64, id_key: Vec<u8> },
}

/// One collection's writes, recorded.
///
/// A handle is bound to one collection of one database: the store records
/// a write without having to know where the log keeps it. The engine hands
/// the store the right handle, so a forked branch, which has its own
/// database, records into its own log and never its parent's.
pub trait CollectionLog: Send + Sync {
    /// Record one operation.
    ///
    /// This never fails and never blocks on I/O: the operation joins an
    /// in-memory buffer, and the buffer reaches the disk on mongod's timer
    /// (100 ms, `journalCommitInterval`, probed). An allocation failure is
    /// an abort, which is what mongod's own log buffer does when it cannot
    /// grow.
    fn append(&self, op: &JournalOp);
}

/// The engine's durable log.
///
/// A log owns the files; it hands out one handle per collection.
pub trait Log: Send + Sync {
    /// The handle that records one collection's writes.
    fn collection(&self, db: &str, coll: &str) -> Arc<dyn CollectionLog>;

    /// A collection's catalog changed: its uuid, its options, its default
    /// collation, or its index definitions.
    ///
    /// The catalog is durable in its own right. The log records
    /// DOCUMENTS, and a collection's indexes and options are not
    /// documents: without this, an index created a moment before a
    /// restart would be gone after it, and a restart that keeps the
    /// documents but loses the indexes is a database that answers
    /// wrongly.
    ///
    /// `meta` is the collection's whole catalog, in mongod's own
    /// vocabulary (see `kryptondb_core::catalog`).
    fn catalog(&self, db: &str, coll: &str, meta: &bson::Document) -> std::io::Result<()> {
        let _ = (db, coll, meta);
        Ok(())
    }

    /// Make every recorded write durable, the `fsync` barrier.
    ///
    /// mongod's `fsync` command really flushes, and a durable log that
    /// did not would be promising something it cannot deliver.
    fn sync(&self) -> std::io::Result<()>;

    /// Whether this database's log can record a write right now.
    ///
    /// A write the log cannot record is a write a restart would lose, so
    /// the command that asked for it has to hear about it. The check runs
    /// before a write (opening the database's file is where a full disk or
    /// a vanished directory shows up) and again after one (a sync or a
    /// flush that failed while the write was happening).
    fn check(&self, _db: &str) -> std::io::Result<()> {
        Ok(())
    }

    /// A database was dropped: the log must not bring it back.
    ///
    /// This is the durable half of `dropDatabase`. It runs BEFORE the
    /// engine forgets the database, so a drop that cannot be made durable
    /// fails the command and leaves the database where it was, rather than
    /// acknowledging a drop a restart would undo.
    fn drop_database(&self, _db: &str) -> std::io::Result<()> {
        Ok(())
    }

    /// A collection was dropped: the log must not bring its documents back.
    ///
    /// Like `drop_database`, this runs BEFORE the engine forgets the
    /// collection.
    fn drop_collection(&self, _db: &str, _coll: &str) -> std::io::Result<()> {
        Ok(())
    }

    /// Record a database's TTL deadline, in milliseconds since the Unix
    /// epoch, and the TTL it is counting down.
    ///
    /// A branch's TTL is lifecycle state: a restart that forgot it would
    /// hand a dead branch back, and one that restarted the clock would
    /// silently give an idle branch a longer life than it was granted.
    fn set_ttl(&self, _db: &str, _deadline_ms: i64, _duration_ms: i64) -> std::io::Result<()> {
        Ok(())
    }

    /// A collection was renamed: whatever the source's log holds is the
    /// target's, from here on.
    ///
    /// The documents of a rename are not re-written: the collection moved in
    /// memory, so the log still holds them under the source's name, and a
    /// replay has to be told to move them. A cross-database rename is not
    /// this record's job: a log covers one database, so the engine writes the
    /// documents into the target's own log instead.
    ///
    /// Like the drops above, this runs BEFORE the engine forgets the source,
    /// so a rename that cannot be made durable fails and changes nothing.
    fn rename_collection(
        &self,
        _from_db: &str,
        _from_coll: &str,
        _to_db: &str,
        _to_coll: &str,
    ) -> std::io::Result<()> {
        Ok(())
    }

    /// Record a database's process-independent lifecycle state: whether it is
    /// pinned, whether it is sealed, the memory ceiling it was granted, and
    /// the grace deadline it is counting down.
    ///
    /// These are not documents, and they are not the TTL either: a pin is a
    /// promise the janitor keeps ("never drop this"), a seal is a promise the
    /// write path keeps ("this template cannot change"), a ceiling is a
    /// resource contract, and a grace is the moment a released branch goes.
    /// A restart that forgot any of them would break the promise silently.
    ///
    /// `state` is the whole state document; the log decides how it is
    /// written down, so a cleared pin is written as a clear rather than left
    /// behind.
    fn database_state(&self, _db: &str, _state: &bson::Document) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_insert_carries_the_record_id_the_key_and_the_bytes() {
        let op = JournalOp::Insert {
            rid: 7,
            id_key: vec![1, 2, 3],
            bytes: vec![4, 5, 6],
        };
        assert_eq!(op, op.clone());
    }

    #[test]
    fn a_replace_does_not_carry_the_key_because_the_id_is_immutable() {
        // mongod's update replaces the record in place: the `_id` index
        // entry is unchanged, so a replay needs no key.
        let op = JournalOp::Replace {
            rid: 7,
            bytes: vec![4, 5, 6],
        };
        match op {
            JournalOp::Replace { rid, bytes } => {
                assert_eq!(rid, 7);
                assert_eq!(bytes, vec![4, 5, 6]);
            }
            other => panic!("expected a replace, got {other:?}"),
        }
    }
}
