//! The connections the server has, and the commands they run.
//!
//! `$currentOp` answers with the operations that are in flight and with the
//! connections that are idle, the way mongod does (probed on mongod 9.0.9
//! and mongod 9.0.9, 2026-12-08): one document per connection, carrying
//! the command it runs.

use bson::Document;
use parking_lot::{Mutex, RwLock};
use std::sync::Arc;
use std::time::Instant;

/// The command a connection is running.
#[derive(Clone, Debug)]
pub struct RunningOp {
    /// The command's name (mongod's `op` is `command`).
    pub command: String,
    /// The namespace the command runs against (mongod's `ns`).
    pub ns: String,
    /// Lightweight summary of the command document (mongod's `command`).
    pub body: Document,
    /// When it started.
    pub started: Instant,
    /// When it started, on the wall clock (mongod's `currentOpTime`).
    pub started_at: std::time::SystemTime,
    /// A per-server counter that names the operation (mongod's `opid`).
    pub opid: u64,
}

/// One connection, with the command it runs, if any.
#[derive(Clone, Debug)]
pub struct Connection {
    /// The connection's id (mongod's `connectionId` and `desc`).
    pub connection_id: u64,
    /// The client's address (mongod's `client`).
    pub client: String,
    /// The command it runs right now, if any.
    pub running: Option<RunningOp>,
}

/// Per-connection mutable slot so `begin_op` and `end_op` on the hot request
/// path touch only this connection's uncontended lock with zero global
/// contention across concurrent connections.
#[derive(Debug)]
struct ConnectionSlot {
    connection_id: u64,
    client: String,
    running: Mutex<Option<RunningOp>>,
}

/// The registry of the connections.
#[derive(Debug, Default)]
pub struct OpRegistry {
    conns: RwLock<Vec<Arc<ConnectionSlot>>>,
}

impl OpRegistry {
    /// Register a connection; the guard takes it out again when it drops.
    pub fn connect(self: &Arc<Self>, connection_id: u64, client: String) -> ConnGuard {
        let slot = Arc::new(ConnectionSlot {
            connection_id,
            client,
            running: Mutex::new(None),
        });
        self.conns.write().push(Arc::clone(&slot));
        ConnGuard {
            registry: self.clone(),
            connection_id,
            slot,
        }
    }

    /// The connections the server has right now.
    pub fn current(&self) -> Vec<Connection> {
        let conns = self.conns.read();
        conns
            .iter()
            .map(|slot| Connection {
                connection_id: slot.connection_id,
                client: slot.client.clone(),
                running: slot.running.lock().clone(),
            })
            .collect()
    }

    /// Note the command a connection is running (by connection id).
    pub fn begin_op(&self, connection_id: u64, op: RunningOp) {
        let conns = self.conns.read();
        for slot in conns.iter() {
            if slot.connection_id == connection_id {
                *slot.running.lock() = Some(op);
                return;
            }
        }
    }

    /// Note that a connection is idle again (by connection id).
    pub fn end_op(&self, connection_id: u64) {
        let conns = self.conns.read();
        for slot in conns.iter() {
            if slot.connection_id == connection_id {
                *slot.running.lock() = None;
                return;
            }
        }
    }

    fn disconnect(&self, connection_id: u64) {
        self.conns
            .write()
            .retain(|c| c.connection_id != connection_id);
    }
}

/// Takes the connection out of the registry when it drops, and owns the
/// per-connection slot for lock-free-globally operation registration.
pub struct ConnGuard {
    registry: Arc<OpRegistry>,
    connection_id: u64,
    slot: Arc<ConnectionSlot>,
}

impl ConnGuard {
    /// Record an in-flight operation on this connection and return an RAII
    /// guard that always clears it on drop (normal completion, `moreToCome`,
    /// error break, or cancellation).
    pub fn begin_op(&self, op: RunningOp) -> OpGuard<'_> {
        *self.slot.running.lock() = Some(op);
        OpGuard { slot: &self.slot }
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.registry.disconnect(self.connection_id);
    }
}

/// RAII drop guard ensuring `end_op` always runs when a request exits.
pub struct OpGuard<'a> {
    slot: &'a ConnectionSlot,
}

impl Drop for OpGuard<'_> {
    fn drop(&mut self) {
        *self.slot.running.lock() = None;
    }
}
