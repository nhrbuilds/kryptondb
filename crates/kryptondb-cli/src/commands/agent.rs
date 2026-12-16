//! The `kryptondb agent` command family.
//!
//! These commands are the agent surface's user interface: `setup`
//! prepares a project, `exec` runs a command inside a branch, `doctor`
//! reports what is and is not wired up, `retire` throws a branch away,
//! and the `hook` subcommands are what the installers wire into an agent
//! tool.
//!
//! The failure rules are the same everywhere:
//!
//! - A branch that cannot be ensured is a REFUSAL (exit code 3), never a
//!   fallback to the parent database.
//! - The exit codes are distinct: 0 ok, 1 runtime failure, 2 usage or
//!   configuration error, 3 refused, 4 version gate.
//! - `exec` reports the wrapped command's own exit code, except when that
//!   code is one of the reserved ones (3, 4): the command RAN, so its
//!   exit must not be mistaken for this CLI's refusal — it is reported as
//!   1, with the child's own code on stderr.
//! - Nothing is printed that carries credentials.

use std::path::{Path, PathBuf};

use bson::{doc, Bson};
use serde_json::json;

use crate::agent::config::{self, AgentConfig};
use crate::agent::env::{self, AgentEnv};
use crate::agent::gitmap;
use crate::agent::hooks;
use crate::agent::identity::{host_name, Identity};
use crate::agent::{EXIT_FAILURE, EXIT_OK, EXIT_REFUSED, EXIT_USAGE, EXIT_VERSION};
use crate::cli::{
    AgentDoctorArgs, AgentExecArgs, AgentGitArgs, AgentHookArgs, AgentRetireArgs, AgentSetupArgs,
    AgentUninstallArgs,
};
use crate::commands::client_from_uri;
use crate::wire_client::WireClient;

/// The name of the collection the setup's self-proof uses, if it needs one.
const PROBE_COLLECTION: &str = "_kryptondb_setup_probe";

/// Exit with a code and a message.
fn fail(exit_code: i32, message: impl AsRef<str>) -> ! {
    eprintln!("kryptondb agent: {}", message.as_ref());
    std::process::exit(exit_code);
}

/// The project root for the current directory.
fn project_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    config::find_project_root(&cwd).unwrap_or(cwd)
}

/// The config for the current project, or a usage error.
fn load_config(root: &Path) -> AgentConfig {
    match config::load(root) {
        Ok(config) => config,
        Err(error) => fail(error.exit_code, error.message),
    }
}

/// The wire client for the config's server.
async fn connect(config: &AgentConfig) -> WireClient {
    client_from_uri(&config.server_uri(), "agent").await
}

/// The databases the server holds.
async fn list_databases(client: &WireClient) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(result) = client
        .database("admin")
        .run_command(doc! { "listDatabases": 1 })
        .await
    {
        if let Some(Bson::Array(databases)) = result.get("databases") {
            for database in databases {
                if let Some(name) = database
                    .as_document()
                    .and_then(|document| document.get_str("name").ok())
                {
                    names.push(name.to_string());
                }
            }
        }
    }
    names
}

/// Ensure a branch exists, forking the template if it does not.
///
/// Returns whether the branch was created. An error means the branch
/// could NOT be ensured — the caller refuses; it never falls back to the
/// parent.
async fn ensure_branch(
    client: &WireClient,
    config: &AgentConfig,
    branch: &str,
) -> Result<bool, String> {
    let databases = list_databases(client).await;
    if databases.iter().any(|name| name == branch) {
        return Ok(false);
    }
    if !databases.iter().any(|name| name == &config.template) {
        return Err(format!(
            "the template database '{}' does not exist on the server",
            config.template
        ));
    }
    let command = doc! {
        "forkDatabase": &config.template,
        "as": branch,
        "ttlMillis": config.ttl_duration().as_millis() as i64,
        // The project's grace travels with the branch.
        "graceMillis": config.grace_duration().as_millis() as i64,
    };
    match client.database("admin").run_command(command).await {
        Ok(_) => Ok(true),
        Err(error) => Err(format!(
            "could not fork '{}' into '{branch}': {error}",
            config.template
        )),
    }
}

