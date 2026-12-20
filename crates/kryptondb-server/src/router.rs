//! Command dispatcher.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bson::{doc, Bson, Document};

use kryptondb_core::{Engine, EngineError, Transaction};
use kryptondb_protocol::{handshake, op_msg::OpMsg};

use crate::commands::admin;
use crate::commands::auth;
use crate::commands::crud;
use crate::commands::meta;
use crate::commands::misc;
use crate::cursors::{CursorStore, DEFAULT_CURSOR_TTL_SECS, DEFAULT_MAX_CURSORS};
use crate::session::{new_session_id, session_id, session_id_from_value, wants_snapshot};

/// A minted branch lives this long after its last activity (2h default
/// branch lifetime); every command through the engine extends it.
const MINT_TTL: Duration = Duration::from_secs(2 * 60 * 60);

/// mongod's `logicalSessionTimeoutMinutes` (advertised in `hello`, probed
/// 9.0.9): a logical session idle this long is reaped, its pinned snapshot,
/// retryable-write cache entries and cursors (including `noCursorTimeout`
/// ones) all die with it.
pub const SESSION_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The grace a branch gets after the session that used it ends. A killed
/// agent's branch is discarded this long after its session dies, instead of
/// living out the branch's whole sliding TTL (2h).
pub const DEFAULT_SESSION_GRACE: Duration = Duration::from_secs(60);

/// How many logical sessions the router remembers at once.
///
/// A session is remembered only so the janitor can reap what it holds: its
/// pinned snapshot, retryable-write cache, cursors and branches. A client
/// that invents session ids (or a long-running fleet of short-lived ones)
/// would otherwise grow the table until the process runs out of memory. At
/// the cap the OLDEST idle session is reaped early: that is the janitor's own
/// work brought forward, so nothing leaks, and the session that is being
/// touched is never the one dropped.
pub const DEFAULT_MAX_SESSIONS: usize = 100_000;

pub struct Router {
    engine: Arc<Engine>,
    cursors: Arc<CursorStore>,
    retries: crate::session::RetryCache,
    /// Monotonic origin for per-session atomic activity timestamps.
    session_base: std::time::Instant,
    /// Last activity per logical session id (nanos since `session_base`), the
    /// reaping clock. Uses RwLock + per-session AtomicU64 so concurrent
    /// commands carrying `lsid` take only a shared read lock.
    session_activity: parking_lot::RwLock<HashMap<String, Arc<std::sync::atomic::AtomicU64>>>,
    /// Filters set through `planCacheSetFilter`, per `"<db>.<coll>"`.
    plan_cache: admin::PlanCacheFilters,
    /// The `fsync` write-lock count, published whenever `fsync`/
    /// `fsyncUnlock` runs so a waiting write can re-check without blocking a
    /// runtime worker.
    fsync_state: tokio::sync::watch::Sender<u64>,
    /// The grace a branch gets after the session that used it ends, before
    /// the janitor discards it.
    session_grace: Duration,
    /// How many session ids the activity table holds at once.
    session_cap: usize,
}

impl Router {
    pub fn new(engine: Arc<Engine>) -> Self {
        Self::with_limits(
            engine,
            Duration::from_secs(DEFAULT_CURSOR_TTL_SECS),
            DEFAULT_MAX_CURSORS,
        )
    }

    pub fn with_limits(engine: Arc<Engine>, cursor_ttl: Duration, max_cursors: usize) -> Self {
        Self {
            engine,
            cursors: Arc::new(CursorStore::with_limits(cursor_ttl, max_cursors)),
            retries: crate::session::RetryCache::new(),
            session_base: std::time::Instant::now(),
            session_activity: parking_lot::RwLock::new(HashMap::new()),
            plan_cache: admin::PlanCacheFilters::default(),
            fsync_state: tokio::sync::watch::channel(0).0,
            session_grace: DEFAULT_SESSION_GRACE,
            session_cap: DEFAULT_MAX_SESSIONS,
        }
    }

    /// Bound the session table (tests drive this down so the sweep is
    /// reachable without inventing a hundred thousand sessions).
    pub fn with_session_cap(mut self, cap: usize) -> Self {
        self.session_cap = cap.max(1);
        self
    }

    /// The session table's cap.
    pub fn session_activity_cap(&self) -> usize {
        self.session_cap
    }

    /// How many cursors are open right now.
    pub fn cursor_count(&self) -> usize {
        self.cursors.len()
    }

    /// The cap on open cursors (0 means unbounded).
    pub fn cursor_capacity(&self) -> usize {
        self.cursors.capacity()
    }

    /// How many sessions the router is tracking right now.
    pub fn session_count(&self) -> usize {
        self.session_activity.read().len()
    }

    /// Register a connection; the guard takes it out again when it drops.
    pub fn connect(
        &self,
        connection_id: u64,
        client: String,
    ) -> kryptondb_core::active_ops::ConnGuard {
        self.engine.connect(connection_id, client)
    }

    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    fn session_nanos_now(&self) -> u64 {
        self.session_base.elapsed().as_nanos().min(u64::MAX as u128) as u64
    }

    /// Note a logical session's activity; the janitor reaps sessions whose
    /// last touch is older than the timeout (mongod's
    /// `logicalSessionTimeoutMinutes` contract).
    fn touch_session(&self, sid: &str) {
        let now = self.session_nanos_now();
        // Fast path: existing session takes only a shared read lock and one
        // atomic store, with zero String allocation and zero cross-thread
        // contention.
        {
            let map = self.session_activity.read();
            if let Some(ts) = map.get(sid) {
                ts.store(now, std::sync::atomic::Ordering::Relaxed);
                return;
            }
        }
        let overflow: Vec<String> = {
            let mut map = self.session_activity.write();
            if let Some(ts) = map.get(sid) {
                ts.store(now, std::sync::atomic::Ordering::Relaxed);
                return;
            }
            map.insert(
                sid.to_string(),
                Arc::new(std::sync::atomic::AtomicU64::new(now)),
            );
            if map.len() <= self.session_cap {
                return;
            }
            // Oldest idle first, so the sweep touches the sessions the
            // janitor would have reaped next anyway.
            let mut by_age: Vec<(String, u64)> = map
                .iter()
                .map(|(k, v)| (k.clone(), v.load(std::sync::atomic::Ordering::Relaxed)))
                .collect();
            by_age.sort_by_key(|(_, at)| *at);
            let drop_count = map.len() - self.session_cap;
            let victims: Vec<String> = by_age
                .into_iter()
                .take(drop_count)
                .map(|(k, _)| k)
                .collect();
            for victim in &victims {
                map.remove(victim);
            }
            victims
        };
        // Reap OUTSIDE the activity lock: this is the janitor's work, and it
        // takes the engine's, the retry cache's and the cursor store's locks
        // in turn.
        for victim in &overflow {
            self.reap_session(victim);
        }
    }

    /// Drop one session's retryable-write cache entries (session expiry).
    pub fn drop_retry_session(&self, sid: &str) -> usize {
        self.retries.drop_session(sid)
    }

    /// A session's end releases the branches it used: each gets a GRACE
    /// deadline, after which the janitor discards it. Without the grace a
    /// branch would live out its whole sliding TTL (2h) after its agent
    /// was gone, and a killed agent's branch would linger just as long.
    ///
    /// The grace is not the TTL: it is a separate, shorter deadline, and
    /// any further activity on the branch cancels it.
    fn release_session_branches(&self, sid: &str) {
        for db in self.engine.take_session_dbs(sid) {
            // A grace that cannot be written down leaves the branch with its
            // full TTL instead: it lives LONGER than it was meant to, never
            // shorter, and the next write to it reports the disk's failure
            // through the log's own health check.
            if let Err(e) = self.engine.schedule_grace(&db, self.session_grace) {
                eprintln!("KryptonDB: a released branch's grace could not be recorded ({db}): {e}");
            }
        }
    }

    /// Reap one expired session's holdings: the engine's pinned snapshot
    /// (which also aborts its transaction), the retryable-write cache
    /// entries, and its cursors, including `noCursorTimeout` ones (mongod:
    /// a `noCursorTimeout` cursor still dies when its session expires).
    /// Returns how many cursors died.
    pub fn reap_session(&self, sid: &str) -> usize {
        self.engine.end_session(sid);
        self.retries.drop_session(sid);
        self.release_session_branches(sid);
        self.cursors.reap_sessions(&[sid])
    }

    /// Drop the sessions idle longer than `ttl`, returning their ids. The
    /// caller (janitor) then reaps the session's engine state, retry cache
    /// and cursors. Returns ids in a stable order for tests.
    pub fn reap_idle_sessions(&self, ttl: Duration) -> Vec<String> {
        let now = self.session_nanos_now();
        let ttl_ns = ttl.as_nanos().min(u64::MAX as u128) as u64;
        let mut map = self.session_activity.write();
        let expired: Vec<String> = map
            .iter()
            .filter(|(_, last)| {
                now.saturating_sub(last.load(std::sync::atomic::Ordering::Relaxed)) >= ttl_ns
            })
            .map(|(sid, _)| sid.clone())
            .collect();
        for sid in &expired {
            map.remove(sid);
        }
        expired
    }

    /// The cursor store, so the server janitor can reap idle cursors.
    pub fn cursors(&self) -> Arc<CursorStore> {
        self.cursors.clone()
    }

    pub fn memory_status(&self) -> Vec<(String, usize)> {
        self.engine.memory_status()
    }

    pub fn estimate_runtime_bytes(&self) -> usize {
        self.engine.estimate_runtime_bytes()
    }

    /// Synchronous dispatch, for direct callers (tests, embedded use). The
    /// network loop uses [`Router::handle_async`] so a write waiting on the
    /// `fsync` gate never parks a runtime worker.
    pub fn handle(&self, msg: OpMsg) -> OpMsg {
        // An `fsync` lock blocks writers until `fsyncUnlock`, like mongod
        // (probed: an insert waits, a read returns).
        if is_write_command(&extract_command_key(&msg.body), &msg.body) {
            self.engine.wait_for_fsync_unlock();
        }
        self.handle_inner(msg, false)
    }

