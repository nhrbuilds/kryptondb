# The `$near` open items: mongod 8.3.9's answers

**Reference.** mongod **8.3.9** (`buildInfo.version` 8.3.9), featureCompatibilityVersion
**8.3**, on 127.0.0.1:27099. The KryptonDB side is the **1.1.0** binary built from this
tree, on 127.0.0.1:27199.

**Measured by** `scripts/perf-campaign/probe_geo_near_open.py` (40 cases). Every answer
quoted below -- its code, its codeName and its message -- is re-derived from the raw
output by `scripts/perf-campaign/check_geo_near_open.py` (125 checks), so this record
cannot drift from the measurement.

The [geo strictness record](geo-strictness.md) measured six cases KryptonDB did not
answer like mongod, without mongod's codeName. This record re-measures them in full
and widens them: the operand's own shape, the unknown sibling beside `$near`, the
`$natural` sort order, and the `$near` inside an aggregation `$match`.

**The headline:** 26 of the 40 cases agree exactly; 7 are answered by mongod and
refused by KryptonDB; 7 are refused by both, for different reasons.

## 1. The operand's own shape -- implemented

The operand of `$near`/`$nearSphere` is a legacy coordinate pair or a GeoJSON point.
Before this, KryptonDB **answered** queries mongod refuses: a `$geometry` that is not
a point returned an empty result set where mongod refuses the query (a silent wrong
answer).

| the operand | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|
| a number (`$near: 5`) | `code 2`, *"near must be first in: { $near: 5 }"* | the same |
| a number (`$nearSphere: 5`) | `code 2`, *"near must be first in: { $nearSphere: 5 }"* | the same |
| a string (`"abc"`) | `code 2`, *"near must be first in: { $near: \"abc\" }"* | the same |
| `null` / `true` | `code 2`, *"near must be first in: { $near: null }"* | the same |
| an empty array | `code 2`, *"invalid point provided to geo near query: {}"* | the same |
| one element | `code 2`, *"invalid point provided to geo near query: { 0: 1.0 }"* | the same |
| two elements | **accepted** | the same |
| three elements | **accepted** -- the third is the altitude | the same |
| four elements | `code 2`, *"invalid point provided to geo near query: { 0: 1.0, 1: 2.0, 2: 3.0, 3: 4.0 }"* | the same |
| elements that are not numbers | `code 2`, *"invalid point provided to geo near query: { 0: \"a\", 1: \"b\" }"* | the same |
| a bare polygon | `code 2`, *"invalid point provided to geo near query: { type: \"Polygon\", … }"* | the same |
| a bare point | **accepted** | the same |
| a bare document without coordinates | `code 2`, *"invalid point provided to geo near query: { foo: 1 }"* | the same |
| a `$geometry` that is a polygon | `code 2`, *"invalid point in geo near query $geometry argument: { type: \"Polygon\", … }  Expected geojson geometry with type Point, but got type Polygon"* | the same |
| a `$geometry` that is a line string | `code 2`, *"… but got type LineString"* | the same |
| a `$geometry` that is not a document | `code 2`, *"$geometry is required for geo near query"* | the same |
| an empty `$geometry` | `code 2`, *"invalid point in geo near query $geometry argument: {}  Point must be an array or object, instead got type missing"* | the same |
| a `$geometry` with only `coordinates` | **accepted** | the same |
| a `$geometry` that is a polygon **and** a misspelled key | the **geometry's** refusal | the same |

Three rules the measurement pins down:

* the refusal for a malformed legacy array names **every** element, indexed:
  `{ 0: 1.0, 1: 2.0 }`;
* the geometry is validated **before** the operand's other keys, so a polygon
  beside a misspelled option answers the geometry's refusal;
* the wrapped geometry's message carries the reason **after two spaces**:
  *"… $geometry argument: { … }  Expected geojson geometry with type Point, but got
  type Polygon"*.

## 2. The unknown sibling beside `$near` -- open

mongod's code here is **34413** (`Location34413`), not the `2` of an unknown
operator:

| the path | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|
| `find` | `code 34413`, *"invalid argument in geo near query: zzUnknown"* | `code 2`, *"unknown operator: zzUnknown"* |
| `count` / `distinct` / `aggregate` / `$elemMatch` / `$and` | the same | the same difference |
| `$nearSphere` | the same | the same difference |

In an aggregation `$match` the **context** refusal comes first: mongod answers
`5626500` there, not `34413`.

## 3. `$natural` with the near family -- open

| the query | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|
| `find` with `sort: {$natural: 1}` and `$near` | `code 2`, *"geoNear expression not allowed with $natural sort order"* | **accepted** |
| the same with `{$natural: -1}` | the same | **accepted** |
| the same with `$nearSphere` | the same | **accepted** |
| the same with a `limit` | the same | **accepted** |
| `{$natural: 1}` without a near | **accepted** | the same |

## 4. `$near` inside an aggregation `$match` -- open

| the query | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|
| `$match` with `$near` | `code 5626500` (`Location5626500`) | **accepted**, in insertion order |
| `$match` with `$nearSphere` | the same | **accepted** |
| `$match` with `$near` after another stage | the same | **accepted** |

mongod's message, in full:

> $geoNear, $near, and $nearSphere are not allowed in this context, as these operators
> require sorting geospatial data. If you do not need sort, consider using $geoWithin
> instead. Check out https://dochub.mongodb.org/core/near-sort-operation and
> https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.

(The `operationfor` is mongod's own spelling; the message is reproduced as it is.)

This is also why the aggregation path does not order its results by distance: mongod
never answers that query, so there is no order to reproduce.
