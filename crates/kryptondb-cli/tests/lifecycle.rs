//! Process-level lifecycle tests against the real `kryptondb` binary.
//!
//! These cover the operator contract: a truthful readiness line with the actual
//! bound port, non-zero exit on bind/seed failure, no clobbering of a live
//! socket, stale-socket takeover, and SIGTERM cleanup.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
#[cfg(unix)]
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use bson::doc;

const BIN: &str = env!("CARGO_BIN_EXE_kryptondb");

struct Server {
    child: Child,
    port: u16,
    #[cfg(unix)]
    rx: Receiver<String>,
}

impl Server {
    fn start(extra: &[&str]) -> Self {
        let mut child = Command::new(BIN)
            .arg("run")
            // These tests are about the process and the branch surface, not
            // the store: with no --data-dir nothing is left on the disk.
            .args(extra)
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

        let deadline = Instant::now() + Duration::from_secs(15);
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
        assert!(port > 0, "readiness line did not contain the bound port");
        Self {
            child,
            port,
            #[cfg(unix)]
            rx,
        }
    }

    fn uri(&self) -> String {
        format!(
            "mongodb://127.0.0.1:{}/?serverSelectionTimeoutMS=3000",
            self.port
        )
    }

    #[cfg(unix)]
    fn terminate(&mut self) -> ExitStatus {
        // SAFETY: pid belongs to the child we spawned and has not been reaped.
        unsafe {
            libc::kill(self.child.id() as i32, libc::SIGTERM);
        }
        self.wait_for_exit(Duration::from_secs(10))
            .expect("kryptondb did not exit after SIGTERM")
    }

    #[cfg(not(unix))]
    fn terminate(&mut self) -> ExitStatus {
        self.child.kill().expect("kill");
        self.wait_for_exit(Duration::from_secs(10)).expect("exit")
    }

