//! The hook installers.
//!
//! Claude Code's hooks are the mechanism that makes a branch *arrive*
//! without the model doing anything: the tool fires an event, the hook
//! runs, and the branch exists before the agent's first command.
//!
//! The format is the documented one (Claude Code hooks reference):
//!
//! ```json
//! {
//!   "hooks": {
//!     "SubagentStart": [
//!       { "matcher": "*",
//!         "hooks": [{ "type": "command", "command": "<binary>", "args": ["agent", "hook", "subagent-start"] }] }
//!     ]
//!   }
//! }
//! ```
//!
//! Three rules shape this module:
//!
//! 1. **Idempotent, and it completes a partial install.** Every entry
//!    this installer owns is identified by its command; an install
//!    replaces its own entries and adds the ones that are missing, so a
//!    half-written settings file is finished rather than duplicated.
//! 2. **Never an allow rule.** The `PreToolUse` hook rewrites the Bash
//!    command through `updatedInput` and emits NO `permissionDecision`:
//!    permissioning stays the user's own. Where the branch cannot be
//!    ensured, the hook denies the call (a refusal, not an allow).
//! 3. **The payload is data, never code.** The hook payload is parsed as
//!    JSON and read field by field; no value from it is ever passed to a
//!    shell.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// The events this installer owns.
pub const EVENTS: [&str; 3] = ["SubagentStart", "PreToolUse", "SubagentStop"];

/// The hook subcommand for each event.
fn subcommand(event: &str) -> &'static str {
    match event {
        "SubagentStart" => "subagent-start",
        "PreToolUse" => "pre-tool-use",
        "SubagentStop" => "subagent-stop",
        _ => "unknown",
    }
}

/// The subcommands this installer owns.
const OWNED_SUBCOMMANDS: [&str; 3] = ["subagent-start", "pre-tool-use", "subagent-stop"];

/// True when a hook entry is one this installer owns.
///
/// The identity is the ARGUMENT TRIPLE `agent hook <subcommand>`, not a
/// substring of the command: a user may legitimately have their own hook
/// that runs `kryptondb` for something else, and that hook must survive
/// an install and an uninstall untouched.
fn is_owned(entry: &Value) -> bool {
    entry
        .get("hooks")
        .and_then(|handlers| handlers.as_array())
        .map(|handlers| {
            handlers.iter().any(|handler| {
                let args = handler.get("args").and_then(|args| args.as_array());
                let Some(args) = args else {
                    return false;
                };
                let words: Vec<&str> = args.iter().filter_map(|a| a.as_str()).collect();
                words.len() == 3
                    && words[0] == "agent"
                    && words[1] == "hook"
                    && OWNED_SUBCOMMANDS.contains(&words[2])
            })
        })
        .unwrap_or(false)
}

/// A hook installation error.
#[derive(Debug)]
pub struct HookError {
    pub message: String,
}

impl HookError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// What an install did.
#[derive(Debug, Clone)]
pub struct HookInstall {
    /// The settings file that was written.
    pub settings_path: PathBuf,
    /// The events that are now installed.
    pub events: Vec<String>,
    /// True when the file did not exist and was created.
    pub created: bool,
}

/// Where the hook settings live.
pub fn settings_path(root: &Path) -> PathBuf {
    root.join(".claude").join("settings.json")
}

/// The command an entry for `event` runs.
fn entry_command(binary: &Path, event: &str) -> (String, Vec<String>) {
    (
        binary.display().to_string(),
        vec![
            "agent".to_string(),
            "hook".to_string(),
            subcommand(event).to_string(),
        ],
    )
}

/// The hook entry for `event`.
fn entry(binary: &Path, event: &str) -> Value {
    let (command, args) = entry_command(binary, event);
    let mut handler = json!({ "type": "command", "command": command });
    if !args.is_empty() {
        handler["args"] = Value::Array(args.into_iter().map(Value::from).collect());
    }
    let matcher = if event == "PreToolUse" { "Bash" } else { "*" };
    json!({
        "matcher": matcher,
        "hooks": [handler],
    })
}

