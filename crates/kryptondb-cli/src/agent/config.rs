//! The project config: names and durations only, never secrets.
//!
//! The file lives at `.kryptondb/agent.json` in the project root and is
//! meant to be committed. It therefore carries NO credentials: the server
//! is a host and a port, never a URI with userinfo. A config that tries
//! to carry credentials is REFUSED, not sanitised — a silent rewrite
//! would leave the operator thinking their secret is configured when it
//! is not.
//!
//! The parse is strict on purpose. An unknown key is an error, not a
//! shrug: a typo like `"tempate"` would otherwise fork the wrong
//! database, and the agent would quietly work against the wrong base.

use std::path::{Path, PathBuf};

use crate::agent::{EXIT_USAGE, EXIT_VERSION};
use crate::uri::parse_ttl;

/// The config format this build understands.
pub const SUPPORTED_VERSION: u32 = 1;

/// The directory the project's agent config lives in.
pub const CONFIG_DIR: &str = ".kryptondb";
/// The config file name inside [`CONFIG_DIR`].
pub const CONFIG_FILE: &str = "agent.json";
/// The state file (runtime, not config) — it is gitignored.
pub const STATE_FILE: &str = "state.json";

/// The default server address: loopback, no credentials.
pub const DEFAULT_SERVER: &str = "127.0.0.1:27017";
/// The default template database.
pub const DEFAULT_TEMPLATE: &str = "app";
/// The default branch lifetime.
pub const DEFAULT_TTL: &str = "30m";
/// The default grace after the last session ends.
pub const DEFAULT_GRACE: &str = "60s";

/// A config error, with the exit code it maps to.
#[derive(Debug, Clone)]
pub struct ConfigError {
    pub message: String,
    pub exit_code: i32,
}

impl ConfigError {
    fn usage(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: EXIT_USAGE,
        }
    }

    fn version(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: EXIT_VERSION,
        }
    }
}

/// The project's agent configuration.
#[derive(Debug, Clone)]
pub struct AgentConfig {
    /// The config format version.
    pub version: u32,
    /// The template database every branch is forked from.
    pub template: String,
    /// How long a branch lives, as a duration string ("30m").
    pub ttl: String,
    /// The grace after the last session ends, as a duration string ("60s").
    pub grace: String,
    /// The server address: `host:port`, never credentials.
    pub server: String,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            version: SUPPORTED_VERSION,
            template: DEFAULT_TEMPLATE.to_string(),
            ttl: DEFAULT_TTL.to_string(),
            grace: DEFAULT_GRACE.to_string(),
            server: DEFAULT_SERVER.to_string(),
        }
    }
}

impl AgentConfig {
    /// The branch lifetime, parsed.
    pub fn ttl_duration(&self) -> std::time::Duration {
        parse_ttl(&self.ttl).unwrap_or_else(|| std::time::Duration::from_secs(1800))
    }

    /// The grace, parsed.
    pub fn grace_duration(&self) -> std::time::Duration {
        parse_ttl(&self.grace).unwrap_or_else(|| std::time::Duration::from_secs(60))
    }

    /// The MongoDB URI for the server, without a database in the path.
    ///
    /// Never carries credentials: the config cannot hold them, and the
    /// server address is validated to have no userinfo.
    pub fn server_uri(&self) -> String {
        format!("mongodb://{}", self.server)
    }

    /// The config as the JSON that is written to disk.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "version": self.version,
            "template": self.template,
            "ttl": self.ttl,
            "grace": self.grace,
            "server": self.server,
        })
    }

    /// Parse a config from JSON text.
    ///
    /// The rules: the version is gated, unknown keys are refused, the
    /// template must be a valid database name, the durations must parse,
    /// and the server must be a bare `host:port` with no credentials.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let value: serde_json::Value = serde_json::from_str(text)
            .map_err(|e| ConfigError::usage(format!("agent config is not valid JSON: {e}")))?;
        let object = value
            .as_object()
            .ok_or_else(|| ConfigError::usage("agent config must be a JSON object".to_string()))?;

        const KNOWN: &[&str] = &["version", "template", "ttl", "grace", "server"];
        for key in object.keys() {
            if !KNOWN.contains(&key.as_str()) {
                return Err(ConfigError::usage(format!(
                    "unknown key '{key}' in the agent config (known keys: {})",
                    KNOWN.join(", ")
                )));
            }
        }

        let version = match object.get("version") {
            Some(serde_json::Value::Number(n)) => n.as_u64().unwrap_or(0) as u32,
            Some(_) => {
                return Err(ConfigError::usage(
                    "agent config 'version' must be a number".to_string(),
                ))
            }
            None => SUPPORTED_VERSION,
        };
        // The version gate: a config written by a NEWER build is refused
        // rather than half-understood.
        if version > SUPPORTED_VERSION {
            return Err(ConfigError::version(format!(
                "agent config version {version} is newer than this build supports \
                 ({SUPPORTED_VERSION}); upgrade kryptondb"
            )));
        }
        if version == 0 {
            return Err(ConfigError::usage(
                "agent config 'version' must be 1 or greater".to_string(),
            ));
        }

        let template =
            string_field(object, "template")?.unwrap_or_else(|| DEFAULT_TEMPLATE.to_string());
        if kryptondb_core::engine::validate_db_name(&template).is_err() {
            return Err(ConfigError::usage(format!(
                "agent config 'template' is not a valid database name: '{template}'"
            )));
        }

        let ttl = string_field(object, "ttl")?.unwrap_or_else(|| DEFAULT_TTL.to_string());
        if parse_ttl(&ttl).is_none() {
            return Err(ConfigError::usage(format!(
                "agent config 'ttl' is not a positive duration: '{ttl}'"
            )));
        }
        let grace = string_field(object, "grace")?.unwrap_or_else(|| DEFAULT_GRACE.to_string());
        if parse_ttl(&grace).is_none() {
            return Err(ConfigError::usage(format!(
                "agent config 'grace' is not a positive duration: '{grace}'"
            )));
        }

        let server = string_field(object, "server")?.unwrap_or_else(|| DEFAULT_SERVER.to_string());
        validate_server(&server)?;

        Ok(Self {
            version,
            template,
            ttl,
            grace,
            server,
        })
    }
}

