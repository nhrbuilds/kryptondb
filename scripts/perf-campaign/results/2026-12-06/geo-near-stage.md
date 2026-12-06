# The `$geoNear` stage: mongod 8.3.9's answers

**Reference.** mongod **8.3.9** (`buildInfo.version` 8.3.9), featureCompatibilityVersion
**8.3**, on 127.0.0.1:27099. The KryptonDB side is the **1.1.0** binary built from this
tree, on 127.0.0.1:27199.

**Measured by** `scripts/perf-campaign/probe_geo_geonear.py` (37 cases). Every answer
quoted below -- its code, its codeName, its message and its distances -- is re-derived
from the raw output by `scripts/perf-campaign/check_geo_near_stage.py`, so this record
cannot drift from the measurement.

The stage is the other geospatial surface: it measures the distance from a point to
every document of an indexed field and answers them nearest first. Four things are
measured here -- the OPERAND and the INDEX they go together, the ORDER of the
equidistant documents, and the shape of the stage's own options.

**The headline:** of the 37 cases, **23 agree exactly** and **14 differ only in the
order of the equidistant documents** (the documented tie-break of section 3). Every
distance of those 37 cases is identical on the two sides, to the last bit mongod
prints, and no case is refused on one side and answered on the other.

## 1. The operand and the index they go together

| the stage | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|
| a **legacy pair** on a `2d` index | **answered** -- the documents, with the planar distance | the same |
| a legacy pair on a `2dsphere` index | `code 291`, *"unable to find index for $geoNear query"* | the same |
| a legacy pair with `spherical: true` on a `2d` index | **answered** -- the distance in radians | the same |
| a legacy pair with `spherical: true` on a `2dsphere` index | **answered** -- the distance in radians | the same |
| a **GeoJSON point** on a `2dsphere` index | **answered** -- the distance in metres | the same |
| a GeoJSON point on a `2d` index | `code 291`, *"unable to find index for $geoNear query"* | the same |

The refusal is `code 291` (`NoQueryExecutionPlans`) with mongod's own message, on
both sides.

Before this work, KryptonDB answered the stage with an **empty result set** where
mongod answers three documents (the legacy pair on a `2d` index), and answered a stage
mongod refuses (the legacy pair on a `2dsphere` index). That "before" is the earlier
measurement of the 1.1.0 tree, not a second run of the current binary.

The stage's `query` sub-document (`{"$geoNear": {"query": {"_id": {"$gt": 1}}}}`) is
answered by both servers with the two matching documents.

## 2. What the distance measures

| the stage | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|
| a legacy pair on a `2d` index | `0.0`, `1.0`, `1.0` -- the planar coordinate distance | the same |
| the same with `spherical: true` | `0.0`, `0.017453292519943295` -- the S2 angle in radians | the same |
| the same with `distanceMultiplier: 2.0` | `0.0`, `2.0`, `2.0` | the same |
| the same with `maxDistance: 0.5` | the origin only | the same |
| the same with `minDistance: 0.5` | the two at `1.0` | the same (in another order) |
| a legacy pair with `spherical: true` on a `2dsphere` index | `0.0`, `0.017453292519943295` -- radians | the same |
| a GeoJSON point on a `2dsphere` index | `0.0`, `111318.84502145034` -- metres | the same |

**The unit follows the OPERAND, not the index** (measured, not assumed): a legacy pair
measures in **radians** on a sphere -- even on a `2dsphere` index -- and in
**coordinate units** on a plane, while a GeoJSON point measures in **metres** on a
`2dsphere` index.

**`spherical` is mongod's truthiness, not a boolean**: only `false`, a zero and
`null` measure on the plane -- every other value (`5`, `"true"`, an empty array, an
empty document) measures on the sphere. KryptonDB now reads the option the same way.

The radius is **6 378 100 m**, mongod's own (`EARTH_RADIUS_METERS`). The radian
distance is the S2 angle (`atan2(|a×b|, a·b)`), which is precise for the tiny angles
where `acos(a·b)` clamps to zero -- mongod prints `0.017453292519943295` and the
`acos` form prints `0.017453292519941554`.

## 3. The tie-break -- the one difference, documented

With eight points one degree apart around the origin, the coordinates rounded to twelve
decimals put the distances into two groups: mathematically equal, but the rounding
differs in the last bits. Both servers group the documents the same way; **inside a
group of exactly equal distances the order differs**:

