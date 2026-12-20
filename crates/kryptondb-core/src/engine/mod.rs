//! Global multi-database manager with O(1) fork and per-DB sharded locks.

mod catalog;
pub(crate) mod geowrite;
pub mod idguard;
mod inserts;
mod lifecycle;
mod persistence;
mod reads;
mod updates;

use std::collections::HashMap as StdHashMap;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use bson::{doc, Bson, Document};
use im::HashMap;
use parking_lot::RwLock;
use thiserror::Error;

use crate::collation::MongodCollator;
use crate::collection::{CollectionState, FindPlan, IndexInfo};
use crate::database::DatabaseState;
use crate::document::{
    ensure_id, get_path_values, get_update_path, matches, validate_filter, validate_projection,
    validate_sort, validate_update, UpdateValidationError,
};
use crate::idkey::IdKey;
use crate::snapshot::DatabaseSnapshot;
use crate::transaction::{ReadSet, TxnRecord};

/// MongoDB's per-document BSON cap. Enforced so the `maxBsonObjectSize`
/// advertised in the handshake is true.
pub const MAX_DOCUMENT_BYTES: usize = 16_777_216;

/// Reject documents larger than the advertised per-document cap. The error
/// shape depends on the context (mongod 9.0.9, probed): a plain insert
/// reports the measured size in a per-document writeError, an update names
/// the resulting document, an upsert names the synthesized document.
fn ensure_doc_size_as(
    doc: &Document,
    err: impl FnOnce(u64) -> EngineError,
) -> Result<(), EngineError> {
    let size = crate::collection::doc_bytes(doc);
    if size > MAX_DOCUMENT_BYTES as u64 {
        return Err(err(size));
    }
    Ok(())
}

#[derive(Debug, Error, PartialEq, Clone)]
pub enum EngineError {
    #[error("database not found: {0}")]
    DatabaseNotFound(String),
    #[error("collection not found: {0}.{1}")]
    CollectionNotFound(String, String),
    #[error("database already exists: {0}")]
    DatabaseExists(String),
    #[error("collection already exists: {0}")]
    NamespaceExists(String),
    /// The named index does not exist (mongod code 27).
    #[error("index not found with name [{0}]")]
    IndexNotFound(String),
    /// The index cannot be dropped (mongod code 72).
    #[error("{0}")]
    IndexNotDroppable(String),
    /// A unique-index violation: the collection, the index and the
    /// offending key, in mongod's E11000 shape.
    #[error("duplicate key error: {collection} {index}")]
    DuplicateKeyIndex {
        collection: String,
        index: String,
        key: String,
        /// The index's key pattern ({a: 1, b: -1}) and the offending key's
        /// values ({a: 5, b: 7}), mongod's writeError carries both (probed
        /// 9.0.9) and its writeErrors never carry a codeName. Boxed to keep
        /// the error variant small.
        key_pattern: Box<Document>,
        key_value: Box<Document>,
    },
    #[error("invalid name: {0}")]
    InvalidName(String),
    #[error("BSONObj exceeded maximum nested object depth: {0}")]
    BsonDepth(usize),
    /// An insert document nested past mongod's parse limit: the whole
    /// command fails (ok:0, code 15) naming the offending element path.
    /// `index` is the document's position in `documents`, `path` the dotted
    /// chain of field names inside it (mongod 9.0.9, probed).
    #[error("BSONObj exceeds maximum nested object depth in element with field name 'documents.{index}.{path}'")]
    BsonDepthInsert { index: usize, path: String },
    /// A write whose document nests past mongod's user-storage limit (180)
    /// but within the parse limit: fails per document in writeErrors with
    /// code 15 (probed 9.0.9).
    #[error("cannot insert document because it exceeds 180 levels of nesting")]
    BsonDepthUserStorage,
    /// A document over mongod's per-document BSON cap (16,777,216) on a
    /// plain insert: fails per document in writeErrors, code 10334, no
    /// codeName, other documents still written (probed 9.0.9).
    #[error("object to insert too large. size in bytes: {size}, max size: 16777216")]
    DocTooLargeInsert { size: u64 },
    /// An upsert whose synthesized document is over the cap (probed 9.0.9).
    #[error("Plan executor error during update :: caused by :: Document to upsert is larger than 16777216")]
    DocTooLargeUpsert,
    /// An update whose resulting document is over the cap (probed 9.0.9).
    #[error("Plan executor error during update :: caused by :: Resulting document after update is larger than 16777216")]
    DocTooLargeUpdate,
    /// A write batch over mongod's maxWriteBatchSize (100000): the whole
    /// command fails before any write (probed 9.0.9).
    #[error("Write batch sizes must be between 1 and 100000. Got {got} operations.")]
    BatchTooLarge { got: usize },
    /// mongod's validation failure (probed 9.0.9). The writeError carries
    /// `errInfo`, the failing document's `_id` and a report naming every
    /// keyword that failed, and the paths that rewrite in place prefix
    /// the message with the plan executor's name ("update",
    /// "findAndModify"); an insert's message is bare.
    #[error("Document failed validation")]
    DocumentValidation {
        /// `errInfo`: `{failingDocumentId, details}`. `None` only when the
        /// record could not be read to report on.
        err_info: Option<bson::Document>,
        /// The plan-executor prefix of the message, when mongod uses one.
        plan_executor: Option<&'static str>,
    },
    /// A write the update's PARSER refuses: mongod's own code (9
    /// `FailedToParse`, 2 `BadValue`, 14 `TypeMismatch`) and its message.
    /// The message is BARE: the parse happens before the plan executor
    /// runs, so mongod does not name an executor in front of it.
    #[error("{message}")]
    UpdateRejected { code: i32, message: String },
    /// A write that the UPDATE MODIFIERS refuse: mongod's own code
    /// (2 `BadValue`, 14 `TypeMismatch`) and its message. The message is
    /// BARE: the command that ran the write names the plan executor in
    /// front of it ("Plan executor error during update :: caused by ::
    /// ...", "... during findAndModify :: ..."), so the prefix cannot
    /// live in the engine.
    #[error("{message}")]
    UpdateRefused { code: i32, message: String },
    /// A write that mongod refuses because it touches the primary key:
    /// its code (66 `ImmutableField`, 53 `InvalidIdField`, 28
    /// `PathNotViable`) and its message. The message is BARE: the plan
    /// executor that ran the write names itself in front of it.
    #[error("{message}")]
    IdRefused { code: i32, message: String },
    #[error("out of memory: {0}")]
    OutOfMemory(String),
    /// A record in the durable log that is not a document: the log is
    /// corrupt, and the recovery cannot restore it.
    #[error("the durable log holds a record that cannot be restored: {0}")]
    LogRecordInvalid(String),
    /// The durable log could not be written or flushed.
    #[error("the durable log could not be written: {0}")]
    LogIo(String),
    #[error("invalid query: {0}")]
    InvalidQuery(String),
    /// A command named a `txnNumber` the session's record does not hold: the
    /// number was never used, or it is above the record. 251 with the
    /// `TransientTransactionError` label, so a driver retries the whole
    /// transaction (probed 9.0.9).
    #[error("no transaction at {number} on this session")]
    TransactionNotFound { number: i64 },
    /// A statement failed inside this transaction, or the client aborted it:
    /// the transaction is over, and every later command that names it answers
    /// 251 with the `TransientTransactionError` label so a driver retries the
    /// whole transaction (probed 9.0.9).
    #[error("transaction {number} has been aborted")]
    TransactionAborted { number: i64 },
    /// The number is below the session's record: a newer transaction or
    /// retryable write already took that session past it. 225, no label.
    #[error("transaction {number} is older than this session's record")]
    TransactionTooOld { number: i64 },
    /// The number's transaction committed: statements and aborts are refused
    /// with 256, while a repeated commit stays idempotent (probed 9.0.9).
    #[error("transaction {number} has already committed")]
    TransactionCommitted { number: i64 },
    /// The number is the session's record but a transaction is already open
    /// there: starting a second one is 117, not a sharded register.
    #[error("a transaction is already active at txnNumber {number}")]
    TransactionInProgress { number: i64 },
    /// A retryable write at a number that was a transaction: mongod's session
    /// history cannot answer whether the write ran, and retrying it would
    /// duplicate a write the transaction owns. 217, no label.
    #[error("this txnNumber belongs to a transaction, not a retryable write")]
    IncompleteTransactionHistory,
    #[error("write conflict")]
    WriteConflict,
    #[error("operation not supported in transaction: {0}")]
    UnsupportedInTransaction(String),
    /// A `createIndexes` inside a transaction that would really build an
    /// index: only a collection the transaction itself created, still empty,
    /// may take one (probed 9.0.9). The message is ours; the code is
    /// mongod's 263.
    #[error("{0}")]
    IndexBuildInTransaction(String),
    /// A `create`/`collMod` that mongod refuses because of the VALIDATION
    /// options it carries: mongod's own code (2 `BadValue`) and its own
    /// words (probed 9.0.9).
    #[error("{message}")]
    ValidationOptions { code: i32, message: String },
    /// A query that cannot be served, with mongod's error code and message:
    /// a missing text index, a missing geospatial index, a malformed `$text`
    /// or `$near` clause.
    #[error("{message}")]
    QueryPlan { code: i32, message: String },
    /// A `$near`/`$geoNear` query no index can serve: mongod's code 291, and
    /// the pieces its plan enumerator names. The reply layer composes the
    /// sentence, because only it knows the command's namespace, sort and
    /// projection.
    #[error("unable to find index for $geoNear query")]
    GeoNearPlan(crate::collection::GeoNearRefusal),
    /// A document refused by a geospatial index at write time: mongod 9.0's
    /// `510` (`GeoKeyExtractionFailed`), `511` for a time-series
    /// collection, and the `2d` index's own codes (`16804`, `13068`,
    /// `13026`, `13027`). The message is mongod's, and the `errInfo`
    /// carries the failing path, the underlying code and reason, and the
    /// failing element (probed 9.0.9).
    #[error("geo write refused: {message}")]
    GeoWrite {
        code: i32,
        message: String,
        err_info: Option<bson::Document>,
    },
}

impl From<crate::collection::PlanError> for EngineError {
    fn from(error: crate::collection::PlanError) -> Self {
        match error.geo_near {
            Some(refusal) => EngineError::GeoNearPlan(refusal),
            None => EngineError::QueryPlan {
                code: error.code,
                message: error.message,
            },
        }
    }
}

/// mongod's refusal of a write, from the update modifiers: its own
/// code and the message WITHOUT the plan-executor prefix.
#[derive(Clone, Debug)]
pub struct UpdateRefusal {
    /// mongod's code: 2 (`BadValue`) or 14 (`TypeMismatch`).
    pub code: i32,
    /// mongod's own text, bare.
    pub message: String,
}

/// What an update modifier can refuse with: a refusal that carries
/// mongod's own code, or a message whose code the wire layer derives
/// from its text.
#[derive(Clone, Debug)]
pub enum UpdateError {
    /// mongod's own code and text, raised while the write runs: the
    /// command prefixes it with the plan executor's name.
    Refused(UpdateRefusal),
    /// mongod's own code and text, raised while the update is PARSED:
    /// no executor names itself in front of it.
    Rejected(UpdateRefusal),
    /// A message the wire layer maps by its text.
    Message(String),
}

impl From<UpdateRefusal> for UpdateError {
    fn from(refusal: UpdateRefusal) -> Self {
        UpdateError::Refused(refusal)
    }
}

impl From<String> for UpdateError {
    fn from(message: String) -> Self {
        UpdateError::Message(message)
    }
}

impl From<&str> for UpdateError {
    fn from(message: &str) -> Self {
        UpdateError::Message(message.to_string())
    }
}

impl From<UpdateError> for EngineError {
    fn from(error: UpdateError) -> Self {
        match error {
            UpdateError::Refused(refusal) => EngineError::UpdateRefused {
                code: refusal.code,
                message: refusal.message,
            },
            UpdateError::Rejected(refusal) => EngineError::UpdateRejected {
                code: refusal.code,
                message: refusal.message,
            },
            UpdateError::Message(message) => EngineError::InvalidQuery(message),
        }
    }
}

impl From<UpdateValidationError> for EngineError {
    fn from(error: UpdateValidationError) -> Self {
        match error {
            UpdateValidationError::Invalid(message) => EngineError::InvalidQuery(message),
            UpdateValidationError::Code { code, message } => {
                EngineError::UpdateRejected { code, message }
            }
        }
    }
}

/// The result of a bulk write: how many documents were written, and the
/// per-document failures with their index in the batch, mongod's
/// `writeErrors`.
#[derive(Debug, Default)]
pub struct InsertOutcome {
    pub inserted: usize,
    /// `(index in the batch, error)` pairs, in batch order.
    pub errors: Vec<(usize, EngineError)>,
}

/// The collections a transaction found when it opened, keyed by namespace:
/// the transaction's private engine keeps it to tell a namespace it created
/// from one that was already there.
pub(crate) type TransactionBase = Arc<StdHashMap<(String, String), Arc<CollectionState>>>;

/// A transaction's private engine plus the snapshot pins that commit uses to
/// detect concurrent writes and database drops.
pub(crate) type TransactionSnapshot = (
    Engine,
    Arc<parking_lot::Mutex<ReadSet>>,
    Arc<parking_lot::Mutex<crate::transaction::WriteSet>>,
    TransactionBase,
    StdHashMap<String, usize>,
);

/// The `fsync` lock: mongod's global "locked against writes" gate. `fsync`
/// with `lock: true` increments it; `fsyncUnlock` decrements it; every write
/// command waits while it is non-zero. Reads never block, exactly like
/// mongod's lock (probed 9.0.9: a read returns while an insert waits).
pub struct FsyncState {
    fast_count: std::sync::atomic::AtomicUsize,
    lock_count: parking_lot::Mutex<usize>,
    released: parking_lot::Condvar,
}

impl FsyncState {
    fn new() -> Self {
        Self {
            fast_count: std::sync::atomic::AtomicUsize::new(0),
            lock_count: parking_lot::Mutex::new(0),
            released: parking_lot::Condvar::new(),
        }
    }

    fn lock(&self) -> usize {
        let mut count = self.lock_count.lock();
        *count += 1;
        self.fast_count.store(*count, Ordering::Release);
        *count
    }

    fn unlock(&self) -> Option<usize> {
        let mut count = self.lock_count.lock();
        if *count == 0 {
            return None;
        }
        *count -= 1;
        self.fast_count.store(*count, Ordering::Release);
        if *count == 0 {
            self.released.notify_all();
        }
        Some(*count)
    }

    fn count(&self) -> usize {
        self.fast_count.load(Ordering::Acquire)
    }

    fn wait_until_unlocked(&self) {
        if self.fast_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut count = self.lock_count.lock();
        while *count > 0 {
            self.released.wait(&mut count);
        }
    }
}

/// What the durable storage does when the engine needs it to.
///
/// The engine does not know how a checkpoint is written down, only that
/// one has to be, and that a forked database's base has to be recorded
/// with it.
/// Handle returned by [`Storage::prepare_checkpoint`] after writing and
/// verifying a checkpoint file off-lock.
#[derive(Clone, Copy, Debug)]
pub struct PreparedCheckpoint {
    pub generation: u64,
    pub bytes: u64,
}

pub trait Storage: Send + Sync {
    /// Write a checkpoint of a database, and return its generation.
    ///
    /// It is called with the database's write lock held, so the snapshot
    /// and the writes that follow it cannot disagree.
    fn checkpoint(&self, db: &str, snapshot: &DatabaseSnapshot) -> std::io::Result<u64>;

    /// Fast pre-check before building a snapshot: returns `false` when the
    /// database's last verified checkpoint still covers its durable log on
    /// disk.
    fn changed_since_checkpoint(&self, _db: &str) -> bool {
        true
    }

    /// Phase 1 of an off-lock CoW checkpoint: write and verify the checkpoint
    /// file outside any database lock. Returns `Ok(None)` when the existing
    /// checkpoint already matches the snapshot. Defaults to `Unsupported` so
    /// minimal implementations fall back to [`Storage::checkpoint`].
    fn prepare_checkpoint(
        &self,
        _db: &str,
        _snapshot: &DatabaseSnapshot,
    ) -> std::io::Result<Option<PreparedCheckpoint>> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "off-lock checkpoint prepare not implemented",
        ))
    }

    /// Phase 2 of an off-lock CoW checkpoint, called under a brief database
    /// lock: clears the durable log only when `clear_log` is true (no
    /// concurrent writes landed after the snapshot was taken), records the
    /// stamp, and prunes unpinned older checkpoint generations.
    fn finalize_checkpoint(
        &self,
        _db: &str,
        _prepared: PreparedCheckpoint,
        _snapshot: &DatabaseSnapshot,
        _clear_log: bool,
    ) -> std::io::Result<()> {
        Ok(())
    }

    /// A database's base: its latest checkpoint's generation, and how far
    /// its log has got. Both at the same instant.
    fn base_of(&self, _db: &str) -> (u64, u64) {
        (0, 0)
    }

    /// Record that a forked database's base is a parent's checkpoint plus
    /// the log that came after it.
    ///
    /// A fork's base is the parent's durable state at the moment of the
    /// fork: the fork's own log holds only what the fork wrote
    /// afterwards.
    fn fork_base(
        &self,
        target: &str,
        source: &str,
        generation: u64,
        offset: u64,
    ) -> std::io::Result<()>;

    /// Whether a fork's base points at this database's log.
    ///
    /// The log of a database a fork was taken from cannot be emptied: the
    /// fork's base needs the records between the checkpoint and the
    /// fork.
    fn has_forks(&self, _db: &str) -> bool {
        false
    }
}

/// The wall clock, in milliseconds since the Unix epoch: the unit every
/// absolute deadline on the disk is written in.
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// A duration in the unit the TTL deadlines are stored in: nanos, clamped
/// to what an `AtomicU64` holds.
fn ttl_nanos(duration: std::time::Duration) -> u64 {
    duration.as_nanos().min(u64::MAX as u128) as u64
}

/// Per-database fork base: `db_name -> coll_name -> (doc_bytes, index_and_text_bytes)`.
type ForkBaseMap = StdHashMap<String, StdHashMap<String, (usize, usize)>>;

