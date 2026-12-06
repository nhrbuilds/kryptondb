# The update modifiers' error messages

*What was measured:* what mongod 8.3.9, what mongod 9.0.8 and what
KryptonDB 1.1.0 answer when an update modifier refuses a write.
*How:* `scripts/perf-campaign/probe_operator_errors.py`, whose raw output
is `operator-errors-raw.json` in this directory.
`scripts/perf-campaign/check_operator_errors.py` re-derives every number
and every answer quoted below from that raw file.

| | |
|---|---|
| cases measured | **74** (222 answers: one per case per server) |
| the two references | mongod 8.3.9 and mongod 9.0.8 agree on **every** case |
| KryptonDB | answers the 9.0 reference on **72** of them |
| the types measured | **17** BSON types |
| Recorded | 2026-12-07 |

## 1. The gap this record closes

KryptonDB refused a write against a field that is not an array with
**$push's own sentence**, whatever the operator was, and it named the
types it found with two coarse words: a number was `number` and
everything else was `value`. mongod names the type it found by its
BSON name (`int`, `long`, `double`, `objectId`, `binData`, `regex`,
`timestamp`, `minKey`, `maxKey`, `javascript`, `decimal`), it uses a
**different sentence for `$addToSet`**, it prints **the document** the
write refused, and the command that refuses it names the plan executor
in front of the message.

Underneath that, the update's own refusals were wrong too: their
**codes** were mongod's codes only by accident (2 where mongod says 9
for `$pop`, 2 where mongod says 14 for `$addToSet`'s `$each`), their
**words** were KryptonDB's own, and three writes that mongod refuses
were **accepted** (`$currentDate` with a number, a `$pull` with an
unknown condition operator, and an unknown update modifier).

The three rows the immutable-`_id` record named as the next
mechanism's were exactly these: `push_scalar`, `addtoset_scalar` and
`push_doc_id`. They are closed here, and `check_immutable_id.py` pins
all three so they cannot drift back.

## 2. The rules mongod applies

* **The type word is the BSON type name.** An int is `int` and not
  `number`, a long is `long`, a double is `double`, a decimal is
  `decimal`, an ObjectId is `objectId`, binary data is `binData`, a
  regular expression is `regex`, a timestamp is `timestamp`, the two
  keys are `minKey` and `maxKey`, and JavaScript code is `javascript`.
  The values measured: **17 types**.
* **`$push` and `$addToSet` do not say the same thing.** `$push` names
  the WHOLE path and prints the document it refused:
  `The field 'a.b' must be an array but is of type int in document {_id: 1}`.
  `$addToSet` names the LAST segment of the path and prints no
  document: `Cannot apply $addToSet to non-array field. Field named 'b' has non-array type int`.
* **The printed document carries the `_id` only**: mongod prints
  `{_id: 1}` for a document that also holds other fields, and
  `{_id: { a: 1 }}` for a document whose `_id` is a document.