/// Whether a database is sealed on the server.
///
/// The sealed set is read from `runtimeStatus`, not assumed: a claim
/// like "the template is read-only" is only true when it is actually
/// sealed, and `setup --no-seal` exists precisely so that it may not
/// be.
async fn is_sealed(client: &WireClient, database: &str) -> bool {
    let Ok(status) = client
        .database("admin")
        .run_command(doc! { "runtimeStatus": 1 })
        .await
    else {
        return false;
    };
    status
        .get_array("sealedDatabases")
        .map(|names| names.iter().any(|name| name.as_str() == Some(database)))
        .unwrap_or(false)
}

/// Drop a branch.
async fn drop_branch(client: &WireClient, branch: &str) -> Result<bool, String> {
    match client
        .database(branch)
        .run_command(doc! { "dropDatabase": 1 })
        .await
    {
        Ok(_) => Ok(true),
        Err(error) => Err(format!("could not drop '{branch}': {error}")),
    }
}

/// End the sessions that are holding a branch.
///
/// This is the killed-agent half, and it is SCOPED: only the sessions
/// that hold this branch are ended. `killAllSessions` would reach into
/// every other agent's cursors on the server, which is the opposite of
/// what isolation means here.
async fn end_sessions(client: &WireClient, branch: &str) {
    let _ = client
        .database("admin")
        .run_command(doc! { "endSessionsForDatabase": branch })
        .await;
}

