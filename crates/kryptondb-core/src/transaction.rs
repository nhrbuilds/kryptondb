//! Multi-document transactions: snapshot isolation with optimistic commit.
//!
//! A transaction runs against a private [`Engine`] whose databases are a
//! point-in-time snapshot of the global engine. Database states clone by
//! structural sharing, so starting a transaction is pointer work, not a copy,
//! and an open transaction never blocks ordinary readers or writers.
//!
//! Reads inside the transaction see that snapshot plus the transaction's own
//! writes. Nothing is visible to other sessions until commit.
//!
//! Commit is optimistic and document-granular: for each collection a
//! transaction touched, only the `_id`s it actually wrote (or read) are
//! compared against the live state. Two transactions that touch disjoint
//! documents in the same collection both commit, the normal case for many
//! concurrent agents sharing one collection. Overlapping documents, catalog
//! changes (create/drop) and structural changes (index definitions) conflict.
//! Reads are tracked per `_id` too (bounded; a collection read past the cap
//! counts as read wholesale): a transaction that also wrote a collection
//! cannot commit blind over a document in it that another transaction changed
//! after it read it. Reads of collections the transaction never writes stay
//! snapshot-isolated, like mongod's default. Commit failures are
//! [`EngineError::WriteConflict`], code 112 with the driver-retryable
//! `TransientTransactionError` label. Read-only transactions never conflict.
//!
//! There is no durability, a committed transaction lives in memory like
//! every other kryptondb write.

use std::collections::HashMap as StdHashMap;
use std::collections::HashSet as StdHashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bson::Document;
use im::HashMap as ImHashMap;
use parking_lot::RwLock;

use crate::collection::CollectionState;
use crate::database::DatabaseState;
use crate::engine::{Engine, EngineError};
use crate::idkey::IdKey;
use crate::raw::StoredDoc;

/// Abandoned transactions are aborted by the janitor after this long.
pub const DEFAULT_TRANSACTION_LIFETIME: Duration = Duration::from_secs(60);

/// Hard ceiling on concurrent transactions, mirroring the session cap.
const MAX_TRANSACTIONS: usize = 256;

/// Per-transaction cap on individually tracked read ids. Past it, a
/// collection's reads degrade to read-wholesale semantics: any concurrent
/// write to that collection conflicts.
const MAX_TRACKED_READS: usize = 10_000;

/// Documents a transaction has read, per namespace, bounded.
#[derive(Default)]
pub(crate) struct ReadSet {
    /// (db, collection) -> encoded `_id`s read.
    per_coll: StdHashMap<(String, String), StdHashSet<Vec<u8>>>,
    /// Collections read wholesale (too many documents to track individually).
    whole: StdHashSet<(String, String)>,
}

impl ReadSet {
    pub(crate) fn record(
        &mut self,
        db_name: &str,
        coll_name: &str,
        dks: impl IntoIterator<Item = Vec<u8>>,
    ) {
        let key = (db_name.to_string(), coll_name.to_string());
        if self.whole.contains(&key) {
            return;
        }
        let set = self.per_coll.entry(key.clone()).or_default();
        for dk in dks {
            if set.len() >= MAX_TRACKED_READS {
                self.per_coll.remove(&key);
                self.whole.insert(key);
                return;
            }
            set.insert(dk);
        }
    }

    pub(crate) fn mark_whole(&mut self, db_name: &str, coll_name: &str) {
        let key = (db_name.to_string(), coll_name.to_string());
        self.per_coll.remove(&key);
        self.whole.insert(key);
    }

    /// Every namespace with recorded reads, individual or wholesale.
    fn all_dbs(&self) -> Vec<String> {
        self.per_coll
            .keys()
            .chain(self.whole.iter())
            .map(|(db, _)| db.clone())
            .collect()
    }
}

/// Documents a transaction has written (inserted, updated, replaced, or
/// deleted), per namespace. Allows commit delta computation in O(|write_set|)
/// with zero iteration over untouched documents in `id_index`.
#[derive(Default)]
pub(crate) struct WriteSet {
    /// `(db, collection)` -> per-collection set of touched encoded `_id` keys.
    per_coll: StdHashMap<(String, String), Arc<parking_lot::Mutex<StdHashSet<IdKey>>>>,
    /// Collections replaced wholesale (e.g., via `set_collection`), which
    /// require a full diff against `base`.
    whole: StdHashSet<(String, String)>,
}

impl WriteSet {
    pub(crate) fn tracker_for(
        &mut self,
        db_name: &str,
        coll_name: &str,
    ) -> Arc<parking_lot::Mutex<StdHashSet<IdKey>>> {
        let key = (db_name.to_string(), coll_name.to_string());
        self.per_coll
            .entry(key)
            .or_insert_with(|| Arc::new(parking_lot::Mutex::new(StdHashSet::new())))
            .clone()
    }

    pub(crate) fn mark_whole(&mut self, db_name: &str, coll_name: &str) {
        let key = (db_name.to_string(), coll_name.to_string());
        self.per_coll.remove(&key);
        self.whole.insert(key);
    }

    fn is_whole(&self, db_name: &str, coll_name: &str) -> bool {
        self.whole
            .contains(&(db_name.to_string(), coll_name.to_string()))
    }

    fn get_tracker(
        &self,
        db_name: &str,
        coll_name: &str,
    ) -> Option<Arc<parking_lot::Mutex<StdHashSet<IdKey>>>> {
        self.per_coll
            .get(&(db_name.to_string(), coll_name.to_string()))
            .cloned()
    }
}

