# The `$near`/`$nearSphere` family: mongod 8.3.9's contract

**Reference.** mongod **8.3.9** (`buildInfo.version` 8.3.9), featureCompatibilityVersion
**8.3**, on 127.0.0.1:27099. The KryptonDB side is the **1.1.0** release binary built
from this tree, on 127.0.0.1:27199.

**Measured by** `scripts/perf-campaign/probe_geo_near.py` (53 cases). Every answer and
every message quoted below is re-derived from the raw output by
`scripts/perf-campaign/check_geo_near.py` (127 checks), so this record cannot drift
from the measurement.

## What the plan asked, and what the measurement says

The plan said: *"Probe mongod's full matrix first — 2d and 2dsphere × `$near` and
`$nearSphere` × legacy array and `$geometry` × with and without distance bounds —
including **which distance formula** mongod uses for the legacy array on 2dsphere
(spherical or planar), because a wrong formula is a silent wrong answer."* It also
named the silent wrong answer the repo had: the results came back in **insertion
order**, not by distance.

The measurement says:

* **The index type does not decide the distance unit; the OPERAND does.** A legacy
  coordinate pair measures in **coordinate units** for `$near` and in **radians** for
  `$nearSphere`; a GeoJSON point measures in **meters**. A `2dsphere` index serving
  a legacy pair still measures in radians — the repo's old rule (the index type
  decides) was wrong exactly there.
* **A `2dsphere` index serves a legacy pair for `$nearSphere` only.** `$near` on a
  `2dsphere` index wants a GeoJSON point and refuses a legacy pair (code 291);
  `$nearSphere` accepts it.
* **A GeoJSON point takes no sibling.** `{loc: {$near: {$geometry: pt}, $maxDistance:
  5}}` is refused with code 2; the same bound **inside** the operand document
  (`{loc: {$near: {$geometry: pt, $maxDistance: 5}}}`) is accepted.
* **The results come back ordered by distance.** The one thing KryptonDB cannot
  reproduce is the order of the **equidistant** points: mongod's is its index's
  internal (S2 cell) order, not a rule KryptonDB can state. KryptonDB's stable
  order is the insertion order. This is the documented difference of this record.

## The matrix

The four points every case measures: the origin, a point one unit east, a point one
unit north, and a point half a unit north. The two at distance 1 are the equidistant
pair.

| the index | the operator | the operand | the bound | mongod | KryptonDB |
|---|---|---|---|---|---|
| `2d` | `$near` | legacy | — | `[1, 4, 3, 2]` | `[1, 4, 2, 3]` (the tie) |
| `2d` | `$near` | legacy | `$maxDistance: 0.75` | `[1, 4]` | `[1, 4]` |
| `2d` | `$near` | legacy | `$minDistance: 0.75` | `[3, 2]` | `[2, 3]` (the tie) |
| `2d` | `$near` | GeoJSON | — | 291 | 291 |
| `2d` | `$near` | GeoJSON | `$maxDistance: 0.75` | 2 (one argument) | 2 (one argument) |
| `2d` | `$near` | GeoJSON | `$minDistance: 0.75` | 2 (one argument) | 2 (one argument) |
| `2d` | `$nearSphere` | legacy | — | `[1, 4, 3, 2]` | `[1, 4, 2, 3]` (the tie) |
| `2d` | `$nearSphere` | legacy | `$maxDistance: 0.75` | `[1, 4, 3, 2]` | `[1, 4, 2, 3]` (the tie) |
| `2d` | `$nearSphere` | legacy | `$minDistance: 0.75` | `[]` | `[]` |
| `2d` | `$nearSphere` | GeoJSON | — | 291 | 291 |
| `2dsphere` | `$near` | legacy | — | 291 | 291 |
| `2dsphere` | `$near` | GeoJSON | — | `[1, 4, 2, 3]` | `[1, 4, 2, 3]` |
| `2dsphere` | `$near` | GeoJSON | `$maxDistance: 0.75` | 2 (one argument) | 2 (one argument) |
| `2dsphere` | `$nearSphere` | legacy | — | `[1, 4, 2, 3]` | `[1, 4, 2, 3]` |
| `2dsphere` | `$nearSphere` | legacy | `$minDistance: 0.75` | `[]` | `[]` |
| `2dsphere` | `$near` | GeoJSON, inner `$maxDistance: 0.75` | | `[1]` | `[1]` |
| `2dsphere` | `$near` | GeoJSON, inner `$minDistance: 0.75` | | `[4, 2, 3]` | `[4, 2, 3]` |
| `2dsphere` | `$nearSphere` | bare GeoJSON | — | `[1, 4, 2, 3]` | `[1, 4, 2, 3]` |