/// `kryptondb agent setup`.
///
/// Idempotent and self-proving: it prepares the config, makes sure the
/// template exists, proves the fork path works by creating and removing
/// a real branch, and installs the hooks. Running it twice changes
/// nothing.
pub(super) async fn setup(args: AgentSetupArgs) {
    let root = match &args.project_root {
        Some(path) => PathBuf::from(path),
        None => project_root(),
    };

    // 1. The config: create it if it is missing, validate it if it is not.
    let path = config::config_path(&root);
    let config = if path.exists() {
        load_config(&root)
    } else {
        let mut config = AgentConfig::default();
        if let Some(template) = &args.template {
            config.template = template.clone();
        }
        if let Some(ttl) = &args.ttl {
            config.ttl = ttl.clone();
        }
        if let Some(server) = &args.server {
            config.server = server.clone();
        }
        // The same validation a loaded config gets.
        let text = serde_json::to_string(&config.to_json()).unwrap_or_default();
        match AgentConfig::parse(&text) {
            Ok(parsed) => parsed,
            Err(error) => fail(error.exit_code, error.message),
        }
    };

    if let Some(parent) = path.parent() {
        if let Err(error) = std::fs::create_dir_all(parent) {
            fail(
                EXIT_USAGE,
                format!("cannot create {}: {error}", parent.display()),
            );
        }
    }
    if !path.exists() {
        let text = serde_json::to_string_pretty(&config.to_json()).unwrap_or_default();
        if let Err(error) = std::fs::write(&path, format!("{text}\n")) {
            fail(
                EXIT_USAGE,
                format!("cannot write {}: {error}", path.display()),
            );
        }
    }

    // 2. The server and the template.
    let client = connect(&config).await;
    if let Err(error) = client
        .database("admin")
        .run_command(doc! { "ping": 1 })
        .await
    {
        fail(
            EXIT_FAILURE,
            format!(
                "cannot reach the KryptonDB server at {}: {error}",
                config.server
            ),
        );
    }
    let databases = list_databases(&client).await;
    let template_created = if databases.iter().any(|name| name == &config.template) {
        false
    } else {
        // An empty template database: create a collection and drop it,
        // so the database exists and the template stays empty.
        let _ = client
            .database(&config.template)
            .run_command(doc! { "create": PROBE_COLLECTION })
            .await;
        let _ = client
            .database(&config.template)
            .run_command(doc! { "drop": PROBE_COLLECTION })
            .await;
        true
    };

    // The template is SEALED: an agent must not be able to corrupt the
    // base every future branch inherits. Sealing happens after the
    // template exists, and the operator can opt out (`--no-seal`) when
    // they want to keep seeding it.
    let mut template_sealed = false;
    if !args.no_seal {
        match client
            .database("admin")
            .run_command(doc! { "sealDatabase": &config.template })
            .await
        {
            Ok(reply) => {
                template_sealed = reply.get_bool("sealed").unwrap_or(false);
            }
            Err(error) => fail(
                EXIT_FAILURE,
                format!("could not seal the template database: {error}"),
            ),
        }
    }

    // 3. The self-proof: fork a real branch and remove it again.
    let probe = Identity::new(
        root.display().to_string(),
        host_name(),
        "setup",
        "setup_probe",
    )
    .branch_name(&config.template);
    let proof = ensure_branch(&client, &config, &probe).await;
    let proof = match proof {
        Ok(created) => {
            // The probe branch is ours by construction (its name is
            // derived from the project path and the word "setup_probe"),
            // so it is removed either way — a leftover from an
            // interrupted setup does not survive the next one.
            let _ = drop_branch(&client, &probe).await;
            if created {
                "created and removed a real branch".to_string()
            } else {
                "found a leftover probe branch and removed it".to_string()
            }
        }
        Err(error) => fail(EXIT_REFUSED, error),
    };

    // 4. The hooks.
    let mut hooks_state = json!({ "installed": false, "reason": "skipped (--no-hooks)" });
    if !args.no_hooks {
        let binary = match std::env::current_exe() {
            Ok(binary) => binary,
            Err(error) => fail(
                EXIT_FAILURE,
                format!("cannot find this executable to install the hooks: {error}"),
            ),
        };
        match hooks::install(&root, &binary) {
            Ok(install) => {
                hooks_state = json!({
                    "installed": true,
                    "settings": install.settings_path.display().to_string(),
                    "settings_created": install.created,
                    "events": install.events,
                });
            }
            Err(error) => fail(EXIT_USAGE, error.message),
        }
    }

    // 5. The git hooks, when the project is a git work tree.
    let mut git_state = json!({ "installed": false, "reason": "not a git work tree" });
    if !args.no_git_hooks && gitmap::git_dir(&root).is_some() {
        let binary = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("kryptondb"));
        match gitmap::install(&root, &binary) {
            Ok(names) => {
                git_state = json!({ "installed": true, "hooks": names });
            }
            Err(error) => fail(EXIT_USAGE, error.message),
        }
    }

    if args.json {
        let report = json!({
            "ok": true,
            "config": path.display().to_string(),
            "template": config.template,
            "ttl": config.ttl,
            "grace": config.grace,
            "server": config.server,
            "template_created": template_created,
            "template_sealed": template_sealed,
            "proof": proof,
            "hooks": hooks_state,
            "git_hooks": git_state,
        });
        println!("{}", serde_json::to_string(&report).unwrap_or_default());
    } else {
        println!("kryptondb agent: project ready at {}", root.display());
        println!("  config:   {}", path.display());
        println!(
            "  template: {} on {}{}",
            config.template,
            config.server,
            if template_sealed { " (sealed)" } else { "" }
        );
        println!("  proof:    {proof}");
        println!(
            "  hooks:    {}",
            hooks_state
                .get("installed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        );
    }
    std::process::exit(EXIT_OK);
}

/// The identity for a command line, from the flags and the environment.
fn identity_from(
    args_session: &Option<String>,
    args_agent: &Option<String>,
    root: &Path,
) -> Identity {
    let session = args_session
        .clone()
        .or_else(|| std::env::var("KRYPTONDB_SESSION").ok())
        .or_else(|| std::env::var("CLAUDE_SESSION_ID").ok())
        .unwrap_or_else(|| "session".to_string());
    let agent = args_agent
        .clone()
        .or_else(|| std::env::var("KRYPTONDB_AGENT").ok())
        .unwrap_or_else(|| "agent".to_string());
    let project = root
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "project".to_string());
    Identity::new(project, host_name(), session, agent)
}

