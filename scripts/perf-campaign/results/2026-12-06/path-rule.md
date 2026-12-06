# The PATH rule: a path that cannot be used is refused

*What was measured:* what mongod 8.3.9, what mongod 9.0.8 and what
KryptonDB 1.1.0 answer when a write's path runs into a value that is
not a document.
*How:* `scripts/perf-campaign/probe_path_rule.py`, whose raw output is
`path-rule-raw.json` in this directory.
`scripts/perf-campaign/check_path_rule.py` re-derives every number and
every answer quoted below from that raw file.

| | |
|---|---|
| cases measured | **26** (78 answers: one per case per server) |
| the two references | mongod 8.3.9 and mongod 9.0.8 agree on **every** case |
| KryptonDB | answers the 9.0 reference on **all** of them |
| the code | **28** (`PathNotViable`) |
| Recorded | 2026-12-07 |

## 1. The gap this record closes

KryptonDB accepted a write whose path could not be used at all:
`$set` on `a.b` against a document that holds `a: 5` was silently
ignored or misapplied, while mongod refuses it with code **28**
(`PathNotViable`) and a message of its own. The refusal is raised
while the write runs, so the command that refuses it names the plan
executor in front of the message:
`Plan executor error during update :: caused by :: Cannot create
field 'b' in element {a: 5}`.

This mechanism makes KryptonDB refuse the write the way mongod does,
for **every** modifier that touches a path, with mongod's code and
mongod's own three sentences.

## 2. The rules mongod applies

* **The code is 28 (`PathNotViable`)** for every refusal of this family.
* **The writers say "Cannot create field".** The modifiers that WRITE a
  value (`$set`, `$inc`, `$mul`, `$min`, `$max`, `$push`, `$addToSet`,
  `$bit`, `$currentDate`) and `$rename`'s TARGET say
  `Cannot create field 'b' in element {a: 5}`: the leaf that could
  not be created, and the element it could not be created in, printed
  as a one-field document.
* **The readers say "Cannot use the part".** The modifiers that READ a
  path (`$pull`, `$pullAll`, `$pop`) say
  `Cannot use the part (b) of (a.b) to traverse the element ({a: 5})`:
  the part of the path that could not be used, the whole path, and the
  element.
* **`$rename`'s SOURCE says a third thing**, with a lower-case
  `cannot` and the part named first: `cannot use the part (a of a.b) to
  traverse the element ({a: 5})`.
* **`$unset` and `$setOnInsert` are ACCEPTED**: a write that removes a
  field, and a write that only runs on an insert, never need the path
  to be usable.
* **The command names the plan executor.** The update command and the
  bulkWrite's update op say `during update`; findAndModify says
  `during findAndModify`.
* **The STORED document decides.** The check runs against the
  document as it is stored, not against the running copy of it, so
  that a path which conflicts with an existing field stays the
  separate rule mongod gives it (code **40**, `Updating the path
  'a.b' would create a conflict at 'a'`) rather than being answered
  with the wrong code.

## 3. The matrix

Each row is a write against a document whose path cannot be used. The
two references agree on every one of them, and KryptonDB answers the
9.0 reference on every one of them.

