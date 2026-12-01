//! A clean shutdown keeps everything the client was told about.
//!
//! The durable log's own timer is mongod's 100 ms journal window: a write
//! is acknowledged before it reaches the disk, and a crash inside that
//! window may lose it. That is mongod's contract, and kryptondb keeps it.
//!
//! A CLEAN shutdown is a different promise, mongod's shutdown
//! checkpoints its journal, so what the client was told about survives.
//! kryptondb's flush has to happen on the shutdown path: the process does not
//! wait for the log's timer, and a destructor the process may never reach
//! is not a promise.
//!
//! This test is the seam: a log that counts what it was asked to do, and
//! a server that is stopped cleanly.

use std::sync::{Arc, Mutex};

use kryptondb_core::{CollectionLog, Engine, JournalOp, Log};
use kryptondb_server::{Server, ServerOptions};

/// What the log was asked to do.
#[derive(Default)]
struct Counters {
    syncs: Mutex<usize>,
}

/// A log that counts its syncs and records nothing.
struct CountingLog(Arc<Counters>);

impl Log for CountingLog {
    fn collection(&self, _db: &str, _coll: &str) -> Arc<dyn CollectionLog> {
        Arc::new(NoopHandle)
    }

    fn sync(&self) -> std::io::Result<()> {
        *self.0.syncs.lock().expect("the counters") += 1;
        Ok(())
    }
}

/// A collection's handle: it records nothing.
struct NoopHandle;

impl CollectionLog for NoopHandle {
    fn append(&self, _op: &JournalOp) {}
}

/// The server stops → the log is flushed on the way out.
#[tokio::test]
async fn a_clean_shutdown_flushes_the_log() {
    let counters = Arc::new(Counters::default());
    let engine = Arc::new(Engine::with_log(Arc::new(CountingLog(counters.clone()))));
    let server = Server::bind(
        engine,
        Some("127.0.0.1:0".parse().expect("addr")),
        None,
        ServerOptions::default(),
    )
    .expect("bind");

    // The shutdown resolves at once: the server stops accepting and goes
    // down its shutdown path.
    server.serve(std::future::ready(())).await;

    assert_eq!(
        *counters.syncs.lock().expect("the counters"),
        1,
        "a clean shutdown flushes the log once"
    );
}
