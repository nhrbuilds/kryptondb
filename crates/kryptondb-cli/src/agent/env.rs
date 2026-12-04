//! The environment contract: how a branch reaches an agent.
//!
//! The environment is the ONLY channel. App configuration is never
//! edited, never rewritten, never written at all — a subagent's shell
//! sees its own database because the variables are set in the process
//! that runs it, not because a file changed.
//!
//! **MongoDB has no universal variable set.** Unlike libpq (whose
//! `PGHOST`/`PGPORT`/`PGUSER`/`PGPASSWORD`/`PGDATABASE` are a standard
//! contract), the MongoDB drivers and ORMs each read something
//! different: the official Node driver reads `MONGODB_URI`, Prisma's
//! MongoDB connector reads `DATABASE_URL`, Mongoose reads whatever
//! `MONGODB_URI` or `MONGO_URL` is set to, Spring Data reads a Spring
//! property, and the Go driver reads `MONGODB_URI`. So the contract
//! injects the two names that carry the most weight and documents the
//! rest; per-ecosystem verification is the honest answer, not a promise
//! that one variable works everywhere.

/// The variables the agent surface sets, and their meaning.
pub const ENV_URI: &str = "MONGODB_URI";
/// The Prisma / Rails-style name for the same URI.
pub const ENV_DATABASE_URL: &str = "DATABASE_URL";
/// The branch the agent is working in.
pub const ENV_BRANCH: &str = "KRYPTONDB_BRANCH";
/// The template the branch was forked from.
pub const ENV_TEMPLATE: &str = "KRYPTONDB_TEMPLATE";
/// The isolation marker: set to "1" in every injected environment.
pub const ENV_ISOLATED: &str = "KRYPTONDB_ISOLATED";
/// The project the branch belongs to.
pub const ENV_PROJECT: &str = "KRYPTONDB_PROJECT";
/// The agent the branch belongs to.
pub const ENV_AGENT: &str = "KRYPTONDB_AGENT";
/// The tool session the branch belongs to.
pub const ENV_SESSION: &str = "KRYPTONDB_SESSION";

/// The marker value: the agent is running against an isolated branch.
pub const ISOLATED_VALUE: &str = "1";

/// The environment a branch is injected with.
#[derive(Debug, Clone)]
pub struct AgentEnv {
    /// The branch's URI, with the database in the path.
    pub uri: String,
    /// The branch's name.
    pub branch: String,
    /// The template the branch was forked from.
    pub template: String,
    /// The project the branch belongs to.
    pub project: String,
    /// The agent the branch belongs to.
    pub agent: String,
    /// The tool session the branch belongs to.
    pub session: String,
}

impl AgentEnv {
    /// The variables to set, in a stable order.
    pub fn variables(&self) -> Vec<(String, String)> {
        vec![
            (ENV_URI.to_string(), self.uri.clone()),
            (ENV_DATABASE_URL.to_string(), self.uri.clone()),
            (ENV_BRANCH.to_string(), self.branch.clone()),
            (ENV_TEMPLATE.to_string(), self.template.clone()),
            (ENV_ISOLATED.to_string(), ISOLATED_VALUE.to_string()),
            (ENV_PROJECT.to_string(), self.project.clone()),
            (ENV_AGENT.to_string(), self.agent.clone()),
            (ENV_SESSION.to_string(), self.session.clone()),
        ]
    }

    /// The names of the variables the agent surface sets, for `doctor`.
    pub fn variable_names() -> Vec<&'static str> {
        vec![
            ENV_URI,
            ENV_DATABASE_URL,
            ENV_BRANCH,
            ENV_TEMPLATE,
            ENV_ISOLATED,
            ENV_PROJECT,
            ENV_AGENT,
            ENV_SESSION,
        ]
    }
}

/// Build the URI for a branch. The server carries no credentials, so the
/// URI never carries any either.
pub fn branch_uri(server: &str, branch: &str) -> String {
    format!("mongodb://{server}/{branch}")
}

/// Apply the variables to a command's environment.
///
/// The parent's value of every injected variable is REMOVED first, so an
/// inherited `MONGODB_URI` (pointing at the template, or at some other
/// project) cannot survive alongside the branch's. The child gets
/// exactly one value per variable.
pub fn apply(command: &mut std::process::Command, env: &AgentEnv) {
    command.env_remove(ENV_URI);
    command.env_remove(ENV_DATABASE_URL);
    command.env_remove(ENV_BRANCH);
    command.env_remove(ENV_TEMPLATE);
    command.env_remove(ENV_ISOLATED);
    command.env_remove(ENV_PROJECT);
    command.env_remove(ENV_AGENT);
    command.env_remove(ENV_SESSION);
    for (name, value) in env.variables() {
        command.env(name, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> AgentEnv {
        AgentEnv {
            uri: "mongodb://127.0.0.1:27017/app__agent_0123456789abcdef".to_string(),
            branch: "app__agent_0123456789abcdef".to_string(),
            template: "app".to_string(),
            project: "proj".to_string(),
            agent: "Explore".to_string(),
            session: "sess".to_string(),
        }
    }

    #[test]
    fn the_uri_carries_the_branch_in_its_path() {
        assert_eq!(
            branch_uri("127.0.0.1:27017", "app__x"),
            "mongodb://127.0.0.1:27017/app__x"
        );
    }

    #[test]
    fn the_contract_sets_the_documented_variables() {
        let variables = sample().variables();
        let names: Vec<&str> = variables.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, AgentEnv::variable_names());
        assert!(variables.contains(&(ENV_URI.to_string(), sample().uri.clone())));
        assert!(variables.contains(&(ENV_ISOLATED.to_string(), "1".to_string())));
    }
}
