# The `bucketSize` index option: mongod 8.3.9's contract

**Reference.** mongod **8.3.9** (`buildInfo.version` 8.3.9), featureCompatibilityVersion
**8.3**, on 127.0.0.1:27099. The KryptonDB side is the **1.1.0** release binary built
from this tree, on 127.0.0.1:27199.

**Measured by** `scripts/perf-campaign/probe_bucket_size.py` (23 cases). Every number
and every message quoted below is re-derived from the raw output by
`scripts/perf-campaign/check_bucket_size.py`, so this record cannot drift from the
measurement.

## What the plan asked, and what the measurement says

The plan said: *"is `bucketSize` valid on any index or only on a time-series
collection's index? Which values does it accept? Does mongod **change results**,
or is it index metadata? (The repo has no evidence either way.)"* and it named the
two possible outcomes.

The measurement picks the first one:

* **`bucketSize` is valid on ANY index** — a plain index on an ordinary
  collection is accepted exactly like an index of a time-series collection.
* **Any numeric value is accepted** — no range check at all: `0`, `-1`, `1.5`
  and `2^40` are all accepted.
* **It is index metadata: it does not change the results.** Two time-series
  collections, one with `bucketSize: 60` on its meta index and one without,
  hold the same documents and produce **the same buckets** (the same bucket
  boundaries, 2026-01-01 00:00 → 05:00 in both).

So this phase implements the option as metadata: accept it, validate it, store
it with the index, echo it back.

## The contract mongod 8.3.9 implements

### 1. The value

`bucketSize` must be a **number**. Every other type is refused with code 14
(TypeMismatch) and mongod's own message, and the echoed specification is the
**raw** one (no `v: 2`):

```
Error in specification { key: { a: 1 }, name: "a_1", bucketSize: "100" }
  :: caused by :: The field 'bucketSize' must be a number, but got string
```

The type names are mongod's own: `string`, `null`, `bool`, `array`, `object`,
`date`, `objectId`, `timestamp`, `regex`, `javascript`, `binData`, `minKey`,
`maxKey`.

### 2. The accepted values

| the client sends | mongod stores |
|---|---|
| int32 `100` | `100.0` |
| int64 `7` | `7.0` |
| double `2.5` | `2.5` |
| decimal128 `2.5` | `2.5` |
| `0`, `-1`, `2^40` | accepted, no range check |

### 3. The echo

`listIndexes` reports the bucket size as a **double**, whatever the client sent:

```
{ v: 2, key: { a: 1 }, name: "a_1", bucketSize: 100.0 }
```

## The order of the refusals

mongod checks the **type** of `bucketSize` before it complains about a missing
`key` or `name`, and it checks the index **version** before the type. The
measured pairs:

| case | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|
| `bucketSize: "100"`, no `key` | code 14 (the type) | code 9 (the missing key) |
| `bucketSize: "100"`, no `name` | code 14 (the type) | code 9 (the missing name) |
| `v: 3` and `bucketSize: "100"` | code 67 (the version) | code 14 (the type) |
| an unknown field and `bucketSize: "100"` | code 197 (the unknown field) | code 197 ✓ |

The first three are the **order** of the checks inside
`validate_index_spec`, which belongs to the Phase 6 reorder (the same
family as **O31** of the [text index weights record](text-weights.md)); they
are recorded as **O36** (the type against a missing key or name) and **O37**
(the type against the index version). The fourth agrees.

## The comparison

27 cases: **23 agree**, **4 refuse differently**.

The one that is not an ordering case (`refused_binData`) agrees on the code,
the codeName and the message; only the way the echoed specification prints a
**binary** value differs — mongod prints `BinData(0, 78)`, KryptonDB prints
`Binary(0x0, eA==)`. That is the spec-echo renderer, recorded as **O32** in
the [text index weights record](text-weights.md); it is not a `bucketSize`
defect.

## What this phase changed

* `bucketSize` is an accepted index option. It is validated (a number, or
  mongod's TypeMismatch), stored with the index, and echoed by `listIndexes`
  as a double.
* The option is **additive on read**: a catalog written before it existed has
  no bucket size, and the index still loads.
* The bucketing is untouched: the option changes no result, exactly as in
  mongod.

## How to reproduce

```sh
# the two servers: mongod 8.3.9 on 27099, the KryptonDB release binary on 27199
target/bench-venv/bin/python scripts/perf-campaign/probe_bucket_size.py \
    --mongo-port 27099 --kryptondb-port 27199 \
    --out scripts/perf-campaign/results/2026-12-06/bucket-size-raw.txt
target/bench-venv/bin/python scripts/perf-campaign/check_bucket_size.py
```
