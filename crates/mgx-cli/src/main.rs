use std::path::{Path, PathBuf};
use std::sync::Arc;

use bson::{doc, Bson, Document};
use clap::{Args, Parser, Subcommand};

use mgx_core::{engine::validate_db_name, Engine};
use mgx_server::{Server, ServerOptions};

#[derive(Parser, Debug)]
#[command(
    name = "mgx",
    version,
    about = "mgx — disposable document store for agents (MongoDB wire-protocol compatible)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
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
struct RunArgs {
    #[arg(long, default_value = "27017")]
    port: u16,
    #[arg(
        long,
        help = "Unix socket (Linux/macOS) or named pipe (Windows, e.g. \\\\.\\pipe\\mgx)"
    )]
    socket: Option<PathBuf>,
    #[arg(
        long,
        default_value_t = false,
        conflicts_with = "socket",
        help = "Do not bind a Unix socket / named pipe (needed to run several instances on one host)"
    )]
    no_socket: bool,
    #[arg(long)]
    seed: Option<PathBuf>,
    #[arg(
        long,
        conflicts_with = "seed",
        help = "Experimental WAL directory (database drop and TTL lifecycle are not restart-safe)"
    )]
    data_dir: Option<PathBuf>,
    #[arg(
        long,
        default_value = "buffered",
        help = "Experimental WAL flush mode: buffered or fsync; storage failures are not yet guaranteed to reach every command"
    )]
    durability: String,
    #[arg(
        long,
        default_value = "127.0.0.1",
        help = "Use 0.0.0.0 only on trusted hosts (no auth)"
    )]
    bind: String,
    #[arg(
        long,
        default_value_t = 256,
        help = "Max concurrent connections across TCP and the local socket in this process"
    )]
    max_connections: usize,
    #[arg(
        long,
        default_value_t = 30,
        help = "Per-operation timeout in seconds (frame reads/writes)"
    )]
    io_timeout_secs: u64,
    #[arg(
        long,
        default_value_t = 0,
        help = "Idle keep-alive timeout in seconds before closing a silent pooled connection (0 = never, matches drivers)"
    )]
    idle_timeout_secs: u64,
    #[arg(
        long,
        default_value_t = 600,
        help = "Cursor TTL in seconds (abandoned cursors reaped)"
    )]
    cursor_ttl_secs: u64,
    #[arg(
        long,
        default_value_t = 1000,
        help = "Max live server cursors per connection"
    )]
    max_cursors: usize,
    #[arg(
        long,
        default_value_t = 100,
        help = "Per-operation aggregation-stage memory budget in MB (mgx never spills; \
                an over-budget stage fails with mongod's own error shapes)"
    )]
    stage_memory_mb: u64,
    #[arg(
        long,
        default_value_t = 0,
        help = "Per-database estimated-memory limit in bytes (0 = unlimited; PGX parity)"
    )]
    mem_limit_db: usize,
    #[arg(
        long,
        default_value_t = 0,
        help = "Runtime-wide estimated-memory limit in bytes (0 = unlimited; PGX parity)"
    )]
    mem_limit_runtime: usize,
    #[arg(
        long,
        default_value_t = 0,
        help = "Hard RSS ceiling in MB (real process RSS at 75% watermark; Linux only, 0 = disabled)"
    )]
    rss_limit_mb: usize,
}

#[derive(Args, Debug)]
struct ForkArgs {
    source: String,
    target: String,
    #[arg(long, default_value = "mongodb://127.0.0.1:27017")]
    uri: String,
    /// TTL after which the fork is dropped by the server janitor (e.g. "2h", "5m", "30s").
    #[arg(long, default_value = "")]
    ttl: String,
}

#[derive(Args, Debug)]
struct DropArgs {
    db_name: String,
    #[arg(long, default_value = "mongodb://127.0.0.1:27017")]
    uri: String,
}

#[derive(Args, Debug)]
struct BranchArgs {
    /// Template database to branch from.
    template: String,
    /// Name for the new branch (e.g. agent-001, pr-123).
    name: String,
    #[arg(long, default_value = "mongodb://127.0.0.1:27017")]
    uri: String,
    /// TTL for the new branch (default 2h like PGX).
    #[arg(long, default_value = "2h")]
    ttl: String,
    /// Emit structured JSON for agent and CI orchestration.
    #[arg(long, default_value_t = false)]
    json: bool,
}

