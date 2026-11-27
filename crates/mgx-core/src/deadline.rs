//! `maxTimeMS` as a running deadline, mongod's contract (probed 8.3.9):
//! a command that runs past its `maxTimeMS` is aborted with code 50
//! (MaxTimeMSExpired, "operation exceeded time limit"), not allowed to
//! finish. The deadline lives in a thread-local slot because a command
//! runs on one worker thread from dispatch to reply; the router arms it
//! before dispatch and reads it again after, so a checkpoint that stops
//! work early needs no Result plumbing through every scan loop.
//!
//! Checkpoints (see `exceeded()` call sites): the collection-scan loops in
//! `collection.rs`, the matcher itself (a post-deadline match fails fast),
//! the update/delete loops in `engine.rs`, and the aggregation stage,
//! group and join loops. A checkpoint only stops the work — the router
//! turns "deadline exceeded" into mongod's error reply.

use std::cell::Cell;
use std::time::Instant;

thread_local! {
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Arm (or clear) the deadline for the command about to run on this thread.
/// `None` means no deadline (`maxTimeMS: 0` or absent — mongod's "no limit").
pub fn set(deadline: Option<Instant>) {
    DEADLINE.with(|slot| slot.set(deadline));
}

/// Has the command running on this thread passed its deadline? With no
/// deadline armed this is one thread-local read, so per-document checks
/// stay cheap on every scan path.
pub fn exceeded() -> bool {
    DEADLINE.with(|slot| slot.get().is_some_and(|d| Instant::now() >= d))
}

/// Drop the deadline. Must run before the thread handles the next command
/// (a stale deadline would abort an unrelated command).
pub fn clear() {
    DEADLINE.with(|slot| slot.set(None));
}