/// Read a string field, refusing a non-string value.
fn string_field(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<String>, ConfigError> {
    match object.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(ConfigError::usage(format!(
            "agent config '{key}' must be a string"
        ))),
    }
}

/// A server address is `host:port` and nothing else.
///
/// The point of the rule is the config file: it is committed, so it must
/// not be able to hold a password. A URI, an `@`, or a `/` all mean
/// "someone is trying to put credentials or a path here".
fn validate_server(server: &str) -> Result<(), ConfigError> {
    if server.is_empty() {
        return Err(ConfigError::usage(
            "agent config 'server' must not be empty".to_string(),
        ));
    }
    if server.contains('@') {
        return Err(ConfigError::usage(
            "agent config 'server' must not carry credentials: it is committed, so \
             write 'host:port' and keep any password out of the repository"
                .to_string(),
        ));
    }
    if server.contains("://") || server.contains('/') {
        return Err(ConfigError::usage(format!(
            "agent config 'server' must be 'host:port', not a URI: '{server}'"
        )));
    }
    if !server.contains(':') {
        return Err(ConfigError::usage(format!(
            "agent config 'server' must be 'host:port' (the port is missing): '{server}'"
        )));
    }
    let port = server.rsplit(':').next().unwrap_or_default();
    if port.parse::<u16>().is_err() {
        return Err(ConfigError::usage(format!(
            "agent config 'server' has an invalid port: '{server}'"
        )));
    }
    Ok(())
}

/// The project root: the nearest ancestor holding `.kryptondb` or `.git`.
pub fn find_project_root(start: &Path) -> Option<PathBuf> {
    let mut current = Some(start);
    while let Some(dir) = current {
        if dir.join(CONFIG_DIR).is_dir() || dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        current = dir.parent();
    }
    None
}

/// The config path for a project root.
pub fn config_path(root: &Path) -> PathBuf {
    root.join(CONFIG_DIR).join(CONFIG_FILE)
}

/// The state path for a project root.
pub fn state_path(root: &Path) -> PathBuf {
    root.join(CONFIG_DIR).join(STATE_FILE)
}

/// Load the config for a project root, or report why it cannot be loaded.
pub fn load(root: &Path) -> Result<AgentConfig, ConfigError> {
    let path = config_path(root);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(ConfigError::usage(format!(
                "no agent config at {} — run `kryptondb agent setup` first",
                path.display()
            )))
        }
        Err(e) => {
            return Err(ConfigError::usage(format!(
                "cannot read the agent config {}: {e}",
                path.display()
            )))
        }
    };
    AgentConfig::parse(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_config_parses() {
        let config = AgentConfig::parse("{}").unwrap();
        assert_eq!(config.template, "app");
        assert_eq!(config.server, "127.0.0.1:27017");
        assert_eq!(config.version, SUPPORTED_VERSION);
    }

    #[test]
    fn an_unknown_key_is_refused() {
        let error = AgentConfig::parse(r#"{"tempate": "app"}"#).unwrap_err();
        assert!(error.message.contains("unknown key"), "{}", error.message);
        assert_eq!(error.exit_code, EXIT_USAGE);
    }

    #[test]
    fn a_newer_config_version_is_gated() {
        let error = AgentConfig::parse(r#"{"version": 99}"#).unwrap_err();
        assert_eq!(error.exit_code, EXIT_VERSION);
    }

    #[test]
    fn a_server_with_credentials_is_refused() {
        for server in [
            "user:pass@host:27017",
            "mongodb://host:27017",
            "host:27017/db",
            "host",
            "host:not-a-port",
        ] {
            let error = AgentConfig::parse(&format!(r#"{{"server": "{server}"}}"#)).unwrap_err();
            assert_eq!(
                error.exit_code, EXIT_USAGE,
                "'{server}' should be refused: {}",
                error.message
            );
        }
    }

    #[test]
    fn a_bad_duration_is_refused() {
        let error = AgentConfig::parse(r#"{"ttl": "0s"}"#).unwrap_err();
        assert!(error.message.contains("ttl"), "{}", error.message);
    }

    #[test]
    fn a_bad_template_is_refused() {
        let error = AgentConfig::parse(r#"{"template": "bad.name"}"#).unwrap_err();
        assert!(error.message.contains("template"), "{}", error.message);
    }
}
