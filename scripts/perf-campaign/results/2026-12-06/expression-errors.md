# The shape of an expression failure — mongod 8.3.9, mongod 9.0.8, KryptonDB 1.1.0

> **Superseded (2026-12-11).** The date parser this record describes was rewritten from scratch against a live mongod's answers (commit `10ce497` on `main`; the pre-reset commit is `6542f30`); it is no longer a port of the grammar mongod vendors. The measurements below stand; the prose describing the implementation is historical. One number below needs reading carefully: "262 of 262" counts agreement with mongod 9.0.8 wherever the two mongods disagree, because the checker substitutes the 9.0.8 answer. Against mongod 8.3.9 it is 256 of 262; the six differences are whitespace-only strings, where 8.3.9 words the refusal as an incomplete date and this tree follows the pinned acceptance test.

**What this measures.** A failure inside an expression is reported in one of
four shapes, and mongod chooses between them by *when* it raised the failure.
KryptonDB answered every expression failure in one shape (the executor's),
so a client could not tell a bad specification from a runtime failure. This
record measures the four shapes against the two live mongods, and the
operators mongod folds at optimize time.

| | |
|---|---|
| Reference (mongod) | `db version v8.3.9`, 127.0.0.1:27099 |
| Reference (mongod 9) | the `mongo:9.0.8` container, 127.0.0.1:27100 |
| Reference (KryptonDB) | the release binary, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_expression_errors.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-06/expression-errors-raw.txt` |
| Checker | `scripts/perf-campaign/check_expression_errors.py` (re-derives every number below) |
| Recorded | 2026-12-07 |

## The four shapes

| when mongod raises it | the message | an example |
|---|---|---|
| the specification is invalid | `Invalid $project :: caused by :: <reason>` (and bare in the stages mongod does not validate) | an unknown expression: `Invalid $project :: caused by :: Unknown expression $sampleRate` (the code 31325), and in `$addFields`: `Invalid $addFields :: caused by :: Unrecognized expression '$sampleRate'` (the code 168) |
| the expression is constant, so the optimizer folds it | `Failed to optimize pipeline :: caused by :: <reason>` | `Failed to optimize pipeline :: caused by :: cannot apply $asin to 2, value must be in [-1,1]` (the code 50989) |
| the expression failed while it ran | `Executor error during aggregate command on namespace: <ns> :: caused by :: <reason>` | the same `$asin` failure, read from a document (the code 50989) |
| the metadata the query cannot have | the reason, bare | `query requires $search root document id metadata, but it is not available` (the code 40218) |

The stage decides the *wording* of a specification failure: `$project` says
`Unknown expression $X` (the code 31325), `$addFields` and `$set` say
`Unrecognized expression '$X'` (the code 168), and `$match`'s `$expr` and
`$replaceWith` say it bare (the code 168).

## What the measurement says

| | count |
|---|---|
| cases measured | **34** |
| cases where KryptonDB answers exactly what mongod answers | **34** |
| cases where KryptonDB differs | **0** |
| operators measured for the optimizer's folding | **94** |
| operators mongod 8.3.9 folds | **94** |
| operators mongod 9.0.8 folds | **94** |
| the operators KryptonDB folds | **94** (the same 94) |
| operators whose own wording still differs | **0** |

The two mongods agree on every case and on every operator, and KryptonDB now
answers every case exactly as they do.

Two findings are worth naming:

1. **A constant failure fails the command before a document is read.** mongod
   optimizes the pipeline first, so a constant expression that fails fails
   the command even when the collection is empty. KryptonDB now folds the
   same expressions at the same moment, and refuses the command the same way.
   A failure that reads the document is still the executor's.
2. **The optimizer folds 94 operators, and no more.** The list is measured,
   not guessed: every operator was probed on both mongods with a constant
   argument that makes it fail, and the shape of the failure says whether
   mongod folded it (`Failed to optimize pipeline`) or ran it (`Executor
   error`). The server folds exactly those 94 — the checker compares the
   list in `crates/kryptondb-server/src/commands/expr_errors.rs` with the
   measurement, so the code and the measurement cannot drift.

## What is still open

**Nothing of the 94 is open**: every operator now words its own failure
exactly as mongod does, with mongod's code. `$exp` says *"only supports
numeric types, not string"* (the code 28765), `$concat` says *"only
supports strings, not int"* (16702), `$slice` says *"First argument to
$slice must be an array, but is of type: int"* (28724), the set family
says *"All operands of $setUnion must be arrays. One argument is of type:
string"* (17043), and the date-part family says *"can't convert from BSON
type string to Date"* (16006).

The two that were open until 2026-12-08 are the date-string pair,
`$toDate` and `$dateFromString`: their mongod messages carry the *parse
detail* of a date string -- `$toDate` says *"an incomplete date/time string
has been found, with elements missing: \"x\""* and `$dateFromString` says
*"Error parsing date string 'abc'; 0: passing a time zone identifier as part
of the string is not allowed 'a'"* -- and KryptonDB did not reproduce a
date parser's position. It does now: the date-string parser follows
mongod's own date grammar, with its own measured zone-abbreviation table. That mechanism is measured on its own in
`date-formats.md` (131 date strings, two operators, 262 cases against
mongod 8.3.9 and mongod 9.0.8: **262 of 262 agree**), and the backlog row
**O36** is closed with it.

Two more differences the same measurement found, both named in the backlog:

* **O37** — a `$group` expression failure has its OWN wording on mongod:
  the code `7157803` and `Cannot apply $asin, value must be in [-1, 1]`,
  where every other stage says `cannot apply $asin to 2, value must be in
  [-1,1]` with the code `50989`. The shape agrees (the executor's); the
  words and the code do not.
* **O38** — an unknown `$setWindowFields` operator is refused by mongod
  while the pipeline is PARSED (the code `9`, `Unrecognized window
  function, $X`), so an empty collection is refused too; KryptonDB refuses
  it while the stage runs (the code `40324`).

## The foldable operators

$abs, $acos, $acosh, $add, $arrayElemAt, $arrayToObject, $asin, $asinh,
$atan, $atan2, $atanh, $binarySize, $bitAnd, $bitNot, $bitOr, $bitXor,
$bsonSize, $ceil, $concat, $concatArrays, $convert, $cos, $cosh, $dateAdd,
$dateDiff, $dateFromString, $dateToString, $dayOfMonth, $dayOfWeek, $dayOfYear,
$degreesToRadians, $divide, $exp, $first, $floor, $hour, $indexOfArray,
$indexOfBytes, $indexOfCP, $isoWeek, $isoWeekYear, $last, $let, $ln, $log10,
$ltrim, $mergeObjects, $millisecond, $minute, $mod, $month, $multiply,
$objectToArray, $pow, $radiansToDegrees, $reverseArray, $round, $rtrim,
$second, $setDifference, $setEquals, $setIntersection, $setIsSubset, $setUnion,
$sigmoid, $sin, $sinh, $size, $slice, $split, $sqrt, $strLenBytes, $strLenCP,
$subtract, $subtype, $tan, $tanh, $toArray, $toDate, $toDecimal, $toDouble,
$toInt, $toLong, $toLower, $toObject, $toObjectId, $toUpper, $toUUID, $trim,
$trunc, $tsIncrement, $tsSecond, $week, $year.
