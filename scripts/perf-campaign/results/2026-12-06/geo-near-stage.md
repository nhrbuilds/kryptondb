# The `$geoNear` stage: mongod 8.3.9's answers

**Reference.** mongod **8.3.9** (`buildInfo.version` 8.3.9), featureCompatibilityVersion
**8.3**, on 127.0.0.1:27099. The KryptonDB side is the **1.1.0** binary built from this
tree, on 127.0.0.1:27199.

**Measured by** `scripts/perf-campaign/probe_geo_geonear.py` (19 cases). Every answer
quoted below -- its code, its codeName, its message and its distances -- is re-derived
from the raw output by `scripts/perf-campaign/check_geo_near_stage.py`, so this record
cannot drift from the measurement.

The stage is the other geospatial surface: it measures the distance from a point to
every document of an indexed field and answers them nearest first. Three things are
measured here -- the OPERAND and the INDEX they go together, the ORDER of the
equidistant documents, and the shape of the stage's own options.

**The headline:** of the 19 cases, **5 agree exactly** and **8 differ only in the order
of the equidistant documents** (the documented tie-break of section 3). Every distance
of those 13 cases is identical on the two sides, to the last bit mongod prints. The
remaining **6 are measured divergences in the stage's own shape**, listed in section 4.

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

Before this change, KryptonDB answered the stage with an **empty result set** where
mongod answers three documents (the legacy pair on a `2d` index), and answered a stage
mongod refuses (the legacy pair on a `2dsphere` index). That "before" is the earlier
measurement of the 1.1.0 tree before this change, not a second run of the current
binary.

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

## 4. The stage's own shape -- the measured divergences (open)

These six cases are **not** closed by this change. Each one is a place where KryptonDB
answers or refuses differently from mongod, measured on the same run:

| the stage | mongod 8.3.9 | KryptonDB 1.1.0 | the gap |
|---|---|---|---|
| no `near` argument | `5860400`, *"$geoNear requires a 'near' argument"* | `code 2`, *"Point must be an array or object, instead got type null"* | the wrong refusal |
| a `near` that is not a point | `5860401`, *"$geoNear requires near argument to be a GeoJSON object or a legacy point(array)"* | `code 2`, *"Point must be an array or object, instead got type int"* | the wrong refusal |
| a `key` that is not a string | `code 14` (`TypeMismatch`), *"$geoNear parameter 'key' must be of type string but found type: int"* | **accepted and answered** | KryptonDB is looser |
| an `includeLocs` that is not a string | `16607`, *"$geoNear requires that 'includeLocs' option is a String"* | **accepted and answered** | KryptonDB is looser |
| an unknown argument | `code 2`, *"Unknown argument to $geoNear: zzUnknown"* | **accepted and answered** | KryptonDB is looser |
| no geo index at all | `code 291`, *"unable to find index for $geoNear query"* | `code 27`, *"$geoNear requires a 2d or 2dsphere index, but none were found"* | the wrong code |

The three *looser* rows are a **silent wrong answer**: KryptonDB answers a request
mongod refuses. They are closed in the commit that follows this one, each with mongod's
own code and message.