/// What a transaction changed in one collection, relative to its starting
/// snapshot.
///
/// Every variant carries the collection's DOCUMENT delta. The catalog and
/// structural variants need it too: the commit installs the whole collection
/// in those cases, so without the delta the durable log would miss the
/// documents that changed along with the indexes or the options.
enum CollWrite {
    /// The collection was created or dropped (catalog-level change).
    Catalog { docs: DocDelta },
    /// Index definitions or collection options changed.
    Structural { docs: DocDelta },
    /// Document-level writes: encoded `_id` -> new document, `None` = deleted.
    /// Document IDENTITY (the encoded `_id`), not the record id: record ids
    /// are minted inside each transaction's private snapshot, so two
    /// concurrent transactions can mint the same rid for different documents.
    /// The rid only matters at merge, where the live record's id is reused so
    /// an update replaces its record in place.
    Documents(DocDelta),
}

/// One collection's document delta: encoded `_id` -> the new stored record, or
/// `None` for a document that went away.
type DocDelta = StdHashMap<IdKey, Option<Arc<StoredDoc>>>;

/// Namespace-keyed map of everything a transaction changed.
type CollWrites = StdHashMap<(String, String), CollWrite>;

/// What a session's highest `txnNumber` produced: the outcome a command that
/// names that number is answered from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Outcome {
    Committed,
    Aborted,
    /// A retryable write: a write command carrying `lsid` + `txnNumber` and no
    /// `autocommit` advances the same record a transaction does.
    Retryable,
}

/// Session-scoped transaction state: the session's open transaction, or what
/// its highest number produced. This is the session's whole record, so a
/// command's number is compared with it and answered before anything runs.
#[derive(Clone)]
pub(crate) enum TxnRecord {
    Active(Arc<Transaction>),
    Finished {
        number: i64,
        outcome: Outcome,
        at: Instant,
    },
}

impl TxnRecord {
    /// The number this record is at.
    fn number(&self) -> i64 {
        match self {
            TxnRecord::Active(txn) => txn.number,
            TxnRecord::Finished { number, .. } => *number,
        }
    }

    fn is_open(&self) -> bool {
        matches!(self, TxnRecord::Active(_))
    }

    fn age(&self, now: Instant) -> Duration {
        match self {
            TxnRecord::Active(txn) => now.saturating_duration_since(txn.started),
            TxnRecord::Finished { at, .. } => now.saturating_duration_since(*at),
        }
    }
}

/// How a command's `txnNumber` sits against the session's record.
enum Standing {
    /// The session has no record: it never ran a transaction or a retryable
    /// write.
    Unrecorded,
    Below,
    At(TxnRecord),
    Above,
}

/// What a command at the record's own number is answered, from the outcome
/// that number produced.
fn finished_error(number: i64, outcome: Outcome) -> EngineError {
    match outcome {
        Outcome::Committed => EngineError::TransactionCommitted { number },
        Outcome::Aborted => EngineError::TransactionAborted { number },
        Outcome::Retryable => EngineError::TransactionNotFound { number },
    }
}

/// One open transaction: its private engine, the snapshot pins used to detect
/// write conflicts, the documents it read (for read-write conflict
/// detection), and its origin time for janitor reaping.
pub struct Transaction {
    session_id: String,
    number: i64,
    engine: Engine,
    base: Arc<StdHashMap<(String, String), Arc<CollectionState>>>,
    /// Database name -> snapshot handle identity. Detects a database that was
    /// dropped (or dropped and recreated) while the transaction was open.
    base_databases: StdHashMap<String, usize>,
    /// Documents read through the private engine, shared with it.
    reads: Arc<parking_lot::Mutex<ReadSet>>,
    /// Documents written through the private engine, shared with it.
    writes: Arc<parking_lot::Mutex<WriteSet>>,
    /// Serializes concurrent commit retries of the same session without
    /// holding the global `txns` table write lock during commit.
    commit_lock: parking_lot::Mutex<()>,
    /// A statement inside the transaction failed: mongod aborts the
    /// transaction, so later statements and the commit fail with
    /// `NoSuchTransaction` and none of its writes are applied.
    aborted: std::sync::atomic::AtomicBool,
    started: Instant,
}

impl Transaction {
    /// The private engine every command in this transaction executes against.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Logical session that owns this transaction.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Wire `txnNumber` this transaction was opened with.
    pub fn number(&self) -> i64 {
        self.number
    }

