# A decimal128 that underflows an f64, on the index lane

Found 2026-12-05 on this host, while closing out the release: the
differential corpus sweep, run at **600 filters** (the verification record
used 300), against the release binary and mongod 8.3.9.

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

| filter | indexed | mongod | kryptondb |
|---|---|---|---|
| `s $lt 0` | no | HIT | HIT |
| `s $lt 0` | **yes** | HIT | **miss** |
| `s $eq 0` | no | miss | miss |
| `s $eq 0` | yes | miss | miss |

**KryptonDB's INDEX lane disagrees with its own SCAN lane**, and with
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
key encoding** (KeyString), so a decimal's key never passes through a
double.

## IT IS PRE-EXISTING, AND IT IS NOT A REGRESSION

The **Phase 0 control binary** (`fc85db2c…`, built in isolation from
`5343840`) behaves **identically**: HIT without the index, miss with it.
This release did not introduce it, and the acceptance row's own
criterion — *no NEW result differences* — is met.

## WHY IT IS NOT FIXED IN 1.1.0

The fix is a change to the **numeric index key format**: a decimal128
needs its own tag and an exact coefficient/exponent ordering, the way
mongod's KeyString has one. That changes the key bytes for every decimal
in every index, which is persisted state (the durable mode writes index
keys), and it lands on the hottest read path in the release. On top of
that, a decimal whose magnitude underflows an f64 has no place in a
double-bucketed key space at all: bucketing it at the smallest negative
double would order it wrong against every ordinary negative.

This is a **correctness** gap, so it is the first thing 1.1.1 should
take — but it belongs in its own change, with its own key-format
migration, not in a release whose other changes are already gated and
measured.

## THE SWEEP'S OWN STANDARD, CORRECTED

The sweep reported every both-refused pair as a difference. The
verification record's standard is that **two servers refusing with
different wording agree**, and that what they must agree on is the
**code**. The harness now applies that standard: a both-refused pair is
compared by its error code, and only a code mismatch (or a refusal on one
side only) counts as a difference. With that rule, the 600-filter sweep
reads:

| seed | filters | refused by BOTH (agreed) | differ |
|---:|---:|---:|---:|
| 1 | 600 | 94 | **1** (the one above) |
| 2 | 600 | 79 | **0** |
| 3 | 600 | 95 | **0** |
