# KryptonDB roadmap

Last reviewed 2026-12-12.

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

`1.0.0` is the first public release. The workspace holds a MongoDB wire
protocol server, a copy-on-write document engine, a CLI, document-only BSON
and JSON seeding, branch commands, in-process idle TTL cleanup, the
`kryptondb agent` surface, and an experimental write-ahead log. The
[readiness notes](readiness.md) state what is measured and what is still
open; the [per-operation matrix](../scripts/perf-campaign/results/2026-12-12/per-op-matrix.md)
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

### Later: optional WAL support

Promote the write-ahead log only if users need restart recovery for
disposable branches. Before that, persist database drops and TTL lifecycle
events, propagate storage errors to clients, and add forced-restart and
disk-error tests. Until those checks pass, keep the WAL experimental.

## Where the measured work stands

The per-operation campaign is the current answer to "is it fast enough". On
2026-12-12, against mongod 9.0.9 on one host, 22 workloads were measured at
three scales, each in both orders: **64 rows, every one of them at or above
1.00×**. The `count` rows read 2.73×–6.52×, `distinct` 2.48×–3.15× and the
`$match` + `$count` scan 3.39×–6.47× depending on scale, and
`$lookup` + `$count` reads 2.92×–4.88× because a `$count` that follows a
`$lookup` now skips the join. The closest row is the projected-range read at
1.01×, 1.25× when re-measured alone. The
[matrix](../scripts/perf-campaign/results/2026-12-12/per-op-matrix.md) names
both and says what each measurement is.

The next performance question is not a single operation: it is end-to-end
agent startup and test-suite wall time, which no operation row answers.

## Outside the current goal

Replication, failover, sharding, point-in-time recovery, hosted database
provisioning, multi-tenant security, and full MongoDB parity are outside the
current product goal. Revisit scope when user workflows make a specific need
clear.