    /// Dispatch without the blocking `fsync` gate; callers must have passed
    /// the gate already (sync `handle`, or `wait_for_fsync_async`).
    fn handle_inner(&self, msg: OpMsg, byte_lane: bool) -> OpMsg {
        // The message is consumed: its body and sequences MOVE through the
        // dispatcher. The earlier `msg.body.clone()` deep-copied every
        // document of every command before the handler even ran, measured
        // ~6.5µs per bulk-inserted document at 500k, half the router cost.
        let request_id = msg.request_id;
        let OpMsg {
            body, sequences, ..
        } = msg;
        let key = extract_command_key(&body);
        let seqs = sequences;
        // The wire's find byte lane hands its composed reply body out of
        // band: the batch rides the records' own bytes, so `dispatch` (whose
        // arms all answer with reply documents) reports it here and the
        // OP_MSG below is built with it instead of a re-encode. Direct
        // callers (`handle`, tests, embedded use) always get the parsed body.
        let mut raw_out: Option<Vec<u8>> = None;
        // Arm `maxTimeMS` as a running deadline for this command (mongod
        // aborts an operation that runs past it with code 50). 0 and absent
        // mean "no limit"; awaitData `getMore` treats maxTimeMS as its wait
        // window instead and re-dispatches through here per poll.
        // Int32, Int64 and integral doubles all arm the deadline (mongosh
        // and the drivers send Int32; the crate's `as_i64` only matches
        // Int64).
        // A fractional double is mongod's parse error (code 9), not a
        // deadline: mongod rejects it before the command runs, so its
        // answer must not depend on how loaded the box is.
        let max_ms = match body.get("maxTimeMS") {
            Some(Bson::Double(d)) if d.fract() != 0.0 => 0,
            Some(v) => crate::commands::common::as_i64(v).unwrap_or(0),
            None => 0,
        };
        kryptondb_core::deadline::set(
            (max_ms > 0).then(|| std::time::Instant::now() + Duration::from_millis(max_ms as u64)),
        );
        // A statement error inside a transaction aborts it (mongod's
        // contract), so remember which transaction this command belongs to
        // before the body moves into the dispatcher.
        let transaction_key = transaction_key(&body);
        // A panic inside a command is the connection's, not the process's:
        // the dispatch runs under a catch so an unexpected unwrap answers a
        // shaped internal error instead of unwinding the connection task
        // (mongod answers `InternalError` and keeps serving).
        let dispatched = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.dispatch(body, seqs, byte_lane, &mut raw_out)
        }));
        let response_body = match dispatched {
            Ok(Ok(doc)) => doc,
            Ok(Err(doc)) => doc,
            Err(panic) => {
                // The panic payload carries the message of a `panic!`/unwrap.
                let detail = panic
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic".to_string());
                eprintln!("KryptonDB: command '{}' panicked: {}", key, detail);
                raw_out = None;
                doc! {
                    "ok": 0.0,
                    "errmsg": format!("InternalError: the command failed unexpectedly: {detail}"),
                    "code": 1_i32,
                    "codeName": "InternalError",
                }
            }
        };
        let expired = kryptondb_core::deadline::exceeded();
        kryptondb_core::deadline::clear();
        // A checkpoint stopped the work and flagged the expiry: the whole
        // operation answers mongod's shape, whatever the partial result was.
        let response_body = if expired {
            // A byte-lane reply composed from a partial result is discarded
            // with the result it came from.
            raw_out = None;
            doc! {
                "ok": 0.0,
                "errmsg": "operation exceeded time limit",
                "code": 50_i32,
                "codeName": "MaxTimeMSExpired",
            }
        } else {
            response_body
        };
        // A failed statement poisons its transaction: later statements and
        // the commit answer NoSuchTransaction and nothing is applied. A
        // byte-lane reply keeps its body out of band (`raw_out`), so only a
        // parsed reply can be judged here.
        if raw_out.is_none() {
            if let Some((sid, number)) = transaction_key {
                if reply_failed(&response_body) {
                    self.engine.mark_transaction_aborted(&sid, number);
                }
            }
        }
        // Publish the new lock count after either half of the fsync protocol
        // so async waiters wake up (a watch keeps the value, so a waiter that
        // subscribes late still observes the drop to zero).
        if key == "fsync" || key == "fsyncUnlock" {
            self.fsync_state
                .send_replace(self.engine.fsync_lock_count() as u64);
        }
        match raw_out {
            Some(bytes) => OpMsg::with_raw_body(bytes, 0, request_id),
            None => OpMsg::with_body(response_body, 0, request_id),
        }
    }

    /// Await the `fsync` write gate. Yielding (rather than blocking the
    /// thread) matters beyond politeness: a worker parked inside a command
    /// also stops the I/O driver it owns, which made the listener stop
    /// accepting while one write waited (probed against the live server).
    async fn wait_for_fsync_async(&self) {
        if self.engine.fsync_lock_count() == 0 {
            return;
        }
        // Subscribe before re-checking so a release that lands between
        // the check and the await is never missed.
        let mut changed = self.fsync_state.subscribe();
        while self.engine.fsync_lock_count() > 0 {
            if changed.changed().await.is_err() {
                return;
            }
        }
    }

    /// Async wrapper used by the connection loop. AwaitData `getMore` calls
    /// (change streams and tailable+awaitData finds) wait up to `maxTimeMS`
    /// (mongod's default await block is 1s) for new data instead of spinning
    /// the driver; non-awaitData cursors return immediately.
    pub async fn handle_async(&self, msg: OpMsg) -> OpMsg {
        if is_write_command(&extract_command_key(&msg.body), &msg.body) {
            self.wait_for_fsync_async().await;
        }
        if !msg.body.contains_key("getMore") {
            return self.handle_inner(msg, true);
        }
        let id = msg
            .body
            .get("getMore")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let awaitable = self.cursors.is_await_data(id).unwrap_or(false);
        if !awaitable {
            return self.handle_inner(msg, true);
        }
        // A fractional double is mongod's parse error, not a wait window
        // (see the command path above).
        let max_ms = match msg.body.get("maxTimeMS") {
            Some(Bson::Double(d)) if d.fract() != 0.0 => 1_000,
            Some(v) => v.as_i64().unwrap_or(1_000),
            None => 1_000,
        }
        .clamp(0, 60_000) as u64;
        let deadline = std::time::Instant::now() + Duration::from_millis(max_ms);
        let mut resp = self.handle_inner(msg.clone(), true);
        while change_batch_is_empty(&resp.body) && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
            resp = self.handle_inner(msg.clone(), true);
        }
        resp
    }

    /// Retryable-write replay: a write command carrying `lsid` + `txnNumber` +
    /// `stmtId` (or batch `stmtIds`) whose (lsid, txn, stmt) already executed
    /// returns the stored reply, the write itself is never re-run.
    fn replay_retry(&self, body: &Document, command: &str) -> Option<Document> {
        let (lsid, txn) = (session_id(body)?, txn_number(body)?);
        let asked = stmt_ids(body, write_statement_count(body, &[]));
        let (mut reply, stored) = self.retries.get(&lsid, txn, *asked.first()?)?;
        // `retriedStmtIds` names the statements the stored reply covered: the
        // retry's own ids, clipped to what the original command executed. Only
        // a batch write command reports it, and only a reply that succeeded:
        // mongod re-runs a statement that failed and answers it bare (probed
        // 9.0.9 -- a replayed findAndModify and a replayed duplicate-key
        // insert carry no `retriedStmtIds`).
        if matches!(command, "insert" | "update" | "delete")
            && reply_succeeded(&reply)
            && reply.get("writeErrors").is_none()
        {
            let replayed: Vec<Bson> = asked
                .iter()
                .take(stored.max(0) as usize)
                .map(|id| Bson::Int32(*id as i32))
                .collect();
            reply.insert("retriedStmtIds", Bson::Array(replayed));
        }
        Some(reply)
    }

    fn record_retry(&self, body: &Document, response: Document) -> Document {
        let (Some(lsid), Some(txn)) = (session_id(body), txn_number(body)) else {
            return response;
        };
        let stmt_ids = stmt_ids(body, write_statement_count(body, &[]));
        if stmt_ids.is_empty() {
            return response;
        }
        self.retries.put(
            &lsid,
            txn,
            stmt_ids[0],
            stmt_ids.len() as i64,
            response.clone(),
        );
        response
    }

    /// The insert path consumes the command body (documents move to the
    /// engine, not clone off it), so the retry cache is keyed from the
    /// pre-extracted `(lsid, txn, stmtIds)`.
    fn record_retry_keys(
        &self,
        retry_keys: (Option<String>, Option<i64>, Vec<i64>),
        response: Document,
    ) -> Document {
        let (Some(lsid), Some(txn)) = (retry_keys.0, retry_keys.1) else {
            return response;
        };
        let stmt_ids = retry_keys.2;
        if stmt_ids.is_empty() {
            return response;
        }
        self.retries.put(
            &lsid,
            txn,
            stmt_ids[0],
            stmt_ids.len() as i64,
            response.clone(),
        );
        response
    }

    fn dispatch(
        &self,
        mut body: Document,
        seqs: Vec<(String, Vec<kryptondb_core::raw::StoredDoc>)>,
        byte_lane: bool,
        raw_out: &mut Option<Vec<u8>>,
    ) -> Result<Document, Document> {
        // mongod's command envelope REQUIRES `$db`: a command that omits it
        // is refused by the IDL parse, it never runs against an implied
        // database. Answering `ok:1` for a command aimed at no database
        // made a client's mistake look like a successful write somewhere
        // else.
        match body.get("$db") {
            Some(Bson::String(_)) => {}
            None => {
                return Ok(doc! {
                    "ok": 0.0,
                    "errmsg": "BSON field '$db' is missing but a required field",
                    "code": 40414_i32,
                    "codeName": "IDLFailedToParse",
                })
            }
            Some(other) => {
                return Ok(doc! {
                    "ok": 0.0,
                    "errmsg": format!(
                        "BSON field '$db' is the wrong type '{}', expected type 'string'",
                        crate::commands::admin::bson_type_label(other)
                    ),
                    "code": 14_i32,
                    "codeName": "TypeMismatch",
                })
            }
        }
        // Mint on connect: the first command aimed at
        // `<template>__<token>` forks that database from the existing
        // `<template>` at O(1) cost. Reconnecting is idempotent.
        if let Some(Bson::String(db)) = body.get("$db") {
            if let Err(e) =
                self.engine
                    .mint_from_template(db, MINT_TTL, self.engine.default_db_memory_limit())
            {
                return Ok(map_engine_error(e));
            }
        }
        let first_key = extract_command_key(&body);

        // mongod closes the field set of this command: a field its IDL
        // request type does not know is refused with 40415 before anything
        // else the command could complain about (probed on 9.0.9).
        if let Some(refusal) = crate::idl::refused_field(&first_key, &body) {
            return Ok(refusal);
        }

        // The session envelope: `autocommit`, `txnNumber`, `lsid` and
        // `startTransaction` have to agree before the command runs at all
        // (probed 9.0.9).
        if let Some(refusal) = session_envelope_error(&body, &first_key) {
            return Ok(refusal);
        }

        // Every command carrying an lsid refreshes its session's reaping
        // clock (the janitor reaps sessions idle past SESSION_TIMEOUT).
        if let Some(sid) = session_id(&body) {
            self.touch_session(&sid);
            // The session touched this database, so the session's end can
            // release the branch it used.
            if let Some(Bson::String(db)) = body.get("$db") {
                self.engine.note_session_db(&sid, db);
            }
        }

        // commitTransaction / abortTransaction are real commands and carry
        // `autocommit: false` too, so they are settled before transaction
        // routing (which would otherwise try to join a transaction).
        if first_key == "commitTransaction" || first_key == "abortTransaction" {
            // Without a number the command is not a transaction command at
            // all: 125, with no label (probed 9.0.9).
            let (Some(sid), Some(number)) = (session_id(&body), txn_number(&body)) else {
                return Ok(doc! {
                    "ok": 0.0,
                    "errmsg": format!("{first_key} needs a txnNumber"),
                    "code": 125_i32,
                    "codeName": "CommandFailed",
                });
            };
            let result = if first_key == "commitTransaction" {
                self.engine.commit_transaction(&sid, number)
            } else {
                self.engine.abort_transaction(&sid, number)
            };
            // A cursor opened inside the transaction is a view of a snapshot
            // that no longer exists; draining it would leak aborted writes.
            self.cursors.kill_owned_by(&sid, number);
            return Ok(match result {
                Ok(()) => doc! { "ok": 1.0 },
                Err(e) => map_engine_error(e),
            });
        }

        // A write command with a session and a number but no `autocommit` is a
        // retryable write. Its number advances the session's record before the
        // write runs, so a retry at that number replays from the cache, the
        // next transaction must start above it, and a number that was a
        // transaction is refused (probed 9.0.9).
        if is_retryable_write(&first_key)
            && body.contains_key("txnNumber")
            && !body.contains_key("autocommit")
        {
            if let (Some(sid), Some(number)) = (session_id(&body), txn_number(&body)) {
                if let Err(e) = self.engine.begin_retryable_write(&sid, number) {
                    return Ok(map_engine_error(e));
                }
            }
        }

        let starts_transaction = matches!(body.get("startTransaction"), Some(Bson::Boolean(true)));
        let transaction = match self.transaction_context(&mut body, &first_key) {
            Ok(transaction) => transaction,
            Err(error) => return Ok(error),
        };
        // A new transaction at a higher number took the session from the one
        // still open there: that transaction is gone with its writes, so the
        // cursors it opened must not keep serving its snapshot.
        if starts_transaction {
            if let Some(sid) = session_id(&body) {
                self.cursors.kill_owned_by_session(&sid);
            }
        }

        // Snapshot reads pin every existing DB for the session on first use.
        // Inside a transaction the private snapshot already provides isolation.
        if transaction.is_none() && wants_snapshot(&body) {
            if let Some(sid) = session_id(&body) {
                if let Err(e) = self.engine.ensure_session(&sid) {
                    return Ok(map_engine_error(e));
                }
            }
        }

        // Every handler runs against the transaction's private engine when the
        // command belongs to one, and against shared state otherwise.
        let engine: &Engine = transaction
            .as_ref()
            .map(|txn| txn.engine())
            .unwrap_or(&self.engine);

        // Metadata validation: concerns must be shape-correct, apiStrict
        // enforces the API V1 command whitelist, maxTimeMS must be a valid
        // non-negative integer (and is then armed as a running deadline in
        // `handle_inner`, mongod's code-50 contract).
        if let Err(e) = validate_metadata(&body, &first_key) {
            return Ok(e);
        }

        match first_key.as_str() {
            "hello" => {
                // mongod echoes helloOk only when the request carried it.
                return Ok(handshake::hello_response(
                    body.contains_key("helloOk"),
                    false,
                ));
            }
            "isMaster" | "ismaster" | "isMasterShell" => {
                // The legacy spellings answer `ismaster`, never
                // `isWritablePrimary`: mongod's two fields are mutually
                // exclusive (probed 9.0.9).
                return Ok(handshake::hello_response(
                    body.contains_key("helloOk"),
                    true,
                ));
            }
            "buildInfo" | "buildinfo" => return Ok(handshake::buildinfo_response()),
            "ping" => return Ok(handshake::ping_response()),
            // `pingDatabase` is mongod's `ping` scoped to one database. It is
            // a KryptonDB extension (mongod does not have the command), but it
            // is advertised, so it must be dispatched.
            "pingDatabase" => return Ok(handshake::ping_response()),
            "saslStart" | "saslContinue" | "configureLogging" | "clientMetadata" | "whatsmyuri"
            | "driver" => {
                return Ok(handshake::generic_ok());
            }
            "connectionStatus" => return Ok(meta::handle_connection_status(&body)),
            "usersInfo" => return Ok(auth::handle_users_info(&body)),
            "rolesInfo" => return Ok(auth::handle_roles_info(&body)),
            "getParameter" => return Ok(meta::handle_get_parameter(&body, engine)),
            "setParameter" => return Ok(meta::handle_set_parameter(engine, &body)),
            "insert" => {
                if let Some(cached) = self.replay_retry(&body, "insert") {
                    return Ok(cached);
                }
                // The body moves into the handler (documents are not cloned
                // off it); the retry-cache keys are pulled out first.
                let statements = write_statement_count(&body, &seqs);
                let retry_keys = (
                    session_id(&body),
                    txn_number(&body),
                    stmt_ids(&body, statements),
                );
                let response = crud::handle_insert(engine, body, seqs);
                return Ok(self.record_retry_keys(retry_keys, response));
            }
            "find" => {
                // mongod 9.0's `querySettings` field, validated before the
                // byte lane: the field's own rules, mongod's messages.
                if let Err(reply) = crate::commands::common::validate_query_settings("find", &body)
                {
                    return Ok(reply);
                }
                // The byte lane first (wire only): a one-batch find answers
                // with the records' own bytes; direct callers get the same
                // find as a parsed reply.
                if let Some(batch) = crud::find_batch(engine, &body, &self.cursors, byte_lane) {
                    match batch {
                        crud::RawFind::Bytes(bytes) => {
                            // A paged find mints a cursor: it belongs to the
                            // transaction that opened it.
                            tag_transaction_cursor_bytes(
                                &bytes,
                                transaction.as_ref(),
                                &self.cursors,
                            );
                            *raw_out = Some(bytes);
                            return Ok(Document::new());
                        }
                        crud::RawFind::Doc(response) => {
                            tag_transaction_cursor(&response, transaction.as_ref(), &self.cursors);
                            return Ok(response);
                        }
                    }
                }
                let response = crud::handle_find(engine, &body, &self.cursors);
                tag_transaction_cursor(&response, transaction.as_ref(), &self.cursors);
                return Ok(response);
            }
            "aggregate" => {
                // $out/$merge write outside the transaction's private
                // snapshot, so mongod refuses them inside one (263).
                if transaction.is_some() {
                    if let Some(Bson::Array(pipeline)) = body.get("pipeline") {
                        for stage in pipeline {
                            if let Some((name, _)) =
                                stage.as_document().and_then(|d| d.iter().next())
                            {
                                if name == "$out" || name == "$merge" {
                                    return Ok(map_engine_error(
                                        EngineError::UnsupportedInTransaction(name.clone()),
                                    ));
                                }
                            }
                        }
                    }
                }
                if let Err(reply) =
                    crate::commands::common::validate_query_settings("aggregate", &body)
                {
                    return Ok(reply);
                }
                let response = crud::handle_aggregate(engine, &self.cursors, &body);
                tag_transaction_cursor(&response, transaction.as_ref(), &self.cursors);
                return Ok(response);
            }
            "count" => return Ok(crud::handle_count(engine, &body)),
            "distinct" => {
                if let Err(reply) =
                    crate::commands::common::validate_query_settings("distinct", &body)
                {
                    return Ok(reply);
                }
                return Ok(crud::handle_distinct(engine, &body));
            }
            "update" => {
                if let Some(cached) = self.replay_retry(&body, "update") {
                    return Ok(cached);
                }
                let response = crud::handle_update(engine, &body, seqs);
                return Ok(self.record_retry(&body, response));
            }
            "delete" => {
                if let Some(cached) = self.replay_retry(&body, "delete") {
                    return Ok(cached);
                }
                let response = crud::handle_delete(engine, &body, seqs);
                return Ok(self.record_retry(&body, response));
            }
            "findAndModify" | "findandmodify" => {
                if let Some(cached) = self.replay_retry(&body, "findAndModify") {
                    return Ok(cached);
                }
                let response = crud::handle_find_and_modify(engine, &body);
                return Ok(self.record_retry(&body, response));
            }
            "startSession" => {
                let id = new_session_id();
                // Register so the session exists before its first command:
                // killAllSessions and session accounting can see it.
                match session_id_from_value(&Bson::Document(id.clone())) {
                    Some(sid) => {
                        if let Err(e) = self.engine.register_session(&sid) {
                            return Ok(map_engine_error(e));
                        }
                    }
                    None => {
                        return Ok(
                            doc! { "ok": 0.0, "errmsg": "cannot mint session id", "code": 2_i32 },
                        )
                    }
                }
                return Ok(doc! { "id": id, "timeoutMinutes": 30_i32, "ok": 1.0 });
            }
            "endSessions" => {
                if let Some(Bson::Array(arr)) = body.get("endSessions") {
                    for item in arr {
                        if let Some(sid) = session_id_from_value(item) {
                            self.engine.end_session(&sid);
                            self.cursors.kill_owned_by_session(&sid);
                            self.release_session_branches(&sid);
                        }
                    }
                }
                return Ok(doc! { "ok": 1.0 });
            }
            "refreshSessions" => {
                if let Some(Bson::Array(arr)) = body.get("refreshSessions") {
                    for item in arr {
                        if let Some(sid) = session_id_from_value(item) {
                            self.engine.refresh_session(&sid);
                        }
                    }
                }
                return Ok(doc! { "ok": 1.0 });
            }
            "killSessions" => {
                if let Some(Bson::Array(arr)) = body.get("killSessions") {
                    for item in arr {
                        if let Some(sid) = session_id_from_value(item) {
                            self.engine.end_session(&sid);
                            self.cursors.kill_owned_by_session(&sid);
                            self.release_session_branches(&sid);
                        }
                    }
                }
                return Ok(doc! { "ok": 1.0 });
            }
            "killAllSessions" => {
                for sid in self.engine.kill_all_sessions() {
                    self.cursors.kill_owned_by_session(&sid);
                    self.release_session_branches(&sid);
                }
                return Ok(doc! { "ok": 1.0 });
            }
            "killAllSessionsByPattern" => {
                // Patterns are {lsid: ...} filters; an empty or absent pattern
                // list means "all sessions", like mongod.
                let patterns = body.get("killAllSessionsByPattern");
                match patterns {
                    Some(Bson::Array(arr)) if !arr.is_empty() => {
                        for item in arr {
                            if let Bson::Document(pattern) = item {
                                if let Some(lsid) = pattern.get("lsid") {
                                    if let Some(sid) = session_id_from_value(lsid) {
                                        self.engine.end_session(&sid);
                                        self.cursors.kill_owned_by_session(&sid);
                                        self.release_session_branches(&sid);
                                    }
                                }
                            }
                        }
                    }
                    _ => {
                        for sid in self.engine.kill_all_sessions() {
                            self.cursors.kill_owned_by_session(&sid);
                        }
                    }
                }
                return Ok(doc! { "ok": 1.0 });
            }
            "endSessionsForDatabase" => {
                // A KRYPTONDB extension, not MongoDB parity: end ONLY the
                // sessions that hold a given database. `killAllSessions`
                // reaches every agent's work on the server; a caller that
                // is cleaning up one branch asks for that branch's
                // sessions and nothing else.
                let db = body
                    .get("endSessionsForDatabase")
                    .and_then(|value| value.as_str())
                    .unwrap_or_default()
                    .to_string();
                if db.is_empty() {
                    return Ok(
                        doc! { "ok": 0.0, "errmsg": "endSessionsForDatabase requires a database name", "code": 2_i32, "codeName": "BadValue" },
                    );
                }
                let mut ended = 0_i32;
                for sid in self.engine.sessions_for_database(&db) {
                    self.engine.end_session(&sid);
                    self.cursors.kill_owned_by_session(&sid);
                    self.release_session_branches(&sid);
                    ended += 1;
                }
                return Ok(doc! { "ok": 1.0, "endedSessions": ended });
            }
            "startTransaction" => {
                // Drivers start transactions with the `startTransaction` field
                // on their first command; a bare command is not standard.
                return Ok(
                    doc! { "ok": 0.0, "errmsg": "startTransaction is a session field, not a command; start a transaction through your driver's session API", "code": 20_i32, "codeName": "IllegalOperation" },
                );
            }
            "getMore" => {
                let id = body.get("getMore").and_then(crud::as_i64).unwrap_or(0);
                if let Some((owner_sid, owner_number)) = self.cursors.owner(id) {
                    let same_session = session_id(&body).as_deref() == Some(owner_sid.as_str());
                    let active = self
                        .engine
                        .transaction_for(&owner_sid, owner_number)
                        .is_ok();
                    if !same_session || !active {
                        return Ok(cursor_not_found());
                    }
                }
                // The wire's byte lane: a cursor that holds the records
                // answers with their bytes.
                if byte_lane {
                    if let Some(crud::RawFind::Bytes(bytes)) =
                        crud::get_more_batch(&self.cursors, &body)
                    {
                        *raw_out = Some(bytes);
                        return Ok(Document::new());
                    }
                }
                return Ok(crud::handle_get_more(engine, &self.cursors, &body));
            }
            "killCursors" => return Ok(crud::handle_kill_cursors(&self.cursors, &body)),
            "explain" => return Ok(crud::handle_explain(engine, &body)),
            "dbStats" | "dbstats" => return Ok(crud::handle_db_stats(engine, &body)),
            "collStats" | "collstats" => return Ok(crud::handle_coll_stats(engine, &body)),
            "serverStatus" => {
                return Ok(meta::handle_server_status(
                    engine,
                    self.estimate_runtime_bytes(),
                ))
            }
            "bulkWrite" => return Ok(meta::handle_bulk_write(engine, &body, seqs)),
            "mapReduce" | "mapreduce" => return Ok(meta::handle_map_reduce(engine, &body)),
            "listCommands" => return Ok(meta::handle_list_commands()),
            "hostInfo" => return Ok(meta::handle_host_info()),
            "getLog" => return Ok(meta::handle_get_log(&body)),
            "getCmdLineOpts" => return Ok(meta::handle_get_cmd_line_opts()),
            "dataSize" | "datasize" => return Ok(meta::handle_data_size(engine, &body)),
            "dbHash" | "dbhash" => return Ok(meta::handle_db_hash(engine, &body)),
            // mongod answers the connection-pool sync with a plain ok and
            // the router-config flush with code 203 on a standalone.
            "connPoolSync" | "connpoolsync" => return Ok(handshake::generic_ok()),
            "flushRouterConfig" | "flushrouterconfig" => {
                return Ok(doc! {
                    "ok": 0.0,
                    "errmsg": "Sharding is not enabled",
                    "code": 203_i32,
                    "codeName": "ShardingNotEnabled",
                })
            }
            "filemd5" => return Ok(meta::handle_file_md5(engine, &body)),
            "validateDBMetadata" => return Ok(meta::handle_validate_db_metadata(&body)),
            "top" => return Ok(meta::handle_top()),
            "profile" => return Ok(meta::handle_profile(&body)),
            "lockInfo" => return Ok(meta::handle_lock_info()),
            "connPoolStats" => return Ok(meta::handle_conn_pool_stats()),
            "currentOp" => return Ok(meta::handle_current_op(&body)),
            "killOp" => return Ok(meta::handle_kill_op(&body)),
            "getDefaultRWConcern" => return Ok(meta::handle_get_default_rw_concern()),
            "setDefaultRWConcern" => return Ok(meta::handle_set_default_rw_concern()),
            "setFeatureCompatibilityVersion" => return Ok(meta::handle_set_fcv(&body)),
            "setIndexCommitQuorum" => return Ok(meta::handle_set_index_commit_quorum(&body)),
            "fsync" => return Ok(admin::handle_fsync(&self.engine, &body)),
            "fsyncUnlock" => return Ok(admin::handle_fsync_unlock(&self.engine, &body)),
            "dropConnections" => return Ok(admin::handle_drop_connections(&body)),
            "logRotate" => return Ok(admin::handle_log_rotate(&body)),
            "rotateCertificates" => return Ok(admin::handle_rotate_certificates()),
            "rotateFTDC" => return Ok(admin::handle_rotate_ftdc()),
            "getDiagnosticData" => {
                return Ok(admin::handle_get_diagnostic_data(
                    engine,
                    &body,
                    self.estimate_runtime_bytes(),
                ))
            }
            "releaseMemory" => return Ok(admin::handle_release_memory(&self.cursors, &body)),
            "setProfilingFilterGlobally" => {
                return Ok(admin::handle_set_profiling_filter_globally())
            }
            "startTrafficRecording" => {
                return Ok(admin::handle_start_traffic_recording(engine, &body))
            }
            "stopTrafficRecording" => return Ok(admin::handle_stop_traffic_recording(engine)),
            "getTrafficRecordingStatus" => {
                return Ok(admin::handle_get_traffic_recording_status(engine))
            }
            "autoCompact" => return Ok(admin::handle_auto_compact(&body)),
            "setUserWriteBlockMode" => return Ok(admin::handle_set_user_write_block_mode(&body)),
            "getClusterParameter" => return Ok(admin::handle_get_cluster_parameter(&body)),
            "setClusterParameter" => return Ok(admin::handle_set_cluster_parameter(&body)),
            "planCacheSetFilter" => {
                return Ok(admin::handle_plan_cache_set_filter(
                    &self.plan_cache,
                    engine,
                    &body,
                ))
            }
            "planCacheListFilters" => {
                return Ok(admin::handle_plan_cache_list_filters(
                    &self.plan_cache,
                    &body,
                ))
            }
            "planCacheClearFilters" => {
                return Ok(admin::handle_plan_cache_clear_filters(
                    &self.plan_cache,
                    &body,
                ))
            }
            // Clearing cached plans is honest: kryptondb has no plan cache, and
            // mongod replies the same way for any namespace.
            "planCacheClear" => return Ok(doc! { "ok": 1.0 }),
            "setQuerySettings" => return Ok(admin::handle_set_query_settings(&body)),
            "removeQuerySettings" => return Ok(admin::handle_remove_query_settings(&body)),
            "convertToCapped" => return Ok(meta::handle_convert_to_capped(engine, &body)),
            "cloneCollectionAsCapped" => {
                return Ok(meta::handle_clone_collection_as_capped(engine, &body))
            }
            "shutdown" => return Ok(meta::handle_shutdown(&body)),
            "runtimeStatus" => return Ok(admin::handle_runtime_status(self)),
            "dropDatabase" => return Ok(admin::handle_drop_database(engine, &body)),
            "forkDatabase" => return Ok(admin::handle_fork_database(engine, &body)),
            "pinDatabase" | "unpinDatabase" => {
                return Ok(admin::handle_pin_database(
                    engine,
                    &body,
                    first_key == "pinDatabase",
                ))
            }
            "sealDatabase" | "unsealDatabase" => {
                return Ok(admin::handle_seal_database(
                    engine,
                    &body,
                    first_key == "sealDatabase",
                ))
            }
            "listDatabases" => return Ok(admin::handle_list_databases(engine, &body)),
            "listForks" => return Ok(admin::handle_list_forks(engine)),
            "listCollections" => return Ok(admin::handle_list_collections(engine, &body)),
            "listIndexes" => return Ok(admin::handle_list_indexes(engine, &body)),
            // Only the plural: `createIndex` is not a command at all, so it
            // falls through to the CommandNotFound arm the way mongod's
            // dispatcher does (probed 9.0.9, outside and inside a
            // transaction).
            "createIndexes" => return Ok(admin::handle_create_indexes(engine, &body)),
            "dropIndexes" => return Ok(admin::handle_drop_indexes(engine, &body)),
            "create" => return Ok(admin::handle_create_collection(engine, &body)),
            "collMod" => return Ok(admin::handle_coll_mod(engine, &body)),
            "renameCollection" => return Ok(admin::handle_rename_collection(engine, &body)),
            "features" => return Ok(misc::handle_features()),
            "dbCheck" => return Ok(misc::handle_db_check(engine, &body)),
            "getDatabaseVersion" => return Ok(misc::handle_get_database_version(&body)),
            "configureQueryAnalyzer" => {
                return Ok(misc::handle_configure_query_analyzer(engine, &body))
            }
            "compact" => return Ok(admin::handle_compact(engine, &body)),
            "validate" => return Ok(admin::handle_validate(engine, &body)),
            "reIndex" => return Ok(admin::handle_re_index(engine, &body)),
            "drop" => return Ok(admin::handle_drop_collection(engine, &body)),
            _ => {
                return Ok(doc! {
                    "ok": 0.0,
                    "errmsg": format!("no such command: '{}'", first_key),
                    "code": 59_i32,
                    "codeName": "CommandNotFound"
                })
            }
        }
    }

    /// Resolve the transaction a command belongs to, starting one when the
    /// command carries `startTransaction: true`.
    fn transaction_context(
        &self,
        body: &mut Document,
        command: &str,
    ) -> Result<Option<Arc<Transaction>>, Document> {
        let starts = matches!(body.get("startTransaction"), Some(Bson::Boolean(true)));
        let in_transaction = matches!(body.get("autocommit"), Some(Bson::Boolean(false)));
        if !starts && !in_transaction {
            return Ok(None);
        }
        // Cursor continuation is materialized server-side and performs no
        // reads or writes of its own.
        if matches!(command, "getMore" | "killCursors") {
            return Ok(None);
        }
        // The session envelope already refused a transaction command without
        // these; the lookups stay as the type-level guarantee.
        let sid = session_id(body).ok_or_else(|| invalid_options("'txnNumber' needs an 'lsid'"))?;
        let number =
            txn_number(body).ok_or_else(|| invalid_options("'autocommit' needs a 'txnNumber'"))?;
        // DDL and administrative commands that cannot run inside a
        // transaction: mongod answers 263 (OperationNotSupportedInTransaction).
        // Creating a collection or an index IS allowed in a transaction, so
        // `create`/`createIndexes` are deliberately absent.
        if matches!(
            command,
            "drop"
                | "dropIndexes"
                | "collMod"
                | "renameCollection"
                | "convertToCapped"
                | "emptycapped"
                | "cloneCollectionAsCapped"
                | "reIndex"
                | "dropDatabase"
                | "forkDatabase"
                | "validate"
                | "compact"
                | "fsync"
                | "fsyncUnlock"
                | "setParameter"
                | "shutdown"
                | "createUser"
                | "dropUser"
                | "updateUser"
                | "createRole"
                | "dropRole"
        ) {
            // mongod aborts the transaction when this error fires.
            if !starts {
                if let (Some(sid), Some(number)) = (session_id(body), txn_number(body)) {
                    self.engine.mark_transaction_aborted(&sid, number);
                }
            }
            return Err(map_engine_error(EngineError::UnsupportedInTransaction(
                command.to_string(),
            )));
        }
        let transaction = if starts {
            self.engine.begin_transaction(&sid, number)
        } else {
            self.engine.transaction_for(&sid, number)
        }
        .map_err(map_engine_error)?;
        // Reads inside a transaction see the transaction snapshot, never a
        // session-level pinned one.
        body.remove("readConcern");
        Ok(Some(transaction))
    }
}

