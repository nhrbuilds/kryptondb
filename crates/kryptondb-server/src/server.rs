//! Server startup, listener lifecycle, and maintenance tasks.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kryptondb_core::Engine;
use thiserror::Error;

use crate::router::Router;
use crate::{connection, router, stage_memory};

// These events originally came from the crate root. Keep existing log filters working.
const LOG_TARGET: &str = "kryptondb_server";

/// Limits and timeouts shared by every listener in one process.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// The process-wide connection budget, shared by every listener. It is a
    /// runaway guard, not a tuning knob: a burst of 500 branch creations is
    /// a normal thing for a disposable-per-agent runtime to do.
    pub max_connections: usize,
    /// How many connections may WAIT for a permit at once. It is the burst
    /// absorber above the budget, so it is independent of it: a flood
    /// beyond the queue is refused rather than parked, so the queue cannot
    /// grow without bound.
    pub connection_queue: usize,
    /// How long a connection waits for a permit when the budget is full
    /// before it is refused with a MongoDB-shaped error. A burst of branch
    /// creations is a queue, not a failure.
    pub connection_wait: Duration,
    /// The per-branch connection cap: how many connections one branch may
    /// hold at once. 0 disables the caps.
    ///
    /// The process-wide budget is a runaway guard; this bounds one agent's
    /// share of it, so a 50-connection migration mix cannot starve every
    /// other branch. It is a KryptonDB product choice, not MongoDB parity:
    /// mongod has no per-database connection cap.
    pub branch_max_connections: usize,
    pub io_timeout: Duration,
    pub idle_timeout: Duration,
    pub cursor_ttl: Duration,
    pub max_cursors: usize,
    /// The per-operation aggregation-stage budget. kryptondb never spills to disk,
    /// so a stage over this ceiling fails loudly with mongod's own error
    /// shapes (see `stage_memory`); mongod 8.3 spills instead.
    pub stage_memory_limit_bytes: u64,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            max_connections: 1024,
            connection_queue: 1024,
            connection_wait: Duration::from_secs(5),
            branch_max_connections: 64,
            io_timeout: Duration::from_secs(30),
            idle_timeout: Duration::ZERO,
            cursor_ttl: Duration::from_secs(600),
            max_cursors: 1000,
            stage_memory_limit_bytes: 104_857_600,
        }
    }
}

/// Why startup failed. Every variant is returned before readiness is reported,
/// so the CLI can exit non-zero instead of serving nothing.
#[derive(Debug, Error)]
pub enum StartupError {
    #[error("failed to bind TCP {addr}: {source}")]
    Tcp {
        addr: std::net::SocketAddr,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to bind socket {path}: {source}")]
    Socket {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("no listener configured: pass a TCP address or a socket path")]
    NoListeners,
}

/// A server whose listeners are already bound but whose accept loops have not
/// started. Dropping it releases the sockets and removes an owned UDS file.
pub struct Server {
    engine: Arc<Engine>,
    router: Arc<Router>,
    tcp: Option<tokio::net::TcpListener>,
    uds: Option<connection::UdsBinding>,
    opts: ServerOptions,
}

impl Server {
    pub fn bind(
        engine: Arc<Engine>,
        tcp_addr: Option<std::net::SocketAddr>,
        uds_path: Option<PathBuf>,
        opts: ServerOptions,
    ) -> Result<Self, StartupError> {
        if tcp_addr.is_none() && uds_path.is_none() {
            return Err(StartupError::NoListeners);
        }
        let tcp = match tcp_addr {
            Some(addr) => Some(
                connection::bind_tcp(addr).map_err(|source| StartupError::Tcp { addr, source })?,
            ),
            None => None,
        };
        let uds = match uds_path {
            Some(path) => {
                Some(
                    connection::bind_uds(&path).map_err(|source| StartupError::Socket {
                        path: path.clone(),
                        source,
                    })?,
                )
            }
            None => None,
        };
        let router = Arc::new(Router::with_limits(
            engine.clone(),
            opts.cursor_ttl,
            opts.max_cursors,
        ));
        stage_memory::set_limit(opts.stage_memory_limit_bytes);
        Ok(Self {
            engine,
            router,
            tcp,
            uds,
            opts,
        })
    }

    /// The actually bound TCP address (`--port 0` reports the assigned port).
    pub fn tcp_addr(&self) -> Option<std::net::SocketAddr> {
        self.tcp.as_ref().and_then(|l| l.local_addr().ok())
    }

    /// The socket path this server owns, if any.
    pub fn socket_path(&self) -> Option<&Path> {
        self.uds.as_ref().map(|b| b.path())
    }

