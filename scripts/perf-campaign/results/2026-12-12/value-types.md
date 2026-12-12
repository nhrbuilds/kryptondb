# The BSON types mongod answers — mongod 9.0.9, KryptonDB 1.0.0

**What this measures.** A reply that renders the same but carries another
BSON type is still a divergence: a driver reads an `int32` and an `int64`
differently, and a document as a number is not a number at all. This record
measures the TYPE of every value the three families below answer, with the
type written into the answer.

| | |
|---|---|
| Reference (mongod) | `db version v9.0.9` (the `mongo:9.0.9` container), 127.0.0.1:27099 |
| Reference (KryptonDB) | the KryptonDB 1.0.0 release binary, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_value_types.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-12/value-types-raw.txt` |
| Checker | `scripts/perf-campaign/check_value_types.py` (re-derives every number below) |
| Recorded | 2026-12-12 |

## The headline numbers

| | count |
|---|---|
| cases measured | **10** |
| KryptonDB answers exactly what mongod answers | **10** |
| the cases that differ | **0** |

KryptonDB answers every case as mongod 9.0.9 does. The one case whose
VALUES cannot agree — the latency counters, which count the host's
operations — is compared by TYPE, and the record says so.

## The three families

| the value | mongod | KryptonDB (before) |
|---|---|---|
| a `$percentile` of an integer | `double:7.0` | `int32:7` |
| a `$percentile` of a double | `double:3.5` | `double:3.5` |
| a `$percentile` of a decimal | `double:3.5` | `decimal:3.5` |
| a `$median` of an integer | `double:7.0` | `int32:7` |
| a `$median` of a double | `double:3.5` | `double:3.5` |
| a `$median` of a decimal | `double:3.5` | `decimal:3.5` |
| a `$bucketAuto` bucket's `_id.max` (the last bucket) | the largest key (`int32:9`) | **null** |
| a `$bucketAuto` bucket's `count` | `int32` | `int64` |
| `$collStats`'s `latencyStats` counters | `int64` numbers | **documents** (`{high, low, unsigned}`) |
| `$indexStats`'s `accesses.ops` | `int64` | **a document** |

## What the measurement says

1. **A percentile is always a double.** Whatever the input's type is — an
   integer, a double, a decimal — mongod answers a double. KryptonDB
   answered the input's own type, so an integer input answered an
   `int32` and a decimal input answered a `decimal`.
2. **A `$bucketAuto` bucket is `[min, max)`, and the last one is
   closed.** Its `_id.max` is the largest key of the bucket, and the LAST
   bucket's max is the largest key of all — never null. Its `count` is an
   `int32`.
3. **The counters are numbers.** `$collStats`'s `latencyStats` and
   `$indexStats`'s `accesses.ops` are plain `int64` numbers on mongod.
   KryptonDB answered a three-field document (`{high, low, unsigned}`),
   which is not a number at all.

The VALUES of the latency counters are the host's, not the software's:
mongod counts its own operations, KryptonDB counts none. The types are what
this row is about, and they now agree.
