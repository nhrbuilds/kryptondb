# KryptonDB readiness

This page states where KryptonDB 1.2.1 stands, which claims are measured, and
what is still open. Every number here is a measurement; the record behind it
is linked.

MongoDB is a registered trademark of MongoDB Inc. KryptonDB is an independent
project. It is not affiliated with, endorsed by, or sponsored by MongoDB Inc.
"MongoDB-compatible" here means that the server speaks the wire protocol
MongoDB drivers use and answers a tested subset of MongoDB's commands and
behaviour; [what is not included](using-kryptondb.md#what-is-not-included)
lists the limits.

## Current assessment

**Stable for the supported local disposable workflow.** KryptonDB 1.2.1 is a
single-process, loopback-bound document database with copy-on-write branches,
an idle time limit on each branch, and a CLI that creates, lists and removes
them. The default is in memory: a server started with no flags writes nothing
to disk, and a restart clears every database and branch, so the data and the
branches are disposable by design. Keeping the data is the supported opt-in
mode: `--data-dir <path>` keeps a store and restores it on the next start, and
`kryptondb reset --data-dir <path>` removes it.

The version is `1.2.1`, the licence is Apache-2.0, and the reference server
every compatibility measurement is taken against is **mongod 9.0.9**.

The workspace builds and tests clean: `cargo fmt --all --check`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --locked`,
`cargo clippy --workspace --all-targets --locked -- -D warnings` and
`cargo test --workspace --locked` each exit 0 — the suite runs **1,614 tests
across 199 test suites, with no failures**. The differential harness
compares **694 cases** between KryptonDB and a live mongod 9.0.9 and reports
**no divergence**. The cases it does not match are recorded as known gaps or
deliberate differences, each with its reason (below); the run committed
beside the measurement campaign is this same 694-case set.

Beyond that harness, the compatibility campaign compared the server with the
same reference case by case over a much larger deterministic set, and that
record is what the 1.2.1 corrections were written against. The 2,500-case
deterministic corpus that can be replayed after a change stands at **1,546
matches of 2,500** after 1.2.1, up from **1,387** before it, with no case
moving the other way. A match is not a clean bill: the corpus's remaining
differences are recorded in the campaign, and the known-limits section of the
[changelog](../CHANGELOG.md) names the ones this release chose to leave open.

## What survives a restart, and what does not

In the default mode nothing does: the server holds everything in the heap, a
restart starts empty, and that is the whole contract the server makes. The rest
of this section is the opt-in durable mode, `--data-dir <path>`.

The store is the write-ahead log and its checkpoints under the directory
`--data-dir` names; `.kryptondb/data` is the path the documentation suggests,
kept out of version control. After a restart, including one after a process
killed mid-write, the store restores the databases and their catalogue:

- **Data.** Databases, collections, documents, indexes, views and time-series
  collections.
- **Catalog and lifecycle.** Index definitions, validators and collection
  options; a dropped database stays dropped and a renamed collection stays
  renamed; pins, seals, per-database memory ceilings and grace deadlines.
- **Branches.** Each branch's absolute expiry, restored in the past when it
  ran out while the server was down, so the branch goes on the first reap
  rather than getting a fresh limit.

**What a restart does not guarantee is the last moment of acknowledged
writes**, and the campaign measured it rather than assuming it: recovered
stores were missing acknowledged writes in **22 of 50** and **206 of 500**
buffered cycles, every one of them inside the 100 ms flush window. At
`--durability fsync` the same runs lost no acknowledged write.

Three things are process state and are gone after any restart, and the suite
tests that they are:

- **Sessions.** A client reconnects and opens new ones.
- **Cursors.** An open cursor cannot be resumed; the query runs again.
- **In-flight transactions.** A transaction that had not committed is not
  replayed.

**One limit on commits, measured.** A process crash that lands inside a
multi-document transaction's commit can leave that transaction **partly
applied** when the store is reopened. The crash harness cut the commit in the
middle of the log on the released binary and found the recovered store holding
some of that transaction's documents and not the rest, **3 times out of 3**.
What recovery cannot misplace is a write a client was told succeeded: the
commit was never acknowledged in any of those runs, and no acknowledged write
was lost. The reason is the store format — each document of a commit is its own
log record with no commit record to bind them — and the replacement storage
work planned for 2.0 writes a commit record that makes a transaction's records
appear or disappear together, so the limit is fixed there by construction. This
patch does not change the store format and does not lift it.

**How hard a write is pushed before it is acknowledged.** The store's level is
`buffered`: each write goes into a log buffer that is flushed to the operating
system within 100 ms, the window mongod's journal uses, and there is no fsync
on the write path. That window is the measured exposure above: "durable" here
means the data outlives the process, not that it survives a power cut.
`--durability fsync` waits for the disk on every write and costs a disk barrier
per write.

**What the durable mode is not.** It is a supported mode with real restart
guarantees and it is not a system of record: one local directory, no
replication, no backup, no point-in-time recovery.

**The honest caveats.** There is no power-loss test: the fsyncs are correct by
construction (the checkpoint and the log flush both fsync their file and the
directory) but this repository cannot cut power to prove it, and the suite
covers `SIGKILL` rather than a lost disk cache. Restart safety is exercised on
linux x86_64 by the durable restart job; macOS and Windows count as verified
once that job is green on them, not before.

## What is measured, and against what

| what | how | where the record is |
| --- | --- | --- |
| the field set each command refuses | a per-command probe of the closed field sets, and the table the router refuses on, generated from it | [`strictness-matrix.json`](../scripts/perf-campaign/results/2026-12-13/strictness-matrix.json) |
| semantic parity, case by case | `scripts/perf-campaign/ci_differential.py` against a live mongod; it fails on any semantic difference | [`differential-raw.txt`](../scripts/perf-campaign/results/2026-12-13/differential-raw.txt) |
| per-operation speed | 22 workloads at three scales, each measured in both orders, median of three runs | [`per-op-matrix.md`](../scripts/perf-campaign/results/2026-12-13/per-op-matrix.md) |
| end-to-end workflow | cold start to a first read on a private copy, and a 70-operation suite at 1/10/50 parallel workers, on an app-shaped 50,000-document fixture, median of three runs | [`workflow-bench.md`](../scripts/perf-campaign/results/2026-12-13/workflow-bench.md) |
| the `$text` tables, the date parser, the zone table, the hashed key | a probe hands each case to a live server and a checker re-reads the answer | `scripts/perf-campaign/` and the module tests |

**The performance result, as recorded.** 64 rows across the three scales,
**all 64 at or above 1.00×** mongod 9.0.9, with a median of the 64 row medians
of **1.64×**; 35 rows are at or above 1.50× and 28 at or above 2.00×. The
closest row is small `sort s:-1 limit 100 (p50)` at 1.06×, no row is below parity and none of the 192
single measurements behind the medians is either. Every row's sample count is
chosen from its own measured cost — about a second of work per order, twenty
calls at the floor and a thousand at the ceiling — so a seventeen-millisecond
projected read is no longer a five-sample p50, and the run records which binary
it measured (`server-identity.txt`: the digest, the size, the pid and the start
time) so a number can always be traced to the build that produced it. Nothing
is smoothed over.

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

1. **Representative-workload evidence, answered in part.** The end-to-end
   workflow is measured on an app-shaped fixture: 50,000 documents in users,
   orders and sessions, eight secondary indexes, and a 70-operation mix of
   point reads, range reads, one aggregation and writes, on KryptonDB's
   shipped default (in memory). From an empty host, KryptonDB answers a first
   read on a private copy of that fixture **3.77×** sooner than mongod 9.0.9
   (606 ms against 2260 ms) and finishes the same suite **3.21×–4.55×** sooner
   at 1, 10 and 50 parallel workers. Every one of the mix's seven query shapes
   reads between 1.04× and 1.55× on its median, including the
   filter-on-one-indexed-field with a sort on another and a limit, which plans
   the filter's index and sorts its matches; the shape rows are timed one call
   at a time with the two servers interleaved, so a sub-millisecond row is
   resolvable. No startup or suite row loses to mongod. The opt-in durable
   mode is measured on two cold rows of its own: enabling it costs about 10% on
   a cold start (**0.91×** against the same measurement without the store),
   and a store that already holds the fixture comes back **5.84×** sooner than
   a mongod dbpath that holds it (135 ms against 789 ms). Branch creation, one write per branch and cleanup are separately
   measured at 1/10/100 branches. This is still one-host evidence with a
   generated fixture: repeating it on a real team's suite is the remaining
   part of this gate ([method and raw data](perf-campaign.md)).
2. **A driver connection against the packaged archives, per platform.** A
   real driver has completed a write-and-read round trip against a packaged
   archive on **linux x86_64**: a 1.1.1 archive built here, and the published
   1.0.0 linux x86_64 static (musl) asset, in both cases a pymongo client
   inserting, updating and reading a document back, with a second client
   re-reading the write. The release workflow now runs that same check on the
   five platforms where the binary can execute — linux x86_64, macOS x86_64,
   macOS arm64, Windows x86_64 and Windows arm64 — and prints an explicit
   notice for the linux aarch64 archive, which is cross-built on an x86_64
   runner and cannot execute there. The per-platform record is the release run
   itself: on this host only linux x86_64 is verified, and macOS and Windows
   count as verified once their release steps are green, not before.
3. **Fit with teams.** Whether local branch fan-out solves a recurring
   problem for teams that also have hosted ephemeral MongoDB available is a
   product question, not a measurement this repository can settle.
4. **The opt-in store across a forced restart, per platform.** The suite
   kills a real server mid-write, restarts it from the same store and checks
   what came back, and a driver round trip does the same; the durable restart
   CI job runs that on ubuntu, macOS and Windows against `--data-dir`. linux
   x86_64 is green. The job has not yet run on macOS or Windows, so restart
   safety there is unverified until it does, and no test cuts power, so a lost
   disk cache is outside what is proven.

## What KryptonDB is not

- Not a replacement for MongoDB or Atlas, and not a system of record.
- No replication, failover, sharding, point-in-time recovery, hosted
  provisioning, or multi-tenant security.
- No authentication and no TLS. The server binds loopback by default;
  `--bind` can expose it, and should not.
- The default mode keeps everything in memory, and the opt-in store is one
  local directory: no replication, no backup and no point-in-time recovery, so
  a lost or corrupted store is a lost database. Sessions, cursors and
  uncommitted transactions are process state and do not survive a restart in
  either mode.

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
