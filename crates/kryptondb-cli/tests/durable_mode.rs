//! The default is in memory: a server started with no flags writes nothing
//! to disk, and a restart clears databases and branches.
//!
//! The durable mode is the supported opt-in: `--data-dir <path>` keeps a
//! store and restores it on the next start. `kryptondb reset --data-dir`
//! removes that store; with no path it says there is nothing to remove.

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
    fn start_in(dir: &Path, args: &[&str]) -> Self {
        let mut child = Command::new(BIN)
            .arg("run")
            .args(["--port", "0", "--no-socket"])
            .args(args)
            .current_dir(dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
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

    fn stop(mut self) {
        // A clean stop: the shutdown writes a checkpoint, so the next start
        // is a restore. Windows has no SIGTERM to send, and a process killed
        // outright never reaches the shutdown path, so the store is only
        // asked for what it promises: the buffered level reaches the
        // operating system within COMMIT_INTERVAL_MS of the acknowledgement,
        // and the flusher ticks once per interval, so waiting out three
        // intervals leaves the write on the disk before the kill.
        #[cfg(unix)]
        unsafe {
            libc::kill(self.child.id() as i32, libc::SIGTERM);
        }
        #[cfg(not(unix))]
        {
            std::thread::sleep(Duration::from_millis(
                kryptondb_storage::COMMIT_INTERVAL_MS * 3,
            ));
            let _ = self.child.kill();
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if self.child.try_wait().expect("try_wait").is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        panic!("kryptondb did not exit after the stop signal");
    }
}

fn project(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kryptondb-default-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

async fn insert_one(server: &Server, value: i32) {
    let client = Client::with_uri_str(server.uri()).await.expect("client");
    client
        .database("app")
        .collection::<bson::Document>("items")
        .insert_one(doc! { "_id": value, "v": value })
        .await
        .expect("insert");
}

async fn count(server: &Server) -> i64 {
    let client = Client::with_uri_str(server.uri()).await.expect("client");
    client
        .database("app")
        .collection::<bson::Document>("items")
        .count_documents(doc! {})
        .await
        .expect("count") as i64
}

fn run_in(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(BIN)
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run kryptondb")
}

#[tokio::test]
async fn the_default_mode_is_in_memory_and_a_restart_clears_it() {
    let dir = project("memory");
    let server = Server::start_in(&dir, &[]);
    insert_one(&server, 7).await;
    server.stop();
    assert!(
        !dir.join(".kryptondb").exists(),
        "the default mode created a store"
    );

    let server = Server::start_in(&dir, &[]);
    assert_eq!(count(&server).await, 0, "the default mode kept data");
    server.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_data_dir_store_survives_a_restart() {
    let dir = project("restart");
    let store = dir.join(".kryptondb").join("data");
    let store_text = store.to_str().unwrap().to_string();
    let args = ["--data-dir", store_text.as_str()];

    let server = Server::start_in(&dir, &args);
    insert_one(&server, 1).await;
    server.stop();

    assert!(store.is_dir(), "the store was not created");
    assert!(
        store.join("kryptondb.store").is_file(),
        "the store carries no format marker"
    );

    let server = Server::start_in(&dir, &args);
    assert_eq!(
        count(&server).await,
        1,
        "the restart did not restore the write"
    );
    server.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_explicit_data_dir_is_the_store() {
    let dir = project("explicit");
    let store = dir.join("somewhere").join("store");
    let store_text = store.to_str().unwrap().to_string();
    let server = Server::start_in(&dir, &["--data-dir", &store_text]);
    insert_one(&server, 3).await;
    server.stop();
    assert!(store.join("kryptondb.store").is_file());
    assert!(
        !dir.join(".kryptondb").exists(),
        "an explicit store left another one behind"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reset_removes_the_store_it_is_pointed_at_and_keeps_the_agent_config() {
    let dir = project("reset");
    let agent = dir.join(".kryptondb").join("agent.json");
    std::fs::create_dir_all(agent.parent().unwrap()).unwrap();
    std::fs::write(&agent, "{\"template\":\"app\"}\n").unwrap();
    let store = dir.join(".kryptondb").join("data");
    std::fs::create_dir_all(store.join("app")).unwrap();
    let store_text = store.to_str().unwrap().to_string();

    let out = run_in(&dir, &["reset", "--data-dir", &store_text]);
    assert!(out.status.success(), "reset failed: {out:?}");
    assert!(!store.exists(), "reset left the store in place");
    assert!(agent.is_file(), "reset removed the agent surface's config");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reset_with_no_path_says_there_is_no_store() {
    let dir = project("no-store");
    let out = run_in(&dir, &["reset"]);
    assert!(out.status.success(), "reset failed: {out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("in memory") && stdout.contains("no store"),
        "the message does not say the server is in memory: {stdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reset_refuses_while_a_server_holds_the_store() {
    let dir = project("held");
    let store = dir.join("store");
    let store_text = store.to_str().unwrap().to_string();
    let args = ["--data-dir", store_text.as_str()];
    let server = Server::start_in(&dir, &args);
    let out = run_in(&dir, &["reset", "--data-dir", &store_text]);
    assert_eq!(out.status.code(), Some(2), "reset did not refuse: {out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("in use"),
        "the refusal does not say the store is in use: {stderr}"
    );
    assert!(
        stderr.contains("SIGTERM") || stderr.contains("Ctrl-C"),
        "the refusal does not say how to stop the server: {stderr}"
    );
    assert!(store.is_dir(), "reset removed a held store");
    server.stop();
    // And once the server is gone, the same command succeeds.
    let out = run_in(&dir, &["reset", "--data-dir", &store_text]);
    assert!(out.status.success(), "reset after the stop failed: {out:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_store_from_an_earlier_format_is_refused_with_a_message() {
    let dir = project("earlier");
    let store = dir.join(".kryptondb").join("data");
    let old = store.join("app");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("wal"), b"an older layout").unwrap();
    let store_text = store.to_str().unwrap().to_string();

    let mut child = Command::new(BIN)
        .args([
            "run",
            "--port",
            "0",
            "--no-socket",
            "--data-dir",
            &store_text,
        ])
        .current_dir(&dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn kryptondb");
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "the server started on an older store"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        use std::io::Read;
        let _ = pipe.read_to_string(&mut stderr);
    }
    assert_eq!(status.code(), Some(2), "stderr: {stderr}");
    assert!(
        stderr.contains("earlier KryptonDB") && stderr.contains("kryptondb reset --data-dir"),
        "the refusal is not clear: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
