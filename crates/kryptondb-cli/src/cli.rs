//! Command line arguments and subcommands.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// The store path the documentation suggests for `--data-dir`: a
/// subdirectory of `.kryptondb` so the agent surface's config beside it
/// survives a `kryptondb reset --data-dir .kryptondb/data`.
pub(super) const DEFAULT_STORE_DIR: &str = ".kryptondb/data";

#[derive(Parser, Debug)]
#[command(
    name = "kryptondb",
    display_name = "KryptonDB",
    version,
    about = "KryptonDB, a disposable document store for agents (MongoDB wire protocol compatible)"
)]
pub(super) struct Cli {
    #[command(subcommand)]
    pub(super) cmd: Cmd,
    /// The format of the log lines written to stderr.
    ///
    /// Tracing output never goes to stdout, so a command's stdout is
    /// always exactly its own product (a URI, a JSON report).
    #[arg(long, global = true, value_enum, default_value_t = LogFormat::Text)]
    pub(super) log_format: LogFormat,
}

/// The shape of the log lines the process writes to stderr.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(super) enum LogFormat {
    /// One human-readable line per event (the default).
    Text,
    /// One JSON object per event, on stderr.
    Json,
}

#[derive(Subcommand, Debug)]
pub(super) enum Cmd {
    /// Boot the server.
    Run(RunArgs),
    /// Remove the store's data: every database, branch and index in it.
    Reset(ResetArgs),
    /// Check a durable store's integrity without changing a byte of it.
    Fsck(FsckArgs),
    /// Fork a database via forkDatabase.
    Fork(ForkArgs),
    /// Drop a database.
    Drop(DropArgs),
    /// Create a disposable branch for an agent or test worker.
    Branch(BranchArgs),
    /// List databases with their TTL and size.
    Ls(LsArgs),
    /// Print the connection URL for a database.
    Url(UrlArgs),
    /// In-memory benchmark.
    Bench(BenchArgs),
    /// The agent surface: a disposable database branch per agent session.
    Agent(AgentArgs),
}

/// The agent surface's commands.
#[derive(Args, Debug)]
pub(super) struct AgentArgs {
    #[command(subcommand)]
    pub(super) cmd: AgentCmd,
}

#[derive(Subcommand, Debug)]
pub(super) enum AgentCmd {
    /// Prepare a project for agent use (idempotent, self-proving).
    Setup(AgentSetupArgs),
    /// Run a command with the branch's environment injected.
    Exec(AgentExecArgs),
    /// Report the agent surface's state.
    Doctor(AgentDoctorArgs),
    /// End a branch's sessions and drop it.
    Retire(AgentRetireArgs),
    /// Print the database branch for the current git branch.
    GitBranch(AgentGitArgs),
    /// Point the project at the git branch that is checked out.
    GitSync,
    /// The hook entry points the installers wire into an agent tool.
    Hook(AgentHookArgs),
    /// Remove the hooks this installer owns.
    Uninstall(AgentUninstallArgs),
}

#[derive(Args, Debug)]
pub(super) struct AgentSetupArgs {
    /// The template database every branch is forked from.
    #[arg(long)]
    pub(super) template: Option<String>,
    /// How long a branch lives (for example 30m).
    #[arg(long)]
    pub(super) ttl: Option<String>,
    /// The server address, host:port. Never credentials: the config is committed.
    #[arg(long)]
    pub(super) server: Option<String>,
    /// The project root (defaults to the nearest git or .kryptondb directory).
    #[arg(long)]
    pub(super) project_root: Option<String>,
    /// Do not install the agent-tool hooks.
    #[arg(long)]
    pub(super) no_hooks: bool,
    /// Do not install the git hooks.
    #[arg(long)]
    pub(super) no_git_hooks: bool,
    /// Do not seal the template database.
    ///
    /// A sealed template refuses every write, which is what keeps an
    /// agent from corrupting the base every future branch inherits. Seed
    /// the template BEFORE `setup`, or unseal it, if you need to keep
    /// writing to it.
    #[arg(long)]
    pub(super) no_seal: bool,
    /// Print the report as JSON.
    #[arg(long)]
    pub(super) json: bool,
}

#[derive(Args, Debug)]
pub(super) struct AgentExecArgs {
    /// The tool session this command belongs to.
    #[arg(long)]
    pub(super) session: Option<String>,
    /// The agent this command belongs to.
    #[arg(long)]
    pub(super) agent: Option<String>,
    /// The command to run, after `--`.
    #[arg(trailing_var_arg = true, required = true)]
    pub(super) program: Vec<String>,
}

