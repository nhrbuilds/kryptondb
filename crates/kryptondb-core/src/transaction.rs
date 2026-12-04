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

use crate::collection::{doc_bytes, CollectionState};
use crate::database::DatabaseState;
use crate::engine::{Engine, EngineError};
use crate::idkey::IdKey;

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

/// One collection's document delta: encoded `_id` -> the new document, or
/// `None` for a document that went away.
type DocDelta = StdHashMap<IdKey, Option<Document>>;

/// Namespace-keyed map of everything a transaction changed.
type CollWrites = StdHashMap<(String, String), CollWrite>;

/// Session-scoped transaction state.
#[derive(Clone)]
pub(crate) enum TxnRecord {
    Active(Arc<Transaction>),
    Committed { number: i64, at: Instant },
}

/// One open transaction: its private engine, the snapshot pins used to detect
/// write conflicts, the documents it read (for read-write conflict
/// detection), and its origin time for janitor reaping.
pub struct Transaction {
    session_id: String,
    number: i64,
    engine: Engine,
    base: StdHashMap<(String, String), Arc<CollectionState>>,
    /// Database name -> snapshot handle identity. Detects a database that was
    /// dropped (or dropped and recreated) while the transaction was open.
    base_databases: StdHashMap<String, usize>,
    /// Documents read through the private engine, shared with it.
    reads: Arc<parking_lot::Mutex<ReadSet>>,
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
}

impl Engine {
    /// Open a transaction for `session_id`. Fails if that session already has
    /// one open; the caller must commit or abort it first.
    pub fn begin_transaction(
        &self,
        session_id: &str,
        number: i64,
    ) -> Result<Arc<Transaction>, EngineError> {
        let mut txns = self.txns.write();
        if matches!(txns.get(session_id), Some(TxnRecord::Active(_))) {
            return Err(EngineError::TransactionInProgress);
        }
        let active = txns
            .values()
            .filter(|record| matches!(record, TxnRecord::Active(_)))
            .count();
        if active >= MAX_TRANSACTIONS {
            return Err(EngineError::OutOfMemory(format!(
                "too many transactions (max {})",
                MAX_TRANSACTIONS
            )));
        }
        // Committed tombstones make commit retries idempotent; bound them so a
        // burst of one-shot sessions cannot grow the registry without limit.
        let excess = txns.len().saturating_sub(MAX_TRANSACTIONS * 2);
        if excess > 0 {
            let mut tombstones: Vec<(String, Instant)> = txns
                .iter()
                .filter_map(|(id, record)| match record {
                    TxnRecord::Committed { at, .. } => Some((id.clone(), *at)),
                    TxnRecord::Active(_) => None,
                })
                .collect();
            tombstones.sort_by_key(|(_, at)| *at);
            for (id, _) in tombstones.into_iter().take(excess) {
                txns.remove(&id);
            }
        }
        let (engine, reads, base, base_databases) = self.transaction_snapshot();
        let txn = Arc::new(Transaction {
            session_id: session_id.to_string(),
            number,
            engine,
            base,
            base_databases,
            reads,
            started: Instant::now(),
        });
        txns.insert(session_id.to_string(), TxnRecord::Active(txn.clone()));
        Ok(txn)
    }

    /// Resolve the transaction a command inside `session_id` belongs to.
    /// A missing or mismatched transaction is `NoSuchTransaction`, exactly as
    /// mongod reports a stale `txnNumber`.
    pub fn transaction_for(
        &self,
        session_id: &str,
        number: i64,
    ) -> Result<Arc<Transaction>, EngineError> {
        match self.txns.read().get(session_id) {
            Some(TxnRecord::Active(txn)) if txn.number == number => Ok(txn.clone()),
            _ => Err(EngineError::NoSuchTransaction),
        }
    }

    pub fn abort_transaction(&self, session_id: &str, number: i64) -> Result<(), EngineError> {
        let mut txns = self.txns.write();
        match txns.get(session_id) {
            Some(TxnRecord::Active(txn)) if txn.number == number => {
                txns.remove(session_id);
                Ok(())
            }
            _ => Err(EngineError::NoSuchTransaction),
        }
    }