pub struct Engine {
    pub(crate) databases: RwLock<HashMap<String, Arc<RwLock<DatabaseState>>>>,
    /// Each database's TTL deadline, in NANOS since `ttl_base`.
    ///
    /// The deadline is an ATOMIC, one per database, so activity extends it
    /// with a single atomic max and takes NO write lock. It used to be an
    /// `Instant` in this map, and extending it wrote the map under the
    /// map's WRITE lock — so every command against a TTL database took a
    /// process-wide write lock, and commands on unrelated databases
    /// serialised behind it.
    ///
    /// Measured on this host after the change (`ttlcost` probe): `get_handle`
    /// costs 127.5 ns on a database with no TTL and 280.4 ns on one with a
    /// TTL, and neither takes a write lock.
    ttl: RwLock<HashMap<String, Arc<AtomicU64>>>,
    pub(crate) has_ttl: std::sync::atomic::AtomicBool,
    /// The engine's monotonic clock's zero point for the deadlines above.
    ttl_base: Instant,
    // The TTL duration each database was given, so activity can re-extend
    // its deadline (a live branch stays alive).
    ttl_durations: RwLock<HashMap<String, std::time::Duration>>,
    // The deadline last written to the durable log, per database, so an
    // activity-driven extension reaches the disk once a second rather than
    // once a command.
    ttl_persisted: RwLock<HashMap<String, u64>>,
    // Pinned databases are never TTL-dropped.
    pins: RwLock<HashSet<String>>,
    // Sealed databases: templates. A sealed database's CONTENTS cannot be
    // changed, so one agent cannot corrupt the base every future branch
    // inherits. Reads and forks stay allowed — forking is how a branch gets
    // the base.
    //
    // This is a KryptonDB product choice, not MongoDB parity: mongod has no
    // sealed database, and its `forkDatabase` leaves the source writable.
    // Sealing is therefore opt-in (the operator names the templates), and a
    // sealed database refuses writes with a MongoDB-shaped error.
    sealed: RwLock<HashSet<String>>,
    pub(crate) has_sealed: std::sync::atomic::AtomicBool,
    // The databases each logical session touched, so a session's end can
    // release the branches it used.
    session_dbs: RwLock<HashMap<String, HashSet<String>>>,
    // The sessions holding each database, the other side of the same
    // relation: a branch still held by a LIVE session must not be
    // discarded when another session ends.
    db_sessions: RwLock<HashMap<String, HashSet<String>>>,
    // Branches whose client went away, with the deadline after which they
    // are discarded. Activity cancels the deadline; the janitor collects
    // the ones that pass it.
    grace_deadlines: RwLock<HashMap<String, std::time::Instant>>,
    pub(crate) has_grace: std::sync::atomic::AtomicBool,
    /// A branch's own grace, when its project configured one.
    grace_overrides: RwLock<HashMap<String, std::time::Duration>>,
    // Per-database memory ceilings (bytes), overriding the engine default.
    // Minted branches carry their session's allowance here.
    db_limits: RwLock<HashMap<String, usize>>,
    pub(crate) has_db_limits: std::sync::atomic::AtomicBool,
    // The fork source's per-collection logical sizes at the moment each branch
    // was forked: database -> collection -> bytes.
    //
    // A fork shares its parent's collections by `Arc`, so a branch's logical
    // size starts at the template's full size while costing almost no memory.
    // Memory ceilings are enforced against what a database ADDED beyond that
    // inherited base; without this a branch minted from a template larger than
    // `--mem-limit-db` would fail every write immediately, and the 100 MB
    // per-collection guard would reject writes to any inherited collection of
    // that size.
    //
    // Absent entry means "no fork base": a database created from scratch has a
    // base of 0, so its own bytes equal its logical bytes.
    fork_base_bytes: RwLock<ForkBaseMap>,
    // Memory limits: per-database and runtime caps. 0 = unlimited.
    //
    // The per-database cap bounds what a database added beyond its fork base.
    // The runtime cap is a REAL-memory ceiling (process RSS), because at agent
    // scale no sum of logical sizes describes what the process actually holds.
    mem_limit_db: usize,
    mem_limit_runtime: usize,
    // Hard RSS backstop: real process RSS ceiling in bytes.
    // We read VmRSS from /proc/self/status on Linux; elsewhere falls back to 0
    // (disabled) so non-Linux builds are a no-op rather than a wrong guard.
    rss_limit: usize,
    pub(crate) watch: Arc<crate::watch::WatchRegistry>,
    /// The query analyzer behind MongoDB 9.0's $queryStats: the query
    /// shapes this engine served and the counters it kept for them.
    pub(crate) query_stats: Arc<crate::query_stats::QueryStats>,
    /// The commands that are running right now, for `$currentOp`.
    pub(crate) active_ops: Arc<crate::active_ops::OpRegistry>,
    /// The process-wide `fsync` write lock, shared by every engine handle.
    pub(crate) fsync: Arc<FsyncState>,
    // Snapshot sessions: session_id -> pinned {db: DatabaseState} snapshot.
    pub(crate) sessions: RwLock<HashMap<String, HashMap<String, Arc<DatabaseState>>>>,
    // Open and recently-committed write transactions, keyed by session id.
    pub(crate) txns: RwLock<HashMap<String, TxnRecord>>,
    // Documents read inside a transaction. `Some` only on a transaction's
    // private engine; ordinary engines never record reads.
    pub(crate) read_log: Option<Arc<parking_lot::Mutex<ReadSet>>>,
    // Documents written inside a transaction. `Some` only on a transaction's
    // private engine; ordinary engines never record writes.
    pub(crate) write_log: Option<Arc<parking_lot::Mutex<crate::transaction::WriteSet>>>,
    // `setParameter: trafficRecordingDirectory` and an active
    // `startTrafficRecording` session (mongod's 8.x diagnostics).
    traffic_dir: std::sync::Mutex<String>,
    traffic_recording: std::sync::Mutex<Option<String>>,
    /// `setParameter: logLevel`; 0 is the process default. Per engine so a
    /// test that builds several routers never sees another one's level.
    log_level: std::sync::atomic::AtomicI32,
    /// Mongod frees replaced storage off the write path; this is kryptondb's
    /// reaper for replaced collection-state forests (see database::RetireQueue).
    pub(crate) retire: Arc<crate::database::RetireQueue<crate::collection::CollectionState>>,
    /// Whole-database teardown (dropDatabase) frees off the command path.
    pub(crate) db_retire: Arc<
        crate::database::RetireQueue<
            std::sync::Arc<parking_lot::RwLock<crate::database::DatabaseState>>,
        >,
    >,
    /// The durable log, when the engine runs with one.
    ///
    /// `None` in the disposable mode, and, deliberately, in a transaction's
    /// private engine: a transaction that aborts must leave nothing behind,
    /// so its writes may not reach the log until it commits. The commit
    /// path attaches the log to the merged collection itself.
    pub(crate) log: Option<Arc<dyn crate::journal::Log>>,
    /// Where a database's checkpoint is written, when the engine has one.
    pub(crate) storage: Option<Arc<dyn Storage>>,
    /// Last cleanly-checkpointed `DatabaseState::generation` per database,
    /// paired with `Storage::changed_since_checkpoint` to skip unchanged
    /// databases without taking a write lock or building a snapshot.
    pub(crate) checkpoint_gens: RwLock<StdHashMap<String, u64>>,
    /// The collections that existed when this transaction opened. `Some` only
    /// on a transaction's private engine; it answers the two questions a DDL
    /// rule needs inside a transaction: whether a namespace is pre-existing,
    /// and therefore whether a collection it holds was created by the
    /// transaction itself.
    pub(crate) txn_base: Option<TransactionBase>,
}

impl Engine {
    /// Register a connection; the guard takes it out again when it drops.
    pub fn connect(&self, connection_id: u64, client: String) -> crate::active_ops::ConnGuard {
        self.active_ops.connect(connection_id, client)
    }

    /// The connections the server has right now.
    pub fn connections(&self) -> Vec<crate::active_ops::Connection> {
        self.active_ops.current()
    }

    /// Note the command a connection is running.
    pub fn note_op(&self, connection_id: u64, op: crate::active_ops::RunningOp) {
        self.active_ops.begin_op(connection_id, op);
    }

    /// Note that a connection is idle again.
    pub fn note_idle(&self, connection_id: u64) {
        self.active_ops.end_op(connection_id);
    }
}

impl Engine {
    /// Whether the query analyzer keeps this execution. The analyzer
    /// SAMPLES: one query in a hundred (mongod 9.0's default), so a
    /// caller that is not sampled pays nothing but the test.
    pub fn query_stats_sampled(&self) -> bool {
        self.query_stats.should_sample()
    }

    /// Record one execution of a query shape in the analyzer.
    pub fn record_query_stats(&self, shape: bson::Document, sample: crate::query_stats::Sample) {
        self.query_stats.record(shape, sample);
    }

    /// The analyzer's documents: the answer the queryStats stage gives.
    pub fn query_stats_documents(&self) -> Vec<bson::Document> {
        self.query_stats.documents()
    }

    pub fn new() -> Self {
        Self::with_limits(0, 0)
    }

    pub fn with_limits(mem_limit_per_db: usize, mem_limit_runtime: usize) -> Self {
        Self::with_all_limits(mem_limit_per_db, mem_limit_runtime, 0)
    }

    pub fn with_all_limits(
        mem_limit_per_db: usize,
        mem_limit_runtime: usize,
        rss_limit: usize,
    ) -> Self {
        Self {
            databases: RwLock::new(HashMap::new()),
            ttl: RwLock::new(HashMap::new()),
            has_ttl: std::sync::atomic::AtomicBool::new(false),
            ttl_base: Instant::now(),
            ttl_durations: RwLock::new(HashMap::new()),
            ttl_persisted: RwLock::new(HashMap::new()),
            pins: RwLock::new(HashSet::new()),
            sealed: RwLock::new(HashSet::new()),
            has_sealed: std::sync::atomic::AtomicBool::new(false),
            session_dbs: RwLock::new(HashMap::new()),
            db_sessions: RwLock::new(HashMap::new()),
            grace_deadlines: RwLock::new(HashMap::new()),
            has_grace: std::sync::atomic::AtomicBool::new(false),
            grace_overrides: RwLock::new(HashMap::new()),
            db_limits: RwLock::new(HashMap::new()),
            has_db_limits: std::sync::atomic::AtomicBool::new(false),
            fork_base_bytes: RwLock::new(StdHashMap::new()),
            mem_limit_db: mem_limit_per_db,
            mem_limit_runtime,
            rss_limit,
            watch: Arc::new(crate::watch::WatchRegistry::default()),
            query_stats: Arc::new(crate::query_stats::QueryStats::default()),
            active_ops: Arc::new(crate::active_ops::OpRegistry::default()),
            retire: Arc::new(crate::database::RetireQueue::new()),
            db_retire: Arc::new(crate::database::RetireQueue::new()),
            fsync: Arc::new(FsyncState::new()),
            sessions: RwLock::new(HashMap::new()),
            txns: RwLock::new(HashMap::new()),
            read_log: None,
            write_log: None,
            traffic_dir: std::sync::Mutex::new(String::new()),
            traffic_recording: std::sync::Mutex::new(None),
            log_level: std::sync::atomic::AtomicI32::new(0),
            log: None,
            storage: None,
            checkpoint_gens: RwLock::new(StdHashMap::new()),
            txn_base: None,
        }
    }

    /// Attach a durable log to this engine.
    ///
    /// The engine is disposable by default: nothing it writes survives the
    /// process. With a log attached, every document write is recorded, and a
    /// replay of the log restores the store.
    pub fn with_log(log: Arc<dyn crate::journal::Log>) -> Self {
        let mut engine = Self::new();
        engine.log = Some(log);
        engine
    }

    /// Attach (or detach) the durable log. Returns the previous log.
    pub fn set_log(
        &mut self,
        log: Option<Arc<dyn crate::journal::Log>>,
    ) -> Option<Arc<dyn crate::journal::Log>> {
        std::mem::replace(&mut self.log, log)
    }

    /// Make every acknowledged write durable.
    ///
    /// The log's own timer is mongod's 100 ms journal window: a write is
    /// acknowledged before it reaches the disk, and a crash inside that
    /// window may lose it. That is mongod's contract, and kryptondb keeps it.
    ///
    /// A CLEAN shutdown is a different promise: mongod's shutdown
    /// checkpoints its journal, so everything the client was told about
    /// survives. kryptondb's flush has to happen on the shutdown path, because
    /// the log's timer can be up to 100 ms away from the last write when
    /// the process goes, and the process does not wait for the timer.
    pub fn flush_log(&self) -> std::io::Result<()> {
        match &self.log {
            Some(log) => log.sync(),
            None => Ok(()),
        }
    }

    /// Attach this collection's log handle, when the engine has a log.
    ///
    /// The handle is attached at each write site rather than when the
    /// collection is created, because a transaction runs against a private
    /// engine that has NO log: its writes must not be recorded until the
    /// transaction commits. The commit path attaches the log itself (see
    /// `transaction::apply_transaction`).
    pub(crate) fn attach_log(&self, state: &mut CollectionState, db_name: &str, coll_name: &str) {
        state.log = self
            .log
            .as_ref()
            .map(|log| log.collection(db_name, coll_name));
    }

    /// Record a collection's catalog in the durable log.
    ///
    /// The catalog is durable in its own right: the log records
    /// DOCUMENTS, and a collection's indexes and options are not
    /// documents. Without this, an index created a moment before a
    /// restart would be gone after it, and a restart that keeps the
    /// documents but loses the indexes is a database that answers
    /// wrongly.
    ///
    /// A catalog the log cannot write FAILS the command that changed it: a
    /// client told an index exists, whose index a restart would drop, has
    /// been told something untrue, and the command that told it can still
    /// say no.
    pub(crate) fn record_catalog(
        &self,
        db_name: &str,
        coll_name: &str,
        state: &CollectionState,
    ) -> Result<(), EngineError> {
        let Some(log) = &self.log else {
            return Ok(());
        };
        let meta = crate::catalog::collection_meta(state);
        log.catalog(db_name, coll_name, &meta)
            .map_err(|e| EngineError::LogIo(e.to_string()))
    }

    /// Record a database's lifecycle state in the durable log: its pin, its
    /// seal, the memory ceiling it was granted, the grace it is counting
    /// down.
    ///
    /// These are not documents and not the TTL. A restart that forgot them
    /// would break a promise silently: the janitor would drop a database the
    /// operator pinned, a template would become writable, a branch would lose
    /// the ceiling its session was granted, and a released branch would live
    /// out its whole TTL instead of its grace.
    /// Record the state a database is ABOUT to have, then let the caller
    /// apply it: the other way round, a change the log refused would already
    /// be in memory while the disk said otherwise, and a restart would undo
    /// a command the client was told had succeeded.
    fn record_state_after(
        &self,
        db_name: &str,
        change: impl FnOnce(&mut Document),
    ) -> Result<(), EngineError> {
        let Some(log) = &self.log else {
            return Ok(());
        };
        let mut state = self.database_state_doc(db_name);
        change(&mut state);
        log.database_state(db_name, &state)
            .map_err(|e| EngineError::LogIo(e.to_string()))
    }