#[derive(Args, Debug)]
struct LsArgs {
    #[arg(long, default_value = "mongodb://127.0.0.1:27017")]
    uri: String,
    /// Machine-readable output for agents (PGX parity).
    #[arg(long, default_value_t = false)]
    json: bool,
    /// Print runtimeStatus (per-DB size/TTL + watch metrics) instead of listForks.
    #[arg(long, default_value_t = false)]
    status: bool,
}

#[derive(Args, Debug)]
struct UrlArgs {
    db_name: String,
    #[arg(long, default_value = "mongodb://127.0.0.1:27017")]
    uri: String,
}

#[derive(Args, Debug)]
struct BenchArgs {
    #[arg(long, default_value_t = 50_000)]
    docs: usize,
    #[arg(long, default_value_t = 100)]
    trials: usize,
}

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        // Recursive BSON/engine walks on deep-but-legal documents need more
        // than the 2 MiB default worker stack in debug builds.
        .thread_stack_size(16 * 1024 * 1024)
        .build()
        .expect("tokio runtime");
    runtime.block_on(real_main())
}

async fn real_main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Run(args) => cmd_run(args).await,
        Cmd::Fork(args) => cmd_fork(args).await,
        Cmd::Drop(args) => cmd_drop(args).await,
        Cmd::Branch(args) => cmd_branch(args).await,
        Cmd::Ls(args) => cmd_ls(args).await,
        Cmd::Url(args) => cmd_url(args).await,
        Cmd::Bench(args) => cmd_bench(args).await,
    }
}

async fn client_from_uri(uri: &str, what: &str) -> mongodb::Client {
    match mongodb::options::ClientOptions::parse(uri).await {
        Ok(o) => match mongodb::Client::with_options(o) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("{} failed: client init: {}", what, e);
                std::process::exit(1);
            }
        },
        Err(e) => {
            eprintln!("{} failed: bad uri {}: {}", what, uri, e);
            std::process::exit(2);
        }
    }
}

/// Parse durations like "2h", "5m", "30s", "1d" into seconds.
pub fn parse_ttl(s: &str) -> Option<std::time::Duration> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (num, unit): (String, &str) = if s.ends_with('d') || s.ends_with('D') {
        (s[..s.len() - 1].to_string(), "d")
    } else if s.ends_with('h') || s.ends_with('H') {
        (s[..s.len() - 1].to_string(), "h")
    } else if s.ends_with('m') || s.ends_with('M') {
        (s[..s.len() - 1].to_string(), "m")
    } else if s.ends_with('s') || s.ends_with('S') {
        (s[..s.len() - 1].to_string(), "s")
    } else {
        return None;
    };
    let n: u64 = num.trim().parse().ok()?;
    let secs = match unit {
        "d" => n.checked_mul(86400)?,
        "h" => n.checked_mul(3600)?,
        "m" => n.checked_mul(60)?,
        _ => n,
    };
    if secs == 0 {
        return None;
    }
    let ttl = std::time::Duration::from_secs(secs);
    // ttlMillis is serialized as a signed BSON integer in forkDatabase.
    // Reject values that cannot be represented instead of wrapping on cast.
    (ttl.as_millis() <= i64::MAX as u128).then_some(ttl)
}

/// Build a MongoDB URI for a database while preserving the authority and
/// connection options from the input URI. The database occupies the URI path,
/// before the query string; it is never appended as an option.
fn uri_with_database(uri: &str, db_name: &str) -> Result<String, String> {
    validate_db_name(db_name).map_err(|e| format!("invalid database name '{db_name}': {e}"))?;

    let (scheme, rest) = uri
        .split_once("://")
        .ok_or_else(|| "URI must include mongodb:// or mongodb+srv://".to_string())?;
    if !scheme.eq_ignore_ascii_case("mongodb") && !scheme.eq_ignore_ascii_case("mongodb+srv") {
        return Err(format!("unsupported MongoDB URI scheme '{scheme}'"));
    }

    let (location, options) = match rest.split_once('?') {
        Some((location, query)) => (location, Some(query)),
        None => (rest, None),
    };
    let (authority, existing_path) = match location.split_once('/') {
        Some((authority, path)) => (authority, Some(path)),
        None => (location, None),
    };
    if authority.is_empty() {
        return Err("MongoDB URI must include a host".to_string());
    }
    if let Some(path) = existing_path {
        if path.contains('/') {
            return Err("MongoDB URI may contain at most one database path segment".to_string());
        }
    }

    let mut result = format!("{scheme}://{authority}/{db_name}");
    if let Some(query) = options {
        result.push('?');
        result.push_str(query);
    }
    Ok(result)
}