* **The command names the plan executor.** The update command and the
  bulkWrite's update op say `Plan executor error during update ::
  caused by :: ...`; findAndModify says
  `Plan executor error during findAndModify :: caused by :: ...`. The
  refusal itself is code **2** (`BadValue`) for the array operators and
  code **14** (`TypeMismatch`) for the numeric ones.
* **A refusal raised while the update is PARSED names no executor.**
  mongod parses the update before the plan executor runs, so the
  argument-level refusals carry their code and their words alone: the
  unknown modifier is code **9** (`FailedToParse`), the `$pop` direction
  is code **9**, the `$addToSet` `$each` is code **14**, and the rest
  are code **2** (`BadValue`).

## 3. The matrix

Each row is a value stored in the field `f` and the write that meets
it. The two references agree on every one of them, and KryptonDB
answers the 9.0 reference on every one of them.

| the value of `f` | the type mongod names | `$push` | `$addToSet` | `$inc` |
|---|---|---|---|---|
| int | `int` | 2 | 2 | accepted |
| long | `long` | 2 | 2 | accepted |
| double | `double` | 2 | 2 | accepted |
| decimal | `decimal` | 2 | 2 | accepted |
| string | `string` | 2 | 2 | 14 |
| bool | `bool` | 2 | 2 | 14 |
| null | `null` | 2 | 2 | 14 |
| object | `object` | 2 | 2 | 14 |
| array | `array` | accepted | accepted | 14 |
| date | `date` | 2 | 2 | 14 |
| objectId | `objectId` | 2 | 2 | 14 |
| binData | `binData` | 2 | 2 | 14 |
| regex | `regex` | 2 | 2 | 14 |
| timestamp | `timestamp` | 2 | 2 | 14 |
| minKey | `minKey` | 2 | 2 | 14 |
| maxKey | `maxKey` | 2 | 2 | 14 |
| javascript | `javascript` | 2 | 2 | 14 |

The codes: **2** for the array operators, **14** for `$inc` against a
field that is not a number. The `$inc` refusal names the field's last
segment and the type it found: `Cannot apply $inc to a value of
non-numeric type. {_id: 1} has the field 'f' of non-numeric type
objectId`.

## 4. The refusals of the update's own arguments, now closed

These were measured against both references, and KryptonDB now answers
them with mongod's own code and mongod's own words.

| the write | mongod 8.3.9 and 9.0.8 |
|---|---|
| `$push` with `$each` that is not an array | 2, `The argument to $each in $push must be an array but it was of type: int` |
| `$addToSet` with `$each` that is not an array | 14, `The argument to $each in $addToSet must be an array but it was of type int` |
| `$pullAll` with an argument that is not an array | 2, `$pullAll requires an array argument but was given a int` |
| `$pop` with a value that is not 1 or -1 | 9, `$pop expects 1 or -1, found: 2` |
| `$pop` with a value that is not a number | 9, `Expected a number in: f: "x"` |
| `$bit` with a value that is not a document | 2, `The $bit modifier is not compatible with a int. You must pass in an embedded document: {$bit: {field: {and/or/xor: #}}` |
| `$bit` with an argument that is not an integer | 2, `The $bit modifier field must be an Integer(32/64 bit); a 'string' is not supported here: {and: "x"}` |
| `$currentDate` with a value that is not a boolean | 2, `int is not valid type for $currentDate. Please use a boolean ('true') or a $type expression ({$type: 'timestamp/date'}).` |
| `$rename` with a target that is not a string | 2, `The 'to' field for $rename must be a string: f: 5` |
| an unknown modifier | 9, `Unknown modifier: $bogus. Expected a valid update modifier or pipeline-style update specified as an array` |
| `$pull` with an unknown condition operator | 2, `unknown top level operator: $bogus. If you have a field name that starts with a '$' symbol, consider using $getField or $setField.` |

The unknown modifier is the backlog's **O17**, and it is measured here
against both references.

## 5. What is still open, and measured

One family is left, and it is the **PATH rule**: a write whose path
cannot be created because the path runs into a value that is not a
document. mongod refuses it with code **28** (`PathNotViable`) and a
message of its own; KryptonDB accepts the write.

| the write | mongod 8.3.9 and 9.0.8 | KryptonDB 1.1.0 |
|---|---|---|
| `$set` on a path that runs into a scalar | 28, `Plan executor error during update :: caused by :: Cannot create field 'b' in element {a: 5}` | **accepted** |
| `$inc` on a path that runs into a scalar | 28, `Plan executor error during update :: caused by :: Cannot create field 'b' in element {a: 5}` | **accepted** |

Measured on the same servers, mongod refuses that write for **every**
modifier that writes a value (`$set`, `$inc`, `$mul`, `$min`, `$max`,
`$push`, `$addToSet`, `$bit`, `$currentDate`) with the message above,
and for the three that read a path (`$rename`, `$pull`, `$pullAll`,
`$pop`) with a different one: `cannot use the part (b) of (a.b) to
traverse the element ({a: 5})`. `$unset` and `$setOnInsert` are
**accepted** by mongod. That is the next mechanism.

## 6. How to reproduce

```sh
cd /home/nhrdev/Rust/kryptondb
target/bench-venv/bin/python scripts/perf-campaign/probe_operator_errors.py \
  --mongo-port 27099 --mongo9-port 27100 --kryptondb-port 27199 \
  --out scripts/perf-campaign/results/2026-12-06/operator-errors-raw.json
target/bench-venv/bin/python scripts/perf-campaign/check_operator_errors.py
```

The probe seeds every server identically, runs every case against
every server, and writes the code and the message it got. The MongoDB
9.0 reference is the Docker container `mongo:9.0.8` on 27100.