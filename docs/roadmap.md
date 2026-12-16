# KryptonDB roadmap

Last reviewed 2026-12-13.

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

`1.1.1` is the current release. The workspace holds a MongoDB wire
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

### 1.2.x: engine performance, crash-recovery tooling, and query parity

Deliverables on the `v1.2.0` line:

- **O(write-set) multi-document transaction commit:** transaction commits apply
  only modified keys rather than cloning entire collections, keeping commit
  latency flat from 1,000 to 100,000+ documents.
- **Concurrency and online indexing:** reduced lock contention across mixed
  read/write workloads and non-blocking concurrent index builds.
- **Query and aggregation performance:** raw-BSON projection fast path for
  indexed scans, improved `$or` and `hint` planning, hash/index-accelerated
  `$lookup` (including pipeline `$lookup`), and lower per-document memory
  overhead.
- **Durability and verification:** `kryptondb fsck` store verification,
  hardened WAL/checkpoint crash recovery, and expanded aggregation, window,
  and wire-protocol compatibility verified against live mongod 9.0.9.

Remaining readiness gates carried forward:

- Green durable-restart CI and packaged-archive driver round trips on macOS
  and Windows in addition to linux x86_64.
- Repeating the workflow benchmark on real team test suites alongside the
  generated app-shaped fixture.

Explicit non-goals for `1.2.x`:

- Replication, failover, and sharding.
- Authentication, authorization, and TLS termination.
- External disk spilling for oversized sorts or aggregations.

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
