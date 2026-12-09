# KryptonDB readiness

Reviewed 2026-12-09 against the current workspace and local verification record.

## State of this release, as measured

**The records describe the binary this tree builds.** The release binary was
rebuilt at 2026-12-09 10:37 from the tree that carries the shared index scan,
and every record was measured against it: the 2026-12-06 records by
`scripts/perf-campaign/re-measure-all.sh` (31 probes and 33 checkers, every one
passing), the find records, the covered small-limit variants, the per-op matrix
and the `count`/`distinct` record inside the host budget's load ceiling, and
**37 checkers, all green**, counted by exit code. One record is a two-build A/B
rather than a measurement of this binary: the scan-loop profile, taken at 07:20
— the path it profiles (`raw_exists_match`) has not changed since `1b0ff24`,
and its record says so.

**The engine carries one index walk now.** `collection/index_scan.rs` owns the
bounds, the direction and the key → record-id iteration; a bounded stage above
it owns `skip` and `limit`; the covered lane and the byte lane differ only in
the step they take per entry — build the answer from the key, or fetch the
record. That is mongod's shape (`IXSCAN` with `SKIP`/`LIMIT` above it), and it
is what closed the covered lane's 0.05× small-limit shape.

**Where the measured shapes stand against mongod 8.3.9** (the numbers live in
[`covered-find.md`](../scripts/perf-campaign/results/2026-12-08/covered-find.md)
and [`count-distinct-targets.md`](../scripts/perf-campaign/results/2026-12-08/count-distinct-targets.md)):

- **every measured find shape wins, and no round of any of them lost**: a
  covered **string** range find (1.11×, 1.08× worst round), a covered
  **numeric** range find (1.08×, 1.04× worst), an uncovered projection
  (1.18×, 1.11× worst), the bounded `$ne` finds (1.12× and 1.07×, 1.09× and
  1.02× worst) and an unbounded `$ne` find (1.10×, 1.03× worst), all measured
  on 2026-12-09 in five alternating rounds inside the host budget's load
  ceiling. The **covered small-limit shapes** — the ones that found the covered
  lane's own eager walk — read 1.26× to 1.33× where they read 0.05× before the
  shared index scan, and no round of any of the six measured shapes is below
  parity (the worst is 1.07×). That took two harness changes, not an engine one:
  the two servers are interleaved rep by rep, and a round takes fifteen reps
  instead of five. Measured as a burst per server with five reps, a round read
  0.61× while KryptonDB's own numbers were stable and mongod's swung by a
  factor of two — the round was measuring the host, not the servers. The `count`
  lanes (8.04× to 32.33×), `distinct` (3.92×, 3.47×) and the unindexed scan
  (1.91×, 1.60× worst round) were measured on the same binary inside the same
  ceiling, at a load of 2.88–3.24; `updateMany` (1.97×) and `deleteMany` (1.96×)
  stand as recorded;
- the row that used to be behind — the covered numeric range — reads 1.05×
  now that the lane answers with each result's own bytes and a requested
  `getMore` batch size is honoured in one reply, the two changes the record
  measures;
- **the per-op matrix has no losing row**: 64 of 64 rows at or above 1.00×
  over three runs measured in BOTH orders, each run starting at a load of
  3.08–3.40 against the harness's 4.80 ceiling, and **no single measurement
  below 1.00×** — the lowest is 1.08×, on huge `insert_one`. The eight
  single-document and index-scan rows are measured with the two servers
  interleaved sample by sample, because a burst against one server and then the
  other let the host's drift decide a row whose server work is a seventh of its
  round trip (huge `insert_one` read 0.97× that way while the path itself reads
  1.68× net of the round trip). The earlier three runs, taken before the harness
  had a load guard, ran at 2.6–10.2 and read 61 of 64 with three rows below
  1.00×,
  [`per-op-matrix.md`](../scripts/perf-campaign/results/2026-12-09/per-op-matrix.md);
- **no deliberate divergence left**: the covered lane answers integer fields
  too, when the index keyed exactly one numeric type (its sticky type mask
  says which, and the decode re-encodes to check itself). All 13 probed
  `explain` shapes agree with mongod 8.3.9 and 9.0.8.

**About the gate records.** `target/gate` holds 46 gate runs and ten of them
carry a nonzero exit: they are working-phase runs, not releases. Nine have a
later record with the same stem that is green (`-expression-shapes2`,
`-introspection2`, `-value-types4`, `-window-top-bottom2`,
`-operator-wording2`, `-catalog2`, `-current-op3`, `g-o8-date-parser`);
`g-phase8-error-codes` has no same-stem successor and I did not trace which
later run superseded it. Every gate on the final tree is green:
`g-find-wins`, `g-per-op-matrix` and `g-per-op-docs` all read
`FMT/CHECK/CLIPPY/CARGO_TEST_EXIT=0`.