    /// Poison the transaction after a statement error, mongod's abort on
    /// error. The transaction stays registered so `abortTransaction` still
    /// answers cleanly, but no later statement or commit may use it.
    pub fn mark_aborted(&self) {
        self.aborted
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether a statement error already poisoned this transaction.
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Engine {
    /// How a command's number sits against the session's record.
    fn standing(&self, session_id: &str, number: i64) -> Standing {
        let txns = self.txns.read();
        match txns.get(session_id) {
            None => Standing::Unrecorded,
            Some(record) if number == record.number() => Standing::At(record.clone()),
            Some(record) if number < record.number() => Standing::Below,
            // A number above the record, open transaction or not: mongod
            // lets a higher number take over the session, and the open
            // transaction's writes are discarded (probed 9.0.9).
            Some(_) => Standing::Above,
        }
    }

    /// Record `number` as the session's highest, with what it produced.
    fn finish(&self, session_id: &str, number: i64, outcome: Outcome) {
        self.txns.write().insert(
            session_id.to_string(),
            TxnRecord::Finished {
                number,
                outcome,
                at: Instant::now(),
            },
        );
    }

    /// Open a transaction for `session_id`.
    ///
    /// The number decides: at the session's record the transaction is already
    /// there (117); below it the number is stale (225); above it the number
    /// starts fresh, and a transaction still open at a lower number is
    /// discarded along with its writes (probed 9.0.9).
    pub fn begin_transaction(
        &self,
        session_id: &str,
        number: i64,
    ) -> Result<Arc<Transaction>, EngineError> {
        let mut txns = self.txns.write();
        match txns.get(session_id) {
            Some(record) if number == record.number() => {
                return Err(EngineError::TransactionInProgress { number })
            }
            Some(record) if number < record.number() => {
                return Err(EngineError::TransactionTooOld { number })
            }
            _ => {}
        }
        let active = txns.values().filter(|record| record.is_open()).count();
        if active >= MAX_TRANSACTIONS {
            return Err(EngineError::OutOfMemory(format!(
                "too many transactions (max {})",
                MAX_TRANSACTIONS
            )));
        }
        // Finished records make a repeated command answer from the record
        // instead of running twice; bound them so a burst of one-shot
        // sessions cannot grow the registry without limit.
        let excess = txns.len().saturating_sub(MAX_TRANSACTIONS * 2);
        if excess > 0 {
            let now = Instant::now();
            let mut finished: Vec<(String, Duration)> = txns
                .iter()
                .filter(|(_, record)| !record.is_open())
                .map(|(id, record)| (id.clone(), record.age(now)))
                .collect();
            finished.sort_by_key(|(_, age)| *age);
            for (id, _) in finished.into_iter().take(excess) {
                txns.remove(&id);
            }
        }
        let (engine, reads, writes, base, base_databases) = self.transaction_snapshot();
        let txn = Arc::new(Transaction {
            session_id: session_id.to_string(),
            number,
            engine,
            base,
            base_databases,
            reads,
            writes,
            commit_lock: parking_lot::Mutex::new(()),
            aborted: std::sync::atomic::AtomicBool::new(false),
            started: Instant::now(),
        });
        txns.insert(session_id.to_string(), TxnRecord::Active(txn.clone()));
        Ok(txn)
    }

    /// Resolve the transaction a command inside `session_id` belongs to.
    ///
    /// The answer is the record's: a number the session never used, or one
    /// above its record, is [`EngineError::TransactionNotFound`] (251 with the
    /// driver's retryable label); below the record it is
    /// [`EngineError::TransactionTooOld`] (225); at it, the outcome decides --
    /// committed is 256, aborted is the labelled 251, and a retryable write's
    /// number names no transaction at all (probed 9.0.9).
    pub fn transaction_for(
        &self,
        session_id: &str,
        number: i64,
    ) -> Result<Arc<Transaction>, EngineError> {
        match self.standing(session_id, number) {
            Standing::At(TxnRecord::Active(txn)) if !txn.is_aborted() => Ok(txn),
            Standing::At(TxnRecord::Active(txn)) => {
                Err(EngineError::TransactionAborted { number: txn.number })
            }
            Standing::At(TxnRecord::Finished { outcome, .. }) => {
                Err(finished_error(number, outcome))
            }
            Standing::Below => Err(EngineError::TransactionTooOld { number }),
            Standing::Unrecorded | Standing::Above => {
                Err(EngineError::TransactionNotFound { number })
            }
        }
    }

    /// End the session's transaction after a statement error or a client
    /// abort: the record keeps the number, marked aborted, so every later
    /// command that names it answers the labelled 251 and the transaction's
    /// writes are never applied.
    pub fn mark_transaction_aborted(&self, session_id: &str, number: i64) {
        let mut txns = self.txns.write();
        // Only an OPEN transaction at this number is poisoned: a record that
        // already finished keeps its outcome (a commit that landed while a
        // statement was still running stays committed).
        if let Some(TxnRecord::Active(txn)) = txns.get(session_id) {
            if number == txn.number {
                txn.mark_aborted();
                txns.insert(
                    session_id.to_string(),
                    TxnRecord::Finished {
                        number,
                        outcome: Outcome::Aborted,
                        at: Instant::now(),
                    },
                );
            }
        }
    }

    pub fn abort_transaction(&self, session_id: &str, number: i64) -> Result<(), EngineError> {
        match self.standing(session_id, number) {
            Standing::At(TxnRecord::Active(txn)) => {
                if txn.is_aborted() {
                    return Err(EngineError::TransactionAborted { number });
                }
                self.mark_transaction_aborted(session_id, number);
                Ok(())
            }
            // An abort of a transaction the server already ended answers from
            // the outcome: the labelled 251 when it was aborted, 256 when it
            // committed (both probed 9.0.9).
            Standing::At(TxnRecord::Finished { outcome, .. }) => {
                Err(finished_error(number, outcome))
            }
            Standing::Below => Err(EngineError::TransactionTooOld { number }),
            Standing::Unrecorded | Standing::Above => {
                Err(EngineError::TransactionNotFound { number })
            }
        }
    }

    /// Commit atomically. Repeating a successful commit is idempotent; a
    /// conflict or memory rejection aborts the transaction (the driver retries
    /// the whole transaction), so the session's next command starts fresh.
    pub fn commit_transaction(&self, session_id: &str, number: i64) -> Result<(), EngineError> {
        let txn = match self.standing(session_id, number) {
            Standing::At(TxnRecord::Active(txn)) if !txn.is_aborted() => txn,
            Standing::At(TxnRecord::Active(txn)) => {
                return Err(EngineError::TransactionAborted { number: txn.number })
            }
            Standing::At(TxnRecord::Finished {
                outcome: Outcome::Committed,
                ..
            }) => return Ok(()),
            Standing::At(TxnRecord::Finished { outcome, .. }) => {
                return Err(finished_error(number, outcome))
            }
            Standing::Below => return Err(EngineError::TransactionTooOld { number }),
            Standing::Unrecorded | Standing::Above => {
                return Err(EngineError::TransactionNotFound { number })
            }
        };
        // Serialize retries for THIS transaction without holding the global
        // `txns` write lock across diffing and database application.
        let _commit_guard = txn.commit_lock.lock();
        {
            let txns = self.txns.read();
            match txns.get(session_id) {
                Some(TxnRecord::Finished {
                    number: recorded,
                    outcome: Outcome::Committed,
                    ..
                }) if *recorded == number => return Ok(()),
                Some(TxnRecord::Active(cur)) if Arc::ptr_eq(cur, &txn) && !cur.is_aborted() => {}
                _ => return Err(EngineError::TransactionNotFound { number }),
            }
        }
        let diff = txn.diff();
        let result = if diff.is_empty() {
            Ok(())
        } else {
            self.apply_transaction(&txn, &diff)
        };
        let mut txns = self.txns.write();
        match result {
            Ok(()) => {
                txns.insert(
                    session_id.to_string(),
                    TxnRecord::Finished {
                        number,
                        outcome: Outcome::Committed,
                        at: Instant::now(),
                    },
                );
                Ok(())
            }
            Err(error) => {
                if matches!(txns.get(session_id), Some(TxnRecord::Active(cur)) if Arc::ptr_eq(cur, &txn))
                {
                    txns.remove(session_id);
                }
                Err(error)
            }
        }
    }

    /// A retryable write -- a write command carrying `lsid` + `txnNumber` and
    /// no `autocommit` -- advances the session's record the way a transaction
    /// does, so the next transaction must start at a higher number (117 at
    /// the same number) and a lower one is 225.
    ///
    /// A number that was a transaction is refused with 217: mongod's session
    /// history remembers that the write was converted into a transaction, and
    /// a retry of it would apply a write the transaction already owns
    /// (probed 9.0.9). A retry at the record's own retryable-write number is
    /// the normal case and changes nothing.
    pub fn begin_retryable_write(&self, session_id: &str, number: i64) -> Result<(), EngineError> {
        match self.standing(session_id, number) {
            Standing::At(TxnRecord::Finished {
                outcome: Outcome::Retryable,
                ..
            }) => Ok(()),
            Standing::At(_) => Err(EngineError::IncompleteTransactionHistory),
            Standing::Below => Err(EngineError::TransactionTooOld { number }),
            Standing::Unrecorded | Standing::Above => {
                self.finish(session_id, number, Outcome::Retryable);
                Ok(())
            }
        }
    }

    /// Abort transactions that outlived `max_age` and forget finished records
    /// (kept briefly so a driver's retry stays answered from the record).
    /// Returns the number of records removed.
    pub fn reap_expired_transactions(&self, max_age: Duration) -> usize {
        let now = Instant::now();
        let mut txns = self.txns.write();
        let before = txns.len();
        txns.retain(|_, record| record.age(now) < max_age);
        before - txns.len()
    }
    /// What the transaction changed, per namespace, compared with its starting
    /// snapshot.
    ///
    /// Document-level changes are detected per `_id`, so two transactions that
    /// touch disjoint documents in one collection can both commit; only
    /// overlapping ids (or catalog/structural changes) conflict.
    fn diff_transaction(txn: &Transaction) -> CollWrites {
        let mut out: CollWrites = StdHashMap::new();
        let databases = txn.engine.databases.read();
        for (db_name, handle) in databases.iter() {
            let db = handle.read();
            for (coll, arc) in db.collections.iter() {
                match txn.base.get(&(db_name.clone(), coll.clone())) {
                    // Collection created inside the transaction: every
                    // document in it is a document the transaction wrote.
                    None => {
                        let empty = CollectionState::new();
                        let docs = doc_delta(&empty, arc);
                        out.insert((db_name.clone(), coll.clone()), CollWrite::Catalog { docs });
                    }
                    Some(base) if !Arc::ptr_eq(base, arc) => {
                        let writes_guard = txn.writes.lock();
                        let whole = writes_guard.is_whole(db_name, coll);
                        let tracker = (!whole)
                            .then(|| writes_guard.get_tracker(db_name, coll))
                            .flatten();
                        drop(writes_guard);
                        let docs = if whole {
                            doc_delta(base, arc)
                        } else if let Some(tracker) = tracker {
                            let touched = tracker.lock();
                            doc_delta_from_write_set(base, arc, &touched)
                        } else {
                            DocDelta::new()
                        };
                        if let Some(write) = classify_collection_write_with_docs(base, arc, docs) {
                            out.insert((db_name.clone(), coll.clone()), write);
                        }
                    }
                    _ => {}
                }
            }
        }
        for (db_name, coll) in txn.base.keys() {
            let present = databases
                .get(db_name)
                .map(|h| h.read().get_collection(coll).is_some())
                .unwrap_or(false);
            if !present {
                // The collection was dropped: every document it held is a
                // document that went away.
                let base = txn.base.get(&(db_name.clone(), coll.clone()));
                let docs = match base {
                    Some(base) => {
                        let empty = CollectionState::new();
                        doc_delta(base, &empty)
                    }
                    None => DocDelta::new(),
                };
                out.insert((db_name.clone(), coll.clone()), CollWrite::Catalog { docs });
            }
        }
        out
    }

    fn apply_transaction(&self, txn: &Transaction, writes: &CollWrites) -> Result<(), EngineError> {
        // The runtime ceiling is real memory, so it needs no pre-mutation walk
        // of every database (the old `estimate_runtime_bytes()` here took one
        // lock per database, per commit, and reported N x the template at N
        // branches). Read RSS once instead.
        let rss_before = Engine::rss_bytes();
        let (_limit_db, limit_runtime) = self.memory_limits();

        let mut names: Vec<String> = writes.keys().map(|(db, _)| db.clone()).collect();
        // Read sets may reference databases the transaction never wrote:
        // cross-collection read-write conflicts must be detected too.
        names.extend(txn.reads.lock().all_dbs());
        names.sort();
        names.dedup();
        // Single-DB existing-database fast path: avoid acquiring the global
        // `databases.write()` lock when committing against a single already-
        // existing database so unrelated databases do not serialize behind it.
        // Multi-DB transactions and database-creating commits still take
        // `databases.write()` for cross-DB atomicity and rollback safety.
        let mut global_guard = None;
        let mut handles: Vec<(String, Arc<RwLock<DatabaseState>>)> =
            Vec::with_capacity(names.len());
        let mut created: Vec<String> = Vec::new();
        let single_existing = if names.len() == 1 {
            let name = &names[0];
            let g = self.databases.read();
            if let Some(handle) = g.get(name) {
                if let Some(base) = txn.base_databases.get(name) {
                    if Arc::as_ptr(handle) as usize != *base {
                        return Err(EngineError::WriteConflict);
                    }
                }
                handles.push((name.clone(), handle.clone()));
                true
            } else {
                false
            }
        } else {
            false
        };
        if !single_existing {
            let mut global = self.databases.write();
            // A database that existed at transaction start must still be the
            // same handle: a concurrent drop (or drop + recreate) is a write
            // conflict, never a resurrection of a dropped branch.
            for name in &names {
                if let Some(base) = txn.base_databases.get(name) {
                    let unchanged = global
                        .get(name)
                        .is_some_and(|handle| Arc::as_ptr(handle) as usize == *base);
                    if !unchanged {
                        return Err(EngineError::WriteConflict);
                    }
                }
            }
            for name in &names {
                match global.get(name) {
                    Some(handle) => handles.push((name.clone(), handle.clone())),
                    None => {
                        // A transaction may create a database by inserting into it.
                        let handle =
                            Arc::new(RwLock::new(DatabaseState::with_retire(self.retire.clone())));
                        global.insert(name.clone(), handle.clone());
                        created.push(name.clone());
                        handles.push((name.clone(), handle));
                    }
                }
            }
            global_guard = Some(global);
        }
        let mut guards: Vec<_> = handles.iter().map(|(_, handle)| handle.write()).collect();

        // Memory accounting per database, accumulated while checking conflicts.
        let mut per_db_delta: Vec<(usize, usize)> = vec![(0, 0); handles.len()];

        // Conflict detection. Every check runs while holding every affected
        // database's write lock, so a passing commit cannot race a concurrent
        // writer between check and install.
        for (index, (name, _)) in handles.iter().enumerate() {
            let db = &*guards[index];
            for ((_, coll), write) in writes.iter().filter(|((db, _), _)| db == name) {
                match write {
                    CollWrite::Catalog { .. } | CollWrite::Structural { .. } => {
                        let base = txn.base.get(&(name.clone(), coll.clone()));
                        let current = db.get_collection(coll);
                        let unchanged = match (base, current) {
                            (Some(base), Some(current)) => Arc::ptr_eq(base, &current),
                            // Created: fine unless someone else created it too.
                            (None, None) => true,
                            _ => false,
                        };
                        if !unchanged {
                            drop(guards);
                            rollback_created_opt(&mut global_guard, &created);
                            return Err(EngineError::WriteConflict);
                        }
                    }
                    CollWrite::Documents(docs) => {
                        let Some(current) = db.get_collection(coll) else {
                            drop(guards);
                            rollback_created_opt(&mut global_guard, &created);
                            return Err(EngineError::WriteConflict);
                        };
                        // A UNIQUE secondary key the live collection already
                        // holds under another `_id` is a conflict with
                        // whoever wrote it, not a duplicate to install: the
                        // commit refuses with mongod's WriteConflict (112,
                        // retryable) instead of leaving two documents under
                        // one unique key.
                        //
                        // A key this same statement FREES is not a conflict:
                        // deleting a document and inserting another under its
                        // unique key is legal inside one transaction, because
                        // the merge installs both and no reader can observe
                        // the intermediate state.
                        let specs: Vec<crate::collection::IndexSpec> =
                            current.index_specs.values().cloned().collect();
                        let mut freed: std::collections::HashSet<u64> =
                            std::collections::HashSet::new();
                        for (dk, change) in docs {
                            if change.is_none() {
                                if let Some(&rid) = current.id_index.get(dk) {
                                    freed.insert(rid);
                                }
                            }
                        }
                        for (dk, change) in docs {
                            let Some(stored) = change else { continue };
                            let self_rid = current.id_index.get(dk).copied();
                            if let Some(holder) =
                                current.first_unique_conflict_rid(self_rid, stored, &specs)
                            {
                                if !freed.contains(&holder) {
                                    drop(guards);
                                    rollback_created_opt(&mut global_guard, &created);
                                    return Err(EngineError::WriteConflict);
                                }
                            }
                        }
                        if let Some(base) = txn.base.get(&(name.clone(), coll.clone())) {
                            if !Arc::ptr_eq(base, &current) {
                                // The collection moved under us: only the
                                // documents this transaction actually wrote
                                // may have changed.
                                for dk in docs.keys() {
                                    if !docs_equal_at_dk(base, &current, dk.as_bytes()) {
                                        drop(guards);
                                        rollback_created_opt(&mut global_guard, &created);
                                        return Err(EngineError::WriteConflict);
                                    }
                                }
                            }
                        }
                        // Memory accounting: what our writes replace and add,
                        // measured against the live state we merge onto.
                        for (dk, change) in docs {
                            let (before, after) = &mut per_db_delta[index];
                            *before += current
                                .id_index
                                .get(dk)
                                .and_then(|rid| current.documents.get(rid))
                                .map(|d| d.wire_len())
                                .unwrap_or(0);
                            *after += change.as_ref().map(|d| d.wire_len()).unwrap_or(0);
                        }
                    }
                }
            }
        }

        // Read-write conflict detection: a transaction that wrote a collection
        // must not commit blind over documents in THAT collection another
        // transaction changed after it read them. Reads of collections the
        // transaction never writes stay snapshot-isolated, like mongod's
        // default. Read-only transactions (no writes) never get here, their
        // diff is empty.
        {
            let reads = txn.reads.lock();
            let wrote =
                |db: &str, coll: &str| writes.contains_key(&(db.to_string(), coll.to_string()));
            for ((db_name, coll), set) in reads.per_coll.iter() {
                if !wrote(db_name, coll) {
                    continue;
                }
                let Some((index, _)) = handles.iter().enumerate().find(|(_, (n, _))| n == db_name)
                else {
                    continue;
                };
                let db = &*guards[index];
                let base = txn.base.get(&(db_name.clone(), coll.clone()));
                let current = db.get_collection(coll);
                match (base, current) {
                    (Some(base), Some(current)) if !Arc::ptr_eq(base, &current) => {
                        for dk in set {
                            if !docs_equal_at_dk(base, &current, dk) {
                                drop(guards);
                                rollback_created_opt(&mut global_guard, &created);
                                return Err(EngineError::WriteConflict);
                            }
                        }
                    }
                    // The collection we read was dropped, or existed globally
                    // but not in our snapshot (created concurrently).
                    (Some(_), None) | (None, Some(_)) => {
                        drop(guards);
                        rollback_created_opt(&mut global_guard, &created);
                        return Err(EngineError::WriteConflict);
                    }
                    _ => {}
                }
            }
            for (db_name, coll) in reads.whole.iter() {
                if !wrote(db_name, coll) {
                    continue;
                }
                let Some((index, _)) = handles.iter().enumerate().find(|(_, (n, _))| n == db_name)
                else {
                    continue;
                };
                let db = &*guards[index];
                let base = txn.base.get(&(db_name.clone(), coll.clone()));
                let current = db.get_collection(coll);
                let changed = match (base, current) {
                    (Some(base), Some(current)) => !Arc::ptr_eq(base, &current),
                    // A wholesale-read collection that appeared or vanished.
                    (None, Some(_)) | (Some(_), None) => true,
                    _ => false,
                };
                if changed {
                    drop(guards);
                    rollback_created_opt(&mut global_guard, &created);
                    return Err(EngineError::WriteConflict);
                }
            }
        }

        // Enforce memory caps for the aggregate commit, not just per command.
        let mut runtime_delta: i128 = 0;
        for (index, (name, _)) in handles.iter().enumerate() {
            let db = &*guards[index];
            let (mut before, mut after) = per_db_delta[index];
            // Catalog/structural writes account whole-collection sizes.
            for ((_, coll), write) in writes.iter().filter(|((db, _), _)| db == name) {
                if matches!(write, CollWrite::Documents(_)) {
                    continue;
                }
                let private = txn
                    .engine
                    .databases
                    .read()
                    .get(name)
                    .and_then(|h| h.read().get_collection(coll));
                if let Some(base) = txn.base.get(&(name.clone(), coll.clone())) {
                    before += base.total_enforced_bytes();
                }
                if let Some(arc) = private {
                    after += arc.total_enforced_bytes();
                }
            }
            runtime_delta += after as i128 - before as i128;
            // The per-database override, not the engine default: a minted
            // branch carries its own allowance, and every other write path
            // enforces against it.
            let db_limit = self.db_memory_limit(name);
            if db_limit > 0 {
                // Charge the branch for what it added, clamped PER COLLECTION
                // exactly as `own_bytes_locked` does. Subtracting the database's
                // total base in one go would let a branch delete a large
                // inherited collection to buy headroom the per-write ceiling
                // would not grant, and stale bases would inflate the credit.
                let projected = self
                    .own_enforced_bytes_of_state(name, db)
                    .saturating_sub(before)
                    .saturating_add(after);
                if projected > db_limit {
                    drop(guards);
                    rollback_created_opt(&mut global_guard, &created);
                    return Err(EngineError::OutOfMemory(format!(
                        "database {} memory limit exceeded on commit ({} > {})",
                        name, projected, db_limit
                    )));
                }
            }
        }
        if limit_runtime > 0
            && rss_before > 0
            && rss_before as i128 + runtime_delta > limit_runtime as i128
        {
            drop(guards);
            rollback_created_opt(&mut global_guard, &created);
            return Err(EngineError::OutOfMemory(
                "runtime memory limit exceeded on commit".into(),
            ));
        }
        let rss_limit = self.rss_limit();
        if rss_limit > 0 && runtime_delta > 0 {
            let rss = Engine::rss_bytes();
            let watermark = (rss_limit * 3 / 4) as i128;
            if rss > 0 && rss as i128 + runtime_delta > watermark {
                drop(guards);
                rollback_created_opt(&mut global_guard, &created);
                return Err(EngineError::OutOfMemory(
                    "RSS limit exceeded on commit".into(),
                ));
            }
        }

        // Install the writes. Holding every affected database's write lock
        // makes a multi-collection commit atomic for readers in those DBs.
        for (index, (name, _)) in handles.iter().enumerate() {
            let db = &mut *guards[index];
            for ((_, coll), write) in writes.iter().filter(|((db, _), _)| db == name) {
                match write {
                    CollWrite::Catalog { docs } => {
                        match txn.base.get(&(name.clone(), coll.clone())) {
                            // Created: install the transaction's version.
                            None => {
                                let arc = txn
                                    .engine
                                    .databases
                                    .read()
                                    .get(name)
                                    .and_then(|h| h.read().get_collection(coll));
                                if let Some(arc) = arc {
                                    // The log records the documents the
                                    // transaction created, the transaction's own
                                    // writes never reached it.
                                    self.log_delta(name, coll, Some(&arc), None, docs);
                                    let mut arc = arc;
                                    // The live collection carries the log handle
                                    // and must not retain the transaction's write tracker.
                                    let live_coll = Arc::make_mut(&mut arc);
                                    live_coll.log =
                                        self.log.as_ref().map(|log| log.collection(name, coll));
                                    live_coll.txn_write_set = None;
                                    db.set_collection(coll, arc);
                                }
                            }
                            // Dropped.
                            Some(base) => {
                                db.remove_collection(coll);
                                // Every document of the dropped collection is
                                // a delete. The seam records DOCUMENTS, not
                                // the catalog: a dropped collection comes
                                // back as an empty one, and the checkpoint
                                // carries the catalog.
                                self.log_delta(name, coll, None, Some(base), docs);
                            }
                        }
                    }
                    CollWrite::Structural { docs } => {
                        let arc = txn
                            .engine
                            .databases
                            .read()
                            .get(name)
                            .and_then(|h| h.read().get_collection(coll));
                        if let Some(arc) = arc {
                            // The whole collection is installed, so the
                            // documents that changed with it are recorded
                            // here.
                            let before = db.get_collection(coll);
                            self.log_delta(name, coll, Some(&arc), before.as_deref(), docs);
                            let mut arc = arc;
                            let live_coll = Arc::make_mut(&mut arc);
                            live_coll.log = self.log.as_ref().map(|log| log.collection(name, coll));
                            live_coll.txn_write_set = None;
                            db.set_collection(coll, arc);
                        }
                    }
                    CollWrite::Documents(docs) => {
                        // Merge onto the live state: other transactions may
                        // have committed disjoint documents since our
                        // snapshot, and those must survive.
                        let Some(current) = db.get_collection(coll) else {
                            continue;
                        };
                        let mut merged = (*current).clone();
                        // The merge must NOT record through the store's
                        // capture points: the log sees this transaction's
                        // writes once, below, from the delta. The live
                        // collection's own handle would otherwise record the
                        // merge a second time.
                        merged.log = None;
                        merged.txn_write_set = None;
                        let specs: Vec<crate::collection::IndexSpec> =
                            merged.index_specs.values().cloned().collect();
                        for (dk, change) in docs {
                            match change {
                                Some(stored) => {
                                    // Replace at the live record's id when the
                                    // document is still there (mongod preserves
                                    // RecordId on update); a record removed
                                    // under us re-inserts at a fresh id.
                                    if let Some(&rid) = current.id_index.get(dk) {
                                        merged.store_arc_at_rid(
                                            rid,
                                            dk.as_bytes(),
                                            Arc::clone(stored),
                                            stored.wire_len() as u64,
                                            &specs,
                                        );
                                    } else if let Some(id) =
                                        stored.id_element().and_then(|e| e.to_bson())
                                    {
                                        merged.insert_inner(
                                            dk.clone(),
                                            id,
                                            (**stored).clone(),
                                            stored.wire_len() as u64,
                                            &specs,
                                        );
                                    }
                                }
                                None => {
                                    merged.remove_by_dk(dk.as_bytes());
                                }
                            }
                        }
                        // The log records the transaction's writes exactly
                        // once, here: the transaction's private engine has
                        // no log, so an aborted transaction leaves nothing
                        // behind and a committed one is recorded at the
                        // moment it becomes real.
                        self.log_delta(name, coll, Some(&merged), Some(&current), docs);
                        // The live collection carries the log handle, so the
                        // writes that follow are recorded too.
                        merged.log = self.log.as_ref().map(|log| log.collection(name, coll));
                        db.set_collection(coll, Arc::new(merged));
                    }
                }
            }
        }
        // Publish buffered change events only after the writes are in place.
        let (events, _) = txn.engine.watch_registry().events_after(0, usize::MAX);
        let lsid = lsid_for_session(&txn.session_id);
        for event in events {
            let _ = self
                .watch
                .push_event(&event, lsid.clone(), Some(txn.number));
        }
        drop(guards);
        Ok(())
    }

    /// Record one collection's document delta in the durable log.
    ///
    /// A transaction's own writes never reach the log, its private engine
    /// has none, so an aborted transaction leaves nothing behind, so the
    /// log sees them exactly once, when the transaction commits.
    ///
    /// `live` is the collection as it stands AFTER the commit, `before` the
    /// collection as it stood BEFORE it (the live collection for a merge,
    /// the transaction's snapshot for a wholesale install, `None` for a
    /// collection the transaction created). The difference decides the op's
    /// shape: a document that was already there is a REPLACE (its `_id` is
    /// immutable, so the key does not ride along), a new one is an INSERT.
    fn log_delta(
        &self,
        db_name: &str,
        coll_name: &str,
        live: Option<&CollectionState>,
        before: Option<&CollectionState>,
        delta: &DocDelta,
    ) {
        let Some(log) = &self.log else {
            return;
        };
        let handle = log.collection(db_name, coll_name);
        for (dk, change) in delta {
            match change {
                Some(_) => {
                    let Some(live) = live else {
                        continue;
                    };
                    let Some(&rid) = live.id_index.get(dk) else {
                        continue;
                    };
                    let Some(doc) = live.documents.get(&rid) else {
                        continue;
                    };
                    let bytes = doc.as_bytes();
                    if before.is_some_and(|b| b.id_index.contains_key(dk)) {
                        handle.append(&crate::journal::JournalOp::Replace {
                            rid,
                            bytes: bytes.to_vec(),
                        });
                    } else {
                        handle.append(&crate::journal::JournalOp::Insert {
                            rid,
                            id_key: dk.as_bytes().to_vec(),
                            bytes: bytes.to_vec(),
                        });
                    }
                }
                None => {
                    let Some(before) = before else {
                        continue;
                    };
                    let Some(&rid) = before.id_index.get(dk) else {
                        continue;
                    };
                    handle.append(&crate::journal::JournalOp::Delete {
                        rid,
                        id_key: dk.as_bytes().to_vec(),
                    });
                }
            }
        }
    }
}

/// Rebuild the `lsid` document from the session's hex id. mongod also stamps
/// a `uid` (the user id hash); for an unauthenticated server that is SHA-256
/// of the empty string, the constant mongod itself reports.
fn lsid_for_session(session_hex: &str) -> Option<Document> {
    let bytes: Option<Vec<u8>> = (0..session_hex.len())
        .step_by(2)
        .map(|i| {
            session_hex
                .get(i..i + 2)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        })
        .collect();
    let bytes = bytes?;
    if bytes.len() != 16 {
        return None;
    }
    Some(bson::doc! {
        "id": bson::Bson::Binary(bson::Binary {
            subtype: bson::spec::BinarySubtype::Uuid,
            bytes,
        }),
        "uid": bson::Bson::Binary(bson::Binary {
            subtype: bson::spec::BinarySubtype::Generic,
            // SHA-256 of the empty string: mongod's uid for an
            // unauthenticated session (probed on 9.0.9).
            bytes: vec![
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
                0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
                0x78, 0x52, 0xb8, 0x55,
            ],
        }),
    })
}

/// Fast equality check for one `_id` across two collection states: short-
/// circuits on identical `Arc` pointers without parsing either document.
fn docs_equal_at_dk(a: &CollectionState, b: &CollectionState, dk: &[u8]) -> bool {
    match (a.id_index.get(dk), b.id_index.get(dk)) {
        (None, None) => true,
        (Some(arid), Some(brid)) => match (a.documents.get(arid), b.documents.get(brid)) {
            (Some(ad), Some(bd)) => Arc::ptr_eq(ad, bd) || ad.parse() == bd.parse(),
            (None, None) => true,
            _ => false,
        },
        _ => false,
    }
}

/// Remove databases this commit created before it failed, so a rejected
/// transaction leaves no trace.
type DbMapWriteGuard<'a> =
    parking_lot::RwLockWriteGuard<'a, ImHashMap<String, Arc<RwLock<DatabaseState>>>>;

fn rollback_created_opt(global: &mut Option<DbMapWriteGuard<'_>>, created: &[String]) {
    if let Some(global) = global.as_mut() {
        for name in created {
            global.remove(name);
        }
    }
}

/// Classify one collection's changes against its starting snapshot using a
/// precomputed document delta. `None` means only bookkeeping moved, nothing to
/// check, nothing to install.
fn classify_collection_write_with_docs(
    base: &CollectionState,
    new: &CollectionState,
    docs: DocDelta,
) -> Option<CollWrite> {
    if base.index_specs != new.index_specs || base.options != new.options {
        return Some(CollWrite::Structural { docs });
    }
    if docs.is_empty() {
        None
    } else {
        Some(CollWrite::Documents(docs))
    }
}

/// True O(|write_set|) document delta: examines ONLY the `_id` keys recorded
/// in the transaction's write set, with zero iteration over untouched
/// documents in `id_index`.
fn doc_delta_from_write_set(
    base: &CollectionState,
    new: &CollectionState,
    touched: &StdHashSet<IdKey>,
) -> DocDelta {
    let mut docs: DocDelta = StdHashMap::with_capacity(touched.len());
    for dk in touched {
        match (base.id_index.get(dk), new.id_index.get(dk)) {
            (None, None) => {
                // Inserted and then deleted inside the same transaction.
            }
            (Some(_), None) => {
                docs.insert(dk.clone(), None);
            }
            (None, Some(nrid)) => {
                if let Some(doc) = new.documents.get(nrid) {
                    docs.insert(dk.clone(), Some(Arc::clone(doc)));
                }
            }
            (Some(brid), Some(nrid)) => {
                let unchanged = brid == nrid
                    && base
                        .documents
                        .get(brid)
                        .zip(new.documents.get(nrid))
                        .is_some_and(|(b, n)| Arc::ptr_eq(b, n));
                if !unchanged {
                    if let Some(doc) = new.documents.get(nrid) {
                        docs.insert(dk.clone(), Some(Arc::clone(doc)));
                    }
                }
            }
        }
    }
    docs
}

/// Full-collection document delta used only for wholesale catalog operations
/// (collection create/drop or wholesale `set_collection` replacement).
fn doc_delta(base: &CollectionState, new: &CollectionState) -> DocDelta {
    let mut docs: DocDelta = StdHashMap::new();
    let mut base_iter = base.id_index.iter();
    let mut new_iter = new.id_index.iter();
    let mut pending_base = base_iter.next();
    let mut pending_new = new_iter.next();
    loop {
        match (pending_base, pending_new) {
            (None, None) => break,
            (None, Some((dk, rid))) => {
                docs.insert(dk.clone(), Some(Arc::clone(&new.documents[rid])));
                pending_new = new_iter.next();
            }
            (Some((dk, _)), None) => {
                docs.insert(dk.clone(), None);
                pending_base = base_iter.next();
            }
            (Some((bdk, brid)), Some((ndk, nrid))) => match ndk.as_bytes().cmp(bdk.as_bytes()) {
                std::cmp::Ordering::Less => {
                    docs.insert(ndk.clone(), Some(Arc::clone(&new.documents[nrid])));
                    pending_new = new_iter.next();
                }
                std::cmp::Ordering::Greater => {
                    docs.insert(bdk.clone(), None);
                    pending_base = base_iter.next();
                }
                std::cmp::Ordering::Equal => {
                    let unchanged = brid == nrid
                        && base
                            .documents
                            .get(brid)
                            .zip(new.documents.get(nrid))
                            .is_some_and(|(b, n)| Arc::ptr_eq(b, n));
                    if !unchanged {
                        docs.insert(ndk.clone(), Some(Arc::clone(&new.documents[nrid])));
                    }
                    pending_base = base_iter.next();
                    pending_new = new_iter.next();
                }
            },
        }
    }
    docs
}

impl Transaction {
    fn diff(&self) -> CollWrites {
        Engine::diff_transaction(self)
    }
}