    /// Accept connections until `shutdown` resolves or a listener task ends.
    /// Idle connections observe the shutdown signal and close; the UDS file is
    /// removed on the way out.
    pub async fn serve<F>(mut self, shutdown: F)
    where
        F: Future<Output = ()>,
    {
        let socket_path = self.uds.as_ref().map(|b| b.path().to_path_buf());
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let mut listeners = tokio::task::JoinSet::new();
        let connection_limit = Arc::new(tokio::sync::Semaphore::new(
            self.opts.max_connections.max(1),
        ));
        // The connections waiting for a permit, counted so the queue can be
        // bounded.
        let waiting = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let queue_limit = self.opts.connection_queue.max(1);

        // The per-branch connection caps: one agent's connection mix must
        // not take the whole process-wide budget.
        let branch_caps = Arc::new(crate::branch_caps::BranchCaps::new(
            self.opts.branch_max_connections,
        ));
        if let Some(tcp) = self.tcp.take() {
            let router = self.router.clone();
            let opts = self.opts.clone();
            listeners.spawn(connection::serve_tcp(
                tcp,
                router,
                connection_limit.clone(),
                branch_caps.clone(),
                opts.io_timeout,
                opts.idle_timeout,
                opts.connection_wait,
                waiting.clone(),
                queue_limit,
                shutdown_rx.clone(),
            ));
        }
        if let Some(uds) = self.uds.take() {
            let router = self.router.clone();
            let opts = self.opts.clone();
            listeners.spawn(connection::serve_uds(
                uds,
                router,
                connection_limit.clone(),
                branch_caps.clone(),
                opts.io_timeout,
                opts.idle_timeout,
                opts.connection_wait,
                waiting.clone(),
                queue_limit,
                shutdown_rx.clone(),
            ));
        }
        let janitor = tokio::spawn(janitor(self.engine.clone(), self.router.clone()));

        tokio::select! {
            _ = shutdown => {}
            _ = listeners.join_next() => {
                tracing::error!(target: LOG_TARGET, "a listener stopped unexpectedly");
            }
        }

        // Tell listeners to stop accepting and connections to close. Each
        // listener drains its active requests with a bounded hard-stop window.
        let _ = shutdown_tx.send(true);
        while listeners.join_next().await.is_some() {}
        janitor.abort();
        let _ = janitor.await;

        // A clean shutdown keeps everything the client was told about.
        //
        // The log's own timer is mongod's 100 ms journal window, and the
        // process does not wait for that timer: the last writes before a
        // shutdown can still be in the log's buffer when the process goes.
        // mongod's shutdown checkpoints its journal, so the flush belongs
        // HERE, on the way out, not in a destructor the process may never
        // reach.
        // A clean shutdown checkpoints, the way mongod's does: the next
        // start then replays a checkpoint instead of every write since the
        // last one, which is the difference between a restored template and
        // a re-seed. A checkpoint that cannot be written is not a loss, the
        // log still holds the writes, so it is reported and not fatal.
        if let Err(e) = self.engine.checkpoint_all() {
            eprintln!("KryptonDB: a checkpoint could not be written at shutdown: {e}");
        }
        if let Err(e) = self.engine.flush_log() {
            eprintln!("KryptonDB: the durable log could not be flushed at shutdown: {e}");
        }
        // A branch's deadline moves on the command path, so the last few
        // seconds of activity may not have reached the disk yet.
        if let Err(e) = self.engine.persist_ttl_deadlines() {
            eprintln!("KryptonDB: a branch deadline could not be recorded at shutdown: {e}");
        }

        if let Some(path) = socket_path {
            connection::remove_uds_file(&path);
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(uds) = &self.uds {
            connection::remove_uds_file(uds.path());
        }
    }
}

/// Reap TTL branches, TTL-indexed documents, idle cursors and idle sessions
/// once a second.
async fn janitor(engine: Arc<Engine>, router: Arc<Router>) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tick.tick().await;
        router.cursors().reap_expired();
        // Sessions idle past `logicalSessionTimeoutMinutes` die with
        // everything they hold: pinned snapshots, retryable-write cache
        // entries and cursors, including `noCursorTimeout` ones.
        let expired = router.reap_idle_sessions(router::SESSION_TIMEOUT);
        for sid in &expired {
            let killed = router.reap_session(sid);
            if killed > 0 {
                tracing::info!(target: LOG_TARGET, "session expiry killed {} cursor(s)", killed);
            }
        }
        if !expired.is_empty() {
            tracing::info!(target: LOG_TARGET, "janitor reaped {} idle session(s)", expired.len());
        }
        if let Err(e) = engine.persist_ttl_deadlines() {
            tracing::warn!(target: LOG_TARGET, "janitor could not record a branch deadline: {e}");
        }
        let dropped = engine.reap_expired_ttl();
        if !dropped.is_empty() {
            tracing::info!(target: LOG_TARGET, "janitor dropped TTL branches: {:?}", dropped);
        }
        // A branch whose session ended gets a grace deadline: after it
        // passes, the branch is discarded, so a killed agent's branch does
        // not live out its whole sliding TTL.
        for name in engine.grace_expired() {
            // A PINNED database is never dropped, grace or not.
            if engine.is_pinned(&name) {
                continue;
            }
            match engine.drop_database(&name) {
                Ok(true) => {
                    tracing::info!(target: LOG_TARGET, "janitor discarded a released branch: {name}")
                }
                Ok(false) => {}
                Err(e) => {
                    // The branch stays and the next tick tries again: a
                    // drop the log refused is a drop a restart would undo.
                    tracing::warn!(target: LOG_TARGET, "janitor could not discard {name}: {e}");
                }
            }
        }
        let n = engine.reap_expired_documents();
        if n > 0 {
            tracing::info!(target: LOG_TARGET, "janitor reaped {} TTL-indexed docs", n);
        }
        let aborted =
            engine.reap_expired_transactions(kryptondb_core::DEFAULT_TRANSACTION_LIFETIME);
        if aborted > 0 {
            tracing::info!(target: LOG_TARGET, "janitor aborted {} expired transactions", aborted);
        }
        let w = engine.watch_registry();
        if w.evicted() > 0 || w.lag_responses() > 0 {
            tracing::info!(
                target: LOG_TARGET,
                "watch ring: {} / {} oldest={} latest={} lagResponses={} evicted={}",
                w.len(),
                w.capacity(),
                w.oldest_seq(),
                w.latest_seq(),
                w.lag_responses(),
                w.evicted()
            );
        }
    }
}

