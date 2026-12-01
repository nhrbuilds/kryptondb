//! Snapshot sessions: pinning a consistent set of database states and looking
//! them up for `readConcern: {level: "snapshot"}` reads.

use std::sync::Arc;

use im::HashMap;

use crate::database::DatabaseState;
use crate::engine::{validate_db_name, Engine, EngineError};

impl Engine {
    /// Start a snapshot session: pins the current {db -> collections} snapshot.
    pub fn start_session(&self, session_id: String, db_names: &[&str]) -> Result<(), EngineError> {
        for n in db_names {
            if *n != "*" {
                validate_db_name(n)?;
            }
        }
        let mut pins = HashMap::new();
        let want_all = db_names.contains(&"*");
        // Cross-DB atomicity: take the global WRITE lock for the pin. Clone is
        // pointer work (O(1) per DB), so writers stall only for microseconds
        // while every requested DB is pinned at one instant, MongoDB
        // snapshot/readConcern semantics without an oplog.
        let g = self.databases.write();
        for (name, handle) in g.iter() {
            if want_all || db_names.contains(&name.as_str()) {
                pins.insert(name.clone(), Arc::new(handle.read().clone()));
            }
        }
        drop(g);
        for n in db_names {
            if *n != "*" && !pins.contains_key(*n) {
                return Err(EngineError::DatabaseNotFound(n.to_string()));
            }
        }
        let mut s = self.sessions.write();
        if s.len() >= 256 {
            return Err(EngineError::OutOfMemory(
                "too many sessions (max 256)".into(),
            ));
        }
        s.insert(session_id, pins);
        Ok(())
    }

    pub fn end_session(&self, session_id: &str) {
        self.sessions.write().remove(session_id);
        // Ending a session aborts its open transaction, matching mongod.
        self.txns.write().remove(session_id);
    }

    pub fn has_session(&self, session_id: &str) -> bool {
        self.sessions.read().contains_key(session_id)
    }

    /// Register a session without pinning anything. `startSession` calls this
    /// so the session is visible to `killAllSessions` and to session
    /// accounting before its first command.
    pub fn register_session(&self, session_id: &str) -> Result<(), EngineError> {
        let mut s = self.sessions.write();
        if s.contains_key(session_id) {
            return Ok(());
        }
        if s.len() >= 256 {
            return Err(EngineError::OutOfMemory(
                "too many sessions (max 256)".into(),
            ));
        }
        s.insert(session_id.to_string(), HashMap::new());
        Ok(())
    }

    /// `refreshSessions`: keep the session known. kryptondb sessions do not expire
    /// on a timer, so refreshing means "stay registered".
    pub fn refresh_session(&self, session_id: &str) {
        let _ = self.register_session(session_id);
    }

    /// `killAllSessions`: end every registered session (and with it every
    /// open transaction). Returns the killed session ids.
    pub fn kill_all_sessions(&self) -> Vec<String> {
        let ids: Vec<String> = self.sessions.read().keys().cloned().collect();
        for id in &ids {
            self.end_session(id);
        }
        ids
    }

    /// Pin every existing database for a session on first use. Called lazily by
    /// a snapshot read so ordinary sessions keep read-your-writes semantics.
    /// A session that was merely registered (no pins yet) still pins here.
    pub fn ensure_session(&self, session_id: &str) -> Result<(), EngineError> {
        let pinned = self
            .sessions
            .read()
            .get(session_id)
            .is_some_and(|pins| !pins.is_empty());
        if pinned {
            return Ok(());
        }
        self.start_session(session_id.to_string(), &["*"])
    }

    pub fn session_snapshot(&self, session_id: &str, db_name: &str) -> Option<Arc<DatabaseState>> {
        self.sessions
            .read()
            .get(session_id)
            .and_then(|m| m.get(db_name).cloned())
    }
}