**49 of the 53 cases agree exactly; 4 differ only in the order of the two
equidistant points.** A `2d` index serving a legacy pair is the only family where
the tie shows: mongod's `2d` order puts the point one unit north **before** the
point one unit east, and its order does not change when the insertion order does
(the case `2d_near_legacy_none_reversed` inserts the points in reverse: mongod
answers `[1, 4, 3, 2]` again, while KryptonDB, which keeps the insertion order
among the equidistant points, answers `[1, 4, 3, 2]` too — by coincidence, because
the insertion order now matches mongod's). So mongod's tie order is a geometric rule
inside its index, not the insertion order, and KryptonDB cannot reproduce it
without an S2 cell index.

## The refusals

* **No index** (or the wrong one for the operand): code **291**, *"unable to find
  index for $geoNear query"*.
* **A bound beside a GeoJSON operand**: code **2**, *"geo near accepts just one
  argument when querying for a GeoJSON point. Extra field found: $maxDistance:
  0.75"*. The check runs **before** the index rule: on a `2d` index the same query
  is code 2, not 291. The number is rendered the JSON way (the
  [geo strictness record](geo-strictness.md) measures the renderings). The rule
  belongs to the `{$geometry: ...}` wrapper only: a **bare** GeoJSON point takes
  a sibling, and mongod answers that query.
* **A bound that is not a number, or is negative**: mongod's own codes.
  **Beside** the operand they are 16895 (`$maxDistance must be a number`), 16893
  (`$minDistance must be a number`), 16896 (`$maxDistance must be
  non-negative`) and 16894 (`$minDistance must be non-negative`); **inside**
  the operand document the same messages carry mongod's BadValue, code 2. The
  check runs **before** the index rule and **before** the "just one argument"
  rule: a `$geometry` operand with a negative sibling bound answers 16896, not
  the "just one argument" refusal.
* **An operand that is not a point**: code **2**, *"invalid point provided to
  geo near query: { type: "Polygon", coordinates: [ [ [ -1, -1 ], ... ] ] }"* --
  a bare GeoJSON polygon is refused, and the operand is rendered the JSON way.

### What is still open

The **operator-document strictness** is closed for the three shapes the plan
named, and these are measured but not implemented yet:

* Closed: a **standalone** `$minDistance`/`$maxDistance` is refused (the
  bounds are arguments of `$near`/`$nearSphere`, not operators), a
  `$geoWithin`/`$geoIntersects` shape takes **no sibling** (*"can't parse
  extra field"*), and a **misspelled** option inside the operand is refused
  (*"invalid argument in geo near query: maxDistance"*) -- that one used to be
  a silent wrong answer, the bound being ignored.
* **Closed**: an **unknown sibling** beside the operand: mongod refuses it
  with code 34413 (*"invalid argument in geo near query: zzUnknown"*), and
  KryptonDB refuses it the same way now, in every path that reads the filter.
  The [open-items record](geo-near-open.md) measures it with mongod's
  codeName.
* **Closed**: `$near`/`$nearSphere` inside an **aggregation** `$match`:
  mongod refuses the query with code **5626500** (*"$geoNear, $near, and
  $nearSphere are not allowed in this context, as these operators require
  sorting geospatial data..."*), and KryptonDB refuses it the same way now --
  in every `$match` of the pipeline, including the ones inside `$facet`,
  `$lookup` and `$unionWith`.
* **Closed**: `$natural` with `$near`: mongod refuses it with code 2
  (*"geoNear expression not allowed with $natural sort order"*), and KryptonDB
  refuses it the same way now -- in `find` and in `findAndModify`, and before
  the index rule.
* **Closed**: the operand's own shape -- a non-document operand, an array with
  fewer than two numbers, an array with MORE than two numbers (mongod accepts
  two or three, and reads the first two), and a `$geometry` that is not a point
  (mongod refuses it; KryptonDB used to answer the query). The
  [open-items record](geo-near-open.md) measures the whole shape, with mongod's
  codeName for every refusal.

## The units, measured

The unit is the operand's, and the probe discriminates the three:

| the query | the bound | the unit | the measured answer |
|---|---|---|---|
| `2d`, legacy, `$near` | `$maxDistance: 0.75` | coordinate units | `[1, 4]` (the 0.5-unit point is in, the 1-unit points are out) |
| `2d`, legacy, `$nearSphere` | `$minDistance: 0.75` | radians | `[]` (every point is within 0.0175 rad) |
| `2dsphere`, legacy, `$nearSphere` | `$minDistance: 0.75` | radians | `[]` (the same) |
| `2dsphere`, GeoJSON, `$near` | inner `$maxDistance: 0.75` | meters | `[1]` (the origin is the only point within 0.75 m) |

The radius is mongod's: the great-circle distance of the point one degree east of
the origin is **111318.845 m** (measured by bisecting the inner `$maxDistance` that
keeps the point, on both servers), which is the angle × **6378100 m** (6378.1 km),
not the WGS84 equatorial radius (6378137 m). The case
`the_meters_threshold` in the raw output carries both measurements.

## The result order

* **No sort requested:** the results come back **by increasing distance**.
* **A sort requested:** the sort wins — mongod returns the documents in the
  requested sort's order (`{_id: -1}` gives `[4, 3, 2, 1]`, not the distance
  order), and KryptonDB does the same.
* **A limited find** (`limit: 2`) orders by distance too: `[1, 4]`.