/// Install (or repair) the hooks in a project's Claude Code settings.
///
/// The settings file is read, our own entries are replaced, the missing
/// ones are added, and the file is written back. Everything else in the
/// file — the user's own hooks, their permissions, their settings — is
/// left exactly as it was.
pub fn install(root: &Path, binary: &Path) -> Result<HookInstall, HookError> {
    let path = settings_path(root);
    let created = !path.exists();
    let mut document: Value = if created {
        json!({})
    } else {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| HookError::new(format!("cannot read {}: {e}", path.display())))?;
        if text.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&text)
                .map_err(|e| HookError::new(format!("{} is not valid JSON: {e}", path.display())))?
        }
    };
    if !document.is_object() {
        return Err(HookError::new(format!(
            "{} is not a JSON object",
            path.display()
        )));
    }

    let mut hooks = document
        .get("hooks")
        .cloned()
        .filter(|value| value.is_object())
        .unwrap_or_else(|| json!({}));

    let mut installed = Vec::new();
    for event in EVENTS {
        let mut groups = hooks
            .get(event)
            .and_then(|value| value.as_array())
            .cloned()
            .unwrap_or_default();
        // Drop our own entries (they are replaced below) and keep
        // everyone else's.
        groups.retain(|group| !is_owned(group));
        groups.push(entry(binary, event));
        hooks[event] = Value::Array(groups);
        installed.push(event.to_string());
    }
    document["hooks"] = hooks;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| HookError::new(format!("cannot create {}: {e}", parent.display())))?;
    }
    let text = serde_json::to_string_pretty(&document)
        .map_err(|e| HookError::new(format!("cannot serialise the settings: {e}")))?;
    std::fs::write(&path, format!("{text}\n"))
        .map_err(|e| HookError::new(format!("cannot write {}: {e}", path.display())))?;

    Ok(HookInstall {
        settings_path: path,
        events: installed,
        created,
    })
}

/// The installation state of a project.
#[derive(Debug, Clone)]
pub struct HookStatus {
    /// Whether the settings file exists at all.
    pub settings_present: bool,
    /// The events that are installed.
    pub installed: Vec<String>,
    /// The events that are NOT installed.
    pub missing: Vec<String>,
}

/// Report which hooks are installed, for `doctor`.
pub fn status(root: &Path) -> HookStatus {
    let path = settings_path(root);
    let mut status = HookStatus {
        settings_present: path.exists(),
        installed: Vec::new(),
        missing: Vec::new(),
    };
    let document: Value = match std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
    {
        Some(document) => document,
        None => {
            status.missing = EVENTS.iter().map(|e| e.to_string()).collect();
            return status;
        }
    };
    for event in EVENTS {
        let present = document
            .get("hooks")
            .and_then(|hooks| hooks.get(event))
            .and_then(|groups| groups.as_array())
            .map(|groups| groups.iter().any(is_owned))
            .unwrap_or(false);
        if present {
            status.installed.push(event.to_string());
        } else {
            status.missing.push(event.to_string());
        }
    }
    status
}

