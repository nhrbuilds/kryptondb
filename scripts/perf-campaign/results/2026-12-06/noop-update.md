# The no-op update accounting

*What was measured:* what mongod 8.3.9, what mongod 9.0.8 and what
KryptonDB 1.1.0 answer for a write that leaves the document exactly as it
was, on 15 cases.
*How:* `scripts/perf-campaign/probe_noop_update.py`, whose raw output is
`noop-update-raw.json` in this directory.
`scripts/perf-campaign/check_noop_update.py` re-derives every number and
every answer quoted below from that raw file.

## 1. The gap this record closes

mongod's reply carries two numbers: `n`, the documents the statement
matched, and `nModified`, the documents it actually changed. A write that
changes nothing is not a modification, so `nModified` is 0 while `n` stays
1.

KryptonDB counted every matched document as modified, so a client could not
tell a write that changed something from a write that changed nothing, and
a multi update that touched one document out of two reported 2.

## 2. The rule mongod applies

Whether a write changed the document is decided by comparing the document
the write produced with the document it started from:

* a **classic** update (an update document or a replacement): the same
  fields, **in the same order**, with the same values. A replacement that
  only reorders the fields IS a change.
* an **update pipeline**: the same fields with the same values, the field
  **order ignored**. A pipeline that only reorders the fields changes
  nothing.
* the **types count**: an int `1` and a double `1.0` are different values,
  so a write that changes the type of a field IS a change.
* a write that changed nothing **writes no record**: the record keeps the
  fields it had, and no change event is published.

## 3. The cases

The table quotes `nModified`; `n` is 1 on every row but the multi update,
which is 2, and the upsert, which is 1 as well.

| case | what the write does | mongod 8.3.9 | mongod 9.0.8 | KryptonDB |
| --- | --- | --- | --- | --- |
| `noop_set_field` | a $set of the value the field already holds | 0 | 0 | 0 |
| `noop_set_nested` | a $set of a nested field that already holds the value | 0 | 0 | 0 |
| `noop_unset_absent` | a $unset of a field that is not there | 0 | 0 | 0 |
| `noop_addtoset_existing` | an $addToSet of an element the array already holds | 0 | 0 | 0 |
| `push_existing` | a $push of an element the array already holds (the array grows) | 1 | 1 | 1 |
| `noop_rename_absent` | a $rename of a field that is not there | 0 | 0 | 0 |
| `noop_inc_zero` | an $inc of zero | 0 | 0 | 0 |
| `set_type_change` | a $set that changes the TYPE of the field (1.0 to 1) | 1 | 1 | 1 |
| `mixed_multi` | a multi update of two documents, one of them unchanged | 1 | 1 | 1 |
| `pipeline_same` | an update pipeline that sets the value the field already holds | 0 | 0 | 0 |
| `pipeline_reorder` | an update pipeline that only reorders the fields | 0 | 0 | 0 |
| `pipeline_addfields_same` | an update pipeline that adds a field the document already holds | 0 | 0 | 0 |
| `replacement_same` | a replacement with the same fields and the same order | 0 | 0 | 0 |
| `replacement_reordered` | a replacement that only reorders the fields | 1 | 1 | 1 |
| `upsert_plain` | an upsert (an inserted document is not a modification) | 0 | 0 | 0 |

## 4. What this record does not cover

* The **record layout**: mongod keeps the `_id` first in the record, whatever
  order the client sent the fields in (measured: an insert of
  `{a: 1, _id: 5}` is stored as `{_id: 5, a: 1}`). KryptonDB stores the
  client's order. That is the layout of the record, not the accounting of
  the write, and it is measured on its own.
* The **generated `_id`** of an upsert: its ObjectId shape and the place it
  takes in the record are other measurements.
* The **change stream**: a write that changed nothing publishes no event in
  KryptonDB, the same shape mongod answers; the event stream itself is
  measured on its own.