# The `validationLevel: "constraint"` surface

What mongod 9.0's fourth validation level means, and where KryptonDB
stands against it. Measured against mongod 8.3.9 (`127.0.0.1:27099`),
mongod 9.0.8 (`127.0.0.1:27100`, the MongoDB 9.0 reference in Docker)
and kryptondb (`127.0.0.1:27199`).

28 cases, the script `scripts/perf-campaign/probe_constraint_validation.py`,
the raw output `constraint-validation-raw.txt`, the checker
`scripts/perf-campaign/check_constraint_validation.py`.

**26 of the 28 cases match mongod 9.0.8 exactly, word for word and code
for code.** The two that do not are named below.

## The rules

`constraint` is not another word for `strict`. It is a **stored level of
its own**, and mongod keeps four things apart that a collection's options
otherwise blur:

- **The stored level can be absent.** A collection created with a
  validator and no `validationLevel` carries no level at all -- mongod's
  own catalog says so, and so does its options echo. The BEHAVIOUR of an
  absent level is `strict`, but the upgrade path below tells an absent
  level from an explicit `strict`, so the two are not the same thing.
- **The level can only be reached from an explicit `strict`.** A
  collection whose level is absent, `off` or `moderate` refuses the
  upgrade with the code 2 and the words `validationLevel can only be
  changed to 'constraint' from 'strict'`.
- **The validator is frozen while the level is `constraint`.** Any
  collMod that carries a validator is refused with the code 2 and the
  words `Validator cannot be changed when Validation level is
  'constraint'` -- even the very same validator.
- **`warn` cannot be combined with `constraint`**, at create time and
  later, with the code 2 and the words `Validation action of 'warn' is
  not allowed when Validation level is 'constraint'`. This rule is
  checked FIRST: it keys off the RESULTING level, so it answers even
  when the level itself could not be reached (a `moderate` collection
  asking for `constraint` **and** `warn` at once is refused with
  the `warn` words, not with the `from 'strict'` ones).

## The prepare protocol

The upgrade is mongod's **two-step protocol**, and the first step is the
`prepareConstraintValidationLevel` field:

1. A collMod that sets `prepareConstraintValidationLevel` prepares the
   collection. While the flag is set, the **validator cannot change** --
   the code 2 and the words `Validator cannot be changed while
   prepareConstraintValidationLevel is set. To make validator changes,
   first run: db.runCommand({collMod: "<collection>",
   prepareConstraintValidationLevel: false})`. The check is on the
   STORED flag, so even a collMod that clears it cannot carry a
   validator.
2. Setting the flag **materialises the level the upgrade needs**: a
   collection with no level at all gets `strict`, so it can be raised.
3. A LATER collMod that asks for `validationLevel: "constraint"` then
   reaches the level, and the flag is dropped. The flag and the upgrade
   in ONE collMod do not make it.
4. The collection must already satisfy the validator. mongod scans it
   and, if a document does not, refuses the upgrade with the code
   12370902 (`Location12370902`) and the words `Cannot upgrade
   validationLevel to 'constraint': the collection contains documents
   that do not satisfy the validator. First offending document _id: <id>
   Run db.<collection>.find({"$nor": [<validator>]}) to find
   non-compliant documents.` -- the FIRST document in scan order, and
   the validator in mongod's shell style.

The flag's own type: every number is accepted and read as a truthiness
(0 clears it, 1 sets it), a boolean is taken as it is, and a string is
the code 14 `TypeMismatch`.

## The cases

