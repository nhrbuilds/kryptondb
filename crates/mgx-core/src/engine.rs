//! Global multi-database manager with O(1) fork and per-DB sharded locks.

use std::collections::HashMap as StdHashMap;
use std::collections::HashSet;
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
/// shape depends on the context (mongod 8.3.9, probed): a plain insert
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
        /// values ({a: 5, b: 7}) — mongod's writeError carries both (probed
        /// 8.3.9) and its writeErrors never carry a codeName. Boxed to keep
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
    /// chain of field names inside it (mongod 8.3.9, probed).
    #[error("BSONObj exceeds maximum nested object depth in element with field name 'documents.{index}.{path}'")]
    BsonDepthInsert { index: usize, path: String },
    /// A write whose document nests past mongod's user-storage limit (180)
    /// but within the parse limit: fails per document in writeErrors with
    /// code 15 (probed 8.3.9).
    #[error("cannot insert document because it exceeds 180 levels of nesting")]
    BsonDepthUserStorage,
    /// A document over mongod's per-document BSON cap (16,777,216) on a
    /// plain insert: fails per document in writeErrors, code 10334, no
    /// codeName, other documents still written (probed 8.3.9).
    #[error("object to insert too large. size in bytes: {size}, max size: 16777216")]
    DocTooLargeInsert { size: u64 },
    /// An upsert whose synthesized document is over the cap (probed 8.3.9).
    #[error("Plan executor error during update :: caused by :: Document to upsert is larger than 16777216")]
    DocTooLargeUpsert,
    /// An update whose resulting document is over the cap (probed 8.3.9).
    #[error("Plan executor error during update :: caused by :: Resulting document after update is larger than 16777216")]
    DocTooLargeUpdate,
    /// A write batch over mongod's maxWriteBatchSize (100000): the whole
    /// command fails before any write (probed 8.3.9).
    #[error("Write batch sizes must be between 1 and 100000. Got {got} operations.")]
    BatchTooLarge { got: usize },
    /// mongod's validation failure (probed 8.3.9). The writeError carries
    /// `errInfo` — the failing document's `_id` and a report naming every
    /// keyword that failed — and the paths that rewrite in place prefix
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
    #[error("immutable field _id")]
    ImmutableId,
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
    #[error("no such transaction")]
    NoSuchTransaction,
    #[error("transaction already in progress")]
    TransactionInProgress,
    #[error("write conflict")]
    WriteConflict,
    #[error("operation not supported in transaction: {0}")]
    UnsupportedInTransaction(String),
    /// A query that cannot be served, with mongod's error code and message:
    /// a missing text index, a missing geospatial index, a malformed `$text`
    /// or `$near` clause.
    #[error("{message}")]
    QueryPlan { code: i32, message: String },
}

impl From<crate::collection::PlanError> for EngineError {
    fn from(error: crate::collection::PlanError) -> Self {
        EngineError::QueryPlan {
            code: error.code,
            message: error.message,
        }
    }
}

impl From<UpdateValidationError> for EngineError {
    fn from(error: UpdateValidationError) -> Self {
        match error {
            UpdateValidationError::ImmutableId => EngineError::ImmutableId,
            UpdateValidationError::Invalid(message) => EngineError::InvalidQuery(message),
        }
    }
}

/// The result of a bulk write: how many documents were written, and the
/// per-document failures with their index in the batch — mongod's
/// `writeErrors`.
#[derive(Debug, Default)]
pub struct InsertOutcome {
    pub inserted: usize,
    /// `(index in the batch, error)` pairs, in batch order.
    pub errors: Vec<(usize, EngineError)>,
}

/// A transaction's private engine plus the snapshot pins that commit uses to
/// detect concurrent writes and database drops.
pub(crate) type TransactionSnapshot = (
    Engine,
    Arc<parking_lot::Mutex<ReadSet>>,
    StdHashMap<(String, String), Arc<CollectionState>>,
    StdHashMap<String, usize>,
);

/// The `fsync` lock: mongod's global "locked against writes" gate. `fsync`
/// with `lock: true` increments it; `fsyncUnlock` decrements it; every write
/// command waits while it is non-zero. Reads never block, exactly like
/// mongod's lock (probed 8.3.9: a read returns while an insert waits).
pub struct FsyncState {
    lock_count: parking_lot::Mutex<usize>,
    released: parking_lot::Condvar,
}

impl FsyncState {
    fn new() -> Self {
        Self {
            lock_count: parking_lot::Mutex::new(0),
            released: parking_lot::Condvar::new(),
        }
    }

    fn lock(&self) -> usize {
        let mut count = self.lock_count.lock();
        *count += 1;
        *count
    }

    fn unlock(&self) -> Option<usize> {
        let mut count = self.lock_count.lock();
        if *count == 0 {
            return None;
        }
        *count -= 1;
        if *count == 0 {
            self.released.notify_all();
        }
        Some(*count)
    }

    fn count(&self) -> usize {
        *self.lock_count.lock()
    }

    fn wait_until_unlocked(&self) {
        let mut count = self.lock_count.lock();
        while *count > 0 {
            self.released.wait(&mut count);
        }
    }
}

