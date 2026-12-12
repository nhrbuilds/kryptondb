//! The agent surface: one disposable database branch per agent session.
//!
//! The engine already knows how to fork a database in O(1) and how to
//! discard it. What was missing is everything that makes a branch
//! *arrive* in an agent's environment automatically, and this module is
//! that: a deterministic branch name, a project config that carries
//! names and durations only, an environment contract, and the hook
//! installers that wire the whole thing into an agent tool.
//!
//! The rules this module is built around come from the reference
//! implementation and are not negotiable:
//!
//! - **Fail closed.** If the branch cannot be ensured, the command is
//!   REFUSED with the reason. It never falls back to the parent database.
//! - **The environment is the only channel.** App configuration is never
//!   edited; the agent's shell sees its own database through environment
//!   variables.
//! - **The template stays idle.** Agents never connect to it; they get a
//!   fork.
//! - **Setup is idempotent and self-proving.** It creates and removes a
//!   real branch as proof, and running it twice changes nothing.
//! - **The config carries names and durations only, never secrets.**
//! - **Never print credentials.** The injected URI never carries userinfo.
//! - **Untrusted input is never evaluated.** Config values and hook
//!   payloads are parsed as data and validated against a fixed schema; no
//!   value is ever passed to a shell.

pub mod config;
pub mod env;
pub mod gitmap;
pub mod hooks;
pub mod identity;

/// Everything worked.
pub const EXIT_OK: i32 = 0;
/// A runtime failure: the server refused, or the wrapped command failed.
pub const EXIT_FAILURE: i32 = 1;
/// A usage or configuration error.
pub const EXIT_USAGE: i32 = 2;
/// **REFUSED**: the branch could not be ensured, so the command did not
/// run. This is deliberately distinct from a failure: a refused command
/// never touched the parent database.
pub const EXIT_REFUSED: i32 = 3;
/// The project config's version is not supported by this build.
pub const EXIT_VERSION: i32 = 4;