/// Remove this installer's entries, leaving the rest of the file alone.
pub fn remove(root: &Path) -> Result<Vec<String>, HookError> {
    let path = settings_path(root);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|e| HookError::new(format!("cannot read {}: {e}", path.display())))?;
    let mut document: Value = serde_json::from_str(&text)
        .map_err(|e| HookError::new(format!("{} is not valid JSON: {e}", path.display())))?;
    let mut removed = Vec::new();
    if let Some(hooks) = document
        .get_mut("hooks")
        .and_then(|hooks| hooks.as_object_mut())
    {
        for event in EVENTS {
            let Some(groups) = hooks
                .get_mut(event)
                .and_then(|groups| groups.as_array_mut())
            else {
                continue;
            };
            let before = groups.len();
            groups.retain(|group| !is_owned(group));
            if groups.len() != before {
                removed.push(event.to_string());
            }
            if groups.is_empty() {
                hooks.remove(event);
            }
        }
        if hooks.is_empty() {
            document
                .as_object_mut()
                .map(|object| object.remove("hooks"));
        }
    }
    let text = serde_json::to_string_pretty(&document)
        .map_err(|e| HookError::new(format!("cannot serialise the settings: {e}")))?;
    std::fs::write(&path, format!("{text}\n"))
        .map_err(|e| HookError::new(format!("cannot write {}: {e}", path.display())))?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("kryptondb-hooks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_install_is_idempotent() {
        let dir = temp_dir("idempotent");
        let binary = PathBuf::from("/usr/bin/kryptondb");
        install(&dir, &binary).unwrap();
        let first = std::fs::read_to_string(settings_path(&dir)).unwrap();
        install(&dir, &binary).unwrap();
        let second = std::fs::read_to_string(settings_path(&dir)).unwrap();
        assert_eq!(first, second, "a second install must change nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_partial_install_is_completed() {
        let dir = temp_dir("partial");
        let binary = PathBuf::from("/usr/bin/kryptondb");
        install(&dir, &binary).unwrap();
        // Remove one of the three events, as a half-written file would.
        let path = settings_path(&dir);
        let mut document: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        document["hooks"]
            .as_object_mut()
            .unwrap()
            .remove("SubagentStop");
        std::fs::write(&path, serde_json::to_string_pretty(&document).unwrap()).unwrap();

        let before = status(&dir);
        assert!(before.missing.contains(&"SubagentStop".to_string()));

        install(&dir, &binary).unwrap();
        let after = status(&dir);
        assert!(after.missing.is_empty(), "{after:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_users_own_hooks_and_permissions_survive() {
        let dir = temp_dir("preserve");
        let path = settings_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{
              "permissions": { "allow": ["Bash(npm test)"] },
              "hooks": { "PostToolUse": [ { "matcher": "Write", "hooks": [ { "type": "command", "command": "mine.sh" } ] } ] }
            }"#,
        )
        .unwrap();

        install(&dir, &PathBuf::from("/usr/bin/kryptondb")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("Bash(npm test)"), "{text}");
        assert!(text.contains("mine.sh"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_users_own_kryptondb_hook_survives() {
        let dir = temp_dir("own-kryptondb");
        let path = settings_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // The user's own hook happens to run kryptondb for something else.
        std::fs::write(
            &path,
            r#"{"hooks": {"PostToolUse": [{"matcher": "Write", "hooks": [{"type": "command", "command": "kryptondb ls"}]}]}}"#,
        )
        .unwrap();

        install(&dir, &PathBuf::from("/usr/bin/kryptondb")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("kryptondb ls"), "{text}");

        remove(&dir).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("kryptondb ls"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_allow_rule_is_written_for_the_wrapper() {
        let dir = temp_dir("noallow");
        install(&dir, &PathBuf::from("/usr/bin/kryptondb")).unwrap();
        let text = std::fs::read_to_string(settings_path(&dir)).unwrap();
        assert!(!text.contains("\"permissions\""), "{text}");
        assert!(!text.contains("\"allow\""), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_the_hooks_leaves_the_rest_of_the_file() {
        let dir = temp_dir("remove");
        let path = settings_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"permissions": {"allow": ["Bash(ls)"]}, "hooks": {"PostToolUse": [{"matcher": "Write", "hooks": [{"type": "command", "command": "mine.sh"}]}]}}"#,
        )
        .unwrap();
        install(&dir, &PathBuf::from("/usr/bin/kryptondb")).unwrap();
        remove(&dir).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("Bash(ls)"), "{text}");
        assert!(text.contains("mine.sh"), "{text}");
        assert!(!text.contains("agent hook"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