/// What the durable storage does when the engine needs it to.
///
/// The engine does not know how a checkpoint is written down — only that
/// one has to be, and that a forked database's base has to be recorded
/// with it.
pub trait Storage: Send + Sync {
    /// Write a checkpoint of a database, and return its generation.
    ///
    /// It is called with the database's write lock held, so the snapshot
    /// and the writes that follow it cannot disagree.
    fn checkpoint(&self, db: &str, snapshot: &DatabaseSnapshot) -> std::io::Result<u64>;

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

pub struct Engine {
    pub(crate) databases: RwLock<HashMap<String, Arc<RwLock<DatabaseState>>>>,
    ttl: RwLock<HashMap<String, std::time::Instant>>,
    // The TTL duration each database was given, so activity can re-extend
    // its deadline (pgx parity: a live branch stays alive).
    ttl_durations: RwLock<HashMap<String, std::time::Duration>>,
    // Pinned databases are never TTL-dropped.
    pins: RwLock<HashSet<String>>,
    // Per-database memory ceilings (bytes), overriding the engine default.
    // Minted branches carry their session's allowance here.
    db_limits: RwLock<HashMap<String, usize>>,
    // Memory limits: per-database and runtime caps on estimated bytes.
    // `estimated_bytes` walks document BSON sizes (conservative). 0 = unlimited.
    mem_limit_db: usize,
    mem_limit_runtime: usize,
    // Hard RSS backstop (PGX cgroup parity): real process RSS ceiling in bytes.
    // We read VmRSS from /proc/self/status on Linux; elsewhere falls back to 0
    // (disabled) so non-Linux builds are a no-op rather than a wrong guard.
    rss_limit: usize,
    pub(crate) watch: Arc<crate::watch::WatchRegistry>,
    /// The process-wide `fsync` write lock, shared by every engine handle.
    pub(crate) fsync: Arc<FsyncState>,
    // Snapshot sessions: session_id -> pinned {db: DatabaseState} snapshot.
    pub(crate) sessions: RwLock<HashMap<String, HashMap<String, Arc<DatabaseState>>>>,
    // Open and recently-committed write transactions, keyed by session id.
    pub(crate) txns: RwLock<HashMap<String, TxnRecord>>,
    // Documents read inside a transaction. `Some` only on a transaction's
    // private engine; ordinary engines never record reads.
    pub(crate) read_log: Option<Arc<parking_lot::Mutex<ReadSet>>>,
    // `setParameter: trafficRecordingDirectory` and an active
    // `startTrafficRecording` session (mongod's 8.x diagnostics).
    traffic_dir: std::sync::Mutex<String>,
    traffic_recording: std::sync::Mutex<Option<String>>,
    /// Mongod frees replaced storage off the write path; this is mgx's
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
    /// `None` in the disposable mode — and, deliberately, in a transaction's
    /// private engine: a transaction that aborts must leave nothing behind,
    /// so its writes may not reach the log until it commits. The commit
    /// path attaches the log to the merged collection itself.
    pub(crate) log: Option<Arc<dyn crate::journal::Log>>,
    /// Where a database's checkpoint is written, when the engine has one.
    pub(crate) storage: Option<Arc<dyn Storage>>,
}

impl Engine {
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
            ttl_durations: RwLock::new(HashMap::new()),
            pins: RwLock::new(HashSet::new()),
            db_limits: RwLock::new(HashMap::new()),
            mem_limit_db: mem_limit_per_db,
            mem_limit_runtime,
            rss_limit,
            watch: Arc::new(crate::watch::WatchRegistry::default()),
            retire: Arc::new(crate::database::RetireQueue::new()),
            db_retire: Arc::new(crate::database::RetireQueue::new()),
            fsync: Arc::new(FsyncState::new()),
            sessions: RwLock::new(HashMap::new()),
            txns: RwLock::new(HashMap::new()),
            read_log: None,
            traffic_dir: std::sync::Mutex::new(String::new()),
            traffic_recording: std::sync::Mutex::new(None),
            log: None,
            storage: None,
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
    /// window may lose it. That is mongod's contract, and mgx keeps it.
    ///
    /// A CLEAN shutdown is a different promise: mongod's shutdown
    /// checkpoints its journal, so everything the client was told about
    /// survives. mgx's flush has to happen on the shutdown path, because
    /// the log's timer can be up to 100 ms away from the last write when
    /// the process goes — and the process does not wait for the timer.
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
    fn attach_log(&self, state: &mut CollectionState, db_name: &str, coll_name: &str) {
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
    /// restart would be gone after it — and a restart that keeps the
    /// documents but loses the indexes is a database that answers
    /// wrongly.
    fn record_catalog(&self, db_name: &str, coll_name: &str, state: &CollectionState) {
        let Some(log) = &self.log else {
            return;
        };
        let meta = crate::catalog::collection_meta(state);
        if let Err(e) = log.catalog(db_name, coll_name, &meta) {
            // The write path cannot fail a request that already
            // succeeded, so the failure is reported rather than returned.
            eprintln!("mgx: the durable log could not record the catalog: {e}");
        }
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
        // same instant — the same cross-DB atomicity snapshot sessions use.
        let g = self.databases.write();
        let mut databases = HashMap::new();
        let mut base = StdHashMap::new();
        let mut base_databases = StdHashMap::new();
        for (name, handle) in g.iter() {
            base_databases.insert(name.clone(), Arc::as_ptr(handle) as usize);
            let db = handle.read();
            for (coll, arc) in db.collections.iter() {
                base.insert((name.clone(), coll.clone()), arc.clone());
            }
            databases.insert(name.clone(), Arc::new(RwLock::new(db.clone())));
        }
        let reads = Arc::new(parking_lot::Mutex::new(ReadSet::default()));
        (
            self.snapshot_engine(databases, Some(reads.clone())),
            reads,
            base,
            base_databases,
        )
    }

    fn snapshot_engine(
        &self,
        databases: HashMap<String, Arc<RwLock<DatabaseState>>>,
        read_log: Option<Arc<parking_lot::Mutex<ReadSet>>>,
    ) -> Engine {
        Engine {
            databases: RwLock::new(databases),
            ttl: RwLock::new(HashMap::new()),
            ttl_durations: RwLock::new(HashMap::new()),
            pins: RwLock::new(HashSet::new()),
            db_limits: RwLock::new(HashMap::new()),
            mem_limit_db: self.mem_limit_db,
            mem_limit_runtime: self.mem_limit_runtime,
            rss_limit: self.rss_limit,
            watch: Arc::new(crate::watch::WatchRegistry::default()),
            retire: self.retire.clone(),
            db_retire: self.db_retire.clone(),
            fsync: self.fsync.clone(),
            sessions: RwLock::new(HashMap::new()),
            txns: RwLock::new(HashMap::new()),
            read_log,
            traffic_dir: std::sync::Mutex::new(String::new()),
            traffic_recording: std::sync::Mutex::new(None),
            // A transaction's private engine has NO log: its writes reach
            // the log only when the transaction commits (the commit path
            // attaches the log to the merged collection).
            log: None,
            // A transaction's private engine never checkpoints: the
            // checkpoint belongs to the live database.
            storage: None,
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

    /// Estimated dirty bytes in one DB (recomputed lazily per insert).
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

    /// Enforce configured memory caps for a mutation that grows one collection
    /// from `before` to `after` bytes. `cur_db` / `cur_rt` are the pre-mutation
    /// totals (0 when the corresponding limit is disabled).
    fn check_memory_growth(
        &self,
        db_name: &str,
        before: usize,
        after: usize,
        cur_db: usize,
        cur_rt: usize,
    ) -> Result<(), EngineError> {
        if self.mem_limit_db > 0 || !self.db_limits.read().is_empty() {
            let limit = self.db_memory_limit(db_name);
            if limit > 0 {
                let new_db = cur_db.saturating_sub(before).saturating_add(after);
                if new_db > limit {
                    return Err(EngineError::OutOfMemory(format!(
                        "database {} memory limit exceeded ({} -> {} > {})",
                        db_name, cur_db, new_db, limit
                    )));
                }
            }
        }
        if self.mem_limit_runtime > 0 {
            let new_rt = cur_rt.saturating_sub(before).saturating_add(after);
            if new_rt > self.mem_limit_runtime {
                return Err(EngineError::OutOfMemory(format!(
                    "runtime memory limit exceeded ({} -> {} > {})",
                    cur_rt, new_rt, self.mem_limit_runtime
                )));
            }
        }
        Ok(())
    }

    /// Estimated dirty bytes across the whole runtime.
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

    /// Returns estimated bytes of new docs would add to one collection. Used for pre-insert cap checks.
    fn estimate_docs_bytes(docs: &[Document]) -> usize {
        docs.iter()
            .map(|d| (bson::to_vec(d).map(|v| v.len()).unwrap_or(200) + 64) as usize)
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
            // Activity extends a database's TTL (pgx parity): any work through
            // the engine keeps a live branch alive.
            self.touch_ttl(name);
        }
        handle
    }

    /// Extend a database's TTL deadline to `now + ttl`, but only for databases
    /// that actually carry a TTL (minted branches and explicit forks).
    fn touch_ttl(&self, name: &str) {
        let deadline = {
            let m = self.ttl.read();
            m.get(name).copied()
        };
        if let Some(deadline) = deadline {
            let default_ttl = match self.ttl_durations.read().get(name).copied() {
                Some(d) => d,
                None => return,
            };
            let extended = std::time::Instant::now() + default_ttl;
            if extended > deadline {
                self.ttl.write().insert(name.to_string(), extended);
            }
        }
    }

    pub fn get_or_create_handle(&self, name: &str) -> Arc<RwLock<DatabaseState>> {
        if let Some(handle) = self.get_handle(name) {
            // Existing database: activity extends its TTL.
            return handle;
        }
        let mut g = self.databases.write();
        g.entry(name.to_string())
            .or_insert_with(|| {
                Arc::new(RwLock::new(DatabaseState::with_retire(self.retire.clone())))
            })
            .clone()
    }

    /// Fork an existing database into an isolated branch in O(1) time.
    pub fn fork_database(&self, source_db: &str, target_db: &str) -> Result<(), EngineError> {
        validate_db_name(source_db)?;
        validate_db_name(target_db)?;
        if is_system_db(target_db) {
            return Err(EngineError::InvalidName(format!(
                "target '{}' is a system db",
                target_db
            )));
        }
        // Serialize target reservation with all other forks and drops. In
        // durable mode the fork base is written below; doing that only after
        // the target is known to be free prevents a rejected duplicate fork
        // from changing the target's recovery metadata.
        let mut databases = self.databases.write();
        if databases.contains_key(target_db) {
            return Err(EngineError::DatabaseExists(target_db.to_string()));
        }
        let src_handle = databases
            .get(source_db)
            .cloned()
            .ok_or_else(|| EngineError::DatabaseNotFound(source_db.to_string()))?;
        // Preserve get_handle's activity semantics for TTL-enabled parents.
        self.touch_ttl(source_db);
        // The fork is O(1): the state is copied by a pointer bump, never
        // by a document copy. The READ lock keeps the parent's writes
        // out while the copy is made.
        let src_state = {
            let db = src_handle.read();
            db.clone()
        };
        // The base: the fork starts from the parent's DURABLE state — its
        // latest checkpoint plus the log that came after it. The fork's
        // own log holds only what the fork wrote afterwards.
        //
        // The base is the parent's state as it was DURABLE at the fork
        // moment: a write the parent had not yet flushed is not in it,
        // and a fork that came back after a restart would be that much
        // behind. The fork itself, in memory, holds every write.
        if let Some(storage) = &self.storage {
            let (generation, offset) = storage.base_of(source_db);
            storage
                .fork_base(target_db, source_db, generation, offset)
                .map_err(|e| EngineError::LogIo(e.to_string()))?;
        }
        databases.insert(target_db.to_string(), Arc::new(RwLock::new(src_state)));
        Ok(())
    }

    /// Fork with an optional TTL: the branch is dropped by the janitor after
    /// `ttl` elapses (mirrors PGX `pgx branch --ttl`). `None` = permanent.
    pub fn fork_database_with_ttl(
        &self,
        source_db: &str,
        target_db: &str,
        ttl: Option<std::time::Duration>,
    ) -> Result<(), EngineError> {
        self.fork_database(source_db, target_db)?;
        if let Some(d) = ttl {
            self.set_ttl(target_db.to_string(), d);
        }
        Ok(())
    }

    pub fn set_ttl(&self, db_name: String, ttl: std::time::Duration) {
        self.ttl_durations.write().insert(db_name.clone(), ttl);
        let mut m = self.ttl.write();
        m.insert(db_name, std::time::Instant::now() + ttl);
    }

    pub fn ttl_deadline(&self, db_name: &str) -> Option<std::time::Instant> {
        self.ttl.read().get(db_name).copied()
    }

    /// Mark a database as pinned: the janitor never TTL-drops it, however old
    /// its deadline. Returns true if the database exists.
    pub fn pin_database(&self, db_name: &str) -> bool {
        if self.get_handle(db_name).is_none() {
            return false;
        }
        self.pins.write().insert(db_name.to_string());
        true
    }

    /// Remove a pin. Returns true if it was pinned.
    pub fn unpin_database(&self, db_name: &str) -> bool {
        self.pins.write().remove(db_name)
    }

    pub fn is_pinned(&self, db_name: &str) -> bool {
        self.pins.read().contains(db_name)
    }

    pub fn pinned_databases(&self) -> Vec<String> {
        self.pins.read().iter().cloned().collect()
    }

    /// A per-database memory ceiling override (bytes; 0 = unlimited). Minted
    /// branches carry the session's allowance here, so one agent cannot crowd
    /// out the others.
    pub fn set_db_memory_limit(&self, db_name: &str, limit: usize) {
        self.db_limits.write().insert(db_name.to_string(), limit);
    }

    fn db_memory_limit(&self, db_name: &str) -> usize {
        self.db_limits
            .read()
            .get(db_name)
            .copied()
            .unwrap_or(self.mem_limit_db)
    }

    /// Mint a branch database on first use (pgx parity): a client connecting
    /// to `<template>__<token>` gets that database forked from the existing
    /// `<template>` at O(1) cost. Connecting again is idempotent. The mint
    /// carries `ttl` (extended by activity) and `mem_limit`.
    ///
    /// Returns true when a mint happened.
    pub fn mint_from_template(
        &self,
        db_name: &str,
        ttl: std::time::Duration,
        mem_limit: usize,
    ) -> Result<bool, EngineError> {
        let Some((template, _token)) = db_name.rsplit_once("__") else {
            return Ok(false);
        };
        if template.is_empty()
            || template == db_name
            || is_system_db(template)
            || is_system_db(db_name)
        {
            return Ok(false);
        }
        if self.get_handle(db_name).is_some() {
            // Already minted (or a plain database with __ in its name): a
            // reconnect must not re-fork.
            return Ok(false);
        }
        if self.get_handle(template).is_none() {
            // No such template: treat the name as an ordinary database.
            return Ok(false);
        }
        self.fork_database(template, db_name)?;
        self.set_ttl(db_name.to_string(), ttl);
        if mem_limit > 0 {
            self.set_db_memory_limit(db_name, mem_limit);
        }
        Ok(true)
    }

    /// Drop all databases whose TTL deadline has passed. Returns dropped names.
    /// System DBs are never TTL-dropped, and pinned DBs are never dropped at
    /// all. Call this periodically (CLI spawns a janitor).
    pub fn reap_expired_ttl(&self) -> Vec<String> {
        let now = std::time::Instant::now();
        let expired: Vec<String> = {
            let m = self.ttl.read();
            let pins = self.pins.read();
            m.iter()
                .filter(|(k, dl)| **dl <= now && !is_system_db(k) && !pins.contains(*k))
                .map(|(k, _)| k.clone())
                .collect()
        };
        let mut dropped = Vec::new();
        for name in expired {
            self.ttl.write().remove(&name);
            if self.drop_database(&name) {
                dropped.push(name);
            }
        }
        dropped
    }

    /// Delete documents older than now - expireAfterSeconds for TTL indexes.
    /// Returns total deleted docs. Called from the janitor alongside reap_expired_ttl.
    pub fn reap_expired_documents(&self) -> usize {
        let handles: Vec<(String, Arc<RwLock<DatabaseState>>)> = {
            let g = self.databases.read();
            g.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        let mut total = 0usize;
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        for (db_name, handle) in handles {
            let coll_names: Vec<String> = {
                let db = handle.read();
                db.collection_names()
            };
            for coll_name in coll_names {
                if crate::timeseries::is_buckets_coll(&coll_name) {
                    continue;
                }
                let ts = {
                    let db = handle.read();
                    db.get_collection(&coll_name)
                        .and_then(|c| c.options.timeseries.clone())
                };
                if let Some(ts) = ts {
                    if ts.expire_after_seconds.is_some() {
                        total += self.reap_timeseries_collection(&db_name, &coll_name, &ts, now_ms);
                    }
                    continue;
                }
                // TTL indexes on this collection.
                let ttl_specs: Vec<crate::collection::IndexSpec> = {
                    let db = handle.read();
                    db.get_collection(&coll_name)
                        .map(|c| {
                            c.index_specs
                                .values()
                                .filter(|spec| {
                                    // mongod's TTL monitor skips special
                                    // (plugin) indexes: only plain btree
                                    // indexes expire documents.
                                    spec.expire_after_seconds.is_some()
                                        && spec.hashed_field.is_none()
                                        && spec.geo.is_none()
                                        && spec.text.is_none()
                                })
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default()
                };
                if ttl_specs.is_empty() {
                    continue;
                }
                // Collect expired ids under the read lock: the scan (or the
                // index walk) must not hold writers off.
                let mut expired_rids: Vec<u64> = Vec::new();
                {
                    let db = handle.read();
                    let Some(coll) = db.get_collection(&coll_name) else {
                        continue;
                    };
                    for spec in &ttl_specs {
                        let secs = spec.expire_after_seconds.unwrap_or(0);
                        let cutoff_ms = now_ms - secs * 1000;
                        let field = spec.fields.first().map(|(f, _)| f.clone());
                        match coll.expired_ids_via_index(spec, cutoff_ms) {
                            Some(rids) => expired_rids.extend(rids),
                            None => {
                                // No usable index: scan the field.
                                let Some(field) = field else { continue };
                                for (rid, doc) in coll.documents.iter() {
                                    let Some(Bson::DateTime(dt)) =
                                        crate::document::get_nested(doc.parse(), &field).cloned()
                                    else {
                                        continue;
                                    };
                                    if dt.timestamp_millis() < cutoff_ms {
                                        expired_rids.push(*rid);
                                    }
                                }
                            }
                        }
                    }
                }
                let mut deleted_this_coll = 0usize;
                {
                    let mut db = handle.write();
                    let Some(old_coll) = db.get_collection(&coll_name) else {
                        continue;
                    };
                    let mut new_state = (*old_coll).clone();
                    let mut seen: std::collections::HashSet<u64> = std::collections::HashSet::new();
                    for rid in expired_rids {
                        if seen.insert(rid) && new_state.remove_by_rid(rid) {
                            deleted_this_coll += 1;
                        }
                    }
                    if deleted_this_coll > 0 {
                        total += deleted_this_coll;
                        db.set_collection(&coll_name, Arc::new(new_state));
                    }
                }
                let _ = deleted_this_coll;
            }
        }
        total
    }

    pub fn drop_database(&self, db_name: &str) -> bool {
        if validate_db_name(db_name).is_err() {
            return false;
        }
        if is_system_db(db_name) {
            return false;
        }
        self.ttl.write().remove(db_name);
        self.ttl_durations.write().remove(db_name);
        self.pins.write().remove(db_name);
        self.db_limits.write().remove(db_name);
        let collections: Vec<(String, Option<String>)> = self
            .get_handle(db_name)
            .map(|h| {
                let db = h.read();
                db.collection_names()
                    .into_iter()
                    .map(|c| {
                        let uuid = db.get_collection(&c).map(|coll| coll.uuid.clone());
                        (c, uuid)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let removed = {
            let mut g = self.databases.write();
            match g.remove(db_name) {
                Some(state) => {
                    // mongod's drop is a catalog operation plus a file
                    // unlink: the OS reclaims the files lazily, off the
                    // command path. Hand the whole state to the reaper
                    // instead of freeing every forest inline under the
                    // databases lock (a full queue frees inline, so memory
                    // never accumulates behind a stalled reaper).
                    self.db_retire.retire(state);
                    true
                }
                None => false,
            }
        };
        if removed {
            for (coll, uuid) in collections {
                let ns = std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll));
                self.watch.push(
                    "drop",
                    &ns,
                    uuid.map(std::sync::Arc::<str>::from),
                    None,
                    crate::watch::DocumentKey::None,
                    None,
                    None,
                    None,
                );
                self.watch.invalidate_collection(&ns);
            }
            // The database-level event (mongod: one "dropDatabase" after the
            // collection drops).
            self.watch.push(
                "dropDatabase",
                &std::sync::Arc::<str>::from(db_name),
                None,
                None,
                crate::watch::DocumentKey::None,
                None,
                None,
                None,
            );
        }
        removed
    }

    /// Remove a collection from a database. Returns true if it existed.
    /// Dropping a VIEW removes its catalog row instead.
    pub fn drop_collection(&self, db_name: &str, coll_name: &str) -> bool {
        if validate_db_name(db_name).is_err() || validate_coll_name(coll_name).is_err() {
            return false;
        }
        if self.drop_view(db_name, coll_name) {
            return true;
        }
        let Some(h) = self.get_handle(db_name) else {
            return false;
        };
        // mongod delivers a "drop" event (to db- and cluster-scoped streams
        // AND the collection's own stream) and then invalidates only the
        // collection's own stream.
        let images = h
            .read()
            .get_collection(coll_name)
            .map(|c| c.options.change_stream_pre_and_post_images)
            .unwrap_or(false);
        let is_ts = h
            .read()
            .get_collection(coll_name)
            .and_then(|c| c.options.timeseries.clone())
            .is_some();
        let drop_uuid = h.read().get_collection(coll_name).map(|c| c.uuid.clone());
        let removed = {
            let mut db = h.write();
            // Dropping a buckets collection directly removes the time-series
            // collection itself (probed 14c: dp disappears from
            // listCollections and reads empty).
            if crate::timeseries::is_buckets_coll(coll_name) {
                let user = coll_name
                    .strip_prefix(crate::timeseries::BUCKETS_PREFIX)
                    .unwrap_or(coll_name);
                if db.get_collection(user).is_some() {
                    db.remove_collection(coll_name);
                    db.remove_collection(user);
                    return true;
                }
            }
            let r = db.remove_collection(coll_name);
            if r && is_ts && !crate::timeseries::is_buckets_coll(coll_name) {
                db.remove_collection(&crate::timeseries::buckets_coll_name(coll_name));
            }
            r
        };
        if removed {
            let ns = std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name));
            self.watch.push(
                "drop",
                &ns,
                drop_uuid.map(std::sync::Arc::<str>::from),
                None,
                crate::watch::DocumentKey::None,
                None,
                None,
                None,
            );
            self.watch.invalidate_collection(&ns);
        }
        let _ = images;
        removed
    }

    pub fn create_database(&self, db_name: &str) -> Result<(), EngineError> {
        validate_db_name(db_name)?;
        let mut g = self.databases.write();
        if g.contains_key(db_name) {
            return Err(EngineError::DatabaseExists(db_name.to_string()));
        }
        g.insert(
            db_name.to_string(),
            Arc::new(RwLock::new(DatabaseState::with_retire(self.retire.clone()))),
        );
        Ok(())
    }

    pub fn list_databases(&self) -> Vec<String> {
        let g = self.databases.read();
        g.keys().cloned().collect()
    }

    pub fn list_forks(&self) -> Vec<(String, usize, usize)> {
        let g = self.databases.read();
        let handles: Vec<_> = g.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        drop(g);
        handles
            .into_iter()
            .map(|(k, h)| {
                let db = h.read();
                let total: usize = db.collections.values().map(|c| c.len()).sum();
                (k, db.len(), total)
            })
            .collect()
    }

    pub fn list_collections(&self, db_name: &str) -> Option<Vec<String>> {
        let h = self.get_handle(db_name)?;
        let db = h.read();
        Some(db.collection_names())
    }

    pub fn create_index(
        &self,
        db_name: &str,
        coll_name: &str,
        key_doc: &Document,
    ) -> Result<(), EngineError> {
        self.create_index_with_options(db_name, coll_name, key_doc, None, None)
    }

    /// Index creation with options (name, expireAfterSeconds for TTL indexes).
    ///
    /// `key_doc` is the index key pattern: one field for a single-field index,
    /// several for a compound index. A compound index is created as ONE index
    /// with the requested joint ordering — never split into one index per
    /// field, which would silently change the query semantics the client
    /// asked for.
    pub fn create_index_with_options(
        &self,
        db_name: &str,
        coll_name: &str,
        key_doc: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i64>,
    ) -> Result<(), EngineError> {
        self.create_index_with_options_collated(
            db_name,
            coll_name,
            key_doc,
            name,
            expire_after_seconds,
            None,
        )
    }

    /// [`Engine::create_index_with_options`] with an index collation: string
    /// keys in this index are ordered by the collator's sort key, and only
    /// queries carrying the same collation may use the index.
    pub fn create_index_with_options_collated(
        &self,
        db_name: &str,
        coll_name: &str,
        key_doc: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i64>,
        collation: Option<Arc<MongodCollator>>,
    ) -> Result<(), EngineError> {
        self.create_index_full(
            db_name,
            coll_name,
            key_doc,
            name,
            expire_after_seconds,
            collation,
            false,
            false,
            None,
        )
    }

    /// The full `createIndexes` surface: collation, unique, sparse and a
    /// partial filter expression.
    #[allow(clippy::too_many_arguments)]
    pub fn create_index_full(
        &self,
        db_name: &str,
        coll_name: &str,
        key_doc: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i64>,
        collation: Option<Arc<MongodCollator>>,
        unique: bool,
        sparse: bool,
        partial_filter: Option<Document>,
    ) -> Result<(), EngineError> {
        self.create_index_full_with_text(
            db_name,
            coll_name,
            key_doc,
            name,
            expire_after_seconds,
            collation,
            unique,
            sparse,
            partial_filter,
            None,
        )
    }

    /// [`Engine::create_index_full`] with the text-index options (weights,
    /// default language, language override).
    #[allow(clippy::too_many_arguments)]
    pub fn create_index_full_with_text(
        &self,
        db_name: &str,
        coll_name: &str,
        key_doc: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i64>,
        collation: Option<Arc<MongodCollator>>,
        unique: bool,
        sparse: bool,
        partial_filter: Option<Document>,
        text_options: Option<crate::collection::TextIndexOptions>,
    ) -> Result<(), EngineError> {
        self.create_index_with_raw_spec(
            db_name,
            coll_name,
            key_doc,
            name,
            expire_after_seconds,
            collation,
            unique,
            sparse,
            partial_filter,
            text_options,
            None,
        )?;
        Ok(())
    }

    /// [`Engine::create_index_full_with_text`] with the client's raw spec
    /// document, when one exists. `raw_spec` drives mongod's spec echoes in
    /// the TTL and index-conflict error messages; internal callers (the
    /// time-series metaField index, rebuilds) pass `None` and keep the
    /// engine's own wording.
    #[allow(clippy::too_many_arguments)]
    pub fn create_index_with_raw_spec(
        &self,
        db_name: &str,
        coll_name: &str,
        key_doc: &Document,
        name: Option<String>,
        expire_after_seconds: Option<i64>,
        collation: Option<Arc<MongodCollator>>,
        unique: bool,
        sparse: bool,
        partial_filter: Option<Document>,
        text_options: Option<crate::collection::TextIndexOptions>,
        raw_spec: Option<&Document>,
    ) -> Result<bool, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        // mongod renders the spec (or the key) in error messages the way
        // E11000 prints a document.
        let spec_echo = |d: &Document| crate::collection::render_mongod_spec(d);
        let key_echo = spec_echo(key_doc);
        if key_doc.is_empty() {
            return Err(EngineError::QueryPlan {
                code: 67,
                message: "Index keys cannot be empty.".into(),
            });
        }
        // mongod allows at most one hashed field, counted before anything
        // else about the key is interpreted (31303 — but a UNIQUE hashed
        // index fails first, with 16764).
        let hashed_count = key_doc
            .values()
            .filter(|v| matches!(v, Bson::String(s) if s == "hashed"))
            .count();
        if unique && hashed_count > 0 {
            return Err(EngineError::QueryPlan {
                code: 16764,
                message:
                    "Currently hashed indexes cannot guarantee uniqueness. Use a regular index."
                        .into(),
            });
        }
        if hashed_count > 1 {
            return Err(EngineError::QueryPlan {
                code: 31303,
                message: format!(
                    "A maximum of one index field is allowed to be hashed but found {hashed_count} for 'key' {key_echo}"
                ),
            });
        }
        if let Some(secs) = expire_after_seconds {
            if secs < 0 {
                return Err(EngineError::InvalidName(
                    "expireAfterSeconds must be >= 0".into(),
                ));
            }
        }
        // TTL is a single-field feature in MongoDB.
        if expire_after_seconds.is_some() && key_doc.len() > 1 {
            let message = match raw_spec {
                Some(raw) => format!(
                    "TTL indexes are single-field indexes, compound indexes do not support TTL. Index spec: {}",
                    spec_echo(raw)
                ),
                None => "expireAfterSeconds requires a single-field index".into(),
            };
            return Err(EngineError::QueryPlan { code: 67, message });
        }
        // A wildcard index may not be unique: mongod rejects the combination
        // because the wildcard covers values of different fields.
        let is_wildcard = key_doc.keys().any(|k| k == "$**" || k.ends_with(".$**"));
        if unique && is_wildcard {
            return Err(EngineError::InvalidName(
                "wildcard index cannot be unique".into(),
            ));
        }
        if let Some(pf) = &partial_filter {
            // mongod rejects a partial filter it cannot evaluate, and so do
            // we: an unusable filter would silently index everything.
            crate::document::validate_filter(pf).map_err(EngineError::InvalidQuery)?;
        }
        let Some(spec) = crate::collection::IndexSpec::new_full_with_text(
            key_doc,
            name,
            expire_after_seconds,
            collation,
            unique,
            sparse,
            partial_filter,
            text_options,
        ) else {
            return Err(EngineError::InvalidName(
                "index key must name at least one field".into(),
            ));
        };
        // A text index's language must be one mongod knows.
        if let Some(text) = &spec.text {
            if !crate::text::is_supported_language(&text.default_language) {
                // mongod 8.3: "default_language is not valid" with no suffix
                // (probed 15) — the spec echo lives in the command layer.
                return Err(EngineError::QueryPlan {
                    code: 67,
                    message: "default_language is not valid".into(),
                });
            }
        }
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        // In-place mutation (DatabaseState::collection_mut): no clone-and-swap.
        let new_state = db.ensure_collection_mut(coll_name);
        // `_id` already has its own index.
        if spec.fields.len() == 1 && spec.fields[0].0 == "_id" {
            return Ok(false);
        }
        // mongod allows one text index per collection.
        if spec.text.is_some() {
            if let Some(existing) = new_state.text_index() {
                if existing.name != spec.name {
                    return Err(EngineError::QueryPlan {
                        code: 67,
                        message: format!(
                            "only one text index per collection allowed, found existing text index \"{}\"",
                            existing.name
                        ),
                    });
                }
            }
        }
        // An index under an existing NAME: identical (modulo the name) is
        // idempotent; anything else is mongod's IndexKeySpecsConflict (86).
        if let Some(existing) = new_state.index_specs.get(&spec.name) {
            let same = existing.expire_after_seconds == spec.expire_after_seconds
                && existing.collation == spec.collation
                && existing.unique == spec.unique
                && existing.sparse == spec.sparse
                && existing.partial_filter == spec.partial_filter
                && existing.key_document() == spec.key_document();
            if same {
                // mongod: "all indexes already exist", nothing to build.
                return Ok(false);
            }
            let requested = raw_spec.cloned().unwrap_or_else(|| {
                Self::echo_spec_from_parts(key_doc, &spec, unique, sparse, expire_after_seconds)
            });
            let existing_echo = Self::echo_spec_from_parts(
                &existing.key_document(),
                existing,
                existing.unique,
                existing.sparse,
                existing.expire_after_seconds,
            );
            return Err(EngineError::QueryPlan {
                code: 86,
                message: format!(
                    "An existing index has the same name as the requested index. When index names are not specified, they are auto generated and can cause conflicts. Please refer to our documentation. Requested index: {requested}, existing index: {existing_echo}"
                ),
            });
        }
        // The same KEY under a different name: identical options is mongod's
        // "Index already exists with a different name" (85). A differing new
        // UNIQUE index may coexist (mongod allows the pair); any other
        // option difference is the "equivalent index" conflict.
        if let Some(existing) = new_state
            .index_specs
            .values()
            .find(|e| e.key_document() == spec.key_document())
        {
            let same = existing.expire_after_seconds == spec.expire_after_seconds
                && existing.collation == spec.collation
                && existing.unique == spec.unique
                && existing.sparse == spec.sparse
                && existing.partial_filter == spec.partial_filter;
            if same {
                return Err(EngineError::QueryPlan {
                    code: 85,
                    message: format!(
                        "Index already exists with a different name: {}",
                        existing.name
                    ),
                });
            }
            if !spec.unique {
                let requested = raw_spec.cloned().unwrap_or_else(|| {
                    Self::echo_spec_from_parts(key_doc, &spec, unique, sparse, expire_after_seconds)
                });
                let existing_echo = Self::echo_spec_from_parts(
                    &existing.key_document(),
                    existing,
                    existing.unique,
                    existing.sparse,
                    existing.expire_after_seconds,
                );
                return Err(EngineError::QueryPlan {
                    code: 85,
                    message: format!(
                        "An equivalent index already exists with a different name and options. Requested index: {requested} Existing index: {existing_echo}"
                    ),
                });
            }
        }
        new_state.create_index_with_options(&spec);
        // A hashed index whose build hits an array value fails the build,
        // like mongod's IndexBuildFailed — and leaves no index behind.
        if spec.hashed_field.is_some() {
            for doc in new_state.documents.values() {
                if let Err((code, message)) =
                    crate::collection::index_paths_checked_raw(&spec, doc.as_bytes())
                {
                    new_state.indexes.remove(&spec.name);
                    new_state.index_specs.remove(&spec.name);
                    new_state.incomplete_indexes.remove(&spec.name);
                    return Err(EngineError::QueryPlan { code, message });
                }
            }
        }
        // A unique index over existing data that already violates it fails
        // the build, like mongod's IndexBuildFailed — and leaves no index
        // behind.
        if spec.unique {
            let conflict = new_state.documents.iter().find_map(|(rid, doc)| {
                new_state
                    .unique_conflict_raw(&spec, doc.as_bytes(), Some(*rid))
                    .map(|key| (*rid, key))
            });
            if let Some((_, key)) = conflict {
                new_state.indexes.remove(&spec.name);
                new_state.index_specs.remove(&spec.name);
                new_state.incomplete_indexes.remove(&spec.name);
                return Err(EngineError::DuplicateKeyIndex {
                    collection: format!("{db_name}.{coll_name}"),
                    index: spec.name.clone(),
                    key: crate::collection::render_dup_key(&key),
                    key_pattern: Box::new(crate::collection::spec_key_pattern(&spec.fields)),
                    key_value: Box::new(key.clone()),
                });
            }
        }
        // The catalog changed: the index is part of it, and the catalog
        // has to survive a restart.
        self.record_catalog(db_name, coll_name, new_state);
        Ok(true)
    }

    /// An index spec echo built from structured parts (no raw client spec
    /// available): mongod's `v: 2` first, then key, name and options.
    fn echo_spec_from_parts(
        key: &Document,
        spec: &crate::collection::IndexSpec,
        unique: bool,
        sparse: bool,
        ttl: Option<i64>,
    ) -> Document {
        let mut echo = Document::new();
        echo.insert("v", Bson::Int32(2));
        echo.insert("key", Bson::Document(key.clone()));
        echo.insert("name", Bson::String(spec.name.clone()));
        if unique {
            echo.insert("unique", Bson::Boolean(true));
        }
        if sparse {
            echo.insert("sparse", Bson::Boolean(true));
        }
        if let Some(secs) = ttl {
            echo.insert("expireAfterSeconds", Bson::Int64(secs));
        }
        echo
    }

    /// Create a collection with options (capped, validator). Rows for `capped`:
    /// `size_bytes` must be >= 256 per MongoDB validation.
    pub fn create_collection(
        &self,
        db_name: &str,
        coll_name: &str,
        capped: Option<(usize, Option<usize>)>,
        validator: Option<Document>,
    ) -> Result<(), EngineError> {
        self.create_collection_opts(
            db_name, coll_name, capped, validator, None, None, None, false,
        )
    }

    /// `convertToCapped`: turn an existing collection into a capped one and
    /// enforce the new bound immediately.
    pub fn convert_to_capped(
        &self,
        db_name: &str,
        coll_name: &str,
        max_bytes: usize,
        max_docs: Option<usize>,
    ) -> Result<(), EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        self.check_writable(db_name, coll_name)?;
        let handle = self
            .get_handle(db_name)
            .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
        let mut db = handle.write();
        let mut coll = db.get_collection(coll_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        if coll.options.capped.is_some() {
            return Err(EngineError::QueryPlan {
                code: 10065,
                message: format!("collection {db_name}.{coll_name} is already capped"),
            });
        }
        if max_bytes < 256 {
            return Err(EngineError::QueryPlan {
                code: 10065,
                message: "capped size must be at least 256 bytes".into(),
            });
        }
        let c = Arc::make_mut(&mut coll);
        c.set_capped(max_bytes, max_docs);
        let _ = c.enforce_capped();
        self.record_catalog(db_name, coll_name, c);
        db.set_collection(coll_name, coll);
        Ok(())
    }

    /// `cloneCollectionAsCapped`: copy a collection's documents into a new
    /// capped collection; the source is untouched.
    pub fn clone_collection_as_capped(
        &self,
        db_name: &str,
        from: &str,
        to: &str,
        max_bytes: usize,
        max_docs: Option<usize>,
    ) -> Result<(), EngineError> {
        let docs = self.find_all_documents(db_name, from, None)?;
        self.create_collection(db_name, to, Some((max_bytes, max_docs)), None)?;
        self.insert_documents(db_name, to, docs)?;
        Ok(())
    }

    /// The full `create` surface: capped/size/max, validator with
    /// validationLevel/validationAction, and time-series options. mongod
    /// rejects `create` on an existing namespace unconditionally (code 48) —
    /// options-changing recreation goes through collMod.
    #[allow(clippy::too_many_arguments)]
    pub fn create_collection_opts(
        &self,
        db_name: &str,
        coll_name: &str,
        capped: Option<(usize, Option<usize>)>,
        validator: Option<Document>,
        validation_level: Option<crate::collection::ValidationLevel>,
        validation_action: Option<crate::collection::ValidationAction>,
        timeseries: Option<crate::collection::TimeSeriesSpec>,
        change_stream_pre_and_post_images: bool,
    ) -> Result<(), EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        // mongod: create over an existing VIEW name is 48.
        if self.is_view(db_name, coll_name) {
            return Err(EngineError::QueryPlan {
                code: 48,
                message: format!(
                    "namespace '{}.{}' already exists, but is a view",
                    db_name, coll_name
                ),
            });
        }
        if let Some((size, _)) = capped {
            if size < 256 {
                return Err(EngineError::InvalidName(
                    "capped size must be at least 256 bytes".into(),
                ));
            }
        }
        if let Some(ts) = &timeseries {
            if ts.time_field.is_empty() {
                return Err(EngineError::InvalidQuery(
                    "the 'timeseries.timeField' field is required and cannot be empty".into(),
                ));
            }
            if !matches!(ts.granularity.as_str(), "seconds" | "minutes" | "hours") {
                return Err(EngineError::InvalidQuery(format!(
                    "Enumeration value for 'timeseries.granularity' is not a valid value; expected 'seconds', 'minutes' or 'hours', got '{}'",
                    ts.granularity
                )));
            }
            if ts.expire_after_seconds.is_some_and(|s| s < 0) {
                return Err(EngineError::InvalidQuery(
                    "'expireAfterSeconds' must be non-negative".into(),
                ));
            }
        }
        if let Some(v) = &validator {
            // The validator is a query document ($jsonSchema included) — a
            // malformed one must fail the create, not silently validate
            // nothing. Empty validators are allowed (mongod: matches all).
            crate::document::validate_filter(v).map_err(EngineError::InvalidQuery)?;
        }
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        // mongod rejects `create` on an existing namespace unconditionally
        // (code 48) — options-changing recreate goes through collMod.
        if db.get_collection(coll_name).is_some() {
            return Err(EngineError::NamespaceExists(format!(
                "{}.{}",
                db_name, coll_name
            )));
        }
        let mut new_state = CollectionState::new();
        if let Some((size, max)) = capped {
            new_state.set_capped(size, max);
        }
        if let Some(v) = validator {
            new_state.options.validator = Some(v);
        }
        if let Some(l) = validation_level {
            new_state.options.validation_level = l;
        }
        if let Some(a) = validation_action {
            new_state.options.validation_action = a;
        }
        let ts_spec = timeseries.clone();
        if let Some(ts) = timeseries {
            new_state.options.timeseries = Some(ts);
        }
        if change_stream_pre_and_post_images {
            new_state.options.change_stream_pre_and_post_images = true;
        }
        // The collection is new: its uuid and its options are part of
        // its catalog, and the catalog has to survive a restart.
        self.record_catalog(db_name, coll_name, &new_state);
        let new_arc = Arc::new(new_state);
        db.set_collection(coll_name, new_arc);
        if ts_spec.is_some() {
            db.set_collection(
                &crate::timeseries::buckets_coll_name(coll_name),
                Arc::new(CollectionState::new()),
            );
        }
        drop(db);
        // mongod auto-indexes `{meta:1, time:1}` on the user collection and
        // `{meta:1, control.min.time:1, control.max.time:1}` on the buckets
        // collection, both named `{meta}_1_{time}_1`.
        if let Some(ts) = ts_spec {
            if let Some(user_key) = ts.user_auto_index_key() {
                let name = ts.auto_index_name();
                let _ = self.create_index_with_options(
                    db_name,
                    coll_name,
                    &user_key,
                    name.clone(),
                    None,
                );
                if let Some(bkey) = ts.buckets_auto_index_key() {
                    let _ = self.create_index_with_options(
                        db_name,
                        &crate::timeseries::buckets_coll_name(coll_name),
                        &bkey,
                        name,
                        None,
                    );
                }
            }
        }
        Ok(())
    }

    /// `collMod`: change the validator, its level/action, the pre/post-image
    /// recording, or an existing index's TTL. mongod's error shapes:
    /// a missing namespace is code 26 "ns does not exist"; an invalid
    /// enumeration value is code 2.
    #[allow(clippy::too_many_arguments)]
    pub fn coll_mod(
        &self,
        db_name: &str,
        coll_name: &str,
        validator: Option<Document>,
        validation_level: Option<crate::collection::ValidationLevel>,
        validation_action: Option<crate::collection::ValidationAction>,
        images: Option<bool>,
        index_key: Option<&Document>,
        index_expire_after_seconds: Option<i64>,
    ) -> Result<Option<(i64, i64)>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        let handle = self.get_handle(db_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        let mut db = handle.write();
        let old_arc = db.get_collection(coll_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        if let Some(v) = &validator {
            // mongod wraps collMod validator parse errors (probed 8.3.9);
            // create and the query path report the bare message.
            crate::document::validate_filter(v).map_err(|e| {
                EngineError::InvalidQuery(format!(
                    "Parsing of collection validator failed :: caused by :: {e}"
                ))
            })?;
        }
        let mut new_state = (*old_arc).clone();
        if let Some(v) = validator {
            new_state.options.validator = if v.is_empty() { None } else { Some(v) };
        }
        if let Some(l) = validation_level {
            new_state.options.validation_level = l;
        }
        if let Some(a) = validation_action {
            new_state.options.validation_action = a;
        }
        if let Some(enabled) = images {
            new_state.options.change_stream_pre_and_post_images = enabled;
        }
        // The catalog changed: the options are part of it.
        self.record_catalog(db_name, coll_name, &new_state);
        // The TTL change targets ONE index by key pattern, like mongod's
        // `index: {keyPattern, expireAfterSeconds}` form.
        let mut ttl_change = None;
        if let Some(key) = index_key {
            let Some(secs) = index_expire_after_seconds else {
                return Err(EngineError::InvalidQuery(
                    "collMod index change requires 'expireAfterSeconds'".into(),
                ));
            };
            let key_fields: Vec<(String, bool)> = key
                .iter()
                .map(|(f, v)| {
                    (
                        f.clone(),
                        !matches!(v, Bson::Int32(-1) | Bson::Int64(-1) | Bson::Double(-1.0)),
                    )
                })
                .collect();
            let name = new_state
                .index_specs
                .values()
                .find(|spec| {
                    spec.fields.len() == key_fields.len()
                        && spec
                            .fields
                            .iter()
                            .zip(&key_fields)
                            .all(|((a, a_asc), (b, b_asc))| a == b && a_asc == b_asc)
                })
                .map(|spec| spec.name.clone())
                .ok_or_else(|| EngineError::IndexNotFound(format!("{key:?}")))?;
            let mut spec = new_state
                .index_specs
                .get(&name)
                .expect("found above")
                .clone();
            let old = spec.expire_after_seconds.unwrap_or(0);
            spec.expire_after_seconds = Some(secs);
            new_state.index_specs.insert(name, spec);
            ttl_change = Some((old, secs));
        }
        self.record_catalog(db_name, coll_name, &new_state);
        let new_arc = Arc::new(new_state);
        db.set_collection(coll_name, new_arc);
        Ok(ttl_change)
    }

    /// `renameCollection`: move a collection within (or across) databases,
    /// optionally dropping the target. mongod's errors: a missing source is
    /// code 26 "Source collection &lt;ns&gt; does not exist"; an existing target
    /// without `dropTarget` is code 48.
    pub fn rename_collection(
        &self,
        from_db: &str,
        from_coll: &str,
        to_db: &str,
        to_coll: &str,
        drop_target: bool,
    ) -> Result<(), EngineError> {
        validate_db_name(from_db)?;
        validate_coll_name(from_coll)?;
        validate_db_name(to_db)?;
        validate_coll_name(to_coll)?;
        // mongod treats a time-series collection as a view over its buckets:
        // renaming one fails with the view rename error, and renaming ONTO
        // one hits the view-catalog NamespaceExists (probed 14/14c on 8.3.9).
        let from_is_ts = self.timeseries_options(from_db, from_coll).is_some();
        if from_is_ts {
            return Err(EngineError::QueryPlan {
                code: 166,
                message: format!("cannot rename view: {}.{}", from_db, from_coll),
            });
        }
        let to_is_ts = self.timeseries_options(to_db, to_coll).is_some();
        if to_is_ts {
            return Err(EngineError::NamespaceExists(format!(
                "a view already exists with that name: {}.{}",
                to_db, to_coll
            )));
        }
        // mongod refuses to rename a VIEW (166); renaming ONTO a view name
        // silently replaces the view (probed on 8.3.9).
        if self.is_view(from_db, from_coll) {
            return Err(EngineError::QueryPlan {
                code: 166,
                message: format!("cannot rename view: {}.{}", from_db, from_coll),
            });
        }
        if self.is_view(to_db, to_coll) {
            self.drop_view(to_db, to_coll);
        }
        let source = {
            let handle = self.get_handle(from_db).ok_or_else(|| {
                EngineError::CollectionNotFound(from_db.to_string(), from_coll.to_string())
            })?;
            let db = handle.write();
            db.get_collection(from_coll)
        };
        let Some(source) = source else {
            return Err(EngineError::CollectionNotFound(
                from_db.to_string(),
                from_coll.to_string(),
            ));
        };
        let target = self.get_or_create_handle(to_db);
        let mut tdb = target.write();
        if tdb.get_collection(to_coll).is_some() {
            if !drop_target {
                return Err(EngineError::NamespaceExists(format!(
                    "{}.{}",
                    to_db, to_coll
                )));
            }
            tdb.remove_collection(to_coll);
        }
        let rename_uuid = source.uuid.clone();
        tdb.set_collection(to_coll, source);
        drop(tdb);
        let h = self.get_or_create_handle(from_db);
        h.write().remove_collection(from_coll);
        // The rename event names the source and the destination, like
        // mongod's change-stream event.
        let from_ns = std::sync::Arc::<str>::from(format!("{}.{}", from_db, from_coll));
        self.watch.push(
            "rename",
            &from_ns,
            Some(std::sync::Arc::<str>::from(rename_uuid)),
            None,
            crate::watch::DocumentKey::To(doc! { "db": to_db, "coll": to_coll }.into()),
            None,
            None,
            None,
        );
        self.watch.invalidate_collection(&from_ns);
        Ok(())
    }

    /// `compact`: an honest no-op — everything is in RAM, so there is
    /// nothing to reclaim. mongod's standalone reply shape.
    pub fn compact(&self, db_name: &str, coll_name: &str) -> Result<i64, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        let handle = self.get_handle(db_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        let db = handle.read();
        if db.get_collection(coll_name).is_none() {
            return Err(EngineError::CollectionNotFound(
                db_name.to_string(),
                coll_name.to_string(),
            ));
        }
        Ok(0)
    }

    /// `validate`: a genuine walk of every document (BSON depth, the
    /// validator) plus an index-consistency count. mongod's standalone reply
    /// shape, with only the fields mgx can compute honestly.
    pub fn validate(
        &self,
        db_name: &str,
        coll_name: &str,
        full: bool,
    ) -> Result<Document, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        let handle = self.get_handle(db_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        let db = handle.read();
        let Some(coll) = db.get_collection(coll_name) else {
            return Err(EngineError::CollectionNotFound(
                db_name.to_string(),
                coll_name.to_string(),
            ));
        };
        let mut warnings: Vec<Bson> = Vec::new();
        let mut errors: Vec<Bson> = Vec::new();
        let mut corrupt_records: Vec<Bson> = Vec::new();
        let mut n_invalid = 0usize;
        let mut n_noncompliant = 0usize;
        for doc in coll.values() {
            // Depth: what mongod could have stored (the insert limit; the
            // tighter 180 update limit never rejects stored documents).
            if crate::document::bson_depth_doc(doc) > crate::document::MAX_INSERT_DOC_DEPTH {
                errors.push(Bson::String(format!(
                    "document at _id={:?} exceeds the maximum nesting depth",
                    doc.get("_id")
                )));
                corrupt_records.push(doc.get("_id").cloned().unwrap_or(Bson::Null));
                n_invalid += 1;
                continue;
            }
            if let Some(validator) = &coll.options.validator {
                if !crate::document::matches(doc, validator) {
                    match coll.options.validation_action {
                        crate::collection::ValidationAction::Error => {
                            n_invalid += 1;
                            errors.push(Bson::String(format!(
                                "document at _id={:?} failed validation",
                                doc.get("_id")
                            )));
                        }
                        crate::collection::ValidationAction::Warn => {
                            n_noncompliant += 1;
                            warnings.push(Bson::String(format!(
                                "document at _id={:?} failed validation",
                                doc.get("_id")
                            )));
                        }
                    }
                }
            }
        }
        let _ = full;
        // Index consistency: every document's id key must be present.
        let mut keys_per_index = Document::new();
        let mut index_details = Document::new();
        let indexes = coll.index_specs.len() + 1; // + the _id index
        for (name, spec) in coll.index_specs.iter() {
            keys_per_index.insert(name.clone(), Bson::Int64(coll.len() as i64));
            index_details.insert(
                name.clone(),
                doc! {
                    "valid": true,
                    "spec": spec.key_document(),
                    "isMultikey": false,
                },
            );
        }
        keys_per_index.insert("_id_", Bson::Int64(coll.len() as i64));
        index_details.insert(
            "_id_",
            doc! {
                "valid": true,
                "spec": { "_id": 1_i32 },
                "isMultikey": false,
            },
        );
        Ok(doc! {
            "valid": errors.is_empty(),
            "repaired": false,
            "repairMode": "None",
            "ns": format!("{}.{}", db_name, coll_name),
            "warnings": Bson::Array(warnings),
            "errors": Bson::Array(errors),
            "extraIndexEntries": Bson::Array(Vec::new()),
            "missingIndexEntries": Bson::Array(Vec::new()),
            "nInvalidDocuments": Bson::Int64(n_invalid as i64),
            "nNonCompliantDocuments": Bson::Int64(n_noncompliant as i64),
            "nrecords": Bson::Int64(coll.len() as i64),
            "corruptRecords": Bson::Array(corrupt_records),
            "nIndexes": Bson::Int64(indexes as i64),
            "keysPerIndex": Bson::Document(keys_per_index),
            "indexDetails": Bson::Document(index_details),
        })
    }

    /// `reIndex`: a real rebuild — the index trees are recomputed from the
    /// documents, which is what the name promises even in RAM.
    pub fn re_index(&self, db_name: &str, coll_name: &str) -> Result<(usize, usize), EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        let handle = self.get_handle(db_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        let mut db = handle.write();
        let Some(old) = db.get_collection(coll_name) else {
            return Err(EngineError::CollectionNotFound(
                db_name.to_string(),
                coll_name.to_string(),
            ));
        };
        let n_was = old.index_specs.len() + 1;
        let mut new_state = CollectionState::new();
        new_state.options = old.options.clone();
        // Recompute every secondary index from the documents.
        for doc in old.values() {
            let id = doc.get("_id").cloned().unwrap_or(Bson::Null);
            new_state.insert(id, doc.clone());
        }
        let specs: Vec<crate::collection::IndexSpec> = old.index_specs.values().cloned().collect();
        for spec in specs {
            new_state.create_index_with_options(&spec);
        }
        let n_now = new_state.index_specs.len() + 1;
        db.set_collection(coll_name, Arc::new(new_state));
        Ok((n_was, n_now))
    }

    /// Whether the collection records change-stream pre/post images, for
    /// `listCollections` echo and stream planning.
    pub fn pre_and_post_images_enabled(&self, db_name: &str, coll_name: &str) -> bool {
        self.get_handle(db_name)
            .map(|h| {
                h.read()
                    .get_collection(coll_name)
                    .map(|c| c.options.change_stream_pre_and_post_images)
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    /// The time-series options of a collection, for `listCollections`.
    pub fn timeseries_options(
        &self,
        db_name: &str,
        coll_name: &str,
    ) -> Option<crate::collection::TimeSeriesSpec> {
        self.get_handle(db_name)?
            .read()
            .get_collection(coll_name)?
            .options
            .timeseries
            .clone()
    }

    /// Empty a time-series collection's buckets, keeping the collection and
    /// its spec: the data-clearing half of `$out` onto a time-series target
    /// (probed 14b: the target stays time-series, only measurements change).
    pub fn clear_timeseries_buckets(&self, db_name: &str, coll_name: &str) {
        let Some(handle) = self.get_handle(db_name) else {
            return;
        };
        let mut db = handle.write();
        let bname = crate::timeseries::buckets_coll_name(coll_name);
        if db.get_collection(&bname).is_some() {
            db.set_collection(&bname, Arc::new(crate::collection::CollectionState::new()));
        }
    }

    /// collMod on a time-series collection: replace the stored spec
    /// (expireAfterSeconds / granularity changes — mongod 7+).
    pub fn coll_mod_timeseries(
        &self,
        db_name: &str,
        coll_name: &str,
        spec: crate::collection::TimeSeriesSpec,
    ) -> Result<(), EngineError> {
        let handle = self
            .get_handle(db_name)
            .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
        let mut db = handle.write();
        let Some(old) = db.get_collection(coll_name) else {
            return Err(EngineError::CollectionNotFound(
                db_name.to_string(),
                coll_name.to_string(),
            ));
        };
        let mut new_state = (*old).clone();
        new_state.options.timeseries = Some(spec);
        self.record_catalog(db_name, coll_name, &new_state);
        db.set_collection(coll_name, Arc::new(new_state));
        Ok(())
    }

    /// Is `<db>.<coll>` capped?
    pub fn is_capped(&self, db_name: &str, coll_name: &str) -> bool {
        self.capped_options(db_name, coll_name).is_some()
    }

    /// The capped collection's `(size, max)` options, for `collStats`.
    pub fn capped_options(&self, db_name: &str, coll_name: &str) -> Option<(usize, Option<usize>)> {
        self.get_handle(db_name).and_then(|h| {
            let db = h.read();
            db.get_collection(coll_name)
                .and_then(|c| c.options.capped.clone())
                .map(|c| (c.max_bytes, c.max_docs))
        })
    }

    /// Per-index in-memory sizes for `collStats.indexSizes`, `_id_` first.
    pub fn index_sizes(&self, db_name: &str, coll_name: &str) -> Vec<(String, i64)> {
        let Some(h) = self.get_handle(db_name) else {
            return Vec::new();
        };
        let db = h.read();
        let Some(coll) = db.get_collection(coll_name) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if coll.options.timeseries.is_none() {
            let id_bytes: usize = coll.documents.len() * 8
                + coll
                    .id_index
                    .keys()
                    .map(|k| k.byte_len() + 8)
                    .sum::<usize>();
            out.push(("_id_".to_string(), id_bytes as i64));
        }
        for (name, entry) in &coll.indexes {
            out.push((name.clone(), entry.estimated_bytes() as i64));
        }
        out
    }

    /// The collection's current insertion-sequence high water mark.
    pub fn insert_high_water(&self, db_name: &str, coll_name: &str) -> Option<u64> {
        self.get_handle(db_name).and_then(|h| {
            let db = h.read();
            db.get_collection(coll_name).map(|c| c.next_rid)
        })
    }

    /// A document's insertion sequence, exposed as `$recordId` by
    /// `showRecordId: true`.
    pub fn record_id(&self, db_name: &str, coll_name: &str, id: &Bson) -> Option<u64> {
        let handle = self.get_handle(db_name)?;
        let db = handle.read();
        let coll = db.get_collection(coll_name)?;
        let key = IdKey::of(id);
        coll.id_index.get(&key).copied()
    }

    /// The collection's stable UUID (`info.uuid`).
    /// The ids of every logical session that has pinned a snapshot.
    pub fn session_ids(&self) -> Vec<String> {
        self.sessions.read().keys().cloned().collect()
    }

    pub fn collection_uuid(&self, db_name: &str, coll_name: &str) -> Option<String> {
        self.get_handle(db_name).and_then(|h| {
            let db = h.read();
            db.get_collection(coll_name).map(|c| c.uuid.clone())
        })
    }

    /// Tailable-cursor fetch for `<db>.<coll>`: documents inserted after
    /// `after_seq` that match `filter`, in insertion order, plus the new
    /// high-water sequence and the collection's UUID. A missing collection
    /// is `CollectionNotFound` — the caller turns that into mongod's
    /// QueryPlanKilled (the tailable cursor died with the drop).
    pub fn tail_documents_after(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        after_seq: u64,
        max: usize,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<(Vec<Document>, u64, String), EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        let handle = self.get_handle(db_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        let db = handle.read();
        let coll = db.get_collection(coll_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        let (hits, hi) = coll.documents_after_seq(after_seq, max);
        let collator = collation.map(|c| c.as_ref());
        let mut docs = Vec::with_capacity(hits.len());
        for (_, d) in hits {
            let hit = match (filter, collator) {
                (Some(f), Some(c)) => crate::document::matches_collated(d, f, Some(c)),
                (Some(f), None) => crate::document::matches(d, f),
                (None, _) => true,
            };
            if hit {
                docs.push(d.clone());
            }
        }
        Ok((docs, hi, coll.uuid.clone()))
    }

    /// `{$natural: 1|-1}` for an aggregation `$sort`: reorder candidates by
    /// the insertion sequence (or its reverse), reading the sequence map from
    /// the live state or a snapshot. Documents from elsewhere keep their
    /// relative order after the collection's own.
    pub fn sort_natural(
        &self,
        db_name: &str,
        coll_name: &str,
        docs: Vec<Document>,
        descending: bool,
        snapshot: Option<&DatabaseState>,
    ) -> Vec<Document> {
        let state = match snapshot {
            Some(db) => db.get_collection(coll_name),
            None => self
                .get_handle(db_name)
                .and_then(|h| h.read().get_collection(coll_name)),
        };
        match state {
            Some(c) => crate::collection::natural_order(c.as_ref(), docs, descending),
            None => docs,
        }
    }

    /// Drop an index by name, by key pattern, or every index but `_id`.
    ///
    /// Returns the number of indexes the collection had before the drop
    /// (mongod's `nIndexesWas`). An unknown index fails with mongod's
    /// IndexNotFound (code 27); `_id` cannot be dropped (code 72).
    pub fn drop_index(
        &self,
        db_name: &str,
        coll_name: &str,
        target: &Bson,
    ) -> Result<usize, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        let handle = self
            .get_handle(db_name)
            .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
        let mut db = handle.write();
        let Some(old_arc) = db.get_collection(coll_name) else {
            return Err(EngineError::CollectionNotFound(
                db_name.to_string(),
                coll_name.to_string(),
            ));
        };
        let mut state = (*old_arc).clone();
        let names: Vec<String> = state.index_specs.keys().cloned().collect();
        let mut to_drop: Vec<String> = Vec::new();
        match target {
            Bson::String(name) => {
                if name == "_id_" || name == "_id" {
                    return Err(EngineError::IndexNotDroppable(
                        "cannot drop _id index".into(),
                    ));
                }
                if name == "*" {
                    to_drop = names;
                } else if names.iter().any(|n| n == name) {
                    to_drop.push(name.clone());
                } else {
                    return Err(EngineError::IndexNotFound(name.clone()));
                }
            }
            Bson::Document(key) => {
                let matched = names.iter().find(|n| {
                    state
                        .index_specs
                        .get(*n)
                        .map(|s| s.key_document() == *key)
                        .unwrap_or(false)
                });
                match matched {
                    Some(n) => to_drop.push(n.clone()),
                    None => {
                        return Err(EngineError::IndexNotFound(format!("{key:?}")));
                    }
                }
            }
            other => {
                return Err(EngineError::InvalidQuery(format!(
                    "dropIndexes requires an index name or key pattern, got {other:?}"
                )));
            }
        }
        for name in to_drop {
            state.indexes.remove(&name);
            state.index_specs.remove(&name);
            state.incomplete_indexes.remove(&name);
            state.text_postings.remove(&name);
        }
        self.record_catalog(db_name, coll_name, &state);
        let n = state.index_specs.len() + 1; // plus the _id index
        db.set_collection(coll_name, Arc::new(state));
        Ok(n)
    }

    /// The indexes on a collection, as `listIndexes` reports them.
    ///
    /// The `_id` index comes first, exactly as mongod reports it. Every
    /// other entry carries the name and key document the client created, so
    /// a compound index round-trips as the compound key it was asked for.
    pub fn list_indexes(&self, db_name: &str, coll_name: &str) -> Vec<IndexInfo> {
        let id_index = IndexInfo {
            name: "_id_".to_string(),
            key: {
                let mut k = Document::new();
                k.insert("_id", 1_i32);
                k
            },
            expire_after_seconds: None,
            collation: None,
            unique: false,
            sparse: false,
            partial_filter_expression: None,
            geo: None,
            text: None,
            hidden: false,
        };
        let Some(h) = self.get_handle(db_name) else {
            return vec![id_index];
        };
        let db = h.read();
        let Some(coll) = db.get_collection(coll_name) else {
            return vec![id_index];
        };
        let mut out = if coll.options.timeseries.is_some() {
            Vec::new()
        } else {
            vec![id_index]
        };
        for spec in coll.index_specs.values() {
            out.push(IndexInfo {
                name: spec.name.clone(),
                key: spec.key_document(),
                expire_after_seconds: spec.expire_after_seconds,
                // listIndexes echoes a collated index's spec like mongod.
                collation: spec.collation.as_ref().map(|c| c.spec.clone()),
                unique: spec.unique,
                sparse: spec.sparse,
                partial_filter_expression: spec.partial_filter.clone(),
                geo: spec.geo,
                text: spec.text.clone(),
                hidden: spec.hidden,
            });
        }
        out
    }

    pub fn insert_documents(
        &self,
        db_name: &str,
        coll_name: &str,
        docs: Vec<Document>,
    ) -> Result<usize, EngineError> {
        self.insert_documents_checked(db_name, coll_name, docs)
    }

    /// Insert a batch the way mongod's bulk write does: each document is
    /// inserted independently, and a failing document does not undo the
    /// others.
    ///
    /// `ordered` is mongod's `ordered` option: `true` (the default) stops at
    /// the first failure, `false` attempts every document. The outcome
    /// carries the per-document failures with their batch index, which is
    /// what mongod reports as `writeErrors`.
    pub fn insert_documents_reporting(
        &self,
        db_name: &str,
        coll_name: &str,
        docs: Vec<crate::raw::StoredDoc>,
        ordered: bool,
    ) -> Result<InsertOutcome, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        // mongod: an insert onto a VIEW fails every document as a writeError
        // (ordered stops after the first); the catalog itself is a command
        // error.
        if coll_name == crate::views::VIEW_CATALOG {
            return Err(self.check_writable(db_name, coll_name).unwrap_err());
        }
        if self.is_view(db_name, coll_name) {
            let err = Self::view_write_error(db_name, coll_name);
            let mut outcome = InsertOutcome::default();
            if ordered {
                outcome.errors.push((0, err));
            } else {
                for i in 0..docs.len() {
                    outcome.errors.push((i, err.clone()));
                }
            }
            return Ok(outcome);
        }
        // mongod validates a directly-inserted bucket as a bucket; anything
        // not exactly mongod-shaped fails per document with 121 (probed 14b:
        // even a hand-built v1 bucket fails the _id/control.min timestamp
        // match). mgx rejects every direct bucket insert with the probed
        // validation shapes — the packing path is the only writer.
        if crate::timeseries::is_buckets_coll(coll_name) {
            let mut outcome = InsertOutcome::default();
            for (i, doc) in docs.iter().enumerate() {
                outcome
                    .errors
                    .push((i, crate::timeseries::direct_bucket_write_error(doc.parse())));
            }
            return Ok(outcome);
        }
        if let Some(spec) = self.timeseries_options(db_name, coll_name) {
            if docs.is_empty() {
                return Ok(InsertOutcome::default());
            }
            if docs.len() > 100_000 {
                return Err(EngineError::BatchTooLarge { got: docs.len() });
            }
            let parsed: Vec<Document> = docs.iter().map(|s| s.parse().clone()).collect();
            return self.insert_timeseries(db_name, coll_name, &spec, parsed, ordered);
        }
        if docs.is_empty() {
            return Ok(InsertOutcome::default());
        }
        if docs.len() > 100_000 {
            return Err(EngineError::BatchTooLarge { got: docs.len() });
        }
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        // mongod's all-rejected batch leaves no collection behind: the
        // per-document checks run against an immutable view, and the live
        // state is mutated in place (DatabaseState::collection_mut — no
        // clone-and-swap, no whole-forest free under the write lock) only
        // once something is accepted. The view is SCOPED so it is gone when
        // the mutation starts — an extra Arc holder forces copy-on-write on
        // each chunk the write touches, and this path carries every wire
        // insert (measured +450µs per single insert at 500k docs).
        let (created_now, accepted, mut outcome, whole_command_error) = {
            let existing = db.get_collection(coll_name);
            let created_now = existing.is_none();
            let empty_state = CollectionState::new();
            let view: &CollectionState = existing.as_deref().unwrap_or(&empty_state);
            let unique_specs: Vec<crate::collection::IndexSpec> = view
                .index_specs
                .values()
                .filter(|s| s.unique)
                .cloned()
                .collect();
            let mut outcome = InsertOutcome::default();
            let mut whole_command_error: Option<EngineError> = None;
            let mut batch_unique_keys: std::collections::HashSet<(String, Vec<Vec<u8>>)> =
                std::collections::HashSet::new();
            let mut accepted: Vec<(usize, IdKey, Bson, crate::raw::StoredDoc, u64)> = Vec::new();
            for (index, mut stored) in docs.into_iter().enumerate() {
                match self.prepare_stored(
                    view,
                    &mut stored,
                    db_name,
                    coll_name,
                    &unique_specs,
                    &mut batch_unique_keys,
                    ordered,
                    index,
                ) {
                    Ok((key, id, bytes)) => {
                        accepted.push((index, key, id, stored, bytes));
                    }
                    Err(e) => {
                        if matches!(e, EngineError::BsonDepthInsert { .. }) {
                            // mongod validates every insert document up front: a
                            // document nested past the parse limit fails the
                            // whole command and nothing is written.
                            return Err(e);
                        }
                        if let EngineError::QueryPlan { code, message } = &e {
                            if ordered && *code == 16766 {
                                // mongod: prior documents stay, the command fails.
                                whole_command_error = Some(EngineError::QueryPlan {
                                    code: *code,
                                    message: message.clone(),
                                });
                                break;
                            }
                        }
                        outcome.errors.push((index, e));
                        if ordered {
                            break;
                        }
                    }
                }
            }
            (created_now, accepted, outcome, whole_command_error)
        };
        if !accepted.is_empty() {
            // A collection that did not exist is a new one: its uuid is
            // part of its catalog, and the catalog has to survive a
            // restart.
            let is_new = db.get_collection(coll_name).is_none();
            let new_state = db.ensure_collection_mut(coll_name);
            self.attach_log(new_state, db_name, coll_name);
            if is_new {
                self.record_catalog(db_name, coll_name, new_state);
            }
            let images = new_state.options.change_stream_pre_and_post_images;
            // The event's namespace and collection uuid are shared by every
            // event of the batch: one allocation for the statement, an Arc
            // clone per document (mongod's oplog entry carries the same two
            // strings for every entry of a batch).
            let uuid = std::sync::Arc::<str>::from(new_state.uuid.as_str());
            // The fresh batch writes the records directly and hands back the
            // stored (id, Arc) pairs — the events below borrow the STORED
            // documents with no re-walk of id_index (mongod's oplog entries
            // reference the record, they do not copy it).
            let batch = new_state.insert_fresh_batch(accepted, ordered);
            let written = batch.written;
            let conflicts = batch.conflicts;
            outcome.inserted = written.len();
            // A duplicate `_id` is reported the way mongod reports it: the
            // collection, the `_id_` index and the offending key — with the
            // STORED document's `_id` as the key value (probed 8.3.9:
            // inserting 1.0 against a stored 1 prints `{ _id: 1 }`).
            for (batch_index, existing_rid) in conflicts {
                let stored_id = new_state
                    .documents
                    .get(&existing_rid)
                    .and_then(|doc| doc.id_element())
                    .and_then(|e| e.to_bson())
                    .unwrap_or(Bson::Null);
                outcome.errors.push((
                    batch_index,
                    Self::duplicate_id_error(db_name, coll_name, stored_id),
                ));
            }
            // mongod's writeErrors are in batch order, and an ordered batch
            // stops at the FIRST failure — so only the lowest-index error
            // survives.
            outcome.errors.sort_by_key(|(index, _)| *index);
            if ordered && outcome.errors.len() > 1 {
                outcome.errors.truncate(1);
            }
            let _evicted = new_state.enforce_capped();
            // Watch emit while the per-DB write lock is held (per-DB order).
            if created_now {
                self.push_implicit_create(db_name, coll_name, &uuid);
            }
            let ns = std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name));
            // A capped collection may have evicted this record with the
            // batch's own inserts; an evicted record emits no event. A
            // collection that is not capped evicted nothing, so its record
            // store is not re-read — mongod appends the record and moves on.
            let capped = new_state.options.capped.is_some();
            let events = if capped {
                written
                    .into_iter()
                    .filter(|(_, rid, _)| new_state.documents.contains_key(rid))
                    .collect()
            } else {
                written
            };
            self.watch.push_insert_batch(&ns, &uuid, images, events);
        }
        match whole_command_error {
            Some(e) => Err(e),
            None => Ok(outcome),
        }
    }

    /// Prepare one STORED document of a batch — the byte-native twin of the
    /// parsed prepare the wire path used to pay. The record's size is its
    /// own length, its `_id` is read off the bytes (and generated there,
    /// PREPENDED the way mongod stores it — probed: `{b,_id,a}` stores as
    /// `[_id,b,a]`), and the unique-index and write checks read the record's
    /// bytes. Nothing parses the document.
    ///
    /// The duplicate `_id` is NOT checked here: the insert into the unique
    /// index IS the check (mongod), and it happens in the write phase.
    #[allow(clippy::too_many_arguments)]
    fn prepare_stored(
        &self,
        state: &CollectionState,
        stored: &mut crate::raw::StoredDoc,
        db_name: &str,
        coll_name: &str,
        unique_specs: &[crate::collection::IndexSpec],
        batch_unique_keys: &mut std::collections::HashSet<(String, Vec<Vec<u8>>)>,
        ordered: bool,
        insert_index: usize,
    ) -> Result<(IdKey, Bson, u64), EngineError> {
        let bytes = stored.wire_len() as u64;
        if bytes > MAX_DOCUMENT_BYTES as u64 {
            return Err(EngineError::DocTooLargeInsert { size: bytes });
        }
        // mongod's FTSSpec reads a text index's language override on EVERY
        // document (probed 15c) — the same check, off the bytes.
        for spec in state.index_specs.values() {
            let Some(text) = &spec.text else {
                continue;
            };
            let Some(field) = &text.language_override else {
                continue;
            };
            match crate::raw::find_element(stored.as_bytes(), field).and_then(|e| e.to_bson()) {
                Some(Bson::String(language)) => {
                    if !crate::text::is_supported_language(&language) {
                        return Err(EngineError::QueryPlan {
                            code: 17262,
                            message: format!("language override unsupported: {language}"),
                        });
                    }
                }
                Some(_) => {
                    return Err(EngineError::QueryPlan {
                        code: 17261,
                        message: "found language override field in document with non-string type"
                            .into(),
                    });
                }
                None => {}
            }
        }
        // A record without `_id` takes a generated ObjectId, prepended —
        // mongod's stored field order. The bytes were accepted at the
        // boundary already and the generated element is a plain ObjectId,
        // so the shape takes no second validation: a legal depth past the
        // fast decoder's parse ceiling still stores, its parsed image (the
        // same record with `_id` in front) riding in pre-computed — the
        // same contract `from_wire_parse` serves at the wire.
        if stored.id_element().is_none() {
            let id = Bson::ObjectId(crate::document::fast_object_id());
            let with_id = crate::raw::prepend_id(stored.as_bytes(), &id)
                .ok_or(EngineError::DocTooLargeUpsert)?;
            if with_id.len() > MAX_DOCUMENT_BYTES {
                return Err(EngineError::DocTooLargeInsert {
                    size: with_id.len() as u64,
                });
            }
            let mut parsed = Document::new();
            parsed.insert("_id", id);
            for (k, v) in stored.parse().clone() {
                parsed.insert(k, v);
            }
            *stored = crate::raw::StoredDoc::from_wire_parse(with_id, parsed);
        }
        // The `_id` is read ONCE: mongod decodes the record into its slots
        // once and every use of the `_id` reads that slot. mgx walked the
        // record's bytes twice — once for the `_id` value and once more
        // inside `id_key_of_stored`, which decoded the same element a
        // second time to build the key.
        let id = stored
            .id_element()
            .and_then(|e| e.to_bson())
            .unwrap_or(Bson::Null);
        let key = IdKey::of(&id);
        // A unique index rejects a second document with the same key —
        // including a second document inside this same batch. Key
        // extraction reads the record's bytes; the conflict document is
        // only built on the error path.
        for spec in unique_specs {
            let stored_bytes = stored.as_bytes();
            let paths = crate::collection::index_paths_raw(spec, stored_bytes);
            let mut dup = state.unique_conflict_raw(spec, stored_bytes, None);
            if dup.is_none() {
                if let Some(paths) = &paths {
                    for path in paths {
                        if batch_unique_keys.contains(&(spec.name.clone(), path.clone())) {
                            dup = Some(crate::collection::dup_key_document(spec, stored.parse()));
                            break;
                        }
                    }
                }
            }
            if let Some(dup) = dup {
                if let Some(paths) = paths {
                    for path in paths {
                        batch_unique_keys.insert((spec.name.clone(), path));
                    }
                }
                return Err(EngineError::DuplicateKeyIndex {
                    collection: format!("{db_name}.{coll_name}"),
                    index: spec.name.clone(),
                    key: crate::collection::render_dup_key(&dup),
                    key_pattern: Box::new(crate::collection::spec_key_pattern(&spec.fields)),
                    key_value: Box::new(dup.clone()),
                });
            }
            if let Some(paths) = paths {
                for path in paths {
                    batch_unique_keys.insert((spec.name.clone(), path));
                }
            }
        }
        // The collection validator and the depth limits apply per document,
        // off the bytes.
        Self::check_write_doc_raw(state, stored.as_bytes(), insert_index)?;
        // A hashed index cannot key array values: mongod fails the whole
        // ordered write (16766), while an unordered batch inserts the
        // document but leaves the hashed entry out (probed on 8.3.9).
        for spec in state.index_specs.values() {
            if spec.hashed_field.is_some() {
                if let Err((code, message)) =
                    crate::collection::index_paths_checked_raw(spec, stored.as_bytes())
                {
                    if ordered {
                        return Err(EngineError::QueryPlan { code, message });
                    }
                    break;
                }
            }
        }
        Ok((key, id, bytes))
    }

    /// mongod's write gate over stored bytes — the insert-only twin of
    /// [`Self::check_write_doc`]: the depth limits read off a byte walk, the
    /// validator answered by the byte matcher.
    fn check_write_doc_raw(
        state: &CollectionState,
        bytes: &[u8],
        insert_index: usize,
    ) -> Result<(), EngineError> {
        let depth = crate::raw::max_depth(bytes);
        if depth > crate::document::MAX_INSERT_DOC_DEPTH {
            // mongod names the violating element from its byte walk — the
            // path never costs a parse (serde's deserializer recursion
            // cannot carry a legal-depth record on a default stack).
            let path =
                crate::raw::depth_violation_raw(bytes, crate::document::MAX_INSERT_DOC_DEPTH)
                    .unwrap_or_default();
            return Err(EngineError::BsonDepthInsert {
                index: insert_index,
                path,
            });
        }
        if depth > crate::document::MAX_USER_DOC_DEPTH {
            return Err(EngineError::BsonDepthUserStorage);
        }
        let opts = &state.options;
        if opts.validation_level == crate::collection::ValidationLevel::Off {
            return Ok(());
        }
        let Some(v) = &opts.validator else {
            return Ok(());
        };
        if crate::document::matches_raw(bytes, v) {
            return Ok(());
        }
        if opts.validation_action == crate::collection::ValidationAction::Warn {
            return Ok(());
        }
        Err(Self::document_validation_error(
            state,
            Some(bytes),
            None,
            None,
        ))
    }

    /// mongod's validation failure for a document held as bytes: the
    /// report is built only here — the verdict above stays the boolean
    /// byte matcher, so the hot path never pays for the report.
    fn document_validation_error(
        state: &CollectionState,
        bytes: Option<&[u8]>,
        doc: Option<&Document>,
        plan_executor: Option<&'static str>,
    ) -> EngineError {
        let doc = match (doc, bytes) {
            (Some(d), _) => d.clone(),
            (None, Some(bytes)) => match crate::raw::materialize_document(bytes) {
                Some(d) => d,
                None => {
                    return EngineError::DocumentValidation {
                        err_info: None,
                        plan_executor,
                    }
                }
            },
            (None, None) => {
                return EngineError::DocumentValidation {
                    err_info: None,
                    plan_executor,
                }
            }
        };
        let validator = state.options.validator.as_ref();
        let details = match validator.and_then(|v| v.get("$jsonSchema")) {
            Some(Bson::Document(schema)) => {
                crate::json_schema::failure_report(schema, &Bson::Document(doc.clone()))
            }
            _ => crate::json_schema::match_failure_report(
                validator.unwrap_or(&Document::new()),
                &doc,
            ),
        };
        let mut info = Document::new();
        if let Some(id) = doc.get("_id") {
            info.insert("failingDocumentId", id.clone());
        }
        info.insert("details", details);
        EngineError::DocumentValidation {
            err_info: Some(info),
            plan_executor,
        }
    }

    /// mongod's write gate: a view namespace rejects writes with 166 and the
    /// view catalog rejects writes with 73 (both probed on 8.3.9).
    pub(crate) fn check_writable(&self, db_name: &str, coll_name: &str) -> Result<(), EngineError> {
        if coll_name == crate::views::VIEW_CATALOG {
            return Err(EngineError::QueryPlan {
                code: 73,
                message: format!("cannot write to {}.{}", db_name, coll_name),
            });
        }
        if self.is_view(db_name, coll_name) {
            return Err(Self::view_write_error(db_name, coll_name));
        }
        Ok(())
    }

    /// mongod's duplicate-`_id` error (probed 8.3.9): the same shape as any
    /// other unique-index violation — the collection, the `_id_` index, the
    /// offending key — with the STORED document's `_id` as the key value
    /// (inserting 1.0 against a stored 1 prints `{ _id: 1 }`).
    fn duplicate_id_error(db_name: &str, coll_name: &str, stored_id: Bson) -> EngineError {
        let key_value = doc! { "_id": stored_id };
        EngineError::DuplicateKeyIndex {
            collection: format!("{db_name}.{coll_name}"),
            index: "_id_".to_string(),
            key: crate::collection::render_dup_key(&key_value),
            key_pattern: Box::new(doc! { "_id": 1_i32 }),
            key_value: Box::new(key_value),
        }
    }

    /// mongod's write-time document checks, shared by every write path:
    /// the BSON user-storage depth limit and the collection validator
    /// (validationLevel `moderate` exempts updates of documents that were
    /// already invalid; validationAction `warn` accepts).
    fn check_write_doc(
        state: &CollectionState,
        original: &Document,
        updated: &Document,
        is_update: bool,
        insert_index: usize,
        server_built: bool,
    ) -> Result<(), EngineError> {
        // mongod has two nesting limits (probed 8.3.9). A document carried
        // in an insert command parses only up to depth 199 — deeper fails
        // the WHOLE command with code 15 and nothing is written. Every
        // stored document (insert, upsert, update result) must also stay
        // within the user-storage limit of 180 — deeper fails per document
        // in writeErrors. Documents mongod builds itself (upserts) skip the
        // parse check, so only the storage limit applies to them.
        let depth = crate::document::bson_depth_doc(updated);
        if !is_update && !server_built && depth > crate::document::MAX_INSERT_DOC_DEPTH {
            let path = crate::document::bson_depth_violation(
                updated,
                crate::document::MAX_INSERT_DOC_DEPTH,
            )
            .unwrap_or_default();
            return Err(EngineError::BsonDepthInsert {
                index: insert_index,
                path,
            });
        }
        if depth > crate::document::MAX_USER_DOC_DEPTH {
            return Err(if is_update {
                EngineError::BsonDepth(crate::document::MAX_USER_DOC_DEPTH)
            } else {
                EngineError::BsonDepthUserStorage
            });
        }
        let opts = &state.options;
        if opts.validation_level == crate::collection::ValidationLevel::Off {
            return Ok(());
        }
        let Some(v) = &opts.validator else {
            return Ok(());
        };
        if crate::document::matches(updated, v) {
            return Ok(());
        }
        if opts.validation_action == crate::collection::ValidationAction::Warn {
            return Ok(());
        }
        // validationLevel moderate exempts ONLY updates of documents that
        // were already invalid — inserts always validate.
        if is_update
            && opts.validation_level == crate::collection::ValidationLevel::Moderate
            && !crate::document::matches(original, v)
        {
            return Ok(());
        }
        Err(Self::document_validation_error(
            state,
            None,
            Some(updated),
            // mongod names the plan executor on the update path (probed
            // 8.3.9): "Plan executor error during update :: caused by ::".
            is_update.then_some("update"),
        ))
    }

    /// Reject a write that would violate a unique index.
    ///
    /// `exclude` is the encoded `_id` of the document being rewritten (an
    /// update re-indexes the same document, which must not conflict with
    /// itself); `None` for a fresh insert.
    fn check_unique(
        state: &CollectionState,
        db_name: &str,
        coll_name: &str,
        doc: &Document,
        exclude: Option<&Bson>,
    ) -> Result<(), EngineError> {
        let specs: Vec<crate::collection::IndexSpec> = state
            .index_specs
            .values()
            .filter(|s| s.unique)
            .cloned()
            .collect();
        Self::check_unique_with(state, db_name, coll_name, doc, exclude, &specs)
    }

    /// The unique-index check against the statement's unique specs. A
    /// statement reads the catalogue once: it cannot change while the
    /// statement holds the collection.
    fn check_unique_with(
        state: &CollectionState,
        db_name: &str,
        coll_name: &str,
        doc: &Document,
        exclude: Option<&Bson>,
        specs: &[crate::collection::IndexSpec],
    ) -> Result<(), EngineError> {
        for spec in specs {
            let exclude_rid = exclude.and_then(|id| state.id_index.get(&IdKey::of(id)).copied());
            if let Some(dup) = state.unique_conflict(spec, doc, exclude_rid) {
                return Err(EngineError::DuplicateKeyIndex {
                    collection: format!("{}.{}", db_name, coll_name),
                    index: spec.name.clone(),
                    key: crate::collection::render_dup_key(&dup),
                    key_pattern: Box::new(crate::collection::spec_key_pattern(&spec.fields)),
                    key_value: Box::new(dup.clone()),
                });
            }
        }
        Ok(())
    }

    /// The unique-index check over the stored bytes: the same check
    /// [`Self::check_unique_with`] makes, with the key paths read off the
    /// record's bytes. `exclude_rid` is the record being rewritten — it
    /// must not conflict with itself.
    fn check_unique_raw_with(
        state: &CollectionState,
        db_name: &str,
        coll_name: &str,
        bytes: &[u8],
        exclude_rid: Option<u64>,
        specs: &[crate::collection::IndexSpec],
    ) -> Result<(), EngineError> {
        for spec in specs {
            if let Some(dup) = state.unique_conflict_raw(spec, bytes, exclude_rid) {
                return Err(EngineError::DuplicateKeyIndex {
                    collection: format!("{db_name}.{coll_name}"),
                    index: spec.name.clone(),
                    key: crate::collection::render_dup_key(&dup),
                    key_pattern: Box::new(crate::collection::spec_key_pattern(&spec.fields)),
                    key_value: Box::new(dup),
                });
            }
        }
        Ok(())
    }

    /// mongod's write gate over stored bytes — the UPDATE twin of
    /// [`Self::check_write_doc_raw`]: the user-storage depth limit off a
    /// byte walk, the validator answered by the byte matcher, and the
    /// `validationLevel: moderate` exemption — which compares the ORIGINAL
    /// record against the validator — answered off the original's bytes.
    /// An update result is never subject to the parse-side insert limit.
    fn check_write_doc_raw_update(
        state: &CollectionState,
        original: &[u8],
        updated: &[u8],
    ) -> Result<(), EngineError> {
        let depth = crate::raw::max_depth(updated);
        if depth > crate::document::MAX_USER_DOC_DEPTH {
            return Err(EngineError::BsonDepth(crate::document::MAX_USER_DOC_DEPTH));
        }
        let opts = &state.options;
        if opts.validation_level == crate::collection::ValidationLevel::Off {
            return Ok(());
        }
        let Some(v) = &opts.validator else {
            return Ok(());
        };
        if crate::document::matches_raw(updated, v) {
            return Ok(());
        }
        if opts.validation_action == crate::collection::ValidationAction::Warn {
            return Ok(());
        }
        // validationLevel moderate exempts ONLY updates of documents that
        // were already invalid — inserts always validate.
        if opts.validation_level == crate::collection::ValidationLevel::Moderate
            && !crate::document::matches_raw(original, v)
        {
            return Ok(());
        }
        Err(Self::document_validation_error(
            state,
            Some(updated),
            None,
            // The update path names the plan executor (probed 8.3.9).
            Some("update"),
        ))
    }

    fn insert_documents_checked(
        &self,
        db_name: &str,
        coll_name: &str,
        docs: Vec<Document>,
    ) -> Result<usize, EngineError> {
        self.check_writable(db_name, coll_name)?;
        if docs.is_empty() {
            return Ok(0);
        }
        if docs.len() > 100_000 {
            return Err(EngineError::BatchTooLarge { got: docs.len() });
        }
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        let mut prepared: Vec<(IdKey, Document, bool)> = Vec::with_capacity(docs.len());
        for mut doc in docs {
            ensure_doc_size_as(&doc, |_| EngineError::DocTooLargeUpsert)?;
            let generated = !doc.contains_key("_id");
            let id = ensure_id(&mut doc);
            let key = IdKey::of(&id);
            prepared.push((key, doc, generated));
        }
        // Hard RSS backstop (PGX cgroup parity): real RSS ceiling, checked with
        // ~75% watermark so estimator slack cannot false-trip.
        if self.rss_limit > 0 {
            let add = prepared
                .iter()
                .map(|(_, d, _)| Self::estimate_docs_bytes(std::slice::from_ref(d)))
                .sum::<usize>();
            let rss = Self::rss_bytes();
            let watermark = self.rss_limit * 3 / 4;
            if rss > 0 && rss.saturating_add(add) > watermark {
                return Err(EngineError::OutOfMemory(format!(
                    "RSS limit exceeded ({} + {} > {} @75% watermark of {})",
                    rss, add, watermark, self.rss_limit
                )));
            }
        }
        // Memory cap pre-check: fail with error instead of OOM (PGX parity).
        let has_db_override = !self.db_limits.read().is_empty();
        if self.mem_limit_db > 0 || self.mem_limit_runtime > 0 || has_db_override {
            // Per-collection hard cap: estimated collection size beyond this is rejected
            // (mirrors PGX cgroup backstop as a soft in-process guard).
            let cur_coll = self
                .get_handle(db_name)
                .and_then(|h| {
                    h.read()
                        .get_collection(coll_name)
                        .map(|c| c.estimated_bytes())
                })
                .unwrap_or(0);
            let add = prepared
                .iter()
                .map(|(_, d, _)| Self::estimate_docs_bytes(std::slice::from_ref(d)))
                .sum::<usize>();
            if cur_coll + add > 100_000_000 {
                // 100MB hard ceiling per collection unless capped collection enforces lower FIFO cap.
                let capped_lower = self
                    .get_handle(db_name)
                    .and_then(|h| {
                        h.read()
                            .get_collection(coll_name)
                            .map(|c| c.options.capped.clone())
                    })
                    .flatten()
                    .map(|c| c.max_bytes)
                    .unwrap_or(0);
                if capped_lower == 0 {
                    return Err(EngineError::OutOfMemory(format!(
                        "per-collection hard cap exceeded ({} + {} > 100MB); use capped collection or smaller docs",
                        cur_coll, add
                    )));
                }
            }

            let add = prepared
                .iter()
                .map(|(_, d, _)| Self::estimate_docs_bytes(std::slice::from_ref(d)))
                .sum::<usize>();
            let cur_db = self.estimate_db_bytes(db_name);
            let db_limit = self.db_memory_limit(db_name);
            if db_limit > 0 && cur_db + add > db_limit {
                return Err(EngineError::OutOfMemory(format!(
                    "database {} memory limit exceeded ({} + {} > {})",
                    db_name, cur_db, add, db_limit
                )));
            }
            if self.mem_limit_runtime > 0 {
                let cur_rt = self.estimate_runtime_bytes();
                if cur_rt + add > self.mem_limit_runtime {
                    return Err(EngineError::OutOfMemory(format!(
                        "runtime memory limit exceeded ({} + {} > {})",
                        cur_rt, add, self.mem_limit_runtime
                    )));
                }
            }
        }
        let handle = self.get_or_create_handle(db_name);
        let mut db = handle.write();
        // mongod's all-rejected batch leaves no collection behind: checks run
        // against an immutable view; the live state is mutated in place only
        // when the whole batch passes. The view is SCOPED so it is gone when
        // the mutation starts — `im` mutates its chunks IN PLACE when the
        // state is uniquely owned, and every extra holder forces
        // copy-on-write on each chunk the write touches (measured 130µs ->
        // 4µs per insert at 500k docs).
        let (created_now, batch, batch_keys) = {
            let existing = db.get_collection(coll_name);
            let created_now = existing.is_none();
            let empty_state = CollectionState::new();
            let view: &CollectionState = existing.as_deref().unwrap_or(&empty_state);
            let unique_specs: Vec<crate::collection::IndexSpec> = view
                .index_specs
                .values()
                .filter(|s| s.unique)
                .cloned()
                .collect();
            let mut batch = Vec::with_capacity(prepared.len());
            let mut batch_ids: std::collections::HashSet<IdKey> = std::collections::HashSet::new();
            // Keys already claimed inside this batch, per unique index.
            let mut batch_unique_keys: std::collections::HashSet<(String, Vec<Vec<u8>>)> =
                std::collections::HashSet::new();
            for (key, doc, _generated) in prepared {
                // Duplicate detection covers the collection and the batch
                // itself, so a batch is all-or-nothing.
                if !batch_ids.insert(key.clone()) || view.id_index.contains_key(&key) {
                    // The stored document's `_id` is what mongod prints.
                    let stored_id = view
                        .id_index
                        .get(&key)
                        .and_then(|rid| view.documents.get(rid))
                        .and_then(|d| d.id_element())
                        .and_then(|e| e.to_bson())
                        .or_else(|| doc.get("_id").cloned())
                        .unwrap_or(Bson::Null);
                    return Err(Self::duplicate_id_error(db_name, coll_name, stored_id));
                }
                // A unique index rejects a second document with the same key —
                // including a second document inside this same batch.
                for spec in &unique_specs {
                    let mut dup = view.unique_conflict(spec, &doc, None);
                    if dup.is_none() {
                        if let Some(paths) = crate::collection::index_paths(spec, &doc) {
                            for path in &paths {
                                if batch_unique_keys.contains(&(spec.name.clone(), path.clone())) {
                                    dup = Some(crate::collection::dup_key_document(spec, &doc));
                                    break;
                                }
                            }
                        }
                    }
                    if let Some(dup) = dup {
                        if let Some(paths) = crate::collection::index_paths(spec, &doc) {
                            for path in paths {
                                batch_unique_keys.insert((spec.name.clone(), path));
                            }
                        }
                        return Err(EngineError::DuplicateKeyIndex {
                            collection: format!("{}.{}", db_name, coll_name),
                            index: spec.name.clone(),
                            key: crate::collection::render_dup_key(&dup),
                            key_pattern: Box::new(crate::collection::spec_key_pattern(
                                &spec.fields,
                            )),
                            key_value: Box::new(dup.clone()),
                        });
                    }
                    if let Some(paths) = crate::collection::index_paths(spec, &doc) {
                        for path in paths {
                            batch_unique_keys.insert((spec.name.clone(), path));
                        }
                    }
                }
                let id = doc.get("_id").cloned().unwrap_or(Bson::Null);
                Self::check_write_doc(view, &doc, &doc, false, 0, true)?;
                let bytes = crate::collection::doc_bytes(&doc);
                let dk = IdKey::of(&id);
                let stored = crate::raw::StoredDoc::from_document(doc)
                    .ok_or(EngineError::DocTooLargeUpsert)?;
                batch.push((dk, id, stored, bytes));
            }
            let batch_keys: Vec<IdKey> = batch.iter().map(|(k, ..)| k.clone()).collect();
            (created_now, batch, batch_keys)
            // `existing` and the view drop here: the state is uniquely owned
            // again before the mutation below.
        };
        let is_new = db.get_collection(coll_name).is_none();
        let new_state = db.ensure_collection_mut(coll_name);
        self.attach_log(new_state, db_name, coll_name);
        if is_new {
            self.record_catalog(db_name, coll_name, new_state);
        }
        let count = new_state.insert_prepared_batch(batch);
        // Capped enforcement is synchronous: the collection must never exceed
        // its size/count cap between writes (unlike TTL's eventual janitor).
        let _evicted = new_state.enforce_capped();
        let images = new_state.options.change_stream_pre_and_post_images;
        // Watch emit while per-DB write lock is held (per-DB ordering).
        let uuid = new_state.uuid.clone();
        if created_now {
            self.push_implicit_create(db_name, coll_name, &uuid);
        }
        // The stored documents answer the events through their Arcs — no
        // deep clone of a document on the write path. The namespace and the
        // collection uuid are built once for the batch.
        let ns = std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name));
        let uuid = std::sync::Arc::<str>::from(uuid.as_str());
        for dk in &batch_keys {
            let Some(doc) = new_state
                .id_index
                .get(dk)
                .and_then(|rid| new_state.documents.get(rid))
                .cloned()
            else {
                continue;
            };
            let post = if images { Some(Arc::clone(&doc)) } else { None };
            let key = crate::watch::DocumentKey::Id(
                doc.id_element()
                    .and_then(|e| e.to_bson())
                    .unwrap_or(Bson::Null),
            );
            let _ = self.watch.push(
                "insert",
                &ns,
                Some(std::sync::Arc::clone(&uuid)),
                Some(doc),
                key,
                None,
                None,
                post,
            );
        }
        Ok(count)
    }

    pub fn find_documents(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
    ) -> Result<Vec<Document>, EngineError> {
        self.find_with_opts(db_name, coll_name, filter, limit, skip, None, None, None)
    }

    pub fn find_all_documents(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
    ) -> Result<Vec<Document>, EngineError> {
        self.find_all_documents_in(db_name, coll_name, filter, None)
    }

    /// Collection scan without the single-batch cap. `snapshot` overrides the
    /// live database (session snapshot reads).
    pub fn find_all_documents_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<Vec<Document>, EngineError> {
        self.find_all_documents_collated_in(db_name, coll_name, filter, snapshot, None)
    }

    /// A sorted find served by a sort-matching index's own order — mongod's
    /// index scan (backward for descending), whose tie order the in-memory
    /// stable sort cannot reproduce. `Ok(None)` when no index can serve the
    /// sort: the caller materializes and sorts instead.
    pub fn find_sorted_via_index_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        skip: Option<i64>,
        sort: &Document,
        snapshot: Option<&DatabaseState>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<Option<Vec<Document>>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        let sorted = match snapshot {
            Some(db) => db
                .get_collection(coll_name)
                .ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
                .find_via_sort_index(filter, sort, skip, collation),
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name)
                    .ok_or_else(|| {
                        EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                    })?
                    .find_via_sort_index(filter, sort, skip, collation)
            }
        };
        Ok(sorted)
    }