| case | mongod 9.0.8 | KryptonDB |
| --- | --- | --- |
| create with `validationLevel: "constraint"` | ok | **ok** |
| create with `constraint` and `validationAction: "warn"` | code 2, `Validation action of 'warn' is not allowed when Validation level is 'constraint'` | **the same** |
| create with `constraint` and no validator | ok | **ok** |
| create with `validationLevel: "strict"` | ok | ok |
| create with a validator and no level | ok | ok |
| create with `validationLevel: "bogus"` | code 2, `Enumeration value 'bogus' for field 'create.validationLevel' is not a valid value.` | **the same** |
| create with `validationAction: "bogus"` | code 2, `Enumeration value 'yell' for field 'create.validationAction' is not a valid value.` | **the same** |
| create a time-series collection with a validationLevel | code 72, `'timeseries' is not allowed with 'validationLevel'` | **accepted** (open row) |
| insert a valid document into a constraint collection | ok | **ok** |
| insert an invalid document | code 121, `Document failed validation` | **the same** (with the same `errInfo`) |
| update a valid document into an invalid one | code 121, `Plan executor error during update :: caused by :: Document failed validation` | **the same** (with the same `errInfo`) |
| collMod the validator of a constraint collection | code 2, `Validator cannot be changed when Validation level is 'constraint'` | **the same** |
| collMod a constraint collection to the `warn` action | code 2, `Validation action of 'warn' is not allowed when Validation level is 'constraint'` | **the same** |
| collMod a constraint collection back to `strict` | ok | **ok** |
| collMod a constraint collection to `constraint` again | ok (it is not an upgrade) | **ok** |
| collMod a strict collection to `constraint` | code 2, `Cannot upgrade validationLevel to 'constraint' without first setting prepareConstraintValidationLevel to true` | **the same** |
| collMod a collection without a level to `constraint` | code 2, `validationLevel can only be changed to 'constraint' from 'strict'` | **the same** |
| collMod a strict collection to `constraint` with a validator | code 2, `Cannot change the validator in the same collMod that upgrades validationLevel to 'constraint'` | **the same** |
| collMod with a bogus `validationLevel` | code 2, `Enumeration value 'bogus' for field 'collMod.validationLevel' is not a valid value.` | **the same** |
| collMod a strict collection to `constraint` with a validator **and** `warn` | code 2, `Validation action of 'warn' is not allowed when Validation level is 'constraint'` | **the same** |
| collMod a moderate collection to `constraint` with `warn` | code 2, `Validation action of 'warn' is not allowed when Validation level is 'constraint'` | **the same** |
| the prepare flag and then the upgrade | ok (the collection reaches `constraint`) | **ok** |
| the prepare flag and the upgrade in one collMod | code 2, `Cannot upgrade validationLevel to 'constraint' without first setting prepareConstraintValidationLevel to true` | **the same** |
| the validator cannot change while the flag is set | code 2, `Validator cannot be changed while prepareConstraintValidationLevel is set. To make validator changes, first run: db.runCommand({collMod: "<collection>", prepareConstraintValidationLevel: false})` | **the same** |
| the prepare flag with a wrong type | code 14, `BSON field 'collMod.prepareConstraintValidationLevel' is the wrong type 'string', expected types '[int, long, bool, double, decimal]'` | **the same** |
| the prepare flag on a collection without a level, then the upgrade | ok | **ok** |
| the upgrade with a document that breaks the validator | code 12370902, `Cannot upgrade validationLevel to 'constraint': ... First offending document _id: 9 Run db.cw.find({"$nor": [{ a: { $gt: 10 } }]}) ...` | **the same** |
| the options of a constraint collection | `{validator: {a: {$gt: 10}}, validationLevel: 'constraint'}` | **`{}`** (open row) |

## The rows this record does not close

Both are NAMED, not skipped.

**A time-series collection with a `validationLevel` is accepted by
KryptonDB and refused by both mongods.** mongod refuses it with the code
72 and the words `<ns>: 'timeseries' is not allowed with
'validationLevel'` (the rule holds on 8.3.9 and on 9.0.8 alike). This
is the time-series collection's own rule about the validation options,
not the `constraint` level, so it is measured here and fixed in its own
mechanism.

**`listCollections` does not echo the validator or the level.** mongod
echoes `{validator: ..., validationLevel: 'constraint'}` for a
constraint collection; KryptonDB echoes nothing. The level IS stored and
the rules ARE enforced -- the echo is missing, and it is the
`listCollections` options gap that the backlog records as its own item.

## The 8.3.9 column

mongod 8.3.9 refuses the level itself, before anything else:
`Validation level 'constraint' is not supported with current FCV`, the
code 72 `InvalidOptions`. Every case that needs a constraint collection
therefore answers on 8.3.9 with the FCV refusal (at create time) or with
`ns does not exist` (a collMod on a collection that could not be
created). The prepare flag is not even a field there: 8.3.9 refuses it
as an unknown field, the code 40415 `IDLUnknownField`. KryptonDB has no
FCV, so it accepts the level; the difference is the feature's own
version gate, and it is deliberate.