/// `kryptondb agent exec` — run a command inside a branch.
///
/// The branch is ensured first. If it cannot be ensured the command is
/// REFUSED and never runs against the parent database.
pub(super) async fn exec(args: AgentExecArgs) {
    let root = project_root();
    let config = load_config(&root);
    let identity = identity_from(&args.session, &args.agent, &root);
    let branch = identity.branch_name(&config.template);

    let client = connect(&config).await;
    if let Err(error) = ensure_branch(&client, &config, &branch).await {
        fail(
            EXIT_REFUSED,
            format!("{error} — refusing to run against '{}'", config.template),
        );
    }

    let agent_env = AgentEnv {
        uri: env::branch_uri(&config.server, &branch),
        branch: branch.clone(),
        template: config.template.clone(),
        project: identity.project.clone(),
        agent: identity.agent.clone(),
        session: identity.session.clone(),
    };

    let (program, arguments): (String, Vec<String>) = match args.program.split_first() {
        Some((program, rest)) => (program.clone(), rest.to_vec()),
        None => fail(EXIT_USAGE, "no command to run"),
    };
    let mut command = std::process::Command::new(&program);
    command.args(&arguments);
    // The child INHERITS the caller's working directory. The project
    // root is where the config lives, not where the agent's command
    // should run: `cd sub && npm test` must still run in `sub`.
    env::apply(&mut command, &agent_env);

    match command.status() {
        Ok(status) => {
            let code = status.code().unwrap_or(EXIT_FAILURE);
            // The wrapped command's own code is the caller's answer — except
            // when it collides with a meaning this CLI reserves: 3 means
            // REFUSED ("the branch could not be ensured, so the command did
            // not run") and 4 means the config's version gate. A wrapped
            // command that exits with one of those RAN, so reporting its
            // code would make the reserved meaning a lie; it is reported as
            // 1 (runtime failure — the command failed) with the child's own
            // code on stderr, so exit 3 always means this CLI refused.
            let reported = match code {
                EXIT_REFUSED | EXIT_VERSION => {
                    eprintln!(
                        "kryptondb agent: the wrapped command exited with reserved code {code}; \
                         reporting 1 (runtime failure), because 3 always means this CLI refused"
                    );
                    EXIT_FAILURE
                }
                other => other,
            };
            std::process::exit(reported);
        }
        Err(error) => fail(EXIT_FAILURE, format!("could not run '{program}': {error}")),
    }
}

/// `kryptondb agent doctor` — report the agent surface's state.
pub(super) async fn doctor(args: AgentDoctorArgs) {
    let root = project_root();
    let mut report = json!({
        "project": root.display().to_string(),
        "config": config::config_path(&root).display().to_string(),
        "config_present": config::config_path(&root).exists(),
        "environment_variables": AgentEnv::variable_names(),
        "hooks": {},
        "git_hooks": {},
    });
    let mut healthy = true;

    match config::load(&root) {
        Ok(config) => {
            report["config_valid"] = json!(true);
            report["template"] = json!(config.template);
            report["server"] = json!(config.server);
            report["ttl"] = json!(config.ttl);
            report["grace"] = json!(config.grace);
            let client = connect(&config).await;
            let databases = list_databases(&client).await;
            let template_present = databases.iter().any(|name| name == &config.template);
            report["template_present"] = json!(template_present);
            // The template's sealed state is read from the server, not
            // assumed: "agents never connect to the template" is only
            // true when it is actually sealed.
            let sealed = is_sealed(&client, &config.template).await;
            report["template_sealed"] = json!(sealed);
            if !sealed {
                // An unsealed template is a REAL problem, not a note: an
                // agent can corrupt the base every future branch
                // inherits, which is exactly what §6.5's seal exists to
                // prevent.
                healthy = false;
                report["template_not_sealed"] = json!(true);
            }
            report["databases"] = json!(databases);
            if !template_present {
                healthy = false;
                report["problem"] = json!("the template database does not exist");
            }
        }
        Err(error) => {
            healthy = false;
            report["config_valid"] = json!(false);
            report["problem"] = json!(error.message);
        }
    }

    let hook_status = hooks::status(&root);
    report["hooks"] = json!({
        "settings": hooks::settings_path(&root).display().to_string(),
        "settings_present": hook_status.settings_present,
        "installed": hook_status.installed,
        "missing": hook_status.missing,
        // The settings file is wired, but nothing here has fired these
        // hooks against a live agent tool: the wiring is UNVERIFIED
        // against Claude Code, and doctor says so rather than implying
        // the hooks have been exercised.
        "verified": false,
        "note": "wired, but never exercised against a live agent tool",
    });
    if !hook_status.missing.is_empty() {
        healthy = false;
    }

    let (git_complete, git_missing) = gitmap::status(&root);
    report["git_hooks"] = json!({ "complete": git_complete, "missing": git_missing });
    if let Some(branch) = gitmap::current_branch(&root) {
        report["git_branch"] = json!(branch);
    }
    if let Some(state) = gitmap::GitState::read(&config::state_path(&root)) {
        report["git_mapping"] = json!({
            "git_branch": state.git_branch,
            "database": state.database,
        });
    }

    report["ok"] = json!(healthy);
    if args.json {
        println!("{}", serde_json::to_string(&report).unwrap_or_default());
    } else {
        println!("kryptondb agent doctor — {}", root.display());
        println!(
            "  config:    {} ({})",
            report["config_valid"], report["config"]
        );
        if let Some(server) = report.get("server") {
            println!("  server:    {server}");
        }
        if let Some(template) = report.get("template") {
            println!(
                "  template:  {template} (present: {})",
                report["template_present"]
            );
        }
        println!("  hooks:     {}", report["hooks"]["installed"]);
        println!("            (wired, but never exercised against a live agent tool)");
        println!("  git hooks: {}", report["git_hooks"]["complete"]);
        println!("  env vars:  {}", AgentEnv::variable_names().join(", "));
        if let Some(problem) = report.get("problem") {
            println!("  problem:   {problem}");
        }
    }
    std::process::exit(if healthy { EXIT_OK } else { EXIT_FAILURE });
}

