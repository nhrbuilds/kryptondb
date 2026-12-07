# The missing expression operators — mongod 8.3.9, mongod 9.0.8, KryptonDB 1.1.0

**What this measures.** Two expression operators KryptonDB did not have at
all, and the operator set a `$setWindowFields` output accepts.

| | |
|---|---|
| Reference (mongod) | `db version v8.3.9`, 127.0.0.1:27099 |
| Reference (mongod 9) | the `mongo:9.0.8` container, 127.0.0.1:27100 |
| Reference (KryptonDB) | the release binary, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_missing_operators.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-06/missing-operators-raw.txt` |
| Checker | `scripts/perf-campaign/check_missing_operators.py` (re-derives every number below) |
| Recorded | 2026-12-08 |

## The headline numbers

| | count |
|---|---|
| cases measured | **7** |
| KryptonDB answers exactly what mongod answers | **7** |
| the cases that differ | **0** |

## `$currentDate` as an expression

mongod's EXPRESSION form takes an **empty object** (probed on mongod 8.3.9 and
mongod 9.0.8):

| the argument | the answer |
|---|---|
| `{}` | the current date (a DateTime) |
| a boolean (`true`) | the code **10065**, *"Invalid $project :: caused by :: invalid parameter: expected an object ($currentDate)"* |
| a non-empty object (`{"type": "date"}`) | the code **9428201**, *"Invalid $project :: caused by :: $currentDate does not currently accept arguments"* |

Both refusals come while the stage is PARSED, so an empty collection is
refused too. The UPDATE form — a boolean — is a different operator and
lives in the update path.

## `$mergeObjects` in a `$setWindowFields` output

mongod accepts `$mergeObjects` in a window output, and the value is the
merge of the expression's documents over the window's rows: the partition
`p` (two rows) answers `{k1: 1, k2: 2}` for **both** of its rows, and the
partition `q` (one row) answers `{k3: 3}`. KryptonDB refused the stage
with the code 40324.

## The window's operator set

mongod's window output accepts the window functions and `$mergeObjects`, and
refuses anything else with the code **9**, *"Unrecognized window function,
$X"* — while it parses the stage, so an empty collection is refused too.
Every operator was probed on both mongods (2026-12-08); the ones mongod
knows are:

$addToSet, $avg, $bottom, $bottomN, $count, $covariancePop, $covarianceSamp,
$denseRank, $derivative, $documentNumber, $expMovingAvg, $first, $integral,
$last, $linearFill, $locf, $max, $mergeObjects, $min, $minMaxScaler, $push,
$rank, $setUnion, $shift, $sum, $top, $topN.

The operators mongod does **not** know — `$currentDate`, `$setField`,
anything else — are refused with that code 9.

**One gap is named here:** the `$top`/`$bottom`/`$topN`/`$bottomN`
family is known to mongod but is **not implemented** by KryptonDB, which
still answers its own *"unsupported $setWindowFields operator $X"*. That is
a missing feature, not a wrong refusal, and it is the next row of the
backlog.
