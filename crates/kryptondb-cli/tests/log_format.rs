//! The logs go to stderr, in text or JSON, and stdout stays the
//! command's own product.
//!
//! The headline scenario is a caller capturing stdout:
//! `BRANCH_URI="$(kryptondb branch ...)"` — one log line on stdout
//! corrupts the capture, so `run` under `RUST_LOG` must keep every
//! event on stderr, and `--log-format json` must make each of those
//! events one JSON object per line.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_kryptondb");

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
    listener.local_addr().expect("local addr").port()
}

/// A server started with both streams piped, waited to readiness.
struct Started {
    child: Child,
    port: u16,
    stdout_lines: mpsc::Receiver<String>,
    seen: Vec<String>,
}

impl Started {
    fn start(envs: &[(&str, &str)], args: &[&str]) -> Self {
        let started = Started::start_inner(envs, args);
        // The listener's events are written by a tokio task that can be
        // polled a beat after the readiness line; give it the beat so a
        // fast kill cannot race the events off the pipe.
        std::thread::sleep(Duration::from_millis(500));
        started
    }

    fn start_inner(envs: &[(&str, &str)], args: &[&str]) -> Self {
        let mut command = Command::new(BIN);
        command
            .arg("run")
            .args(["--no-socket", "--port", &free_port().to_string()])
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in envs {
            command.env(name, value);
        }
        let mut child = command.spawn().expect("spawn kryptondb");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut seen = Vec::new();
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
                    let ready_line = line.starts_with("ready");
                    seen.push(line);
                    if ready_line {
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
            stdout_lines: rx,
            seen,
        }
    }

    /// The server's stdout lines and stderr lines, after the process ends.
    fn output(mut self) -> (Vec<String>, Vec<String>) {
        self.child.kill().expect("kill");
        // The stdout reader holds the pipe; drain it to the end.
        while let Ok(line) = self.stdout_lines.recv_timeout(Duration::from_secs(5)) {
            self.seen.push(line);
        }
        let out = self.child.wait_with_output().expect("the server's output");
        let stderr = String::from_utf8_lossy(&out.stderr)
            .lines()
            .map(str::to_string)
            .collect();
        (self.seen, stderr)
    }
}

/// A started server's banner, reduced to what the tests assert about it.
fn stdout_is_banner_only(stdout: &[String]) {
    for line in stdout {
        assert!(
            !line.trim_start().starts_with('{'),
            "a JSON log line reached stdout: {line}"
        );
        assert!(
            !line.contains("TCP listening"),
            "a log event reached stdout: {line}"
        );
    }
    assert!(
        stdout.iter().any(|line| line.starts_with("ready")),
        "the banner is on stdout: {stdout:?}"
    );
}

#[test]
fn logs_go_to_stderr_as_json_when_asked() {
    // The global flag works before the subcommand...
    let started = Started::start(&[("RUST_LOG", "info")], &["--log-format", "json"]);
    let (stdout, stderr) = started.output();
    stdout_is_banner_only(&stdout);

    // The startup events are there, each its own JSON object.
    assert!(
        !stderr.is_empty(),
        "RUST_LOG=info produced events, and they are on stderr"
    );
    for line in &stderr {
        let value: serde_json::Value = serde_json::from_str(line)
            .map_err(|e| format!("{e} in {line}"))
            .expect("one JSON object per line");
        assert!(value["level"].is_string(), "{line}");
        assert!(value["target"].is_string(), "{line}");
        assert!(value["timestamp"].is_string(), "{line}");
    }
    assert!(
        stderr.iter().any(|line| line.contains("TCP listening")),
        "the listening event is on stderr: {stderr:?}"
    );
}

#[test]
fn the_subcommand_position_and_the_text_default_keep_the_same_contract() {
    // ...and after it. Text format (the default): events on stderr, no
    // JSON anywhere, stdout the banner alone.
    let started = Started::start(&[("RUST_LOG", "info")], &["--log-format", "text"]);
    let (stdout, stderr) = started.output();
    stdout_is_banner_only(&stdout);
    assert!(
        stderr.iter().any(|line| line.contains("TCP listening")),
        "the listening event is on stderr: {stderr:?}"
    );
    for line in &stderr {
        assert!(
            serde_json::from_str::<serde_json::Value>(line).is_err(),
            "text logs are not JSON: {line}"
        );
    }
}

#[tokio::test]
async fn a_captured_stdout_stays_exactly_the_product() {
    // The headline capture, against a live server: with the logs at
    // their loudest, `branch --json`'s stdout is still one JSON object.
    let mut server = Started::start(&[], &["--log-format", "json"]);
    // The template must exist before a branch can fork it.
    let client = mongodb::Client::with_uri_str(format!(
        "mongodb://127.0.0.1:{}/?serverSelectionTimeoutMS=3000",
        server.port
    ))
    .await
    .expect("client");
    client
        .database("app")
        .collection::<bson::Document>("items")
        .insert_one(bson::doc! { "_id": 1 })
        .await
        .expect("seed the template");

    let output = Command::new(BIN)
        .args([
            "--log-format",
            "json",
            "branch",
            "app",
            "pr-123",
            "--uri",
            &format!("mongodb://127.0.0.1:{}", server.port),
            "--json",
        ])
        .env("RUST_LOG", "trace")
        .output()
        .expect("run branch");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    let metadata: serde_json::Value = serde_json::from_str(text.trim())
        .map_err(|e| format!("{e} in {text}"))
        .expect("stdout is exactly one JSON object");
    assert!(
        metadata["uri"]
            .as_str()
            .expect("uri")
            .starts_with(&format!("mongodb://127.0.0.1:{}/", server.port)),
        "{metadata}"
    );
    server.child.kill().expect("kill");
    let _ = server.child.wait();
}