#[derive(Args, Debug)]
pub(super) struct AgentDoctorArgs {
    /// Print the report as JSON.
    #[arg(long)]
    pub(super) json: bool,
}

#[derive(Args, Debug)]
pub(super) struct AgentRetireArgs {
    /// The branch to retire (defaults to this identity's branch).
    #[arg(long)]
    pub(super) branch: Option<String>,
    /// The tool session this command belongs to.
    #[arg(long)]
    pub(super) session: Option<String>,
    /// The agent this command belongs to.
    #[arg(long)]
    pub(super) agent: Option<String>,
    /// Print the report as JSON.
    #[arg(long)]
    pub(super) json: bool,
}

#[derive(Args, Debug)]
pub(super) struct AgentGitArgs {
    /// The git branch to map (defaults to the checked-out one).
    #[arg(long)]
    pub(super) git_branch: Option<String>,
    /// The project root (defaults to the nearest git or .kryptondb directory).
    #[arg(long)]
    pub(super) project_root: Option<String>,
    /// Print the mapping as JSON.
    #[arg(long)]
    pub(super) json: bool,
}

#[derive(Args, Debug)]
pub(super) struct AgentUninstallArgs {
    /// Print the report as JSON.
    #[arg(long)]
    pub(super) json: bool,
}

#[derive(Args, Debug)]
pub(super) struct AgentHookArgs {
    /// The event: subagent-start, pre-tool-use or subagent-stop.
    pub(super) event: String,
}

#[derive(Args, Debug)]
pub(super) struct RunArgs {
    #[arg(long, default_value = "27017")]
    pub(super) port: u16,
    #[arg(
        long,
        help = "Unix socket (Linux/macOS) or named pipe (Windows, e.g. \\\\.\\pipe\\kryptondb)"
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
        help = "Keep the data in a store on disk at this directory and restore it on the next start (default: in memory, where a restart clears databases and branches)"
    )]
    pub(super) data_dir: Option<PathBuf>,
    #[arg(
        long,
        default_value = "buffered",
        help = "How hard a write is pushed to the disk before it is acknowledged: buffered flushes every write within 100 ms, fsync waits for the disk on every write"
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
        default_value_t = 1024,
        help = "Max concurrent connections across TCP and the local socket in this process"
    )]
    pub(super) max_connections: usize,
    #[arg(
        long,
        default_value_t = 64,
        help = "Max connections one branch may hold at once (0 = no per-branch cap)"
    )]
    pub(super) branch_max_connections: usize,
    #[arg(
        long,
        value_name = "DB",
        help = "Seal a template database: its contents cannot be changed, so an agent cannot \
                corrupt the base every future branch inherits (repeatable)"
    )]
    pub(super) seal_template: Vec<String>,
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
        help = "Max live cursors in the whole server: the cap is shared by every \
                connection, and a command that would open one past the cap is refused \
                with 10600 CursorLimitExceeded, leaving the open cursors alone"
    )]
    pub(super) max_cursors: usize,
    #[arg(
        long,
        default_value_t = 100,
        help = "Per-operation aggregation-stage memory budget in MB (kryptondb never spills; \
                an over-budget stage fails with mongod's own error shapes)"
    )]
    pub(super) stage_memory_mb: u64,
    #[arg(
        long,
        default_value_t = 0,
        help = "Per-database estimated-memory limit in bytes (0 = unlimited)"
    )]
    pub(super) mem_limit_db: usize,
    #[arg(
        long,
        default_value_t = 0,
        help = "Runtime-wide estimated-memory limit in bytes (0 = unlimited)"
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
    /// TTL for the new branch (default 2h).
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
    /// Machine-readable JSON output for agents and CI.
    #[arg(long, default_value_t = false)]
    pub(super) json: bool,
    /// Print per-database size/TTL status instead of the branch list.
    #[arg(long, default_value_t = false)]
    pub(super) status: bool,
}

#[derive(Args, Debug)]
pub(super) struct ResetArgs {
    #[arg(
        long,
        help = "The store directory to remove, for a server started with --data-dir"
    )]
    pub(super) data_dir: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub(super) struct FsckArgs {
    #[arg(
        long,
        help = "The store directory to check (the --data-dir a server was started with)"
    )]
    pub(super) data_dir: PathBuf,
    /// Print the report as JSON.
    #[arg(long)]
    pub(super) json: bool,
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
