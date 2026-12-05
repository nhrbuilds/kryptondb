# TTL touch: the process-wide write lock, before and after

Measured 2026-12-05 on this host, under the headroom budget
(`scripts/perf-campaign/host_budget.py`): the probe was pinned to cores 0-3
of 8 and niced; the machine had 8 cores and ~24 GB available.

## What changed

A TTL database's deadline used to be an `Instant` in the engine's
process-wide `ttl` map, and extending it wrote that map under the map's
WRITE lock. Every command against a TTL database therefore took a
process-wide write lock, and commands on unrelated databases serialised
behind it.

The deadline is now one `AtomicU64` per database, extended with
`fetch_max`. `touch_ttl` takes read locks only.

## How it was measured

`crates/kryptondb-core/examples/ttlscale.rs` (TEMPORARY, not committed):
4 threads against ONE TTL database, each thread running 200,000 iterations
of `get_handle` + an indexed `find_documents`, so 1,600,000 operations per
run. Throughput is reported, not latency, because the defect was
serialisation.

Each side was built and measured twice, three runs per build. The builds
are separate, so the runs are NOT interleaved; that is the cost of
comparing two builds of the same tree. The two sides' ranges do not
overlap, which is what makes the comparison usable.

| Side | Build | Run 1 | Run 2 | Run 3 | Median |
|---|---|---:|---:|---:|---:|
| before (Instant + write lock) | 1 | 1,165,857 | 1,122,458 | 1,060,343 | 1,122,458 |
| before (Instant + write lock) | 2 | 1,292,917 | 1,358,970 | 1,377,609 | 1,358,970 |
| after (per-database atomic) | 1 | 1,753,052 | 1,831,754 | 1,876,314 | 1,831,754 |
| after (per-database atomic) | 2 | 1,945,662 | 1,958,555 | 1,911,338 | 1,945,662 |

All figures are operations per second. Pooled medians (6 runs per side):
before 1,229,000; after 1,894,000 — **1.54x**.

Ranges: before 1,060,343 - 1,377,609; after 1,753,052 - 1,958,555. The
highest "before" run is below the lowest "after" run.

## What this does and does not show

It shows that removing the write lock raises concurrent throughput on a TTL
database by about 1.5x at 4 threads on 4 pinned cores.

It does NOT show what happens at 16 threads, and it does NOT show the
effect at the wire, where a round trip costs ~250-580 us against a ~10 us
engine cost. A wire harness cannot resolve this difference; that is a
property of the harness, not a claim about the change.

The behaviour the atomic must preserve is pinned by
`crates/kryptondb-core/tests/ttl_touch.rs` (6 tests): a deadline exists only
with a TTL, activity extends it, an unexpired database is not reaped, an
expired one is, a pinned one never is, and concurrent extension never moves
the deadline backwards.
