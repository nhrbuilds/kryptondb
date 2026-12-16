//! Start the database server and load optional seed or store state.

use std::io::Write;
use std::path::Path;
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
    // The store holds everything the server writes. Without `--data-dir`
    // there is none, and the server keeps it all in the heap.
    let store = args
        .data_dir
        .as_deref()
        .map(|dir| std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf()));
    let mut durable = false;
    let mut restored = 0usize;
    // Held for the life of the process: a second server pointed at the same
    // store is refused instead of writing over the first one's files.
    let mut store_lock: Option<std::fs::File> = None;
    if let Some(store) = store.as_deref() {
        durable = true;
        let Some(durability) = kryptondb_storage::Durability::parse(&args.durability) else {
            eprintln!(
                "kryptondb: --durability must be 'buffered' or 'fsync' (got '{}')",
                args.durability
            );
            std::process::exit(2);
        };
        // The store's format FIRST: a directory this build cannot read is
        // refused before anything of it is opened.
        if let Err(e) = kryptondb_storage::version::open(store) {
            eprintln!(
                "kryptondb: cannot use the store at {}: {}",
                store.display(),
                e
            );
            std::process::exit(2);
        }
        store_lock = match lock_store(store) {
            Some(lock) => Some(lock),
            None => std::process::exit(2),
        };
        let log = match kryptondb_storage::FileLog::open(store, durability) {
            Ok(log) => Arc::new(log),
            Err(e) => {
                eprintln!(
                    "kryptondb: cannot open the durable log at {}: {}",
                    store.display(),
                    e
                );
                std::process::exit(2);
            }
        };
        // The log and the storage are attached BEFORE the restore: a
        // branch whose deadline passed while the server was down is dropped
        // during the restart, and a drop is written down like any other.
        engine.set_log(Some(log.clone()));
        engine.set_storage(Some(Arc::new(kryptondb_storage::FileStorage::new(
            store.to_path_buf(),
            log.clone(),
        ))));
        // Restore what the log holds BEFORE the engine starts serving: a
        // server that came up with a half-restored database would be
        // worse than one that refused to start.
        let report = match kryptondb_storage::recover_into(store, &engine) {
            Ok(report) => report,
            Err(e) => {
                eprintln!(
                    "kryptondb: cannot restore the durable log at {}: {}",
                    store.display(),
                    e
                );
                std::process::exit(2);
            }
        };
        restored = report.documents;
        if report.torn > 0 {
            // A torn tail means a crash during a write. The records
            // before it are intact; the ones after it never existed.
            eprintln!(
                "kryptondb: {} log(s) had an unfinished write; the records before it were restored",
                report.torn
            );
        }
        println!(
            "kryptondb: store {} (durable, {}): restored {} document(s) and {} branch deadline(s)",
            store.display(),
            args.durability,
            report.documents,
            report.ttls
        );
        if !report.expired.is_empty() {
            eprintln!(
                "kryptondb: {} branch(es) expired while the server was down: {:?}",
                report.expired.len(),
                report.expired
            );
        }
    } else {
        println!(
            "kryptondb: in-memory mode (the default): nothing is written to disk, and a restart clears databases and branches. --data-dir keeps a store instead"
        );
    }
    let engine = Arc::new(engine);
    // The checkpoint timer: mongod's checkpoint runs about every 60 s
    // (probed), and kryptondb's does the same. The in-memory mode has no
    // checkpoint to write, so it has no timer.
    if durable {
        let weak = Arc::downgrade(&engine);
        std::thread::Builder::new()
            .name("kryptondb-checkpoint".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let mut failures: u64 = 0;
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(60));
                    let Some(engine) = weak.upgrade() else {
                        return;
                    };
                    match engine.checkpoint_all() {
                        Ok(_) => {
                            if failures > 0 {
                                // The recovery is worth one line: it tells the
                                // operator the store came back on its own.
                                tracing::info!(
                                    consecutive_failures = failures,
                                    "the periodic checkpoint recovered"
                                );
                                eprintln!(
                                    "kryptondb: the periodic checkpoint recovered after {failures} failure(s)"
                                );
                            }
                            failures = 0;
                        }
                        Err(e) => {
                            // A checkpoint that cannot be written does not stop
                            // the writes: the log still holds every
                            // acknowledged one, and the recovery replays it on
                            // the next start. Killing the server from this
                            // timer would turn a degraded checkpoint into an
                            // outage for every agent connected, so the error
                            // is reported and the server keeps serving. If the
                            // store itself is broken, the log's own health
                            // check refuses later writes; the timer stays out
                            // of the way.
                            failures += 1;
                            tracing::error!(
                                consecutive_failures = failures,
                                error = %e,
                                "the periodic checkpoint failed; the server keeps serving and the write-ahead log still holds every acknowledged write"
                            );
                            eprintln!(
                                "kryptondb: WARNING: the periodic checkpoint failed ({failures} consecutive): {e}; \
                                 the server keeps serving, and its writes remain in the log"
                            );
                        }
                    }
                }
            })
            .expect("the checkpoint thread starts");
    }
    if let Some(seed_dir) = args.seed.as_deref() {
        // A restart restores the store; loading the seed again would ask
        // for every document a second time.
        if durable && restored > 0 {
            println!(
                "kryptondb: the store already holds data; --seed {:?} skipped",
                seed_dir.display().to_string()
            );
        } else {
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
    }
    // Seal the templates the operator named: their contents can no longer
    // be changed, so one agent cannot corrupt the base every future branch
    // inherits. Sealing happens AFTER the seed is loaded, so a template
    // can be seeded and then sealed.
    for db in &args.seal_template {
        // A seal that cannot be written down is a template that becomes
        // writable after a restart: the operator named it, so refusing to
        // start is the honest answer.
        match engine.seal_database(db) {
            Ok(true) => {}
            Ok(false) => {
                eprintln!(
                    "kryptondb: cannot seal '{}': no such database (seed it first?)",
                    db
                );
                std::process::exit(2);
            }
            Err(e) => {
                eprintln!("kryptondb: cannot seal '{}': {}", db, e);
                std::process::exit(2);
            }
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
    // The explain document names the server it ran on (probed 9.0.9).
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
    // The lock goes with the process; release it only now, so a reset
    // racing the shutdown still finds the store held.
    drop(store_lock.take());
}

/// Take the store's exclusive lock, or refuse to start.
fn lock_store(store: &Path) -> Option<std::fs::File> {
    let path = store.join(kryptondb_storage::version::LOCK_FILE);
    let mut file = match std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)
    {
        Ok(file) => file,
        Err(e) => {
            eprintln!("kryptondb: cannot open {}: {}", path.display(), e);
            return None;
        }
    };
    if file.try_lock().is_err() {
        eprintln!(
            "kryptondb: the store at {} is in use by another kryptondb process; \
             stop it first, or name another one with --data-dir",
            store.display()
        );
        return None;
    }
    // The pid, so `kryptondb reset` can name the server that holds the store.
    let _ = file.set_len(0);
    let _ = write!(file, "{}", std::process::id());
    let _ = file.flush();
    Some(file)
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
