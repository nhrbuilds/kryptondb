# KryptonDB roadmap

Last reviewed 2026-12-11.

## Product goal

Make KryptonDB the fastest MongoDB-compatible database for agents: fastest forking, isolated per-agent databases, and materially faster than MongoDB on the operations agents actually run.

MongoDB is a registered trademark of MongoDB Inc. KryptonDB is an independent
project. It is not affiliated with, endorsed by, or sponsored by MongoDB Inc.
"MongoDB-compatible" here means that the server speaks the wire protocol
MongoDB drivers use and answers a tested subset of MongoDB's commands and
behaviour; [what is not included](using-kryptondb.md#what-is-not-included)
lists the limits.

The workflow it serves is unchanged. Developers who use MongoDB create many disposable, writable database copies from one local fixture, so tests, CI jobs, and coding agents use a branch without sharing writes. KryptonDB should make that workflow fast to start, cheap to keep, cheap to clean up, and useful on a developer's own machine.

This is a focused document database for disposable development workloads. It is not intended to replace MongoDB as a system of record, to hold long-term data, or to match every MongoDB feature. A branch is allocated like an object, used for minutes, and discarded.

## Current state

The workspace includes a MongoDB wire protocol server, a copy-on-write document engine, a CLI, document-only BSON and JSON seeding, branch commands, in-process idle TTL cleanup, and an experimental write-ahead log.

The README describes the quickstart, the supported workflow, and known operating limits. The branch example checks write isolation and cleanup. CI runs it on Linux. The local performance report compares one generated fixture on one host. Representative user workloads and release artifact checks on every advertised platform still need evidence.

The WAL is outside the supported disposable workflow. Drops and TTL expiry are not restart-safe, and some storage errors may not reach clients. See [readiness](readiness.md) before using it.

## Version plan

### 1.0.0: stable release for local disposable workloads

Maintainer work:

- Close issues that affect supported branch workflows.
- Publish tested platform support, driver versions, and known behavior limits.
- Keep the default in-memory mode as the documented product path.
- Keep the README, architecture guide, contributor guide, readiness notes, and examples in sync with the code.
- Verify install scripts, checksums, static Linux binaries, startup, driver connection, branch creation, cleanup, and graceful shutdown on each supported runner.
- Correct documentation or release claims when a platform check exposes a gap.

Contributor work:

- Add regression tests for confirmed failures in supported driver workflows.
- Improve tests for branch creation, URI output, isolation, TTL, cleanup, and startup errors.
- Add small driver examples and seed examples that use supported behavior.
- Report installer and platform failures with the command, OS version, and error output.

Completion checks:

- Every advertised install path and platform has passed the artifact checks.
- Branch isolation, expiry, cleanup, startup failure, and graceful shutdown checks pass.
- CI passes on Linux, macOS, and Windows, including the Rust 1.91 check.
- A driver can connect to a branch, write isolated data, and remove it.
- Release archives start and report the expected version. Static Linux archives have no dynamic library dependencies.
- Documentation explains the supported MongoDB behavior and the operating limits.

### 1.0.x: fixes for the supported workflow

Maintainer work:

- Fix confirmed failures in supported branch workflows without changing documented behavior.
- Keep install and release artifact checks green on every advertised platform.

Contributor work:

- Add a regression test with each fix.
- Report failures with the command, platform, and error output.

Completion checks:

- Each change has a regression test and no documented limit regresses.

### 1.1.x: respond to real workflows

Maintainer work:

- Collect feedback from developers using KryptonDB with MongoDB applications.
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

### 1.1.0: correctness

**This release is published** (the `v1.1.0` tag, 2026-12-09). The parity
backlog the repository carried is **closed by measurement**: every row the
tracked backlog listed was probed against a live mongod, fixed, pinned by a
regression test, and recorded under
[`scripts/perf-campaign/results/2026-12-06/`](../scripts/perf-campaign/results/2026-12-06/),
and the re-measurement finds **no open rows**
([`backlog-matrix.md`](../scripts/perf-campaign/results/2026-12-06/backlog-matrix.md)).
The reference is mongod **8.3.9** and, for the MongoDB 9 surfaces, the
**`mongo:9.0.8`** container.

The work, in the order it was done:

**Tier 0 — land the tree.** The work since 1.0.0 is committed on `dev` and
spans two threads — the speed core and a correctness pass. The status report
is persisted ([`post-1.0.0-status.md`](post-1.0.0-status.md)), and every
stale claim about the code is corrected.

**Tier 1 — correctness.** For each divergence: probe mongod first, fix, add a
regression test, record the result. Fourteen items, led by:

- the expression path resolver's array descent — `$project:{x:"$items.price"}`
  answers `null` where mongod answers an array, because the resolver indexes
  an array numerically instead of mapping over its elements;
- `$lookup` `let` with a missing value;
- the operators' own failure wording — all 94 now say what mongod says, the
  last two (`$toDate`, `$dateFromString`) with the date parser's own position
  and character ([`date-formats.md`](../scripts/perf-campaign/results/2026-12-06/date-formats.md),
  256 of 262 cases against mongod 8.3.9, the six differences being
  whitespace-only strings);
- the legacy `$geoNear` distance's last three digits ([`geo-near-legacy.md`](../scripts/perf-campaign/results/2026-12-06/geo-near-legacy.md)).

**Tier 2 — performance.** **Every measured find shape now wins against
mongod.** The `count` byte lanes for `find`, `update` and `delete` are
measured and closed: a bounded `$ne` find is **1.08x** mongod, an unbounded
one **1.08x**, `updateMany` **1.93x** and `deleteMany` **1.89x**, none of
them needing a complement lane. An unbounded `$ne` find was 0.75x until the
cursor was fixed: a `getMore` drained one 10,000-document batch where mongod
honours the requested size in ONE reply, so the find paid ten round trips.
**A covered / index-only `find` — done, including integer fields whose index
keyed exactly one numeric type**
([`covered-find.md`](../scripts/perf-campaign/results/2026-12-08/covered-find.md)):
the projection is answered from the index's own keys, the lane answers with
each result's own BYTES, the reply is composed in one pass, and a limit above
one batch no longer walks the whole collection — a covered STRING range went
from 0.59× to **1.11×** mongod, a covered NUMERIC range from 0.59× to
**1.02×**, and an uncovered projection from 0.74× to **1.24×**; `explain`
answers **all 13** probed plan shapes, with no deliberate divergence left.
**Profile the scan loop — done**
([`scan-loop-profile.md`](../scripts/perf-campaign/results/2026-12-08/scan-loop-profile.md)):
the profile found the `$exists` predicate materializing a value it never
read, and the fast path that answers it from the element's presence took the
predicate from 240.6 to 37.8 ns/doc and the scan **1.48×**. **The `count` and
`distinct` targets are approved** (2026-12-08): the approved target table
had none, and the proposal it approved is measured
([`count-distinct-targets.md`](../scripts/perf-campaign/results/2026-12-08/count-distinct-targets.md))
— the count lanes are 7.0×–27.1× mongod, `distinct` 3.5×–3.6×, and the
**unindexed scan is 1.83×** (1.65× in the worst round), a win in every round.

**Tier 3 — release gates and CI.** A mongod differential job: the CI workflow
now has one. It runs the `mongo:9.0.8` container beside KryptonDB and
compares them with the repository's own probes — the 86-case matrix and the
131 date strings — and fails on any semantic difference
(`scripts/perf-campaign/ci_differential.py`). The divergences that are
deliberate are listed in the harness with the reason.

Completion checks:

- Every divergence is probed against a live mongod, fixed, pinned by a
  regression test, and recorded. **Met** — the backlog matrix has no open
  rows.
- The differential harness runs in CI and fails on any semantic difference.
  **Met** — the `mongod-differential` CI job runs the `mongo:9.0.8` container
  beside KryptonDB and fails on any divergence.
- No documented limit regresses, and every public performance claim carries
  its command, workload and raw result.

**What still gates the next steps.** The release is published (the `v1.1.0`
tag, 2026-12-09); what remains is a representative-workload fixture, team fit,
and two items that need the owner's sudo (`docs/readiness.md` carries the full
list).