async fn cmd_run(args: RunArgs) {
    if let Err(e) = validate_run_args(&args) {
        eprintln!("mgx: {}", e);
        std::process::exit(2);
    }
    #[cfg(target_os = "linux")]
    let rss_limit = args.rss_limit_mb * 1024 * 1024;
    #[cfg(not(target_os = "linux"))]
    let rss_limit = 0;
    #[cfg(not(target_os = "linux"))]
    if args.rss_limit_mb > 0 {
        eprintln!("warning: --rss-limit-mb is Linux-only; ignored on this platform");
    }
    let mut engine = Engine::with_all_limits(args.mem_limit_db, args.mem_limit_runtime, rss_limit);
    // The durable mode is opt-in: without `--data-dir` the engine holds no
    // log, and nothing it writes survives the process.
    let mut durable = false;
    if let Some(data_dir) = args.data_dir.as_deref() {
        durable = true;
        eprintln!(
            "WARNING: --data-dir WAL is experimental; drops and branch TTLs are not restart-safe, and some storage errors may not reach clients."
        );
        let Some(durability) = mgx_storage::Durability::parse(&args.durability) else {
            eprintln!(
                "mgx: --durability must be 'buffered' or 'fsync' (got '{}')",
                args.durability
            );
            std::process::exit(2);
        };
        let log = match mgx_storage::FileLog::open(data_dir, durability) {
            Ok(log) => Arc::new(log),
            Err(e) => {
                eprintln!(
                    "mgx: cannot open the durable log at {}: {}",
                    data_dir.display(),
                    e
                );
                std::process::exit(2);
            }
        };
        // Restore what the log holds BEFORE the engine starts serving: a
        // server that came up with a half-restored database would be
        // worse than one that refused to start.
        let report = match mgx_storage::recover_into(data_dir, &engine) {
            Ok(report) => report,
            Err(e) => {
                eprintln!(
                    "mgx: cannot restore the durable log at {}: {}",
                    data_dir.display(),
                    e
                );
                std::process::exit(2);
            }
        };
        engine.set_log(Some(log.clone()));
        // The checkpointer: a checkpoint is the database's whole state,
        // and it is what lets the log be emptied instead of growing for
        // ever.
        // The durable storage: a checkpoint is the database's whole
        // state, and it is what lets the log be emptied instead of
        // growing for ever.
        engine.set_storage(Some(Arc::new(mgx_storage::FileStorage::new(
            data_dir.to_path_buf(),
            log,
        ))));
        if report.torn > 0 {
            // A torn tail means a crash during a write. The records
            // before it are intact; the ones after it never existed.
            eprintln!(
                "mgx: {} log(s) had an unfinished write; the records before it were restored",
                report.torn
            );
        }
        println!(
            "mgx: durable mode ({}): restored {} document(s) from {}",
            args.durability,
            report.documents,
            data_dir.display()
        );
    }
    let engine = Arc::new(engine);
    // The checkpoint timer: mongod's checkpoint runs about every 60 s
    // (probed), and mgx's does the same. The disposable mode has no
    // checkpoint to write, so it has no timer.
    if durable {
        let weak = Arc::downgrade(&engine);
        std::thread::Builder::new()
            .name("mgx-checkpoint".into())
            .spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
                let Some(engine) = weak.upgrade() else {
                    return;
                };
                if let Err(e) = engine.checkpoint_all() {
                    // A checkpoint that cannot be written is a database
                    // that cannot promise what it promised: the log it
                    // would have emptied still holds the writes, but the
                    // next one will fail the same way.
                    eprintln!("FATAL: the checkpoint failed: {e}");
                    std::process::exit(1);
                }
            })
            .expect("the checkpoint thread starts");
    }
    if let Some(seed_dir) = args.seed.as_deref() {
        match seed_from_dir(&engine, seed_dir) {
            Ok(n) => println!("seed loaded {} docs from {}", n, seed_dir.display()),
            Err(e) => {
                // Never start with a silently partial seed: an agent would get an
                // empty database and report confusing failures later.
                eprintln!("mgx: {}", e);
                std::process::exit(2);
            }
        }
    }
    let ip: std::net::IpAddr = args.bind.parse().unwrap_or_else(|_| {
        eprintln!("mgx: invalid --bind {} (expected an IP address)", args.bind);
        std::process::exit(2);
    });
    let addr = std::net::SocketAddr::new(ip, args.port);
    // The explain document names the server it ran on (probed 8.3.9).
    let host = std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".to_string());
    mgx_server::server_info::set_server_info(host, args.port);
    let socket_path = if args.no_socket {
        None
    } else {
        Some(args.socket.unwrap_or_else(mgx_server::default_socket_path))
    };
    let opts = ServerOptions {
        max_connections: args.max_connections,
        io_timeout: std::time::Duration::from_secs(args.io_timeout_secs),
        idle_timeout: std::time::Duration::from_secs(args.idle_timeout_secs),
        cursor_ttl: std::time::Duration::from_secs(args.cursor_ttl_secs),
        max_cursors: args.max_cursors,
        stage_memory_limit_bytes: args.stage_memory_mb * 1024 * 1024,
    };
    // Register handlers before advertising readiness: a SIGTERM that arrives
    // immediately after the ready line must still shut down cleanly.
    let signals = match ShutdownSignals::install() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mgx: cannot install signal handlers: {}", e);
            std::process::exit(1);
        }
    };
    let server = match Server::bind(engine, Some(addr), socket_path, opts) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mgx: {}", e);
            std::process::exit(1);
        }
    };
    println!("mgx {}", env!("CARGO_PKG_VERSION"));
    if let Some(addr) = server.tcp_addr() {
        println!("  TCP  mongodb://{}  (mongosh/mongo drivers)", addr);
    }
    if let Some(path) = server.socket_path() {
        #[cfg(windows)]
        println!("  PIPE {}", path.display());
        #[cfg(not(windows))]
        println!("  UDS  {}", path.display());
    }
    if args.bind == "0.0.0.0" {
        eprintln!("WARNING: no auth — 0.0.0.0 exposes mgx to LAN. Use 127.0.0.1 for local dev.");
    }
    #[cfg(windows)]
    println!("ready — Ctrl-C to exit");
    #[cfg(not(windows))]
    println!("ready — Ctrl-C or SIGTERM to exit");
    server.serve(signals.recv()).await;
    println!("mgx: shut down");
}