/// `txnNumber` is an int64 on the wire; accept int32 from hand-rolled clients.
fn txn_number(body: &Document) -> Option<i64> {
    match body.get("txnNumber") {
        Some(Bson::Int64(n)) => Some(*n),
        Some(Bson::Int32(n)) => Some(*n as i64),
        _ => None,
    }
}

/// The transaction a command belongs to, when a failed reply must poison it:
/// an ordinary statement carrying `autocommit: false`, or one opening the
/// transaction with `startTransaction: true`. Commit/abort and cursor
/// continuation are settled outside the transaction body and never poison it.
fn transaction_key(body: &Document) -> Option<(String, i64)> {
    let starts = matches!(body.get("startTransaction"), Some(Bson::Boolean(true)));
    let in_transaction = matches!(body.get("autocommit"), Some(Bson::Boolean(false)));
    if !starts && !in_transaction {
        return None;
    }
    if matches!(
        extract_command_key(body).as_str(),
        "commitTransaction" | "abortTransaction" | "getMore" | "killCursors"
    ) {
        return None;
    }
    Some((session_id(body)?, txn_number(body)?))
}

/// Does a reply report success (`ok: 1`, as a double or an integer)?
fn reply_succeeded(reply: &Document) -> bool {
    match reply.get("ok") {
        Some(Bson::Double(v)) => *v == 1.0,
        Some(Bson::Int32(v)) => *v == 1,
        Some(Bson::Int64(v)) => *v == 1,
        _ => false,
    }
}

