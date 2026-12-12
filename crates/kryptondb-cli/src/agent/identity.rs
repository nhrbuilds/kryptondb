//! Per-agent identity: `(project, host, session, agent)` → a branch name.
//!
//! The name is DETERMINISTIC: the same identity always maps to the same
//! branch, so a hook that runs twice does not create two branches, and a
//! command that is retried lands on the same data. It also uses the
//! engine's existing `<template>__<token>` convention, so a branch
//! forked by the agent surface is indistinguishable from one forked by
//! hand — including the TTL the engine attaches to it.
//!
//! The hash is FNV-1a, not a cryptographic one: it is there to keep two
//! identities apart, not to hide anything. The readable slug in front of
//! it is what makes a branch name legible in `listDatabases`.

use kryptondb_core::engine::validate_db_name;

/// What identifies one agent's work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The project the work belongs to (usually the repository name).
    pub project: String,
    /// The host the agent runs on.
    pub host: String,
    /// The tool session the agent belongs to.
    pub session: String,
    /// The agent itself (a subagent's type or name).
    pub agent: String,
}

impl Identity {
    /// Build an identity from its parts.
    pub fn new(
        project: impl Into<String>,
        host: impl Into<String>,
        session: impl Into<String>,
        agent: impl Into<String>,
    ) -> Self {
        Self {
            project: project.into(),
            host: host.into(),
            session: session.into(),
            agent: agent.into(),
        }
    }

    /// The identity's fingerprint: every part contributes, so two agents
    /// that differ in any part get different branches.
    pub fn fingerprint(&self) -> u64 {
        let mut hash = FNV_OFFSET;
        for part in [
            self.project.as_str(),
            self.host.as_str(),
            self.session.as_str(),
            self.agent.as_str(),
        ] {
            for byte in part.as_bytes() {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(FNV_PRIME);
            }
            // A separator, so "ab" + "c" and "a" + "bc" differ.
            hash ^= 0xff;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        hash
    }

    /// The branch name for this identity under a template.
    ///
    /// The name is `<template>__<agent-slug>_<hash>`. It is truncated to
    /// the engine's 64-character database-name limit, keeping the hash
    /// intact, because the hash is what makes it unique.
    pub fn branch_name(&self, template: &str) -> String {
        let slug = slugify(&self.agent, 16);
        let hash = format!("{:016x}", self.fingerprint());
        let prefix = format!("{template}__{slug}_");
        // The hash is 16 characters; the prefix gets whatever is left of
        // the 64-character limit.
        let room = 64usize.saturating_sub(hash.len() + 1);
        let mut name = format!("{}{}", &prefix[..prefix.len().min(room)], hash);
        if name.len() > 64 {
            name.truncate(64);
        }
        // The name is built from a validated template and a sanitised
        // slug, so it is valid by construction; the check is a guard
        // against a future change, not a normal path.
        debug_assert!(
            validate_db_name(&name).is_ok(),
            "the branch name must be a valid database name: {name}"
        );
        name
    }
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Reduce a label to the characters a database name allows.
///
/// Lowercased, every run of characters that is not `[a-z0-9_-]` becomes
/// a single underscore, trimmed at both ends. An empty result becomes
/// "agent", so the name is never `template___<hash>`.
pub fn slugify(label: &str, max_len: usize) -> String {
    let mut out = String::with_capacity(label.len());
    let mut pending_separator = false;
    for ch in label.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || lower == '_' || lower == '-' {
            if pending_separator && !out.is_empty() {
                out.push('_');
            }
            pending_separator = false;
            out.push(lower);
        } else if !out.is_empty() {
            pending_separator = true;
        }
        if out.len() >= max_len {
            break;
        }
    }
    while out.ends_with('_') || out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "agent".to_string()
    } else {
        out
    }
}

/// The host name of this machine, or "localhost" when it cannot be read.
pub fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "localhost".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_identity_maps_to_the_same_branch() {
        let identity = Identity::new("proj", "host", "sess", "Explore");
        let first = identity.branch_name("app");
        let second = identity.branch_name("app");
        assert_eq!(first, second);
        assert!(first.starts_with("app__"), "{first}");
        assert!(validate_db_name(&first).is_ok(), "{first}");
    }

    #[test]
    fn a_different_session_maps_to_a_different_branch() {
        let a = Identity::new("proj", "host", "sess-a", "Explore");
        let b = Identity::new("proj", "host", "sess-b", "Explore");
        assert_ne!(a.branch_name("app"), b.branch_name("app"));
    }

    #[test]
    fn a_different_agent_maps_to_a_different_branch() {
        let a = Identity::new("proj", "host", "sess", "Explore");
        let b = Identity::new("proj", "host", "sess", "Plan");
        assert_ne!(a.branch_name("app"), b.branch_name("app"));
    }

    #[test]
    fn the_parts_are_not_glued_together() {
        let a = Identity::new("ab", "c", "d", "e");
        let b = Identity::new("a", "bc", "d", "e");
        assert_ne!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn a_slug_is_safe_for_a_database_name() {
        assert_eq!(slugify("Explore Agent", 16), "explore_agent");
        assert_eq!(slugify("  ", 16), "agent");
        assert_eq!(slugify("a/b\\c", 16), "a_b_c");
        assert!(validate_db_name(&format!("app__{}", slugify("../../etc", 16))).is_ok());
    }

    #[test]
    fn a_long_label_still_produces_a_valid_name() {
        let identity = Identity::new("p", "h", "s", "x".repeat(200));
        let name = identity.branch_name("app");
        assert!(name.len() <= 64, "{name}");
        assert!(validate_db_name(&name).is_ok(), "{name}");
    }
}