/// Reject configurations that would silently disable functionality: a zero
/// IO timeout closes every connection, zero cursors breaks >batch finds, and a
/// zero connection pool accepts nothing.
fn validate_run_args(args: &RunArgs) -> Result<(), String> {
    if args.io_timeout_secs == 0 {
        return Err("--io-timeout-secs must be at least 1".into());
    }
    if args.cursor_ttl_secs == 0 {
        return Err("--cursor-ttl-secs must be at least 1".into());
    }
    if args.max_cursors == 0 {
        return Err("--max-cursors must be at least 1".into());
    }
    if args.max_connections == 0 {
        return Err("--max-connections must be at least 1".into());
    }
    Ok(())
}

/// Signal handlers registered synchronously (before the ready line), so a
/// signal cannot slip in between advertising readiness and installing them.
#[cfg(unix)]
struct ShutdownSignals {
    term: tokio::signal::unix::Signal,
    int: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl ShutdownSignals {
    fn install() -> std::io::Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self {
            term: signal(SignalKind::terminate())?,
            int: signal(SignalKind::interrupt())?,
        })
    }

    async fn recv(mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.int.recv() => {}
        }
    }
}

#[cfg(windows)]
struct ShutdownSignals {
    ctrl_c: tokio::signal::windows::CtrlC,
}

#[cfg(windows)]
impl ShutdownSignals {
    fn install() -> std::io::Result<Self> {
        Ok(Self {
            ctrl_c: tokio::signal::windows::ctrl_c()?,
        })
    }

    async fn recv(mut self) {
        let _ = self.ctrl_c.recv().await;
    }
}

#[cfg(not(any(unix, windows)))]
struct ShutdownSignals;

#[cfg(not(any(unix, windows)))]
impl ShutdownSignals {
    fn install() -> std::io::Result<Self> {
        Ok(Self)
    }

