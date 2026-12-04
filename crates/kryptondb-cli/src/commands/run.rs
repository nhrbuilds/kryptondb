//! Start the database server and load optional seed or WAL state.

use std::sync::Arc;

use kryptondb_core::Engine;
use kryptondb_server::{Server, ServerOptions};

use crate::cli::RunArgs;
use crate::seed::seed_from_dir;
use crate::signals::ShutdownSignals;

pub(super) async fn run(args: RunArgs) {
    if let Err(e) = validate_run_args(&args) {
        eprintln!("KryptonDB: {}", e);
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
        let Some(durability) = kryptondb_storage::Durability::parse(&args.durability) else {
            eprintln!(
                "kryptondb: --durability must be 'buffered' or 'fsync' (got '{}')",
                args.durability
            );
            std::process::exit(2);
        };
        let log = match kryptondb_storage::FileLog::open(data_dir, durability) {
            Ok(log) => Arc::new(log),
            Err(e) => {
                eprintln!(
                    "kryptondb: cannot open the durable log at {}: {}",
                    data_dir.display(),
                    e
                );
                std::process::exit(2);
            }
        };
        // Restore what the log holds BEFORE the engine starts serving: a
        // server that came up with a half-restored database would be
        // worse than one that refused to start.
        let report = match kryptondb_storage::recover_into(data_dir, &engine) {
            Ok(report) => report,
            Err(e) => {
                eprintln!(
                    "kryptondb: cannot restore the durable log at {}: {}",
                    data_dir.display(),
                    e
                );
                std::process::exit(2);
            }
        };
        engine.set_log(Some(log.clone()));
        // A checkpoint stores the whole database so old log entries can be removed.
        engine.set_storage(Some(Arc::new(kryptondb_storage::FileStorage::new(
            data_dir.to_path_buf(),
            log,
        ))));
        if report.torn > 0 {
            // A torn tail means a crash during a write. The records
            // before it are intact; the ones after it never existed.
            eprintln!(
                "kryptondb: {} log(s) had an unfinished write; the records before it were restored",
                report.torn
            );
        }
        println!(
            "kryptondb: durable mode ({}): restored {} document(s) from {}",
            args.durability,
            report.documents,
            data_dir.display()
        );
    }
    let engine = Arc::new(engine);
    // The checkpoint timer: mongod's checkpoint runs about every 60 s
    // (probed), and kryptondb's does the same. The disposable mode has no
    // checkpoint to write, so it has no timer.
    if durable {
        let weak = Arc::downgrade(&engine);
        std::thread::Builder::new()
            .name("kryptondb-checkpoint".into())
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
                eprintln!("KryptonDB: {}", e);
                std::process::exit(2);
            }
        }
    }
    // Seal the templates the operator named: their contents can no longer
    // be changed, so one agent cannot corrupt the base every future branch
    // inherits. Sealing happens AFTER the seed is loaded, so a template
    // can be seeded and then sealed.
    for db in &args.seal_template {
        if !engine.seal_database(db) {
            eprintln!(
                "kryptondb: cannot seal '{}': no such database (seed it first?)",
                db
            );
            std::process::exit(2);
        }
    }
    if !args.seal_template.is_empty() {
        println!(
            "kryptondb: sealed {} template database(s): {:?}",
            args.seal_template.len(),
            args.seal_template
        );
    }
    let ip: std::net::IpAddr = args.bind.parse().unwrap_or_else(|_| {
        eprintln!(
            "kryptondb: invalid --bind {} (expected an IP address)",
            args.bind
        );
        std::process::exit(2);
    });
    let addr = std::net::SocketAddr::new(ip, args.port);
    // The explain document names the server it ran on (probed 8.3.9).
    let host = std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".to_string());
    kryptondb_server::server_info::set_server_info(host, args.port);
    let socket_path = if args.no_socket {
        None
    } else {
        Some(
            args.socket
                .unwrap_or_else(kryptondb_server::default_socket_path),
        )
    };
    let opts = ServerOptions {
        max_connections: args.max_connections,
        // The queue of connections waiting for a permit is its own knob: it
        // absorbs the burst ABOVE the budget, so it does not shrink when the
        // budget does.
        connection_queue: kryptondb_server::ServerOptions::default().connection_queue,
        // A connection over the budget waits for a permit before it is
        // refused with a MongoDB-shaped error: a burst of branch creations
        // is a queue, not a failure.
        connection_wait: std::time::Duration::from_secs(5),
        // The per-branch connection cap: one agent's connection mix must
        // not take the whole process-wide budget.
        branch_max_connections: args.branch_max_connections,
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
            eprintln!("KryptonDB: cannot install signal handlers: {}", e);
            std::process::exit(1);
        }
    };
    let server = match Server::bind(engine, Some(addr), socket_path, opts) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("KryptonDB: {}", e);
            std::process::exit(1);
        }
    };
    println!("KryptonDB {}", env!("CARGO_PKG_VERSION"));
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
        eprintln!(
            "WARNING: no auth. 0.0.0.0 exposes kryptondb to the LAN. Use 127.0.0.1 for local development."
        );
    }
    #[cfg(windows)]
    println!("ready. Press Ctrl-C to exit.");
    #[cfg(not(windows))]
    println!("ready. Press Ctrl-C or send SIGTERM to exit.");
    server.serve(signals.recv()).await;
    println!("KryptonDB: shut down");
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
