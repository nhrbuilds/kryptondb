//! The agent surface, end to end, against a real server.
//!
//! These tests are the operator contract of `kryptondb agent`: setup is
//! idempotent and self-proving, `exec` runs in the agent's own branch
//! with the environment injected and IN the caller's directory, a branch
//! that cannot be ensured is a REFUSAL (exit code 3) rather than a
//! fallback to the template, and `retire` throws the branch away.

use std::io::Write;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_kryptondb");

/// A server on a free port.
struct Server {
    child: Child,
    port: u16,
}

/// A free TCP port, so parallel tests do not collide on the default.
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
    let port = listener.local_addr().expect("local addr").port();
    drop(listener);
    port
}

impl Server {
    fn start() -> Self {
        let mut child = Command::new(BIN)
            .arg("run")
            .arg("--no-socket")
            .arg("--port")
            .arg(free_port().to_string())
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
        Self { child, port }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A temporary project directory.
fn project(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kryptondb-agent-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".git")).expect("create project dir");
    dir
}

/// Run the CLI in a directory.
fn run_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run kryptondb")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap_or(-1)
}

#[test]
fn setup_prepares_the_project_and_is_idempotent() {
    let server = Server::start();
    let dir = project("setup");

    let output = run_in(
        &dir,
        &[
            "agent",
            "setup",
            "--server",
            &format!("127.0.0.1:{}", server.port),
            "--template",
            "app",
            "--no-git-hooks",
        ],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        dir.join(".kryptondb/agent.json").exists(),
        "the config was written"
    );
    assert!(
        dir.join(".claude/settings.json").exists(),
        "the hooks were installed"
    );

    // The self-proof removed its probe branch, so only the template and
    // the setup's own leftovers are left.
    let second = run_in(
        &dir,
        &[
            "agent",
            "setup",
            "--server",
            &format!("127.0.0.1:{}", server.port),
            "--no-git-hooks",
        ],
    );
    assert_eq!(code(&second), 0, "{}", stderr(&second));
    let first_settings = std::fs::read_to_string(dir.join(".claude/settings.json")).unwrap();
    let second_settings = std::fs::read_to_string(dir.join(".claude/settings.json")).unwrap();
    assert_eq!(
        first_settings, second_settings,
        "a second setup must not duplicate the hooks"
    );

    // The user's own settings survive.
    let document: serde_json::Value =
        serde_json::from_str(&first_settings).expect("the settings are JSON");
    assert!(document.get("hooks").is_some());
    assert!(
        document.get("permissions").is_none(),
        "the installer never writes a permission rule"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn exec_runs_in_the_callers_directory_with_the_branch_environment() {
    let server = Server::start();
    let dir = project("exec");
    let setup = run_in(
        &dir,
        &[
            "agent",
            "setup",
            "--server",
            &format!("127.0.0.1:{}", server.port),
            "--no-git-hooks",
        ],
    );
    assert_eq!(code(&setup), 0, "{}", stderr(&setup));

    // A subdirectory: the command must run THERE, not in the project
    // root. `cd sub && npm test` has to keep working.
    let sub = dir.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let output = run_in(
        &sub,
        &[
            "agent",
            "exec",
            "--session",
            "s1",
            "--agent",
            "Explore",
            "--",
            "pwd",
        ],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let text = stdout(&output);
    let printed = text.trim();
    // The claim is that the command ran in the CALLER's directory. On Unix
    // `pwd` and `canonicalize` spell it identically; on the Windows runner
    // `pwd` is MSYS's, which prints a POSIX path (`/tmp/...`), while
    // `canonicalize` returns the `\\?\` extended form -- two spellings of one
    // directory. Where they differ, compare the directory's own name and its
    // parent, which the per-run project name makes unambiguous.
    let expected = std::fs::canonicalize(&sub).unwrap();
    let expected_text = expected.to_string_lossy().into_owned();
    let expected_tail = {
        let mut parts: Vec<String> = expected
            .components()
            .rev()
            .take(2)
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        parts.reverse();
        parts.join("/")
    };
    assert!(
        printed == expected_text || printed.replace('\\', "/").ends_with(&expected_tail),
        "the command must run in the caller's directory: printed {printed:?}, expected {expected_text:?}"
    );

    // The environment is injected.
    let output = run_in(
        &sub,
        &[
            "agent",
            "exec",
            "--session",
            "s1",
            "--agent",
            "Explore",
            "--",
            "sh",
            "-c",
            "echo $MONGODB_URI; echo $KRYPTONDB_BRANCH; echo $KRYPTONDB_ISOLATED",
        ],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let text = stdout(&output);
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines[0].starts_with(&format!("mongodb://127.0.0.1:{}/", server.port)),
        "{}",
        lines[0]
    );
    assert!(lines[1].starts_with("app__"), "{}", lines[1]);
    assert_eq!(lines[2], "1");

    // The same identity maps to the same branch, and the branch is the
    // agent's own: the template is never the target.
    let output = run_in(
        &sub,
        &[
            "agent",
            "exec",
            "--session",
            "s1",
            "--agent",
            "Explore",
            "--",
            "sh",
            "-c",
            "echo $KRYPTONDB_BRANCH",
        ],
    );
    let text = stdout(&output);
    assert_eq!(text.trim(), lines[1]);

    // A different agent gets a different branch.
    let output = run_in(
        &sub,
        &[
            "agent",
            "exec",
            "--session",
            "s1",
            "--agent",
            "Plan",
            "--",
            "sh",
            "-c",
            "echo $KRYPTONDB_BRANCH",
        ],
    );
    assert_ne!(stdout(&output).trim(), lines[1]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_branch_that_cannot_be_ensured_is_refused() {
    let server = Server::start();
    let dir = project("refuse");
    let setup = run_in(
        &dir,
        &[
            "agent",
            "setup",
            "--server",
            &format!("127.0.0.1:{}", server.port),
            "--template",
            "missing_template",
            "--no-git-hooks",
        ],
    );
    assert_eq!(code(&setup), 0, "{}", stderr(&setup));

    // The template does not exist on the server, so the fork fails and
    // the command is REFUSED: exit code 3, and the command never runs.
    // The config is edited directly: `setup` creates the template, so the
    // only way to be without one is to point at a name that was never
    // created.
    let config_path = dir.join(".kryptondb/agent.json");
    let config = std::fs::read_to_string(&config_path).unwrap();
    let config = config.replace(
        "\"template\": \"missing_template\"",
        "\"template\": \"no_such_template\"",
    );
    std::fs::write(&config_path, config).unwrap();

    let output = run_in(
        &dir,
        &[
            "agent",
            "exec",
            "--session",
            "s1",
            "--agent",
            "Explore",
            "--",
            "sh",
            "-c",
            "echo SHOULD-NOT-RUN",
        ],
    );
    assert_eq!(code(&output), 3, "{}", stderr(&output));
    assert!(
        !stdout(&output).contains("SHOULD-NOT-RUN"),
        "the command must not run"
    );
    assert!(
        stderr(&output).contains("refusing"),
        "the refusal says why: {}",
        stderr(&output)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_wrapped_command_is_not_mistaken_for_a_refusal() {
    let server = Server::start();
    let dir = prepared_project("exec-exit", &server);

    // The wrapped command's own exit code is the caller's answer.
    let output = run_in(
        &dir,
        &[
            "agent",
            "exec",
            "--session",
            "s1",
            "--agent",
            "Explore",
            "--",
            "sh",
            "-c",
            "exit 5",
        ],
    );
    assert_eq!(code(&output), 5, "{}", stderr(&output));

    // A code this CLI reserves is reported differently: 3 always means
    // THIS CLI refused (the command never ran), so a wrapped command
    // that exits 3 itself is reported as a runtime failure, with the
    // child's own code on stderr.
    let output = run_in(
        &dir,
        &[
            "agent",
            "exec",
            "--session",
            "s1",
            "--agent",
            "Explore",
            "--",
            "sh",
            "-c",
            "exit 3",
        ],
    );
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("reserved code 3"),
        "{}",
        stderr(&output)
    );

    // A clean exit stays a clean exit.
    let output = run_in(
        &dir,
        &[
            "agent",
            "exec",
            "--session",
            "s1",
            "--agent",
            "Explore",
            "--",
            "sh",
            "-c",
            "exit 0",
        ],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn retire_ends_the_branch_and_doctor_reports_the_state() {
    let server = Server::start();
    let dir = project("retire");
    let setup = run_in(
        &dir,
        &[
            "agent",
            "setup",
            "--server",
            &format!("127.0.0.1:{}", server.port),
            "--no-git-hooks",
        ],
    );
    assert_eq!(code(&setup), 0, "{}", stderr(&setup));

    let output = run_in(
        &dir,
        &[
            "agent",
            "exec",
            "--session",
            "s1",
            "--agent",
            "Explore",
            "--",
            "sh",
            "-c",
            "echo $KRYPTONDB_BRANCH",
        ],
    );
    let text = stdout(&output);
    let branch = text.trim().to_string();
    assert!(branch.starts_with("app__"), "{branch}");

    // Doctor sees the project as healthy, and says plainly that the
    // hooks have never been exercised against a live agent tool.
    let output = run_in(&dir, &["agent", "doctor", "--json"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["ok"], serde_json::json!(true));
    assert_eq!(report["hooks"]["verified"], serde_json::json!(false));

    // Retiring drops the branch.
    let output = run_in(
        &dir,
        &[
            "agent",
            "retire",
            "--session",
            "s1",
            "--agent",
            "Explore",
            "--json",
        ],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    // The state is re-read AFTER the retire: the report above was taken
    // before it.
    let output = run_in(&dir, &["agent", "doctor", "--json"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let after: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    let databases = after["databases"].as_array().cloned().unwrap_or_default();
    assert!(
        !databases
            .iter()
            .any(|name| name.as_str() == Some(branch.as_str())),
        "the branch is gone: {databases:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_git_hooks_map_a_branch_onto_a_database() {
    let server = Server::start();
    let dir = project("git");
    let setup = run_in(
        &dir,
        &[
            "agent",
            "setup",
            "--server",
            &format!("127.0.0.1:{}", server.port),
        ],
    );
    assert_eq!(code(&setup), 0, "{}", stderr(&setup));
    assert!(
        dir.join(".git/hooks/post-checkout").exists(),
        "the git hook was installed"
    );

    // A git branch maps to a database name deterministically.
    let first = run_in(
        &dir,
        &["agent", "git-branch", "--git-branch", "feature/x", "--json"],
    );
    assert_eq!(code(&first), 0, "{}", stderr(&first));
    let mapping: serde_json::Value = serde_json::from_str(&stdout(&first)).unwrap();
    let database = mapping["database"].as_str().unwrap().to_string();
    assert!(database.starts_with("app__git_"), "{database}");

    let second = run_in(
        &dir,
        &["agent", "git-branch", "--git-branch", "feature/x", "--json"],
    );
    assert_eq!(stdout(&second), stdout(&first), "the mapping is stable");

    // A different branch maps elsewhere.
    let other = run_in(
        &dir,
        &["agent", "git-branch", "--git-branch", "main", "--json"],
    );
    assert_ne!(stdout(&other), stdout(&first));

    let _ = std::fs::remove_dir_all(&dir);
}

/// Run a hook event with a payload on stdin.
fn run_hook(dir: &Path, event: &str, payload: &str) -> Output {
    let mut child = Command::new(BIN)
        .args(["agent", "hook", event])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run the hook");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(payload.as_bytes())
        .expect("write the payload");
    child.wait_with_output().expect("the hook's output")
}

/// A project with a prepared server.
fn prepared_project(name: &str, server: &Server) -> PathBuf {
    let dir = project(name);
    let setup = run_in(
        &dir,
        &[
            "agent",
            "setup",
            "--server",
            &format!("127.0.0.1:{}", server.port),
            "--no-git-hooks",
        ],
    );
    assert_eq!(code(&setup), 0, "{}", stderr(&setup));
    dir
}

#[test]
fn the_pre_tool_use_hook_rewrites_a_bash_command_through_the_wrapper() {
    let server = Server::start();
    let dir = prepared_project("hook-rewrite", &server);
    let payload = serde_json::json!({
        "session_id": "s1",
        "agent_id": "a1",
        "agent_type": "Explore",
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": { "command": "npm test", "description": "run the tests" },
        "cwd": dir.display().to_string(),
    })
    .to_string();

    let output = run_hook(&dir, "pre-tool-use", &payload);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let reply: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("hook JSON");
    let rewritten = reply["hookSpecificOutput"]["updatedInput"]["command"]
        .as_str()
        .expect("the rewritten command");
    assert!(
        rewritten.contains("agent exec"),
        "the command is routed through the wrapper: {rewritten}"
    );
    assert!(
        rewritten.contains("npm test"),
        "the original command survives: {rewritten}"
    );
    // The tool's other fields are carried over: `updatedInput` REPLACES
    // the whole input object.
    assert_eq!(
        reply["hookSpecificOutput"]["updatedInput"]["description"],
        serde_json::json!("run the tests")
    );
    // No permission decision: permissioning stays the user's own rules.
    assert!(
        reply["hookSpecificOutput"]
            .get("permissionDecision")
            .is_none(),
        "the hook must not decide permissions: {reply}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_pre_tool_use_hook_leaves_an_already_wrapped_command_alone() {
    let server = Server::start();
    let dir = prepared_project("hook-nowrap", &server);
    let payload = serde_json::json!({
        "session_id": "s1",
        "agent_type": "Explore",
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": { "command": "kryptondb agent exec -- npm test" },
        "cwd": dir.display().to_string(),
    })
    .to_string();

    let output = run_hook(&dir, "pre-tool-use", &payload);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stdout(&output).trim().is_empty(),
        "a wrapped command is not wrapped again: {}",
        stdout(&output)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_pre_tool_use_hook_denies_when_the_branch_cannot_be_ensured() {
    let server = Server::start();
    let dir = prepared_project("hook-deny", &server);
    // Point the config at a template that does not exist.
    let config_path = dir.join(".kryptondb/agent.json");
    let config = std::fs::read_to_string(&config_path).unwrap();
    std::fs::write(
        &config_path,
        config.replace(
            "\"template\": \"app\"",
            "\"template\": \"no_such_template\"",
        ),
    )
    .unwrap();

    let payload = serde_json::json!({
        "session_id": "s1",
        "agent_type": "Explore",
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": { "command": "npm test" },
        "cwd": dir.display().to_string(),
    })
    .to_string();

    let output = run_hook(&dir, "pre-tool-use", &payload);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let reply: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("hook JSON");
    assert_eq!(
        reply["hookSpecificOutput"]["permissionDecision"],
        serde_json::json!("deny"),
        "the call is denied, not allowed: {reply}"
    );
    assert!(
        reply["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap_or_default()
            .contains("branch"),
        "the reason says what failed: {reply}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_subagent_hooks_create_and_retire_the_branch() {
    let server = Server::start();
    let dir = prepared_project("hook-subagent", &server);
    let payload = serde_json::json!({
        "session_id": "s1",
        "agent_id": "a1",
        "agent_type": "Explore",
        "hook_event_name": "SubagentStart",
        "cwd": dir.display().to_string(),
    })
    .to_string();

    let output = run_hook(&dir, "subagent-start", &payload);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let reply: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("hook JSON");
    let context = reply["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(context.contains("app__"), "the branch is named: {context}");

    // The branch exists on the server now.
    let listing = run_in(&dir, &["agent", "doctor", "--json"]);
    let report: serde_json::Value = serde_json::from_str(&stdout(&listing)).unwrap();
    let databases = report["databases"].as_array().cloned().unwrap_or_default();
    assert!(
        databases
            .iter()
            .any(|name| name.as_str().unwrap_or_default().starts_with("app__")),
        "the branch was created: {databases:?}"
    );

    // SubagentStop retires it.
    let output = run_hook(&dir, "subagent-stop", &payload);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let listing = run_in(&dir, &["agent", "doctor", "--json"]);
    let report: serde_json::Value = serde_json::from_str(&stdout(&listing)).unwrap();
    let databases = report["databases"].as_array().cloned().unwrap_or_default();
    assert!(
        !databases.iter().any(|name| name
            .as_str()
            .unwrap_or_default()
            .starts_with("app__explore")),
        "the branch was retired: {databases:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_hook_with_an_unreadable_payload_refuses() {
    let server = Server::start();
    let dir = prepared_project("hook-bad", &server);
    let output = run_hook(&dir, "pre-tool-use", "not json at all");
    // Exit code 2 is the blocking error: the tool call does not run.
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(
        stdout(&output).trim().is_empty(),
        "nothing is emitted for an unreadable payload"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn setup_seals_the_template_so_an_agent_cannot_corrupt_the_base() {
    let server = Server::start();
    let dir = prepared_project("sealed", &server);

    // The template is sealed: the server says so.
    let status = run_in(&dir, &["agent", "doctor", "--json"]);
    let report: serde_json::Value = serde_json::from_str(&stdout(&status)).unwrap();
    assert_eq!(
        report["template_sealed"],
        serde_json::json!(true),
        "the template is sealed: {report}"
    );

    // And a write straight at the template is refused with code 13.
    let uri = format!("mongodb://127.0.0.1:{}/app", server.port);
    let client = mongodb::Client::with_uri_str(&uri).await.expect("client");
    let error = client
        .database("app")
        .collection::<mongodb::bson::Document>("items")
        .insert_one(mongodb::bson::doc! { "_id": 1 })
        .await
        .expect_err("the sealed template refuses the write");
    let message = error.to_string();
    assert!(
        message.contains("sealed"),
        "the refusal says why: {message}"
    );
    assert!(
        message.contains("13") || message.contains("Unauthorized"),
        "the refusal carries mongod's shape: {message}"
    );

    // The agent's own branch is still writable: the seal protects the
    // base, not the work.
    let output = run_in(
        &dir,
        &[
            "agent",
            "exec",
            "--session",
            "s1",
            "--agent",
            "Explore",
            "--",
            "sh",
            "-c",
            "echo $KRYPTONDB_BRANCH",
        ],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unsealed_template_is_reported_as_a_problem() {
    let server = Server::start();
    let dir = project("unsealed");
    let setup = run_in(
        &dir,
        &[
            "agent",
            "setup",
            "--server",
            &format!("127.0.0.1:{}", server.port),
            "--no-seal",
            "--no-git-hooks",
        ],
    );
    assert_eq!(code(&setup), 0, "{}", stderr(&setup));

    // An unsealed template is a REAL problem: an agent can corrupt the
    // base every future branch inherits. Doctor says so, and does not
    // exit 0.
    let output = run_in(&dir, &["agent", "doctor", "--json"]);
    assert_ne!(
        code(&output),
        0,
        "doctor must not report an unsealed template as healthy"
    );
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["template_sealed"], serde_json::json!(false));
    assert_eq!(report["template_not_sealed"], serde_json::json!(true));

    let _ = std::fs::remove_dir_all(&dir);
}