    async fn recv(self) {
        std::future::pending::<()>().await
    }
}

fn seed_from_dir(engine: &Engine, dir: &Path) -> Result<usize, String> {
    if !dir.is_dir() {
        return Err(format!("seed dir not found: {}", dir.display()));
    }
    let mut entries: Vec<PathBuf> = Vec::new();
    collect_files(dir, &mut entries)?;
    let mut loaded = 0usize;
    for path in entries {
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
        // <db>/<coll>.bson|.json  or  <coll>.bson|.json
        let coll = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("coll")
            .to_string();
        let db = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "seed".to_string());
        // If parent == seed dir name itself, fallback to "seed"
        let db = if db == dir.file_name().and_then(|s| s.to_str()).unwrap_or("") {
            "seed".to_string()
        } else {
            db
        };
        let docs = match ext {
            "bson" => load_bson_file(&path)?,
            "json" => load_json_file(&path)?,
            _ => continue,
        };
        if docs.is_empty() {
            continue;
        }
        let n = engine
            .insert_documents(&db, &coll, docs)
            .map_err(|e| format!("seed {}.{} from {}: {}", db, coll, path.display(), e))?;
        loaded += n;
    }
    Ok(loaded)
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    collect_files_inner(dir, out, 0)
}

fn collect_files_inner(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) -> Result<(), String> {
    if depth > 8 {
        return Err(format!(
            "seed dir nests deeper than 8 levels at {}",
            dir.display()
        ));
    }
    let rd = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot read seed dir {}: {}", dir.display(), e))?;
    for e in rd {
        let e = e.map_err(|e| format!("cannot read seed dir {}: {}", dir.display(), e))?;
        let p = e.path();
        let md = e
            .metadata()
            .map_err(|e| format!("cannot stat {}: {}", p.display(), e))?;
        if md.file_type().is_symlink() {
            continue;
        }
        if md.is_dir() {
            collect_files_inner(&p, out, depth + 1)?;
        } else {
            out.push(p);
        }
    }
    Ok(())
}

fn load_bson_file(path: &Path) -> Result<Vec<Document>, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("cannot stat seed file {}: {}", path.display(), e))?;
    if meta.len() > 100_000_000 {
        return Err(format!(
            "seed file {} exceeds the 100MB limit",
            path.display()
        ));
    }
    let data = std::fs::read(path)
        .map_err(|e| format!("cannot read seed file {}: {}", path.display(), e))?;
    let mut out = Vec::new();
    let mut off = 0usize;
    while off < data.len() {
        if off + 4 > data.len() {
            return Err(format!(
                "truncated BSON length in {} at offset {}",
                path.display(),
                off
            ));
        }
        let len = i32::from_le_bytes(data[off..off + 4].try_into().unwrap()) as usize;
        if len < 5 || off + len > data.len() {
            return Err(format!(
                "invalid BSON document length {} in {} at offset {}",
                len,
                path.display(),
                off
            ));
        }
        let doc = bson::from_slice::<Document>(&data[off..off + len]).map_err(|e| {
            format!(
                "invalid BSON document in {} at offset {}: {}",
                path.display(),
                off,
                e
            )
        })?;
        out.push(doc);
        off += len;
    }
    Ok(out)
}

fn parse_json_doc(text: &str) -> Result<Document, String> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    match json_to_bson_ext(&v) {
        Some(Bson::Document(d)) => Ok(d),
        Some(_) => Err("expected a JSON object".to_string()),
        None => Err("unsupported JSON value".to_string()),
    }
}

