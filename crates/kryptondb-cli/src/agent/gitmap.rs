//! Git-branch mapping: one database branch per git branch or worktree.
//!
//! A developer's day is a sequence of git branches, and each of them
//! wants its own data: the feature branch's database must not carry the
//! main branch's documents. The mapping is deterministic — the same git
//! branch in the same worktree always names the same database — so
//! switching back and forth returns to the same data, and a crashed
//! agent's branch is still found by name.
//!
//! The mapping is wired through git's own hooks (`post-checkout`,
//! `post-merge`, `post-rewrite`), because those are the moments the
//! active branch changes. They are installed into the directory `git
//! rev-parse --git-path hooks` names — which is where git actually reads
//! hooks, be it a plain checkout's `.git/hooks`, a linked worktree's
//! common git directory, or a `core.hooksPath` — and that directory is
//! per-machine and not committed: a hook that changes a developer's git
//! behaviour belongs to their machine, not to the repository.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::agent::identity::slugify;

/// The git hooks the mapping uses.
pub const GIT_HOOKS: [&str; 3] = ["post-checkout", "post-merge", "post-rewrite"];

/// The marker that identifies a git hook this installer owns.
///
/// It is a fragment of the SCRIPT TEXT, not of the binary path: the
/// script runs `exec "<binary>" agent git-sync`, so the words
/// "agent git-sync" are always in it, whatever the binary is called.
const OWNED_MARKER: &str = "agent git-sync";

/// A git-hook error.
#[derive(Debug)]
pub struct GitHookError {
    pub message: String,
}

impl GitHookError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// The git directory of a work tree.
///
/// In a normal checkout that is `.git`; in a linked worktree it is a
/// FILE pointing at the real git directory, so the pointer is followed.
pub fn git_dir(worktree: &Path) -> Option<PathBuf> {
    let candidate = worktree.join(".git");
    if candidate.is_dir() {
        return Some(candidate);
    }
    if candidate.is_file() {
        let text = std::fs::read_to_string(&candidate).ok()?;
        let rest = text.trim().strip_prefix("gitdir:")?.trim();
        let path = PathBuf::from(rest);
        return Some(if path.is_absolute() {
            path
        } else {
            worktree.join(path)
        });
    }
    None
}

/// The checked-out branch name, or the commit id for a detached HEAD.
pub fn current_branch(worktree: &Path) -> Option<String> {
    let git_dir = git_dir(worktree)?;
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref: ") {
        Some(reference) => Some(
            reference
                .strip_prefix("refs/heads/")
                .unwrap_or(reference)
                .to_string(),
        ),
        None if !head.is_empty() => Some(head.to_string()),
        None => None,
    }
}

/// The database branch for a git branch in a worktree.
///
/// The name is `<template>__git_<slug>_<hash>`, where the hash covers
/// the branch name AND the worktree path: two worktrees on the same
/// branch get two databases.
pub fn branch_for_git_branch(template: &str, git_branch: &str, worktree: &Path) -> String {
    let slug = slugify(git_branch, 20);
    let mut hash = crate::agent::identity::Identity::new(
        git_branch,
        worktree.display().to_string(),
        "git",
        "git",
    )
    .fingerprint();
    // Keep the name inside the engine's 64-character limit.
    hash &= 0xffff_ffff_ffff;
    let suffix = format!("{:012x}", hash);
    let room = 64usize.saturating_sub(suffix.len() + 1);
    let prefix = format!("{template}__git_{slug}_");
    let mut name = format!("{}{}", &prefix[..prefix.len().min(room)], suffix);
    if name.len() > 64 {
        name.truncate(64);
    }
    name
}

/// The git hook's script body.
///
/// The hook calls back into the binary, which decides what to do; the
/// script itself is deliberately tiny and does no parsing, so a
/// repository cannot influence what runs.
fn hook_script(binary: &Path) -> String {
    format!(
        "#!/bin/sh\n\
         # Installed by `kryptondb agent setup`. Points the project's active\n\
         # database branch at the git branch that is now checked out.\n\
         exec \"{binary}\" agent git-sync\n",
        binary = binary.display()
    )
}

/// The hooks directory of a work tree's git directory.
///
/// Git reads hooks from the one path `git rev-parse --git-path hooks`
/// reports, and that is the only resolution that is right everywhere: a
/// linked worktree's `.git` is a FILE whose target directory git does
/// NOT read hooks from (they live in the common git directory), and a
/// `core.hooksPath` setting moves them again. When git itself cannot
/// answer — a fabricated `.git` directory in a test, or git not on the
/// machine — the plain checkout's `<git-dir>/hooks` is used.
pub fn hooks_dir(worktree: &Path) -> Option<PathBuf> {
    if let Ok(output) = std::process::Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["rev-parse", "--git-path", "hooks"])
        .output()
    {
        if output.status.success() {
            let reported = String::from_utf8_lossy(&output.stdout);
            let path = PathBuf::from(reported.trim());
            if !path.as_os_str().is_empty() {
                // Git prints the path relative to the work tree when it
                // is one; `core.hooksPath` may name anything.
                return Some(if path.is_absolute() {
                    path
                } else {
                    worktree.join(path)
                });
            }
        }
    }
    Some(git_dir(worktree)?.join("hooks"))
}

