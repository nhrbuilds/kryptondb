//! Command line arguments and subcommands.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "mgx",
    version,
    about = "mgx — disposable document store for agents (MongoDB wire-protocol compatible)"
)]
pub(super) struct Cli {
    #[command(subcommand)]
    pub(super) cmd: Cmd,
}

#[derive(Subcommand, Debug)]
pub(super) enum Cmd {
    /// Boot the server.
    Run(RunArgs),
    /// Fork a database via forkDatabase.
    Fork(ForkArgs),
    /// Drop a database.
    Drop(DropArgs),
    /// Create a disposable branch for an agent (PGX parity: `pgx branch`).
    Branch(BranchArgs),
    /// List databases, TTL, and size (PGX parity: `pgx ls`).
    Ls(LsArgs),
    /// Print the connection URL for a database (PGX parity: `pgx url`).
    Url(UrlArgs),
    /// In-memory benchmark.
    Bench(BenchArgs),
}

#[derive(Args, Debug)]
pub(super) struct RunArgs {
    #[arg(long, default_value = "27017")]
    pub(super) port: u16,
    #[arg(
        long,
        help = "Unix socket (Linux/macOS) or named pipe (Windows, e.g. \\\\.\\pipe\\mgx)"
    )]
    pub(super) socket: Option<PathBuf>,
    #[arg(
        long,
        default_value_t = false,
        conflicts_with = "socket",
        help = "Do not bind a Unix socket / named pipe (needed to run several instances on one host)"
    )]
    pub(super) no_socket: bool,
    #[arg(long)]
    pub(super) seed: Option<PathBuf>,
    #[arg(
        long,
        conflicts_with = "seed",
        help = "Experimental WAL directory (database drop and TTL lifecycle are not restart-safe)"
    )]
    pub(super) data_dir: Option<PathBuf>,
    #[arg(
        long,
        default_value = "buffered",
        help = "Experimental WAL flush mode: buffered or fsync; storage failures are not yet guaranteed to reach every command"
    )]
    pub(super) durability: String,
    #[arg(
        long,
        default_value = "127.0.0.1",
        help = "Use 0.0.0.0 only on trusted hosts (no auth)"
    )]
    pub(super) bind: String,
    #[arg(
        long,
        default_value_t = 256,
        help = "Max concurrent connections across TCP and the local socket in this process"
    )]
    pub(super) max_connections: usize,
    #[arg(
        long,
        default_value_t = 30,
        help = "Per-operation timeout in seconds (frame reads/writes)"
    )]
    pub(super) io_timeout_secs: u64,
    #[arg(
        long,
        default_value_t = 0,
        help = "Idle keep-alive timeout in seconds before closing a silent pooled connection (0 = never, matches drivers)"
    )]
    pub(super) idle_timeout_secs: u64,
    #[arg(
        long,
        default_value_t = 600,
        help = "Cursor TTL in seconds (abandoned cursors reaped)"
    )]
    pub(super) cursor_ttl_secs: u64,
    #[arg(
        long,
        default_value_t = 1000,
        help = "Max live server cursors per connection"
    )]
    pub(super) max_cursors: usize,
    #[arg(
        long,
        default_value_t = 100,
        help = "Per-operation aggregation-stage memory budget in MB (mgx never spills; \
                an over-budget stage fails with mongod's own error shapes)"
    )]
    pub(super) stage_memory_mb: u64,
    #[arg(
        long,
        default_value_t = 0,
        help = "Per-database estimated-memory limit in bytes (0 = unlimited; PGX parity)"
    )]
    pub(super) mem_limit_db: usize,
    #[arg(
        long,
        default_value_t = 0,
        help = "Runtime-wide estimated-memory limit in bytes (0 = unlimited; PGX parity)"
    )]
    pub(super) mem_limit_runtime: usize,
    #[arg(
        long,
        default_value_t = 0,
        help = "Hard RSS ceiling in MB (real process RSS at 75% watermark; Linux only, 0 = disabled)"
    )]
    pub(super) rss_limit_mb: usize,
}

#[derive(Args, Debug)]
pub(super) struct ForkArgs {
    pub(super) source: String,
    pub(super) target: String,
    #[arg(long, default_value = "mongodb://127.0.0.1:27017")]
    pub(super) uri: String,
    /// TTL after which the fork is dropped by the server janitor (e.g. "2h", "5m", "30s").
    #[arg(long, default_value = "")]
    pub(super) ttl: String,
}

#[derive(Args, Debug)]
pub(super) struct DropArgs {
    pub(super) db_name: String,
    #[arg(long, default_value = "mongodb://127.0.0.1:27017")]
    pub(super) uri: String,
}

#[derive(Args, Debug)]
pub(super) struct BranchArgs {
    /// Template database to branch from.
    pub(super) template: String,
    /// Name for the new branch (e.g. agent-001, pr-123).
    pub(super) name: String,
    #[arg(long, default_value = "mongodb://127.0.0.1:27017")]
    pub(super) uri: String,
    /// TTL for the new branch (default 2h like PGX).
    #[arg(long, default_value = "2h")]
    pub(super) ttl: String,
    /// Emit structured JSON for agent and CI orchestration.
    #[arg(long, default_value_t = false)]
    pub(super) json: bool,
}

#[derive(Args, Debug)]
pub(super) struct LsArgs {
    #[arg(long, default_value = "mongodb://127.0.0.1:27017")]
    pub(super) uri: String,
    /// Machine-readable output for agents (PGX parity).
    #[arg(long, default_value_t = false)]
    pub(super) json: bool,
    /// Print runtimeStatus (per-DB size/TTL + watch metrics) instead of listForks.
    #[arg(long, default_value_t = false)]
    pub(super) status: bool,
}

#[derive(Args, Debug)]
pub(super) struct UrlArgs {
    pub(super) db_name: String,
    #[arg(long, default_value = "mongodb://127.0.0.1:27017")]
    pub(super) uri: String,
}

#[derive(Args, Debug)]
pub(super) struct BenchArgs {
    #[arg(long, default_value_t = 50_000)]
    pub(super) docs: usize,
    #[arg(long, default_value_t = 100)]
    pub(super) trials: usize,
}