fn json_to_bson_ext(v: &serde_json::Value) -> Option<Bson> {
    match v {
        serde_json::Value::Object(map) => {
            if map.len() == 1 {
                if let Some(serde_json::Value::String(oid)) = map.get("$oid") {
                    return bson::oid::ObjectId::parse_str(oid).ok().map(Bson::ObjectId);
                }
                if let Some(serde_json::Value::String(d)) = map.get("$date") {
                    if let Ok(dt) = bson::datetime::DateTime::parse_rfc3339_str(d) {
                        return Some(Bson::DateTime(dt));
                    }
                }
                if let Some(n) = map.get("$numberLong") {
                    if let Some(s) = n.as_str() {
                        return s.parse::<i64>().ok().map(Bson::Int64);
                    }
                    if let Some(i) = n.as_i64() {
                        return Some(Bson::Int64(i));
                    }
                }
                if let Some(n) = map.get("$numberDouble") {
                    if let Some(s) = n.as_str() {
                        return s.parse::<f64>().ok().map(Bson::Double);
                    }
                    if let Some(f) = n.as_f64() {
                        return Some(Bson::Double(f));
                    }
                }
                if let Some(n) = map.get("$numberDecimal") {
                    use std::str::FromStr;
                    if let Some(s) = n.as_str() {
                        return bson::Decimal128::from_str(s).ok().map(Bson::Decimal128);
                    }
                }
                if let Some(binary) = map.get("$binary") {
                    if let Some(bmap) = binary.as_object() {
                        if let (
                            Some(serde_json::Value::String(b64)),
                            Some(serde_json::Value::String(sub)),
                        ) = (bmap.get("base64"), bmap.get("subType"))
                        {
                            use base64::{engine::general_purpose::STANDARD as B64, Engine};
                            if let Ok(bytes) = B64.decode(b64) {
                                let subtype_byte = if sub == "04" { 4u8 } else { 0u8 };
                                return Some(Bson::Binary(bson::Binary {
                                    subtype: subtype_byte.into(),
                                    bytes,
                                }));
                            }
                        }
                    }
                }
                if let Some(r) = map.get("$regex") {
                    if let Some(pat) = r.as_str() {
                        return Some(Bson::RegularExpression(bson::Regex {
                            pattern: pat.to_string(),
                            options: "".to_string(),
                        }));
                    }
                }
            }
            let mut doc = bson::Document::new();
            for (k, val) in map {
                doc.insert(k, json_to_bson_ext(val)?);
            }
            Some(Bson::Document(doc))
        }
        serde_json::Value::Array(arr) => {
            let mut out = Vec::new();
            for v in arr {
                out.push(json_to_bson_ext(v)?);
            }
            Some(Bson::Array(out))
        }
        serde_json::Value::String(s) => Some(Bson::String(s.clone())),
        serde_json::Value::Bool(b) => Some(Bson::Boolean(*b)),
        serde_json::Value::Null => Some(Bson::Null),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(Bson::Int64(i))
            } else {
                n.as_f64().map(Bson::Double)
            }
        }
    }
}

fn load_json_file(path: &Path) -> Result<Vec<Document>, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("cannot stat seed file {}: {}", path.display(), e))?;
    if meta.len() > 100_000_000 {
        return Err(format!(
            "seed file {} exceeds the 100MB limit",
            path.display()
        ));
    }
    let txt = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read seed file {}: {}", path.display(), e))?;
    // One Extended-JSON document per line (mongodump) or a pretty-printed
    // single object. Any other shape is a startup error, never a silent skip.
    let mut out = Vec::new();
    for (idx, line) in txt.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match parse_json_doc(line) {
            Ok(doc) => out.push(doc),
            Err(_) => {
                // Not line-delimited: try the whole file as one object.
                match parse_json_doc(txt.trim()) {
                    Ok(doc) => return Ok(vec![doc]),
                    Err(e) => {
                        return Err(format!(
                            "invalid JSON in {} at line {}: {}",
                            path.display(),
                            idx + 1,
                            e
                        ))
                    }
                }
            }
        }
    }
    if out.is_empty() && !txt.trim().is_empty() {
        let doc = parse_json_doc(txt.trim())
            .map_err(|e| format!("invalid JSON in {}: {}", path.display(), e))?;
        out.push(doc);
    }
    Ok(out)
}

async fn cmd_fork(args: ForkArgs) {
    if let Err(e) = validate_db_name(&args.source) {
        eprintln!("fork failed: invalid source database name: {e}");
        std::process::exit(2);
    }
    if let Err(e) = validate_db_name(&args.target) {
        eprintln!("fork failed: invalid target database name: {e}");
        std::process::exit(2);
    }
    let ttl_ms = if args.ttl.trim().is_empty() {
        None
    } else {
        match parse_ttl(&args.ttl) {
            Some(ttl) => Some(ttl),
            None => {
                eprintln!("fork failed: cannot parse positive --ttl {}", args.ttl);
                std::process::exit(2);
            }
        }
    };
    let client = client_from_uri(&args.uri, "fork").await;
    let mut cmd = doc! { "forkDatabase": &args.source, "as": &args.target };
    if let Some(d) = ttl_ms {
        cmd.insert("ttlMillis", d.as_millis() as i64);
    }
    let res = client.database("admin").run_command(cmd, None).await;
    match res {
        Ok(docv) => println!("{}", docv),
        Err(e) => {
            eprintln!("fork failed: {}", e);
            std::process::exit(1);
        }
    }
}

