# The geo operator documents: mongod 8.3.9's refusals

**Reference.** mongod **8.3.9** (`buildInfo.version` 8.3.9), featureCompatibilityVersion
**8.3**, on 127.0.0.1:27099. The KryptonDB side is the **1.1.0** release binary built
from this tree, on 127.0.0.1:27199.

**Measured by** `scripts/perf-campaign/probe_geo_strictness.py` (24 cases). Every answer
and every message quoted below is re-derived from the raw output by
`scripts/perf-campaign/check_geo_strictness.py` (74 checks), so this record cannot
drift from the measurement.

## What the plan asked, and what the measurement says

The plan said: *"Geo operator-document strictness. Three separate refusals, each
with mongod's exact code and message (probe them — the repo records the strings
but **not the codes**)."* and it named the three:

* a standalone `$minDistance`/`$maxDistance`;
* a `$geoWithin`/`$geoIntersects` with a `$maxDistance`/`$minDistance` sibling;
* a misspelled option inside `$near`/`$nearSphere`.

The measurement gives their codes and messages, the paths the refusals have to
hold in, the way a number is rendered inside a message, and four refusals that
are measured but **not implemented yet**.

## The refusals KryptonDB implements

| the case | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|
| standalone `$minDistance` | `code 2`, *"unknown operator: $minDistance"* | the same |
| standalone `$maxDistance` | `code 2`, *"unknown operator: $maxDistance"* | the same |
| `$geoWithin` + `$maxDistance: 200000` | `code 2`, *"can't parse extra field: $maxDistance: 200000"* | the same |
| `$geoWithin` + `$minDistance: 200000` | `code 2`, *"can't parse extra field: $minDistance: 200000"* | the same |
| `$geoIntersects` + `$maxDistance: 200000` | `code 2`, *"can't parse extra field: $maxDistance: 200000"* | the same |
| `$near` with a misspelled `maxDistance` | `code 2`, *"invalid argument in geo near query: maxDistance"* | the same |

The misspelled option was the **silent wrong answer** of the plan: the bound was
ignored, so KryptonDB returned every matching row where mongod refuses the
query.

### The shape's extra field holds in every path

A `$geoWithin`/`$geoIntersects` shape takes no sibling, and mongod says so
wherever the filter is read:

| the path | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|
| `find` | `code 2`, *"can't parse extra field: $bogus: 1"* | the same |
| `$and` | the same | the same |
| `count` | the same | the same |
| `distinct` | the same | the same |
| `aggregate` | the same | the same |
| `$elemMatch` | *accepted* (the shape is not read there) | *accepted* |
| `$not` | `code 2`, *"unknown operator: loc"* | the same |

The two paths where mongod does not reach the shape are context-dependent:
mongod parses the shape only when the plan needs it. KryptonDB answers the same
in both contexts.

### The way a number is rendered

A number inside a message is rendered the JSON way — an integer as it came in, a
whole double with its fraction, an exponent with a sign and two digits:

| the value | the message ends with |
|---|---|
| `1000` (int32) | *"Extra field found: $maxDistance: 1000"* |
| `1.0` (double) | *"Extra field found: $maxDistance: 1.0"* |
| `1e20` (double) | *"Extra field found: $maxDistance: 1e+20"* |

## What is measured but not implemented yet

**22 of the 24 cases agree exactly; 2 differ.** The two are the next phase's work,
and every one of them is measured -- with mongod's codeName, and in more paths, in the
[$near open-items record](geo-near-open.md):

| the case | mongod 8.3.9 | KryptonDB 1.1.0 | kind of difference |
|---|---|---|---|
| `$natural` with `$near` | `code 2`, *"geoNear expression not allowed with $natural sort order"* | **accepted** | mongod refuses the query |
| `$natural` with `$nearSphere` | the same | **accepted** | mongod refuses the query |

The cases this record listed as open earlier are **implemented** now:

* a `$near` operand that is a number, a one-element array and a three-element array --
  the [open-items record](geo-near-open.md) measures the operand's whole shape, with
  mongod's codeName for every refusal;
* a `$near` inside an **aggregation** `$match`: mongod refuses it with code **5626500**
  (*"$geoNear, $near, and $nearSphere are not allowed in this context, as these operators
  require sorting geospatial data. If you do not need sort, consider using $geoWithin
  instead. Check out https://dochub.mongodb.org/core/near-sort-operation and
  https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details."*), and
  KryptonDB refuses it the same way now.

The aggregation refusal is also why the aggregation path does not order its results by
distance: mongod never answers that query, so there is no order to reproduce.
