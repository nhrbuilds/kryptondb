# KryptonDB readiness

This page states where KryptonDB 1.0.0 stands, which claims are measured, and
what is still open. Every number here is a measurement; the record behind it
is linked.

MongoDB is a registered trademark of MongoDB Inc. KryptonDB is an independent
project. It is not affiliated with, endorsed by, or sponsored by MongoDB Inc.
"MongoDB-compatible" here means that the server speaks the wire protocol
MongoDB drivers use and answers a tested subset of MongoDB's commands and
behaviour; [what is not included](using-kryptondb.md#what-is-not-included)
lists the limits.

## Current assessment

**Stable for the supported local disposable workflow.** KryptonDB 1.0.0 is a
single-process, loopback-bound document database with copy-on-write branches,
an idle time limit on each branch, and a CLI that creates, lists and removes
them. The supported product path is the default in-memory mode, where data
and branches are disposable by design; the opt-in write-ahead log
(`--data-dir`) is experimental and outside that contract.

The version is `1.0.0`, the licence is Apache-2.0, and the reference server
every compatibility measurement is taken against is **mongod 9.0.9**.

The workspace builds and tests clean: `cargo fmt --all --check`,
`cargo check --workspace --all-targets --locked`,
`cargo clippy --workspace --all-targets --locked -- -D warnings` and
`cargo test --workspace --locked` each exit 0 — the suite runs **1,310 tests
across 164 test binaries, with no failures**. The differential harness
compares **694 cases** between KryptonDB and a live mongod 9.0.9 and reports
**no divergence**. The cases it does not match are recorded as known gaps or
deliberate differences, each with its reason (below); the run committed
beside the measurement campaign is this same 694-case set.

## What is measured, and against what

| what | how | where the record is |
| --- | --- | --- |
| the field set each command refuses | a per-command probe of the closed field sets, and the table the router refuses on, generated from it | [`strictness-matrix.json`](../scripts/perf-campaign/results/2026-12-12/strictness-matrix.json) |
| semantic parity, case by case | `scripts/perf-campaign/ci_differential.py` against a live mongod; it fails on any semantic difference | [`differential-raw.txt`](../scripts/perf-campaign/results/2026-12-12/differential-raw.txt) |
| per-operation speed | 22 workloads at three scales, each measured in both orders, median of three runs | [`per-op-matrix.md`](../scripts/perf-campaign/results/2026-12-12/per-op-matrix.md) |
| the `$text` tables, the date parser, the zone table, the hashed key | a probe hands each case to a live server and a checker re-reads the answer | `scripts/perf-campaign/` and the module tests |

**The performance result, as recorded.** 64 rows across the three scales,
**64 at or above 1.00×** mongod 9.0.9 and **0 below**, with a median of the
64 row medians of **1.54×**; 33 rows are at or above 1.50× and 24 at or above
2.00×. The closest row is the projected-range read at 1.01× (14.9 ms against
16.6 ms), which reads 1.25× when re-measured alone with twenty samples; one
of the 192 single measurements behind the medians is below 1.00×, at 0.82×.
Nothing is smoothed over.

**What the differential harness does not match, and why.** The harness lists
**1 known gap** — a point on the interior of a LineString, which mongod
reports as intersecting and KryptonDB matches only at a vertex — and **7
deliberate differences**, where KryptonDB's answer is chosen and the harness
records why. A deliberate difference is excused only on a run where the two
servers actually differ, so the committed run excused 6 of the 7. A known
gap is a defect with a name; it is not a case that was weakened to pass.

**Where the compatibility surface stops.** The measured gap is almost
entirely the control plane: the commands that belong to replica sets,
sharded clusters, authentication, Atlas Search, queryable encryption and
cluster-level administration are not implemented and are not in the
project's purpose. KryptonDB also answers some things mongod refuses and
refuses some things mongod accepts; the strictness matrix above is the
measured list in both directions.

## Remaining gates

These are the claims that are **not** fully verified yet:

1. **Representative-workload evidence.** Branch creation, one worker write
   per branch and cleanup have been measured on generated fixtures at
   1/10/100 branches. That is one-host evidence with a synthetic fixture;
   it is not a real team workload, and it should be repeated with a
   representative one before a performance claim rests on it
   ([method and raw data](perf-campaign.md)).
2. **A driver connection against the packaged archives.** The archive
   checks verify the checksum, unpack the archive, check the Linux
   architecture, and start the server to a `ready` state. No driver has
   connected to a packaged archive on an advertised platform.
3. **Fit with teams.** Whether local branch fan-out solves a recurring
   problem for teams that also have hosted ephemeral MongoDB available is a
   product question, not a measurement this repository can settle.

## What KryptonDB is not

- Not a replacement for MongoDB or Atlas, and not a system of record.
- No replication, failover, sharding, point-in-time recovery, hosted
  provisioning, or multi-tenant security.
- No authentication and no TLS. The server binds loopback by default;
  `--bind` can expose it, and should not.
- The default mode holds data in memory: a restart clears databases and
  branches. The opt-in WAL is experimental — branch expiry and database
  removal are not restart-safe in that mode, and some storage errors may
  fail to reach clients.

## Dependencies and advisories

The CLI and the driver-backed tests use the official `mongodb` 3.x driver,
which links the patched `rustls` 0.23 line. `cargo audit` reports no
vulnerabilities. It lists unmaintained crates with no fixed upgrade (`im`,
`chrono`, `chrono-tz`, `bitmaps`, `sized-chunks`, `derivative`); `im` carries
an `OrdSet` aliasing advisory and KryptonDB uses `im::OrdMap` and
`im::HashMap` only. Those exceptions are recorded in `deny.toml`, and
`cargo deny check` passes with them — the licence inventory is in
[dependency-and-data-inventory.md](dependency-and-data-inventory.md).

## Operating boundary

Use KryptonDB only for disposable data on a machine or network you trust.
The process is single-node. Neither mode is a substitute for a managed or
replicated database.

The product position, goals and sequencing live in the [roadmap](roadmap.md).
The comparison with Atlas agent databases is in
[positioning research](agent-db-positioning.md); measurement methods are in
the [performance notes](perf-campaign.md).
