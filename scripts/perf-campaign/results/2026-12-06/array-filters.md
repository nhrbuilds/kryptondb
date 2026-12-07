# Where `arrayFilters` lives

**Measured 2026-12-07** on this host, against the live servers: mongod 8.3.9
on 27099, MongoDB 9.0.8 on 27100 (the Docker container) and the release
binary on 27199.

| | |
|---|---|
| Probe | `scripts/perf-campaign/probe_array_filters.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-06/array-filters-raw.txt` |
| Checker | `scripts/perf-campaign/check_array_filters.py` |

## What was measured

Both `update` and `findAndModify` accept array filters, but they take them
in DIFFERENT places:

* `update` takes them in each update **statement** (`updates[].arrayFilters`),
  because the command may carry many statements, each with its own;
* `findAndModify` takes them in the **command** (`arrayFilters` beside `query`
  and `update`), because it updates a single document.

A **top-level** `arrayFilters` on `update` is not a field of the update
command's IDL: mongod refuses it with code 40415 (`IDLUnknownField`),
**before** it looks at anything else in the request.

## The verdicts

| case | mongod 8.3.9 | mongod 9.0.8 | kryptondb |
|---|---|---|---|
| statement | updated | updated | updated |
| command | code=40415 | code=40415 | not-updated |
| none | updated | updated | updated |
| findAndModify | updated | updated | updated |

`updated` means the array element was changed; `not-updated` means the
command answered `ok` and changed nothing; `code=40415` is the refusal.

## What was wrong

KryptonDB read the array filters from the **command**, not from the update
statement. Every real driver sends them inside the statement, so the form
KryptonDB understood was the form no driver sends, and the form drivers do
send was **silently ignored**: the update matched nothing and the server
answered `ok` with `n: 0`. A silent wrong answer is worse than an error.

## The fix

The array filters are read from each update statement, the way mongod reads
them. `findAndModify`, which updates a single document, keeps the command
form — that one is mongod's shape and was already right.

## The one divergence left, and where it is closed

The `command` case: mongod refuses a top-level `arrayFilters` on `update`
with 40415, KryptonDB still ignores it. That is the IDL field gate, which
lands in its own commit right after this one; the table above is the
measurement BEFORE that gate and is re-measured when it lands.
