//! A forced restart against the real binary, in the durable mode.
//!
//! `SIGKILL` is the test a clean shutdown cannot give: no flush, no
//! checkpoint, no destructor. What the log promised has to be there when
//! the same data directory comes back up, and what the client was told had
//! been deleted has to stay deleted.

use std::io::{BufRead, BufReader};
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

    /// `kill -9`: the process gets no chance to flush, checkpoint or run a
    /// destructor.
    fn kill_hard(&mut self) {
        self.child.kill().expect("SIGKILL");
        let _ = self.child.wait();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn data_dir(name: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("kryptondb-durable-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[tokio::test]
async fn a_forced_restart_keeps_what_the_client_was_told() {
    let dir = data_dir("restart");
    let dir_arg = dir.to_string_lossy().to_string();
    let args = ["--data-dir", dir_arg.as_str(), "--durability", "fsync"];

    let mut first = Server::start(&args);
    {
        let client = Client::with_uri_str(first.uri()).await.expect("client");
        let users = client.database("app").collection::<bson::Document>("users");
        users
            .insert_many(
                (0..3)
                    .map(|i| doc! { "_id": i, "name": "ada" })
                    .collect::<Vec<_>>(),
            )
            .await
            .expect("insert");
        // A database that exists only to be deleted: a restart must not
        // bring it back.
        client
            .database("gone")
            .collection::<bson::Document>("rows")
            .insert_one(doc! { "_id": 1 })
            .await
            .expect("insert into gone");
        client.database("gone").drop().await.expect("drop gone");
        // A branch with an hour of life: the restart keeps it.
        client
            .database("admin")
            .run_command(doc! {
                "forkDatabase": "app",
                "as": "kept",
                "ttlMillis": 3_600_000_i64,
            })
            .await
            .expect("fork kept");
    }
    // `fsync` durability means every acknowledged write above is on the
    // disk before the reply, so a kill -9 right now loses nothing.
    first.kill_hard();
    drop(first);

    let mut second = Server::start(&args);
    {
        let client = Client::with_uri_str(second.uri()).await.expect("client");
        assert_eq!(
            client
                .database("app")
                .collection::<bson::Document>("users")
                .count_documents(doc! {})
                .await
                .expect("count"),
            3,
            "the documents acknowledged before the kill -9 are back"
        );
        let names = client.list_database_names().await.expect("list");
        assert!(
            !names.contains(&"gone".to_string()),
            "the dropped database stayed dropped: {names:?}"
        );
        assert!(
            names.contains(&"kept".to_string()),
            "the branch came back: {names:?}"
        );
    }
    second.kill_hard();
    drop(second);

    // One more restart after the second kill: the store is stable, not
    // right exactly once.
    let third = Server::start(&args);
    {
        let client = Client::with_uri_str(third.uri()).await.expect("client");
        assert_eq!(
            client
                .database("app")
                .collection::<bson::Document>("users")
                .count_documents(doc! {})
                .await
                .expect("count"),
            3
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_branch_that_expires_while_the_server_is_dead_does_not_come_back() {
    let dir = data_dir("ttl");
    let dir_arg = dir.to_string_lossy().to_string();
    let args = ["--data-dir", dir_arg.as_str(), "--durability", "fsync"];

    let mut first = Server::start(&args);
    {
        let client = Client::with_uri_str(first.uri()).await.expect("client");
        client
            .database("app")
            .collection::<bson::Document>("users")
            .insert_one(doc! { "_id": 1 })
            .await
            .expect("insert");
        client
            .database("admin")
            .run_command(doc! {
                "forkDatabase": "app",
                "as": "short_lived",
                "ttlMillis": 500_i64,
            })
            .await
            .expect("fork short_lived");
    }
    first.kill_hard();
    drop(first);
    // The branch's whole life passes with no server running.
    std::thread::sleep(Duration::from_millis(900));

    let mut second = Server::start(&args);
    {
        let client = Client::with_uri_str(second.uri()).await.expect("client");
        let names = client.list_database_names().await.expect("list");
        assert!(
            !names.contains(&"short_lived".to_string()),
            "the branch whose deadline passed while the server was down came back: {names:?}"
        );
        assert!(names.contains(&"app".to_string()), "the template stays");
    }
    second.kill_hard();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_branch_with_time_left_keeps_it_across_a_forced_restart() {
    let dir = data_dir("remaining");
    let dir_arg = dir.to_string_lossy().to_string();
    let args = ["--data-dir", dir_arg.as_str(), "--durability", "fsync"];

    let mut first = Server::start(&args);
    {
        let client = Client::with_uri_str(first.uri()).await.expect("client");
        client
            .database("app")
            .collection::<bson::Document>("users")
            .insert_one(doc! { "_id": 1 })
            .await
            .expect("insert");
        client
            .database("admin")
            .run_command(doc! {
                "forkDatabase": "app",
                "as": "idle",
                "ttlMillis": 10_000_i64,
            })
            .await
            .expect("fork idle");
    }
    // Half the grant passes before the kill, with no activity at all.
    std::thread::sleep(Duration::from_secs(5));
    first.kill_hard();
    drop(first);

    let second = Server::start(&args);
    {
        let client = Client::with_uri_str(second.uri()).await.expect("client");
        let names = client.list_database_names().await.expect("list");
        assert!(
            names.contains(&"idle".to_string()),
            "the branch still had half its grant: {names:?}"
        );
        // The deadline did not restart: the remaining life is the half
        // that was left, not a fresh ten seconds.
        let forks = client
            .database("admin")
            .run_command(doc! { "listForks": 1 })
            .await
            .expect("list forks");
        let remaining = forks
            .get_array("forks")
            .expect("forks")
            .iter()
            .filter_map(|f| f.as_document())
            .find(|f| f.get_str("name").ok() == Some("idle"))
            .and_then(|f| f.get_i64("ttlSecsRemaining").ok())
            .expect("the branch reports its remaining life");
        assert!(
            (3..=5).contains(&remaining),
            "the restart restarted the branch's clock: {remaining} s of a 10 s grant left"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_template_sealed_at_startup_stays_sealed_across_a_restart() {
    // `--seal-template` is the operator's promise that a template cannot be
    // written: every branch inherits it, so one agent's write would reach
    // every future branch. A restart that forgot the seal would quietly
    // break that promise, and the next start is not guaranteed to carry the
    // same flag.
    let dir = data_dir("seal-template");
    let dir_arg = dir.to_string_lossy().to_string();
    let args = ["--data-dir", dir_arg.as_str(), "--durability", "fsync"];

    {
        let mut first = Server::start(&args);
        let client = Client::with_uri_str(first.uri()).await.expect("client");
        client
            .database("app")
            .collection::<bson::Document>("users")
            .insert_one(doc! { "_id": 1 })
            .await
            .expect("insert");
        drop(client);
        // A clean stop: the seal is written by the second start, and the
        // durability of that write is what this test is about.
        first.kill_hard();
    }

    {
        let mut sealed = Server::start(&["--data-dir", dir_arg.as_str(), "--seal-template", "app"]);
        let client = Client::with_uri_str(sealed.uri()).await.expect("client");
        let status = client
            .database("admin")
            .run_command(doc! { "runtimeStatus": 1 })
            .await
            .expect("runtimeStatus");
        let names: Vec<String> = status
            .get_array("sealedDatabases")
            .map(|a| {
                a.iter()
                    .filter_map(|b| b.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(names, vec!["app".to_string()]);
        sealed.kill_hard();
    }

    // The third start carries no flag at all: the seal came back from the
    // data directory, not from the command line.
    let mut third = Server::start(&args);
    let client = Client::with_uri_str(third.uri()).await.expect("client");
    let status = client
        .database("admin")
        .run_command(doc! { "runtimeStatus": 1 })
        .await
        .expect("runtimeStatus");
    let names: Vec<String> = status
        .get_array("sealedDatabases")
        .map(|a| {
            a.iter()
                .filter_map(|b| b.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        names,
        vec!["app".to_string()],
        "the seal survived a restart that never mentioned it"
    );
    let refused = client
        .database("app")
        .collection::<bson::Document>("users")
        .insert_one(doc! { "_id": 2 })
        .await;
    assert!(refused.is_err(), "the sealed template accepted a write");
    third.kill_hard();
    let _ = std::fs::remove_dir_all(&dir);
}
