# A decimal128 that underflows an f64, on the index lane

Found 2026-12-05 on this host, while closing out the release: the
differential corpus sweep, run at **600 filters** (the verification record
used 300), against the release binary and mongod 8.3.9.

**It was found, diagnosed, and FIXED in 1.1.0.** The fix is below, with the
sweep that proves it.

## WHAT THE SWEEP FOUND

One filter of 600 differs, at **filter #374** — beyond the 300 the
verification record covered, which is why the record's "0 real
divergences" stood:

    s $lt decimal AND s.a $gte null

    mongod    : 26 ids
    kryptondb : 25 ids (id 4 missing)

**The cause is a decimal128 whose magnitude underflows an f64.** The
corpus's document 4 holds `s` = a negative decimal128 with coefficient
9625857827108754835463527271325355 (34 digits) and exponent −2512, i.e.
about −9.6e−2479.

## THE PROBE

`scripts/perf-campaign/probe_decimal_index_lane.py`:

| filter | indexed | mongod | kryptondb (before the fix) |
|---|---|---|---|
| `s $lt 0` | no | HIT | HIT |
| `s $lt 0` | **yes** | HIT | **miss** |
| `s $eq 0` | no | miss | miss |
| `s $eq 0` | yes | miss | miss |

**KryptonDB's INDEX lane disagreed with its own SCAN lane**, and with
mongod. The scan lane compares the exact decimal; the index lane compares
the INDEX KEY.

## THE CAUSE

The numeric index key buckets a value by its **f64 approximation** (the
first 8 bytes of the key) and orders it by an exact decimal suffix. A
decimal128 of magnitude −9.6e−2479 underflows that f64 to −0.0, so its
key's prefix is zero's prefix, and the suffix then places the key on the
wrong side of zero's key. The value is negative, so it belongs below
zero; the key puts it above.

mongod does not have this problem because it gives a decimal128 **its own
key encoding** (its own index key tag), so a decimal's key never passes through a
double.

## IT WAS PRE-EXISTING, AND IT WAS NOT A REGRESSION

The **Phase 0 control binary** (`fc85db2c…`, built in isolation from
`5343840`) behaved **identically**: HIT without the index, miss with it.
The release did not introduce it.

## THE FIX (in 1.1.0)

The fix is **not** a new key format. It is one rule in the f64 prefix, in
`crates/kryptondb-core/src/document.rs`:

> A decimal128 that is finite, non-zero, and whose f64 approximation
> **underflows to zero** keeps its sign through the **smallest subnormal**,
> the double closest to zero there is.

So a tiny negative decimal's key prefix is the smallest negative subnormal
and a tiny positive decimal's is the smallest positive one: the negative
sorts just below zero, the positive just above it, and the exact decimal
suffix resolves the order inside the bucket. Two underflowed decimals of
different magnitudes order exactly against each other — they share the
bucket, and the suffix carries the exact exponent and digits.

Why the smallest subnormal, and not a dedicated decimal key format: the
f64 space already has a place for "the closest to zero" — the subnormals —
and an underflowed decimal belongs **nearer to zero than any ordinary
double**. The smallest negative subnormal is exactly that place, so a tiny
negative sorts after every ordinary negative and just below zero.

### WHAT THE FIX DOES NOT CHANGE

* **The bytes of every decimal whose approximation is representable are the
  bytes they always were.** The rule fires only where the approximation
  underflows, so the persisted index format does not move for normal data.
  `crates/kryptondb-core/tests/decimal_index_lane.rs` pins that: it
  computes the OLD prefix for a corpus of ordinary decimals and asserts the
  new key matches it byte for byte.
* **Zero is untouched.** A zero decimal has a zero coefficient, the rule
  does not fire, and `_id: 0`, `0.0` and `Decimal128("0.00")` keep the
  one key they share.
* **Integers and doubles keep their prefixes.** The rule is on the decimal
  path only.

### THE ONE CORNER IT DOES NOT SETTLE, STATED PLAINLY

A decimal that underflows an f64 and a **double that is itself subnormal**
(`|x| < 2.2e-308`) share the same coarse bucket boundary, and their
relative order can be wrong: the decimal's magnitude is always smaller than
any double's, but the bucket puts it nearer to zero. This needs BOTH an
underflowed decimal and a subnormal double in the same indexed field.

mongod is exact here, because it compares the decimal and the double as
decimals. KryptonDB's numeric key buckets by an f64, and that is the price
of the one key format every numeric type shares. This corner is **not** the
bug that was found and fixed: the found bug put a tiny negative decimal on
the wrong side of **zero**, which lost it from every `$lt 0`, `$gt 0`
and `$lte`/`$gte` boundary. That is fixed and probed.

## THE SWEEP AFTER THE FIX

Same harness, same standard (**two servers refusing with different wording
agree; the CODE is what they must agree on**), same three seeds, against
the release binary this tree builds (`md5 175405f6…`, built 2026-12-09 07:53)
and mongod 8.3.9. **Re-run on 2026-12-09**: the table below is that run, and
it reads the same counts the 2026-12-05 run read on the then-current binary:

| seed | filters | refused by BOTH (agreed) | differ |
|---:|---:|---:|---:|
| 1 | 600 | 94 | **0** (was 1) |
| 2 | 600 | 79 | **0** |
| 3 | 600 | 95 | **0** |

The dedicated probe, against the same two servers (also re-run 2026-12-09,
all six rows agreeing):

| filter | indexed | mongod | kryptondb (after the fix) |
|---|---|---|---|
| `s $lt 0` | no | HIT | HIT |
| `s $lt 0` | **yes** | HIT | **HIT** |
| `s $eq 0` | no | miss | miss |
| `s $eq 0` | yes | miss | miss |
| `s $gt 0` | no | miss | miss |
| `s $gt 0` | yes | miss | miss |

The index lane now agrees with the scan lane and with mongod.
