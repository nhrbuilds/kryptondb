//! kryptondb's durable storage: the write-ahead log.
//!
//! The server keeps its data in a store directory, and this crate is that
//! store: the log that records what the server did, the checkpoints it is
//! replayed on top of, and the recovery that rebuilds a database after a
//! crash.
//!
//! The seam between the two is in `kryptondb-core` (`kryptondb_core::journal`): the
//! store says WHAT happened to a record, and the log decides how that is
//! written down. This crate is the "how": the file format, the writer, and
//! the reader that recovers a log after a crash.
//!
//! The mechanisms here were probed on a live mongod 9.0.9 first (the
//! probes are in `<probe-workspace>/probes/`, the findings in
//! `docs/perf-campaign.md`):
//!
//! - **mongod's journal reaches the disk on a timer**
//!   (`journalCommitInterval` = 100 ms), not on the write. A write
//!   acknowledged inside that window can be lost by a crash, and only
//!   `j: true` is safe unconditionally.
//!
//! - **mongod's `fsync` is a real barrier.** With it, a write survives a
//!   `kill -9` immediately; without it, everything inside the 100 ms
//!   window is lost.
//!
//! - **mongod's journal is per-document.** A batch large enough to span
//!   the journal's flush window, killed mid-batch, left a contiguous
//!   *prefix* of the batch on disk (100 500 of 200 000 documents, ids
//!   0..100 499). A per-batch record could not produce a prefix.
//!
//! The in-memory mode runs the same engine with no log attached, and then
//! nothing here touches the disk: a log that is attached is the only thing
//! that ever writes.
//!
//! # What the store promises, and where it is written down
//!
//! * **A frame is bounded, and the bound is a runtime check.** A record is
//!   one document plus the `_id` key it was indexed under, so the largest
//!   legitimate one is two documents' worth; a writer refuses anything over
//!   that instead of writing a frame the reader would take for a torn tail.
//! * **A checkpoint is read back before anything is destroyed.** Its frames,
//!   their checksums, its own layout, and its counts are verified BEFORE the
//!   log it covers is emptied and the generations before it are deleted.
//! * **A large index level is a sequence of frames, not one frame.** The
//!   checkpoint's third layout pages a level into bounded batches.
//! * **The directory entries are synced, not just the files.** A new log, a
//!   new checkpoint and the store's own marker are durable as NAMES as well
//!   as bytes, or a power loss loses files whose contents were written.
//! * **A database nothing has touched is not rewritten.** A periodic
//!   checkpoint of an unchanged branch costs a comparison, not a copy.
//! * **[`verify_store`] is the read-only answer to "is this store sound".**
//!   It reports what the directory holds and everything wrong with it,
//!   without repairing anything.

pub mod checkpoint;
pub mod format;
pub mod fsck;
pub mod log;
pub mod recovery;
pub mod storage;
pub mod version;
pub mod wal;

pub use checkpoint::{checkpoint_path, generations, latest, write as write_checkpoint};
pub use format::Record;
pub use fsck::{
    verify_store, BaseReport, CheckpointReport, DatabaseReport, FsckError, FsckErrorKind,
    FsckReport, FsckTotals, LogReport, StorageError,
};
pub use log::FileLog;
pub use recovery::{recover_into, Recovery};
pub use storage::FileStorage;
pub use version::{FormatError, MIN_READABLE_VERSION, STORE_VERSION};
pub use wal::{recover, truncate, Durability, Recovered, Wal, COMMIT_INTERVAL_MS};
