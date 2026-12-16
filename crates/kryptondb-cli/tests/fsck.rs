//! `kryptondb fsck` against the real binary and a real durable store.
//!
//! The contract: a store the server wrote is healthy (exit 0), a store
//! whose checkpoint cannot be read back is not (exit 1), and a
//! directory that cannot be verified at all is a usage-class failure
//! (exit 2). Nothing fsck does changes a byte of the store.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use bson::doc;
use mongodb::Client;

const BIN: &str = env!("CARGO_BIN_EXE_kryptondb");

struct Server {
    child: Child,
    port: u16,
}

impl Server {
    fn start(args: &[&str]) -> Self {
        let mut child = Command::new(BIN)
            .arg("run")
            .args(["--port", "0", "--no-socket"])
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn kryptondb");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut port = 0u16;
        let mut ready = false;
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    if let Some(rest) = line.split("mongodb://127.0.0.1:").nth(1) {
                        port = rest
                            .split_whitespace()
                            .next()
                            .and_then(|p| p.parse().ok())
                            .unwrap_or(0);
                    }
                    if line.starts_with("ready") {
                        ready = true;
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(status) = child.try_wait().expect("try_wait") {
                        panic!("kryptondb exited before reporting readiness: {status}");
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("kryptondb stdout closed early")
                }
            }
        }
        assert!(ready, "kryptondb never printed a readiness line");
        assert!(
            port > 0,
            "the readiness line did not contain the bound port"
        );
        Self { child, port }
    }

    fn uri(&self) -> String {
        format!(
            "mongodb://127.0.0.1:{}/?serverSelectionTimeoutMS=3000",
            self.port
        )
    }

    fn stop(&mut self) {
        #[cfg(unix)]
        {
            // SAFETY: pid belongs to the child we spawned and has not been reaped.
            unsafe {
                libc::kill(self.child.id() as i32, libc::SIGTERM);
            }
        }
        #[cfg(not(unix))]
        self.child.kill().expect("kill");
        let _ = self.child.wait();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn data_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kryptondb-fsck-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn fsck(args: &[&str]) -> std::process::Output {
    Command::new(BIN)
        .arg("fsck")
        .args(args)
        .output()
        .expect("run kryptondb fsck")
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

/// A durable store with real data in it, left by a clean shutdown.
fn durable_store(name: &str) -> PathBuf {
    let dir = data_dir(name);
    let mut server = Server::start(&["--data-dir", dir.to_str().unwrap(), "--durability", "fsync"]);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let client = Client::with_uri_str(server.uri()).await.expect("client");
        let items = client.database("app").collection::<bson::Document>("items");
        for i in 0..25 {
            items
                .insert_one(doc! { "_id": i, "n": i % 7 })
                .await
                .expect("insert");
        }
    });
    server.stop();
    ensure_checkpoint(&dir);
    dir
}

/// Ensure the store holds an on-disk checkpoint.
///
/// On Unix `Server::stop` sends `SIGTERM` and graceful shutdown writes the
/// checkpoint. Windows has no `SIGTERM`, so `Server::stop` kills the server
/// and its fsynced writes stay in the WAL; replaying and checkpointing that
/// store produces the same v3 checkpoint file for `kryptondb fsck` to check.
fn ensure_checkpoint(store: &Path) {
    let mut checkpoints = Vec::new();
    collect_checkpoints(store, &mut checkpoints);
    if !checkpoints.is_empty() {
        return;
    }
    let log = std::sync::Arc::new(
        kryptondb_storage::FileLog::open(store, kryptondb_storage::Durability::Fsync)
            .expect("open durable log"),
    );
    let mut engine = kryptondb_core::Engine::new();
    engine.set_log(Some(log.clone()));
    engine.set_storage(Some(std::sync::Arc::new(
        kryptondb_storage::FileStorage::new(store.to_path_buf(), log),
    )));
    kryptondb_storage::recover_into(store, &engine).expect("recover server store");
    engine.checkpoint_all().expect("checkpoint recovered store");
}

/// A byte inside the newest checkpoint file of some database.
fn flip_a_checkpoint_byte(store: &Path) {
    let mut checkpoints: Vec<PathBuf> = Vec::new();
    collect_checkpoints(store, &mut checkpoints);
    let target = checkpoints
        .into_iter()
        .max_by_key(|path| path.metadata().expect("stat").len())
        .expect("a store with data has a checkpoint");
    let mut bytes = std::fs::read(&target).expect("read the checkpoint");
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0xff;
    std::fs::write(&target, bytes).expect("write the corrupted checkpoint");
}

fn collect_checkpoints(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_checkpoints(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("ckpt") {
            out.push(path);
        }
    }
}

#[test]
fn a_store_the_server_wrote_is_healthy() {
    let store = durable_store("healthy");

    let output = fsck(&["--data-dir", store.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("no integrity errors"),
        "{}",
        stdout(&output)
    );
    // The report is stdout's product; nothing else rides on it.
    assert!(
        !stdout(&output).contains("WARNING"),
        "logs never go to stdout: {}",
        stdout(&output)
    );

    // The JSON report parses and says the same thing.
    let output = fsck(&["--data-dir", store.to_str().unwrap(), "--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let report: serde_json::Value =
        serde_json::from_str(stdout(&output).trim()).expect("valid JSON");
    assert_eq!(report["healthy"], serde_json::json!(true));
    assert_eq!(report["errorCount"], serde_json::json!(0));
    assert_eq!(report["storeVersion"], serde_json::json!(3));
    let databases = report["databases"].as_array().expect("databases");
    assert!(
        databases.iter().any(|db| db["name"] == "app"),
        "the store's databases are named: {report}"
    );

    std::fs::remove_dir_all(&store).expect("clean up");
}

#[test]
fn a_corrupted_checkpoint_is_reported_and_exits_nonzero() {
    let store = durable_store("corrupt");
    flip_a_checkpoint_byte(&store);

    let output = fsck(&["--data-dir", store.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1), "{}", stdout(&output));
    assert!(
        stdout(&output).contains("integrity error"),
        "{}",
        stdout(&output)
    );

    let output = fsck(&["--data-dir", store.to_str().unwrap(), "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value =
        serde_json::from_str(stdout(&output).trim()).expect("valid JSON");
    assert_eq!(report["healthy"], serde_json::json!(false));
    assert!(
        report["errorCount"].as_u64().expect("count") >= 1,
        "{report}"
    );
    assert!(
        !report["errors"].as_array().expect("errors").is_empty(),
        "{report}"
    );

    std::fs::remove_dir_all(&store).expect("clean up");
}

#[test]
fn a_directory_that_cannot_be_verified_exits_two() {
    let missing = data_dir("missing");
    let output = fsck(&["--data-dir", missing.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("cannot verify"),
        "{}",
        stderr(&output)
    );
}
