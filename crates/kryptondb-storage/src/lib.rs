//! kryptondb's durable storage: the write-ahead log.
//!
//! kryptondb's default mode is disposable, the whole database lives in the heap
//! and a restart loses it. This crate is the durable half: the log that
//! records what the store did, so a restart can replay it.
//!
//! The seam between the two is in `kryptondb-core` (`kryptondb_core::journal`): the
//! store says WHAT happened to a record, and the log decides how that is
//! written down. This crate is the "how": the file format, the writer, and
//! the reader that recovers a log after a crash.
//!
//! The mechanisms here were probed on a live mongod 8.3.9 first (the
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
//! Nothing here changes the disposable mode: the engine carries no log
//! unless one is attached, and a log that is attached is the only thing
//! that ever touches the disk.

pub mod checkpoint;
pub mod format;
pub mod log;
pub mod recovery;
pub mod storage;
pub mod wal;

pub use checkpoint::{checkpoint_path, generations, latest, write as write_checkpoint};
pub use format::Record;
pub use log::FileLog;
pub use recovery::{recover_into, Recovery};
pub use storage::FileStorage;
pub use wal::{recover, truncate, Durability, Recovered, Wal, COMMIT_INTERVAL_MS};
