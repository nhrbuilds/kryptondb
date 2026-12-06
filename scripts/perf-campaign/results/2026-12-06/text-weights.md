# The text index `weights`: mongod 8.3.9's contract

**Reference.** mongod **8.3.9** (`buildInfo.version` 8.3.9), featureCompatibilityVersion
**8.3**, on 127.0.0.1:27099. The KryptonDB side is the **1.1.0** release binary built
from this tree, on 127.0.0.1:27199.

**Measured by** `scripts/perf-campaign/probe_text_weights.py` (59 cases). Every
number and every message quoted below is re-derived from the raw output by
`scripts/perf-campaign/check_text_weights.py`, so this record cannot drift from
the measurement.

## What the plan assumed, and what the measurement says

The Phase 2 plan of the 1.1.0 parity plan said: *"the `listIndexes` echo type
(mongod echoes the client's numeric type — our echo writes `Bson::Double`)"*.
**That is wrong.** mongod converts **every** numeric weight to an **int32**
before it stores it, so the echo is an int32 whatever the client sent. The plan
also implied that a `weights` field which is not an object is a single type
error. **That is wrong too:** mongod lets a **string or an array** through to
the weights phase, where it is refused with code 67 and its own message, while
every other non-object is refused earlier with a TypeMismatch.

The probe wins over the plan, as it did in Phase 0 (`runtimeStatus`), Phase 1b
(the `$group` output order) and Phase 1a (the `querySettings` code).

## The contract mongod 8.3.9 implements

### 1. The `weights` field's own type

`weights` must be an object — but a **string** or an **array** is not a type
error: it reaches the weights phase and is refused there. Every other type is
refused **before** the index type is even looked at:

```
code 14 (TypeMismatch)
Error in specification { key: { t: "text" }, name: "tx", weights: 5 }
  :: caused by :: The field 'weights' must be an object, but got int
```

The echoed specification is the **raw** one (no `v: 2`), and the type names
are mongod's own: `int`, `long`, `double`, `decimal`, `bool`, `null`, `date`,
`objectId`, `timestamp`, `regex`, `javascript`, `binData`, `minKey`, `maxKey`.

### 2. The index type

`weights` only exists on a text index. On any other index it is refused with
code 67 (CannotCreateIndex), and the echoed specification is again the raw
one:

```
Error in specification { key: { t: 1 }, name: "tx", weights: { b: 5 } }
  :: caused by :: Invalid index specification { key: { t: 1 }, name: "tx", weights: { b: 5 } };
  the field 'weights' can only be specified with text indexes
```

### 3. The weights' shape

A `weights` that is a string or an array, on a text index, is refused with
code 67 and a message of its own — and here the echoed specification carries
the `v: 2` mongod adds:

```
Error in specification { key: { t: "text" }, name: "tx", weights: "x", v: 2 }
  :: caused by :: text index option 'weights' must be an object
```

### 4. A weight's type

Every member of the `weights` object must be a number. Anything else is
refused with code 67 (CannotCreateIndex), and **all** the members are type
checked before **any** of them is range checked (a document with one bad type
and one out-of-range weight reports the type):

```
Error in specification { key: { t: "text" }, name: "tx", weights: { b: true }, v: 2 }
  :: caused by :: weight for text index needs numeric type
```

### 5. A weight's range

A weight must be in the **exclusive** interval (0, 100000). The value mongod
reports is the **converted** one, not the one the client sent:

```
Error in specification { key: { t: "text" }, name: "tx", weights: { b: 0 }, v: 2 }
  :: caused by :: text index weight must be in the exclusive interval (0,100000) but found: 0
```

### 6. The conversion

Every accepted weight becomes an **int32**:

| the client sends | mongod stores | rule |
|---|---|---|
| int32 | itself | |
| int64 | 2147483648 → 2147483647, -2147483649 → -2147483648 | saturating |
| double | 1.5 → 1, 99.5 → 99, 0.9 → 0, -2.7 → -2 | truncated toward zero |
| double NaN | 0 | |
| double ±Infinity, 1e20 | 2147483647 / -2147483648 | saturating |
| decimal128 | 2.5 → 2, 3.5 → 4, 0.5 → 0, 99.5 → 100 | rounded half to even |
| decimal128 99999.5 | 100000 (and refused, it is out of range) | |
| decimal128 1E20 | 2147483647 | saturating |
| decimal128 NaN | 0 | |

### 7. The echo

`listIndexes` reports the text index under mongod's **internal** key, not the
one the client wrote:

```
{ v: 2, key: { _fts: "text", _ftsx: 1 }, name: "a_text",
  weights: { t: 1 }, default_language: "english",
  language_override: "language", textIndexVersion: 3 }
```

The weight map holds **every text field of the key** (weight 1), plus every
field the client weighted — **including a field that is not in the key** —
sorted by field name, every value an int32.

## The comparison

59 cases: **52 agree**, **6 refuse differently**, **1 refuses on one side
only**.

* Of the six that refuse differently, two (`type_binData`,
  `member_binData`) agree on the code, the codeName and the message; only the
  way the echoed specification prints a **binary** value differs — see O32
  below. The other four are the ORDER of the refusals (O31, O33, O34).
* The one that refuses on one side only is an invalid `default_language` on a
  **non-text** index, which mongod ignores — see O35 below.
* The order of the refusals is where the remaining differences are: mongod
  checks the weights' type before it complains about a missing key or name,
  and it checks the language last. KryptonDB checks the specification in a
  different order (O31, O33, O34).

## The divergences that remain

These extend the O-series of the backlog re-measurement record; Phase 8
implements them.

| id | what | mongod 8.3.9 | KryptonDB 1.1.0 | where it is closed |
|---|---|---|---|---|
| O31 | a `weights` field that is not an object, with no `key` or no `name` | code 14 `TypeMismatch` | code 9 `FailedToParse` (the missing key or name) | the order of `validate_index_spec` (Phase 6) |
| O32 | a **binary** value inside the echoed specification | `BinData(0, 78)` | `Binary(0x0, eA==)` | the BSON renderer of a spec echo |
| O33 | an empty index name together with `weights` on a non-text index | the weights refusal | "index name cannot be empty" | the order of `validate_index_spec` (Phase 6) |
| O34 | an invalid `default_language` together with a bad weight | the weight's refusal | "default_language is not valid" | the order of `validate_index_spec` (Phase 6) |
| O35 | an invalid `default_language` on a **non-text** index | accepted (mongod only checks the language of a text index) | refused with code 67 | `validate_index_spec` |

## What this phase changed

* The weight of a text index is an **integer** everywhere: the option, the
  stored specification, the catalog and the echo. The catalog reads a weight
  that was stored as a double (a catalog written before this phase) with
  mongod's conversion, so an old checkpoint still loads.
* `weights` is **validated** the way mongod validates it: the field's own
  type, the index type, the shape, every member's type, every member's
  range, with mongod's codes and messages.
* A weight for a field that is **not in the key** is kept (mongod keeps it
  too) and the key's own text fields get their default weight of 1.
* The `listIndexes` echo of a text index is **mongod's**: the internal
  `_fts`/`_ftsx` key, the sorted int32 weight map, the language settings.

## How to reproduce

```sh
# the two servers: mongod 8.3.9 on 27099, the KryptonDB release binary on 27199
target/bench-venv/bin/python scripts/perf-campaign/probe_text_weights.py \
    --mongo-port 27099 --kryptondb-port 27199 \
    --out scripts/perf-campaign/results/2026-12-06/text-weights-raw.txt
target/bench-venv/bin/python scripts/perf-campaign/check_text_weights.py
```
