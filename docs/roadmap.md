# KryptonDB roadmap

Last reviewed 2026-12-21.

## Product goal

Make KryptonDB the fastest MongoDB-compatible database for agents: fastest
forking, isolated per-agent databases, and materially faster than MongoDB on
the operations agents actually run.

MongoDB is a registered trademark of MongoDB Inc. KryptonDB is an independent
project. It is not affiliated with, endorsed by, or sponsored by MongoDB Inc.
"MongoDB-compatible" here means that the server speaks the wire protocol
MongoDB drivers use and answers a tested subset of MongoDB's commands and
behaviour; [what is not included](using-kryptondb.md#what-is-not-included)
lists the limits.

The workflow it serves: developers who use MongoDB create many disposable,
writable database copies from one local fixture, so tests, CI jobs and coding
agents each use a branch without sharing writes. KryptonDB should make that
workflow fast to start, cheap to keep, cheap to clean up, and useful on a
developer's own machine.

This is a focused document database for disposable development workloads. It
is not intended to replace MongoDB as a system of record, to hold long-term
data, or to match every MongoDB feature. A branch is allocated like an
object, used for minutes, and discarded.

## Current state

`1.2.2` is the current release: the 1.2.0 engine with ten batches of
corrections and compatibility work from 1.2.1, plus one planner fix — a sort
whose order an index already provides is now answered by that index's walk
instead of a blocking sort — and no new features, no API change and no
store-format change. The workspace holds a MongoDB wire
protocol server, a copy-on-write document engine, a CLI, document-only BSON
and JSON seeding, branch commands, in-process idle TTL cleanup, the
`kryptondb agent` surface, and a supported durable store: a server started
with no flags keeps everything in memory and writes nothing to disk, while
`--data-dir` keeps the data — `.kryptondb/data` under the current directory is
the suggested path — and `kryptondb reset --data-dir` removes it. The
[readiness notes](readiness.md) state what is measured and what is still
open; the [per-operation matrix](../scripts/perf-campaign/results/2026-12-13/per-op-matrix.md)
records where performance stands against mongod 9.0.9.

## Version plan

### 1.0.x: fixes for the supported workflow

Maintainer work:

- Fix confirmed failures in supported branch workflows without changing
  documented behaviour.
- Keep install and release artifact checks green on every advertised
  platform.

Contributor work:

- Add a regression test with each fix.
- Report failures with the command, platform, and error output.

Completion checks:

- Each change has a regression test and no documented limit regresses.

### 1.1.x: respond to real workflows

Maintainer work:

- Collect feedback from developers using KryptonDB with MongoDB applications.
- Prioritise the driver commands, seed formats, CI integrations and lifecycle
  behaviour that block those users.
- Measure branch setup and cleanup with representative fixtures before making
  new performance claims.
- Close the named known gaps in the differential harness, each with a
  regression test that asserts mongod's own answer.

Contributor work:

- Add compatibility tests based on small, reproducible application workflows.
- Build integrations only when they remove setup work for a concrete test or
  CI flow.
- Share anonymised fixture shape and repeatable measurements when reporting
  performance or memory needs.

Completion checks:

- Each release item is linked to a reported workflow or a measured
  maintenance need.
- New compatibility behaviour has regression tests and documented limits.
- Performance claims include reproducible commands, workload details, and raw
  results.

### 1.2.x: engine performance, standalone CLI, durability tooling, and query parity

Completed on the `v1.2.0` line:

- **O(write-set) multi-document transaction commit:** transaction commits apply
  only modified keys rather than cloning entire collections, keeping 1-doc
  commit latency flat across 1,000 to 100,000 documents (1.53×–2.39× faster
  than mongod 9.0.9 on 3-run medians).
- **Concurrency, online indexing, and off-lock checkpoints:** reduced lock
  contention across mixed read/write workloads, non-blocking 3-phase online CoW
  index builds, and off-lock CoW checkpoint snapshots.
- **Query and aggregation performance:** raw-BSON projection fast path for
  indexed scans, `$or` multi-branch index union and `hint` enforcement,
  hash/index-accelerated `$lookup` (including pipeline `$lookup`),
  stack-scoped compile-once `$where`, and stable ~334 B/doc marginal RSS at
  500,000 documents.
- **Standalone OP_MSG CLI and DX:** replaced the shipped `mongodb` client
  dependency in `kryptondb-cli` with KryptonDB's own `kryptondb-protocol`
  OP_MSG client (zero shipped MongoDB, Inc. crates, -17.2% smaller release
  binary), added `kryptondb fsck --data-dir [--json]`, stderr-only logging
  with `--log-format text|json`, streaming Canonical Extended JSON `--seed`
  (batched >100k docs, Int32 JSON integers, binary subtypes preserved),
  worktree-safe `kryptondb agent setup`, and Docker / Homebrew / Scoop
  packaging templates.
- **Durability, parity, and clean-room hygiene:** hardened WAL/checkpoint crash
  recovery, expanded query/aggregation/wire compatibility (694/694 differential
  cases clean in both in-memory and durable modes), and a clean-room
  IP/license/trademark audit.

### 1.2.x: the corrective maintenance release

Completed on the `v1.2.1` line (2026-12-21):

- **Correctness:** a transaction now aborts on a failed statement, an indexed
  range keeps every row, a partial or sparse index no longer drops rows from a
  sorted read, `unique`/`sparse` given as truthy values are honoured, plain
  writes to a missing namespace answer zero, an unknown aggregation stage is
  refused under inline `explain`, a numeric update path names a field, a dotted
  predicate through an array answers per element, a zero cap keeps documents,
  and a collated `_id` is unique.
- **Compatibility:** same-key indexes may differ in `unique`/`sparse`/
  `partialFilterExpression`/`collation`, `hidden` and `collMod`'s index
  options apply, transaction and session numbers answer the reference's codes
  and labels, a TTL is stored as the reference's 32-bit integer, and the admin
  commands a client library drives (`usersInfo`, `rolesInfo`, `logLevel`, the
  FCV code, `createIndex`, a closed `collMod` field set) answer the
  reference's way.
- **Performance:** a find sorted on `_id` walks the primary key — **35.7 ms to
  0.20 ms** at 200,000 documents against the reference's **0.24 ms** — and a
  collated collection gets the same walk in collator order.
- **Reliability:** `dropDatabase` is crash-atomic, a drop no longer fails when
  a checkpoint lands in the same window, and recovery removes directories that
  cannot be a database.
- **Measured:** the 2,500-case deterministic corpus moves from **1,387 to
  1,546** matches with no case moving backwards; the workspace suite from
  **189 suites / 1,513 tests** to **199 suites / 1,614 tests**. What stays open
  is named in the changelog's known limits and the campaign record.

### 1.3.0: cross-platform verification, deeper driver coverage, and observability

Planned after `1.2.1`; nothing on this list is done yet. Each deliverable
states the outcome a reader can check when it ships. The `1.2.1` line closed
part of the parity set the `v1.2.0` verification named — `$where` inside an
aggregation `$match` and an unknown stage under inline `explain` are fixed —
and the edges below are what remains, carried here rather than into another
patch release.

**Carried in from the `v1.2.0` line**

- **`kryptondb ls` on foreign servers:** the human table falls back to
  plain `listDatabases` rows instead of printing headers with none, which
  `--json` already answers.
- **`$merge` on a duplicate `on` value:** two input documents landing on the
  same `on` value are refused with the reference's duplicate-key code instead
  of resolving last-writer-wins.
- **`$out` onto a time-series target:** the write goes through the staged
  swap path rather than the old clear-and-insert path.
- **`singleBatch` replies:** composed against the byte budget, answering the
  too-large error (10334) rather than capped by document count.

**Cross-platform release verification**

- **musl static Linux builds:** the linux x86_64 release ships a fully
  static musl binary beside the default build, covered by the installer's
  checksum check.
- **macOS and Windows CI green:** the durable-restart job and the
  packaged-archive driver round trip are green on macOS and Windows
  alongside linux x86_64, closing the per-platform caveats the
  [readiness notes](readiness.md#remaining-gates) carry.
- **Automated release publishing:** a tag fills the Homebrew and Scoop
  packaging templates the `v1.2.0` line shipped and publishes them from the
  release workflow, with no manual step.

**Broader query and driver depth**

- **Multi-driver matrix:** the write-and-read driver round trip is recorded
  for Python, Node.js, Go, and Java clients against one server build.
- **Streaming aggregation execution:** very large groups and sorts stream
  instead of materialising, with no documented limit regressing.

**Real-team workflow benchmarks and observability**

- **Real-suite benchmark:** the workflow record gains a run on a real
  team's test suite beside the generated fixture, with the same method and
  raw output.
- **Optional metrics export:** Prometheus/OTLP metrics a user turns on,
  off by default.
- **Multi-client throughput:** tuning past the 4-thread parity the campaign
  measured, by the same measurement method.

**Optional CLI client extensions**

- Interactive query mode or richer standalone `WireClient` subcommands,
  only if developer workflows call for them.

Completion checks:

- macOS and Windows count as verified only when their release steps are
  green on them.
- Each parity edge closed has a differential case that asserts mongod's own
  answer.
- Each performance claim ships with reproducible commands, workload
  details, and raw results.

Explicit non-goals carried forward:

- Replication, failover, and sharding.
- Authentication, authorization, and TLS termination.
- External disk spilling for oversized sorts or aggregations.

Named in the v1.2.0 verification and left out of scope here: the `$or`
explain plan shape (informational; drivers do not consume explain) and the
Go driver's transaction step under `directConnection` (a driver and
replica-set quirk, not a KryptonDB gap).

### Done in 1.1.x: the durable mode, supported

The write-ahead log is out of this list and into the product as a supported
opt-in mode. A drop or a rename is written down before it takes effect, a
branch keeps its absolute expiry across a restart, pins, seals, memory
ceilings and grace deadlines are stored with the database they belong to, a
storage error fails the command instead of hiding in a log line, and a
forced-restart job runs on ubuntu, macOS and Windows. `--data-dir` names the
store (`.kryptondb/data` is the suggested path, removed by `kryptondb reset
--data-dir`), and the default stays in memory.

The store is the supported opt-in, not the default: `kryptondb run` stays
in memory, and `--data-dir` keeps the data. The measurement says what turning
it on costs — about 10% on a cold start — and what it buys, a store that
comes back in 135 ms instead of reloading the fixture. Two caveats stay on the
record until they are answered: no test cuts power, and macOS and Windows are
unexercised until the durable-restart job is green on them.

## Where the measured work stands

The per-operation campaign is the current answer to "is it fast enough". On
2026-12-13, against mongod 9.0.9 on one host, in the default mode, 22
workloads were measured at three scales, each in both orders: **64 rows, all 64
at or above 1.00×**, with a median of the row medians of 1.64×, 35 rows at or
above 1.50× and 28 at or above 2.00×. The `count` rows read 2.82×–7.11×,
`distinct` 2.84×–3.28× and the `$match` + `$count` scan 6.53×–36.35× depending
on scale, and `$lookup` + `$count` reads 2.62×–7.44× because a `$count` that
follows a `$lookup` skips the join. The closest row is small `sort s:-1 limit 100 (p50)` at 1.06×, and
`dropDatabase` reads 2.05×–4.21× because the drop hands the state to a retire
queue that frees it off the command path.
The
[matrix](../scripts/perf-campaign/results/2026-12-13/per-op-matrix.md) names
every row and says what each measurement is.

The workflow question — how long a worker waits for its own copy, and how long
a parallel suite takes — is measured on KryptonDB's shipped default, the
in-memory mode. On 2026-12-13, on an app-shaped 50,000-document fixture,
KryptonDB answered a first read on a private copy **3.77×** sooner than
mongod 9.0.9 from an empty host (606 ms against 2260 ms) and finished the same
70-operation suite **3.21×–4.55×** sooner at 1, 10 and 50 parallel workers.
The win is the copy: a fork costs microseconds where mongod's `$out` plus
index rebuild costs hundreds of milliseconds, and every one of the mix's query
shapes reads 1.04×–1.55×, so the queries are not what decides the suite's
time. The opt-in store is measured on two cold rows of its own: about 10%
slower to start than the default when the store is empty (**0.91×**), and
**5.84×** ahead of a mongod dbpath when the store already holds the fixture
(135 ms against 789 ms), because the checkpoint carries the built indexes and
a restart installs them instead of rebuilding them. The
[workflow record](../scripts/perf-campaign/results/2026-12-13/workflow-bench.md)
holds the tables, the raw output and the caveats, and the
[performance notes](perf-campaign.md#the-workflow-measurement) say how to
reproduce it.

## Outside the current goal

Replication, failover, sharding, point-in-time recovery, hosted database
provisioning, multi-tenant security, and full MongoDB parity are outside the
current product goal. Revisit scope when user workflows make a specific need
clear.
