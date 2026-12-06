# The immutable `_id`

*What was measured:* what mongod 8.3.9, what mongod 9.0.8 and what
KryptonDB 1.1.0 answer for every way a write can touch the primary key,
on 170 cases.
*How:* `scripts/perf-campaign/probe_immutable_id.py`, whose raw output is
`immutable-id-raw.json` in this directory.
`scripts/perf-campaign/check_immutable_id.py` re-derives every number and
every answer quoted below from that raw file.

## 1. The gap this record closes

KryptonDB refused EVERY write that named the `_id`, with one static
answer -- `E66: immutable _id` -- raised before the statement ran,
whatever the document held and whatever the write carried. A write of
the value the `_id` already holds was refused, a write of a value mongod
accepts was refused with the wrong code, and the refusal never named the
path it refused.

mongod decides per document: whether a write may touch the primary key
depends on the value that is STORED, so the answer is a property of the
document, not of the statement.

## 2. The rules mongod applies

* **The operator path** (an update document with operators) compares the
  value the write carries with the stored `_id` EXACTLY: the types count
  (an int `1`, a long `1` and a double `1.0` are three different values)
  and the documents inside compare IN THEIR ORDER. The refusal is code
  **66** (`ImmutableField`), and its message names the path:
  `Performing an update on the path '_id.b' would modify the immutable
  field '_id'`.
* **The replacement path and the pipeline path** compare the two `_id`
  values the way mongod compares two KEYS: the numbers compare across
  their types (a long `1` is the same key as an int `1`) and the
  documents inside compare in their order. The refusal is code **66**
  too, in the shape `After applying the update, the (immutable) field
  '_id' was found to have been altered to _id: 2`. A pipeline compares
  the documents WITHOUT their order, because a pipeline that only
  reorders the fields changes nothing.
* **A write that CREATES a field inside the `_id`** is refused in the
  shape `Updating the path '_id' to _id: { a: 1, b: 1 } would modify the
  immutable field '_id'`: the container that gained the field and its
  new value.
* **A path that cannot traverse the `_id`** is refused BEFORE the write
  runs, with code **28** (`PathNotViable`): `Cannot create field 'b' in
  element {_id: 1}`.
* **An `_id` that is an array** is never stored: code **53**
  (`InvalidIdField`), `The '_id' value cannot be of type array`.
* **The upsert** compares the `_id` the update writes with the filter's
  `_id` EXACTLY on the operator path (a filter `{_id: 1}` with a
  `$set: {_id: 1.0}` is refused) and the way two keys compare on the
  replacement and pipeline paths.
* **The plan executor names itself**: the update path answers a
  `writeError` (which carries no `codeName`) whose message starts with
  `Plan executor error during update :: caused by ::`, and
  `findAndModify` answers a COMMAND error (`ok: 0`) with the
  `codeName` of the code.

## 3. The cases

The 170 cases cover every operator, the replacement, the pipeline, the
upsert, `findAndModify`, the insert and the bulk write. mongod 8.3.9 and
mongod 9.0.8 agree on EVERY one of them, and KryptonDB answers the
mongod 9.0.8 reference on EVERY one of them: **170 of 170**, byte for
byte. The three rows that used to differ (section 4) were closed by the
operator-error mechanism, whose own record is `operator-errors.md`.