/// `kryptondb agent retire` — end a branch's sessions and drop it.
pub(super) async fn retire(args: AgentRetireArgs) {
    let root = project_root();
    let config = load_config(&root);
    let identity = identity_from(&args.session, &args.agent, &root);
    let branch = match &args.branch {
        Some(name) => name.clone(),
        None => identity.branch_name(&config.template),
    };

    let client = connect(&config).await;
    // The killed-agent half: this branch's sessions go first, so the
    // branch is released even when the agent is already gone. Other
    // agents' sessions are not touched.
    end_sessions(&client, &branch).await;
    match drop_branch(&client, &branch).await {
        Ok(_) => {
            if args.json {
                println!(
                    "{}",
                    serde_json::to_string(&json!({ "ok": true, "branch": branch }))
                        .unwrap_or_default()
                );
            } else {
                println!("retired {branch}");
            }
            std::process::exit(EXIT_OK);
        }
        Err(error) => fail(EXIT_FAILURE, error),
    }
}

/// The hook payload, read from stdin.
struct Payload {
    session_id: String,
    agent: String,
    cwd: Option<PathBuf>,
    tool_name: Option<String>,
    command: Option<String>,
    /// The tool's whole input object, so a rewrite can keep the fields it
    /// does not change.
    tool_input: Option<serde_json::Value>,
}

