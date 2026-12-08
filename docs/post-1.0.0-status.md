# KryptonDB after 1.0.0 — status

**A dated snapshot: 2026-12-05, before the 1.1.0 release.** It records what
the work since the 1.0.0 release was at that date, how it was verified, and
what was still open *then*. It supersedes the state described in
`docs/roadmap.md` and `docs/perf-campaign.md` where the two disagree — but
**the current state is `docs/readiness.md`**, and the parity backlog it lists
as open is now closed: the re-measurement against mongod 8.3.9 and the
`mongo:9.0.8` container finds **no open rows**
([`backlog-matrix.md`](../scripts/perf-campaign/results/2026-12-06/backlog-matrix.md)).

At the time of writing, everything below was uncommitted on `dev`: no version
string had been bumped, nothing had been pushed, and no release had been cut.

## Method, and its limits

- **The tree was inspected with `git diff --stat`**: 40 modified tracked files
  (+4,295 / −538) and 32 untracked paths, across two interleaved threads — the
  speed core and a correctness pass.
- **All six gates were re-run**, and the test gate's exit status is cargo's
  own, captured without a pipe:
  `cargo test --workspace --locked > …/gates-test.log 2>&1; echo $?`.
- **Every semantic was probed against a live mongod 8.3.9**, never from docs.
  Two of the probes speak the wire protocol directly, because **mongosh
  serialises JavaScript `undefined` as BSON null** and no shell probe can
  store or query a real BSON `undefined`.

The limits: every performance figure is **one host** (8 cores, 31 GiB,
Manjaro 6.18.55), and the probes compare against **mongod 8.3.9** specifically.
A different mongod version can drift.

## The gates

`fmt`, `check`, `clippy -D warnings`, `doc` and the release build all pass.
The test gate passes: **110 targets, 935 tests, 0 failed, 0 ignored**.

## What is in the tree

### The speed core

The Phase 0 campaign (nine measurements against mongod 8.3.9, recorded in
[`results/2026-12-02/baseline.md`](../scripts/perf-campaign/results/2026-12-02/baseline.md))
and the first Phase 1 item, **memory accounting that reflects structural
sharing**:

- A branch's ceilings charge it for what it **added beyond its fork base**, so
  a branch minted from a template larger than `--mem-limit-db` stays writable
  instead of failing every insert with `OutOfMemory` (53200).
- `runtimeStatus` and `listForks` report `ownBytes`, `residentBytes` and
  `runtimeOwnBytes` next to the logical figures, which over-reported by about
  24× for copy-on-write branches.
- The fork base follows the data: it is cleared when a collection is dropped,
  carried when one is renamed, and re-established after a restart.

### The correctness pass

- **Five silent wrong answers**, each found by a probe and each pinned by a
  regression test: a bare regex planned as an equality, a stored regex value
  invisible to the `$regex` operator form, `$ne` accepting a regex operand, the
  aggregate streaming head never validating its `$match`, and an `undefined`
  operand answered where mongod raises code 2.
- **Introspection stages** no longer discard the rest of the pipeline.
- **`$lookup`** null/missing semantics, aligned with mongod.
- **`Undefined` and `Null` are different values.** `{s: null}` matches an
  explicit null and a missing field but not a stored `undefined`; `{$ne: null}`
  includes it. The matcher and the index now agree.
- The **`hello` reply's `compression` field** echoes the client's list filtered
  to what the server supports, and `isMaster` answers `ismaster`.
- **Decimal128** malformed-input handling and the `cmp_coll` MinKey/MaxKey
  fallback.
- A **`count` byte lane**: `count` and `distinct` answer from index entries
  where mongod does — the `$ne`/`$nin` complement path, and a prefix-`$regex`
  two-interval range.

### Two live wrong answers found and fixed on 2026-12-04

**`$sort` put `undefined` in the wrong place.** The byte lane encoded an
explicit `undefined` as `null`, and the parsed lane's empty-array marker
sorted it strictly below `undefined`. mongod sorts `undefined` strictly BELOW
the null group, with the field's own empty array tied with it, and an explicit
`null` tied with a missing field.

Probed over four corpora, each inserted in the order that separates a strict
order from a tie. The fix gives `undefined` its own key, ties the field's own
empty array with it, and ties the parsed lane's marker the same way. The
probe now reports **18 of 18** agreement flags true — every corpus, both
directions, indexed and unindexed, and on the parsed lane as well as the byte
lane.

## The headline performance number, now measured

The standing "prefix-`$regex` is 12× slower" figure was **stale**: the
two-interval count lane landed 70 minutes *after* the measurement that
reported it. On a release build, with the answer checked against both servers
and against an independently computed expectation:

| shape | mongod 8.3.9 | kryptondb (release) | verdict |
|---|---:|---:|---|
| `count({s:{$regex:/^v1/}})` | 33 ms | **2 ms** | kryptondb **16× faster** |
| `count({i:{$ne:0}})` | 225 ms | **20 ms** | kryptondb **11× faster** |
| `count({s:{$ne:"v0"}})` | 255 ms | **5 ms** | kryptondb **51× faster** |
| `distinct("s")` — 100k values | 1042 ms | **191 ms** | kryptondb **5.5× faster** |
| `distinct("i")` — 500k values | 3364 ms | **1056 ms** | kryptondb **3.2× faster** |

The gap this table used to carry is gone. Details, method and the answer
check: [`results/2026-12-05/stage-0-verification.md`](../scripts/perf-campaign/results/2026-12-05/stage-0-verification.md).

## What was still open (2026-12-05)

**Items 1 to 3 below are closed** — they were the parity backlog's largest
classes, and the re-measurement finds no open rows. The rest is still open,
and `docs/readiness.md` carries the current list.

1. **41 real filter divergences.** The differential oracle compares 300
   generated filters against mongod; 26 of the 67 differences are harness
   noise (both servers refuse the same malformed BSON with different wording),
   and **41 are real**: 10 where one server refuses and the other answers, 31
   where both answer differently. The largest class is the **comparison
   family against a missing field** — mongod treats an absent field as `null`
   for comparisons, KryptonDB does not. The expression resolver already does
   the right thing; the **query** matcher does not.
2. **The expression path resolver's array descent** — the highest-severity open
   divergence. `$project:{x:"$items.price"}` answers `null` where mongod
   answers an array, because the resolver indexes an array numerically instead
   of mapping over its elements.
3. **`$lookup` `let`-with-missing.**
4. **A covered / index-only `find`** — no such path exists; every lane fetches
   and re-checks.
5. **The scan loop**, which has never been profiled.
6. **The speed core's remaining Phase 1 items**: burst handling (a 500-way
   burst fails 12.4% of the time because the connection cap drops the socket
   rather than returning a shaped error), the six narrow write-path losses,
   and the disposable-lifecycle gaps — sealing the template, session-end
   grace, a per-branch connection cap.
7. **The agent surface** — the `kryptondb agent` command family, per-agent
   identity, environment injection, a Skill, hook installers, killed-agent
   safety and git-branch mapping.
8. **A differential harness in CI.** No CI job touches mongod today.
