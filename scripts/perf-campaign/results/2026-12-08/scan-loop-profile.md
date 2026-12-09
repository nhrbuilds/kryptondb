# The scan loop, profiled

**What this is.** The roadmap carried a line for a long time:

> profile the scan loop, which has never been profiled

This is that profile. The scan loop is the path a query takes when no index
can serve it: it walks every stored record and decides the predicate on
the record's own bytes. Its per-document cost was the one number the
`count`/`distinct` proposal could not explain -- the unindexed scan sat at
**parity** with mongod while every other lane was far ahead.

The profile found the cost and the fix, and the fix moved the row.

| | |
|---|---|
| Reference | the **baseline tree** (the commit before the `$exists` fast path) |
| Candidate | the tree with the fast path |
| Harness | `crates/kryptondb-core/examples/scan_probe.rs` (500,000 documents, a 40-byte `pad` string, 100,000 distinct `s` values -- the benchmark's corpus) |
| Runner | `scripts/perf-campaign/compare_scan_probe.py` -- the two builds alternate, so the host's load cannot favour either |
| Raw output | `scan-loop-profile-raw.txt` in this directory (six stages x two builds x five rounds) |
| Measured | 2026-12-09 07:20, on the tree as it stood before `68d8f90` (the find-lane commit of 07:47). The path this record profiles -- `raw_exists_match` in `document.rs` -- has not changed since `1b0ff24`, so the A/B still describes the code this tree ships; the two-build comparison was not re-run. |

## What the scan costs, and where

Each stage is the median of five rounds. The three stages that matter:

| stage | baseline | candidate | ratio |
|---|---:|---:|---:|
| `engine count`, no filter (the iteration floor) | 13.6 ms (27.2 ns/doc) | 13.5 ms (27.0 ns/doc) | 1.01x |
| `engine count`, `{pad:{$exists:true}}` (the scan) | 251.0 ms (502.1 ns/doc) | 169.1 ms (338.2 ns/doc) | **1.48x** |
| `engine count`, `{i:{$ne:0}}` (the index lane) | 121.4 ms (242.7 ns/doc) | 111.4 ms (222.8 ns/doc) | 1.09x |
| `raw: find_element("pad")` only | 70.0 ms (140.0 ns/doc) | 68.3 ms (136.6 ns/doc) | 1.02x |
| `raw: the byte matcher`, `{pad:{$exists:true}}` | 190.3 ms (380.6 ns/doc) | 87.2 ms (174.4 ns/doc) | **2.18x** |
| `raw: the byte matcher`, `{s:"v0"}` | 86.1 ms (172.3 ns/doc) | 77.2 ms (154.5 ns/doc) | 1.12x |

Read it as three costs, in the order the scan pays them:

1. **The iteration floor is 27.2 ns/doc** -- walking 500,000 stored records
   and counting them. It is a sixth of the scan, and it is the part that
   cannot be beaten by any predicate work.
2. **The field lookup is 140.0 ns/doc** -- finding `pad` in the record's
   bytes. The walk reads the record's elements until it reaches the name,
   and it reads the names as bytes, decoding only the one it wants.
3. **The predicate was 240.6 ns/doc** (380.6 less the 140.0 the lookup
   already cost). That was the whole of the gap, and it was **wasted**:
   `$exists` asks whether the field is there, and the byte matcher
   materialized the field's value -- a 40-byte string, allocated -- and
   then handed it to the parsed matcher to be asked a question the
   element's own type byte already answers.

## The fix

The byte matcher now decides `$exists` from the element's presence alone:
the element is there, the operand coerces the way MongoDB coerces it, and
nothing is materialized. The fix is in
`crates/kryptondb-core/src/document.rs` (`raw_exists_match`, and the
`exists_wants` coercion the parsed matcher and the byte walk now share).

The result is the table above: **the predicate cost fell from 240.6 to
37.8 ns/doc** (174.4 less the 136.6 the lookup costs), the byte matcher is
**2.18x** faster, and the engine's scan is **1.48x** faster. Every other
stage is unchanged within the noise (1.01x, 1.09x, 1.02x, 1.12x) -- the
fix moves the predicate and nothing else.

## What it did to the answer

The unindexed scan was the one row of the `count`/`distinct` proposal that
was **at parity** with mongod, and one round had it *slower* (0.86x). On
the tree with the fast path, the same benchmark, three alternating rounds
against mongod 8.3.9, reads:

| shape | mongod | KryptonDB | ratio | worst round |
|---|---:|---:|---:|---:|
| `count({pad:{$exists:true}})` | 244 ms | **128 ms** | **1.91x** | 1.81x |

It is a win in every round now, and the proposed `count` target -- "never
slower" -- is met with room to spare. The full table is in
[`count-distinct-targets.md`](count-distinct-targets.md).

## The correctness that came with it

A fast path that answered a different question than the slow one would be
worth nothing, so the predicate was pinned from both sides:

* **Against mongod**: `scripts/perf-campaign/probe_exists_paths.py` asks
  mongod 8.3.9, mongod 9.0.8 and KryptonDB the same 15 questions -- a
  missing field, an explicit null, an `undefined` value, an array, a
  subdocument, a dotted path, a truthy and a falsy operand, an `undefined`
  operand, `$exists` beside another operator, and two keys at once. **All
  15 agree on all three servers.**
* **Against the parsed matcher**: `crates/kryptondb-core/tests/exists_fast_path.rs`
  asserts the byte matcher and the parsed matcher answer identically on
  every shape, and that the engine's scan counts and returns what the
  parsed matcher selects.
* **Against the randomized suite**: the existing
  `crates/kryptondb-core/tests/scan_bytes_match.rs` crosses random
  documents (including `undefined` values) with random filters (including
  `$exists`) and asserts the byte scan, the byte count and the parsed
  matcher agree, document by document. It is green.

One shape is deliberately NOT taken by the fast path: an `undefined`
value. Its presence is the parsed matcher's own path resolution's
business, so the fast path steps aside for it -- which is why the corpus
case `_id: 2` (an `undefined` value) is in the differential probe.

## Reproducing it

```sh
# the baseline build: document.rs as it was before the fast path. (A stash
# cannot do this on a clean tree -- there is nothing to stash.)
git checkout 1b0ff24^ -- crates/kryptondb-core/src/document.rs
cargo build --release -p kryptondb-core --example scan_probe
cp target/release/examples/scan_probe target/probe-scratch/scan_probe_base
git checkout HEAD -- crates/kryptondb-core/src/document.rs

# the candidate build, and the comparison
cargo build --release -p kryptondb-core --example scan_probe
target/bench-venv/bin/python scripts/perf-campaign/compare_scan_probe.py \
    --baseline target/probe-scratch/scan_probe_base \
    --candidate target/release/examples/scan_probe \
    --rounds 5 --out scripts/perf-campaign/results/2026-12-08/scan-loop-profile-raw.txt

# and the checker, which re-derives every number in this record
target/bench-venv/bin/python scripts/perf-campaign/check_scan_loop_profile.py
```

The stage numbers are the medians of five alternating rounds. The host was
not a quiet machine during that A/B (the load ran at 3.7--5.0), so the claim
is the **ratio** between two builds measured in the same session, alternating,
on the same corpus -- not the absolute milliseconds. The `count` row above
comes from the re-measured [`count-distinct-targets.md`](count-distinct-targets.md)
(2026-12-09, load 2.54--2.85), not from this profile.