async fn cmd_drop(args: DropArgs) {
    let client = client_from_uri(&args.uri, "drop").await;
    let res = client
        .database(&args.db_name)
        .run_command(doc! { "dropDatabase": 1 }, None)
        .await;
    match res {
        Ok(docv) => println!("{}", docv),
        Err(e) => {
            eprintln!("drop failed: {}", e);
            std::process::exit(1);
        }
    }
}

/// PGX parity: `pgx branch <template> <name>` — fork + TTL + print URL as last line so
/// `DATABASE_URL="$(mgx branch myapp agent-1 | tail -1)"` works like PGX.
async fn cmd_branch(args: BranchArgs) {
    if let Err(e) = validate_db_name(&args.template) {
        eprintln!("branch failed: invalid template database name: {e}");
        std::process::exit(2);
    }
    if let Err(e) = validate_db_name(&args.name) {
        eprintln!("branch failed: invalid branch database name: {e}");
        std::process::exit(2);
    }
    let ttl = match parse_ttl(&args.ttl) {
        Some(ttl) => ttl,
        None => {
            eprintln!(
                "branch failed: --ttl must be a positive duration (got '{}')",
                args.ttl
            );
            std::process::exit(2);
        }
    };
    let uri = match uri_with_database(&args.uri, &args.name) {
        Ok(uri) => uri,
        Err(e) => {
            eprintln!("branch failed: {e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = mongodb::options::ClientOptions::parse(&uri).await {
        eprintln!("branch failed: generated invalid MongoDB URI: {e}");
        std::process::exit(2);
    }
    let client = client_from_uri(&args.uri, "branch").await;
    let mut cmd = doc! { "forkDatabase": &args.template, "as": &args.name };
    cmd.insert("ttlMillis", ttl.as_millis() as i64);
    let res = client.database("admin").run_command(cmd, None).await;
    match res {
        Ok(_) => {
            if args.json {
                let result = serde_json::json!({
                    "template": args.template,
                    "database": args.name,
                    "uri": uri,
                    "ttl": args.ttl,
                });
                println!("{}", serde_json::to_string(&result).unwrap_or_default());
            } else {
                // Last line is the URL (machine-readable, PGX convention).
                println!("{}", uri);
            }
        }
        Err(e) => {
            eprintln!("branch failed: {}", e);
            std::process::exit(1);
        }
    }
}

/// PGX parity: `pgx ls` — list databases with TTL and size. `--json` for agents.
async fn cmd_ls(args: LsArgs) {
    let client = client_from_uri(&args.uri, "ls").await;
    let res = client
        .database("admin")
        .run_command(doc! { "listDatabases": 1 }, None)
        .await;
    if args.status {
        let st = client
            .database("admin")
            .run_command(doc! { "runtimeStatus": 1 }, None)
            .await;
        match st {
            Ok(docv) => {
                let bson_val = bson::to_bson(&docv).unwrap_or(bson::Bson::Null);
                if args.json {
                    println!("{}", serde_json::to_string(&bson_val).unwrap_or_default());
                } else {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&bson_val).unwrap_or_default()
                    );
                }
            }
            Err(e) => {
                eprintln!("ls --status failed: {}", e);
                std::process::exit(1);
            }
        }
        return;
    }
    match res {
        Ok(docv) => {
            if args.json {
                // Dump raw server reply as JSON (best-effort machine-readable).
                let bson_val = bson::to_bson(&docv).unwrap_or(bson::Bson::Null);
                let json = serde_json::to_string(&bson_val).unwrap_or_default();
                println!("{}", json);
            } else {
                // Human table: name, collections estimate from listForks, TTL if present.
                let forks = client
                    .database("admin")
                    .run_command(doc! { "listForks": 1 }, None)
                    .await
                    .unwrap_or(doc! { "forks": Bson::Array(vec![]) });
                println!(
                    "{:<24} {:>10} {:>10} {:>12} {:>8}",
                    "DATABASE", "COLLECTIONS", "DOCUMENTS", "BYTES", "TTL_S"
                );
                if let Some(Bson::Array(arr)) = forks.get("forks") {
                    for item in arr {
                        if let Bson::Document(d) = item {
                            let name = d.get_str("name").unwrap_or("?");
                            let colls = d.get("collections").and_then(|v| v.as_i32()).unwrap_or(0);
                            let docs = d.get("documents").and_then(|v| v.as_i64()).unwrap_or(0);
                            let bytes = d
                                .get("estimatedBytes")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(0);
                            let ttl = d
                                .get("ttlSecsRemaining")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(-1);
                            println!(
                                "{:<24} {:>10} {:>10} {:>12} {:>8}",
                                name, colls, docs, bytes, ttl
                            );
                        }
                    }
                }
            }
        }
        Err(e) => {
            eprintln!("ls failed: {}", e);
            std::process::exit(1);
        }
    }
}

