#![allow(
    clippy::too_many_arguments,
    clippy::new_without_default,
    clippy::len_zero,
    clippy::needless_borrow,
    clippy::unnecessary_map_or,
    irrefutable_let_patterns,
    clippy::collapsible_if,
    clippy::collapsible_match
)]
//! In-memory Copy-on-Write storage engine for `kryptondb`, a disposable document
//! store for agents, compatible with the MongoDB wire protocol.
//!
//! # Design
//!
//! * `im::OrdMap<u64, Arc<StoredDoc>>` per collection: the record store, keyed by
//!   record id, holding each document's canonical wire bytes with a lazily built
//!   parsed view. `OrdMap` per secondary index. Cloning is an `O(1)` refcount
//!   bump; writes are path-copying.
//! * `DatabaseState` = `OrdMap<String, Arc<CollectionState>>`.
//! * `Engine` = per-DB sharded `RwLock<HashMap<DB, Arc<RwLock<DatabaseState>>>>`.
//!   `fork_database` clones the inner `DatabaseState` (pointer bump) and inserts a new handle, `~100µs` wire.
//!
//! ```rust
//! use kryptondb_core::Engine;
//! use bson::doc;
//! let e = Engine::new();
//! e.insert_documents("test", "users", vec![doc! {"name": "a"}]).unwrap();
//! e.fork_database("test", "branch").unwrap();
//! assert_eq!(e.count_documents("branch", "users").unwrap(), 1);
//! ```
//!
//! # Limits
//!
//! Disposable by design: the default mode keeps everything in memory and a
//! restart loses it. An opt-in write-ahead log exists (`--data-dir`) but is
//! experimental - database drops and TTL deadlines are not persisted, so a
//! recovery can resurrect a dropped database. Multi-document transactions
//! provide snapshot isolation with write-conflict detection (not serializable)
//! and live entirely in memory like every other write.

pub mod active_ops;
pub mod always_false;
pub mod catalog;
pub mod collation;
pub mod collection;
pub mod compiled_expr;
pub mod database;
pub mod dateparse;
pub mod deadline;
pub mod dec128;
pub mod decode;
mod diacritic_map;
pub mod document;
pub mod dupkeys;
pub mod engine;
pub mod explain_filter;
pub mod expression;
pub mod geo;
pub mod gridfs;
pub mod hashed;
pub mod id_range;
pub mod idkey;
pub mod journal;
pub mod js;
pub mod json_schema;
pub mod mongo_sum;
pub mod percentile;
pub mod query_stats;
pub mod raw;
pub mod raw_num;
mod session;
pub mod snapshot;
mod stop_words_data;
pub mod text;
pub mod timeseries;
mod transaction;
pub mod views;
pub mod watch;
pub mod zone_abbreviations;

pub use collection::{CollectionState, FindPlan};
pub use database::DatabaseState;
pub use engine::{Engine, EngineError};
pub use expression::eval_expression;
pub use gridfs::{bucket_collections, join_chunks, split_file, CHUNK_SIZE};
pub use journal::{CollectionLog, JournalOp, Log};
pub use snapshot::{CollectionSnapshot, DatabaseSnapshot};
pub use transaction::{Transaction, DEFAULT_TRANSACTION_LIFETIME};
pub use watch::{ChangeEvent, WatchRegistry};
