# mgx product roadmap

Reviewed 2026-11-27 against the current workspace and local verification record.

## Product goal

Make it straightforward for a test runner, CI job, or coding agent to load one document fixture and get an isolated, disposable database branch on the same machine. The intended value is repeatable local fan-out with low setup overhead and no cloud dependency. This is a product hypothesis, not yet a validated differentiator: hosted ephemeral MongoDB already covers the simpler need for one temporary database.

The goal is a useful local branch tool with the MongoDB driver behavior the target workflows need. It is not full MongoDB parity, a hosted database, or a production system of record.

## Current state

The core pieces exist: a local wire-protocol server, copy-on-write database forks, in-process TTL cleanup, document-only BSON/JSON seeding, and CLI operations to run, fork, inspect, and drop branches. The `branch` URI bug is fixed, duplicate branch names are rejected before the experimental WAL records a fork base, TCP and the local socket share a connection cap, and shutdown drains active connections for up to five seconds. A two-branch shell example checks write isolation and cleans up branches on exit; local live success, simulated worker failure, and short-lived TTL cleanup are covered. A density example exercises 1,000 branches from a 10,000-document seed. A new three-run local comparison measured the fixture branch/write/drop lifecycle at 5/39/379 ms for mgx and 41/139/1,537 ms for MongoDB at 1/10/100 branches. This supports the local fan-out hypothesis on one generated fixture; representative CI and team workloads remain to be validated.

The WAL lifecycle is not yet safe to present as restart-durable: drop and TTL events are not persisted, which can restore deleted or expired branches after restart. The branch example has not yet been run in a supported CI environment against a representative fixture. A later four-worker mixed-workload candidate measured 1.060× MongoDB's median throughput and won 19/22 trials, while three trials favored MongoDB. Its 64-row parity follow-up recorded 63 wins and one close loss. Both results need repeated validation; the single-client campaign does not establish concurrent throughput. See [readiness](readiness.md) and [performance notes](perf-campaign.md).

## Work in order

### P0 — Make branch setup dependable — implemented, regression tests added

- [x] Correct `mgx branch` URI generation for standard MongoDB URIs, including the target database path and supported URI options.
- [x] Keep plain-text output machine-readable and make `--json` return the same valid URI and branch metadata.
- [x] Add regression coverage for URI input variants, TTL parsing, plain/JSON branch output, driver connections, write isolation, and duplicate-fork recovery metadata.
- [x] Apply one process-wide connection budget to TCP and local socket listeners; drain active connections with a bounded shutdown window.

**Exit condition:** a driver can take the emitted URI unchanged, connect to the new branch, and run a smoke query. The same is covered for both output formats.

### P0 — Keep the optional WAL outside the launch contract

- [x] Mark `--data-dir` experimental and disclose that drops, branch TTLs, and some storage failures are not restart-safe.
- [x] Keep the supported launch workflow on the default in-memory disposable mode.
- [ ] Promote WAL only after lifecycle persistence, error propagation, and forced-restart tests are complete.

**Exit condition:** users can clearly distinguish the supported disposable workflow from experimental WAL behavior. This boundary is documented and the CLI warns when WAL mode is selected.

### P1 — Ship a usable test/CI recipe

- [x] Add an example that seeds a template, creates concurrent branches, connects independent workers, verifies their writes do not cross, and removes the branches.
- [x] Make cleanup run on successful and failing jobs; document how TTL handles abandoned branches and how to size it.
- [x] Explain how to create indexes and collection options on the template before forking, since `--seed` imports documents only.
- [x] State the trusted-host boundary beside the recipe: no authentication or TLS, loopback by default.

**Exit condition:** the documented workflow runs as written in CI and leaves no named branches after normal completion or a simulated job failure.

The shell example is implemented and passed local success-path and simulated-worker-failure checks; a process-level test covers TTL cleanup while mgx remains running. The Linux CI job is configured to run the success path with a seeded fixture; its hosted result remains open.

### P1 — Validate the performance claim that matters

- Measure full fixture-to-test-to-cleanup time, branch creation and cleanup latency, memory before and after branch divergence, and throughput under 1, 10, and 100 concurrent branches.
- Compare the same fixture and test operations with a local MongoDB instance. Track a hosted ephemeral-cluster comparison separately as a workflow and provisioning-cost comparison, since the environments differ.
- Repeat runs and publish the commands, versions, host details, data size, branch write rate, and spread. Keep single-client latency results separate from concurrency results.

**Progress:** the first repeatable local comparison is complete. It measured a 10,000-document fixture, one write per branch, and cleanup for 1/10/100 concurrent branches against MongoDB `$out` plus index creation. The three-run medians favored mgx on the measured lifecycle; the method and raw results are recorded in the [fan-out report](../scripts/perf-campaign/results/2026-11-27/branch-fanout.md). RSS deltas were noisy because MongoDB retained cache allocations between samples.

**Exit condition:** repeat the comparison with representative CI and team fixtures and see a material benefit in end-to-end setup time, resource use, offline operation, or operator effort. If there is no clear benefit for those teams, narrow the product to a local test utility instead of claiming a general agent-database advantage.

### P2 — Validate fit before broadening compatibility

- Run the recipe with a small number of real CI and agent workloads and collect missing driver operations, seed formats, and lifecycle needs.
- Implement only the compatibility and import gaps that block those workflows; maintain explicit limits for unsupported features.
- Verify supported OS builds and actual release artifacts, including static musl Linux x64/ARM64, installation, checksums, startup, graceful shutdown, and crash/restart behavior for each advertised mode. Do not advertise durable lifecycle guarantees until the WAL gate above passes.

**Exit condition:** users can reproduce their workflow from the docs, branch lifecycle behavior is dependable, and release claims are backed by artifact checks.

## Deliberately outside the goal

Replication, failover, sharding, point-in-time recovery, hosted cluster provisioning, multi-tenant security, and broad feature parity are not on the roadmap for this product direction. Revisit scope only when concrete user workflows justify it.

## Decision rule

Continue investing in branch fan-out only if teams repeatedly need multiple copies of one fixture and mgx improves a measured part of that workflow. Atlas remains the straightforward choice for a hosted, real MongoDB scratch database. The current [positioning research](agent-db-positioning.md) records the comparison and sources; [readiness](readiness.md) records launch gates.