/// Whether a command reply reports a failure that aborts a transaction: a
/// command error (`ok` other than 1) or any per-document write error.
fn reply_failed(reply: &Document) -> bool {
    // A reply that refused the command's NUMBER (a transaction already open
    // there, one below the session's record, an unknown one, one that already
    // committed, a retryable write at a transaction's number, or an envelope
    // check) is not a failure inside the transaction: mongod leaves the open
    // transaction alone, so a second `startTransaction` at the active number
    // answers 117 and the transaction still commits (probed 9.0.9).
    let code = match reply.get("code") {
        Some(Bson::Int32(c)) => *c,
        Some(Bson::Int64(c)) => *c as i32,
        Some(Bson::Double(c)) => *c as i32,
        _ => 0,
    };
    if matches!(code, 72 | 117 | 125 | 217 | 225 | 251 | 256 | 50768) {
        return false;
    }
    !reply_succeeded(reply)
        || reply
            .get_array("writeErrors")
            .map(|errors| !errors.is_empty())
            .unwrap_or(false)
}

fn invalid_options(message: &str) -> Document {
    doc! { "ok": 0.0, "errmsg": message, "code": 72_i32, "codeName": "InvalidOptions" }
}

/// The session envelope every command shares. `autocommit`, `txnNumber`,
/// `lsid` and `startTransaction` must agree, and mongod answers each mismatch
/// with its own code before the command runs (probed 9.0.9):
///
/// | shape | answer |
/// |---|---|
/// | `autocommit: true` | 72 |
/// | `autocommit` without `txnNumber` | 72 |
/// | `txnNumber` without `lsid` | 72 |
/// | `startTransaction` without `autocommit` | 72 |
/// | `txnNumber` with no `autocommit` on a command that is not a retryable write | 50768 |
fn session_envelope_error(body: &Document, command: &str) -> Option<Document> {
    if matches!(body.get("autocommit"), Some(Bson::Boolean(true))) {
        return Some(invalid_options("autocommit:true is not allowed"));
    }
    let number = txn_number(body);
    if body.contains_key("autocommit") && number.is_none() {
        return Some(invalid_options("'autocommit' needs a 'txnNumber'"));
    }
    if number.is_some() && session_id(body).is_none() {
        return Some(invalid_options("'txnNumber' needs an 'lsid'"));
    }
    if body.contains_key("startTransaction") && !body.contains_key("autocommit") {
        return Some(invalid_options("'startTransaction' needs an 'autocommit'"));
    }
    if number.is_some() && !body.contains_key("autocommit") && !is_retryable_write(command) {
        return Some(doc! {
            "ok": 0.0,
            "errmsg": format!(
                "'txnNumber' is only valid on a multi-document transaction or a retryable write, and {command} is neither"
            ),
            "code": 50768_i32,
            "codeName": "NotARetryableWriteCommand",
        });
    }
    None
}