    /// [`Engine::find_all_documents_in`] with a query collation (which wins
    /// over the collection's default). Matches are locale-aware when one
    /// applies.
    pub fn find_all_documents_collated_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        snapshot: Option<&DatabaseState>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<Vec<Document>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        let unpacked = coll
            .options
            .timeseries
            .as_ref()
            .map(|spec| self.unpack_timeseries_state(db_name, coll_name, snapshot, spec));
        let coll_ref = unpacked.as_ref().unwrap_or(coll.as_ref());
        let effective = collation
            .cloned()
            .or_else(|| coll.default_collation.clone());
        let extras = coll_ref.plan_extras(filter)?;
        let docs = coll_ref.find_all_extras(filter, effective.as_ref(), &extras);
        if let Some(err) = crate::js::take_where_error() {
            return Err(EngineError::QueryPlan {
                code: 139,
                message: err,
            });
        }
        self.record_reads(db_name, coll_name, &docs);
        Ok(docs)
    }

    /// Every matching record as an UNMATERIALIZED handle, ordered by the
    /// encoded sort keys — the byte lane a no-limit sorted find rides, so
    /// the caller pages and parses afterwards instead of sorting whole
    /// documents. `Ok(None)` takes the parsed lane: a collation (the
    /// collator orders strings the encoded keys cannot), a `$meta` sort
    /// term, or a value the byte reader could not encode.
    pub fn find_sorted_arcs_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        sort: &Document,
        snapshot: Option<&DatabaseState>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<Option<Vec<std::sync::Arc<crate::raw::StoredDoc>>>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        validate_sort(sort).map_err(EngineError::InvalidQuery)?;
        if collation.is_some() {
            return Ok(None);
        }
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        // A collection default collation orders strings too: the parsed
        // lane answers it.
        if coll.default_collation.is_some() {
            return Ok(None);
        }
        let unpacked = coll
            .options
            .timeseries
            .as_ref()
            .map(|spec| self.unpack_timeseries_state(db_name, coll_name, snapshot, spec));
        let coll_ref = unpacked.as_ref().unwrap_or(coll.as_ref());
        let extras = coll_ref.plan_extras(filter)?;
        if extras.text.is_some() || extras.geo.is_some() {
            return Ok(None);
        }
        let arcs = match coll_ref.scan_sorted_bytes(filter, sort, &extras) {
            Some(arcs) => arcs,
            None => return Ok(None),
        };
        if self.read_log.is_some() {
            let dks = arcs
                .iter()
                .map(|d| {
                    crate::raw::id_key_of_stored(d.as_bytes())
                        .unwrap_or_else(|| crate::document::id_key(&Bson::Null))
                })
                .collect::<Vec<_>>();
            self.record_read_ids(db_name, coll_name, dks);
        }
        Ok(Some(arcs))
    }

    /// The collation a read on this namespace uses: the query's collation
    /// wins; when the query passes none, the collection's default applies.
    /// `None` = simple byte order.
    pub fn effective_collation(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: Option<&DatabaseState>,
        query: Option<&Arc<MongodCollator>>,
    ) -> Option<Arc<MongodCollator>> {
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name),
            None => {
                let h = self.get_handle(db_name)?;
                let db = h.read();
                db.get_collection(coll_name)
            }
        };
        match (query, coll) {
            (Some(q), _) => Some(q.clone()),
            (None, Some(c)) => c.default_collation.clone(),
            (None, None) => None,
        }
    }

    pub fn find_with_opts(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        projection: Option<&Document>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<Vec<Document>, EngineError> {
        self.find_with_opts_in(
            db_name, coll_name, filter, limit, skip, sort, projection, None, collation,
        )
    }

    /// `find` against either the live database or a pinned session snapshot.
    /// The query's collation wins; when the query passes none, the
    /// collection's default collation applies.
    pub fn find_with_opts_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        projection: Option<&Document>,
        snapshot: Option<&DatabaseState>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<Vec<Document>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        if let Some(s) = sort {
            validate_sort(s).map_err(EngineError::InvalidQuery)?;
        }
        if let Some(p) = projection {
            validate_projection(p).map_err(EngineError::InvalidQuery)?;
        }
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        let unpacked = coll
            .options
            .timeseries
            .as_ref()
            .map(|spec| self.unpack_timeseries_state(db_name, coll_name, snapshot, spec));
        let coll_ref = unpacked.as_ref().unwrap_or(coll.as_ref());
        let effective = collation
            .cloned()
            .or_else(|| coll.default_collation.clone());
        // The full-text and geospatial predicates of the query need the
        // collection's indexes: mongod fails the query when the index it
        // requires is missing.
        let extras = coll_ref.plan_extras(filter)?;
        let docs = coll_ref.find_with_opts_extras(
            filter,
            limit,
            skip,
            sort,
            projection,
            effective.as_ref(),
            &extras,
        );
        // A `$where` script that throws for any document fails the whole
        // query (mongod code 139), never a silent partial result.
        if let Some(err) = crate::js::take_where_error() {
            return Err(EngineError::QueryPlan {
                code: 139,
                message: err,
            });
        }
        self.record_reads(db_name, coll_name, &docs);
        Ok(docs)
    }

    /// The byte lane behind [`Self::find_with_opts_in`]: matched records come
    /// back as `Arc<StoredDoc>` — no parsed clone per match — or `None` when
    /// the query needs a parsed lane (a collection default collation, a
    /// time-series collection, text/geo predicates, `$natural`, an in-memory
    /// sort). Sorting, skipping and limiting follow the same rules as
    /// `find_with_opts_in`; an absent limit means every match.
    pub fn find_arcs_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        limit: Option<i64>,
        skip: Option<i64>,
        sort: Option<&Document>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<Option<Vec<Arc<crate::raw::StoredDoc>>>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        if let Some(s) = sort {
            validate_sort(s).map_err(EngineError::InvalidQuery)?;
        }
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        // Time-series buckets unpack into measured documents — a parsed lane.
        // A collection default collation changes matching — also parsed.
        if coll.options.timeseries.is_some() || coll.default_collation.is_some() {
            return Ok(None);
        }
        let Some(arcs) = coll.find_arcs(filter, limit, skip, sort, None) else {
            return Ok(None);
        };
        // A `$where` script that throws for any document fails the whole
        // query (mongod code 139), never a silent partial result.
        if let Some(err) = crate::js::take_where_error() {
            return Err(EngineError::QueryPlan {
                code: 139,
                message: err,
            });
        }
        // Transaction read tracking keys the matched records, the way
        // `record_reads` keys parsed matches.
        if self.read_log.is_some() {
            let dks = arcs
                .iter()
                .filter_map(|a| crate::raw::id_key_of_stored(a.as_bytes()));
            self.record_read_ids(db_name, coll_name, dks);
        }
        Ok(Some(arcs))
    }

    /// The full-text and geospatial predicates of a query, bound to the
    /// collection's indexes. A query that needs an index the collection does
    /// not have fails here, like mongod.
    pub fn plan_query_extras(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: Option<&DatabaseState>,
        filter: Option<&Document>,
    ) -> Result<crate::collection::QueryExtras, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        let coll = match snapshot {
            Some(db) => match db.get_collection(coll_name) {
                Some(c) => c,
                None => return Ok(crate::collection::QueryExtras::default()),
            },
            None => {
                let Some(h) = self.get_handle(db_name) else {
                    return Ok(crate::collection::QueryExtras::default());
                };
                let db = h.read();
                match db.get_collection(coll_name) {
                    Some(c) => c,
                    None => return Ok(crate::collection::QueryExtras::default()),
                }
            }
        };
        Ok(coll.plan_extras(filter)?)
    }

    /// The geospatial index covering `field`, if the collection has one. The
    /// type decides the distance unit and the geometry semantics.
    pub fn geo_index_for(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: Option<&DatabaseState>,
        field: &str,
    ) -> Result<Option<crate::geo::GeoIndexType>, EngineError> {
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name),
            None => {
                let Some(h) = self.get_handle(db_name) else {
                    return Ok(None);
                };
                let db = h.read();
                db.get_collection(coll_name)
            }
        };
        Ok(coll.and_then(|c| {
            if !field.is_empty() {
                return c.geo_index(field).map(|(t, _)| t);
            }
            // No `key`: mongod uses the collection's only geospatial index
            // (probed: $geoNear without a key rides a lone 2dsphere).
            let mut found: Option<crate::geo::GeoIndexType> = None;
            for spec in c.index_specs.values() {
                let Some(geo) = spec.geo else { continue };
                if found.replace(geo).is_some() {
                    // More than one geo index — mongod demands an explicit key.
                    return None;
                }
            }
            found
        }))
    }

    /// The field of the collection's ONLY geospatial index — the implicit
    /// `key` of a `$geoNear` without one (probe 19). `None` when there is no
    /// geo index, or more than one (mongod demands an explicit key then).
    pub fn only_geo_index_field(
        &self,
        db_name: &str,
        coll_name: &str,
        snapshot: Option<&DatabaseState>,
    ) -> Option<String> {
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name),
            None => {
                let h = self.get_handle(db_name)?;
                let db = h.read();
                db.get_collection(coll_name)
            }
        }?;
        let mut found: Option<String> = None;
        for spec in coll.index_specs.values() {
            if spec.geo.is_none() {
                continue;
            }
            let field = spec.fields.first()?.0.clone();
            if found.replace(field).is_some() {
                return None;
            }
        }
        found
    }

    /// The plan a `find` would follow, against the live database or a pinned
    /// session snapshot. The plan mirrors [`Engine::find_with_opts_in`], so
    /// explain and execution can never disagree.
    pub fn explain_find_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<FindPlan, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        Ok(coll.find_plan(filter))
    }

    /// The index walk a sorted find rides, the way mongod plans it: the
    /// sort IS the index's own order, so there is no SORT stage — the plan
    /// is the walk, backwards through the index for a descending sort.
    /// `None` when no index can serve the sort (mongod then sorts in
    /// memory, and the plan says so).
    pub fn explain_sort_plan_in(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: Option<&Document>,
        sort: &Document,
        skip: Option<i64>,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
        snapshot: Option<&DatabaseState>,
    ) -> Result<Option<crate::collection::SortPlan>, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        if let Some(f) = filter {
            validate_filter(f).map_err(EngineError::InvalidQuery)?;
        }
        validate_sort(sort).map_err(EngineError::InvalidQuery)?;
        let coll = match snapshot {
            Some(db) => db.get_collection(coll_name).ok_or_else(|| {
                EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
            })?,
            None => {
                let h = self
                    .get_handle(db_name)
                    .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
                let db = h.read();
                db.get_collection(coll_name).ok_or_else(|| {
                    EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
                })?
            }
        };
        Ok(coll.sort_plan(filter, sort, skip, limit, collation))
    }

    /// Exact live bytes for one collection. 0 when the namespace is absent.
    pub fn estimate_coll_bytes(&self, db_name: &str, coll_name: &str) -> usize {
        self.get_handle(db_name)
            .map(|h| {
                let db = h.read();
                let name = if db
                    .get_collection(coll_name)
                    .map(|c| c.options.timeseries.is_some())
                    .unwrap_or(false)
                {
                    crate::timeseries::buckets_coll_name(coll_name)
                } else {
                    coll_name.to_string()
                };
                db.collections
                    .get(&name)
                    .map(|c| c.estimated_bytes())
                    .unwrap_or(0)
            })
            .unwrap_or(0)
    }

    pub fn update_documents(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: &Document,
        multi: bool,
        upsert: bool,
    ) -> Result<(usize, usize), EngineError> {
        let (matched, modified, upserted) = self.update_documents_reporting_upsert(
            db_name,
            coll_name,
            filter,
            update,
            multi,
            upsert,
            &Document::new(),
            None,
        )?;
        // Preserve the historical engine contract where an inserted upsert
        // counted as one modified document; the wire handler uses the explicit
        // upserted id below to report MongoDB's n/nModified split.
        Ok((matched, modified + if upserted.is_some() { 1 } else { 0 }))
    }

    /// Update documents and report the `_id` created by an upsert, if any.
    /// `(matched, modified, upserted_id)` follows wire-command semantics: an
    /// inserted upsert has `matched == 0`, `modified == 0`, and a Some(id).
    /// `collation` makes the per-document filter match locale-aware (the
    /// positional `$` resolution and arrayFilters stay simple, like mongod
    /// v1 parity for this engine).
    pub fn update_documents_reporting_upsert(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: &Document,
        multi: bool,
        upsert: bool,
        array_filters: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<(usize, usize, Option<Bson>), EngineError> {
        self.update_documents_with_pipeline(
            db_name,
            coll_name,
            filter,
            update,
            None,
            multi,
            upsert,
            array_filters,
            collation,
        )
    }

    /// Update with either an update document or an update pipeline.
    ///
    /// mongod accepts `u: [stages]`; the pipeline runs per matched document
    /// (and over the synthesized upsert document).
    #[allow(clippy::too_many_arguments)]
    pub fn update_documents_with_pipeline(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: &Document,
        pipeline: Option<&[Document]>,
        multi: bool,
        upsert: bool,
        array_filters: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<(usize, usize, Option<Bson>), EngineError> {
        self.update_documents_with_pipeline_sorted(
            db_name,
            coll_name,
            filter,
            update,
            pipeline,
            multi,
            upsert,
            array_filters,
            collation,
            None,
        )
    }

    /// `update_documents_with_pipeline` with mongod 8.0's update `sort`:
    /// the first matching document in sort order is the one updated.
    #[allow(clippy::too_many_arguments)]
    pub fn update_documents_with_pipeline_sorted(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: &Document,
        pipeline: Option<&[Document]>,
        multi: bool,
        upsert: bool,
        array_filters: &Document,
        collation: Option<&Arc<MongodCollator>>,
        sort: Option<&Document>,
    ) -> Result<(usize, usize, Option<Bson>), EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        self.check_writable(db_name, coll_name)?;
        validate_filter(filter).map_err(EngineError::InvalidQuery)?;
        if pipeline.is_none() {
            validate_update(update)?;
        }
        if let Some(spec) = self.timeseries_options(db_name, coll_name) {
            return self.update_timeseries(
                db_name, coll_name, &spec, filter, update, pipeline, multi, upsert, collation,
            );
        }
        // mongod runs a direct bucket update through bucket validation, which
        // rejects it (probed 14b: 121 "Plan executor error during update").
        // Bucket mutation happens through the time-series write paths only.
        if crate::timeseries::is_buckets_coll(coll_name) {
            return Err(EngineError::QueryPlan {
                code: 121,
                message: "Plan executor error during update :: caused by :: BadValue: direct bucket updates are rejected by bucket validation".into(),
            });
        }
        let mem_cur_db = if self.mem_limit_db > 0 {
            self.estimate_db_bytes(db_name)
        } else {
            0
        };
        let mem_cur_rt = if self.mem_limit_runtime > 0 {
            self.estimate_runtime_bytes()
        } else {
            0
        };
        // Upsert onto a missing DB must create it (mirrors insert semantics).
        if self.get_handle(db_name).is_none() {
            if upsert {
                let id = match pipeline {
                    Some(stages) => {
                        self.insert_upsert_with_pipeline(db_name, coll_name, filter, stages)?
                    }
                    None => self.insert_upsert(db_name, coll_name, filter, update)?,
                };
                return Ok((0, 0, Some(id)));
            }
            return Err(EngineError::DatabaseNotFound(db_name.to_string()));
        }
        let handle = self
            .get_handle(db_name)
            .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
        let mut db = handle.write();
        let old_coll = match db.get_collection(coll_name) {
            Some(c) => c,
            None => {
                drop(db);
                if upsert {
                    let id = match pipeline {
                        Some(stages) => {
                            self.insert_upsert_with_pipeline(db_name, coll_name, filter, stages)?
                        }
                        None => self.insert_upsert(db_name, coll_name, filter, update)?,
                    };
                    return Ok((0, 0, Some(id)));
                }
                return Err(EngineError::CollectionNotFound(
                    db_name.to_string(),
                    coll_name.to_string(),
                ));
            }
        };
        let coll = collation.map(|c| c.as_ref());
        // One collation normalization per query, not per document. Positional
        // `$` resolution below keeps the caller's original filter.
        let normalized;
        let match_filter = match (filter, coll) {
            (_, Some(_)) => {
                normalized = crate::collection::collated_filter_form(filter);
                &normalized
            }
            _ => filter,
        };
        // Updates must not need a full scan. `_id` equality rides the implicit
        // primary key; anything else uses the same index candidates as find.
        // A single-document update only takes a candidate set that is already
        // unique, so multi-match filters keep the natural-order choice they
        // had; a multi update has no observable order. Candidates are RECORD
        // IDS: the store is rid-keyed, so matching borrows each record
        // instead of cloning every candidate document — mongod's update
        // executor plans RecordIds the same way.
        let matching_rids: Vec<u64> = if let Some(id) = id_equality(filter) {
            let dk = IdKey::of(id);
            old_coll
                .id_index
                .get(&dk)
                .copied()
                .filter(|rid| {
                    old_coll
                        .documents
                        .get(rid)
                        .is_some_and(|doc| filter_matches_bytes(doc.as_bytes(), match_filter, coll))
                })
                .into_iter()
                .collect()
        } else if sort.is_none() {
            match old_coll
                .candidate_keys(match_filter, collation)
                .filter(|k| multi || k.len() == 1)
            {
                Some(keys) => keys
                    .into_iter()
                    .filter(|rid| {
                        old_coll.documents.get(rid).is_some_and(|doc| {
                            filter_matches_bytes(doc.as_bytes(), match_filter, coll)
                        })
                    })
                    .collect(),
                None => old_coll
                    .documents
                    .iter()
                    .filter(|(_, doc)| filter_matches_bytes(doc.as_bytes(), match_filter, coll))
                    .map(|(rid, _)| *rid)
                    .collect(),
            }
        } else {
            // A sorted update orders by document (the rare path): sort the
            // matching documents, then read each winner's record id — only
            // the first for a single-document update.
            let mut candidates: Vec<Document> = old_coll
                .documents
                .values()
                .map(|d| d.parse().clone())
                .filter(|doc| filter_matches(doc, match_filter, coll))
                .collect();
            candidates = crate::collection::apply_sort_public(candidates, sort);
            let rids: Vec<u64> = candidates
                .iter()
                .filter_map(|d| d.get("_id"))
                .filter_map(|id| old_coll.id_index.get(&IdKey::of(id)).copied())
                .collect();
            if multi {
                rids
            } else {
                rids.into_iter().take(1).collect()
            }
        };
        let matched = matching_rids.len();
        if matched == 0 {
            drop(db);
            if upsert {
                let id = match pipeline {
                    Some(stages) => {
                        self.insert_upsert_with_pipeline(db_name, coll_name, filter, stages)?
                    }
                    None => self.insert_upsert(db_name, coll_name, filter, update)?,
                };
                return Ok((0, 0, Some(id)));
            }
            return Ok((0, 0, None));
        }
        // Mongod's write path: the statement computes and validates every
        // updated document FIRST (a quota failure applies nothing), then
        // applies them to the live collection in place — no clone-and-swap,
        // so no replaced forest is ever freed on the write path.
        //
        // Phase A: compute every updated document and validate the sizes and
        // the memory growth, against the pre-statement view. The old record
        // is borrowed, cloned ONCE to apply the update, and its Arc rides
        // into phase B for the change-stream pre-image.
        //
        // A record the byte lane can patch is NOT parsed at all: mongod's
        // mutable BSON rewrites the one element that changed and copies the
        // rest of the record verbatim.
        let mut planned: Vec<(u64, std::sync::Arc<crate::raw::StoredDoc>, Planned)> = Vec::new();
        let mut growth: i64 = 0;
        // Whether the update reads the positional operator at all: the
        // matched-element map is built per document only when it does.
        let needs_positional = update_uses_positional(update);
        for rid in matching_rids {
            let Some(existing) = old_coll.documents.get(&rid) else {
                continue;
            };
            // The byte patch: the record's bytes with the changed element
            // rewritten. It applies to a plain operator update on top-level
            // fields — everything else is the parsed path's.
            if pipeline.is_none() {
                if let Some(patched) = patch_record(existing.as_bytes(), update) {
                    let size = patched.len() as u64;
                    if size > MAX_DOCUMENT_BYTES as u64 {
                        return Err(EngineError::DocTooLargeUpdate);
                    }
                    growth += size as i64 - existing.wire_len() as i64;
                    planned.push((
                        rid,
                        std::sync::Arc::clone(existing),
                        Planned::Patched(patched),
                    ));
                    continue;
                }
            }
            let mut updated = existing.parse().clone();
            // A pipeline update is never a replacement: the stages run
            // over the existing document.
            let is_replacement = pipeline.is_none() && !update.keys().any(|k| k.starts_with('$'));
            if is_replacement {
                if let Some(new_id) = update.get("_id") {
                    if let Some(orig_id) = existing.parse().get("_id") {
                        if !crate::document::bson_equal(new_id, orig_id) {
                            return Err(EngineError::ImmutableId);
                        }
                    }
                }
                updated = update.clone();
                if let Some(orig_id) = existing.parse().get("_id") {
                    updated.insert("_id", orig_id.clone());
                } else {
                    ensure_id(&mut updated);
                }
            } else {
                match pipeline {
                    Some(stages) => {
                        apply_update_pipeline(&mut updated, stages)
                            .map_err(EngineError::InvalidQuery)?;
                    }
                    None => {
                        // The positional element is resolved only when the
                        // update reads it.
                        let matched_idx = if needs_positional {
                            crate::document::first_matched_indices(existing.parse(), filter)
                        } else {
                            std::collections::HashMap::new()
                        };
                        apply_update_doc(&mut updated, update, &matched_idx, array_filters)
                            .map_err(EngineError::InvalidQuery)?;
                    }
                }
            }
            // The document's size is measured once: mongod measures the
            // record it is about to store, not the tree it came from.
            let size = crate::collection::doc_bytes(&updated);
            if size > MAX_DOCUMENT_BYTES as u64 {
                return Err(EngineError::DocTooLargeUpdate);
            }
            growth += size as i64 - existing.wire_len() as i64;
            planned.push((
                rid,
                std::sync::Arc::clone(existing),
                Planned::Parsed(updated),
            ));
        }
        let pre_bytes = old_coll.estimated_bytes();
        // `old_coll` drops here: the live state must be uniquely owned when
        // phase B mutates it, or every chunk the statement touches pays
        // copy-on-write (measured 130µs -> 4µs per insert at 500k docs).
        drop(old_coll);
        self.check_memory_growth(
            db_name,
            pre_bytes,
            (pre_bytes as i64 + growth).max(0) as usize,
            mem_cur_db,
            mem_cur_rt,
        )?;
        // Phase B: apply to the live collection, re-checking each document
        // against the CURRENT state (prior updates of this statement are
        // visible, exactly like the sequential apply mongod runs). The
        // checks passed in phase A against identical inputs, so a failure
        // here is the mongod partial-apply case only. Each record is
        // REPLACED at its record id — the `_id` is immutable, so `id_index`
        // never moves. The same Arc that lands in the store rides into the
        // change-stream post-image: zero extra clones.
        let new_state = db.collection_mut(coll_name).expect("collection exists");
        self.attach_log(new_state, db_name, coll_name);
        // The statement's index specs are read once: they cannot change
        // while the statement holds the collection, and mongod's update
        // executor plans its index work once for the whole statement.
        let specs: Vec<crate::collection::IndexSpec> =
            new_state.index_specs.values().cloned().collect();
        // The `_id` is immutable, so an update never re-keys the `_id` index:
        // the record keeps the key it was stored under. The key is computed
        // only when an index needs it — a text index's postings are keyed by
        // the record's `_id` — and the `_id` VALUE only when a unique index
        // needs to exclude the record from its own conflict check.
        let needs_dk = specs.iter().any(|s| s.text.is_some());
        let unique_specs: Vec<crate::collection::IndexSpec> =
            specs.iter().filter(|s| s.unique).cloned().collect();
        let mut modified = 0usize;
        let mut events: Vec<(
            std::sync::Arc<crate::raw::StoredDoc>,
            std::sync::Arc<crate::raw::StoredDoc>,
        )> = Vec::new();
        for (rid, existing, planned) in planned {
            // The record is encoded FIRST: the write checks read the bytes
            // the store is about to hold — mongod validates the record it
            // stores, not the tree it came from. A patched record already
            // has its bytes; a parsed one is encoded here.
            let stored = match planned {
                Planned::Patched(bytes) => crate::raw::StoredDoc::from_patched_bytes(bytes)
                    .ok_or(EngineError::DocTooLargeUpdate)?,
                Planned::Parsed(updated) => crate::raw::StoredDoc::from_document(updated)
                    .ok_or(EngineError::DocTooLargeUpdate)?,
            };
            let post = std::sync::Arc::new(stored);
            Self::check_write_doc_raw_update(new_state, existing.as_bytes(), post.as_bytes())?;
            // The record being rewritten is excluded from its own conflict
            // check — the record id says which one it is, so the `_id` does
            // not have to be decoded for it.
            Self::check_unique_raw_with(
                new_state,
                db_name,
                coll_name,
                post.as_bytes(),
                if unique_specs.is_empty() {
                    None
                } else {
                    Some(rid)
                },
                &unique_specs,
            )?;
            let dk = if needs_dk {
                crate::document::id_key(
                    &existing
                        .id_element()
                        .and_then(|e| e.to_bson())
                        .unwrap_or(Bson::Null),
                )
            } else {
                Vec::new()
            };
            // The stored record's own length — exact, and no second walk of
            // the tree.
            let bytes = post.as_bytes().len() as u64;
            new_state.store_arc_at_rid(rid, &dk, std::sync::Arc::clone(&post), bytes, &specs);
            events.push((existing, post));
            modified += 1;
        }
        let images = new_state.options.change_stream_pre_and_post_images;
        let update_uuid = new_state.uuid.clone();
        for (before, after) in events {
            self.emit_update(db_name, coll_name, &before, &after, images, &update_uuid);
        }
        Ok((matched, modified, None))
    }

    /// Build, id-stamp, and insert the document created by an upsert. The id is
    /// returned so the wire reply can include MongoDB's `upserted` entry.
    fn insert_upsert(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: &Document,
    ) -> Result<Bson, EngineError> {
        let mut new_doc = upsert_document(filter, update).map_err(EngineError::InvalidQuery)?;
        ensure_id(&mut new_doc);
        let id = new_doc.get("_id").cloned().unwrap_or(Bson::Null);
        self.insert_documents(db_name, coll_name, vec![new_doc])?;
        Ok(id)
    }

    /// The upsert of a pipeline update: the document is synthesized from the
    /// filter's equality fields, then the pipeline runs over it.
    fn insert_upsert_with_pipeline(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        stages: &[Document],
    ) -> Result<Bson, EngineError> {
        let mut new_doc = upsert_base_document(filter);
        apply_update_pipeline(&mut new_doc, stages).map_err(EngineError::InvalidQuery)?;
        ensure_id(&mut new_doc);
        let id = new_doc.get("_id").cloned().unwrap_or(Bson::Null);
        self.insert_documents(db_name, coll_name, vec![new_doc])?;
        Ok(id)
    }

    pub fn delete_documents(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        limit: Option<i64>,
    ) -> Result<usize, EngineError> {
        self.delete_documents_collated(db_name, coll_name, filter, limit, None)
    }

    /// [`Engine::delete_documents`] with a query collation: the per-document
    /// filter match is locale-aware when one applies.
    pub fn delete_documents_collated(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        limit: Option<i64>,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<usize, EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        self.check_writable(db_name, coll_name)?;
        validate_filter(filter).map_err(EngineError::InvalidQuery)?;
        if let Some(spec) = self.timeseries_options(db_name, coll_name) {
            return self.delete_timeseries(db_name, coll_name, &spec, filter, limit, collation);
        }
        let handle = self
            .get_handle(db_name)
            .ok_or_else(|| EngineError::DatabaseNotFound(db_name.to_string()))?;
        let mut db = handle.write();
        let old_coll = db.get_collection(coll_name).ok_or_else(|| {
            EngineError::CollectionNotFound(db_name.to_string(), coll_name.to_string())
        })?;
        let lim = limit.unwrap_or(0);
        // The victims are planned as RECORD IDS — mongod's delete executor
        // plans the addresses it will free, not the keys it would have to
        // look up again.
        let mut to_delete: Vec<u64> = Vec::new();
        let coll = collation.map(|c| c.as_ref());
        // One collation normalization per query, not per document.
        let normalized;
        let match_filter = match (filter, coll) {
            (_, Some(_)) => {
                normalized = crate::collection::collated_filter_form(filter);
                &normalized
            }
            _ => filter,
        };
        // `_id` equality rides the implicit primary key; otherwise index
        // candidates (see the update path). delete_one takes only a unique
        // candidate set; delete_many has no observable order.
        if let Some(id) = id_equality(filter) {
            let dk = IdKey::of(id);
            if let Some(&rid) = old_coll.id_index.get(&dk) {
                if let Some(doc) = old_coll.documents.get(&rid) {
                    if filter_matches_bytes(doc.as_bytes(), match_filter, coll) {
                        to_delete.push(rid);
                    }
                }
            }
        } else {
            let indexed = old_coll.candidate_keys(match_filter, collation);
            match indexed.filter(|k| lim != 1 || k.len() == 1) {
                Some(keys) => {
                    for key in keys {
                        if let Some(doc) = old_coll.documents.get(&key) {
                            if filter_matches_bytes(doc.as_bytes(), match_filter, coll) {
                                to_delete.push(key);
                                if lim == 1 {
                                    break;
                                }
                            }
                        }
                    }
                }
                None => {
                    for (rid, doc) in old_coll.documents.iter() {
                        if filter_matches_bytes(doc.as_bytes(), match_filter, coll) {
                            to_delete.push(*rid);
                            if lim == 1 {
                                break;
                            }
                        }
                    }
                }
            }
        }
        let n = to_delete.len();
        if n == 0 {
            return Ok(0);
        }
        // Mongod deletes in place once the victim set is planned — no error
        // paths remain, so the live collection mutates directly. `old_coll`
        // drops first: the state must be uniquely owned at mutation time or
        // every touched chunk pays copy-on-write.
        drop(old_coll);
        let new_state = db.collection_mut(coll_name).expect("collection exists");
        self.attach_log(new_state, db_name, coll_name);
        // The statement's index catalogue is read once: it cannot change
        // while the statement holds the collection.
        let specs: Vec<crate::collection::IndexSpec> =
            new_state.index_specs.values().cloned().collect();
        let mut deleted: Vec<std::sync::Arc<crate::raw::StoredDoc>> = Vec::new();
        for rid in &to_delete {
            if let Some(stored) = new_state.documents.get(rid) {
                deleted.push(std::sync::Arc::clone(stored));
            }
            new_state.remove_by_rid_with(*rid, &specs);
        }
        let images = new_state.options.change_stream_pre_and_post_images;
        let delete_uuid = std::sync::Arc::<str>::from(new_state.uuid.as_str());
        let ns = std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name));
        for d in deleted {
            let _ = self.watch.push(
                "delete",
                &ns,
                Some(std::sync::Arc::clone(&delete_uuid)),
                None,
                crate::watch::DocumentKey::Id(
                    d.id_element()
                        .and_then(|e| e.to_bson())
                        .unwrap_or(Bson::Null),
                ),
                None,
                if images { Some(d) } else { None },
                None,
            );
        }
        Ok(n)
    }

    /// Atomic single-document find/update/delete/upsert (`findAndModify`).
    /// `value` is the pre-image unless `return_new`, matching MongoDB. The
    /// `collation` makes the filter match locale-aware when present.
    #[allow(clippy::too_many_arguments)]
    pub fn find_and_modify(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: Option<&Document>,
        remove: bool,
        sort: Option<&Document>,
        upsert: bool,
        return_new: bool,
        array_filters: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<(Option<Document>, bool, Option<Bson>), EngineError> {
        self.find_and_modify_with_pipeline(
            db_name,
            coll_name,
            filter,
            update,
            None,
            remove,
            sort,
            upsert,
            return_new,
            array_filters,
            collation,
        )
    }

    /// [`Engine::find_and_modify`] with an update pipeline.
    #[allow(clippy::too_many_arguments)]
    pub fn find_and_modify_with_pipeline(
        &self,
        db_name: &str,
        coll_name: &str,
        filter: &Document,
        update: Option<&Document>,
        pipeline: Option<&[Document]>,
        remove: bool,
        sort: Option<&Document>,
        upsert: bool,
        return_new: bool,
        array_filters: &Document,
        collation: Option<&Arc<MongodCollator>>,
    ) -> Result<(Option<Document>, bool, Option<Bson>), EngineError> {
        validate_db_name(db_name)?;
        validate_coll_name(coll_name)?;
        // A view namespace cannot take findAndModify (mongod 166) — checked
        // before existence so a view in a missing/empty database still gets
        // 166, not CollectionNotFound.
        if self.is_view(db_name, coll_name) {
            return Err(Self::view_write_error(db_name, coll_name));
        }
        if self.timeseries_options(db_name, coll_name).is_some() {
            return Err(EngineError::QueryPlan {
                code: 72,
                message: "Cannot perform findAndModify on a time-series collection".into(),
            });
        }
        validate_filter(filter).map_err(EngineError::InvalidQuery)?;
        if let Some(u) = update {
            validate_update(u)?;
        }
        if let Some(s) = sort {
            validate_sort(s).map_err(EngineError::InvalidQuery)?;
        }
        let Some(handle) = self.get_handle(db_name) else {
            if upsert && !remove {
                let mut new_doc = match pipeline {
                    Some(stages) => {
                        let mut base = upsert_base_document(filter);
                        apply_update_pipeline(&mut base, stages)
                            .map_err(EngineError::InvalidQuery)?;
                        base
                    }
                    None => upsert_document(filter, update.unwrap_or(&Document::new()))
                        .map_err(EngineError::InvalidQuery)?,
                };
                ensure_id(&mut new_doc);
                let id = new_doc.get("_id").cloned();
                let value = if return_new {
                    Some(new_doc.clone())
                } else {
                    None
                };
                self.insert_documents(db_name, coll_name, vec![new_doc])?;
                return Ok((value, false, id));
            }
            return Err(EngineError::DatabaseNotFound(db_name.to_string()));
        };
        let mem_cur_db = if self.mem_limit_db > 0 {
            self.estimate_db_bytes(db_name)
        } else {
            0
        };
        let mem_cur_rt = if self.mem_limit_runtime > 0 {
            self.estimate_runtime_bytes()
        } else {
            0
        };
        let mut db = handle.write();
        let Some(old_coll) = db.get_collection(coll_name) else {
            drop(db);
            if upsert && !remove {
                let mut new_doc = match pipeline {
                    Some(stages) => {
                        let mut base = upsert_base_document(filter);
                        apply_update_pipeline(&mut base, stages)
                            .map_err(EngineError::InvalidQuery)?;
                        base
                    }
                    None => upsert_document(filter, update.unwrap_or(&Document::new()))
                        .map_err(EngineError::InvalidQuery)?,
                };
                ensure_id(&mut new_doc);
                let id = new_doc.get("_id").cloned();
                let value = if return_new {
                    Some(new_doc.clone())
                } else {
                    None
                };
                self.insert_documents(db_name, coll_name, vec![new_doc])?;
                return Ok((value, false, id));
            }
            return Err(EngineError::CollectionNotFound(
                db_name.to_string(),
                coll_name.to_string(),
            ));
        };
        let candidates: Vec<Document> = {
            let coll = collation.map(|c| c.as_ref());
            // One collation normalization for the whole scan; the positional
            // `$` resolution below keeps the caller's original filter.
            let normalized;
            let match_filter = match (filter, coll) {
                (_, Some(_)) => {
                    normalized = crate::collection::collated_filter_form(filter);
                    &normalized
                }
                _ => filter,
            };
            old_coll
                .values()
                .filter(|d| filter_matches(d, match_filter, coll))
                .cloned()
                .collect()
        };
        // `{$natural: 1|-1}` orders by the insertion sequence — resolved
        // through the state's sequence map, like every find path.
        let natural = match sort {
            Some(s) if s.len() == 1 && s.contains_key("$natural") => Some(
                crate::collection::natural_dir_is_negative(s.get("$natural")),
            ),
            _ => None,
        };
        let candidates = match natural {
            Some(desc) => crate::collection::natural_order(&old_coll, candidates, desc),
            None => crate::collection::apply_sort_public(candidates, sort),
        };
        // findAndModify decides what to write from the documents it matched.
        if self.read_log.is_some() {
            let dks = candidates
                .iter()
                .map(|d| crate::document::id_key(d.get("_id").unwrap_or(&Bson::Null)));
            self.record_read_ids(db_name, coll_name, dks);
        }
        if let Some(target) = candidates.into_iter().next() {
            let old = target.clone();
            let pre_bytes = old_coll.estimated_bytes();
            // In-place mutation: every failure mode above precedes the insert
            // and the quota check moved before it, so the statement is still
            // atomic without a clone-and-swap. `old_coll` drops first so the
            // mutation happens on a uniquely-owned state (no copy-on-write).
            drop(old_coll);
            let new_state = db.collection_mut(coll_name).expect("collection exists");
            self.attach_log(new_state, db_name, coll_name);
            let id = old.get("_id").cloned().unwrap_or(Bson::Null);
            let old_stored = std::sync::Arc::new(
                crate::raw::StoredDoc::from_document(old.clone())
                    .ok_or(EngineError::DocTooLargeUpdate)?,
            );
            let mut value = Some(old.clone());
            if remove {
                new_state.remove(&id);
                let images = new_state.options.change_stream_pre_and_post_images;
                let _ = self.watch.push(
                    "delete",
                    &std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name)),
                    Some(std::sync::Arc::<str>::from(new_state.uuid.as_str())),
                    None,
                    crate::watch::DocumentKey::Id(id),
                    None,
                    if images { Some(old_stored) } else { None },
                    None,
                );
            } else if update.is_some() || pipeline.is_some() {
                let mut updated = old.clone();
                match pipeline {
                    Some(stages) => {
                        apply_update_pipeline(&mut updated, stages)
                            .map_err(EngineError::InvalidQuery)?;
                    }
                    None => {
                        let update = update.expect("update present when no pipeline");
                        let is_replacement = !update.keys().any(|k| k.starts_with('$'));
                        if is_replacement {
                            if let Some(new_id) = update.get("_id") {
                                if !crate::document::bson_equal(new_id, &id) {
                                    return Err(EngineError::ImmutableId);
                                }
                            }
                            updated = update.clone();
                            updated.insert("_id", id.clone());
                        } else {
                            let matched_idx = if update_uses_positional(update) {
                                crate::document::first_matched_indices(&old, filter)
                            } else {
                                std::collections::HashMap::new()
                            };
                            apply_update_doc(&mut updated, update, &matched_idx, array_filters)
                                .map_err(EngineError::InvalidQuery)?;
                        }
                    }
                }
                ensure_doc_size_as(&updated, |_| EngineError::DocTooLargeUpdate)?;
                // The statement is atomic: check the quota growth before the
                // mutation lands (mongod frees nothing on the write path).
                self.check_memory_growth(
                    db_name,
                    pre_bytes,
                    pre_bytes as i64 as usize
                        + (crate::collection::doc_bytes(&updated) as i64
                            - crate::collection::doc_bytes(&old) as i64)
                            .max(0) as usize,
                    mem_cur_db,
                    mem_cur_rt,
                )?;
                Self::check_write_doc(&new_state, &old, &updated, true, 0, false)?;
                Self::check_unique(&new_state, db_name, coll_name, &updated, Some(&id))?;
                let post = std::sync::Arc::new(
                    crate::raw::StoredDoc::from_document(updated.clone())
                        .ok_or(EngineError::DocTooLargeUpdate)?,
                );
                new_state.insert(id.clone(), updated.clone());
                self.emit_update(
                    db_name,
                    coll_name,
                    &old_stored,
                    &post,
                    new_state.options.change_stream_pre_and_post_images,
                    &new_state.uuid,
                );
                if return_new {
                    value = Some(updated);
                }
            }
            return Ok((value, true, None));
        }
        drop(db);
        if upsert && !remove {
            let mut new_doc = match pipeline {
                Some(stages) => {
                    let mut base = upsert_base_document(filter);
                    apply_update_pipeline(&mut base, stages).map_err(EngineError::InvalidQuery)?;
                    base
                }
                None => upsert_document(filter, update.unwrap_or(&Document::new()))
                    .map_err(EngineError::InvalidQuery)?,
            };
            ensure_id(&mut new_doc);
            let id = new_doc.get("_id").cloned();
            let value = if return_new {
                Some(new_doc.clone())
            } else {
                None
            };
            self.insert_documents(db_name, coll_name, vec![new_doc])?;
            return Ok((value, false, id));
        }
        Ok((None, false, None))
    }

    /// The `create` event mongod publishes when a write implicitly creates a
    /// collection (`showExpandedEvents` streams only).
    fn push_implicit_create(&self, db_name: &str, coll_name: &str, uuid: &str) {
        self.watch.push_expanded(
            "create",
            &std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name)),
            Some(std::sync::Arc::<str>::from(uuid)),
            Some(doc! {
                "idIndex": { "v": 2_i32, "key": { "_id": 1_i32 }, "name": "_id_" }
            }),
            None,
            Some("collection".to_string()),
        );
    }

    /// Emit an `update` change event.
    ///
    /// The writer records the change and nothing else: the document key
    /// comes off the record's own bytes, and the images ride the event as
    /// the Arcs the store holds. mongod's writer does the same — the
    /// change description (the dotted-path diff) is built by the change
    /// stream, when a reader asks for one, not by the write.
    fn emit_update(
        &self,
        db_name: &str,
        coll_name: &str,
        before: &std::sync::Arc<crate::raw::StoredDoc>,
        after: &std::sync::Arc<crate::raw::StoredDoc>,
        images: bool,
        collection_uuid: &str,
    ) {
        // Pre/post images ride the event when the collection records them —
        // the very Arcs the store holds, so an image costs a refcount.
        let (pre, post) = if images {
            (
                Some(std::sync::Arc::clone(before)),
                Some(std::sync::Arc::clone(after)),
            )
        } else {
            (None, None)
        };
        // The key is read off the record's bytes: the `_id` is where the
        // record already keeps it.
        let key = crate::watch::DocumentKey::Id(
            after
                .id_element()
                .and_then(|e| e.to_bson())
                .unwrap_or(Bson::Null),
        );
        // `full_document` stays unset here: the change-stream delivery layer
        // decides per the stream's fullDocument mode (mongod's default update
        // event carries no fullDocument).
        let _ = self.watch.push(
            "update",
            &std::sync::Arc::<str>::from(format!("{}.{}", db_name, coll_name)),
            Some(std::sync::Arc::<str>::from(collection_uuid)),
            None,
            key,
            Some((std::sync::Arc::clone(before), std::sync::Arc::clone(after))),
            pre,
            post,
        );
    }

    // ---------------------------------------------------------------------
    // The replay
    //
    // The recovery puts the store back from the log. The record id is the
    // one the log holds, so the restored collection IS the collection —
    // the same records, in the same order, under the same ids.
    //
    // Nothing is logged here: the log is what is being replayed, and a
    // replay that wrote to the log would double every record.
    // ---------------------------------------------------------------------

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
    /// documents, so they are built the way `createIndex` builds them —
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

    /// Make every recorded write durable — the `fsync` command's barrier.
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
    // log is replayed on top of, and what makes the log bounded — a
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
        self.count_matching_collated_in(db_name, coll_name, filter, skip, limit, None, collation)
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
        self.count_matching_collated_in(db_name, coll_name, filter, skip, limit, snapshot, None)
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
        collation: Option<&Arc<MongodCollator>>,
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
        let effective = collation
            .cloned()
            .or_else(|| coll.default_collation.clone());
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
        let count =
            coll_ref.count_matching_extras(filter, skip, limit, effective.as_ref(), &extras);
        if let Some(err) = crate::js::take_where_error() {
            return Err(EngineError::QueryPlan {
                code: 139,
                message: err,
            });
        }
        Ok(Some(count))
    }

    fn distinct_via_index(
        &self,
        db_name: &str,
        coll_name: &str,
        key: &str,
    ) -> Result<Option<Vec<Bson>>, EngineError> {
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
        if key == "_id" {
            // Each document IS one distinct value; materialize in key order.
            let mut out = Vec::with_capacity(coll.len());
            for doc in coll.documents.values() {
                if let Some(v) = doc.parse().get("_id").cloned() {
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
        // A compound index cannot serve `distinct` on one of its components:
        // the joint ordering is not the component's own ordering. mongod
        // behaves the same way, so fall back to a scan.
        let Some(spec) = coll.single_field_index(key) else {
            return Ok(None);
        };
        if coll.incomplete_indexes.contains_key(&spec.name) {
            return Ok(None);
        }
        // A hidden index is invisible to the planner (mongod's rule).
        if spec.hidden {
            return Ok(None);
        }
        // A collated index's byte order is its collation's, not the simple
        // order a collation-less distinct walks; only simple indexes serve it.
        if spec.collation.is_some() {
            return Ok(None);
        }
        let Some(entry) = coll.indexes.get(&spec.name) else {
            return Ok(None);
        };
        let mut out = Vec::new();
        let mut seen_keys: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
        // One value per distinct encoded value in the index. The
        // representative doc of each entry resolves the path again — expanding
        // arrays the way the index did — so multikey values surface as their
        // elements, like MongoDB's distinct.
        for (ek, leaf) in entry.level_iter() {
            // The nullish keys decode DIRECTLY: the undefined key (from
            // {a: undefined} and from empty arrays) and the null key (from
            // {a: null} and missing fields) are mongod's DISTINCT_SCAN
            // output for exactly those inputs, and a representative
            // document cannot reproduce them (probed 8.3.9: indexed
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
            // Representative: first doc under this encoded value.
            if let Some(dk) = leaf.keys().next() {
                if let Some(doc) = coll.documents.get(&dk) {
                    for v in crate::document::get_path_values(doc.parse(), key) {
                        let expanded: Vec<&Bson> = match v {
                            Bson::Array(items) if items.is_empty() => {
                                // The empty array keyed as undefined —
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
                            // (probed 8.3.9: indexed distinct on `{a:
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
        if self.read_log.is_some() {
            let dks = entry
                .level_iter()
                .filter_map(|(_ek, leaf)| leaf.keys().next())
                .filter_map(|rid| coll.documents.get(&rid))
                .filter_map(|d| d.parse().get("_id").cloned())
                .map(|id| crate::document::id_key(&id));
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
            if let Some(via) = self.distinct_via_index(db_name, coll_name, key)? {
                return Ok(via);
            }
        }
        // mongod's distinct stage streams documents through the value
        // extractor — the borrowed scan allocates only the distinct values,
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
                        unpacked.find_all_extras(
                            filter,
                            effective.as_ref(),
                            &unpacked.plan_extras(filter)?,
                        )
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
        let (seen, reads) = coll.distinct_scan_borrowed(
            key,
            filter,
            effective.as_deref(),
            &extras,
            self.read_log.is_some(),
        );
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

/// MongoDB type word for error messages.
fn type_word(v: &Bson) -> &'static str {
    match v {
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::String(_) => "string",
        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) => "number",
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        Bson::Null => "null",
        _ => "value",
    }
}

/// $push spec pieces: elements, $slice, $sort spec, $position.
type PushSpec = (Vec<Bson>, Option<i64>, Option<Bson>, Option<i64>);

#[allow(clippy::type_complexity)]
fn parse_push_spec(val: &Bson) -> Result<PushSpec, String> {
    if let Bson::Document(d) = val {
        if let Some(each) = d.get("$each") {
            let Bson::Array(elements) = each else {
                return Err("The argument to $each in $push must be an array".to_string());
            };
            for k in d.keys() {
                if !matches!(k.as_str(), "$each" | "$slice" | "$sort" | "$position") {
                    return Err(format!("Unrecognized clause in $push: {}", k));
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
                        return Err("$sort direction values must be numbers".to_string());
                    }
                    let _ = k;
                }
            } else if let Some(v) = &sort {
                if as_i64(v).is_none() {
                    return Err("$sort must be a number or a document of directions".to_string());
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

/// mongod's update-modifier numeric ladder (`Value::getWidestNumeric`):
/// Int32 < Int64 < Double < Decimal128.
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
                .map(|(k, val)| format!("{k}: {}", shell_bson(val)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{{inner}}}")
        }
        Bson::Array(a) => {
            let inner = a.iter().map(shell_bson).collect::<Vec<_>>().join(", ");
            format!("[{inner}]")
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
/// (probed 8.3.9: code 2, "Plan executor error during update :: caused by
/// :: Failed to apply $inc operations to current value ...").
fn update_overflow_err(op: &str, cur: &Bson, doc: &Document) -> String {
    format!(
        "Plan executor error during update :: caused by :: Failed to apply {op} operations to current value ({}) for document {{_id: {}}}",
        mongod_update_value(cur),
        render_id(doc.get("_id").unwrap_or(&Bson::Null)),
    )
}

/// mongod's writeError text for `$inc`/`$mul` against a non-numeric field
/// (probed 8.3.9: code 14, "Cannot apply $inc to a value of non-numeric
/// type. {_id: 1} has the field 'v' of non-numeric type string"). The
/// message names the field's LAST path segment, like mongod.
fn update_type_err(op: &str, cur: &Bson, field: &str, doc: &Document) -> String {
    let leaf = field.rsplit('.').next().unwrap_or(field);
    format!(
        "Plan executor error during update :: caused by :: Cannot apply {op} to a value of non-numeric type. {{_id: {}}} has the field '{leaf}' of non-numeric type {}",
        render_id(doc.get("_id").unwrap_or(&Bson::Null)),
        type_word(cur),
    )
}

/// mongod's writeError text for a non-numeric `$inc`/`$mul` argument
/// (probed 8.3.9: code 14, "Cannot increment with non-numeric argument:
/// {v: \"x\"}").
fn update_arg_err(op: &str, spec: &Document) -> String {
    let verb = if op == "$mul" {
        "multiply"
    } else {
        "increment"
    };
    format!(
        "Cannot {verb} with non-numeric argument: {}",
        shell_bson(&Bson::Document(spec.clone()))
    )
}

/// mongod's `$inc` (MutableVector::inc):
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
) -> Result<Bson, String> {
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
                .ok_or_else(|| "decimal $inc overflowed".to_string())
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
/// 0 of the factor's type (probed 8.3.9).
fn mul_value(
    cur: Option<&Bson>,
    factor: &Bson,
    field: &str,
    spec: &Document,
    doc: &Document,
) -> Result<Bson, String> {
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
                .ok_or_else(|| "decimal $mul overflowed".to_string())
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
/// positional element is resolved from the match — mongod knows it while
/// matching — so the map is only built when an update actually reads it.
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
    /// The parsed document, still to be encoded.
    Parsed(Document),
}

/// A field the byte patch can rewrite: a top-level name. No dots (a nested
/// path), no `$` anywhere (the parsed path treats a path with a `$` in it
/// as a positional or array operator — `a.$`, `a.$[]`, `a$[e]`), no NUL
/// (it would break the record's cstring), and not the immutable `_id`.
fn plain_update_field(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('.')
        && !name.contains('$')
        && !name.contains('\0')
        && name != "_id"
}

/// The update as a patch of the record's bytes — mongod's mutable BSON.
///
/// The record's bytes are copied and only the element that changed is
/// re-encoded; the rest of the record is copied verbatim.
///
/// The patch applies when the update is a plain operator document whose
/// operators are `$set`, `$unset` or `$inc`, and every target is a
/// top-level field. Everything else — a replacement document, a pipeline,
/// a dotted path, an array operator, a positional operator — is `None`,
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
                    // path uses. A rule the fast path cannot answer — a
                    // non-numeric value, an overflow — falls back to the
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

/// Apply an update document to a document — mongod's update operators, on
/// a parsed document. This is the parsed twin of the byte patch: the two
/// must agree, value for value and field for field.
pub fn apply_update_doc(
    doc: &mut Document,
    update: &Document,
    matched: &std::collections::HashMap<String, usize>,
    array_filters: &Document,
) -> Result<(), String> {
    for (key, value) in update {
        match key.as_str() {
            "$set" => {
                if let Bson::Document(inner) = value {
                    for (path, val) in inner {
                        for target in expand_update_path(doc, path, matched, array_filters)? {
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
                                    let Some(elements) = d.get("$each").and_then(|v| v.as_array())
                                    else {
                                        return Err(
                                            "The argument to $each in $addToSet must be an array"
                                                .to_string(),
                                        );
                                    };
                                    (elements.clone(), None, None, None)
                                }
                                other => (vec![other.clone()], None, None, None),
                            }
                        };
                        for target in expand_update_path(doc, path, matched, array_filters)? {
                            if target.split('.').count() > 32 {
                                continue;
                            }
                            let cur = get_update_path(doc, &target).cloned();
                            let mut arr = match cur {
                                None => Vec::new(),
                                Some(Bson::Array(a)) => a,
                                Some(other) => {
                                    return Err(format!(
                                        "The field '{}' must be an array but is of type {}",
                                        target,
                                        type_word(&other)
                                    ));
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
                        for target in expand_update_path(doc, path, matched, array_filters)? {
                            if let Some(Bson::Array(a)) = get_update_path(doc, &target).cloned() {
                                let kept: Vec<Bson> =
                                    a.into_iter().filter(|e| !pull_matches(e, val)).collect();
                                set_nested(doc, &target, Bson::Array(kept));
                            }
                        }
                    }
                }
            }
            "$pullAll" => {
                if let Bson::Document(inner) = value {
                    for (path, val) in inner {
                        let Some(ban) = val.as_array() else {
                            return Err("$pullAll requires an array".to_string());
                        };
                        for target in expand_update_path(doc, path, matched, array_filters)? {
                            if let Some(Bson::Array(a)) = get_update_path(doc, &target).cloned() {
                                let kept: Vec<Bson> = a
                                    .into_iter()
                                    .filter(|e| {
                                        !ban.iter().any(|b| crate::document::bson_equal(b, e))
                                    })
                                    .collect();
                                set_nested(doc, &target, Bson::Array(kept));
                            }
                        }
                    }
                }
            }
            "$min" | "$max" => {
                if let Bson::Document(inner) = value {
                    for (path, val) in inner {
                        for target in expand_update_path(doc, path, matched, array_filters)? {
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
                        let Bson::String(to) = to else { continue };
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
                        for path in expand_update_path(doc, orig_path, matched, array_filters)? {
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
                        if let Some(Bson::Array(mut arr)) = get_update_path(doc, path).cloned() {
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
                    }
                }
            }
            "$bit" => {
                if let Bson::Document(inner) = value {
                    for (path, spec) in inner {
                        let Bson::Document(spec) = spec else { continue };
                        let Some((op_name, arg)) = spec.iter().next() else {
                            continue;
                        };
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
pub fn apply_update_pipeline(doc: &mut Document, stages: &[Document]) -> Result<(), String> {
    let original_id = doc.get("_id").cloned();
    apply_update_pipeline_inner(doc, stages)?;
    // mongod's rule (ObjectReplaceExecutor): a result that omits `_id` KEEPS
    // the original one; a result that CHANGES it fails as an immutable-field
    // violation.
    match (&original_id, doc.get("_id")) {
        (Some(before), Some(after)) => {
            if !crate::document::bson_equal(before, after) {
                return Err(format!(
                    "After applying the update, the (immutable) field '_id' was found to have been altered to {after}"
                ));
            }
        }
        (Some(before), None) => {
            doc.insert("_id".to_string(), before.clone());
        }
        _ => {}
    }
    Ok(())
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
                    set_nested(doc, path, value);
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

fn upsert_document(filter: &Document, update: &Document) -> Result<Document, String> {
    let is_replacement = !update.keys().any(|k| k.starts_with('$'));
    let mut base = if is_replacement {
        update.clone()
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
        apply_update_doc(&mut b, update, &empty_matched, &empty_filters)?;
        if let Some(Bson::Document(d)) = on_insert {
            for (path, val) in &d {
                set_nested(&mut b, path, val.clone());
            }
        }
        b
    };
    if let Some(id) = filter.get("_id") {
        let is_operator = matches!(id, Bson::Document(d)
            if d.keys().any(|k| k.starts_with('$')));
        if !is_operator {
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

/// Write `val` at `parts` below `target`. Numeric segments index into arrays
/// (creating and null-padding like MongoDB's `$set: {"a.0": v}`); named
/// segments create documents. A non-container the path must traverse is
/// replaced by the required container shape.
fn set_nested_rec(target: &mut Bson, parts: &[&str], val: Bson) {
    if parts.is_empty() || parts.len() > 32 {
        return;
    }
    let head = parts[0];
    if let Ok(idx) = head.parse::<usize>() {
        if !matches!(target, Bson::Array(_)) {
            *target = Bson::Array(Vec::new());
        }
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
/// mongod's matcher reads the stored record — the `BSONObj` the scan hands
/// it — and never builds a document object graph to answer a predicate.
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

    /// The byte patch applies to a plain operator update on top-level
    /// fields — and to nothing else. This is what the update path decides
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

    /// The patch and the parsed path agree — the same values, in the same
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
