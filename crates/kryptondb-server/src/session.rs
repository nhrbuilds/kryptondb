//! Wire-level session helpers shared by routing and command handlers.
//!
//! Command bodies identify a logical session with `lsid.id`; snapshot reads add
//! `readConcern: {level: "snapshot"}`. Both the dispatcher and command handlers
//! need to interpret that shape, so it is parsed here exactly once. Session
//! pinning itself belongs to `kryptondb_core::Engine`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use bson::{doc, Bson, Document};

use kryptondb_core::{DatabaseState, Engine};

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Build a fresh logical session id: 12 ObjectId bytes + a process counter.
pub(crate) fn new_session_id() -> Document {
    let mut bytes = [0u8; 16];
    bytes[..12].copy_from_slice(&bson::oid::ObjectId::new().bytes());
    bytes[12..]
        .copy_from_slice(&(SESSION_COUNTER.fetch_add(1, Ordering::Relaxed) as u32).to_be_bytes());
    doc! {
        "id": Bson::Binary(bson::Binary {
            subtype: bson::spec::BinarySubtype::Uuid,
            bytes: bytes.to_vec(),
        })
    }
}

/// `lsid.id` as a stable string (binary UUID, string, or ObjectId).
pub fn session_id(body: &Document) -> Option<String> {
    let lsid = body.get("lsid")?.as_document()?;
    session_id_value(lsid.get("id")?)
}

/// A command opts into a snapshot read with `readConcern: {level: "snapshot"}`.
pub fn wants_snapshot(body: &Document) -> bool {
    body.get("readConcern")
        .and_then(|v| v.as_document())
        .and_then(|d| d.get_str("level").ok())
        == Some("snapshot")
}

/// Session ids inside `endSessions` / `killSessions` payloads can be either the
/// `{id: ...}` document or the id value itself.
pub(crate) fn session_id_from_value(v: &Bson) -> Option<String> {
    match v {
        Bson::Document(d) => d.get("id").and_then(session_id_value),
        other => session_id_value(other),
    }
}

fn session_id_value(v: &Bson) -> Option<String> {
    match v {
        Bson::Binary(b) => Some(hex(&b.bytes)),
        Bson::String(s) => Some(s.clone()),
        Bson::ObjectId(o) => Some(o.to_hex()),
        Bson::Document(d) => d.get("id").and_then(session_id_value),
        _ => None,
    }
}

/// Resolve the pinned snapshot for a snapshot read. A DB that did not exist at
/// pin time resolves to an empty snapshot (not the live one), so a session never
/// observes writes committed after its pin.
pub(crate) fn snapshot_for(
    engine: &Engine,
    body: &Document,
    db: &str,
) -> Option<Arc<DatabaseState>> {
    if !wants_snapshot(body) {
        return None;
    }
    let sid = session_id(body)?;
    Some(
        engine
            .session_snapshot(&sid, db)
            .unwrap_or_else(|| Arc::new(DatabaseState::new())),
    )
}

/// Retryable-write cache: `(lsid, txnNumber, stmtId) -> response body`.
/// mongod guarantees a write with a given statement id in a given
/// transaction executes at most once, a driver retry after a network
/// error replays the stored reply instead of re-executing the write.
pub(crate) struct RetryCache {
    entries: std::sync::Mutex<HashMap<(String, i64, i64), Document>>,
}

impl RetryCache {
    pub(crate) fn new() -> Self {
        RetryCache {
            entries: std::sync::Mutex::new(HashMap::new()),
        }
    }

    fn key(lsid: &str, txn: i64, stmt: i64) -> (String, i64, i64) {
        (lsid.to_string(), txn, stmt)
    }

    /// The cached reply for a retried statement, if any.
    pub(crate) fn get(&self, lsid: &str, txn: i64, stmt: i64) -> Option<Document> {
        let guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        guard.get(&Self::key(lsid, txn, stmt)).cloned()
    }

    /// Store a statement's reply. mongod retains only the most recent
    /// statement per (lsid, txnNumber); matching that bound keeps the cache
    /// O(1) per session, evict any other stmtId under the same txn.
    pub(crate) fn put(&self, lsid: &str, txn: i64, stmt: i64, reply: Document) {
        let mut guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        // Evict every other stmtId under the same (lsid, txn).
        guard.retain(|(l, t, s), _| !(*l == lsid && *t == txn && *s != stmt));
        guard.insert(Self::key(lsid, txn, stmt), reply);
    }

    /// Drop every cached reply of one session, session expiry reaps the
    /// cache with the session (mongod's RetryableWriteCache is per session
    /// and expires with `logicalSessionTimeoutMinutes`).
    pub(crate) fn drop_session(&self, lsid: &str) -> usize {
        let mut guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let before = guard.len();
        guard.retain(|k, _| k.0 != lsid);
        before - guard.len()
    }
}

use std::collections::HashMap;

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{:02x}", b);
    }
    s
}