    fn wait_for_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                return Some(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    #[cfg(unix)]
    fn drain_output(&self) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(line) = self.rx.try_recv() {
            out.push(line);
        }
        out
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Run a command expected to fail and return (status, stderr). The watchdog
/// turns an accidental long-running server into a failure instead of a hang.
fn run_expecting_exit(args: &[&str], timeout: Duration) -> (ExitStatus, String) {
    let mut child = Command::new(BIN)
        .arg("run")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn kryptondb");
    let deadline = Instant::now() + timeout;
    while child.try_wait().expect("try_wait").is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("kryptondb did not exit; args={args:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().expect("output");
    (out.status, String::from_utf8_lossy(&out.stderr).to_string())
}

async fn smoke(uri: &str, tag: &str) {
    let client = mongodb::Client::with_uri_str(uri).await.expect("client");
    let db = client.database("lifecycle");
    db.run_command(doc! { "ping": 1 }).await.expect("ping");
    let coll = db.collection::<bson::Document>("c");
    coll.insert_one(doc! { "x": tag }).await.expect("insert");
    assert_eq!(
        coll.count_documents(doc! { "x": tag })
            .await
            .expect("count"),
        1
    );
}

#[tokio::test]
async fn ready_line_reports_real_port_and_server_serves() {
    let mut server = Server::start(&["--port", "0", "--no-socket"]);
    smoke(&server.uri(), "ready").await;
    server.terminate();
}

#[tokio::test]
async fn branch_plain_and_json_uris_connect_to_isolated_database_paths() {
    let mut server = Server::start(&["--port", "0", "--no-socket"]);
    let suffix = std::process::id();
    let template = format!("branch_template_{suffix}");
    let branch_a = format!("branch_a_{suffix}");
    let branch_b = format!("branch_b_{suffix}");
    let template_client = mongodb::Client::with_uri_str(server.uri())
        .await
        .expect("template client");
    template_client
        .database(&template)
        .collection::<bson::Document>("items")
        .insert_one(doc! { "_id": "fixture", "marker": "seed" })
        .await
        .expect("seed template");

    let plain = Command::new(BIN)
        .args([
            "branch",
            &template,
            &branch_a,
            "--ttl",
            "30s",
            "--uri",
            &server.uri(),
        ])
        .output()
        .expect("run plain branch");
    assert!(
        plain.status.success(),
        "branch failed: {}",
        String::from_utf8_lossy(&plain.stderr)
    );
    let plain_uri = String::from_utf8(plain.stdout)
        .expect("plain URI is UTF-8")
        .trim()
        .to_string();
    assert_eq!(
        plain_uri,
        format!(
            "mongodb://127.0.0.1:{}/{branch_a}?serverSelectionTimeoutMS=3000",
            server.port
        )
    );

    let json = Command::new(BIN)
        .args([
            "branch",
            &template,
            &branch_b,
            "--ttl",
            "30s",
            "--uri",
            &server.uri(),
            "--json",
        ])
        .output()
        .expect("run JSON branch");
    assert!(
        json.status.success(),
        "branch --json failed: {}",
        String::from_utf8_lossy(&json.stderr)
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&json.stdout).expect("valid branch JSON");
    let json_uri = metadata["uri"].as_str().expect("JSON URI");
    assert_eq!(metadata["template"], template);
    assert_eq!(metadata["database"], branch_b);
    assert_eq!(
        json_uri,
        format!(
            "mongodb://127.0.0.1:{}/{branch_b}?serverSelectionTimeoutMS=3000",
            server.port
        )
    );

    let client_a = mongodb::Client::with_uri_str(&plain_uri)
        .await
        .expect("client from plain branch URI");
    let client_b = mongodb::Client::with_uri_str(json_uri)
        .await
        .expect("client from JSON branch URI");
    assert_eq!(
        client_a
            .database(&branch_a)
            .collection::<bson::Document>("items")
            .count_documents(doc! { "_id": "fixture" })
            .await
            .expect("inherited fixture"),
        1
    );
    client_a
        .database(&branch_a)
        .collection::<bson::Document>("items")
        .insert_one(doc! { "_id": "only-a" })
        .await
        .expect("write branch A");
    assert_eq!(
        client_b
            .database(&branch_b)
            .collection::<bson::Document>("items")
            .count_documents(doc! { "_id": "only-a" })
            .await
            .expect("branch B remains isolated"),
        0
    );

    for branch in [&branch_a, &branch_b] {
        let result = Command::new(BIN)
            .args(["drop", branch, "--uri", &server.uri()])
            .output()
            .expect("drop branch");
        assert!(result.status.success(), "drop failed for {branch}");
    }
    server.terminate();
}

#[tokio::test]
async fn branch_ttl_reaps_an_abandoned_branch_while_server_stays_up() {
    let mut server = Server::start(&["--port", "0", "--no-socket"]);
    let suffix = std::process::id();
    let template = format!("ttl_template_{suffix}");
    let branch = format!("ttl_branch_{suffix}");
    let client = mongodb::Client::with_uri_str(server.uri())
        .await
        .expect("client");
    client
        .database(&template)
        .collection::<bson::Document>("items")
        .insert_one(doc! { "_id": "fixture" })
        .await
        .expect("seed template");

    let created = Command::new(BIN)
        .args([
            "branch",
            &template,
            &branch,
            "--ttl",
            "1s",
            "--uri",
            &server.uri(),
        ])
        .output()
        .expect("create short-lived branch");
    assert!(
        created.status.success(),
        "branch failed: {}",
        String::from_utf8_lossy(&created.stderr)
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let result = client
            .database("admin")
            .run_command(doc! { "listForks": 1 })
            .await
            .expect("list branches");
        let branches = result
            .get_array("forks")
            .expect("fork list")
            .iter()
            .filter_map(|item| item.as_document()?.get_str("name").ok())
            .collect::<Vec<_>>();
        if !branches.contains(&branch.as_str()) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expired branch {branch} remained listed: {branches:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    server.terminate();
}

#[cfg(unix)]
#[test]
fn branch_example_drops_both_branches_after_a_worker_fails() {
    use std::os::unix::fs::PermissionsExt;

    let seed = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/fixtures");
    let seed = seed.canonicalize().expect("fixture directory");
    let seed = seed.to_str().expect("fixture path is UTF-8");
    let mut server = Server::start(&["--port", "0", "--no-socket", "--seed", seed]);

    let suffix = format!("workerfail{}", std::process::id());
    let branch_a = format!("kryptondb_ci_{suffix}_a");
    let branch_b = format!("kryptondb_ci_{suffix}_b");
    let fake_bin =
        std::env::temp_dir().join(format!("kryptondb-failing-worker-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&fake_bin);
    std::fs::create_dir_all(&fake_bin).expect("fake command directory");
    let fake_mongosh = fake_bin.join("mongosh");
    std::fs::write(&fake_mongosh, "#!/bin/sh\nexit 23\n").expect("write worker stub");
    let mut permissions = std::fs::metadata(&fake_mongosh)
        .expect("worker stub metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&fake_mongosh, permissions).expect("make worker stub executable");

    let mut paths = vec![fake_bin.clone()];
    if let Some(existing) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&existing));
    }
    let path = std::env::join_paths(paths).expect("combined PATH");
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/branch-fanout.sh")
        .canonicalize()
        .expect("branch example");
    let output = Command::new("bash")
        .arg(script)
        .env("PATH", path)
        .env("KRYPTONDB_BIN", BIN)
        .env("KRYPTONDB_URI", server.uri())
        .env("KRYPTONDB_TEMPLATE", "app")
        .env("KRYPTONDB_BRANCH_SUFFIX", &suffix)
        .output()
        .expect("run branch example");
    assert_eq!(output.status.code(), Some(23));

    let listed = Command::new(BIN)
        .args(["ls", "--uri", &server.uri()])
        .output()
        .expect("list databases");
    assert!(listed.status.success());
    let listing = String::from_utf8_lossy(&listed.stdout);
    assert!(
        !listing.contains(&branch_a),
        "branch A was not cleaned up: {listing}"
    );
    assert!(
        !listing.contains(&branch_b),
        "branch B was not cleaned up: {listing}"
    );

    std::fs::remove_dir_all(fake_bin).expect("remove worker stub");
    server.terminate();
}

#[tokio::test]
async fn busy_port_exits_nonzero_with_the_bind_error() {
    let server = Server::start(&["--port", "0", "--no-socket"]);
    let port = server.port.to_string();
    let (status, stderr) =
        run_expecting_exit(&["--port", &port, "--no-socket"], Duration::from_secs(10));
    assert_eq!(status.code(), Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains("failed to bind TCP") && stderr.contains(&port),
        "stderr: {stderr}"
    );
    // The first server is untouched.
    smoke(&server.uri(), "conflict").await;
}

#[cfg(unix)]
#[tokio::test]
async fn live_socket_is_refused_and_still_serves() {
    let socket = std::env::temp_dir().join(format!("kryptondb-live-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&socket);
    let sock = socket.to_str().unwrap().to_string();

    let mut server = Server::start(&["--port", "0", "--socket", &sock]);
    let (status, stderr) =
        run_expecting_exit(&["--port", "0", "--socket", &sock], Duration::from_secs(10));
    assert_eq!(status.code(), Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains("in use by another process"),
        "stderr: {stderr}"
    );

    // The original socket is not unlinked and both transports still work.
    let encoded = sock.replace('/', "%2F");
    smoke(
        &format!("mongodb://{encoded}/?serverSelectionTimeoutMS=3000"),
        "uds",
    )
    .await;
    smoke(&server.uri(), "tcp").await;

    let status = server.terminate();
    assert_eq!(status.code(), Some(0));
    assert!(
        !socket.exists(),
        "graceful shutdown must remove the socket file"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn stale_socket_is_taken_over() {
    let socket = std::env::temp_dir().join(format!("kryptondb-stale-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&socket);
    {
        let stale = std::os::unix::net::UnixListener::bind(&socket).expect("stale bind");
        drop(stale);
    }
    assert!(socket.exists(), "expected the stale socket file to remain");

    let mut server = Server::start(&["--port", "0", "--socket", socket.to_str().unwrap()]);
    let encoded = socket.to_string_lossy().replace('/', "%2F");
    smoke(
        &format!("mongodb://{encoded}/?serverSelectionTimeoutMS=3000"),
        "stale",
    )
    .await;

    let status = server.terminate();
    assert_eq!(status.code(), Some(0));
    assert!(!socket.exists(), "shutdown must remove the socket file");
}

#[cfg(unix)]
#[tokio::test]
async fn sigterm_is_clean_and_logged() {
    let mut server = Server::start(&["--port", "0", "--no-socket"]);
    let status = server.terminate();
    assert_eq!(status.code(), Some(0));
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        server
            .drain_output()
            .iter()
            .any(|line| line.contains("shut down")),
        "expected a shutdown log line"
    );
}

#[test]
fn bad_seed_input_fails_startup() {
    let missing =
        std::env::temp_dir().join(format!("kryptondb-missing-seed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&missing);
    let (status, stderr) = run_expecting_exit(
        &[
            "--port",
            "0",
            "--no-socket",
            "--seed",
            missing.to_str().unwrap(),
        ],
        Duration::from_secs(10),
    );
    assert_eq!(status.code(), Some(2), "stderr: {stderr}");
    assert!(stderr.contains("seed dir not found"), "stderr: {stderr}");

    let bad = std::env::temp_dir().join(format!("kryptondb-bad-seed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&bad);
    std::fs::create_dir_all(bad.join("db1")).expect("mkdir");
    std::fs::write(bad.join("db1/c.bson"), b"not-bson-at-all").expect("write");
    let (status, stderr) = run_expecting_exit(
        &[
            "--port",
            "0",
            "--no-socket",
            "--seed",
            bad.to_str().unwrap(),
        ],
        Duration::from_secs(10),
    );
    assert_eq!(status.code(), Some(2), "stderr: {stderr}");
    assert!(stderr.contains("invalid BSON"), "stderr: {stderr}");

    let _ = std::fs::remove_dir_all(&bad);
}

#[test]
fn dead_configuration_is_rejected() {
    for bad in [
        vec!["--port", "0", "--no-socket", "--io-timeout-secs", "0"],
        vec!["--port", "0", "--no-socket", "--cursor-ttl-secs", "0"],
        vec!["--port", "0", "--no-socket", "--max-cursors", "0"],
        vec!["--port", "0", "--no-socket", "--max-connections", "0"],
    ] {
        let (status, stderr) = run_expecting_exit(&bad, Duration::from_secs(10));
        assert_eq!(status.code(), Some(2), "args={bad:?} stderr={stderr}");
    }
}

#[tokio::test]
async fn valid_seed_is_loaded_before_readiness() {
    let seed = std::env::temp_dir().join(format!("kryptondb-good-seed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&seed);
    std::fs::create_dir_all(&seed).expect("mkdir");
    std::fs::write(seed.join("items.json"), "{\"i\":1}\n{\"i\":2}\n").expect("write");

    let server = Server::start(&[
        "--port",
        "0",
        "--no-socket",
        "--seed",
        seed.to_str().unwrap(),
    ]);
    let client = mongodb::Client::with_uri_str(server.uri())
        .await
        .expect("client");
    let count = client
        .database("seed")
        .collection::<bson::Document>("items")
        .count_documents(doc! {})
        .await
        .expect("count");
    assert_eq!(count, 2);

    let _ = std::fs::remove_dir_all(&seed);
}

#[tokio::test]
async fn seed_json_keeps_its_extended_json_types() {
    let seed = std::env::temp_dir().join(format!("kryptondb-typed-seed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&seed);
    std::fs::create_dir_all(&seed).expect("mkdir");
    std::fs::write(
        seed.join("items.json"),
        concat!(
            "{\"_id\":{\"$oid\":\"507f1f77bcf86cd799439011\"},",
            "\"at\":{\"$date\":\"2026-01-05T10:00:00.000Z\"},",
            "\"n\":41,\"ratio\":1.5,\"tag\":\"x\",\"ok\":true,\"none\":null,",
            "\"long\":{\"$numberLong\":\"7\"},",
            "\"items\":[{\"price\":2},{\"price\":3}]}\n",
        ),
    )
    .expect("write");

    let server = Server::start(&[
        "--port",
        "0",
        "--no-socket",
        "--seed",
        seed.to_str().unwrap(),
    ]);
    let client = mongodb::Client::with_uri_str(server.uri())
        .await
        .expect("client");
    let doc = client
        .database("seed")
        .collection::<bson::Document>("items")
        .find_one(doc! {})
        .await
        .expect("find")
        .expect("one document");
    assert_eq!(
        doc.get("_id"),
        Some(&bson::Bson::ObjectId(
            bson::oid::ObjectId::parse_str("507f1f77bcf86cd799439011").expect("oid")
        ))
    );
    assert!(matches!(doc.get("at"), Some(bson::Bson::DateTime(_))));
    // A JSON integer seeds as Int32 when it fits one (a driver reading
    // the document back expects that of a plain JSON integer), a larger
    // one as Int64, a JSON float a Double.
    assert_eq!(doc.get("n"), Some(&bson::Bson::Int32(41)));
    assert_eq!(doc.get("long"), Some(&bson::Bson::Int64(7)));
    assert_eq!(doc.get("ratio"), Some(&bson::Bson::Double(1.5)));
    assert_eq!(doc.get("tag"), Some(&bson::Bson::String("x".to_string())));
    assert_eq!(doc.get("ok"), Some(&bson::Bson::Boolean(true)));
    assert_eq!(doc.get("none"), Some(&bson::Bson::Null));
    assert_eq!(
        doc.get("items"),
        Some(&bson::Bson::Array(vec![
            bson::Bson::Document(doc! { "price": 2_i32 }),
            bson::Bson::Document(doc! { "price": 3_i32 }),
        ]))
    );

    let _ = std::fs::remove_dir_all(&seed);
}

#[tokio::test]
async fn ls_json_reports_the_real_byte_size() {
    let mut server = Server::start(&["--port", "0", "--no-socket"]);
    let client = mongodb::Client::with_uri_str(server.uri())
        .await
        .expect("client");
    let items = client.database("app").collection::<bson::Document>("items");
    for i in 0..10 {
        items
            .insert_one(doc! { "_id": i, "pad": "x".repeat(64) })
            .await
            .expect("insert");
    }

    // `listDatabases` itself reports sizeOnDisk: 0; the CLI's JSON
    // output must not: agents read the size off it.
    let output = Command::new(BIN)
        .args(["ls", "--uri", &server.uri(), "--json"])
        .output()
        .expect("run ls");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let listing: serde_json::Value = serde_json::from_slice(&output.stdout).expect("valid ls JSON");
    let databases = listing["databases"].as_array().expect("databases");
    let app = databases
        .iter()
        .find(|db| db["name"] == "app")
        .expect("app is listed");
    let bytes = app["sizeOnDisk"].as_i64().unwrap_or(0);
    assert!(
        bytes > 0,
        "the size is real, not the server's 0 stub: {app}"
    );
    assert_eq!(app["estimatedBytes"], app["sizeOnDisk"], "{app}");
    assert!(app["documents"].as_i64().unwrap_or(0) >= 10, "{app}");
    assert_eq!(
        listing["totalSize"].as_i64().unwrap_or(0),
        databases
            .iter()
            .map(|db| db["sizeOnDisk"].as_i64().unwrap_or(0))
            .sum::<i64>(),
        "{listing}"
    );

    server.terminate();
}