impl Payload {
    /// Read and parse the payload.
    ///
    /// A payload that cannot be parsed is an ERROR, not an empty
    /// payload: an empty payload would look like "no session", and the
    /// caller would silently work against the wrong branch.
    fn read() -> Result<Self, String> {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
            .map_err(|e| format!("cannot read the hook payload: {e}"))?;
        if text.trim().is_empty() {
            return Err("the hook payload was empty".to_string());
        }
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| format!("the hook payload is not valid JSON: {e}"))?;
        let session_id = value
            .get("session_id")
            .and_then(|v| v.as_str())
            .unwrap_or("session")
            .to_string();
        // The agent's identity: the type is legible, the id is unique.
        let agent_type = value.get("agent_type").and_then(|v| v.as_str());
        let agent_id = value.get("agent_id").and_then(|v| v.as_str());
        let agent = match (agent_type, agent_id) {
            (Some(kind), Some(id)) => format!("{kind}-{id}"),
            (Some(kind), None) => kind.to_string(),
            (None, Some(id)) => id.to_string(),
            (None, None) => "session".to_string(),
        };
        let cwd = value.get("cwd").and_then(|v| v.as_str()).map(PathBuf::from);
        let tool_name = value
            .get("tool_name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let tool_input = value.get("tool_input").cloned();
        let command = tool_input
            .as_ref()
            .and_then(|input| input.get("command"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        Ok(Self {
            session_id,
            agent,
            cwd,
            tool_name,
            command,
            tool_input,
        })
    }
}

/// The project root for a hook payload.
fn hook_root(payload: &Payload) -> PathBuf {
    payload
        .cwd
        .clone()
        .and_then(|cwd| config::find_project_root(&cwd))
        .unwrap_or_else(project_root)
}

/// Quote a string for a POSIX shell.
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// `kryptondb agent hook <event>` — the hook entry points.
pub(super) async fn hook(args: AgentHookArgs) {
    match args.event.as_str() {
        "subagent-start" => subagent_start().await,
        "pre-tool-use" => pre_tool_use().await,
        "subagent-stop" => subagent_stop().await,
        other => fail(EXIT_USAGE, format!("unknown hook event '{other}'")),
    }
}

/// `SubagentStart`: create the subagent's branch and tell it about it.
async fn subagent_start() {
    let payload = match Payload::read() {
        Ok(payload) => payload,
        Err(error) => fail(EXIT_USAGE, error),
    };
    let root = hook_root(&payload);
    let config = match config::load(&root) {
        Ok(config) => config,
        Err(error) => fail(error.exit_code, error.message),
    };
    let identity = Identity::new(
        root.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "project".to_string()),
        host_name(),
        payload.session_id.clone(),
        payload.agent.clone(),
    );
    let branch = identity.branch_name(&config.template);

    let client = connect(&config).await;
    if let Err(error) = ensure_branch(&client, &config, &branch).await {
        // A subagent's branch that cannot be created is a refusal. The
        // hook cannot block a subagent, so the context says plainly that
        // the branch is unavailable: with no URI injected, the subagent
        // has no database to fall back to.
        println!(
            "{}",
            serde_json::to_string(&json!({
                "hookSpecificOutput": {
                    "hookEventName": "SubagentStart",
                    "additionalContext": format!(
                        "KryptonDB: NO database is available to this subagent. \
                         The branch '{branch}' could not be created: {error}. \
                         Do not try to connect to the template database; it is sealed \
                         and read-only."
                    ),
                }
            }))
            .unwrap_or_default()
        );
        std::process::exit(EXIT_REFUSED);
    }

    let uri = env::branch_uri(&config.server, &branch);
    let sealed = is_sealed(&client, &config.template).await;
    let template_note = if sealed {
        format!(
            "The template database '{}' is sealed: read-only, and never connect to it.",
            config.template
        )
    } else {
        format!(
            "The template database '{}' is NOT sealed: it is writable, and writing to it would \
             change the base every future branch inherits. Stay in your branch.",
            config.template
        )
    };
    println!(
        "{}",
        serde_json::to_string(&json!({
            "hookSpecificOutput": {
                "hookEventName": "SubagentStart",
                "additionalContext": format!(
                    "KryptonDB: your isolated database is '{branch}'. \
                     Its URI is {uri}. Use it directly, or run commands through \
                     `kryptondb agent exec` so the environment is injected. \
                     {template_note}"
                ),
            }
        }))
        .unwrap_or_default()
    );
    std::process::exit(EXIT_OK);
}

/// `PreToolUse`: route a Bash command through the wrapper.
///
/// The rewrite is emitted as `updatedInput` with NO permission decision:
/// permissioning stays the user's own rules, and this installer never
/// adds an allow rule for its own wrapper.
async fn pre_tool_use() {
    let payload = match Payload::read() {
        Ok(payload) => payload,
        Err(error) => {
            // An unreadable payload on a blocking event is a refusal:
            // the command is not run against an unknown database.
            eprintln!("kryptondb agent: {error}");
            std::process::exit(2);
        }
    };
    if payload.tool_name.as_deref() != Some("Bash") {
        // Not a Bash call: nothing to route.
        std::process::exit(EXIT_OK);
    }
    let Some(command) = payload.command.clone() else {
        std::process::exit(EXIT_OK);
    };
    // A command that already runs through the wrapper is left alone:
    // wrapping it twice would fork the wrapper.
    if command.contains("agent exec") {
        std::process::exit(EXIT_OK);
    }
    let root = hook_root(&payload);
    let config = match config::load(&root) {
        Ok(config) => config,
        Err(error) => fail(error.exit_code, error.message),
    };
    let identity = Identity::new(
        root.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "project".to_string()),
        host_name(),
        payload.session_id.clone(),
        payload.agent.clone(),
    );
    let branch = identity.branch_name(&config.template);

    let client = connect(&config).await;
    if let Err(error) = ensure_branch(&client, &config, &branch).await {
        // Fail closed: deny the call rather than let it run against a
        // database that is not this agent's.
        println!(
            "{}",
            serde_json::to_string(&json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "deny",
                    "permissionDecisionReason": format!(
                        "KryptonDB: the isolated branch '{branch}' could not be ensured \
                         ({error}). Refusing to run the command against another database."
                    ),
                }
            }))
            .unwrap_or_default()
        );
        std::process::exit(EXIT_OK);
    }

    let binary = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("kryptondb"));
    let rewritten = format!(
        "{} agent exec --session {} --agent {} -- sh -c {}",
        shell_quote(&binary.display().to_string()),
        shell_quote(&payload.session_id),
        shell_quote(&payload.agent),
        shell_quote(&command),
    );
    if rewritten == command {
        std::process::exit(EXIT_OK);
    }

    // `updatedInput` REPLACES the whole input object, so the fields the
    // tool understands are carried over unchanged.
    let mut updated = payload.tool_input.clone().unwrap_or_else(|| json!({}));
    updated["command"] = json!(rewritten);
    println!(
        "{}",
        serde_json::to_string(&json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "updatedInput": updated,
            }
        }))
        .unwrap_or_default()
    );
    std::process::exit(EXIT_OK);
}