/// The commands a retryable write may be: mongod treats a bare `txnNumber` as
/// a retryable write only on a write command (probed 9.0.9 -- `find` and
/// `count` are refused with 50768).
fn is_retryable_write(command: &str) -> bool {
    matches!(
        command,
        "insert" | "update" | "delete" | "findAndModify" | "findandmodify" | "bulkWrite"
    )
}

/// Bind a cursor created by `find`/`aggregate` to the transaction that opened it.
fn tag_transaction_cursor(
    response: &Document,
    transaction: Option<&Arc<Transaction>>,
    store: &CursorStore,
) {
    let Some(txn) = transaction else {
        return;
    };
    let Some(cursor) = response.get_document("cursor").ok() else {
        return;
    };
    let id = cursor.get("id").and_then(crud::as_i64).unwrap_or(0);
    if id != 0 {
        store.set_owner(id, txn.session_id(), txn.number());
    }
}

/// The same tagging for a byte-composed reply: its cursor id is read off
/// the composed bytes. A paged find mints a cursor, and a cursor opened
/// inside a transaction must never outlive it.
fn tag_transaction_cursor_bytes(
    bytes: &[u8],
    transaction: Option<&Arc<Transaction>>,
    store: &CursorStore,
) {
    let Some(txn) = transaction else {
        return;
    };
    let Some(id) = kryptondb_core::raw::raw_cursor_id(bytes) else {
        return;
    };
    if id != 0 {
        store.set_owner(id, txn.session_id(), txn.number());
    }
}