| the write | the document | mongod 8.3.9 and 9.0.8 | KryptonDB 1.1.0 |
|---|---|---|---|
| `$set` on `a.b` | `{_id: 1, a: 5}` | 28, `Cannot create field 'b' in element {a: 5}` | the same |
| `$inc` on `a.b` | `{_id: 1, a: 5}` | 28, `Cannot create field 'b' in element {a: 5}` | the same |
| `$mul` on `a.b` | `{_id: 1, a: 5}` | 28, `Cannot create field 'b' in element {a: 5}` | the same |
| `$min` on `a.b` | `{_id: 1, a: 5}` | 28, `Cannot create field 'b' in element {a: 5}` | the same |
| `$max` on `a.b` | `{_id: 1, a: 5}` | 28, `Cannot create field 'b' in element {a: 5}` | the same |
| `$push` on `a.b` | `{_id: 1, a: 5}` | 28, `Cannot create field 'b' in element {a: 5}` | the same |
| `$addToSet` on `a.b` | `{_id: 1, a: 5}` | 28, `Cannot create field 'b' in element {a: 5}` | the same |
| `$bit` on `a.b` | `{_id: 1, a: 5}` | 28, `Cannot create field 'b' in element {a: 5}` | the same |
| `$currentDate` on `a.b` | `{_id: 1, a: 5}` | 28, `Cannot create field 'b' in element {a: 5}` | the same |
| `$pull` on `a.b` | `{_id: 1, a: 5}` | 28, `Cannot use the part (b) of (a.b) to traverse the element ({a: 5})` | the same |
| `$pullAll` on `a.b` | `{_id: 1, a: 5}` | 28, `Cannot use the part (b) of (a.b) to traverse the element ({a: 5})` | the same |
| `$pop` on `a.b` | `{_id: 1, a: 5}` | 28, `Cannot use the part (b) of (a.b) to traverse the element ({a: 5})` | the same |
| `$unset` on `a.b` | `{_id: 1, a: 5}` | accepted | accepted |
| `$setOnInsert` on `a.b` | `{_id: 1, a: 5}` | accepted | accepted |
| `$rename` from `a.b` | `{_id: 1, a: 5}` | 28, `cannot use the part (a of a.b) to traverse the element ({a: 5})` | the same |
| `$rename` to `b.c` | `{_id: 1, a: 1, b: 5}` | 28, `Cannot create field 'c' in element {b: 5}` | the same |

Every message above is prefixed by `Plan executor error during update
:: caused by :: `, except the findAndModify row, which says
`during findAndModify`.

## 4. The shapes of the path

The element that cannot be traversed is printed as a one-field
document, and its shape is what mongod prints.

| the write | the document | mongod 8.3.9 and 9.0.8 |
|---|---|---|
| `$set` on `a.b.c` | `{_id: 1, a: {b: 5}}` | 28, `Cannot create field 'c' in element {b: 5}` |
| `$set` on `a.b.c` | `{_id: 1, a: 5}` | 28, `Cannot create field 'b' in element {a: 5}` |
| `$set` on `a.b` | `{_id: 1, a: [{b: 1}]}` | 28, `Cannot create field 'b' in element {a: [ { b: 1 } ]}` |
| `$set` on `a.0.b` | `{_id: 1, a: [5]}` | 28, `Cannot create field 'b' in element {0: 5}` |
| `$set` on `a.0` | `{_id: 1, a: 5}` | 28, `Cannot create field '0' in element {a: 5}` |
| `$set` on `a.0.c` | `{_id: 1, a: [{b: 1}]}` | accepted |
| `$set` on `a.0` | `{_id: 1, a: [5]}` | accepted |
| `$set` on `a.b.c` | `{_id: 1, a: {}}` | accepted |

A NAMED part cannot index an array, so `$set` on `a.b` against
`a: [{b: 1}]` is refused, while the NUMERIC part `a.0.c` reaches the
element of the array and is accepted. The element of an array is
named by its index, so the element that cannot be traversed is
printed as `{0: 5}`.

## 5. How to reproduce

```sh
cd /home/nhrdev/Rust/kryptondb
target/bench-venv/bin/python scripts/perf-campaign/probe_path_rule.py \
  --mongo-port 27099 --mongo9-port 27100 --kryptondb-port 27199 \
  --out scripts/perf-campaign/results/2026-12-06/path-rule-raw.json
target/bench-venv/bin/python scripts/perf-campaign/check_path_rule.py
```

The probe seeds every server identically, runs every case against
every server, and writes the code and the message it got. The MongoDB
9.0 reference is the Docker container `mongo:9.0.8` on 27100.