| what the write does | mongod 8.3.9 | mongod 9.0.8 | KryptonDB |
| --- | --- | --- | --- |
| `$set` of the value the `_id` holds | accepted | accepted | accepted |
| `$set` of another value | 66 | 66 | 66 |
| `$set` of a long `1` over a stored int `1` | 66 | 66 | 66 |
| `$set` of a sub-field that is there | 66 | 66 | 66 |
| `$set` of a sub-field that is not there | 66 | 66 | 66 |
| `$set` of a sub-field of a scalar `_id` | 28 | 28 | 28 |
| `$unset` of the `_id` | 66 | 66 | 66 |
| `$unset` of a sub-field of a scalar `_id` | accepted | accepted | accepted |
| `$rename` onto the `_id` | 66 | 66 | 66 |
| `$rename` of a field that is not there | accepted | accepted | accepted |
| `$inc`/`$mul`/`$min`/`$max`/`$currentDate` of the `_id` | 66 | 66 | 66 |
| `$inc`/`$mul`/`$min`/`$max`/`$bit` that leaves the value | accepted | accepted | accepted |
| `$pop`/`$pull`/`$pullAll` against a scalar `_id` | 14 / 2 | 14 / 2 | 14 / 2 |
| a replacement that carries the same key | accepted | accepted | accepted |
| a replacement that carries another key | 66 | 66 | 66 |
| a replacement that carries an array `_id` | 53 | 53 | 53 |
| a pipeline that carries the same key | accepted | accepted | accepted |
| a pipeline that carries another key | 66 | 66 | 66 |
| a pipeline that only reorders the `_id` | accepted | accepted | accepted |
| an upsert that names its own `_id` | accepted | accepted | accepted |
| an upsert that names another `_id` | 66 | 66 | 66 |
| an insert of an array `_id` | 53 | 53 | 53 |
| a bulkWrite of an array `_id` | 53 | 53 | 53 |
| `findAndModify` that changes the `_id` | 66 | 66 | 66 |
| `findAndModify` that carries an array `_id` | 53 | 53 | 53 |

The codes of the refusals, one by one, are re-derived by the checker:
`set_id_i64_over_i32`, `set_sub_diff`, `set_sub_new`, `unset_id_i32` and
`rename_to_id` carry 66, `set_sub_scalar` carries 28, `repl_id_str_over_i32`
and `pipe_id_str_over_i32` carry 66, `upsert_conflict` carries 66,
`insert_array_id` and `bulkwrite_array_id` carry 53, `fam_set_diff`
carries 66 and `fam_repl_array` carries 53.

## 4. The three rows that are now closed

The `$push` and `$addToSet` type errors used to answer mongod's CODE (2)
but not its wording: mongod names the type it found and prints the
document (`The field '_id' must be an array but is of type int in
document {_id: 1}`), KryptonDB said `The field '_id' must be an array but
is of type number`. The operator-error mechanism fixed them for every
field and not only for the `_id`, and the checker below pins all three
so they cannot drift back.

| case | mongod 9.0.8 | KryptonDB |
| --- | --- | --- |
| `push_scalar` | 2, `The field '_id' must be an array but is of type int in document {_id: 1}` | the same, byte for byte |
| `addtoset_scalar` | 2, `Cannot apply $addToSet to non-array field. Field named '_id' has non-array type int` | the same, byte for byte |
| `push_doc_id` | 2, `The field '_id' must be an array but is of type object in document {_id: { a: 1 }}` | the same, byte for byte |

The plan-executor prefix travels with them: the messages above are the
BARE mongod text, and the update command puts `Plan executor error
during update :: caused by ::` in front of it.

## 5. What this record does not cover

* The **record layout**: mongod keeps the `_id` FIRST in the record,
  whatever order the client sent the fields in (measured: an insert of
  `{a: 1, _id: 5}` is stored as `{_id: 5, a: 1}`). KryptonDB keeps the
  client's order. That is the layout of the record, not the immutability
  of the key, and it is measured on its own.
* The **generated `_id`** of an upsert: its ObjectId shape and the place
  it takes in the record are other measurements.
* The **`$push`/`$addToSet` wording**, the **type word** of an error
  (`number` against mongod's `int`) and the **document the error prints**
  were the next mechanism's; they are closed now and measured on their
  own in `operator-errors.md`.
* The **change stream**: a write that leaves the `_id` as it was changes
  nothing, and so publishes no event (measured on 8.3.9 and 9.0.8).
