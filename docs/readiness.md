# mgx readiness

Reviewed 2026-11-27 against the current workspace and local verification record.

## Intended use

mgx is a local runtime for loading a reusable document fixture and creating disposable MongoDB-driver-compatible database branches for tests, CI jobs, and coding agents. It is not intended to replace MongoDB as a production database.

## Current assessment

**Useful for local experiments; not ready to claim as production-ready for the intended workflow yet.** The branch command now emits a database-path URI and retains query options. Fork creation rejects duplicate names before recording fork state in the experimental WAL, and TCP plus the local socket share one process-wide connection budget. Shutdown asks listeners to stop accepting, gives active connections up to five seconds to finish, then aborts any stragglers. The locally built Linux x64 musl binary has no ELF interpreter or dynamic-library dependencies; its version command, seeded branch fan-out/write isolation/cleanup, and SIGTERM shutdown passed locally. Its tarball checksum, extraction, static linkage, and version command also passed. The Linux release workflow now targets static musl binaries for x64 and ARM64 and checks their linkage; the hosted cross-build artifacts still need a CI run. Stable-toolchain checks and the exact Rust 1.91 MSRV check pass; the CI workflow now builds and exercises the static x64 binary with the seeded shell example. A three-run comparison against MongoDB 8.3.9 favors mgx on the measured lifecycle at 1, 10, and 100 branches. These are one-host results on a generated fixture; hosted CI, representative team workloads, and the other release platforms remain unverified.

The opt-in WAL is explicitly experimental and outside the supported launch contract. Database drops and TTL deadlines are not persisted, so recovery can restore a dropped database and a branch can return after restart without its former expiration. Some storage errors may also fail to reach clients. The supported product path is the default in-memory mode, where data and branches are intentionally disposable.

## Available today

- A single-process MongoDB wire-protocol server with a default loopback bind and a shared connection cap across TCP and the local socket. Supported behavior is a subset of MongoDB; see [the documented limits](../README.md#operational-boundaries) and the server/core implementation.
- Copy-on-write forks, branch TTL cleanup while the process is running, explicit drop/list/status commands, and a `branch` command that emits a valid URI path while preserving supported URI options.
- Branch TTL is a sliding idle timeout: database activity extends its deadline. Set it beyond the longest expected idle gap; the shell example's cleanup trap drops branches immediately on normal exit and uses TTL as a fallback for abandoned branches.
- `--seed` imports BSON and JSON documents from a directory tree. It does not import dump metadata, indexes, validators, or collection options.
- An opt-in, single-process WAL with recovery. It does not provide replication, failover, point-in-time recovery, restart-safe drop/TTL lifecycle, or production-grade transaction guarantees.
- CRUD, indexes, aggregation, change streams, and other MongoDB-facing surfaces exist to varying degrees. Their presence does not imply complete MongoDB compatibility; verify the application's actual command set.
- A shell example creates two branches from one template, checks write isolation, and drops branches from an exit trap: [`examples/branch-fanout.sh`](../examples/branch-fanout.sh). Its live success path and simulated worker-failure cleanup passed locally. A process-level test also checks TTL reaping of an abandoned branch while the server remains running. Supported CI validation against a representative fixture is still open.

## Remaining launch gates

1. **Verify the documented workflow in supported CI.** The Linux CI job now runs the seeded two-branch example with `mongosh` 2.14.2 and asserts cleanup. Fixture/index setup and smoke-tested local versions (`mongosh` 2.8.2, MongoDB Rust driver 2.8.2) are documented. Local success, simulated-failure cleanup, and live TTL reaping are covered; the new hosted CI job still needs to run successfully.
2. **Validate the workload value with target teams.** A local three-run comparison now measures branch creation, one worker write per branch, cleanup, and process RSS for 1/10/100 branches against MongoDB's `$out` plus index-copy workflow. The mgx lifecycle medians were 5, 39, and 379 ms; MongoDB's were 41, 139, and 1,537 ms. Treat this as one-host evidence only: MongoDB cache retention made RSS deltas noisy, and the generated fixture is not a real team workload. Repeat with representative fixtures and compare the actual CI workflow before making a launch performance claim ([method and raw data](perf-campaign.md)).
3. **Confirm fit with teams.** Verify that local/offline branch fan-out solves a recurring problem even when hosted ephemeral MongoDB is available. Compatibility or import work should follow observed workflow blockers.
4. **Verify release artifacts on supported platforms.** Build and install static musl Linux x64/ARM64, macOS x64/ARM64, and Windows x64 artifacts; verify checksums, startup, client connection, graceful shutdown, and every mode advertised in release notes on the actual runners. The prior Linux x64 GNU archive and the new x64 musl archive both passed local startup checks; the x64 musl binary also passed the seeded branch fan-out and cleanup smoke. Hosted static-musl artifacts, ARM64, macOS, Windows, and actual hosted release runs remain open.

## Optional WAL promotion

The experimental WAL is outside the supported disposable-mode launch contract. Promote it only if users need persistence; that work must persist drop/TTL lifecycle and name reuse, propagate storage failures to clients, and add forced-restart and disk-error tests.

## Operating boundary

Use mgx only for disposable data on a machine or network you trust. The default listener is loopback, but `--bind` can expose it; the server has no authentication or TLS. The process is single-node. The default in-memory mode loses data on restart, and the opt-in WAL currently has the lifecycle limitations above. Neither mode is a substitute for a managed or replicated database.

The product position, gates, and sequencing live in the [roadmap](roadmap.md). Atlas comparison context is in [positioning research](agent-db-positioning.md); benchmark methods and historical results are in [performance notes](perf-campaign.md).