/// Install (or repair) the git hooks.
///
/// A hook file that already holds our script is left alone — rewriting
/// it would change its modification time and re-run every checkout. A
/// file that holds someone else's script is NOT overwritten: the user
/// is told, because clobbering a hand-written hook is data loss.
pub fn install(worktree: &Path, binary: &Path) -> Result<Vec<String>, GitHookError> {
    let dir = hooks_dir(worktree)
        .ok_or_else(|| GitHookError::new(format!("no git directory in {}", worktree.display())))?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| GitHookError::new(format!("cannot create {}: {e}", dir.display())))?;
    let script = hook_script(binary);
    let mut installed = Vec::new();
    for name in GIT_HOOKS {
        let path = dir.join(name);
        if path.exists() {
            let existing = std::fs::read_to_string(&path).unwrap_or_default();
            if existing.contains(OWNED_MARKER) {
                // Ours: rewrite only when the content actually differs, so
                // a reinstall does not touch the file's modification time.
                if existing == script {
                    continue;
                }
            } else if !existing.trim().is_empty() {
                // Someone else's hook. Clobbering a hand-written git hook
                // is data loss, so the installer refuses and says so.
                return Err(GitHookError::new(format!(
                    "{} already holds a script this installer will not overwrite",
                    path.display()
                )));
            }
        }
        std::fs::write(&path, &script)
            .map_err(|e| GitHookError::new(format!("cannot write {}: {e}", path.display())))?;
        make_executable(&path)?;
        installed.push(name.to_string());
    }
    Ok(installed)
}

/// Whether the git hooks are installed.
pub fn status(worktree: &Path) -> (bool, Vec<String>) {
    let Some(dir) = hooks_dir(worktree) else {
        return (false, GIT_HOOKS.iter().map(|h| h.to_string()).collect());
    };
    let mut present = Vec::new();
    let mut missing = Vec::new();
    for name in GIT_HOOKS {
        let path = dir.join(name);
        let ours = std::fs::read_to_string(&path)
            .map(|text| text.contains(OWNED_MARKER))
            .unwrap_or(false);
        if ours {
            present.push(name.to_string());
        } else {
            missing.push(name.to_string());
        }
    }
    (present.len() == GIT_HOOKS.len(), missing)
}

/// Make a file executable.
fn make_executable(path: &Path) -> Result<(), GitHookError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path)
            .map_err(|e| GitHookError::new(format!("cannot stat {}: {e}", path.display())))?
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions)
            .map_err(|e| GitHookError::new(format!("cannot chmod {}: {e}", path.display())))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Remove this installer's git hooks, leaving anyone else's alone.
pub fn remove(worktree: &Path) -> Result<Vec<String>, GitHookError> {
    let Some(dir) = hooks_dir(worktree) else {
        return Ok(Vec::new());
    };
    let mut removed = Vec::new();
    for name in GIT_HOOKS {
        let path = dir.join(name);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if !text.contains(OWNED_MARKER) {
            continue;
        }
        std::fs::remove_file(&path)
            .map_err(|e| GitHookError::new(format!("cannot remove {}: {e}", path.display())))?;
        removed.push(name.to_string());
    }
    Ok(removed)
}

/// The state file's contents: which database the project is pointed at.
#[derive(Debug, Clone)]
pub struct GitState {
    /// The git branch that was checked out.
    pub git_branch: String,
    /// The database branch it maps to.
    pub database: String,
}

impl GitState {
    /// Read the state file.
    pub fn read(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        let value: Value = serde_json::from_str(&text).ok()?;
        Some(Self {
            git_branch: value.get("git_branch")?.as_str()?.to_string(),
            database: value.get("database")?.as_str()?.to_string(),
        })
    }

