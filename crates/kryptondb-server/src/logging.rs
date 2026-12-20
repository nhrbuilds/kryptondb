//! Runtime control of the process log filter.
//!
//! `setParameter: logLevel` has to change what the tracing subscriber emits,
//! not just record a number. The CLI installs the subscriber and hands the
//! reload handle here; a server embedded in tests has no handle, so the level
//! is still stored on the engine (and read back by `getParameter`) while the
//! tracing side is a no-op.

use std::sync::OnceLock;

use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::reload;
use tracing_subscriber::EnvFilter;

pub type Handle = reload::Handle<EnvFilter, tracing_subscriber::Registry>;

static HANDLE: OnceLock<Handle> = OnceLock::new();

/// Called once by the CLI after it has installed the subscriber.
pub fn install(handle: Handle) {
    let _ = HANDLE.set(handle);
}

/// Apply a stored `logLevel`. Level 0 restores whatever `RUST_LOG` asked for;
/// 1 raises the ceiling to debug and 2..=5 to trace. Per-target directives in
/// `RUST_LOG` keep working because the environment filter is rebuilt first.
pub fn apply(level: i32) {
    let Some(handle) = HANDLE.get() else {
        return;
    };
    let mut filter = EnvFilter::from_default_env();
    let ceiling = match level {
        0 => {
            let _ = handle.reload(filter);
            return;
        }
        1 => LevelFilter::DEBUG,
        _ => LevelFilter::TRACE,
    };
    filter = filter.add_directive(ceiling.into());
    let _ = handle.reload(filter);
}