### 1.2.0: the agent surface — shipped in 1.1.0

**Every item below landed in 1.1.0**, ahead of this plan's version: the
`kryptondb agent` command family, per-agent identity, environment injection,
the Skill, the hook installers, killed-agent safety and git-branch mapping
(`CHANGELOG.md`, `docs/agent-surface.md`). The text below is the plan as it
was written, before it shipped.

Make a branch arrive in an agent's environment by itself. The engine is not
the gap — KryptonDB's copy-on-write fork beats the reference's block-clone
approach on create cost, needs no filesystem dependency, and independently
arrived at the same `<template>__<token>` mint convention. What is missing is
everything that makes a branch arrive automatically.

- A `kryptondb agent` command family: `setup`, `exec`, `doctor`.
- Per-agent identity: `(project, host, session, agent)` → a deterministic
  branch name.
- Environment injection: `MONGODB_URI`, `KRYPTONDB_BRANCH`, an isolation
  marker, so a subagent's shell sees its own database without the model doing
  anything.
- A Skill for Claude Code, Cursor and Codex.
- Hook installers — `SubagentStart` creates the subagent's branch, `PreToolUse`
  routes Bash through the wrapper, `SubagentStop` retires the branch.
  Idempotent, and **fail closed**: a branch that cannot be ensured refuses the
  command with the reason, never falls back to the parent.
- Killed-agent safety: reap the connections a dead agent left open.
- Git-branch mapping: one database branch per Git branch or worktree.

Completion checks:

- An agent session, and each subagent, gets an isolated database with no
  manual steps; a killed agent's branch is cleaned up.