/// `SubagentStop`: retire the subagent's branch.
async fn subagent_stop() {
    let payload = match Payload::read() {
        Ok(payload) => payload,
        Err(error) => fail(EXIT_USAGE, error),
    };
    let root = hook_root(&payload);
    let config = match config::load(&root) {
        Ok(config) => config,
        // Nothing to retire without a config; that is not an error.
        Err(_) => std::process::exit(EXIT_OK),
    };
    let identity = Identity::new(
        root.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "project".to_string()),
        host_name(),
        payload.session_id.clone(),
        payload.agent.clone(),
    );
    let branch = identity.branch_name(&config.template);
    let client = connect(&config).await;
    // Only THIS subagent's branch: a sibling subagent has its own, and
    // the branch is dropped by name, never by session.
    end_sessions(&client, &branch).await;
    let _ = drop_branch(&client, &branch).await;
    std::process::exit(EXIT_OK);
}

/// `kryptondb agent uninstall` — remove the hooks this installer owns.
///
/// Only this installer's entries are removed: the user's own hooks, their
/// permissions and their settings stay exactly as they were, and so does
/// the project config (that is the project's file, not the tool's).
pub(super) async fn uninstall(args: AgentUninstallArgs) {
    let root = project_root();
    let mut removed: Vec<String> = Vec::new();
    match hooks::remove(&root) {
        Ok(events) => removed.extend(events),
        Err(error) => fail(EXIT_USAGE, error.message),
    }
    if let Err(error) = gitmap::remove(&root) {
        fail(EXIT_USAGE, error.message);
    }
    if args.json {
        println!(
            "{}",
            serde_json::to_string(&json!({ "ok": true, "removed": removed })).unwrap_or_default()
        );
    } else if removed.is_empty() {
        println!("nothing to remove");
    } else {
        println!("removed: {}", removed.join(", "));
    }
    std::process::exit(EXIT_OK);
}

/// `kryptondb agent git-branch` — the database branch for the git branch.
pub(super) async fn git_branch(args: AgentGitArgs) {
    let root = match &args.project_root {
        Some(path) => PathBuf::from(path),
        None => project_root(),
    };
    let config = load_config(&root);
    let branch_name = match &args.git_branch {
        Some(name) => name.clone(),
        None => match gitmap::current_branch(&root) {
            Some(name) => name,
            None => fail(EXIT_USAGE, "not a git work tree, or HEAD is unreadable"),
        },
    };
    let branch = gitmap::branch_for_git_branch(&config.template, &branch_name, &root);
    if args.json {
        println!(
            "{}",
            serde_json::to_string(&json!({
                "git_branch": branch_name,
                "database": branch,
            }))
            .unwrap_or_default()
        );
    } else {
        println!("{branch}");
    }
    std::process::exit(EXIT_OK);
}

/// `kryptondb agent git-sync` — point the project at the git branch that
/// is now checked out. This is what the git hooks run.
pub(super) async fn git_sync() {
    let root = project_root();
    let config = match config::load(&root) {
        Ok(config) => config,
        Err(error) => fail(error.exit_code, error.message),
    };
    let branch_name = match gitmap::current_branch(&root) {
        Some(name) => name,
        None => std::process::exit(EXIT_OK),
    };
    let branch = gitmap::branch_for_git_branch(&config.template, &branch_name, &root);
    let client = connect(&config).await;
    if let Err(error) = ensure_branch(&client, &config, &branch).await {
        fail(EXIT_REFUSED, error);
    }
    let state = gitmap::GitState {
        git_branch: branch_name.clone(),
        database: branch.clone(),
    };
    if let Err(error) = state.write(&config::state_path(&root)) {
        fail(EXIT_USAGE, error.message);
    }
    println!("{branch}");
    std::process::exit(EXIT_OK);
}
