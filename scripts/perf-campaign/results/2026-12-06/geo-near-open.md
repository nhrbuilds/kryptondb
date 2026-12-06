# The `$near` open items: mongod 8.3.9's answers

**Reference.** mongod **8.3.9** (`buildInfo.version` 8.3.9), featureCompatibilityVersion
**8.3**, on 127.0.0.1:27099. The KryptonDB side is the **1.1.0** binary built from this
tree, on 127.0.0.1:27199.

**Measured by** `scripts/perf-campaign/probe_geo_near_open.py` (54 cases). Every answer
quoted below -- its code, its codeName and its message -- is re-derived from the raw
output by `scripts/perf-campaign/check_geo_near_open.py`, so this record cannot drift
from the measurement.

The [geo strictness record](geo-strictness.md) measured six cases KryptonDB did not
answer like mongod, without mongod's codeName. This record re-measures them in full
and widens them: the operand's own shape, the unknown sibling beside `$near`, the
`$natural` sort order, and the near family inside an aggregation.

**The headline:** all 54 cases agree exactly -- mongod and KryptonDB answer the same
way, with the same code, the same codeName and the same message.
mongod and refused by KryptonDB (the `$natural` sort order, section 4).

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

## 2. The near family inside an aggregation -- implemented

The near operators need a sort, and an aggregation cannot sort, so mongod refuses a
`$match` that carries them:

| the query | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|
| `$match` with `$near` | `code 5626500` (`Location5626500`) | the same |
| `$match` with `$nearSphere` | the same | the same |
| `$match` with `$geoNear` | the same | the same |
| `$match` with `$near` inside `$and` | the same | the same |
| `$match` with `$near` inside `$facet` | the same | the same |
| `$match` with `$near` inside a `$lookup`'s pipeline | the same | the same |
| `$match` with `$near` inside a `$unionWith`'s pipeline | the same | the same |
| `$match` with `$near` after another stage | the same | the same |
| `$match` with `$geoWithin` | **accepted** | the same |
| `count` with `$near` | **accepted** | the same |
| `distinct` with `$near` | **accepted** | the same |

mongod's message, in full:

> $geoNear, $near, and $nearSphere are not allowed in this context, as these operators
> require sorting geospatial data. If you do not need sort, consider using $geoWithin
> instead. Check out https://dochub.mongodb.org/core/near-sort-operation and
> https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.

(The `operationfor` is mongod's own spelling; the message is reproduced as it is.)

The refusal belongs to the **aggregation** context: `count` and `distinct` answer a
near query, like mongod.

This is also why the aggregation path does not order its results by distance: mongod
never answers that query, so there is no order to reproduce.

## 3. The unknown sibling beside `$near` -- implemented

mongod's code here is **34413** (`Location34413`), not the `2` of an unknown
operator:

| the path | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|
| `find` | `code 34413`, *"invalid argument in geo near query: zzUnknown"* | the same |
| `count` / `distinct` / `$elemMatch` / `$and` | the same | the same |
| `$nearSphere` | the same | the same |

In an aggregation `$match` the **context** refusal of the section above comes first:
mongod answers `5626500` there, not `34413`, and KryptonDB does the same.

The refusal is the near clause's own, not the generic unknown-operator one: a query
with an unknown **operator** (`$zzUnknown`) and no near clause keeps the generic
refusal, code 2 *"unknown operator: $zzUnknown"*. A plain field name beside the near
clause (`zzUnknown`) is not an operator at all -- it is the sibling mongod refuses.

## 4. `$natural` with the near family -- implemented

The `$natural` order and the near family are exclusive: mongod refuses the query.

| the query | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|
| `find` with `sort: {$natural: 1}` and `$near` | `code 2`, *"geoNear expression not allowed with $natural sort order"* | the same |
| the same with `{$natural: -1}` | the same | the same |
| the same with `$nearSphere` | the same | the same |
| the same with a `limit` | the same | the same |
| the same inside `$and` | the same | the same |
| the same inside `$elemMatch` | the same | the same |
| the same in a `findAndModify` | the same | the same |
| the same on a collection **without** a geospatial index | the same | the same |
| `{$natural: 1}` without a near | **accepted** | the same |
| a **nested field** (`{a: {b: {$near: …}}}`) with `{$natural: 1}` | **accepted** | the same |

Two rules the measurement pins down:

* the refusal comes **before** the index rule -- a collection without a geospatial
  index answers it too;
* the near operator must be in a **field's operator document**: a nested plain document
  (`{a: {b: {$near: …}}}`) is an equality match on the sub-document, not a geospatial
  query, and mongod answers it. The same rule holds for the aggregation refusal of the
  section above.
