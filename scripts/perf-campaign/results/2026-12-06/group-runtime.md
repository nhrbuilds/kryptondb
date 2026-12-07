# The `$group` path's own failure wording — mongod 8.3.9, mongod 9.0.8, KryptonDB 1.1.0

**What this measures.** mongod's `$group` path words an expression failure
**its own way**, with its own codes — the group evaluates the accumulator's
argument itself, and its failures come from a different place than the
expression path's. This record measures those wordings, case by case.

| | |
|---|---|
| Reference (mongod) | `db version v8.3.9`, 127.0.0.1:27099 |
| Reference (mongod 9) | the `mongo:9.0.8` container, 127.0.0.1:27100 |
| Reference (KryptonDB) | the release binary, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_group_runtime.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-06/group-runtime-raw.txt` |
| Checker | `scripts/perf-campaign/check_group_runtime.py` (re-derives every number below) |

## The headline numbers

| | count |
|---|---|
| cases measured | **18** |
| KryptonDB answers exactly what mongod answers | **18** |
| the cases that differ | **0** |

The two mongods agree on every case.

## The wordings mongod's `$group` path uses

| the failure | mongod's wording | the code |
|---|---|---|
| a domain error (`$asin`, `$acos`, `$atanh`) | *"Cannot apply $asin, value must be in [-1, 1]"* | `7157803` |
| a division by zero | *"can't $divide by zero"* | `4848401` |
| an `$add` with a string | *"only numbers and dates are allowed in an $add expression"* | `7157723` |
| a `$multiply` with a string | *"only numbers are allowed in an $multiply expression"* | `7157721` |
| a `$mod` with a string | *"$mod only supports numeric types"* | `7157718` |
| a `$subtract` with a string | *"Only numbers and dates are allowed in an $subtract expression. To subtract a number from a date, the date must be the first argument."* | `7157720` |
| a `$concat` with a number | *"$concat supports only strings"* | `7158201` |
| a `$size` of a number | *"The argument to $size must be an array, but was of type: int"* | `17124` |

Every one of them is the **executor's** shape (*"Executor error during
aggregate command on namespace: <ns> :: caused by :: <the reason>"*) — the
group path runs the expression per document, so it is never folded.

## What the measurement says

The expression path and the group path answer the SAME failure two
different ways, and KryptonDB now answers both the way mongod does: the
expression path with the expression's own wording (`$exp only supports
numeric types, not string`, the code 28765) and the group path with the
group's own (`Cannot apply $asin, value must be in [-1, 1]`, the code
7157803). The two tables are measured separately: the expression path's in
[expression-errors record](expression-errors.md), this one here.