    /// The state document the log keeps for one database. An absent field
    /// means "not set", so a cleared pin or an unsealed database is written
    /// as a clear rather than left behind.
    fn database_state_doc(&self, db_name: &str) -> Document {
        let mut state = Document::new();
        if self.pins.read().contains(db_name) {
            state.insert("pinned", true);
        }
        if self.sealed.read().contains(db_name) {
            state.insert("sealed", true);
        }
        if let Some(limit) = self.db_limits.read().get(db_name).copied() {
            if limit > 0 {
                state.insert("mem_limit", limit as i64);
            }
        }
        if let Some(grace) = self.grace_overrides.read().get(db_name).copied() {
            state.insert("grace_ms", grace.as_millis() as i64);
        }
        if let Some(deadline) = self.grace_deadlines.read().get(db_name).copied() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            state.insert("grace_deadline_ms", now_ms + remaining.as_millis() as i64);
        }
        state
    }

    /// Take the `fsync` write lock, returning the new lock count.
    pub fn fsync_lock(&self) -> usize {
        self.fsync.lock()
    }

    /// Release one `fsync` write lock; `None` when it was not held.
    pub fn fsync_unlock(&self) -> Option<usize> {
        self.fsync.unlock()
    }

    /// How many `fsync` write locks are held (0 = writes allowed).
    pub fn fsync_lock_count(&self) -> usize {
        self.fsync.count()
    }

    /// Block until every `fsync` lock is released.
    pub fn wait_for_fsync_unlock(&self) {
        self.fsync.wait_until_unlocked();
    }

    /// The directory `startTrafficRecording` writes into (mongod's
    /// `trafficRecordingDirectory` server parameter).
    pub fn traffic_recording_directory(&self) -> String {
        self.traffic_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Set the traffic recording directory; returns the previous value.
    pub fn set_traffic_recording_directory(&self, dir: &str) -> String {
        let mut guard = self.traffic_dir.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *guard, dir.to_string())
    }

    /// The current `setParameter: logLevel` value.
    pub fn log_level(&self) -> i32 {
        self.log_level.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Store a new log level and return the previous one (`was` in the reply).
    pub fn set_log_level(&self, level: i32) -> i32 {
        self.log_level
            .swap(level, std::sync::atomic::Ordering::Relaxed)
    }

    /// The active recording's id, when one is running.
    pub fn traffic_recording(&self) -> Option<String> {
        self.traffic_recording
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Begin a recording. `false` when one is already active.
    pub fn start_traffic_recording(&self, id: &str) -> bool {
        let mut guard = self
            .traffic_recording
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return false;
        }
        *guard = Some(id.to_string());
        true
    }

    /// Stop the active recording; `false` when none was running.
    pub fn stop_traffic_recording(&self) -> bool {
        self.traffic_recording
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .is_some()
    }

    /// Build the private engine a transaction runs against. Each database is
    /// cloned structurally (O(1) per collection pointer), so the transaction
    /// sees one point-in-time snapshot and never blocks writers.
    pub(crate) fn transaction_snapshot(&self) -> TransactionSnapshot {
        // Serialize the pin against writers (which need the global read lock
        // to resolve a database handle), so every database is captured at the
        // same instant, the same cross-DB atomicity snapshot sessions use.
        let g = self.databases.write();
        let mut databases = HashMap::new();
        let mut base = StdHashMap::new();
        let mut base_databases = StdHashMap::new();
        let writes = Arc::new(parking_lot::Mutex::new(
            crate::transaction::WriteSet::default(),
        ));
        for (name, handle) in g.iter() {
            base_databases.insert(name.clone(), Arc::as_ptr(handle) as usize);
            let db = handle.read();
            for (coll, arc) in db.collections.iter() {
                base.insert((name.clone(), coll.clone()), arc.clone());
            }
            let mut cloned = db.clone();
            cloned.txn_writes = Some((name.clone(), writes.clone()));
            databases.insert(name.clone(), Arc::new(RwLock::new(cloned)));
        }
        let reads = Arc::new(parking_lot::Mutex::new(ReadSet::default()));
        let base = Arc::new(base);
        (
            self.snapshot_engine(
                databases,
                Some(reads.clone()),
                Some(writes.clone()),
                Some(base.clone()),
            ),
            reads,
            writes,
            base,
            base_databases,
        )
    }

    fn snapshot_engine(
        &self,
        databases: HashMap<String, Arc<RwLock<DatabaseState>>>,
        read_log: Option<Arc<parking_lot::Mutex<ReadSet>>>,
        write_log: Option<Arc<parking_lot::Mutex<crate::transaction::WriteSet>>>,
        txn_base: Option<TransactionBase>,
    ) -> Engine {
        Engine {
            databases: RwLock::new(databases),
            ttl: RwLock::new(HashMap::new()),
            has_ttl: std::sync::atomic::AtomicBool::new(false),
            ttl_base: Instant::now(),
            ttl_durations: RwLock::new(HashMap::new()),
            ttl_persisted: RwLock::new(HashMap::new()),
            pins: RwLock::new(HashSet::new()),
            // The sealed set is INHERITED: a write inside a transaction
            // must meet the same write gate as a write outside one, or a
            // transaction could mutate a sealed template and merge the
            // result into the live engine.
            sealed: RwLock::new(self.sealed.read().clone()),
            has_sealed: std::sync::atomic::AtomicBool::new(self.has_sealed.load(Ordering::Acquire)),
            // The session and grace bookkeeping is per-process, not per
            // engine: a transaction's private engine starts with none of
            // it, exactly like a fresh process would.
            session_dbs: RwLock::new(HashMap::new()),
            db_sessions: RwLock::new(HashMap::new()),
            grace_deadlines: RwLock::new(HashMap::new()),
            has_grace: std::sync::atomic::AtomicBool::new(false),
            grace_overrides: RwLock::new(HashMap::new()),
            db_limits: RwLock::new(self.db_limits.read().clone()),
            has_db_limits: std::sync::atomic::AtomicBool::new(
                self.has_db_limits.load(Ordering::Acquire),
            ),
            // A transaction's private engine must charge a branch for what it
            // ADDED, exactly like the live engine. Starting from empty maps
            // made every write inside a transaction see the template's full
            // logical size, so the 100 MB per-collection guard and
            // `--mem-limit-db` both fired on a branch the live engine accepts.
            fork_base_bytes: RwLock::new(self.fork_base_bytes.read().clone()),
            mem_limit_db: self.mem_limit_db,
            mem_limit_runtime: self.mem_limit_runtime,
            rss_limit: self.rss_limit,
            watch: Arc::new(crate::watch::WatchRegistry::default()),
            query_stats: Arc::new(crate::query_stats::QueryStats::default()),
            active_ops: Arc::new(crate::active_ops::OpRegistry::default()),
            retire: self.retire.clone(),
            db_retire: self.db_retire.clone(),
            fsync: self.fsync.clone(),
            sessions: RwLock::new(HashMap::new()),
            txns: RwLock::new(HashMap::new()),
            read_log,
            write_log,
            traffic_dir: std::sync::Mutex::new(String::new()),
            traffic_recording: std::sync::Mutex::new(None),
            log_level: std::sync::atomic::AtomicI32::new(0),
            // A transaction's private engine has NO log: its writes reach
            // the log only when the transaction commits (the commit path
            // attaches the log to the merged collection).
            log: None,
            // A transaction's private engine never checkpoints: the
            // checkpoint belongs to the live database.
            storage: None,
            checkpoint_gens: RwLock::new(StdHashMap::new()),
            txn_base,
        }
    }

    /// Record documents a transaction read (no-op on ordinary engines). Only
    /// the encoded `_id`s are kept, bounded: past the cap the collection is
    /// recorded as read wholesale instead.
    pub(crate) fn record_reads(&self, db_name: &str, coll_name: &str, docs: &[Document]) {
        if self.read_log.is_some() {
            let dks = docs
                .iter()
                .map(|d| crate::document::id_key(d.get("_id").unwrap_or(&Bson::Null)));
            self.record_read_ids(db_name, coll_name, dks);
        }
    }

    /// Record already-encoded document ids a transaction read.
    pub(crate) fn record_read_ids(
        &self,
        db_name: &str,
        coll_name: &str,
        dks: impl IntoIterator<Item = Vec<u8>>,
    ) {
        if let Some(log) = &self.read_log {
            log.lock().record(db_name, coll_name, dks);
        }
    }

    /// Record that a transaction read a whole collection (no-op otherwise).
    pub(crate) fn record_read_all(&self, db_name: &str, coll_name: &str) {
        if let Some(log) = &self.read_log {
            log.lock().mark_whole(db_name, coll_name);
        }
    }

    /// Configured `(per-database, runtime)` byte limits; 0 means unlimited.
    pub(crate) fn memory_limits(&self) -> (usize, usize) {
        (self.mem_limit_db, self.mem_limit_runtime)
    }

    /// The engine-wide default per-database ceiling (bytes; 0 = unlimited).
    /// Minted branches start with this as their own ceiling.
    pub fn default_db_memory_limit(&self) -> usize {
        self.mem_limit_db
    }

    /// Configured RSS backstop in bytes; 0 disables it (non-Linux).
    pub(crate) fn rss_limit(&self) -> usize {
        self.rss_limit
    }

    /// Current process RSS in bytes. Linux: VmRSS from /proc/self/status.
    /// Other platforms: 0 (RSS backstop disabled).
    pub fn rss_bytes() -> usize {
        #[cfg(target_os = "linux")]
        {
            if let Ok(s) = std::fs::read_to_string("/proc/self/status") {
                for line in s.lines() {
                    if let Some(rest) = line.strip_prefix("VmRSS:") {
                        let kb = rest
                            .split_whitespace()
                            .next()
                            .and_then(|n| n.parse::<usize>().ok())
                            .unwrap_or(0);
                        return kb * 1024;
                    }
                }
            }
            0
        }
        #[cfg(not(target_os = "linux"))]
        {
            0
        }
    }

    pub fn watch_registry(&self) -> Arc<crate::watch::WatchRegistry> {
        self.watch.clone()
    }

    /// Estimated **logical** bytes in one DB: the sum of its collections'
    /// document bytes, counting a fork's inherited collections in full.
    ///
    /// This is a reporting figure, not a memory figure. A branch forked from a
    /// 10k-document template reports the template's whole size while costing a
    /// pointer bump. Use [`Engine::estimate_db_own_bytes`] for anything that
    /// enforces a ceiling, and [`Engine::estimate_resident_bytes`] for a
    /// structurally deduplicated view of what the process actually holds.
    ///
    /// This is an observational metric (also used by listForks and
    /// runtimeStatus), not database workload. Looking at branch size must
    /// not extend its TTL, so avoid get_handle's activity touch here.
    pub fn estimate_db_bytes(&self, db_name: &str) -> usize {
        // This is an observational metric (also used by listForks and
        // runtimeStatus), not database workload. Looking at branch size must
        // not extend its TTL, so avoid get_handle's activity touch here.
        let handle = self.databases.read().get(db_name).cloned();
        match handle {
            Some(h) => {
                let db = h.read();
                db.collections.values().map(|c| c.estimated_bytes()).sum()
            }
            None => 0,
        }
    }

    /// The fork source's logical size for one collection of one database, or 0
    /// when the database was created rather than forked.
    pub(crate) fn fork_base_of(&self, db_name: &str, coll_name: &str) -> usize {
        self.fork_base_bytes
            .read()
            .get(db_name)
            .and_then(|m| m.get(coll_name))
            .map(|(doc, _)| *doc)
            .unwrap_or(0)
    }

    /// The fork source's combined `(doc_bytes + index_and_text_bytes)` for one
    /// collection of one database, or 0 when created from scratch.
    pub(crate) fn fork_enforced_base_of(&self, db_name: &str, coll_name: &str) -> usize {
        self.fork_base_bytes
            .read()
            .get(db_name)
            .and_then(|m| m.get(coll_name))
            .map(|(doc, idx)| doc.saturating_add(*idx))
            .unwrap_or(0)
    }

    /// Record the fork base for a newly forked branch: the source's
    /// per-collection `(doc_bytes, index_and_text_bytes)` as they were at the
    /// fork moment.
    pub(crate) fn set_fork_base(
        &self,
        db_name: &str,
        colls: impl IntoIterator<Item = (String, (usize, usize))>,
    ) {
        self.fork_base_bytes
            .write()
            .insert(db_name.to_string(), colls.into_iter().collect());
    }

    /// Forget a database's fork base. Called when the database is dropped.
    pub(crate) fn clear_fork_base(&self, db_name: &str) {
        self.fork_base_bytes.write().remove(db_name);
    }

    /// Forget ONE collection's fork base.
    ///
    /// The base is per `(database, collection)`, so dropping a collection must
    /// drop its entry. A stale base would otherwise net a recreated collection
    /// against bytes it never inherited, flooring its own bytes at zero for
    /// good — a drop/recreate cycle could then write unbounded data under a
    /// ceiling that never fires.
    pub(crate) fn clear_fork_base_coll(&self, db_name: &str, coll_name: &str) {
        let mut g = self.fork_base_bytes.write();
        if let Some(m) = g.get_mut(db_name) {
            m.remove(coll_name);
        }
    }

    /// Record a database's fork base from its CURRENT state.
    ///
    /// Used by recovery: after a fork's inherited state has been replayed and
    /// before its own writes are, the database holds exactly what it inherited,
    /// so that state is its fork base. Without this a restart resets every
    /// branch's base to zero, and the per-database ceiling charges a branch for
    /// the template's whole size again — the defect the fork base exists to fix,
    /// silently restored by restarting.
    pub fn set_fork_base_from_state(&self, db_name: &str) {
        let Some(h) = self.databases.read().get(db_name).cloned() else {
            return;
        };
        let bases: Vec<(String, (usize, usize))> = {
            let db = h.read();
            db.collections
                .iter()
                .map(|(name, c)| {
                    (
                        name.clone(),
                        (c.estimated_bytes(), c.index_and_text_bytes()),
                    )
                })
                .collect()
        };
        self.set_fork_base(db_name, bases);
    }

    /// Carry a collection's fork base across a rename.
    ///
    /// A rename inside ONE database does not change who allocated the bytes, so
    /// the base moves with the collection and the branch keeps its inherited
    /// credit. Leaving it behind would net a later collection of the old name
    /// against bytes it never inherited; dropping it would charge the branch
    /// for the whole template collection it merely renamed.
    ///
    /// A CROSS-database rename is different: the destination now holds data it
    /// did not allocate, and no recorded base describes it there. Both entries
    /// are dropped, which is the conservative direction — the destination is
    /// charged in full.
    pub(crate) fn rename_fork_base(
        &self,
        from_db: &str,
        from_coll: &str,
        to_db: &str,
        to_coll: &str,
    ) {
        if from_db != to_db {
            self.clear_fork_base_coll(from_db, from_coll);
            self.clear_fork_base_coll(to_db, to_coll);
            return;
        }
        let mut g = self.fork_base_bytes.write();
        let Some(m) = g.get_mut(from_db) else {
            return;
        };
        let base = m.remove(from_coll);
        if let Some(base) = base {
            m.insert(to_coll.to_string(), base);
        }
    }

    /// Bytes this database added **beyond its fork base**, computed from a
    /// state the caller already holds a lock on.
    ///
    /// `override_coll` substitutes a projected total for one collection — the
    /// one a mutation is about to change — so a ceiling can be checked before
    /// the write lands.
    ///
    /// A fresh fork reports 0 no matter how large the template is, because it
    /// allocated nothing. A database created from scratch has a base of 0, so
    /// this equals its logical size and the ceiling behaves exactly as before.
    ///
    /// Known limitation: overwriting an inherited document with one of the same
    /// or smaller size allocates a new record without growing the logical
    /// total, so it is not counted here. The figure is therefore a lower bound
    /// on what a branch added, never an over-estimate — it cannot make a
    /// ceiling fire for work that did not happen. The RSS backstop
    /// (`--rss-limit-mb`) and the runtime ceiling remain the real-memory guards.
    pub(crate) fn own_bytes_locked(
        &self,
        db_name: &str,
        db: &DatabaseState,
        override_coll: Option<(&str, usize)>,
    ) -> usize {
        // One read of the base map for the whole database: the per-collection
        // helper re-acquired this process-wide lock once per collection, and
        // this runs under a database write guard on the update paths.
        let bases = self.fork_base_bytes.read();
        let bases = bases.get(db_name);
        let mut total: usize = 0;
        let mut saw_override = false;
        for (name, c) in db.collections.iter() {
            let logical = match override_coll {
                Some((n, projected)) if n == name.as_str() => {
                    saw_override = true;
                    projected
                }
                _ => c.estimated_bytes(),
            };
            let base = bases
                .and_then(|m| m.get(name))
                .map(|(d, _)| *d)
                .unwrap_or(0);
            total = total.saturating_add(logical.saturating_sub(base));
        }
        // A collection that does not exist YET contributes its whole projected
        // size: it has no fork base, and skipping it would let the FIRST batch
        // into a new collection bypass the ceiling entirely. Writing fresh
        // collection names in a loop would then write unbounded data.
        if let Some((_, projected)) = override_coll {
            if !saw_override {
                total = total.saturating_add(projected);
            }
        }
        total
    }

    /// Enforced own bytes for `--mem-limit-db`: counts document bytes PLUS
    /// `indexBytes` and `textPostingsBytes` added by this database beyond its
    /// fork base, clamped per collection.
    pub(crate) fn own_enforced_bytes_locked(
        &self,
        db_name: &str,
        db: &DatabaseState,
        override_coll_doc: Option<(&str, usize)>,
        extra_index_bytes: usize,
    ) -> usize {
        let bases = self.fork_base_bytes.read();
        let bases = bases.get(db_name);
        let mut total: usize = 0;
        let mut saw_override = false;
        for (name, c) in db.collections.iter() {
            let doc_logical = match override_coll_doc {
                Some((n, projected)) if n == name.as_str() => {
                    saw_override = true;
                    projected
                }
                _ => c.estimated_bytes(),
            };
            let logical = doc_logical.saturating_add(c.index_and_text_bytes());
            let base = bases
                .and_then(|m| m.get(name))
                .map(|(d, i)| d.saturating_add(*i))
                .unwrap_or(0);
            total = total.saturating_add(logical.saturating_sub(base));
        }
        if let Some((_, projected)) = override_coll_doc {
            if !saw_override {
                total = total.saturating_add(projected);
            }
        }
        total.saturating_add(extra_index_bytes)
    }

    /// Enforced own bytes of every collection in `db` except `exclude`.
    pub(crate) fn own_enforced_bytes_excluding(
        &self,
        db_name: &str,
        db: &DatabaseState,
        exclude: &str,
    ) -> usize {
        let bases = self.fork_base_bytes.read();
        let bases = bases.get(db_name);
        db.collections
            .iter()
            .filter(|(name, _)| name.as_str() != exclude)
            .map(|(name, c)| {
                let base = bases
                    .and_then(|m| m.get(name))
                    .map(|(d, i)| d.saturating_add(*i))
                    .unwrap_or(0);
                c.total_enforced_bytes().saturating_sub(base)
            })
            .sum()
    }

    /// Own bytes of every collection in `db` except `exclude` (documents only).
    #[allow(dead_code)]
    pub(crate) fn own_bytes_excluding(
        &self,
        db_name: &str,
        db: &DatabaseState,
        exclude: &str,
    ) -> usize {
        let bases = self.fork_base_bytes.read();
        let bases = bases.get(db_name);
        db.collections
            .iter()
            .filter(|(name, _)| name.as_str() != exclude)
            .map(|(name, c)| {
                let base = bases
                    .and_then(|m| m.get(name))
                    .map(|(d, _)| *d)
                    .unwrap_or(0);
                c.estimated_bytes().saturating_sub(base)
            })
            .sum()
    }

    /// Enforced own bytes from a `DatabaseState` the caller already holds.
    pub(crate) fn own_enforced_bytes_of_state(&self, db_name: &str, db: &DatabaseState) -> usize {
        self.own_enforced_bytes_locked(db_name, db, None, 0)
    }

    /// A database's own document bytes from a state the caller already holds.
    #[allow(dead_code)]
    pub(crate) fn own_bytes_of_state(&self, db_name: &str, db: &DatabaseState) -> usize {
        self.own_bytes_locked(db_name, db, None)
    }

    /// Bytes this database added beyond its fork base — the quantity a
    /// per-database memory ceiling is enforced against.
    pub fn estimate_db_own_bytes(&self, db_name: &str) -> usize {
        // Observational, like `estimate_db_bytes`: reading a branch's size must
        // not extend its TTL, so avoid get_handle's activity touch.
        let handle = self.databases.read().get(db_name).cloned();
        match handle {
            Some(h) => {
                let db = h.read();
                self.own_bytes_locked(db_name, &db, None)
            }
            None => 0,
        }
    }

    /// Bytes one collection added beyond its fork base.
    pub fn estimate_collection_own_bytes(&self, db_name: &str, coll_name: &str) -> usize {
        let handle = self.databases.read().get(db_name).cloned();
        match handle {
            Some(h) => {
                let db = h.read();
                db.get_collection(coll_name)
                    .map(|c| {
                        c.estimated_bytes()
                            .saturating_sub(self.fork_base_of(db_name, coll_name))
                    })
                    .unwrap_or(0)
            }
            None => 0,
        }
    }

    /// Sum of every database's own bytes: what each SURVIVING database added
    /// beyond its fork base.
    ///
    /// While the template is alive this counts the shared data once (the
    /// template's own bytes) plus each branch's divergence. Once the template
    /// is dropped its own bytes leave the sum while every branch's base still
    /// nets out what it inherited, so the shared data is then counted ZERO
    /// times and this under-reports. Use
    /// [`Engine::estimate_resident_bytes`] for a figure that survives that.
    ///
    /// O(number of databases). This is a reporting and transaction-commit
    /// figure; it is deliberately NOT on the per-write path, because at agent
    /// scale taking one lock per branch per insert is itself a defect.
    pub fn estimate_runtime_own_bytes(&self) -> usize {
        let handles: Vec<(String, Arc<RwLock<DatabaseState>>)> = {
            let g = self.databases.read();
            g.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        handles
            .iter()
            .map(|(name, h)| {
                let db = h.read();
                self.own_bytes_locked(name, &db, None)
            })
            .sum()
    }

    /// Estimated index and text-posting bytes across the whole runtime: the
    /// `_id` index, every secondary index, and the text postings.
    ///
    /// **Cost is O(index entries + text postings)** — a cold-path reporting
    /// figure for `runtimeStatus`, never a write-path read. A branch that
    /// shares a collection with its template is counted for each database
    /// that holds it, the way `estimate_runtime_bytes` counts logical size.
    pub fn estimate_index_bytes(&self) -> (usize, usize) {
        let handles: Vec<Arc<RwLock<DatabaseState>>> = {
            let g = self.databases.read();
            g.values().cloned().collect()
        };
        let mut index_bytes = 0usize;
        let mut text_bytes = 0usize;
        for h in handles {
            let db = h.read();
            for coll in db.collections.values() {
                let (i, t) = coll.index_footprint_bytes();
                index_bytes += i;
                text_bytes += t;
            }
        }
        (index_bytes, text_bytes)
    }

    /// Estimated **resident** document bytes: what the process actually holds,
    /// with copy-on-write structural sharing counted once.
    ///
    /// Every branch of a template shares the template's collections by `Arc`,
    /// and a diverged collection still shares the `im` tree nodes and the
    /// `Arc<StoredDoc>` records it did not touch. This walks the whole runtime
    /// and counts each distinct collection, and each distinct record, once.
    ///
    /// **Cost is O(total documents across all databases)** — at 10M documents
    /// expect a few hundred milliseconds. It is a cold-path reporting figure
    /// for `runtimeStatus` / `ls --status` and must never be called from a
    /// write path.
    ///
    /// This counts document bytes only. It does not model allocator overhead,
    /// index structures, tree nodes, or the process baseline, so it is not a
    /// prediction of RSS — compare it against the RSS *delta* a workload causes,
    /// not against absolute RSS.
    pub fn estimate_resident_bytes(&self) -> usize {
        // Every `DatabaseState` handle is held for the whole walk, so no
        // database can be freed mid-scan. A COLLECTION removed by a concurrent
        // `drop_collection` between iterations can still be freed, and an
        // address already in `seen_records` could then be reused — a bounded
        // under-count on a reporting figure, not a correctness guarantee.
        let handles: Vec<Arc<RwLock<DatabaseState>>> = {
            let g = self.databases.read();
            g.values().cloned().collect()
        };
        let mut seen_collections: HashSet<usize> = HashSet::new();
        let mut seen_records: HashSet<usize> = HashSet::new();
        let mut total: usize = 0;
        for h in &handles {
            let db = h.read();
            for coll in db.collections.values() {
                // An untouched fork shares this exact collection: count once.
                if !seen_collections.insert(Arc::as_ptr(coll) as usize) {
                    continue;
                }
                // A diverged collection has its own `Arc` but still shares most
                // records with the state it forked from.
                for record in coll.documents.values() {
                    if seen_records.insert(Arc::as_ptr(record) as usize) {
                        total = total.saturating_add(record.wire_len());
                    }
                }
            }
        }
        total
    }

    /// Enforce the per-database ceiling against the bytes a mutation is about to
    /// leave the database holding beyond its fork base.
    fn check_db_memory(&self, db_name: &str, projected_own: usize) -> Result<(), EngineError> {
        if self.mem_limit_db > 0
            || (self.has_db_limits.load(Ordering::Acquire) && !self.db_limits.read().is_empty())
        {
            let limit = self.db_memory_limit(db_name);
            if limit > 0 && projected_own > limit {
                return Err(EngineError::OutOfMemory(format!(
                    "database {} memory limit exceeded ({} > {})",
                    db_name, projected_own, limit
                )));
            }
        }
        Ok(())
    }

    /// Enforce the runtime ceiling, which is a real-memory (process RSS) cap.
    ///
    /// At agent scale no sum of logical sizes describes what the process holds:
    /// a thousand branches of one template report a thousand times the template
    /// while costing one copy. RSS is the only honest measure, and it is O(1) —
    /// where the old logical sum took one lock per database on every insert.
    ///
    /// `rss_bytes()` returns 0 off Linux, which disables this check rather than
    /// guessing — the same documented behaviour as the `--rss-limit-mb`
    /// backstop. See `docs/readiness.md`.
    fn check_runtime_memory(&self, add: usize) -> Result<(), EngineError> {
        if self.mem_limit_runtime > 0 {
            let rss = Self::rss_bytes();
            if rss > 0 && rss.saturating_add(add) > self.mem_limit_runtime {
                return Err(EngineError::OutOfMemory(format!(
                    "runtime memory limit exceeded ({} + {} > {})",
                    rss, add, self.mem_limit_runtime
                )));
            }
        }
        Ok(())
    }

    /// Estimated **logical** bytes across the whole runtime: every database's
    /// collections summed, counting each fork's inherited collections in full.
    ///
    /// At N branches over one template this reports roughly N × the template
    /// while the process holds about one copy, so it is a reporting figure
    /// only (the `runtimeBytes` field of `runtimeStatus` / `serverStatus`).
    /// It is **not** used to enforce any ceiling: `--mem-limit-runtime` is
    /// checked against process RSS, and per-database ceilings against
    /// [`Engine::estimate_db_own_bytes`].
    ///
    /// O(number of databases) — deliberately off every write path.
    pub fn estimate_runtime_bytes(&self) -> usize {
        let handles: Vec<Arc<RwLock<DatabaseState>>> = {
            let g = self.databases.read();
            g.values().cloned().collect()
        };
        handles
            .iter()
            .map(|h| {
                h.read()
                    .collections
                    .values()
                    .map(|c| c.estimated_bytes())
                    .sum::<usize>()
            })
            .sum()
    }

    pub fn memory_status(&self) -> Vec<(String, usize)> {
        let g = self.databases.read();
        let handles: Vec<(String, Arc<RwLock<DatabaseState>>)> =
            g.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        drop(g);
        handles
            .iter()
            .map(|(k, h)| {
                let db = h.read();
                let bytes: usize = db.collections.values().map(|c| c.estimated_bytes()).sum();
                (k.clone(), bytes)
            })
            .collect()
    }

    pub fn get_handle(&self, name: &str) -> Option<Arc<RwLock<DatabaseState>>> {
        let g = self.databases.read();
        let handle = g.get(name).cloned();
        drop(g);
        if handle.is_some() {
            // Activity extends a database's TTL: any work through the engine
            // keeps a live branch alive. It also cancels a pending
            // session-end grace: the branch is being used again.
            self.touch_ttl(name);
            self.cancel_grace(name);
        }
        handle
    }

    /// Seal a database: its contents can no longer be changed, so one agent
    /// cannot corrupt the base every future branch inherits. Reads and forks
    /// stay allowed. Returns false when the database does not exist.
    ///
    /// This is a KryptonDB product choice, not MongoDB parity: mongod has no
    /// sealed database and its `forkDatabase` leaves the source writable.
    pub fn seal_database(&self, db_name: &str) -> Result<bool, EngineError> {
        if self.get_handle(db_name).is_none() {
            return Ok(false);
        }
        // A seal a restart forgot is a template that becomes writable: the
        // base every future branch inherits, open to one agent's mistake. The
        // seal reaches the disk before it takes effect.
        self.record_state_after(db_name, |state| {
            state.insert("sealed", true);
        })?;
        self.sealed.write().insert(db_name.to_string());
        self.has_sealed.store(true, Ordering::Release);
        Ok(true)
    }

    /// Unseal a database, so its contents can be changed again.
    pub fn unseal_database(&self, db_name: &str) -> Result<bool, EngineError> {
        if !self.sealed.read().contains(db_name) {
            return Ok(false);
        }
        self.record_state_after(db_name, |state| {
            state.remove("sealed");
        })?;
        self.sealed.write().remove(db_name);
        Ok(true)
    }

    pub fn is_sealed(&self, db_name: &str) -> bool {
        if !self.has_sealed.load(Ordering::Acquire) {
            return false;
        }
        self.sealed.read().contains(db_name)
    }

    pub fn sealed_databases(&self) -> Vec<String> {
        let mut names: Vec<String> = self.sealed.read().iter().cloned().collect();
        names.sort();
        names
    }

    /// The write gate for a sealed database.
    ///
    /// A sealed database answers a write with a MongoDB-shaped error
    /// (`Unauthorized`, code 13) — the shape a driver already knows how to
    /// read and back off from.
    pub fn check_sealed(&self, db_name: &str) -> Result<(), EngineError> {
        if self.is_sealed(db_name) {
            return Err(EngineError::QueryPlan {
                code: 13,
                message: format!("not authorized to write to sealed database '{db_name}'"),
            });
        }
        Ok(())
    }

    /// Note that a logical session touched a database, so the session's end
    /// can release the branch it used.
    ///
    /// The fast path takes only a READ lock: drivers send an `lsid` on
    /// nearly every command, so a write lock here would be a process-wide
    /// write lock on the per-command path (§6.4's acceptance row forbids
    /// exactly that). Only a NEW session, or a NEW database for a known
    /// session, takes the write lock.
    pub fn note_session_db(&self, sid: &str, db_name: &str) {
        {
            let dbs = self.session_dbs.read();
            if dbs.get(sid).is_some_and(|set| set.contains(db_name)) {
                return;
            }
        }
        {
            let mut dbs = self.session_dbs.write();
            dbs.entry(sid.to_string())
                .or_default()
                .insert(db_name.to_string());
        }
        self.db_sessions
            .write()
            .entry(db_name.to_string())
            .or_default()
            .insert(sid.to_string());
    }

    /// The databases a session touched, and the session's own record of them.
    ///
    /// A database is returned only when NO other session still holds it: a
    /// branch another live session is using must not be released when this
    /// session ends.
    pub fn take_session_dbs(&self, sid: &str) -> Vec<String> {
        let dbs = match self.session_dbs.write().remove(sid) {
            Some(dbs) => dbs,
            None => return Vec::new(),
        };
        let mut holders = self.db_sessions.write();
        let mut released = Vec::new();
        for db in dbs {
            let Some(sessions) = holders.get_mut(&db) else {
                released.push(db);
                continue;
            };
            sessions.remove(sid);
            if sessions.is_empty() {
                holders.remove(&db);
                released.push(db);
            }
        }
        released
    }

    /// The sessions that are holding a database.
    ///
    /// The scoped counterpart of `killAllSessions`: a caller that wants to
    /// clean up ONE branch's sessions — a killed agent's, say — asks for
    /// the sessions that hold that database instead of ending every
    /// session on the server, which would reach into every other agent's
    /// work.
    pub fn sessions_for_database(&self, db_name: &str) -> Vec<String> {
        let holders = self.db_sessions.read();
        let Some(sessions) = holders.get(db_name) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = sessions.iter().cloned().collect();
        ids.sort();
        ids
    }

    /// Schedule a branch for discard after `grace`, the way a killed agent's
    /// branch is released rather than waiting out the whole TTL. The
    /// deadline is a GRACE, not a TTL: it is independent of the branch's
    /// sliding TTL.
    ///
    /// A branch that carries its OWN grace (a project that configured one)
    /// uses it; the caller's value is the default.
    ///
    /// Only a BRANCH gets one: a database that carries a TTL (a minted
    /// branch, or an explicit `forkDatabase --ttl`). An ordinary database
    /// is never discarded — drivers send `endSessions` on every client
    /// close, and dropping the user's database then would be a data-loss
    /// bug. A sealed database (a template) is never discarded either.
    pub fn schedule_grace(
        &self,
        db_name: &str,
        grace: std::time::Duration,
    ) -> Result<(), EngineError> {
        if is_system_db(db_name) || self.is_sealed(db_name) {
            return Ok(());
        }
        if self.is_pinned(db_name) {
            // A PINNED database is never dropped, TTL or grace.
            return Ok(());
        }
        if !self.ttl_durations.read().contains_key(db_name) {
            // Not a branch: no TTL, so nothing to release.
            return Ok(());
        }
        let overridden = self.grace_overrides.read().get(db_name).copied();
        let grace = overridden.unwrap_or(grace);
        let deadline = std::time::Instant::now() + grace;
        // An absolute moment on the disk, for the same reason the TTL is one:
        // a restart that restarted the clock would hand a released branch a
        // fresh grace, and one that forgot the deadline would let it live out
        // its whole TTL instead.
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        self.record_state_after(db_name, |state| {
            if let Some(overridden) = overridden {
                state.insert("grace_ms", overridden.as_millis() as i64);
            }
            state.insert("grace_deadline_ms", now_ms() + remaining.as_millis() as i64);
        })?;
        self.grace_deadlines
            .write()
            .insert(db_name.to_string(), deadline);
        self.has_grace.store(true, Ordering::Release);
        Ok(())
    }

    /// Give a branch its own grace: how long it survives after its last
    /// session ends.
    ///
    /// A project that configures a grace sets it on the branch it forks,
    /// so the project's policy travels with the branch instead of being
    /// a server-wide default the project cannot see.
    pub fn set_grace(&self, db_name: &str, grace: std::time::Duration) -> Result<(), EngineError> {
        // The project's policy travels with the branch, and a restart has to
        // keep it: the stored grace is what the next session-end uses.
        self.record_state_after(db_name, |state| {
            state.insert("grace_ms", grace.as_millis() as i64);
        })?;
        self.grace_overrides
            .write()
            .insert(db_name.to_string(), grace);
        Ok(())
    }

    /// Cancel a pending grace deadline: the branch is in use again.
    ///
    /// The fast path takes only a READ lock and only writes when a deadline
    /// is actually pending: `get_handle` runs on every command, so a
    /// process-wide write lock here would be a global write lock on the
    /// per-command path (§6.4's acceptance row forbids exactly that).
    pub fn cancel_grace(&self, db_name: &str) {
        if !self.has_grace.load(Ordering::Acquire) {
            return;
        }
        if !self.grace_deadlines.read().contains_key(db_name) {
            return;
        }
        self.grace_deadlines.write().remove(db_name);
        // The branch is in use again, so the deadline on the disk has to go
        // with it. This runs on the per-command path, where the command is
        // already under way and has no client to refuse; a clear that cannot
        // be written costs a longer-lived branch, never a lost one.
        if let Err(e) = self.record_state_after(db_name, |state| {
            state.remove("grace_deadline_ms");
        }) {
            eprintln!("KryptonDB: the durable log could not record the state of {db_name}: {e}");
        }
    }

    /// The branches whose grace deadline has passed. The caller drops them.
    pub fn grace_expired(&self) -> Vec<String> {
        let now = std::time::Instant::now();
        let mut deadlines = self.grace_deadlines.write();
        let expired: Vec<String> = deadlines
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(name, _)| name.clone())
            .collect();
        for name in &expired {
            deadlines.remove(name);
        }
        expired
    }

    /// Extend a database's TTL deadline to `now + ttl`, but only for databases
    /// that actually carry a TTL (minted branches and explicit forks).
    fn touch_ttl(&self, name: &str) {
        if !self.has_ttl.load(Ordering::Acquire) {
            return;
        }
        let deadline = {
            let m = self.ttl.read();
            m.get(name).cloned()
        };
        let Some(deadline) = deadline else {
            return;
        };
        let default_ttl = match self.ttl_durations.read().get(name).copied() {
            Some(d) => d,
            None => return,
        };
        let extended = self.ttl_nanos_now().saturating_add(ttl_nanos(default_ttl));
        // `fetch_max`, not load-then-store: two commands extending at once
        // must not let the later store write an EARLIER deadline. The
        // deadline only ever moves forward.
        deadline.fetch_max(extended, Ordering::Relaxed);
    }

    /// The engine's monotonic clock, in the same unit the TTL deadlines are
    /// stored in: nanos since `ttl_base`.
    fn ttl_nanos_now(&self) -> u64 {
        self.ttl_base.elapsed().as_nanos().min(u64::MAX as u128) as u64
    }

    pub fn get_or_create_handle(&self, name: &str) -> Arc<RwLock<DatabaseState>> {
        if let Some(handle) = self.get_handle(name) {
            // Existing database: activity extends its TTL.
            return handle;
        }
        let mut g = self.databases.write();
        g.entry(name.to_string())
            .or_insert_with(|| {
                let mut db = DatabaseState::with_retire(self.retire.clone());
                if let Some(ws) = &self.write_log {
                    db.txn_writes = Some((name.to_string(), ws.clone()));
                }
                Arc::new(RwLock::new(db))
            })
            .clone()
    }

    pub fn count_documents(&self, db_name: &str, coll_name: &str) -> Option<usize> {
        let h = self.get_handle(db_name)?;
        let db = h.read();
        let coll = db.get_collection(coll_name)?;
        if coll.options.timeseries.is_some() {
            let bname = crate::timeseries::buckets_coll_name(coll_name);
            let n = db
                .get_collection(&bname)
                .map(|b| {
                    b.values()
                        .map(|bucket| {
                            bucket
                                .get_document("control")
                                .ok()
                                .and_then(|c| match c.get("count") {
                                    Some(Bson::Int32(n)) => Some(*n as usize),
                                    Some(Bson::Int64(n)) => Some(*n as usize),
                                    Some(Bson::Double(n)) => Some(*n as usize),
                                    _ => None,
                                })
                                .unwrap_or(0)
                        })
                        .sum()
                })
                .unwrap_or(0);
            return Some(n);
        }
        Some(coll.len())
    }

    pub fn count_matching(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Option<usize> {
        self.count_matching_collated_in(
            db_name,
            coll_name,
            filter,
            skip,
            limit,
            None,
            &crate::collation::CollationChoice::from_option(collation),
        )
        .ok()
        .flatten()
    }

    /// Fallible count so invalid queries surface as errors instead of `None`
    /// (which the wire layer reports as zero documents).
    pub fn count_matching_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        skip: Option<i64>,
        limit: Option<i64>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<Option<usize>, EngineError> {
        self.count_matching_collated_in(
            db_name,
            coll_name,
            filter,
            skip,
            limit,
            snapshot,
            &crate::collation::CollationChoice::Inherit,
        )
    }

    /// [`Engine::count_matching_in`] with a query collation, which wins over
    /// the collection's default.
    pub fn count_matching_collated_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        skip: Option<i64>,
        limit: Option<i64>,
        snapshot: Option<&DatabaseState>,
        collation: &crate::collation::CollationChoice,
    ) -> Result<Option<usize>, EngineError> {
        self.count_matching_collated_hinted_in(
            db_name, coll_name, filter, skip, limit, snapshot, collation, None,
        )
    }

    pub fn count_matching_collated_hinted_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        skip: Option<i64>,
        limit: Option<i64>,
        snapshot: Option<&DatabaseState>,
        collation: &crate::collation::CollationChoice,
        hint: Option<&crate::collection::IndexHint>,
    ) -> Result<Option<usize>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        let coll = match snapshot {
            Some(db) => match db.get_collection(coll_name) {
                Some(c) => c,
                None => return Ok(None),
            },
            None => {
                let Some(h) = self.get_handle(db_name) else {
                    return Ok(None);
                };
                let db = h.read();
                match db.get_collection(coll_name) {
                    Some(c) => c,
                    None => return Ok(None),
                }
            }
        };
        let unpacked = coll
            .options
            .timeseries
            .as_ref()
            .map(|spec| self.unpack_timeseries_state(db_name, coll_name, snapshot, spec));
        let coll_ref = unpacked.as_ref().unwrap_or(coll.as_ref());
        let effective = collation.resolve(&coll.default_collation);
        let extras = coll_ref.plan_extras(filter)?;
        // A transaction must notice a concurrent change to anything it counted,
        // so a counted read records the matching documents it observed.
        if self.read_log.is_some() {
            let docs = coll_ref.find_with_opts_extras(
                filter,
                None,
                None,
                None,
                None,
                effective.as_ref(),
                &extras,
            );
            self.record_reads(db_name, coll_name, &docs);
        }
        let count = crate::js::with_where_scope(|| {
            coll_ref.count_matching_extras_hinted(
                filter,
                skip,
                limit,
                effective.as_ref(),
                &extras,
                hint,
            )
        });
        if let Some(err) = crate::js::take_where_error() {
            return Err(EngineError::QueryPlan {
                code: 139,
                message: err,
            });
        }
        // An `$expr` runtime error is mongod's error, not a non-match.
        if let Some((code, message)) = crate::document::take_expr_error() {
            return Err(EngineError::QueryPlan { code, message });
        }
        Ok(Some(count))
    }

    fn distinct_via_index(
        &self,
        db_name: &str,
        coll_name: &str,
        key: &str,
        hint: Option<&crate::collection::IndexHint>,
    ) -> Result<Option<Vec<Bson>>, EngineError> {
        if matches!(hint, Some(crate::collection::IndexHint::Natural { .. })) {
            return Ok(None);
        }
        // _id: primary keys are already id_key-encoded; min/max = first/last.
        let h = match self.get_handle(db_name) {
            Some(h) => h,
            None => return Ok(Some(Vec::new())),
        };
        let db = h.read();
        let coll = match db.get_collection(coll_name) {
            Some(c) => c,
            None => return Ok(Some(Vec::new())),
        };
        if key == "_id" && !matches!(hint, Some(crate::collection::IndexHint::Named(_))) {
            // Each document IS one distinct value; read the `_id` element out
            // of the stored bytes instead of materializing the whole record.
            let mut out = Vec::with_capacity(coll.len());
            for doc in coll.documents.values() {
                if let Some(v) =
                    crate::raw::find_element(doc.as_bytes(), "_id").and_then(|el| el.to_bson())
                {
                    out.push(v);
                }
            }
            out.sort_by(crate::document::cmp_values_total);
            // Every document's identity was read.
            if self.read_log.is_some() {
                self.record_read_all(db_name, coll_name);
            }
            return Ok(Some(out));
        }
        if matches!(hint, Some(crate::collection::IndexHint::Id)) {
            return Ok(None);
        }
        // A compound index cannot serve `distinct` on one of its components:
        // the joint ordering is not the component's own ordering. mongod
        // behaves the same way, so fall back to a scan.
        let spec = match hint {
            Some(crate::collection::IndexHint::Named(name)) => {
                let Some(s) = coll.index_specs.get(name) else {
                    return Ok(None);
                };
                if s.fields.len() != 1 || s.fields[0].0 != key {
                    return Ok(None);
                }
                s
            }
            _ => match coll.single_field_index(key) {
                Some(s) => s,
                None => return Ok(None),
            },
        };
        if coll.incomplete_indexes.contains_key(&spec.name) {
            return Ok(None);
        }
        // A hidden index is invisible to the planner unless explicitly hinted.
        if spec.hidden && hint.is_none() {
            return Ok(None);
        }
        // A collated index's byte order is its collation's, not the simple
        // order a collation-less distinct walks; only simple indexes serve it.
        if spec.collation.is_some() {
            return Ok(None);
        }
        // The four index kinds whose keys are not the field's own values, or
        // whose document set is not the collection's. mongod answers every one
        // of them with a COLLSCAN (probed 9.0.9 — see
        // `scripts/perf-campaign/probe_let_and_distinct.js`),
        // so the index lane must decline and the scan answers.
        //
        // * hashed — the keys are `encoded_key(Int64(hash_value(v)))`, so
        //   walking them returns HASH VALUES, not the field's.
        // * partial — only documents matching `partialFilterExpression` are
        //   indexed, so the answer would be short.
        // * text / geo — `index_entry_is_flat` makes these `Tree` entries, and
        //   `level_iter` yields only the top component.
        //
        // A SPARSE index is deliberately NOT here: mongod uses DISTINCT_SCAN on
        // one, and this engine's sparse index already omits the same documents,
        // so the index-lane answer matches. Declining would only cost the fast
        // path.
        if spec.hashed_field.is_some()
            || spec.partial_filter.is_some()
            || spec.text.is_some()
            || spec.geo.is_some()
        {
            return Ok(None);
        }
        let Some(entry) = coll.indexes.get(&spec.name) else {
            return Ok(None);
        };
        let mut out = Vec::new();
        let mut seen_keys: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
        // One value per distinct encoded value in the index. The
        // representative doc of each entry resolves the path again, expanding
        // arrays the way the index did, so multikey values surface as their
        // elements, like MongoDB's distinct.
        for (ek, leaf) in entry.level_iter() {
            // The nullish keys decode DIRECTLY: the undefined key (from
            // {a: undefined} and from empty arrays) and the null key (from
            // {a: null} and missing fields) are mongod's DISTINCT_SCAN
            // output for exactly those inputs, and a representative
            // document cannot reproduce them (probed 9.0.9: indexed
            // distinct on {a: []} yields undefined, on a missing field
            // yields null).
            match ek.first() {
                Some(&crate::document::TAG_UNDEFINED) => {
                    if seen_keys.insert(ek.clone()) {
                        out.push(Bson::Undefined);
                    }
                    continue;
                }
                Some(&crate::document::TAG_NULL) => {
                    if seen_keys.insert(ek.clone()) {
                        out.push(Bson::Null);
                    }
                    continue;
                }
                _ => {}
            }
            // Representative: first doc under this encoded value. The path is
            // read out of the record's BYTES rather than by materializing the
            // whole document — `get_path_values_raw` resolves "exactly the way
            // `get_path_values` resolves one against a parsed document", and
            // `Element::to_bson` decodes one element at a time, so the stored
            // numeric type survives. That is what a key decoder could not do:
            // `Int32(5)`, `Int64(5)`, `Double(5.0)` and `Decimal128("5.00")`
            // all encode to byte-identical keys by design.
            //
            // Avoiding `parse()` also avoids pinning a parsed copy of the
            // record for its lifetime, which on a high-cardinality field is
            // one retained document per distinct value.
            if let Some(dk) = leaf.keys().next() {
                if let Some(doc) = coll.documents.get(&dk) {
                    for el in crate::raw::get_path_values_raw(doc.as_bytes(), key) {
                        let Some(v) = el.to_bson() else { continue };
                        let v = &v;
                        let expanded: Vec<&Bson> = match v {
                            Bson::Array(items) if items.is_empty() => {
                                // The empty array keyed as undefined,
                                // handled above; it contributes no element.
                                continue;
                            }
                            Bson::Array(items) => items.iter().collect(),
                            other => vec![other],
                        };
                        for item in expanded {
                            // A NESTED array key holds one array value
                            // (mongod keys `{a: [[1]]}` under the array
                            // itself); the distinct reports the leaf
                            // (probed 9.0.9: indexed distinct on `{a:
                            // [[1]]}` yields the number 1).
                            let leaves: Vec<&Bson> = match item {
                                Bson::Array(items) => items.iter().collect(),
                                other => vec![other],
                            };
                            for leaf in leaves {
                                let ek = crate::document::encoded_key(leaf);
                                if seen_keys.insert(ek) {
                                    out.push(leaf.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
        // A distinct read observed one document per distinct key value.
        // `id_key_of_stored` reads the `_id` element out of the record's bytes
        // and encodes it, which is what this pass needs — it used to
        // re-walk the whole index and re-parse every representative document.
        if self.read_log.is_some() {
            let dks = entry
                .level_iter()
                .filter_map(|(_ek, leaf)| leaf.keys().next())
                .filter_map(|rid| coll.documents.get(&rid))
                .filter_map(|d| crate::raw::id_key_of_stored(d.as_bytes()));
            self.record_read_ids(db_name, coll_name, dks);
        }
        // Already in encoded-key order; re-sort by real BSON ordering for cross-type fidelity.
        out.sort_by(crate::document::cmp_values_total);
        Ok(Some(out))
    }

    pub fn distinct(
        &self,
        db_name: &str,
        coll_name: &str,
        key: &str,
        filter: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<Vec<Bson>, EngineError> {
        self.distinct_in(db_name, coll_name, key, filter, None, collation)
    }

    /// `distinct` against the live database or a session snapshot. The query's
    /// collation wins over the collection's default; with a collation, string
    /// values that the collator considers equal merge into one entry.
    pub fn distinct_in(
        &self,
        db_name: &str,
        coll_name: &str,
        key: &str,
        filter: Option<&Document>,
        snapshot: Option<&DatabaseState>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<Vec<Bson>, EngineError> {
        self.distinct_hinted_in(
            db_name,
            coll_name,
            key,
            filter,
            snapshot,
            &crate::collation::CollationChoice::from_option(collation),
            None,
        )
    }

    pub fn distinct_hinted_in(
        &self,
        db_name: &str,
        coll_name: &str,
        key: &str,
        filter: Option<&Document>,
        snapshot: Option<&DatabaseState>,
        collation: &crate::collation::CollationChoice,
        hint: Option<&crate::collection::IndexHint>,
    ) -> Result<Vec<Bson>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if key.split('.').count() > 32 {
            return Err(EngineError::InvalidName(key.into()));
        }
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        // An empty filter document IS no filter (mongod plans it as such):
        // without this, a `distinct` carrying `{}` would miss the index
        // fast path below and scan every document.
        let filter = match filter {
            Some(f) if f.is_empty() => None,
            f => f,
        };
        let effective = self.effective_collation(db_name, coll_name, snapshot, collation);
        // Index-backed fast path for unfiltered distinct on an indexed field:
        // iterate encoded values directly (O(d)), no HashSet/sort/clones. The
        // fast path is byte-order only, so a collated distinct skips it.
        if filter.is_none()
            && snapshot.is_none()
            && effective.is_none()
            && self.timeseries_options(db_name, coll_name).is_none()
        {
            if let Some(via) = self.distinct_via_index(db_name, coll_name, key, hint)? {
                return Ok(via);
            }
        }
        // mongod's distinct stage streams documents through the value
        // extractor, the borrowed scan allocates only the distinct values,
        // never per-document copies. Timeseries collections materialize per
        // query and keep the fetch path; a missing collection keeps the
        // CollectionNotFound error the fetch path raised.
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name),
            None => self.get_handle(db_name).and_then(|h| {
                let db = h.read();
                db.get_collection(coll_name)
            }),
        };
        let coll = match coll {
            Some(c) if c.options.timeseries.is_none() => c,
            other => {
                let docs = match (&effective, other) {
                    (_, Some(c)) if c.options.timeseries.is_some() => {
                        let spec = c.options.timeseries.as_ref().expect("timeseries");
                        let unpacked =
                            self.unpack_timeseries_state(db_name, coll_name, snapshot, spec);
                        let docs = unpacked.find_all_extras(
                            filter,
                            effective.as_ref(),
                            &unpacked.plan_extras(filter)?,
                        );
                        // An `$expr` runtime error is mongod's error, not a
                        // non-match.
                        if let Some((code, message)) = crate::document::take_expr_error() {
                            return Err(EngineError::QueryPlan { code, message });
                        }
                        docs
                    }
                    (Some(_), None) => {
                        return Err(EngineError::CollectionNotFound(
                            db_name.to_string(),
                            coll_name.to_string(),
                        ))
                    }
                    _ => self.find_all_documents_in(db_name, coll_name, filter, snapshot)?,
                };
                let mut seen_keys: std::collections::HashSet<Vec<u8>> =
                    std::collections::HashSet::new();
                let mut seen: Vec<Bson> = Vec::new();
                for d in &docs {
                    for v in get_path_values(d, key) {
                        let expanded: Vec<&Bson> = match v {
                            Bson::Array(items) => items.iter().collect(),
                            other => vec![other],
                        };
                        for item in expanded {
                            if let (Some(c), Bson::String(s)) = (effective.as_deref(), item) {
                                let dup = seen.iter().any(|prev| match prev {
                                    Bson::String(p) => {
                                        c.compare_strs(p, s) == std::cmp::Ordering::Equal
                                    }
                                    _ => false,
                                });
                                if !dup {
                                    seen.push(item.clone());
                                }
                                continue;
                            }
                            let ek = crate::document::encoded_key(item);
                            if seen_keys.insert(ek) {
                                seen.push(item.clone());
                            }
                        }
                    }
                }
                seen.sort_by(|a, b| {
                    crate::collection::cmp_values_collated(effective.as_deref(), a, b)
                });
                return Ok(seen);
            }
        };
        if let Some(err) = crate::js::take_where_error() {
            return Err(EngineError::QueryPlan {
                code: 139,
                message: err,
            });
        }
        let extras = coll.plan_extras(filter)?;
        if let Some(err) = crate::js::take_where_error() {
            return Err(EngineError::QueryPlan {
                code: 139,
                message: err,
            });
        }
        let (seen, reads) = crate::js::with_where_scope(|| {
            coll.distinct_scan_borrowed_hinted(
                key,
                filter,
                effective.as_ref(),
                effective.as_deref(),
                &extras,
                self.read_log.is_some(),
                hint,
            )
        });
        if let Some(err) = crate::js::take_where_error() {
            return Err(EngineError::QueryPlan {
                code: 139,
                message: err,
            });
        }
        if !reads.is_empty() {
            // The scan hands back record ids; the read log keys by encoded
            // `_id` (its conflict checks resolve through the `_id_` index).
            let dks = reads
                .iter()
                .filter_map(|rid| coll.documents.get(rid))
                .filter_map(|d| d.parse().get("_id").cloned())
                .map(|id| crate::document::id_key(&id));
            self.record_read_ids(db_name, coll_name, dks);
        }
        Ok(seen)
    }

    pub fn bench_fork_latency(&self, source_db: &str, trials: usize) -> Vec<u128> {
        let mut times = Vec::with_capacity(trials);
        for i in 0..trials {
            let target = format!("__bench_fork_{}", i);
            let t0 = Instant::now();
            let _ = self.fork_database(source_db, &target);
            times.push(t0.elapsed().as_micros());
            let _ = self.drop_database(&target);
        }
        times.sort_unstable();
        times
    }
}

/// Expand one update path to its concrete targets. Plain paths resolve to
/// themselves; positional segments (`$`, `$[]`, `$[identifier]`) expand to
/// the concrete numeric indices they address.
fn expand_update_path(
    doc: &Document,
    path: &str,
    matched: &std::collections::HashMap<String, usize>,
    array_filters: &Document,
) -> Result<Vec<String>, String> {
    if !path.contains('$') {
        return Ok(vec![path.to_string()]);
    }
    let parts: Vec<&str> = path.split('.').collect();
    let mut prefixes: Vec<String> = vec![String::new()];
    for seg in &parts {
        let mut next: Vec<String> = Vec::new();
        match *seg {
            "$" => {
                for pre in &prefixes {
                    let key = pre.trim_start_matches('.').to_string();
                    let Some(&idx) = matched.get(&key) else {
                        return Err(
                            "The positional operator did not find the match needed from the query."
                                .to_string(),
                        );
                    };
                    next.push(format!("{}.{}", pre, idx));
                }
            }
            s if s == "$[]" || (s.starts_with("$[") && s.ends_with(']')) => {
                for pre in &prefixes {
                    let arr_path = pre.trim_start_matches('.').to_string();
                    let Some(Bson::Array(items)) = get_update_path(doc, &arr_path) else {
                        return Err(format!(
                            "The path '{}' must exist in the document to apply array updates.",
                            arr_path
                        ));
                    };
                    if s == "$[]" {
                        for i in 0..items.len() {
                            next.push(format!("{}.{}", pre, i));
                        }
                    } else {
                        let id = &s[2..s.len() - 1];
                        let Some(Bson::Document(entry)) = array_filters.get(id) else {
                            return Err(format!(
                                "The array filter for identifier '{}' was not found in 'arrayFilters'",
                                id
                            ));
                        };
                        for (i, item) in items.iter().enumerate() {
                            if crate::document::array_filter_matches(item, entry) {
                                next.push(format!("{}.{}", pre, i));
                            }
                        }
                    }
                }
            }
            other if other.starts_with('$') => {
                return Err(format!("unknown positional operator '{}'", other));
            }
            other => {
                for pre in &prefixes {
                    next.push(format!("{}.{}", pre, other));
                }
            }
        }
        prefixes = next;
    }
    Ok(prefixes
        .into_iter()
        .map(|p| p.trim_start_matches('.').to_string())
        .collect())
}

/// Numeric coercion for update spec fields (Int32/Int64/Double).
fn as_i64(v: &Bson) -> Option<i64> {
    match v {
        Bson::Int32(i) => Some(*i as i64),
        Bson::Int64(i) => Some(*i),
        Bson::Double(d) => Some(*d as i64),
        _ => None,
    }
}

/// $push spec pieces: elements, $slice, $sort spec, $position.
type PushSpec = (Vec<Bson>, Option<i64>, Option<Bson>, Option<i64>);

#[allow(clippy::type_complexity)]
fn parse_push_spec(val: &Bson) -> Result<PushSpec, UpdateError> {
    if let Bson::Document(d) = val {
        if let Some(each) = d.get("$each") {
            let Bson::Array(elements) = each else {
                // mongod names the type it found and puts a colon
                // after it (probed 9.0.9): "The argument to
                // $each in $push must be an array but it was of type:
                // int".
                return Err(UpdateError::Rejected(UpdateRefusal {
                    code: 2,
                    message: format!(
                        "The argument to $each in $push must be an array but it was of type: {}",
                        bson_type_name(each)
                    ),
                }));
            };
            for k in d.keys() {
                if !matches!(k.as_str(), "$each" | "$slice" | "$sort" | "$position") {
                    return Err(format!("Unrecognized clause in $push: {}", k).into());
                }
            }
            let slice = match d.get("$slice") {
                None => None,
                Some(v) => Some(as_i64(v).ok_or("$slice must be a number")?),
            };
            let sort = d.get("$sort").cloned();
            if let Some(Bson::Document(sd)) = &sort {
                for (k, v) in sd {
                    if !matches!(v, Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_)) {
                        return Err(UpdateError::Message(
                            "$sort direction values must be numbers".to_string(),
                        ));
                    }
                    let _ = k;
                }
            } else if let Some(v) = &sort {
                if as_i64(v).is_none() {
                    return Err(UpdateError::Message(
                        "$sort must be a number or a document of directions".to_string(),
                    ));
                }
            }
            let position = match d.get("$position") {
                None => None,
                Some(v) => Some(as_i64(v).ok_or("$position must be a number")?),
            };
            return Ok((elements.clone(), slice, sort, position));
        }
    }
    Ok((vec![val.clone()], None, None, None))
}

/// Sort pushed elements by a $sort spec (direction or per-field doc).
fn sort_pushed(elements: &mut [Bson], sort: &Bson) {
    match sort {
        Bson::Document(sd) => {
            let dirs: Vec<(String, bool)> = sd
                .iter()
                .map(|(k, v)| {
                    let desc = matches!(v, Bson::Int32(n) if *n < 0)
                        || matches!(v, Bson::Int64(n) if *n < 0)
                        || matches!(v, Bson::Double(n) if *n < 0.0);
                    (k.clone(), desc)
                })
                .collect();
            elements.sort_by(|a, b| {
                for (field, desc) in &dirs {
                    let ka = push_sort_key(a, field, *desc);
                    let kb = push_sort_key(b, field, *desc);
                    let mut ord = crate::document::cmp_values_total(&ka, &kb);
                    if *desc {
                        ord = ord.reverse();
                    }
                    if ord != std::cmp::Ordering::Equal {
                        return ord;
                    }
                }
                std::cmp::Ordering::Equal
            });
        }
        spec => {
            let Some(desc_i) = as_i64(spec) else { return };
            let desc = desc_i < 0;
            elements.sort_by(|a, b| {
                let mut ord = crate::document::cmp_values_total(a, b);
                if desc {
                    ord = ord.reverse();
                }
                ord
            });
        }
    }
}

/// One sort key for a pushed element: the path extreme (arrays sort by their
/// extreme element, like find sorts).
fn push_sort_key(element: &Bson, field: &str, desc: bool) -> Bson {
    let holder = match element {
        Bson::Document(d) => d.clone(),
        _ => Document::new(),
    };
    if matches!(element, Bson::Document(_)) {
        let mut candidates: Vec<&Bson> = Vec::new();
        for value in crate::document::get_path_values(&holder, field) {
            match value {
                Bson::Array(items) if !items.is_empty() => candidates.extend(items.iter()),
                Bson::Array(_) => candidates.push(&Bson::Null),
                other => candidates.push(other),
            }
        }
        if candidates.is_empty() {
            return Bson::Null;
        }
        let mut best = candidates[0];
        for c in &candidates[1..] {
            let gt = crate::document::cmp_values_total(c, best).is_gt();
            if (desc && gt) || (!desc && !gt) {
                best = c;
            }
        }
        return best.clone();
    }
    element.clone()
}

/// Does an element satisfy a $pull condition (equality, operator document,
/// or an element query document)?
fn pull_matches(element: &Bson, cond: &Bson) -> bool {
    match cond {
        Bson::Document(d) if crate::document::is_operator_doc(d) => {
            crate::document::value_matches(Some(element), cond)
        }
        Bson::Document(d) => match element {
            Bson::Document(ed) => crate::document::matches(ed, d),
            other => crate::document::bson_equal(other, cond),
        },
        other => crate::document::bson_equal(element, other),
    }
}

/// mongod's update-modifier numeric ladder (the widest numeric type of the
/// two operands wins): Int32 < Int64 < Double < Decimal128.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum UpdateNum {
    Int,
    Long,
    Double,
    Decimal,
}

fn update_num_kind(v: &Bson) -> Option<UpdateNum> {
    match v {
        Bson::Int32(_) => Some(UpdateNum::Int),
        Bson::Int64(_) => Some(UpdateNum::Long),
        Bson::Double(_) => Some(UpdateNum::Double),
        Bson::Decimal128(_) => Some(UpdateNum::Decimal),
        _ => None,
    }
}

/// mongod's rendering of the current value inside an update writeError:
/// `(NumberInt)1`, `(NumberLong)9223372036854775807`, `(NumberDouble)1.5`.
fn mongod_update_value(v: &Bson) -> String {
    match v {
        Bson::Int32(i) => format!("(NumberInt){i}"),
        Bson::Int64(i) => format!("(NumberLong){i}"),
        Bson::Double(d) => format!("(NumberDouble){d}"),
        Bson::Decimal128(raw) => {
            let view = crate::dec128::decode(raw);
            format!("(NumberDecimal){}", crate::dec128::dec_to_f64(&view))
        }
        other => format!("({other:?})"),
    }
}

/// mongod's shell-style rendering of a BSON value (the `{v: "x"}` in
/// "Cannot increment with non-numeric argument").
fn shell_bson(v: &Bson) -> String {
    match v {
        Bson::Document(d) => {
            let inner = d
                .iter()
                .map(|(k, val)| format!("{k}: {}", shell_value(val)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{{inner}}}")
        }
        other => shell_value(other),
    }
}

/// A value inside a shell-rendered document: mongod writes a nested
/// document as `{ a: 1 }` and a nested array as `[ 1, 2 ]`, with the
/// spaces inside the brackets (probed 9.0.9), while the
/// OUTER document is written without them (`{v: { a: 1 }}`).
fn shell_value(v: &Bson) -> String {
    match v {
        Bson::Document(d) => {
            let inner = d
                .iter()
                .map(|(k, val)| format!("{k}: {}", shell_value(val)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{ {inner} }}")
        }
        Bson::Array(a) => {
            let inner = a.iter().map(shell_value).collect::<Vec<_>>().join(", ");
            format!("[ {inner} ]")
        }
        Bson::String(s) => format!("\"{s}\""),
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        Bson::Double(d) => format!("{d}"),
        Bson::Decimal128(raw) => {
            let view = crate::dec128::decode(raw);
            format!("{}", crate::dec128::dec_to_f64(&view))
        }
        Bson::Boolean(b) => b.to_string(),
        Bson::Null => "null".into(),
        Bson::ObjectId(o) => format!("ObjectId('{}')", o.to_hex()),
        Bson::DateTime(d) => format!("ISODate(\"{}\")", d.to_chrono()),
        other => format!("{other:?}"),
    }
}

/// mongod's `_id` render inside the update writeError: plain scalars, a
/// quoted string, ObjectId('hex').
fn render_id(v: &Bson) -> String {
    match v {
        Bson::String(s) => format!("\"{s}\""),
        // A document or an array renders the way mongod renders it (the
        // `{_id: { a: 1 }}` of an update writeError, probed 9.0.9 and
        // 9.0.9), not the Rust debug shape.
        Bson::Document(_) | Bson::Array(_) => crate::collection::render_mongod_value(v),
        Bson::Int32(i) => i.to_string(),
        Bson::Int64(i) => i.to_string(),
        Bson::Boolean(b) => b.to_string(),
        Bson::Null => "null".into(),
        Bson::ObjectId(o) => format!("ObjectId('{}')", o.to_hex()),
        Bson::Double(f) => {
            if f.fract() == 0.0 && f.is_finite() && f.abs() < 1e15 {
                format!("{:.1}", f)
            } else {
                format!("{f}")
            }
        }
        other => format!("{other:?}"),
    }
}

/// mongod's writeError text for an overflowing Long `$inc`/`$mul`
/// (probed 9.0.9: code 2, "Plan executor error during update :: caused by
/// :: Failed to apply $inc operations to current value ..."). The
/// message travels BARE: the command that ran the write prefixes it.
fn update_overflow_err(op: &str, cur: &Bson, doc: &Document) -> UpdateRefusal {
    UpdateRefusal {
        code: 2,
        message: format!(
            "Failed to apply {op} operations to current value ({}) for document {{_id: {}}}",
            mongod_update_value(cur),
            render_id(doc.get("_id").unwrap_or(&Bson::Null)),
        ),
    }
}

/// mongod's writeError text for `$inc`/`$mul` against a non-numeric field
/// (probed 9.0.9: code 14, "Cannot apply $inc to a value of
/// non-numeric type. {_id: 1} has the field 'v' of non-numeric type
/// string"). The message names the field's LAST path segment, like
/// mongod, and the type it found by its BSON name. It travels BARE: the
/// command that ran the write prefixes it.
fn update_type_err(op: &str, cur: &Bson, field: &str, doc: &Document) -> UpdateRefusal {
    let leaf = field.rsplit('.').next().unwrap_or(field);
    UpdateRefusal {
        code: 14,
        message: format!(
            "Cannot apply {op} to a value of non-numeric type. {{_id: {}}} has the field '{leaf}' of non-numeric type {}",
            render_id(doc.get("_id").unwrap_or(&Bson::Null)),
            bson_type_name(cur),
        ),
    }
}

/// mongod's writeError text for a non-numeric `$inc`/`$mul` argument
/// (probed 9.0.9: code 14, "Cannot increment with non-numeric
/// argument: {v: \"x\"}").
fn update_arg_err(op: &str, spec: &Document) -> UpdateRefusal {
    let verb = if op == "$mul" {
        "multiply"
    } else {
        "increment"
    };
    UpdateRefusal {
        code: 14,
        message: format!(
            "Cannot {verb} with non-numeric argument: {}",
            shell_bson(&Bson::Document(spec.clone()))
        ),
    }
}

/// mongod's `$inc` (the in-place add on the stored element):
///  - a missing field takes the delta's own type and value,
///  - Int32 + Int32 stays an Int32 while it fits and becomes a Long,
///  - a Long that would overflow fails the write loudly (code 2),
///  - a double or decimal operand makes the result a double or decimal,
///  - a non-numeric field or a non-numeric delta fails the write (code 14).
fn inc_value(
    cur: Option<&Bson>,
    delta: &Bson,
    field: &str,
    spec: &Document,
    doc: &Document,
) -> Result<Bson, UpdateRefusal> {
    let Some(dk) = update_num_kind(delta) else {
        return Err(update_arg_err("$inc", spec));
    };
    let Some(cur) = cur else {
        // A missing field takes the delta's own type and value.
        return Ok(delta.clone());
    };
    let Some(ck) = update_num_kind(cur) else {
        return Err(update_type_err("$inc", cur, field, doc));
    };
    match ck.max(dk) {
        UpdateNum::Decimal => {
            let x = numeric_view(cur);
            let y = numeric_view(delta);
            crate::dec128::encode(&crate::dec128::dec_add(&x, &y))
                .map(Bson::Decimal128)
                .ok_or_else(|| UpdateRefusal {
                    code: 2,
                    message: "decimal $inc overflowed".to_string(),
                })
        }
        UpdateNum::Double => Ok(Bson::Double(
            crate::document::as_f64(cur).unwrap_or(0.0)
                + crate::document::as_f64(delta).unwrap_or(0.0),
        )),
        UpdateNum::Long => {
            let x = crate::document::as_i64_exact(cur).unwrap_or(0);
            let y = crate::document::as_i64_exact(delta).unwrap_or(0);
            match x.checked_add(y) {
                Some(r) => Ok(Bson::Int64(r)),
                // mongod never promotes an overflowing Long: the write fails.
                None => Err(update_overflow_err("$inc", cur, doc)),
            }
        }
        UpdateNum::Int => {
            let (Some(x), Some(y)) = (cur.as_i32(), delta.as_i32()) else {
                return Err(update_overflow_err("$inc", cur, doc));
            };
            match x.checked_add(y) {
                Some(r) => Ok(Bson::Int32(r)),
                None => Ok(Bson::Int64(x as i64 + y as i64)),
            }
        }
    }
}

/// mongod's `$mul`: same promotion rules as `$inc`; a missing field becomes
/// 0 of the factor's type (probed 9.0.9).
fn mul_value(
    cur: Option<&Bson>,
    factor: &Bson,
    field: &str,
    spec: &Document,
    doc: &Document,
) -> Result<Bson, UpdateRefusal> {
    let Some(fk) = update_num_kind(factor) else {
        return Err(update_arg_err("$mul", spec));
    };
    let Some(cur) = cur else {
        // A missing field becomes 0 of the factor's type.
        return Ok(match fk {
            UpdateNum::Int => Bson::Int32(0),
            UpdateNum::Long => Bson::Int64(0),
            UpdateNum::Double => Bson::Double(0.0),
            UpdateNum::Decimal => match crate::dec128::encode(&crate::dec128::view_of_int(0)) {
                Some(d) => Bson::Decimal128(d),
                None => Bson::Int32(0),
            },
        });
    };
    let Some(ck) = update_num_kind(cur) else {
        return Err(update_type_err("$mul", cur, field, doc));
    };
    match ck.max(fk) {
        UpdateNum::Decimal => {
            let x = numeric_view(cur);
            let y = numeric_view(factor);
            crate::dec128::encode(&crate::dec128::dec_mul(&x, &y))
                .map(Bson::Decimal128)
                .ok_or_else(|| UpdateRefusal {
                    code: 2,
                    message: "decimal $mul overflowed".to_string(),
                })
        }
        UpdateNum::Double => Ok(Bson::Double(
            crate::document::as_f64(cur).unwrap_or(0.0)
                * crate::document::as_f64(factor).unwrap_or(0.0),
        )),
        UpdateNum::Long => {
            let x = crate::document::as_i64_exact(cur).unwrap_or(0);
            let y = crate::document::as_i64_exact(factor).unwrap_or(0);
            match x.checked_mul(y) {
                Some(r) => Ok(Bson::Int64(r)),
                None => Err(update_overflow_err("$mul", cur, doc)),
            }
        }
        UpdateNum::Int => {
            let (Some(x), Some(y)) = (cur.as_i32(), factor.as_i32()) else {
                return Err(update_overflow_err("$mul", cur, doc));
            };
            match x.checked_mul(y) {
                Some(r) => Ok(Bson::Int32(r)),
                None => Ok(Bson::Int64(x as i64 * y as i64)),
            }
        }
    }
}

fn numeric_view(v: &Bson) -> crate::dec128::Dec128 {
    use crate::dec128::{decode, view_of_double, view_of_int};
    match v {
        Bson::Int32(i) => view_of_int(*i as i64),
        Bson::Int64(i) => view_of_int(*i),
        Bson::Double(d) => view_of_double(*d),
        Bson::Decimal128(d) => decode(d),
        _ => crate::dec128::view_of_int(0),
    }
}

/// True when the update reads the positional operator (`a.b.$`). The
/// positional element is resolved from the match, mongod knows it while
/// matching, so the map is only built when an update actually reads it.
fn update_uses_positional(update: &Document) -> bool {
    fn walk(doc: &Document) -> bool {
        doc.iter().any(|(k, v)| {
            k.split('.').any(|seg| seg == "$")
                || match v {
                    Bson::Document(d) => walk(d),
                    _ => false,
                }
        })
    }
    walk(update)
}

/// What an update statement computed for one record: the patched bytes
/// (mongod's mutable BSON) or the parsed document (the parsed path).
enum Planned {
    /// The record's bytes, with the changed element rewritten.
    Patched(Vec<u8>),
    /// The parsed document, still to be encoded, and whether the update
    /// changed the document at all (mongod counts a write that leaves the
    /// document as it was as no modification at all).
    Parsed(Document, bool),
}

/// A field the byte patch can rewrite: a top-level name. No dots (a nested
/// path), no `$` anywhere (the parsed path treats a path with a `$` in it
/// as a positional or array operator, `a.$`, `a.$[]`, `a$[e]`), no NUL
/// (it would break the record's cstring), and not the immutable `_id`.
fn plain_update_field(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('.')
        && !name.contains('$')
        && !name.contains('\0')
        && name != "_id"
}

/// The update as a patch of the record's bytes, mongod's mutable BSON.
///
/// The record's bytes are copied and only the element that changed is
/// re-encoded; the rest of the record is copied verbatim.
///
/// The patch applies when the update is a plain operator document whose
/// operators are `$set`, `$unset` or `$inc`, and every target is a
/// top-level field. Everything else, a replacement document, a pipeline,
/// a dotted path, an array operator, a positional operator, is `None`,
/// and the parsed path handles it.
fn patch_record(bytes: &[u8], update: &Document) -> Option<Vec<u8>> {
    let mut buf = bytes.to_vec();
    let mut patched = false;
    // The operators are applied in the order the update lists them, the
    // way the parsed path applies them.
    for (op, spec) in update {
        let inner = spec.as_document()?;
        match op.as_str() {
            "$set" => {
                for (field, value) in inner {
                    if !plain_update_field(field) {
                        return None;
                    }
                    let element = crate::raw::encode_element(field, value)?;
                    buf = crate::raw::patch_top_level(&buf, field, &element)?;
                    patched = true;
                }
            }
            "$unset" => {
                for field in inner.keys() {
                    if !plain_update_field(field) {
                        return None;
                    }
                    // A field that is not there is already unset.
                    if crate::raw::find_element(&buf, field).is_none() {
                        continue;
                    }
                    buf = crate::raw::remove_top_level(&buf, field)?;
                    patched = true;
                }
            }
            "$inc" => {
                for (field, delta) in inner {
                    if !plain_update_field(field) {
                        return None;
                    }
                    // The current value is read off the record's bytes, and
                    // the new one is computed by the same rules the parsed
                    // path uses. A rule the fast path cannot answer, a
                    // non-numeric value, an overflow, falls back to the
                    // parsed path, which raises the error.
                    let cur = crate::raw::find_element(&buf, field).and_then(|e| e.to_bson());
                    let out =
                        inc_value(cur.as_ref(), delta, field, inner, &Document::new()).ok()?;
                    let element = crate::raw::encode_element(field, &out)?;
                    buf = crate::raw::patch_top_level(&buf, field, &element)?;
                    patched = true;
                }
            }
            _ => return None,
        }
    }
    if patched {
        Some(buf)
    } else {
        None
    }
}

/// Apply an update document to a document, mongod's update operators, on
/// a parsed document. This is the parsed twin of the byte patch: the two
/// must agree, value for value and field for field.
/// The shape of mongod's refusal of a path that cannot be used.
#[derive(Clone, Copy)]
enum PathShape {
    /// A write that CREATES a field: "Cannot create field 'b' in
    /// element {a: 5}".
    Create,
    /// A write that READS a path: "cannot use the part (b) of (a.b) to
    /// traverse the element ({a: 5})".
    Traverse,
    /// A `$rename`'s source: "cannot use the part (a of a.b) to traverse
    /// the element ({a: 5})".
    Rename,
}

/// The element a path cannot traverse, and the leaf that could not be
/// created: the deepest element of the path that is not a document,
/// with the field it carries (probed on 9.0.9).
fn path_blocker(doc: &Document, path: &str) -> Option<(String, Bson, String)> {
    let parts: Vec<&str> = path.split('.').collect();
    let mut cur: &Document = doc;
    let mut i = 0usize;
    while i + 1 < parts.len() {
        let seg = parts[i];
        let next = parts[i + 1];
        match cur.get(seg) {
            None => return None,
            Some(Bson::Document(d)) => {
                cur = d;
                i += 1;
            }
            Some(Bson::Array(items)) => {
                let Ok(idx) = next.parse::<usize>() else {
                    // a NAMED part cannot index an array.
                    return Some((
                        seg.to_string(),
                        Bson::Array(items.clone()),
                        next.to_string(),
                    ));
                };
                match items.get(idx) {
                    None => return None,
                    Some(Bson::Document(d)) => {
                        cur = d;
                        i += 2;
                    }
                    Some(other) => {
                        // the element of an array is named by its index.
                        let leaf = parts.get(i + 2).map(|s| s.to_string());
                        return leaf.map(|leaf| (idx.to_string(), other.clone(), leaf));
                    }
                }
            }
            Some(other) => {
                return Some((seg.to_string(), other.clone(), next.to_string()));
            }
        }
    }
    None
}

/// mongod refuses a write whose path cannot be used, with code 28
/// (`PathNotViable`). The stored document decides: a path that runs into
/// a value that is not a document cannot be created (probed on 9.0.9 and
/// 9.0.9).
fn path_refusal(
    stored: Option<&Document>,
    current: &Document,
    path: &str,
    shape: PathShape,
) -> Option<UpdateRefusal> {
    let (field, value, leaf) = path_blocker(stored.unwrap_or(current), path)?;
    let mut element = Document::new();
    element.insert(field.clone(), value);
    let element = shell_bson(&Bson::Document(element));
    let message = match shape {
        PathShape::Create => format!("Cannot create field '{leaf}' in element {element}"),
        PathShape::Traverse => {
            format!("Cannot use the part ({leaf}) of ({path}) to traverse the element ({element})")
        }
        PathShape::Rename => {
            format!("cannot use the part ({field} of {path}) to traverse the element ({element})")
        }
    };
    Some(UpdateRefusal { code: 28, message })
}
/// The deepest update path the engine addresses, in dot-segments.
///
/// It matches the depth the writers below enforce; a deeper path is refused
/// by [`apply_update_doc`] rather than silently skipped.
const MAX_UPDATE_PATH_DEPTH: usize = 32;

pub fn apply_update_doc(
    doc: &mut Document,
    original: Option<&Document>,
    update: &Document,
    matched: &std::collections::HashMap<String, usize>,
    array_filters: &Document,
) -> Result<(), UpdateError> {
    for (key, value) in update {
        // A path deeper than the writers below can address used to be
        // DROPPED in silence: `$set`/`$inc` bail out past 32 segments and the
        // update still answered success, which is data loss wearing the mask
        // of a no-op. It is refused instead, naming the path.
        if let Bson::Document(inner) = value {
            for path in inner.keys() {
                if !path.starts_with('$') && path.split('.').count() > MAX_UPDATE_PATH_DEPTH {
                    return Err(UpdateError::Rejected(UpdateRefusal {
                        code: 2,
                        message: format!(
                            "the update path {path} has more than {MAX_UPDATE_PATH_DEPTH} segments, which is more than the document can hold"
                        ),
                    }));
                }
            }
        }
        match key.as_str() {
            "$set" => {
                if let Bson::Document(inner) = value {
                    for (path, val) in inner {
                        for target in expand_update_path(doc, path, matched, array_filters)? {
                            if let Some(refusal) =
                                path_refusal(original, doc, &target, PathShape::Create)
                            {
                                return Err(UpdateError::Refused(refusal));
                            }
                            set_nested(doc, &target, val.clone());
                        }
                    }
                }
            }
            "$unset" => {
                if let Bson::Document(inner) = value {
                    for path in inner.keys() {
                        for target in expand_update_path(doc, path, matched, array_filters)? {
                            unset_nested(doc, &target);
                        }
                    }
                }
            }
            "$inc" => {
                if let Bson::Document(inner) = value {
                    for (path, val) in inner {
                        for target in expand_update_path(doc, path, matched, array_filters)? {
                            if let Some(refusal) =
                                path_refusal(original, doc, &target, PathShape::Create)
                            {
                                return Err(UpdateError::Refused(refusal));
                            }
                            if target.split('.').count() > 32 {
                                continue;
                            }
                            let path = &target;
                            let cur = get_update_path(doc, path).cloned();
                            let out = inc_value(cur.as_ref(), val, path, inner, doc)?;
                            set_nested(doc, path, out);
                        }
                    }
                }
            }
            "$push" | "$addToSet" => {
                if let Bson::Document(inner) = value {
                    for (path, val) in inner {
                        let (elements, slice, sort, position) = if key == "$push" {
                            parse_push_spec(val)?
                        } else {
                            // $addToSet accepts { $each: [...] }; other
                            // clauses are not part of its spec.
                            match val {
                                Bson::Document(d) if d.contains_key("$each") => {
                                    let each = d.get("$each").cloned().unwrap_or(Bson::Null);
                                    let Some(elements) = each.as_array() else {
                                        // mongod refuses an $addToSet
                                        // whose $each is not an array
                                        // with code 14 and its own
                                        // wording (probed 9.0.9 and
                                        // 9.0.9).
                                        return Err(UpdateError::Rejected(UpdateRefusal {
                                            code: 14,
                                            message: format!(
                                                "The argument to $each in $addToSet must be an array but it was of type {}",
                                                bson_type_name(&each)
                                            ),
                                        }));
                                    };
                                    (elements.clone(), None, None, None)
                                }
                                other => (vec![other.clone()], None, None, None),
                            }
                        };
                        for target in expand_update_path(doc, path, matched, array_filters)? {
                            if let Some(refusal) =
                                path_refusal(original, doc, &target, PathShape::Create)
                            {
                                return Err(UpdateError::Refused(refusal));
                            }
                            if target.split('.').count() > 32 {
                                continue;
                            }
                            let cur = get_update_path(doc, &target).cloned();
                            let mut arr = match cur {
                                None => Vec::new(),
                                Some(Bson::Array(a)) => a,
                                Some(other) => {
                                    // mongod refuses an array operator
                                    // against a field that is not an
                                    // array, and its two sentences
                                    // differ (probed 9.0.9):
                                    //  * $push names the WHOLE path and
                                    //    prints the document the write
                                    //    refused,
                                    //  * $addToSet names the LAST
                                    //    segment and prints no
                                    //    document.
                                    let word = bson_type_name(&other);
                                    let message = if key == "$addToSet" {
                                        let leaf = target.rsplit('.').next().unwrap_or(&target);
                                        format!(
                                            "Cannot apply $addToSet to non-array field. Field named '{leaf}' has non-array type {word}"
                                        )
                                    } else {
                                        format!(
                                            "The field '{target}' must be an array but is of type {word} in document {{_id: {}}}",
                                            render_id(doc.get("_id").unwrap_or(&Bson::Null))
                                        )
                                    };
                                    return Err(UpdateError::Refused(UpdateRefusal {
                                        code: 2,
                                        message,
                                    }));
                                }
                            };
                            if key == "$push" {
                                let at = position
                                    .map(|p| {
                                        if p < 0 {
                                            (arr.len() as i64 + p).max(0) as usize
                                        } else {
                                            (p as usize).min(arr.len())
                                        }
                                    })
                                    .unwrap_or(arr.len());
                                let at = at.min(arr.len());
                                for (i, e) in elements.iter().enumerate() {
                                    arr.insert(at + i, e.clone());
                                }
                                if let Some(spec) = &sort {
                                    sort_pushed(&mut arr, spec);
                                }
                                if let Some(n) = slice {
                                    if n >= 0 {
                                        arr.truncate(n as usize);
                                    } else {
                                        let keep = (-n) as usize;
                                        if arr.len() > keep {
                                            arr.drain(..arr.len() - keep);
                                        }
                                    }
                                }
                            } else {
                                for e in &elements {
                                    let dup = arr.iter().any(|x| crate::document::bson_equal(x, e));
                                    if !dup && arr.len() < 100_000 {
                                        arr.push(e.clone());
                                    }
                                }
                            }
                            set_nested(doc, &target, Bson::Array(arr));
                        }
                    }
                }
            }
            "$pull" => {
                if let Bson::Document(inner) = value {
                    for (path, val) in inner {
                        // mongod parses the condition before it pulls
                        // anything, and refuses an operator it does
                        // not know (probed 9.0.9): "unknown
                        // top level operator: $bogus. If you have a
                        // field name that starts with a '$' symbol,
                        // consider using $getField or $setField."
                        if let Bson::Document(cond) = val {
                            if crate::document::is_operator_doc(cond) {
                                crate::document::validate_match_expression(cond).map_err(|m| {
                                    UpdateError::Rejected(UpdateRefusal {
                                        code: 2,
                                        message: m,
                                    })
                                })?;
                            }
                        }
                        for target in expand_update_path(doc, path, matched, array_filters)? {
                            if let Some(refusal) =
                                path_refusal(original, doc, &target, PathShape::Traverse)
                            {
                                return Err(UpdateError::Refused(refusal));
                            }
                            match get_update_path(doc, &target).cloned() {
                                Some(Bson::Array(a)) => {
                                    let kept: Vec<Bson> =
                                        a.into_iter().filter(|e| !pull_matches(e, val)).collect();
                                    set_nested(doc, &target, Bson::Array(kept));
                                }
                                // mongod refuses a `$pull` against a
                                // field that is not an array (probed 9.0.9
                                // and 9.0.9: code 2).
                                Some(_) => {
                                    return Err(UpdateError::Refused(UpdateRefusal {
                                        code: 2,
                                        message: "Cannot apply $pull to a non-array value"
                                            .to_string(),
                                    }));
                                }
                                None => {}
                            }
                        }
                    }
                }
            }
            "$pullAll" => {
                if let Bson::Document(inner) = value {
                    for (path, val) in inner {
                        let Some(ban) = val.as_array() else {
                            // The refusal of a $pullAll whose argument
                            // is not an array is raised by the update's
                            // PARSER (see document::validate_update).
                            return Err(UpdateError::Message(
                                "$pullAll requires an array".to_string(),
                            ));
                        };
                        for target in expand_update_path(doc, path, matched, array_filters)? {
                            if let Some(refusal) =
                                path_refusal(original, doc, &target, PathShape::Traverse)
                            {
                                return Err(UpdateError::Refused(refusal));
                            }
                            match get_update_path(doc, &target).cloned() {
                                Some(Bson::Array(a)) => {
                                    let kept: Vec<Bson> = a
                                        .into_iter()
                                        .filter(|e| {
                                            !ban.iter().any(|b| crate::document::bson_equal(b, e))
                                        })
                                        .collect();
                                    set_nested(doc, &target, Bson::Array(kept));
                                }
                                // mongod refuses a `$pullAll` against a
                                // field that is not an array (probed 9.0.9
                                // and 9.0.9: code 2).
                                Some(_) => {
                                    return Err(UpdateError::Refused(UpdateRefusal {
                                        code: 2,
                                        message: "Cannot apply $pull to a non-array value"
                                            .to_string(),
                                    }));
                                }
                                None => {}
                            }
                        }
                    }
                }
            }
            "$min" | "$max" => {
                if let Bson::Document(inner) = value {
                    for (path, val) in inner {
                        for target in expand_update_path(doc, path, matched, array_filters)? {
                            if let Some(refusal) =
                                path_refusal(original, doc, &target, PathShape::Create)
                            {
                                return Err(UpdateError::Refused(refusal));
                            }
                            match get_update_path(doc, &target).cloned() {
                                Some(cur) => {
                                    let cmp = crate::document::cmp_values(&cur, val);
                                    let should = cmp
                                        .map(|o| {
                                            if key == "$max" {
                                                o == std::cmp::Ordering::Less
                                            } else {
                                                o == std::cmp::Ordering::Greater
                                            }
                                        })
                                        .unwrap_or(false);
                                    if should {
                                        set_nested(doc, &target, val.clone());
                                    }
                                }
                                None => {
                                    set_nested(doc, &target, val.clone());
                                }
                            }
                        }
                    }
                }
            }
            "$mul" => {
                if let Bson::Document(inner) = value {
                    for (path, val) in inner {
                        for target in expand_update_path(doc, path, matched, array_filters)? {
                            if let Some(refusal) =
                                path_refusal(original, doc, &target, PathShape::Create)
                            {
                                return Err(UpdateError::Refused(refusal));
                            }
                            let path = &target;
                            let cur = get_update_path(doc, path).cloned();
                            let out = mul_value(cur.as_ref(), val, path, inner, doc)?;
                            set_nested(doc, path, out);
                        }
                    }
                }
            }
            "$rename" => {
                if let Bson::Document(inner) = value {
                    for (from, to) in inner {
                        if let Some(refusal) = path_refusal(original, doc, &from, PathShape::Rename)
                        {
                            return Err(UpdateError::Refused(refusal));
                        }
                        let Bson::String(to) = to else {
                            // The refusal of a $rename whose target is
                            // not a string is raised by the update's
                            // PARSER (see document::validate_update).
                            continue;
                        };
                        if let Some(refusal) = path_refusal(original, doc, to, PathShape::Create) {
                            return Err(UpdateError::Refused(refusal));
                        }
                        if let Some(v) = take_nested(doc, from) {
                            set_nested(doc, to, v);
                        }
                    }
                }
            }
            "$currentDate" => {
                if let Bson::Document(inner) = value {
                    let entries: Vec<(String, Bson)> =
                        inner.iter().map(|(p, v)| (p.clone(), v.clone())).collect();
                    for (orig_path, spec) in &entries {
                        // mongod refuses a $currentDate whose value is
                        // neither a boolean nor a $type expression
                        // (probed 9.0.9): "int is not valid
                        // type for $currentDate. Please use a boolean
                        // ('true') or a $type expression ({$type:
                        // 'timestamp/date'})."
                        let is_type_expression = matches!(
                            spec,
                            Bson::Document(d) if d.contains_key("$type")
                        );
                        if !matches!(spec, Bson::Boolean(_)) && !is_type_expression {
                            return Err(UpdateError::Rejected(UpdateRefusal {
                                code: 2,
                                message: format!(
                                    "{} is not valid type for $currentDate. Please use a boolean ('true') or a $type expression ({{$type: 'timestamp/date'}}).",
                                    bson_type_name(spec)
                                ),
                            }));
                        }
                        for path in expand_update_path(doc, orig_path, matched, array_filters)? {
                            if let Some(refusal) =
                                path_refusal(original, doc, &path, PathShape::Create)
                            {
                                return Err(UpdateError::Refused(refusal));
                            }
                            let timestamp = matches!(
                                spec,
                                Bson::Document(d)
                                    if d.get("$type")
                                        .and_then(|v| v.as_str())
                                        == Some("timestamp")
                            );
                            let now = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_millis() as i64)
                                .unwrap_or(0);
                            let v = if timestamp {
                                Bson::Timestamp(bson::Timestamp {
                                    time: (now / 1000) as u32,
                                    increment: 0,
                                })
                            } else {
                                Bson::DateTime(bson::DateTime::from_millis(now))
                            };
                            set_nested(doc, &path, v);
                        }
                    }
                }
            }
            "$pop" => {
                if let Bson::Document(inner) = value {
                    for (path, dir) in inner {
                        if let Some(refusal) =
                            path_refusal(original, doc, &path, PathShape::Traverse)
                        {
                            return Err(UpdateError::Refused(refusal));
                        }
                        // The refusal of a $pop whose direction is not
                        // 1 or -1 is raised by the update's PARSER
                        // (see document::validate_update).
                        match get_update_path(doc, path).cloned() {
                            Some(Bson::Array(mut arr)) => {
                                let front = matches!(dir, Bson::Int32(-1) | Bson::Int64(-1));
                                if !arr.is_empty() {
                                    if front {
                                        arr.remove(0);
                                    } else {
                                        arr.pop();
                                    }
                                }
                                set_nested(doc, path, Bson::Array(arr));
                            }
                            // mongod refuses a `$pop` against a field
                            // that is not an array (probed 9.0.9 and
                            // 9.0.9: code 14).
                            Some(other) => {
                                return Err(UpdateError::Refused(UpdateRefusal {
                                    code: 14,
                                    message: format!(
                                        "Path '{path}' contains an element of non-array type '{}'",
                                        bson_type_name(&other)
                                    ),
                                }));
                            }
                            None => {}
                        }
                    }
                }
            }
            "$bit" => {
                if let Bson::Document(inner) = value {
                    for (path, spec) in inner {
                        if let Some(refusal) = path_refusal(original, doc, &path, PathShape::Create)
                        {
                            return Err(UpdateError::Refused(refusal));
                        }
                        let cur = get_update_path(doc, path).cloned();
                        let Bson::Document(spec) = spec else {
                            // mongod refuses a $bit whose value is not
                            // an embedded document, and names the type
                            // of the field it found (probed 9.0.9 and
                            // 9.0.9).
                            return Err(UpdateError::Rejected(UpdateRefusal {
                                code: 2,
                                message: format!(
                                    "The $bit modifier is not compatible with a {}. You must pass in an embedded document: {{$bit: {{field: {{and/or/xor: #}}}}",
                                    bson_type_name(cur.as_ref().unwrap_or(&Bson::Null))
                                ),
                            }));
                        };
                        let Some((op_name, arg)) = spec.iter().next() else {
                            continue;
                        };
                        if !matches!(arg, Bson::Int32(_) | Bson::Int64(_)) {
                            // mongod refuses a $bit whose argument is
                            // not an integer (probed 9.0.9).
                            return Err(UpdateError::Rejected(UpdateRefusal {
                                code: 2,
                                message: format!(
                                    "The $bit modifier field must be an Integer(32/64 bit); a '{}' is not supported here: {}",
                                    bson_type_name(arg),
                                    shell_bson(&Bson::Document(spec.clone()))
                                ),
                            }));
                        }
                        let op = op_name.as_str();
                        let cur = get_update_path(doc, path)
                            .cloned()
                            .unwrap_or(Bson::Int64(0));
                        let out = match (&cur, arg) {
                            (Bson::Int32(c), Bson::Int32(v)) => Bson::Int32(match op {
                                "and" => c & v,
                                "or" => c | v,
                                "xor" => c ^ v,
                                _ => *c,
                            }),
                            _ => {
                                let c = cur.as_i64().unwrap_or(0);
                                let v = arg.as_i64().unwrap_or(0);
                                Bson::Int64(match op {
                                    "and" => c & v,
                                    "or" => c | v,
                                    "xor" => c ^ v,
                                    _ => c,
                                })
                            }
                        };
                        set_nested(doc, path, out);
                    }
                }
            }
            // Only meaningful for upserts; handled by `upsert_document`.
            "$setOnInsert" => {}
            _ if key.starts_with('$') => {}
            _ => {
                set_nested(doc, key, value.clone());
            }
        }
    }
    Ok(())
}

/// Build the document an upsert inserts: equality clauses from the filter seed
/// the new document, then update operators apply, then `$setOnInsert`.
/// The stages mongod allows in an update pipeline (`u: [...]`).
///
/// mongod's list: `$addFields`/`$set`, `$project`/`$unset`, `$replaceRoot`/
/// `$replaceWith`. Anything else fails with "Unrecognized pipeline stage
/// name" (code 40324).
const UPDATE_PIPELINE_STAGES: &[&str] = &[
    "$set",
    "$addFields",
    "$project",
    "$unset",
    "$replaceRoot",
    "$replaceWith",
];

/// Apply an update pipeline to one document.
///
/// The pipeline runs against the document as it stands, exactly like
/// mongod's update pipeline: each stage sees the output of the previous one.
pub fn apply_update_pipeline(
    doc: &mut Document,
    original: Option<&Document>,
    stages: &[Document],
) -> Result<bool, EngineError> {
    let original_id = doc.get("_id").cloned();
    apply_update_pipeline_inner(doc, stages).map_err(EngineError::InvalidQuery)?;
    // mongod compares the pipeline OUTPUT with the document it started
    // from: a pipeline that leaves the document as it was changed nothing,
    // and the write is not a modification. The comparison is made against
    // the output, BEFORE the original `_id` is put back (mongod compares
    // the output and restores the `_id` afterwards).
    let changed = match original {
        Some(before) => !crate::document::documents_equal_unordered(before, doc),
        None => true,
    };
    // mongod's rule (ObjectReplaceExecutor): a result that omits `_id` KEEPS
    // the original one; a result that CHANGES it fails as an immutable-field
    // violation.
    match (&original_id, doc.get("_id")) {
        (Some(before), Some(after)) => {
            // The pipeline's `_id` is compared with the one it started
            // from the way mongod compares an update's output with the
            // document it started from (see `idguard::check_pipeline`).
            idguard::check_pipeline(Some(before), Some(after))?;
        }
        (Some(before), None) => {
            // mongod puts the `_id` back at the FRONT of the record: the
            // record layout keeps the `_id` first.
            let mut restored = Document::new();
            restored.insert("_id".to_string(), before.clone());
            for (k, v) in doc.iter() {
                restored.insert(k.clone(), v.clone());
            }
            *doc = restored;
        }
        _ => {}
    }
    Ok(changed)
}

/// The pipeline stages themselves, without the `_id` check.
fn apply_update_pipeline_inner(doc: &mut Document, stages: &[Document]) -> Result<(), String> {
    for stage in stages {
        let Some((name, spec)) = stage.iter().next() else {
            return Err("Unrecognized pipeline stage name: ''".to_string());
        };
        if !UPDATE_PIPELINE_STAGES.contains(&name.as_str()) {
            return Err(format!("Unrecognized pipeline stage name: '{name}'"));
        }
        match name.as_str() {
            "$set" | "$addFields" => {
                let Bson::Document(fields) = spec else {
                    return Err(format!(
                        "{name} specification must be an object, not a {}",
                        bson_type_name(spec)
                    ));
                };
                for (path, expr) in fields {
                    let value = crate::expression::eval_expression(doc, expr)?;
                    // mongod's update pipeline MERGES a document value
                    // into the field it writes (probed 9.0.9:
                    // `$set: {x: {z: 9}}` over `{x: {a: 1}}` leaves
                    // `{x: {a: 1, z: 9}}`), where the classic update
                    // REPLACES it.
                    set_nested_merged(doc, path, value);
                }
            }
            "$unset" => {
                // mongod's $unset in an update pipeline takes a field name or
                // an array of names.
                let paths: Vec<String> = match spec {
                    Bson::String(s) => vec![s.clone()],
                    Bson::Array(items) => items
                        .iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect(),
                    other => {
                        return Err(format!(
                            "$unset specification must be a string or array of strings, not a {}",
                            bson_type_name(other)
                        ));
                    }
                };
                for path in paths {
                    unset_nested(doc, &path);
                }
            }
            "$project" => {
                let Bson::Document(fields) = spec else {
                    return Err(format!(
                        "$project specification must be an object, not a {}",
                        bson_type_name(spec)
                    ));
                };
                // Projection semantics: the result keeps the included
                // fields and the computed ones; everything else is dropped.
                // `_id` is included unless explicitly excluded, like every
                // projection in mongod.
                let mut projected = Document::new();
                let mut includes: Vec<String> = Vec::new();
                let mut id_excluded = false;
                for (field, value) in fields {
                    match value {
                        Bson::Int32(1) | Bson::Int64(1) | Bson::Boolean(true) => {
                            includes.push(field.clone());
                        }
                        Bson::Int32(0) | Bson::Int64(0) | Bson::Boolean(false) => {
                            if field == "_id" {
                                id_excluded = true;
                            }
                        }
                        expr => {
                            let computed = crate::expression::eval_expression(doc, expr)?;
                            projected.insert(field.clone(), computed);
                        }
                    }
                }
                for field in includes {
                    if let Some(v) = crate::document::get_nested(doc, &field).cloned() {
                        set_nested(&mut projected, &field, v);
                    }
                }
                if !id_excluded {
                    if let Some(id) = doc.get("_id").cloned() {
                        projected.insert("_id".to_string(), id);
                    }
                }
                // A computed field may depend on an included one; the
                // expression was evaluated against the source document, so
                // the values are already final.
                *doc = projected;
            }
            "$replaceRoot" | "$replaceWith" => {
                let root = match spec {
                    Bson::Document(d) => d
                        .get("newRoot")
                        .cloned()
                        .ok_or_else(|| format!("{name} requires a 'newRoot' field"))?,
                    other => other.clone(),
                };
                let value = crate::expression::eval_expression(doc, &root)?;
                let Bson::Document(new_doc) = value else {
                    return Err(format!(
                        "{name} expression must evaluate to an object, not a {}",
                        bson_type_name(&value)
                    ));
                };
                *doc = new_doc;
            }
            _ => unreachable!("stage name checked above"),
        }
    }
    Ok(())
}

/// mongod's BSON type name for an error message.
fn bson_type_name(v: &Bson) -> &'static str {
    match v {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::Binary(_) => "binData",
        Bson::Undefined => "undefined",
        Bson::ObjectId(_) => "objectId",
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        Bson::Null => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::Int32(_) => "int",
        Bson::Timestamp(_) => "timestamp",
        Bson::Int64(_) => "long",
        Bson::Decimal128(_) => "decimal",
        Bson::Symbol(_) => "symbol",
        Bson::JavaScriptCodeWithScope(_) => "javascriptWithScope",
        Bson::JavaScriptCode(_) => "javascript",
        Bson::DbPointer(_) => "dbPointer",
        Bson::MinKey => "minKey",
        Bson::MaxKey => "maxKey",
    }
}

/// The document a pipeline upsert starts from: the filter's equality
/// fields, like mongod's upsert base document.
fn upsert_base_document(filter: &Document) -> Document {
    let mut b = Document::new();
    for (path, val) in filter {
        if path.starts_with('$') || path.contains('\0') {
            continue;
        }
        let is_operator = matches!(val, Bson::Document(d) if d.keys().any(|k| k.starts_with('$')));
        if !is_operator {
            set_nested(&mut b, path, val.clone());
        }
    }
    b
}

fn upsert_document(filter: &Document, update: &Document) -> Result<Document, EngineError> {
    let is_replacement = !update.keys().any(|k| k.starts_with('$'));
    // The filter's `_id`, when it is an equality and not an operator.
    let filter_id = filter.get("_id").filter(
        |value| !matches!(value, Bson::Document(d) if d.keys().any(|k| k.starts_with('$'))),
    );
    let mut base = if is_replacement {
        let base = update.clone();
        // The replacement's `_id` against the filter's: a replacement
        // that carries a different key is refused (probed 9.0.9 and
        // 9.0.9), and the value it carries is the one that is stored.
        if let Some(new_id) = base.get("_id") {
            idguard::check_upsert_value(filter_id, new_id, false)?;
        }
        base
    } else {
        let mut b = Document::new();
        for (path, val) in filter {
            if path.starts_with('$') || path.contains('\0') {
                continue;
            }
            let is_operator = matches!(val, Bson::Document(d)
                if d.keys().any(|k| k.starts_with('$')));
            if !is_operator {
                set_nested(&mut b, path, val.clone());
            }
        }
        let on_insert = update.get("$setOnInsert").cloned();
        let empty_matched = std::collections::HashMap::new();
        let empty_filters = Document::new();
        apply_update_doc(&mut b, None, update, &empty_matched, &empty_filters)
            .map_err(EngineError::from)?;
        if let Some(Bson::Document(d)) = on_insert {
            for (path, val) in &d {
                set_nested(&mut b, path, val.clone());
            }
        }
        // The `_id` the update wrote against the filter's `_id`: the
        // operator path compares them EXACTLY (probed 9.0.9:
        // a filter `{_id: 1}` with a `$set: {_id: 1.0}` is refused).
        if let Some(id) = b.get("_id") {
            idguard::check_upsert_exact(filter_id, id)?;
        }
        b
    };
    // The filter's `_id` when the update did not write one.
    if !base.contains_key("_id") {
        if let Some(id) = filter_id {
            base.insert("_id", id.clone());
        }
    }
    Ok(base)
}

/// Remove a dotted path and return the removed value (used by `$rename`).
fn take_nested(doc: &mut Document, path: &str) -> Option<Bson> {
    if !path.contains('.') {
        return doc.remove(path);
    }
    let parts: Vec<&str> = path.split('.').collect();
    take_nested_rec(doc, &parts)
}

fn take_nested_rec(doc: &mut Document, parts: &[&str]) -> Option<Bson> {
    if parts.is_empty() {
        return None;
    }
    if parts.len() == 1 {
        return doc.remove(parts[0]);
    }
    if let Some(Bson::Document(inner)) = doc.get_mut(parts[0]) {
        return take_nested_rec(inner, &parts[1..]);
    }
    None
}

/// mongod's update pipeline `$set`/`$addFields`: a DOCUMENT value is
/// MERGED into the value the field holds, not written over it (probed
/// 9.0.9). The merge is deep: a document that meets a
/// document is merged field by field, and a document that meets
/// anything else replaces it.
fn set_nested_merged(doc: &mut Document, path: &str, val: Bson) {
    if let Bson::Document(new_doc) = &val {
        if let Some(Bson::Document(old)) = get_update_path(doc, path).cloned() {
            let merged = merge_documents(&old, new_doc);
            set_nested(doc, path, Bson::Document(merged));
            return;
        }
    }
    set_nested(doc, path, val);
}

/// The deep merge of two documents: the fields of `new` win, the fields
/// only `old` has are kept, and the order is `old`'s.
fn merge_documents(old: &Document, new: &Document) -> Document {
    let mut out = old.clone();
    for (key, value) in new {
        let merged = match (out.get(key), value) {
            (Some(Bson::Document(o)), Bson::Document(n)) => Bson::Document(merge_documents(o, n)),
            _ => value.clone(),
        };
        out.insert(key.clone(), merged);
    }
    out
}

fn set_nested(doc: &mut Document, path: &str, val: Bson) {
    if path.split('.').count() > 32 {
        return;
    }
    if !path.contains('.') {
        doc.insert(path, val);
        return;
    }
    let parts: Vec<&str> = path.split('.').collect();
    let head = parts[0].to_string();
    if parts.len() == 1 {
        doc.insert(head, val);
        return;
    }
    let entry = doc
        .entry(head)
        .or_insert_with(|| Bson::Document(Document::new()));
    set_nested_rec(entry, &parts[1..], val);
}

/// Write `val` at `parts` below `target`. A numeric segment indexes into an
/// array that is ALREADY there (null-padding it like MongoDB's
/// `$set: {"a.5": v}`); a container the write has to create is always a
/// document, so a numeric segment is a field name there (probed 9.0.9:
/// `$set {"nested.x.inner.0": 7}` on a document with no `inner` stores
/// `inner: {"0": 7}`, not `inner: [7]`). A non-container the path must
/// traverse is replaced by the required container shape.
fn set_nested_rec(target: &mut Bson, parts: &[&str], val: Bson) {
    if parts.is_empty() || parts.len() > 32 {
        return;
    }
    let head = parts[0];
    if let Ok(idx) = head.parse::<usize>() {
        if matches!(target, Bson::Array(_)) {
            let Bson::Array(items) = target else { return };
            if idx >= items.len() {
                items.resize(idx + 1, Bson::Null);
            }
            if parts.len() == 1 {
                items[idx] = val;
            } else {
                set_nested_rec(&mut items[idx], &parts[1..], val);
            }
            return;
        }
    }
    if !matches!(target, Bson::Document(_)) {
        *target = Bson::Document(Document::new());
    }
    let Bson::Document(inner) = target else {
        return;
    };
    if parts.len() == 1 {
        inner.insert(head, val);
        return;
    }
    let entry = inner
        .entry(head.to_string())
        .or_insert_with(|| Bson::Document(Document::new()));
    set_nested_rec(entry, &parts[1..], val);
}

fn unset_nested(doc: &mut Document, path: &str) {
    if !path.contains('.') {
        doc.remove(path);
        return;
    }
    let parts: Vec<&str> = path.split('.').collect();
    unset_nested_rec(doc, &parts);
}

fn unset_nested_rec(doc: &mut Document, parts: &[&str]) {
    if parts.len() == 1 {
        doc.remove(parts[0]);
        return;
    }
    let Some(entry) = doc.get_mut(parts[0]) else {
        return;
    };
    unset_value(entry, &parts[1..]);
}

/// Unset `parts` below `value`. A numeric segment nulls that array slot
/// (MongoDB keeps array length on `$unset`); a named segment after an array
/// removes the field from every document element.
fn unset_value(value: &mut Bson, parts: &[&str]) {
    if parts.is_empty() {
        return;
    }
    match value {
        Bson::Document(d) => {
            if parts.len() == 1 {
                d.remove(parts[0]);
            } else if let Some(entry) = d.get_mut(parts[0]) {
                unset_value(entry, &parts[1..]);
            }
        }
        Bson::Array(items) => {
            if let Ok(idx) = parts[0].parse::<usize>() {
                if let Some(item) = items.get_mut(idx) {
                    if parts.len() == 1 {
                        *item = Bson::Null;
                    } else {
                        unset_value(item, &parts[1..]);
                    }
                }
            } else {
                for item in items.iter_mut() {
                    if matches!(item, Bson::Document(_)) {
                        unset_value(item, parts);
                    }
                }
            }
        }
        _ => {}
    }
}

/// The per-document filter check honoring a query collation: collated
/// queries match through `matches_collated`, simple queries keep the plain
/// matcher.
/// The value of a top-level `_id` equality filter (`{_id: v}` or
/// `{_id: {$eq: v}}`). Every collection answers this through the implicit
/// primary key, so update and delete never need a scan for it.
fn id_equality(filter: &Document) -> Option<&Bson> {
    if filter.len() != 1 {
        return None;
    }
    let value = filter.get("_id")?;
    if let Bson::Document(d) = value {
        if d.len() == 1 && d.contains_key("$eq") {
            return d.get("$eq");
        }
        if d.keys().any(|k| k.starts_with('$')) {
            return None; // $in/$ne/$gt/... are not an equality lookup
        }
    }
    Some(value)
}

fn filter_matches(doc: &Document, filter: &Document, coll: Option<&MongodCollator>) -> bool {
    match coll {
        Some(c) => crate::document::matches_collated(doc, filter, Some(c)),
        None => matches(doc, filter),
    }
}

/// The same filter match, over a stored record's bytes.
///
/// mongod's matcher reads the stored record, the `BSONObj` the scan hands
/// it, and never builds a document object graph to answer a predicate.
/// The byte matcher answers the same predicates over the same bytes, and
/// falls back to the parsed matcher for the few that need the whole
/// document at once.
///
/// A deleted record never needs to be materialized: the matcher reads the
/// bytes, the record is freed, and no parsed copy is ever built.
fn filter_matches_bytes(bytes: &[u8], filter: &Document, coll: Option<&MongodCollator>) -> bool {
    match coll {
        Some(c) => crate::document::matches_raw_collated(bytes, filter, Some(c)),
        None => crate::document::matches_raw(bytes, filter),
    }
}

pub fn validate_db_name(name: &str) -> Result<(), EngineError> {
    if name.is_empty() || name.len() > 64 {
        return Err(EngineError::InvalidName("length 1..64".into()));
    }
    if name.contains('$')
        || name.contains('.')
        || name.contains("..")
        || name.starts_with('-')
        || name.starts_with('.')
    {
        return Err(EngineError::InvalidName(name.into()));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(EngineError::InvalidName(name.into()));
    }
    Ok(())
}

pub fn validate_coll_name(name: &str) -> Result<(), EngineError> {
    if name.is_empty() || name.len() > 120 {
        return Err(EngineError::InvalidName("collection length".into()));
    }
    if name.starts_with('$') || name.contains('\0') {
        return Err(EngineError::InvalidName(name.into()));
    }
    Ok(())
}

pub fn is_system_db(name: &str) -> bool {
    matches!(name, "admin" | "local" | "config")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The per-record length the insert path charges to `check_insert_memory`
    /// and stores in the batch must be the length `bson::to_vec` produces:
    /// it is measured by walking the document, not by serializing it.
    #[test]
    fn the_memory_estimate_matches_the_serialized_length() {
        let shapes = vec![
            doc! { "_id": 1_i32 },
            doc! { "_id": "a", "x": 1_i32 },
            doc! { "_id": "a", "s": "héllo".to_string() },
            doc! { "_id": 2_i32, "nested": { "a": 1_i32, "b": [1_i32, 2_i32, 3_i32] } },
            doc! { "_id": 3_i32, "arr": [1_i32, "two", 3.5_f64, null, true] },
            doc! { "_id": 4_i32, "long": "x".repeat(1000) },
            doc! { "_id": 5_i32, "bin": bson::Binary { subtype: bson::spec::BinarySubtype::Generic, bytes: vec![7_u8; 64] } },
        ];
        for d in shapes {
            assert_eq!(
                crate::collection::doc_bytes(&d) as usize,
                bson::to_vec(&d).unwrap().len(),
                "length mismatch for {d:?}"
            );
        }
    }

    /// The byte patch applies to a plain operator update on top-level
    /// fields, and to nothing else. This is what the update path decides
    /// on, so the decision itself is pinned here.
    #[test]
    fn the_byte_patch_applies_to_top_level_operator_updates() {
        let doc = doc! { "_id": 1_i32, "a": 1_i32, "s": "x" };
        let bytes = bson::to_vec(&doc).unwrap();
        // It applies.
        assert!(patch_record(&bytes, &doc! { "$set": { "a": 2_i32 } }).is_some());
        assert!(patch_record(&bytes, &doc! { "$inc": { "a": 2_i32 } }).is_some());
        assert!(patch_record(&bytes, &doc! { "$unset": { "s": 1_i32 } }).is_some());
        assert!(patch_record(
            &bytes,
            &doc! { "$set": { "new": 2_i32 }, "$inc": { "a": 1_i32 } }
        )
        .is_some());
        // It does not apply to: a replacement document, a dotted path, an
        // array operator, a positional operator, the immutable `_id`, or
        // an operator the patch does not know.
        assert!(patch_record(&bytes, &doc! { "a": 2_i32 }).is_none());
        assert!(patch_record(&bytes, &doc! { "$set": { "sub.x": 2_i32 } }).is_none());
        assert!(patch_record(&bytes, &doc! { "$set": { "a.$": 2_i32 } }).is_none());
        assert!(patch_record(&bytes, &doc! { "$set": { "a.$[]": 2_i32 } }).is_none());
        assert!(patch_record(&bytes, &doc! { "$set": { "$[]": 2_i32 } }).is_none());
        assert!(patch_record(&bytes, &doc! { "$set": { "a$[e]": 2_i32 } }).is_none());
        // A field name that merely LOOKS like an operator is a plain name:
        // both the patch and the parsed path set it as it is.
        assert!(patch_record(&bytes, &doc! { "$set": { "a[]": 2_i32 } }).is_some());
        assert!(patch_record(&bytes, &doc! { "$set": { "_id": 2_i32 } }).is_none());
        assert!(patch_record(&bytes, &doc! { "$push": { "a": 1_i32 } }).is_none());
    }

    /// The patch and the parsed path agree, the same values, in the same
    /// field order.
    #[test]
    fn the_byte_patch_is_the_parsed_update() {
        let doc = doc! { "_id": 1_i32, "a": 1_i32, "b": "x", "c": 2.5 };
        let bytes = bson::to_vec(&doc).unwrap();
        for update in [
            doc! { "$set": { "a": 9_i32 } },
            doc! { "$set": { "new": "y" } },
            doc! { "$inc": { "a": 3_i32 } },
            doc! { "$inc": { "c": 1.5 } },
            doc! { "$unset": { "b": 1_i32 } },
            doc! { "$set": { "a": 4_i32 }, "$inc": { "c": 0.5 } },
        ] {
            let patched = patch_record(&bytes, &update).expect("the patch applies");
            let patched = crate::raw::materialize_document(&patched).expect("parses");
            let mut parsed = doc.clone();
            apply_update_doc(
                &mut parsed,
                None,
                &update,
                &std::collections::HashMap::new(),
                &Document::new(),
            )
            .unwrap();
            let shape = |d: &Document| {
                d.iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(shape(&patched), shape(&parsed), "update {update:?}");
        }
    }
}
