//! The connections the server has, and the commands they run.
//!
//! `$currentOp` answers with the operations that are in flight and with the
//! connections that are idle, the way mongod does (probed on mongod 8.3.9
//! and mongod 9.0.8, 2026-12-08): one document per connection, carrying
//! the command it runs.

use bson::Document;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// The command a connection is running.
#[derive(Clone, Debug)]
pub struct RunningOp {
    /// The command's name (mongod's `op` is `command`).
    pub command: String,
    /// The namespace the command runs against (mongod's `ns`).
    pub ns: String,
    /// The command's own document (mongod's `command`).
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

/// The registry of the connections.
#[derive(Debug, Default)]
pub struct OpRegistry {
    conns: Mutex<Vec<Connection>>,
}

impl OpRegistry {
    /// Register a connection; the guard takes it out again when it drops.
    pub fn connect(self: &Arc<Self>, connection_id: u64, client: String) -> ConnGuard {
        self.conns
            .lock()
            .expect("the op registry")
            .push(Connection {
                connection_id,
                client,
                running: None,
            });
        ConnGuard {
            registry: self.clone(),
            connection_id,
        }
    }

    /// The connections the server has right now.
    pub fn current(&self) -> Vec<Connection> {
        self.conns.lock().expect("the op registry").clone()
    }

    /// Note the command a connection is running.
    pub fn begin_op(&self, connection_id: u64, op: RunningOp) {
        let mut conns = self.conns.lock().expect("the op registry");
        for conn in conns.iter_mut() {
            if conn.connection_id == connection_id {
                conn.running = Some(op);
                return;
            }
        }
    }

    /// Note that a connection is idle again.
    pub fn end_op(&self, connection_id: u64) {
        let mut conns = self.conns.lock().expect("the op registry");
        for conn in conns.iter_mut() {
            if conn.connection_id == connection_id {
                conn.running = None;
                return;
            }
        }
    }

    fn disconnect(&self, connection_id: u64) {
        self.conns
            .lock()
            .expect("the op registry")
            .retain(|c| c.connection_id != connection_id);
    }
}

/// Takes the connection out of the registry when it drops.
pub struct ConnGuard {
    registry: Arc<OpRegistry>,
    connection_id: u64,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.registry.disconnect(self.connection_id);
    }
}