| the index | the group | mongod 8.3.9 | KryptonDB 1.1.0 |
|---|---|---|---|
| `2d` | `1.0` | `5, 3, 1, 7` | `1, 3, 5, 7` |
| `2d` | `1.00000000000064` | `4, 2, 8, 6` | `2, 4, 6, 8` |
| `2dsphere` | `111317.43208138888` | `6, 4, 2, 8` | `2, 4, 6, 8` |
| `2dsphere` | `111318.84502145034` | `5, 3, 1, 7` | `1, 3, 5, 7` |

**The conclusion (Phase 4c): mongod's tie order is its index's own cell order** -- the
`2d` index's cell (quadkey) order and the `2dsphere` index's S2 cell order. The
probe proves it is not the insertion order: the same eight documents, **inserted in the
reverse order**, come back from mongod in exactly the same sequence (`5, 3, 1, 7` and
`4, 2, 8, 6`), while KryptonDB -- which has no cell index -- follows its insertion
order (`7, 5, 3, 1` and `8, 6, 4, 2`).

This is the **documented difference** the plan allows: *"Every geo row of the compat
probe reads identical, except the documented `$geoNear` tie-break if 4c concludes it
cannot be matched."* The same difference is already recorded for the `$near` query
operator in the [$near record](geo-near.md).

## 4. The stage's own shape -- mongod's refusals

Every refusal below is mongod's own code, codeName and message, and KryptonDB answers
the same one. The order is mongod's own order of refusal (probed 8.3.9): the
collection, then a missing `near`, then the types of `key`, `distanceField` and
`includeLocs`, then the numbers, then `query`, then `collation`, then an unknown
argument, then the shape of the `near` itself, and only then the index.

| the stage | mongod 8.3.9 |
|---|---|
| a collection that does not exist | `code 26` (`NamespaceNotFound`), *"$geoNear needs a collection to run, but <db>.<coll> does not exist"* |
| no `near` argument | `code 5860400`, *"$geoNear requires a 'near' argument"* |
| a `near` that is not a point at all | `code 5860401`, *"$geoNear requires near argument to be a GeoJSON object or a legacy point(array)"* |
| a `key` that is not a string | `code 14` (`TypeMismatch`), *"$geoNear parameter 'key' must be of type string but found type: int"* |
| a `distanceField` that is not a string | `code 16606`, *"$geoNear requires that the 'distanceField' option is a String"* |
| an `includeLocs` that is not a string | `code 16607`, *"$geoNear requires that 'includeLocs' option is a String"* |
| a `distanceMultiplier` that is not a number | `code 14`, *"distanceMultiplier must be a number"* |
| a `maxDistance` that is not a number | `code 14`, *"$geoNear requires $maxDistance to evaluate to a number"* |
| a `minDistance` that is not a number | `code 14`, *"$geoNear requires $minDistance to evaluate to a number"* |
| a `query` that is not a document | `code 14`, *"query must be an object"* |
| a `collation` | `code 40227`, *"$geoNear does not accept the 'collation' parameter. Instead, specify a collation for the entire aggregation command."* |
| an unknown argument | `code 2`, *"Unknown argument to $geoNear: zzUnknown"* |
| a legacy array of one or of four numbers | `code 2`, *"invalid point provided to geo near query: { 0: 1.0 }"* -- the whole array, keyed by the element's index |
| a GeoJSON point without coordinates | `code 2`, *"invalid point provided to geo near query: { type: \"Point\" }"* |
| a GeoJSON polygon | `code 2`, *"invalid point provided to geo near query: { type: \"Polygon\", coordinates: [ ... ] }"* |
| no geo index at all | `code 291`, *"unable to find index for $geoNear query"* |

The arguments mongod knows are `near`, `key`, `distanceField`, `includeLocs`,
`spherical`, `maxDistance`, `minDistance`, `distanceMultiplier`, `query` and
`uniqueDocs`; anything else is the unknown-argument refusal, and the first unknown
argument in the document is the one named. A `near` that is a legacy `{x, y}` object
is answered, like the legacy pair, and so is a legacy object with a third key. The
`uniqueDocs` option is accepted and ignored, exactly as mongod accepts it.