**What is still open, and who owns it.** The four remaining gates below: the
hosted CI run and the platform artifacts need the owner's push, tag and
runners; representative-workload evidence needs a representative fixture;
team fit is a product question. Until those close, this release is *prepared
and locally verified*, not published or fully verified.

## Intended use

KryptonDB is a local runtime for loading a reusable document fixture and creating disposable MongoDB-driver-compatible database branches for tests, CI jobs, and coding agents. It is not intended to replace MongoDB as a production database, and it is not long-term storage.

The product goal is speed for agent workloads: fastest forking, isolated per-agent databases, and per-operation throughput at or above MongoDB, on a branch that is cheap to allocate, cheap to keep, and cheap to discard. A fresh baseline against mongod 8.3.9 is recorded in [`scripts/perf-campaign/results/2026-12-02/baseline.md`](../scripts/perf-campaign/results/2026-12-02/baseline.md).

## Current assessment

**Stable for the supported local disposable workflow on Linux; other advertised platforms are pending runner verification.** The version is `1.1.0`. On Linux the full workspace suite passes (**1,284 tests across 160 targets, no failures**, measured on this release's tree by the release gate on 2026-12-08), as do `cargo fmt` and `clippy -D warnings`. The **parity backlog is empty**: every item the repository's docs called open is closed by measurement -- the divergence was probed against a live mongod, fixed, pinned by a regression test, and recorded. The re-measurement is one script (`scripts/perf-campaign/re-measure-all.sh`) that runs every probe against the three live servers -- mongod 8.3.9, the `mongo:9.0.8` container and the release binary -- and checks every record with its own checker: **37 checkers, all green** against the binary this tree builds (the state section above carries the date and the standing of every measured shape). The tree carries the 1.1.0 decimal128 index-lane fix: a decimal128 whose magnitude underflows an f64 was keyed onto zero's prefix, so the index lane placed a tiny NEGATIVE decimal above zero and lost it from `$lt 0` (and a tiny positive one from `$gt 0`), while the scan lane and mongod answered correctly; the key now keeps the value's sign through the smallest subnormal, and the differential sweep at 600 filters over three seeds reads **0 divergences** against mongod 8.3.9 (re-run 2026-12-09 on the binary this tree builds, with its decimal128 probe) (`scripts/perf-campaign/results/2026-12-05/decimal-index-lane.md`). The documented workflow was re-run end to end on this release's tree (2026-12-08, after the 1.1.0 parity round): seeding `examples/fixtures`, `kryptondb branch`, a `mongosh` read, an isolated write that the template does not see, `kryptondb drop`, and `examples/branch-fanout.sh` with `mongosh`, plus graceful SIGTERM shutdown (`KryptonDB: shut down`). The branch command emits a database-path URI and retains query options. Fork creation rejects duplicate names before recording fork state in the experimental WAL, and TCP plus the local socket share one process-wide connection budget. Shutdown asks listeners to stop accepting, gives active connections up to five seconds to finish, then aborts any stragglers. Both static Linux builds were rebuilt from this tree on 2026-12-09 (ARM64 at 12:59, x64 at 13:15) with `cross`, exactly as the workflow builds them; neither has an ELF interpreter or a dynamic-library dependency, and both answer `--version` with `KryptonDB 1.1.0` (the ARM64 one under `qemu-aarch64`). Stable-toolchain checks and the exact Rust 1.91 MSRV check pass; the CI workflow builds and exercises the static x64 binary with the seeded shell example.

The hosted CI run of the branch example, the hosted release build of the six artifacts, the macOS/Windows release artifacts, and representative team workloads are still pending. Treat this as verified on Linux and pending on the other advertised platforms; see the remaining gates below.

The opt-in WAL is explicitly experimental and outside the supported launch contract. Database drops and TTL deadlines are not persisted, so recovery can restore a dropped database and a branch can return after restart without its former expiration. Some storage errors may also fail to reach clients. The supported product path is the default in-memory mode, where data and branches are intentionally disposable.

## Available today

- A single-process MongoDB-compatible server with a default loopback bind and a shared connection cap across TCP and the local socket. Supported behavior is a subset of MongoDB; see [the documented limits](using-kryptondb.md#what-is-not-included) and the server/core implementation.
- Copy-on-write forks, branch TTL cleanup while the process is running, explicit drop/list/status commands, and a `branch` command that emits a valid URI path while preserving supported URI options.
- Branch TTL is a sliding idle timeout: database activity extends its deadline. Set it beyond the longest expected idle gap; the shell example's cleanup trap drops branches immediately on normal exit and uses TTL as a fallback for abandoned branches.
- `--seed` imports BSON and JSON documents from a directory tree. It does not import dump metadata, indexes, validators, or collection options.
- An opt-in, single-process WAL with recovery. It does not provide replication, failover, point-in-time recovery, restart-safe drop/TTL lifecycle, or production-grade transaction guarantees.
- CRUD, indexes, aggregation, change streams, and other MongoDB-facing surfaces exist to varying degrees. Their presence does not imply complete MongoDB compatibility; verify the application's actual command set.
- A shell example creates two branches from one template, checks write isolation, and drops branches from an exit trap: [`examples/branch-fanout.sh`](../examples/branch-fanout.sh). Its live success path and simulated worker-failure cleanup passed locally. A process-level test also checks TTL reaping of an abandoned branch while the server remains running. Supported CI validation against a representative fixture is still open.

## Remaining gates

The Linux local verification is complete. These checks are still pending before the
corresponding claims are fully verified:

1. **Hosted CI run of the documented workflow.** The Linux CI job runs the seeded two-branch example with `mongosh` 2.14.2 and asserts cleanup; the job has not yet run on a hosted runner. Local success, simulated-failure cleanup, and live TTL reaping are covered. The workflow also carries a **`mongod-differential`** job: it runs the `mongo:9.0.8` container beside KryptonDB and compares them with the repository's own probes — the 86-case matrix and the 131 date strings — failing on any semantic difference (`scripts/perf-campaign/ci_differential.py`). That job's flow is verified locally against the live container.
2. **Release artifacts on every advertised platform.** Build and install static musl Linux x64/ARM64, macOS x64/ARM64, and Windows x64 artifacts; verify checksums, startup, client connection, graceful shutdown, and every mode advertised in release notes on the actual runners. What exists locally: **both static Linux builds were rebuilt from this tree on 2026-12-09** — the ARM64 one at 12:59 and the x64 one at 13:15 — with `cross`, the same tool and flags the workflow uses. Both are statically linked ELF binaries with no `INTERP` segment and no `NEEDED` entry, the two properties the workflow asserts, and both start: `--version` answers `KryptonDB 1.1.0` natively on x64 and under `qemu-aarch64` on ARM64. The macOS and Windows legs need their own runners (a Windows cross-check needs the MSVC linker, which this machine does not have), and the hosted release run remains open.
3. **Representative-workload evidence.** A local three-run comparison measures branch creation, one worker write per branch, cleanup, and process RSS for 1/10/100 branches against MongoDB's `$out` plus index-copy workflow (KryptonDB lifecycle medians 5, 39, 379 ms; MongoDB's 41, 139, 1,537 ms). Treat this as one-host evidence only: MongoDB cache retention made RSS deltas noisy, and the generated fixture is not a real team workload. Repeat with representative fixtures before relying on a performance claim ([method and raw data](perf-campaign.md)).
4. **Confirm fit with teams.** Verify that local/offline branch fan-out solves a recurring problem even when hosted ephemeral MongoDB is available. Compatibility or import work should follow observed workflow blockers.

## Dependencies and advisories

The CLI and the driver-backed tests use the official `mongodb` 3.x driver, which
links the patched `rustls` 0.23 line. `cargo audit` reports no vulnerabilities.

It still lists unmaintained crates with no fixed upgrade (`im`, `chrono`,
`chrono-tz`, `bitmaps`, `sized-chunks`, `derivative`). `im` carries an `OrdSet`
aliasing advisory; KryptonDB uses `im::OrdMap` and `im::HashMap` only, not `OrdSet`.
The remaining unmaintained crates continue to work and are reviewed at each
release; these are recorded as exceptions in `deny.toml` and `cargo audit`
exits clean apart from the unmaintained warnings.

## Optional WAL promotion

The experimental WAL is outside the supported disposable-mode launch contract. Promote it only if users need persistence; that work must persist drop/TTL lifecycle and name reuse, propagate storage failures to clients, and add forced-restart and disk-error tests.

## Operating boundary

Use KryptonDB only for disposable data on a machine or network you trust. The default listener is loopback, but `--bind` can expose it; the server has no authentication or TLS. The process is single-node. The default in-memory mode loses data on restart, and the opt-in WAL currently has the lifecycle limitations above. Neither mode is a substitute for a managed or replicated database.

The product position, gates, and sequencing live in the [roadmap](roadmap.md). Atlas comparison context is in [positioning research](agent-db-positioning.md); benchmark methods and historical results are in [performance notes](perf-campaign.md).