- A failed branch ensure refuses rather than falling back to the parent.
- Setup is idempotent and self-proving.
- No credential appears in a config file, a log, or a process argument list.

### Later work: optional WAL support

Promote the WAL only if users need restart recovery for disposable branches. Before that, persist database drops and TTL lifecycle events, propagate storage errors to clients, and add forced-restart and disk-error tests. Until these checks pass, keep WAL behavior experimental.

## Known query-planner gaps

Recorded 2026-12-04 from a live mongod 8.3.9 probe. These are **not** in the
1.0.0 scope — they are query-path performance gaps, not branch-lifecycle gaps.
Details and mongod's exact plans:
[`count-distinct-perf.md`](../scripts/perf-campaign/results/2026-12-04/count-distinct-perf.md)
and
[`index-shapes-probe.md`](../scripts/perf-campaign/results/2026-12-04/index-shapes-probe.md).

**Read the correction at the top of `count-distinct-perf.md` first.** The
"18–288× behind mongod" and "2.0–2.6× behind on `distinct`" figures that file
originally recorded were measured on a **debug** build; a release build is
15–28× faster on the same paths and a debug build reproduces the recorded
numbers within 2–8%. (The 18–288× range is the gap column of that file's
table: 18×, 29×, 30× and 288× on the four `count` rows. Three of the four are
not scan-vs-scan — mongod answers them from index entries — so the range mixes
two kinds of gap.) Measured on a release build, in one session against
mongod 8.3.9:

| shape | mongod | kryptondb | verdict |
|---|---:|---:|---|
| `count({i:{$ne:0}})` | 197 ms | **21 ms** | kryptondb 9× faster |
| `count({s:{$ne:"v0"}})` | 220 ms | **6 ms** | kryptondb 37× faster |
| `count({pad:{$exists:true}})` | 290 ms | **252 ms** | kryptondb 1.15× faster |
| `distinct("s")` — 100k values | 856 ms | **149 ms** | kryptondb 5.7× faster |
| `distinct("i")` — 500k values | 3527 ms | **863 ms** | kryptondb 4.1× faster |
| `count({s:{$regex:/^v1/}})` | 33 ms | **2 ms** | kryptondb **16× faster** |

The two `$ne` rows include the new index-entry complement path. **The prefix
`$regex` row is the re-measurement**: the "12× slower" figure it replaces was
written 70 minutes BEFORE the lane it measured landed, so it never described
the code. On the current release build the lane is 2 ms against mongod's 33 ms,
and both servers answer the same count (55555, the independently computed
expectation). The covered / index-only `find` now exists
([`covered-find.md`](../scripts/perf-campaign/results/2026-12-08/covered-find.md))
and the scan loop's per-document cost has been profiled
([`scan-loop-profile.md`](../scripts/perf-campaign/results/2026-12-08/scan-loop-profile.md));
the `$exists` fast path it asked for landed. The expression path resolver's
array descent is fixed (Tier 1); no gap in that list is unmeasured now.

**No target for `count` or `distinct` exists in the approved target table.** A
proposal, with its measurement, is in
[`count-distinct-targets.md`](../scripts/perf-campaign/results/2026-12-08/count-distinct-targets.md);
the owner approved it on 2026-12-08.

Correctness, not speed, came first: the same probe found four silent wrong
answers — a bare regex planned as an equality, a stored regex value invisible
to the `$regex` operator form, `$ne` accepting a regex operand, and the
aggregate streaming head never validating its `$match` (so the driver's
`countDocuments` answered invalid queries instead of raising). A fifth needed a
raw OP_MSG client, because **mongosh serialises JavaScript `undefined` as BSON
null**: an `undefined` operand was answered where mongod raises code 2. All
five are fixed and pinned by
`crates/kryptondb-server/tests/regex_value_position.rs`,
`crates/kryptondb-server/tests/aggregate_match_validation.rs` and
`crates/kryptondb-core/tests/count_complement.rs`.

**The `Undefined`/`Null` divergence is fixed.** Core BSON equality no longer
treats `Undefined` and `Null` as equal, so `{s: null}` matches an explicit
null and a missing field but NOT a stored `undefined`, and `{$ne: null}`
includes it where mongod's does. The matcher and the index now agree: an
explicit `undefined` is keyed under `encoded_key(Undefined)` and a missing
field under `encoded_key(Null)`.

Probed against mongod 8.3.9 with a raw OP_MSG client — mongosh serialises
JavaScript `undefined` as BSON null, so no shell probe can reach it — and
pinned by `crates/kryptondb-core/tests/regression_audit.rs`. An `undefined`
OPERAND is refused with mongod's code 2, "cannot compare to undefined".

## Outside the current goal

Replication, failover, sharding, point-in-time recovery, hosted database provisioning, multi-tenant security, and full MongoDB parity are outside the current product goal. Revisit scope when user workflows make a specific need clear.