    /// Commit atomically. Repeating a successful commit is idempotent; a
    /// conflict or memory rejection aborts the transaction (the driver retries
    /// the whole transaction), so the session's next command starts fresh.
    pub fn commit_transaction(&self, session_id: &str, number: i64) -> Result<(), EngineError> {
        let mut txns = self.txns.write();
        let txn = match txns.get(session_id) {
            Some(TxnRecord::Committed {
                number: committed, ..
            }) if *committed == number => return Ok(()),
            Some(TxnRecord::Active(txn)) if txn.number == number => txn.clone(),
            _ => return Err(EngineError::NoSuchTransaction),
        };
        let diff = txn.diff();
        let result = if diff.is_empty() {
            Ok(())
        } else {
            self.apply_transaction(&txn, &diff)
        };
        match result {
            Ok(()) => {
                txns.insert(
                    session_id.to_string(),
                    TxnRecord::Committed {
                        number,
                        at: Instant::now(),
                    },
                );
                Ok(())
            }
            Err(error) => {
                txns.remove(session_id);
                Err(error)
            }
        }
    }

    /// Abort transactions that outlived `max_age` and forget committed records
    /// (kept briefly so a driver's commit retry stays idempotent). Returns the
    /// number of records removed.
    pub fn reap_expired_transactions(&self, max_age: Duration) -> usize {
        let now = Instant::now();
        let mut txns = self.txns.write();
        let before = txns.len();
        txns.retain(|_, record| match record {
            TxnRecord::Active(txn) => now.saturating_duration_since(txn.started) < max_age,
            TxnRecord::Committed { at, .. } => now.saturating_duration_since(*at) < max_age,
        });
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
                        if let Some(write) = classify_collection_write(base, arc) {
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
        let mut global = self.databases.write();
        // A database that existed at transaction start must still be the same
        // handle: a concurrent drop (or drop + recreate) is a write conflict,
        // never a resurrection of a dropped branch.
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
        let mut handles: Vec<(String, Arc<RwLock<DatabaseState>>)> =
            Vec::with_capacity(names.len());
        let mut created: Vec<String> = Vec::new();
        for name in &names {
            match global.get(name) {
                Some(handle) => handles.push((name.clone(), handle.clone())),
                None => {
                    // A transaction may create a database by inserting into it.
                    let handle = Arc::new(RwLock::new(DatabaseState::new()));
                    global.insert(name.clone(), handle.clone());
                    created.push(name.clone());
                    handles.push((name.clone(), handle));
                }
            }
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
                            rollback_created(&mut global, &created);
                            return Err(EngineError::WriteConflict);
                        }
                    }
                    CollWrite::Documents(docs) => {
                        let Some(current) = db.get_collection(coll) else {
                            drop(guards);
                            rollback_created(&mut global, &created);
                            return Err(EngineError::WriteConflict);
                        };
                        if let Some(base) = txn.base.get(&(name.clone(), coll.clone())) {
                            if !Arc::ptr_eq(base, &current) {
                                // The collection moved under us: only the
                                // documents this transaction actually wrote
                                // may have changed.
                                for dk in docs.keys() {
                                    if base.get_by_dk(dk.as_bytes())
                                        != current.get_by_dk(dk.as_bytes())
                                    {
                                        drop(guards);
                                        rollback_created(&mut global, &created);
                                        return Err(EngineError::WriteConflict);
                                    }
                                }
                            }
                        }
                        // Memory accounting: what our writes replace and add,
                        // measured against the live state we merge onto.
                        for (dk, change) in docs {
                            let (before, after) = &mut per_db_delta[index];
                            *before += current.get_by_dk(dk.as_bytes()).map(doc_bytes).unwrap_or(0)
                                as usize;
                            *after += change.as_ref().map(doc_bytes).unwrap_or(0) as usize;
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
                            if base.get_by_dk(dk) != current.get_by_dk(dk) {
                                drop(guards);
                                rollback_created(&mut global, &created);
                                return Err(EngineError::WriteConflict);
                            }
                        }
                    }
                    // The collection we read was dropped, or existed globally
                    // but not in our snapshot (created concurrently).
                    (Some(_), None) | (None, Some(_)) => {
                        drop(guards);
                        rollback_created(&mut global, &created);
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
                    rollback_created(&mut global, &created);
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
                    before += base.estimated_bytes();
                }
                if let Some(arc) = private {
                    after += arc.estimated_bytes();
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
                    .own_bytes_of_state(name, db)
                    .saturating_sub(before)
                    .saturating_add(after);
                if projected > db_limit {
                    drop(guards);
                    rollback_created(&mut global, &created);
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
            rollback_created(&mut global, &created);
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
                rollback_created(&mut global, &created);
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
                                    // The live collection carries the log handle,
                                    // so the writes that follow are recorded too.
                                    Arc::make_mut(&mut arc).log =
                                        self.log.as_ref().map(|log| log.collection(name, coll));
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
                            Arc::make_mut(&mut arc).log =
                                self.log.as_ref().map(|log| log.collection(name, coll));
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
                        for (dk, change) in docs {
                            match change {
                                Some(doc) => {
                                    // Replace at the live record's id when the
                                    // document is still there (mongod preserves
                                    // RecordId on update); a record removed
                                    // under us re-inserts at a fresh id.
                                    if let Some(&rid) = current.id_index.get(dk) {
                                        merged.replace_at_rid(rid, doc.clone());
                                    } else if let Some(id) = doc.get("_id").cloned() {
                                        merged.insert(id, doc.clone());
                                    }
                                }
                                None => {
                                    if let Some(existing) = current.get_by_dk(dk.as_bytes()) {
                                        if let Some(id) = existing.get("_id").cloned() {
                                            merged.remove(&id);
                                        }
                                    }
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
            // unauthenticated session (probed on 8.3.9).
            bytes: vec![
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
                0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
                0x78, 0x52, 0xb8, 0x55,
            ],
        }),
    })
}

/// Remove databases this commit created before it failed, so a rejected
/// transaction leaves no trace.
fn rollback_created(
    global: &mut ImHashMap<String, Arc<RwLock<DatabaseState>>>,
    created: &[String],
) {
    for name in created {
        global.remove(name);
    }
}

/// Classify one collection's changes against its starting snapshot. `None`
/// means only bookkeeping moved (counters, byte totals), nothing to check,
/// nothing to install.
///
/// The document delta is computed even when the collection's options or
/// indexes changed: the durable log needs it, because the commit installs
/// the whole collection in that case.
fn classify_collection_write(base: &CollectionState, new: &CollectionState) -> Option<CollWrite> {
    let docs = doc_delta(base, new);
    if base.index_specs != new.index_specs || base.options != new.options {
        return Some(CollWrite::Structural { docs });
    }
    if docs.is_empty() {
        None
    } else {
        Some(CollWrite::Documents(docs))
    }
}

/// The document-level difference between two collection states: the
/// documents that were added or changed, and the ones that went away.
///
/// Keyed by the encoded `_id`, the document's identity, not its record id.
fn doc_delta(base: &CollectionState, new: &CollectionState) -> DocDelta {
    let mut docs: DocDelta = StdHashMap::new();
    for (dk, rid) in new.id_index.iter() {
        let doc = &new.documents[rid];
        if base.get_by_dk(dk.as_bytes()) != Some(doc.parse()) {
            docs.insert(dk.clone(), Some(doc.parse().clone()));
        }
    }
    for dk in base.id_index.keys() {
        if !new.id_index.contains_key(dk) {
            docs.insert(dk.clone(), None);
        }
    }
    docs
}

impl Transaction {
    fn diff(&self) -> CollWrites {
        Engine::diff_transaction(self)
    }
}