/// Start server in background: spawns TCP and/or UDS tasks. Caller keeps runtime alive.
pub async fn run_server(
    engine: Arc<Engine>,
    tcp_addr: Option<std::net::SocketAddr>,
    uds_path: Option<PathBuf>,
) {
    run_server_with_limits(
        engine,
        tcp_addr,
        uds_path,
        256,
        Duration::from_secs(30),
        Duration::ZERO,
        Duration::from_secs(600),
        1000,
    )
    .await
}

/// Fully-configurable variant used by the CLI `--max-connections` etc. flags.
/// `idle_timeout = Duration::ZERO` means never kill idle pooled connections
/// (matches MongoDB driver behaviour).
pub async fn run_server_with_limits(
    engine: Arc<Engine>,
    tcp_addr: Option<std::net::SocketAddr>,
    uds_path: Option<PathBuf>,
    max_conn: usize,
    io_timeout: Duration,
    idle_timeout: Duration,
    cursor_ttl: Duration,
    max_cursors: usize,
) {
    let opts = ServerOptions {
        max_connections: max_conn,
        connection_queue: max_conn,
        connection_wait: Duration::from_secs(5),
        branch_max_connections: 64,
        io_timeout,
        idle_timeout,
        cursor_ttl,
        max_cursors,
        stage_memory_limit_bytes: 104_857_600,
    };
    match Server::bind(engine, tcp_addr, uds_path, opts) {
        Ok(server) => server.serve(std::future::pending()).await,
        Err(e) => tracing::error!(target: LOG_TARGET, "{}", e),
    }
}

/// Blocking-friendly entry for CLI: runs until killed.
pub async fn serve(
    engine: Arc<Engine>,
    tcp_addr: Option<std::net::SocketAddr>,
    uds_path: Option<PathBuf>,
) {
    run_server(engine, tcp_addr, uds_path).await;
}

/// Blocking-friendly entry with explicit limits (CLI flags).
pub async fn serve_with_limits(
    engine: Arc<Engine>,
    tcp_addr: Option<std::net::SocketAddr>,
    uds_path: Option<PathBuf>,
    max_conn: usize,
    io_timeout: Duration,
    idle_timeout: Duration,
    cursor_ttl: Duration,
    max_cursors: usize,
) {
    run_server_with_limits(
        engine,
        tcp_addr,
        uds_path,
        max_conn,
        io_timeout,
        idle_timeout,
        cursor_ttl,
        max_cursors,
    )
    .await;
}