/// PGX parity: `pgx url <db>` — print connection URL as single line.
async fn cmd_url(args: UrlArgs) {
    match uri_with_database(&args.uri, &args.db_name) {
        Ok(uri) => println!("{uri}"),
        Err(e) => {
            eprintln!("url failed: {e}");
            std::process::exit(2);
        }
    }
}

async fn cmd_bench(args: BenchArgs) {
    let engine = Engine::new();
    let total = args.docs;
    let batch = 5_000usize;
    let mut inserted = 0usize;
    let t0 = std::time::Instant::now();
    while inserted < total {
        let n = batch.min(total - inserted);
        let mut docs = Vec::with_capacity(n);
        for i in 0..n {
            docs.push(doc! { "i": (inserted + i) as i64, "v": format!("doc-{}", inserted + i) });
        }
        engine
            .insert_documents("bench_db", "items", docs)
            .expect("insert");
        inserted += n;
    }
    let insert_ms = t0.elapsed().as_millis();
    println!("insert {} docs in {}ms", total, insert_ms);

    let times = engine.bench_fork_latency("bench_db", args.trials);
    if times.is_empty() {
        return;
    }
    let p50 = times[times.len() / 2];
    let p99 = times[(times.len() as f64 * 0.99) as usize].min(times[times.len() - 1]);
    println!("fork p50={}µs p99={}µs (trials={})", p50, p99, times.len());
    let count = engine.count_documents("bench_db", "items").unwrap_or(0);
    println!("bench_db.items count={} (expected {})", count, total);
}

#[cfg(test)]
mod cli_contract_tests {
    use super::{parse_ttl, uri_with_database};
    use std::time::Duration;

    #[test]
    fn database_uri_replaces_path_and_preserves_options() {
        assert_eq!(
            uri_with_database(
                "mongodb://user:pass@localhost:27017/template?authSource=admin&directConnection=true",
                "agent-1"
            )
            .unwrap(),
            "mongodb://user:pass@localhost:27017/agent-1?authSource=admin&directConnection=true"
        );
        assert_eq!(
            uri_with_database("mongodb://localhost:27017/?retryWrites=false", "agent_2").unwrap(),
            "mongodb://localhost:27017/agent_2?retryWrites=false"
        );
        assert_eq!(
            uri_with_database("mongodb+srv://cluster.example.com", "agent3").unwrap(),
            "mongodb+srv://cluster.example.com/agent3"
        );
    }

    #[test]
    fn database_uri_rejects_ambiguous_or_invalid_inputs() {
        assert!(uri_with_database("http://localhost", "branch").is_err());
        assert!(uri_with_database("mongodb:///branch", "target").is_err());
        assert!(uri_with_database("mongodb://localhost/a/b", "target").is_err());
        assert!(uri_with_database("mongodb://localhost", "a.b").is_err());
    }

    #[test]
    fn ttl_parser_rejects_zero_overflow_and_unrepresentable_milliseconds() {
        assert_eq!(parse_ttl("2h"), Some(Duration::from_secs(7200)));
        assert_eq!(parse_ttl(""), None);
        assert_eq!(parse_ttl("0s"), None);
        assert_eq!(parse_ttl("18446744073709551615d"), None);
        assert_eq!(parse_ttl("9223372036854776s"), None);
    }
}