fn cursor_not_found() -> Document {
    doc! { "ok": 0.0, "errmsg": "cursor not found", "code": 43_i32, "codeName": "CursorNotFound" }
}

/// True when a live cursor returned no `nextBatch` docs (change-stream wait).
fn change_batch_is_empty(body: &Document) -> bool {
    let Some(Bson::Document(cursor)) = body.get("cursor") else {
        return false;
    };
    let id = cursor.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    if id == 0 {
        return false;
    }
    matches!(cursor.get("nextBatch"), Some(Bson::Array(a)) if a.is_empty())
}

/// Shape-validate the command metadata mongod itself validates: concerns,
/// apiStrict whitelisting, maxTimeMS positivity. On a single-node standalone
/// every read/write concern LEVEL is observably a no-op (mongod says the
/// same), so levels are accepted rather than rejected.
fn validate_metadata(body: &Document, command: &str) -> Result<(), Document> {
    use crate::commands::common::as_i64;
    if let Some(v) = body.get("maxTimeMS") {
        // mongod's shapes (probed 9.0.9): a wrong type is 14 with the IDL's
        // expected-type list, a fractional double is 9, a negative is 2 with
        // the actual value in the message.
        let Some(n) = as_i64(v) else {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "BSON field '{}.maxTimeMS' is the wrong type '{}', expected types '[decimal, long, int, double]'",
                    command,
                    crate::commands::aggregation::bson_type_name(v)
                ),
                "code": 14_i32,
                "codeName": "TypeMismatch",
            });
        };
        // Doubles reach here only if they carry no fractional part.
        if let Bson::Double(d) = v {
            if d.fract() != 0.0 {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": format!("Expected an integer: maxTimeMS: {d}"),
                    "code": 9_i32,
                    "codeName": "FailedToParse",
                });
            }
        }
        if n < 0 {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!("BSON field 'maxTimeMS' value must be >= 0, actual value '{n}'"),
                "code": 2_i32,
                "codeName": "BadValue",
            });
        }
    }
    if let Some(v) = body.get("readConcern") {
        match v {
            Bson::Document(d) => {
                if let Some(level) = d.get("level") {
                    let Bson::String(level) = level else {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": "readConcern.level must be a string",
                            "code": 2_i32,
                            "codeName": "BadValue",
                        });
                    };
                    if !matches!(
                        level.as_str(),
                        "local" | "majority" | "linearizable" | "snapshot" | "available"
                    ) {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": "readConcern level must be 'local', 'majority', 'linearizable', 'snapshot' or 'available'".to_string(),
                            "code": 2_i32,
                            "codeName": "BadValue",
                        });
                    }
                }
            }
            _ => {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": "readConcern must be a document",
                    "code": 2_i32,
                    "codeName": "BadValue",
                })
            }
        }
    }
    if let Some(v) = body.get("writeConcern") {
        match v {
            Bson::Document(d) => {
                if let Some(w) = d.get("w") {
                    // A double is a number the reference accepts (`w: 2.0`
                    // answers the same refusal as `w: 2`, probed 9.0.9).
                    let ok = matches!(
                        w,
                        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::String(_)
                    ) || matches!(w, Bson::Document(_));
                    if !ok {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": "writeConcern.w must be a number, string or document",
                            "code": 2_i32,
                            "codeName": "BadValue",
                        });
                    }
                    // A node that is not replicated cannot acknowledge a
                    // numeric cap above one: mongod refuses the WHOLE command
                    // before anything is written, with code 2 (probed 9.0.9:
                    // insert, update, delete, findAndModify and the DDL
                    // commands all answer `cannot use 'w' > 1 when a host is
                    // not replicated`), and a value outside 0..=50 is the
                    // parser's own refusal. Accepting `w: 2` quietly tells a
                    // caller a second copy of the write exists.
                    let numeric_w = match w {
                        Bson::Int32(n) => Some(*n as i64),
                        Bson::Int64(n) => Some(*n),
                        Bson::Double(n) => Some(*n as i64),
                        _ => None,
                    };
                    if let Some(n) = numeric_w {
                        if !(0..=50).contains(&n) {
                            return Err(doc! {
                                "ok": 0.0,
                                "errmsg": format!("w has to be a non-negative number and not greater than 50; found: {n}"),
                                "code": 9_i32,
                                "codeName": "FailedToParse",
                            });
                        }
                        if n > 1 {
                            return Err(doc! {
                                "ok": 0.0,
                                "errmsg": "cannot use 'w' > 1 when a host is not replicated",
                                "code": 2_i32,
                                "codeName": "BadValue",
                            });
                        }
                    }
                }
                for (k, val) in d {
                    if matches!(k.as_str(), "j" | "journal")
                        && !matches!(val, Bson::Boolean(_) | Bson::Null)
                    {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": "writeConcern.j must be a boolean",
                            "code": 2_i32,
                            "codeName": "BadValue",
                        });
                    }
                    if k == "wtimeout" && !matches!(val, Bson::Int32(_) | Bson::Int64(_)) {
                        return Err(doc! {
                            "ok": 0.0,
                            "errmsg": "writeConcern.wtimeout must be an integer",
                            "code": 2_i32,
                            "codeName": "BadValue",
                        });
                    }
                }
            }
            _ => {
                return Err(doc! {
                    "ok": 0.0,
                    "errmsg": "writeConcern must be a document",
                    "code": 2_i32,
                    "codeName": "BadValue",
                })
            }
        }
    }
    // API strictness: when the client declares apiVersion with
    // apiStrict: true, only API V1 commands are accepted (mongod rejects
    // everything else with APIStrictError).
    let api_strict = matches!(body.get("apiStrict"), Some(Bson::Boolean(true)));
    if api_strict {
        if !matches!(body.get("apiVersion"), Some(Bson::String(v)) if v == "1") {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": "apiVersion must be provided with apiStrict",
                "code": 46_i32,
                "codeName": "APIVersionError",
            });
        }
        let cmd = extract_command_key(body);
        const API_V1_COMMANDS: &[&str] = &[
            "abortTransaction",
            "aggregate",
            "authenticate",
            "collMod",
            "commitTransaction",
            "create",
            "createIndexes",
            "delete",
            "drop",
            "dropDatabase",
            "dropIndexes",
            "endSessions",
            "explain",
            "find",
            "findAndModify",
            "getMore",
            "hello",
            "insert",
            "killCursors",
            "listCollections",
            "listDatabases",
            "listIndexes",
            "ping",
            "renameCollection",
            "update",
        ];
        if !API_V1_COMMANDS.contains(&cmd.as_str()) {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!("Provided apiStrict:true, but the command {} is not in API Version 1", cmd),
                "code": 46_i32,
                "codeName": "APIVersionError",
            });
        }
    } else if let Some(Bson::String(v)) = body.get("apiVersion") {
        if v != "1" {
            return Err(doc! {
                "ok": 0.0,
                "errmsg": format!("Unrecognized API Version {}", v),
                "code": 46_i32,
                "codeName": "APIVersionError",
            });
        }
    }
    Ok(())
}

pub(crate) fn is_metadata_key(k: &str) -> bool {
    k.starts_with('$')
        || matches!(
            k,
            "lsid"
                | "txnNumber"
                | "autocommit"
                | "startTransaction"
                | "writeConcern"
                | "readConcern"
                | "maxTimeMS"
                | "comment"
                | "apiVersion"
                | "apiStrict"
                | "apiDeprecationErrors"
        )
}

/// Find the operational command name in `body`, skipping metadata keys
/// (`$db`, `lsid`, `$clusterTime`, …) wherever they appear. Falls back to the
/// first key for backwards compat.
/// How many statements the command carries: the length of its `updates`,
/// `deletes` or `documents` array (a document sequence adds the rest), and 1
/// for the single-statement commands (`findAndModify`).
fn write_statement_count(
    body: &Document,
    seqs: &[(String, Vec<kryptondb_core::raw::StoredDoc>)],
) -> i64 {
    let array_len = |field: &str| match body.get(field) {
        Some(Bson::Array(a)) => a.len() as i64,
        _ => 0,
    };
    let mut n = array_len("documents")
        .max(array_len("updates"))
        .max(array_len("deletes"));
    for (name, docs) in seqs {
        if matches!(name.as_str(), "documents" | "updates" | "deletes") {
            n += docs.len() as i64;
        }
    }
    n.max(1)
}

