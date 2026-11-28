# mgx roadmap

Last reviewed 2026-11-29.

## Product goal

Help developers who use MongoDB create many disposable, writable database copies from one local fixture. Tests, CI jobs, and coding agents can use a branch without sharing writes. mgx should make this workflow simple to start, easy to clean up, and useful on a developer's own machine.

This is a focused document database for disposable development workloads. It is not intended to replace MongoDB as a system of record or to match every MongoDB feature.

## Current state

The workspace includes a MongoDB wire protocol server, a copy-on-write document engine, a CLI, document-only BSON and JSON seeding, branch commands, in-process idle TTL cleanup, and an experimental write-ahead log.

The README describes the quickstart, the supported workflow, and known operating limits. The branch example checks write isolation and cleanup. CI runs it on Linux. The local performance report compares one generated fixture on one host. Representative user workloads and release artifact checks on every advertised platform still need evidence.

The WAL is outside the supported disposable workflow. Drops and TTL expiry are not restart-safe, and some storage errors may not reach clients. See [readiness](readiness.md) before using it.

## Version plan

### 0.1.0-beta.2: clearer project and verified beta installs

Maintainer work:

- Keep crate boundaries clear and move command or server code into focused modules as it grows.
- Keep the README, architecture guide, contributor guide, readiness notes, and examples in sync with the code.
- Verify install scripts, checksums, static Linux binaries, startup, driver connection, branch creation, cleanup, and graceful shutdown on each supported runner.
- Correct documentation or release claims when a platform check exposes a gap.

Contributor work:

- Improve tests for branch creation, URI output, isolation, TTL, cleanup, and startup errors.
- Add small driver examples and seed examples that use supported behavior.
- Report installer and platform failures with the command, OS version, and error output.

Completion checks:

- CI passes on Linux, macOS, and Windows, including the Rust 1.91 check.
- The documented install path works on each advertised platform.
- A driver can connect to a branch, write isolated data, and remove it.
- Release archives start and report the expected version. Static Linux archives have no dynamic library dependencies.

### 0.1.0: stable release for local disposable workloads

Maintainer work:

- Close beta issues that affect supported branch workflows.
- Publish tested platform support, driver versions, and known behavior limits.
- Keep the default in-memory mode as the documented product path.

Contributor work:

- Add regression tests for confirmed failures in supported driver workflows.
- Improve examples for test runners and CI systems.
- Test release candidates on platforms not covered by maintainer machines.

Completion checks:

- Every advertised install path and platform has passed the beta artifact checks.
- Branch isolation, expiry, cleanup, startup failure, and graceful shutdown checks pass.
- Documentation explains the supported MongoDB behavior and the operating limits.
- No open beta issue blocks the intended local disposable workflow.

### 0.2.x: respond to real workflows

Maintainer work:

- Collect feedback from developers using mgx with MongoDB applications.
- Prioritize the driver commands, seed formats, CI integrations, and lifecycle behavior that block those users.
- Measure branch setup and cleanup with representative fixtures before making new performance claims.

Contributor work:

- Add compatibility tests based on small, reproducible application workflows.
- Build integrations only when they remove setup work for a concrete test or CI flow.
- Share anonymized fixture shape and repeatable measurements when reporting performance or memory needs.

Completion checks:

- Each release item is linked to a reported workflow or a measured maintenance need.
- New compatibility behavior has regression tests and documented limits.
- Performance claims include reproducible commands, workload details, and raw results.

### Later work: optional WAL support

Promote the WAL only if users need restart recovery for disposable branches. Before that, persist database drops and TTL lifecycle events, propagate storage errors to clients, and add forced-restart and disk-error tests. Until these checks pass, keep WAL behavior experimental.

## Outside the current goal

Replication, failover, sharding, point-in-time recovery, hosted database provisioning, multi-tenant security, and full MongoDB parity are outside the current product goal. Revisit scope when user workflows make a specific need clear.
