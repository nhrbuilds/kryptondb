# Contributing

Thank you for helping improve KryptonDB. Changes can include bug fixes, compatibility work, tests, examples, documentation, and tools for local testing.

## Before starting

For a small fix, open an issue when the expected behavior is unclear. For a larger feature or a change to public behavior, open an issue first. Describe the user problem and the behavior you want KryptonDB to support. This helps avoid work on a change that does not fit the project.

Check the [readiness guide](docs/readiness.md) and [roadmap](docs/roadmap.md) for current limits and priorities. KryptonDB is a local disposable document database. Broad MongoDB parity and production data durability are outside the current scope.

## Set up the project

Install Rust 1.91 or newer. Then run:

```bash
cargo check --workspace --all-targets --locked
cargo test --workspace --locked
```

Install `mongosh` if you want to run the end-to-end example. Start a server with the fixture and run the example from the repository root:

```bash
cargo build --release -p kryptondb-cli
./target/release/kryptondb run --port 27017 --no-socket --seed examples/fixtures
```

In another terminal:

```bash
KRYPTONDB_BIN=./target/release/kryptondb KRYPTONDB_TEMPLATE=app bash examples/branch-fanout.sh
```

The example creates two worker branches, checks that their writes stay separate, and removes both branches when it exits.

## Find the right place

Read [the architecture guide](ARCHITECTURE.md) before changing request flow or crate boundaries. In brief:

- CLI arguments and command handling live in `crates/kryptondb-cli/src/`.
- Wire listeners and MongoDB command handlers live in `crates/kryptondb-server/src/`.
- Wire message encoding lives in `crates/kryptondb-protocol/src/`.
- Database and query behavior lives in `crates/kryptondb-core/src/`.
- Optional log and recovery code lives in `crates/kryptondb-storage/src/`.

Keep changes near the code that owns the behavior. Add a shared helper only when more than one part of the code needs the same behavior. Avoid adding generic utility modules for one-off functions.

## Make a change

1. Keep the change focused on one behavior or task.
2. Add a regression test when changing code behavior. Put it beside private implementation details or in the crate integration tests, depending on what the test needs to access.
3. Keep public APIs and MongoDB wire replies compatible unless the issue explicitly calls for a change.
4. Add or update documentation when user commands, supported behavior, limits, or setup steps change.
5. Add benchmark evidence when a change is intended to improve performance. Compare on the same machine and workload, and include the command and result.

Use plain language in documentation and comments. Explain why a non-obvious behavior exists. Avoid comments that only repeat the code.

## Run the checks

Before opening a pull request, run:

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo doc --no-deps --workspace --locked
cargo deny check
```

`--workspace` matters: the default member is `kryptondb-cli`, so a bare
`--all-targets` misses the other crates' examples and tests.

The CI workflow also checks Rust 1.91 and builds on Linux, macOS, and Windows. The Linux job builds the static musl binary and runs the branch example. Fix failures caused by your change and include the output when a check cannot run on your machine.

For documentation-only changes, run formatting and check that every file and command linked by the new text exists. For release and platform changes, check the affected build and installation path too.

## Open a pull request

Include:

- The problem and the change made.
- Tests or checks run and their results.
- Compatibility notes for changes to MongoDB commands or driver behavior.
- Benchmark commands and results for performance changes.
- Any known limits or follow-up work.

Keep the description clear and focused. Link the related issue when one exists. Be kind and specific when reviewing or discussing changes.