/// The statement ids of a retryable write: top-level `stmtId`, or a batch
/// `stmtIds` array when the client sends them.
///
/// A driver's retryable write normally carries ONLY `lsid` + `txnNumber`: the
/// statement index is then the statement's position in the batch (0..N), so
/// the cache still keys on (lsid, txnNumber, stmtIndex) and a retry of the
/// same command finds its reply. Without this the cache never matched a real
/// driver's request and a retried `$inc` applied twice.
///
/// INSIDE A TRANSACTION the default does not apply: every statement of one
/// transaction shares its `txnNumber`, so statement 0 of the second command
/// would key exactly like statement 0 of the first and REPLAY it -- a
/// transaction's `delete` followed by an `update` answered the delete's
/// `{n: 1}` to the update. A statement without an id of its own is not
/// deduped; the driver retries the transaction, not one statement of it.
fn stmt_ids(body: &Document, statements: i64) -> Vec<i64> {
    let explicit = explicit_stmt_ids(body);
    if !explicit.is_empty() {
        return explicit;
    }
    if in_transaction(body) {
        return Vec::new();
    }
    (0..statements).collect()
}

/// Is this command a statement of an open transaction (`startTransaction`
/// opens it, `autocommit: false` marks every later statement in it)?
fn in_transaction(body: &Document) -> bool {
    matches!(body.get("startTransaction"), Some(Bson::Boolean(true)))
        || matches!(body.get("autocommit"), Some(Bson::Boolean(false)))
}

fn explicit_stmt_ids(body: &Document) -> Vec<i64> {
    if let Some(v) = body.get("stmtId") {
        if let Some(n) = kryptondb_core::document::as_i64_exact(v) {
            return vec![n];
        }
    }
    if let Some(Bson::Array(arr)) = body.get("stmtIds") {
        return arr
            .iter()
            .filter_map(kryptondb_core::document::as_i64_exact)
            .collect();
    }
    Vec::new()
}

pub(crate) fn extract_command_key(body: &Document) -> String {
    body.keys()
        .find(|k| !is_metadata_key(k))
        .cloned()
        .unwrap_or_default()
}

/// Does this command mutate state, so an `fsync` lock must block it? Reads
/// (`find`, `count`, `distinct`, plain `aggregate`, `getMore`, explain) never
/// block; `aggregate` blocks only when it writes through `$out`/`$merge`, and
/// `mapReduce` only with a non-inline `out`.
fn is_write_command(command: &str, body: &Document) -> bool {
    match command {
        "insert"
        | "update"
        | "delete"
        | "findAndModify"
        | "findandmodify"
        | "bulkWrite"
        | "create"
        | "drop"
        | "dropDatabase"
        | "createIndexes"
        | "dropIndexes"
        | "collMod"
        | "renameCollection"
        | "convertToCapped"
        | "cloneCollectionAsCapped"
        | "commitTransaction"
        | "abortTransaction"
        | "reIndex" => true,
        "aggregate" => body
            .get_array("pipeline")
            .map(|stages| {
                stages.iter().any(|stage| {
                    stage
                        .as_document()
                        .map(|d| d.contains_key("$out") || d.contains_key("$merge"))
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false),
        "mapReduce" | "mapreduce" => body
            .get_document("out")
            .map(|out| !out.contains_key("inline"))
            .unwrap_or(false),
        _ => false,
    }
}

pub fn error_doc(msg: &str, code: i32) -> Document {
    doc! { "ok": 0.0, "errmsg": msg, "code": code }
}

/// The mongod name of an error code, for the replies that carry one.
fn code_name(code: i32) -> &'static str {
    match code {
        2 => "BadValue",
        4 => "NoSuchKey",
        9 => "FailedToParse",
        13 => "Unauthorized",
        14 => "TypeMismatch",
        26 => "NamespaceNotFound",
        27 => "IndexNotFound",
        28 => "PathNotViable",
        40 => "ConflictingUpdateOperators",
        48 => "NamespaceExists",
        53 => "InvalidIdField",
        66 => "ImmutableField",
        67 => "CannotCreateIndex",
        72 => "InvalidOptions",
        85 => "IndexOptionsConflict",
        359 => "CannotConvertIndexToUnique",
        86 => "IndexKeySpecsConflict",
        197 => "InvalidIndexSpecificationOption",
        241 => "ConversionFailure",
        291 => "NoQueryExecutionPlans",
        292 => "QueryExceededMemoryLimitNoDiskUseAllowed",
        139 => "JSInterpreterFailure",
        40218 => "Location40218",
        31303 | 16764 | 16766 | 40324 => "Location",
        5 => "GraphContainsCycle",
        73 => "InvalidNamespace",
        165 => "ViewDepthLimitExceeded",
        166 => "CommandNotSupportedOnView",
        491 => "CommandNotSupportedOnLegacyTimeseriesBucketsNamespace",
        12370902 => "Location12370902",
        167 => "OptionNotSupportedOnView",
        _ => "LocationError",
    }
}

pub fn map_engine_error(e: EngineError) -> Document {
    match e {
        EngineError::DatabaseNotFound(db) => {
            doc! { "ok": 0.0, "errmsg": format!("DatabaseNotFound: {}", db), "code": 26_i32, "codeName": "NamespaceNotFound" }
        }
        EngineError::CollectionNotFound(db, coll) => {
            doc! { "ok": 0.0, "errmsg": format!("CollectionNotFound: {}.{}", db, coll), "code": 26_i32, "codeName": "NamespaceNotFound" }
        }
        EngineError::DatabaseExists(db) => {
            doc! { "ok": 0.0, "errmsg": format!("DatabaseExists: {}", db), "code": 48_i32, "codeName": "NamespaceExists" }
        }
        EngineError::NamespaceExists(ns) => {
            doc! { "ok": 0.0, "errmsg": format!("Collection [{}] already exists.", ns), "code": 48_i32, "codeName": "NamespaceExists" }
        }
        EngineError::IndexNotFound(name) => {
            doc! { "ok": 0.0, "errmsg": format!("index not found with name [{}]", name), "code": 27_i32, "codeName": "IndexNotFound" }
        }
        EngineError::IndexNotDroppable(msg) => {
            doc! { "ok": 0.0, "errmsg": msg, "code": 72_i32, "codeName": "InvalidOptions" }
        }
        EngineError::DuplicateKeyIndex {
            collection,
            index,
            key,
            key_pattern,
            key_value,
        } => {
            // mongod's shape: "E11000 duplicate key error collection: <ns>
            // index: <name> dup key: { ... }", and the index's key pattern
            // and the offending key's values ride along (probed 9.0.9).
            // The codeName rides along on the COMMAND errors (the
            // findAndModify refusal, the index build failure); mongod's
            // writeErrors never carry one, and the write-error layer
            // drops it there.
            doc! { "ok": 0.0,
            "errmsg": format!("E11000 duplicate key error collection: {} index: {} dup key: {}", collection, index, key),
            "code": 11000_i32,
            "codeName": "DuplicateKey",
            "keyPattern": *key_pattern,
            "keyValue": *key_value }
        }
        EngineError::InvalidName(name) => {
            doc! { "ok": 0.0, "errmsg": format!("InvalidName: {}", name), "code": 73_i32, "codeName": "InvalidNamespace" }
        }
        EngineError::DocTooLargeInsert { size } => {
            // mongod's per-document size writeError: {index, code, errmsg},
            // no codeName (probed 9.0.9).
            doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "object to insert too large. size in bytes: {size}, max size: 16777216"
                ),
                "code": 10334_i32
            }
        }
        EngineError::DocTooLargeUpsert => {
            doc! { "ok": 0.0, "errmsg": "Plan executor error during update :: caused by :: Document to upsert is larger than 16777216", "code": 10334_i32 }
        }
        EngineError::DocTooLargeUpdate => {
            doc! { "ok": 0.0, "errmsg": "Plan executor error during update :: caused by :: Resulting document after update is larger than 16777216", "code": 10334_i32 }
        }
        EngineError::BatchTooLarge { got } => {
            doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "Write batch sizes must be between 1 and 100000. Got {got} operations."
                ),
                "code": 16_i32,
                "codeName": "InvalidLength"
            }
        }
        EngineError::BsonDepthUserStorage => {
            // mongod's storage-limit writeError: {index, code, errmsg}, no
            // codeName (probed 9.0.9).
            doc! { "ok": 0.0, "errmsg": "cannot insert document because it exceeds 180 levels of nesting", "code": 15_i32 }
        }
        EngineError::BsonDepth(_limit) => {
            // mongod's update-side depth failure rides in writeErrors as
            // {index, code, errmsg} with no codeName (probed 9.0.9).
            doc! { "ok": 0.0, "errmsg": "Plan executor error during update :: caused by :: Document exceeds maximum nesting depth of 180", "code": 15_i32 }
        }
        EngineError::BsonDepthInsert { index, path } => {
            doc! {
                "ok": 0.0,
                "errmsg": format!(
                    "BSONObj exceeds maximum nested object depth in element with field name 'documents.{}.{}' in object with unknown _id",
                    index, path
                ),
                "code": 15_i32,
                "codeName": "Overflow",
            }
        }
        EngineError::DocumentValidation {
            err_info,
            plan_executor,
        } => {
            // mongod's two shapes (probed 9.0.9): an insert's writeError
            // message is bare, while the paths that rewrite in place name
            // the plan executor that ran the write.
            let errmsg = match plan_executor {
                Some(who) => {
                    format!("Plan executor error during {who} :: caused by :: Document failed validation")
                }
                None => "Document failed validation".to_string(),
            };
            let mut reply = doc! {
                "ok": 0.0,
                "errmsg": errmsg,
                "code": 121_i32,
                "codeName": "DocumentValidationFailure",
            };
            if let Some(info) = err_info {
                reply.insert("errInfo", info);
            }
            reply
        }
        EngineError::GeoWrite {
            code,
            message,
            err_info,
        } => {
            // mongod's geo refusal (probed 9.0.9): the writeError carries
            // the code, mongod's message and — for the `2dsphere` codes —
            // the `errInfo` that names the failing path, the underlying
            // code and reason and the failing element.
            let mut reply = doc! { "ok": 0.0, "errmsg": message, "code": code };
            // mongod names the refusal: the geospatial codes carry their
            // own name, and the 2d codes are a location code (probed
            // 9.0.9: findAndModify answers 510 with
            // "GeoKeyExtractionFailed" and 13027 with "Location13027").
            let code_name = match code {
                510 => "GeoKeyExtractionFailed".to_string(),
                511 => "GeoKeyExtractionFailedTimeseries".to_string(),
                other => format!("Location{other}"),
            };
            reply.insert("codeName", code_name);
            if let Some(info) = err_info {
                reply.insert("errInfo", info);
            }
            reply
        }
        EngineError::IdRefused { code, message } => {
            // A write that touched the primary key: mongod's own code and
            // message, and the name of the code.
            doc! { "ok": 0.0, "errmsg": message, "code": code, "codeName": code_name(code) }
        }
        EngineError::OutOfMemory(msg) => {
            doc! { "ok": 0.0, "errmsg": format!("OutOfMemory: {}", msg), "code": 53200_i32, "codeName": "OutOfMemory" }
        }
        EngineError::LogIo(msg) | EngineError::LogRecordInvalid(msg) => {
            // The durable log could not record what the command did, so the
            // command did not happen durably: the client is told instead of
            // being told it succeeded. mongod's answer to a journal that
            // cannot be written is to die (probed: capping the journal's
            // file size killed mongod with SIGXFSZ and the client saw a
            // dropped connection); an error reply the client can retry is
            // the better answer for a disposable branch.
            doc! {
                "ok": 0.0,
                "errmsg": format!("KryptonDB: the durable log could not record the write: {msg}"),
                "code": 96_i32,
                "codeName": "OperationFailed",
            }
        }
        EngineError::UpdateRefused { code, message } => {
            // A write the update modifiers refused: mongod's own code
            // and its own text. The message is BARE here; the paths that
            // run a plan executor prefix it (see map_engine_error_executor).
            doc! { "ok": 0.0, "errmsg": message, "code": code, "codeName": code_name(code) }
        }
        EngineError::UpdateRejected { code, message } => {
            // A write the update's PARSER refused: mongod's own code
            // and its own text, with NO plan executor in front of it --
            // the parse happens before the executor runs (probed on
            // 9.0.9).
            doc! { "ok": 0.0, "errmsg": message, "code": code, "codeName": code_name(code) }
        }
        EngineError::ValidationOptions { code, message } => {
            // mongod's own words, with the code's own name (probed 9.0.9).
            doc! { "ok": 0.0, "errmsg": message, "code": code, "codeName": code_name(code) }
        }
        EngineError::GeoNearPlan(_) => {
            // A `$near` query no index serves. The paths that know the
            // command's namespace, sort and projection compose mongod's full
            // plan-enumerator sentence; this is the bare fallback.
            doc! {
                "ok": 0.0,
                "errmsg": "unable to find index for $geoNear query",
                "code": 291_i32,
                "codeName": "NoQueryExecutionPlans",
            }
        }
        EngineError::QueryPlan { code, message } => {
            // A query that cannot be served: mongod's own code and message
            // (a missing text index, a missing geospatial index, a malformed
            // $text/$near clause).
            doc! { "ok": 0.0, "errmsg": message, "code": code, "codeName": code_name(code) }
        }
        EngineError::InvalidQuery(msg) => {
            // mongod's matcher fails invalid query regexes with its 51091
            // assertion ("Regular expression is invalid: ..."), not BadValue.
            if msg.starts_with("SyntaxError") {
                doc! { "ok": 0.0, "errmsg": msg, "code": 139_i32, "codeName": "JSInterpreterFailure" }
            } else if msg.starts_with("Regular expression is invalid") {
                doc! { "ok": 0.0, "errmsg": msg, "code": 51091_i32, "codeName": "Location51091" }
            } else if msg.starts_with("Unrecognized pipeline stage name") {
                // An unknown stage in an update pipeline: mongod's
                // Location40324.
                doc! { "ok": 0.0, "errmsg": msg, "code": 40324_i32, "codeName": "Location40324" }
            } else if let Some((code, name)) =
                crate::commands::aggregation::expression_error_code(&msg)
            {
                doc! { "ok": 0.0, "errmsg": msg, "code": code, "codeName": name }
            } else {
                crate::commands::common::filter_error_reply(msg)
            }
        }
        EngineError::TransactionNotFound { number } => {
            // mongod's answer to a number the session never used, or one
            // above its record, with the label a driver retries the whole
            // transaction on (probed 9.0.9).
            doc! {
                "ok": 0.0,
                "errmsg": format!("txnNumber {number} names no open transaction on this session"),
                "code": 251_i32,
                "codeName": "NoSuchTransaction",
                "errorLabels": ["TransientTransactionError"],
            }
        }
        EngineError::TransactionTooOld { number } => {
            // A newer transaction or retryable write already took the session
            // past this number; 225 carries no label (probed 9.0.9).
            doc! {
                "ok": 0.0,
                "errmsg": format!("txnNumber {number} is older than this session's latest"),
                "code": 225_i32,
                "codeName": "TransactionTooOld",
            }
        }
        EngineError::TransactionCommitted { number } => {
            doc! {
                "ok": 0.0,
                "errmsg": format!("transaction {number} has already committed on this session"),
                "code": 256_i32,
                "codeName": "TransactionCommitted",
            }
        }
        EngineError::IncompleteTransactionHistory => {
            doc! {
                "ok": 0.0,
                "errmsg": "this txnNumber belongs to a transaction, not a retryable write",
                "code": 217_i32,
                "codeName": "IncompleteTransactionHistory",
            }
        }
        EngineError::TransactionAborted { number } => {
            // mongod's answer to every later command that names an aborted
            // transaction, with the label a driver retries the whole
            // transaction on (probed 9.0.9).
            doc! {
                "ok": 0.0,
                "errmsg": format!("Transaction with {{ txnNumber: {number} }} has been aborted."),
                "code": 251_i32,
                "codeName": "NoSuchTransaction",
                "errorLabels": ["TransientTransactionError"],
            }
        }
        EngineError::TransactionInProgress { number } => {
            doc! {
                "ok": 0.0,
                "errmsg": format!("a transaction is already active at txnNumber {number}"),
                "code": 117_i32,
                "codeName": "ConflictingOperationInProgress",
            }
        }
        EngineError::WriteConflict => {
            doc! {
                "ok": 0.0,
                "errmsg": "WriteConflict: a document written by this transaction was modified concurrently",
                "code": 112_i32,
                "codeName": "WriteConflict",
                "errorLabels": ["TransientTransactionError"]
            }
        }
        EngineError::UnsupportedInTransaction(command) => {
            doc! { "ok": 0.0, "errmsg": format!("OperationNotSupportedInTransaction: {}", command), "code": 263_i32, "codeName": "OperationNotSupportedInTransaction" }
        }
        EngineError::IndexBuildInTransaction(message) => {
            doc! { "ok": 0.0, "errmsg": message, "code": 263_i32, "codeName": "OperationNotSupportedInTransaction" }
        }
    }
}

