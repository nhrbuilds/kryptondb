//! Per-branch connection caps.
//!
//! The process-wide connection budget is a RUNAWAY guard: a burst of 500
//! branch creations is normal. But it is also a shared resource, and one
//! agent running a 50-connection migration mix can take all of it and
//! starve every other branch.
//!
//! A cap per BRANCH bounds that: no branch may hold more than the cap's
//! worth of connections, so the rest of the budget stays available to
//! everyone else.
//!
//! **This is a KryptonDB product choice, not MongoDB parity.** mongod has
//! no per-database connection cap: it has a process-wide
//! `maxIncomingConnections` and nothing else. mongod's own per-branch
//! behaviour could not be measured here, so nothing here is claimed to
//! match it.
//!
//! A connection is attributed to a branch by the `$db` of its commands. A
//! connection that changes its branch releases the old one and takes the
//! new one; a connection over the cap is refused with a MongoDB-shaped
//! error rather than a dropped socket, so the client can read the reason.

use std::collections::HashMap;
use std::sync::Mutex;

/// The system databases, which are never capped.
fn is_system_db(name: &str) -> bool {
    matches!(name, "admin" | "local" | "config")
}

/// The per-branch connection caps: a cap on how many connections one
/// branch may hold at once.
#[derive(Debug)]
pub struct BranchCaps {
    /// The cap per branch. 0 disables the caps entirely.
    cap: usize,
    /// The live connections per branch.
    counts: Mutex<HashMap<String, usize>>,
}

impl BranchCaps {
    /// The caps, with a per-branch cap. A cap of 0 disables them.
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            counts: Mutex::new(HashMap::new()),
        }
    }

    /// The per-branch cap. 0 means "no cap".
    pub fn cap(&self) -> usize {
        self.cap
    }

    /// Take a slot for `db`. `Err(())` means the branch is over its cap and
    /// the caller must refuse.
    ///
    /// The SYSTEM databases are not capped: every connection's first
    /// command is a handshake carrying `$db: "admin"`, and the fork path
    /// runs through `admin` too, so capping `admin` would refuse ordinary
    /// connections — and the 500-way branch burst, which forks every branch
    /// through `admin`, would fail again.
    #[allow(clippy::result_unit_err)]
    pub fn acquire(&self, db: &str) -> Result<(), ()> {
        if self.cap == 0 || is_system_db(db) {
            return Ok(());
        }
        let mut counts = self.counts.lock().unwrap_or_else(|p| p.into_inner());
        let entry = counts.entry(db.to_string()).or_insert(0);
        if *entry >= self.cap {
            return Err(());
        }
        *entry += 1;
        Ok(())
    }

    /// Give a slot back.
    pub fn release(&self, db: &str) {
        if self.cap == 0 || is_system_db(db) {
            return;
        }
        let mut counts = self.counts.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(count) = counts.get_mut(db) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(db);
            }
        }
    }

    /// The live connections per branch, for tests and diagnostics.
    pub fn counts(&self) -> HashMap<String, usize> {
        self.counts
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

/// The reply a connection over its branch's cap receives.
///
/// The shape is MongoDB's: `ok: 0`, an `errmsg`, a `code` and a
/// `codeName`. Code 24 (`TooManyOpenFiles`) is the closest standard code
/// for a server that cannot give this client another connection — chosen
/// here, not observed from mongod.
pub fn over_branch_cap_reply(db: &str) -> bson::Document {
    bson::doc! {
        "ok": 0.0,
        "errmsg": format!("Too many connections for database '{db}', please try again later."),
        "code": 24i32,
        "codeName": "TooManyOpenFiles",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_over_its_cap_is_refused() {
        let caps = BranchCaps::new(2);
        assert!(caps.acquire("a").is_ok());
        assert!(caps.acquire("a").is_ok());
        assert!(caps.acquire("a").is_err());
        // Another branch has its own budget.
        assert!(caps.acquire("b").is_ok());
    }

    #[test]
    fn a_released_slot_frees_the_branch() {
        let caps = BranchCaps::new(1);
        assert!(caps.acquire("a").is_ok());
        assert!(caps.acquire("a").is_err());
        caps.release("a");
        assert!(caps.acquire("a").is_ok());
    }

    #[test]
    fn the_system_databases_are_never_capped() {
        let caps = BranchCaps::new(1);
        for _ in 0..100 {
            assert!(caps.acquire("admin").is_ok());
            assert!(caps.acquire("local").is_ok());
            assert!(caps.acquire("config").is_ok());
        }
    }

    #[test]
    fn a_cap_of_zero_disables_the_caps() {
        let caps = BranchCaps::new(0);
        for _ in 0..1000 {
            assert!(caps.acquire("a").is_ok());
        }
    }
}
