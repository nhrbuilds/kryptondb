# The named harness, with both servers restarted and the run order alternated

Measured 2026-12-05 on this host, under the headroom budget
(`scripts/perf-campaign/host_budget.py`): the client pinned to 4 of 8
cores, the servers pinned to 2, every run niced, and the load settled
before EVERY measurement.

This is the third round of §6.4's second half through the NAMED harness
(`scripts/perf-campaign/mixed_workload_mp.py`), and the first one through
that harness whose RUN ORDER was actually alternated. It exists because
the earlier rounds of that series had two protocol defects. Both are
recorded here, because both produce a number that looks like a result.

## THE DEFECTS THIS ROUND FIXED

**1. The run order was never actually alternated.** The harness measures
BOTH servers inside ONE invocation: it takes two URIs and runs the
first, then the second. So "alternating the order" means SWAPPING THE TWO
URI ARGUMENTS on alternate rounds. A first attempt at this round instead
ran the harness twice under two different output names with the SAME
argument order — two files that are the same measurement under different
names.

**The earlier budget round (`mixed-mp-budget-*.md`) had this defect too,
and it is visible in its own result files:** the current tree is the FIRST
row in all twelve of them, so the current tree was measured first in
every one of those rounds. Its 1.025× and 0.971× therefore carry a fixed
order, and this round measures what that order is worth.

**2. The labels have to swap with the URIs.** The harness labels its
first row with `--kryptondb-label` and its second with
`--compare-label`, and it reports their ratio as first ÷ second. A round
that measures the Phase 0 tree FIRST therefore reports the INVERSE
ratio, and a result file whose labels did not swap says the wrong thing
about which server it measured. An earlier attempt at this round swapped
the URIs but not the labels, and read a "5–7% order bias" out of it that
was nothing but the inverted ratio. **The rows are therefore read by
LABEL here, never by position and never by the harness's own ratio row.**

**3. The settle waited once per campaign instead of before every
measurement.** `load1` is a LAGGING one-minute average, so the harness's
own previous round keeps it above the guard's ceiling for minutes
afterwards. A campaign that settles once stalls or gets refused.

The foreign baseline on this host is ~4.0-4.2 of 8 cores (the owner's
desktop app and a php worker), so the guard's 4.8 ceiling leaves about
0.6 of headroom, and the settle waits for the load to come back to that
baseline — not to zero, which never happens here.

Both servers were RESTARTED before the round, so no round measured a
server carrying hours of the campaign's own data.

## WHAT THE NAMED HARNESS READS

Twelve measurements, no refusals. The per-round files are
`mixed-mp-fresh-{8,16}-{cur-first,p0-first}-run{1..6}.md` in this
directory.

| Workers | current ÷ Phase 0 (median of 6) | per-round | rounds with current FIRST | rounds with Phase 0 FIRST |
|---:|---:|---:|---:|---:|
| 8 | **0.967×** | 0.879 – 1.080 | 0.879, 0.907, 0.943 | 1.080, 1.022, 0.990 |
| 16 | **0.974×** | 0.926 – 1.078 | 0.926, 0.978, 0.971 | 1.078, 0.955, 1.007 |

Median absolute throughput: 5,378 cmd/s against 5,522 at 8 workers, and
6,321 against 6,413 at 16.

**The answer is LEVEL** — the same as the two earlier rounds through this
harness (1.025× and 0.971×), and the per-round spread is far wider than
any difference the row is being used to judge.

## THE ORDER EFFECT IS REAL, AND IT IS WORTH ~4–10%

**Whichever server the harness measures FIRST reads SLOWER.** At 8 workers
the current tree's median is 0.907× when it goes first and 1.022× when it
goes second — and the two groups do not overlap (first: 0.879, 0.907,
0.943; second: 0.990, 1.022, 1.080). At 16 workers the medians are
0.971× and 1.007×, with more overlap in the individual rounds.

So a fixed run order is worth about 10% at 8 workers and 4% at 16, in
favour of whichever server goes SECOND. **The earlier budget round
measured the current tree FIRST in all twelve of its rounds — the slower
position — so its fixed order PENALISED the current tree by roughly that
much, and its 1.025× and 0.971× UNDERSTATE what the current tree reads
when the order is alternated.** The two rounds are not comparable in absolute
terms (the machine's state differs between them: ~6,000 cmd/s in the
budget round against ~5,400 here), so the order effect is measured WITHIN this
round and applied to the other one as a DIRECTION, not as a correction.
Either way the named harness reads LEVEL for the row. This is the same class
of artefact the WIRE round's alternation removes, and it is why §6.4's row is
settled at the wire and not here.

**This harness CANNOT settle this row.** pymongo spends ~250 µs per
command against the server's own ~22 µs, so the server's share of a round
is a few per cent of what the client spends. A server-side difference of
the size this release made is below this instrument's floor. The wire
round — the one the row rests on — is in `wire-batch-limit.md` in this
directory.