/// mongod's duplicate-key error, in the shape of the path that raised it.
///
/// The insert path's error is bare: "E11000 duplicate key error
/// collection: `<ns>` index: `<name>` dup key: { ... }". The paths that run
/// a **plan executor** -- the update, its upsert and findAndModify --
/// name the executor in front of the message (probed on 9.0.9 and
/// 9.0.9): "Plan executor error during update :: caused by :: E11000 ...".
pub fn map_engine_error_executor(e: EngineError, executor: &str) -> Document {
    match e {
        EngineError::DuplicateKeyIndex {
            collection,
            index,
            key,
            key_pattern,
            key_value,
        } => doc! {
            "ok": 0.0,
            "errmsg": format!(
                "Plan executor error during {executor} :: caused by :: E11000 duplicate key error collection: {collection} index: {index} dup key: {key}"
            ),
            "code": 11000_i32,
            "codeName": "DuplicateKey",
            "keyPattern": *key_pattern,
            "keyValue": *key_value,
        },
        EngineError::UpdateRejected { code, message } => {
            // The refusal of the update's PARSER: mongod does not name
            // a plan executor in front of it, on any path (probed on
            // 9.0.9).
            doc! {
                "ok": 0.0,
                "errmsg": message,
                "code": code,
                "codeName": code_name(code),
            }
        }
        EngineError::UpdateRefused { code, message } => {
            // The paths that run a PLAN EXECUTOR -- the update, its
            // upsert, findAndModify and the bulkWrite's update op --
            // name the executor in front of the message (probed on
            // 9.0.9): "Plan executor error during update ::
            // caused by :: Cannot apply $pull to a non-array value", and
            // findAndModify names ITSELF: "... during findAndModify ::
            // caused by :: ...". The bulkWrite's update op names
            // "update", like the update command does.
            doc! {
                "ok": 0.0,
                "errmsg": format!("Plan executor error during {executor} :: caused by :: {message}"),
                "code": code,
                "codeName": code_name(code),
            }
        }
        EngineError::IdRefused { code, message } => {
            // The paths that run a PLAN EXECUTOR -- the update, its
            // upsert and findAndModify -- name the executor in front of
            // the message (probed on 9.0.9): "Plan executor
            // error during update :: caused by :: Performing an update
            // on the path '_id' would modify the immutable field
            // '_id'".
            doc! {
                "ok": 0.0,
                "errmsg": format!("Plan executor error during {executor} :: caused by :: {message}"),
                "code": code,
                "codeName": code_name(code),
            }
        }
        other => map_engine_error(other),
    }
}

pub fn get_str(body: &Document, key: &str) -> Option<String> {
    match body.get(key) {
        Some(Bson::String(s)) => Some(s.clone()),
        Some(Bson::Document(d)) => d.get(key).and_then(|v| {
            if let Bson::String(s) = v {
                Some(s.clone())
            } else {
                None
            }
        }),
        _ => None,
    }
}