    /// Write the state file.
    pub fn write(&self, path: &Path) -> Result<(), GitHookError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                GitHookError::new(format!("cannot create {}: {e}", parent.display()))
            })?;
        }
        let value = json!({
            "git_branch": self.git_branch,
            "database": self.database,
        });
        let text = serde_json::to_string_pretty(&value)
            .map_err(|e| GitHookError::new(format!("cannot serialise the state: {e}")))?;
        std::fs::write(path, format!("{text}\n"))
            .map_err(|e| GitHookError::new(format!("cannot write {}: {e}", path.display())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("kryptondb-gitmap-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_branch_name_is_deterministic_and_valid() {
        let dir = temp_dir("name");
        let first = branch_for_git_branch("app", "feature/x", &dir);
        let second = branch_for_git_branch("app", "feature/x", &dir);
        assert_eq!(first, second);
        assert!(first.starts_with("app__git_"), "{first}");
        assert!(
            kryptondb_core::engine::validate_db_name(&first).is_ok(),
            "{first}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_worktrees_on_one_branch_get_two_databases() {
        let a = temp_dir("wt-a");
        let b = temp_dir("wt-b");
        let one = branch_for_git_branch("app", "main", &a);
        let two = branch_for_git_branch("app", "main", &b);
        assert_ne!(one, two);
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn the_git_hooks_are_installed_and_identified() {
        let dir = temp_dir("hooks");
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let binary = PathBuf::from("/usr/bin/kryptondb");
        install(&dir, &binary).unwrap();
        let (complete, missing) = status(&dir);
        assert!(complete, "{missing:?}");
        let text = std::fs::read_to_string(dir.join(".git/hooks/post-checkout")).unwrap();
        assert!(text.contains(OWNED_MARKER), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hand_written_hook_is_not_overwritten() {
        let dir = temp_dir("clobber");
        let hooks = dir.join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(hooks.join("post-checkout"), "#!/bin/sh\necho mine\n").unwrap();
        let error = install(&dir, &PathBuf::from("/usr/bin/kryptondb")).unwrap_err();
        assert!(
            error.message.contains("will not overwrite"),
            "{}",
            error.message
        );
        let text = std::fs::read_to_string(hooks.join("post-checkout")).unwrap();
        assert!(text.contains("mine"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn git(args: &[&str], cwd: &Path) -> bool {
        std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn git_present() -> bool {
        std::process::Command::new("git")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    /// A real repository with one commit, and a linked worktree of it.
    fn repo_with_worktree(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = temp_dir(name);
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        assert!(git(&["init", "-q"], &repo), "git init");
        assert!(git(&["config", "user.email", "test@example.test"], &repo));
        assert!(git(&["config", "user.name", "kryptondb test"], &repo));
        std::fs::write(repo.join("file.txt"), "x\n").unwrap();
        assert!(git(&["add", "file.txt"], &repo));
        assert!(git(&["commit", "-q", "-m", "one"], &repo), "git commit");
        let linked = root.join("linked");
        assert!(
            git(
                &["worktree", "add", "-q", "../linked", "-b", "feature"],
                &repo
            ),
            "git worktree add"
        );
        (root, repo, linked)
    }

    #[test]
    fn the_hooks_land_where_git_reads_them_in_a_linked_worktree() {
        assert!(git_present(), "git is on the machine");
        let (root, _repo, linked) = repo_with_worktree("worktree-hooks");

        // The old resolution — the linked worktree's `.git` file target —
        // is a directory git does NOT read hooks from. The fix asks git.
        let resolved = hooks_dir(&linked).expect("a linked worktree has a hooks dir");
        assert_ne!(
            resolved,
            git_dir(&linked).expect("git dir").join("hooks"),
            "the hooks do not live beside the worktree's own HEAD"
        );

        // The installer puts the hooks there, and doctor reports them.
        install(&linked, &PathBuf::from("/usr/bin/kryptondb")).unwrap();
        let text = std::fs::read_to_string(resolved.join("post-checkout")).unwrap();
        assert!(text.contains(OWNED_MARKER), "{text}");
        let (complete, missing) = status(&linked);
        assert!(complete, "{missing:?}");

        // And uninstall finds them again through the same resolution.
        let removed = remove(&linked).unwrap();
        assert_eq!(removed.len(), 3, "{removed:?}");

        let _ = git(
            &["worktree", "remove", "--force", "../linked"],
            &root.join("repo"),
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_core_hooks_path_setting_moves_the_hooks_directory() {
        assert!(git_present(), "git is on the machine");
        let root = temp_dir("hookspath");
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        assert!(git(&["init", "-q"], &repo), "git init");
        assert!(git(&["config", "core.hooksPath", "hooks-dir"], &repo));

        // `git rev-parse --git-path hooks` reports the configured path,
        // and the installer creates and fills it.
        let resolved = hooks_dir(&repo).expect("hooks dir");
        assert_eq!(resolved, repo.join("hooks-dir"));
        install(&repo, &PathBuf::from("/usr/bin/kryptondb")).unwrap();
        let text = std::fs::read_to_string(repo.join("hooks-dir/post-checkout")).unwrap();
        assert!(text.contains(OWNED_MARKER), "{text}");
        let (complete, missing) = status(&repo);
        assert!(complete, "{missing:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
