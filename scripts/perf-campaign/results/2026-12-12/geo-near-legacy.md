# The legacy `$geoNear` distance: mongod 9.0.9's contract

**Reference.** mongod **9.0.9** (Docker `mongo:9.0.9`, `127.0.0.1:27099`). The
KryptonDB side is the **1.0.0** release binary built from this tree, on
`127.0.0.1:27199`.

**Measured by** `scripts/perf-campaign/probe_geo_near_legacy.py` (9 cases, 21
points each). Every answer and every message quoted below is re-derived from
the raw output by `scripts/perf-campaign/check_geo_near_legacy.py`, so this
record cannot drift from the measurement.

## What the measurement says

The `$near`/`$nearSphere` record (`geo-near.md`) measured which operand each
index type serves and in which unit. It could not measure the distance VALUE
itself. This record does.

The measurement says:

* **The unit follows the operand and the index, as that record found** -- and
  now with the digits pinned:
  * a legacy coordinate pair on a `2dsphere` index with `spherical: true`
    measures in **radians**;
  * a legacy pair on a `2d` index measures in **coordinate units** (the planar
    distance);
  * a legacy pair on a `2d` index WITH `spherical: true` measures in
    **radians** too -- the pair is projected onto the sphere first;
  * a GeoJSON point on a `2dsphere` index measures in **metres**.
* **The radius is the equatorial one**: `6378.1 * 1000` = 6378100 m.
  One degree from the origin is
  `0.017453292519943295` radians, and `111318.84502145034` metres.
* **The radians value is not the bare angle.** `mongod` computes the angle in
  METRES -- the angle multiplied by the radius -- and the stage divides it
  back by the radius to report radians. That
  round trip through the metres is the whole of the finding: the bare angle
  is **three ULP off** on some points, and the round trip is what makes the
  last digits agree.
* **`distanceMultiplier` scales the value the stage reports**, after the unit
  conversion -- not the metres the unit came from. Measured at multipliers
  `1.0`, `2.0`, `0.5`, `3.7` and `0.001`, on every point.

mongod and KryptonDB answer the same value, digit for digit, on every case
and every point.

## The formula

```
s2_point(lon, lat) = (cos(lng)cos(lat), sin(lng)cos(lat), sin(lat))
angle              = atan2(|a x b|, a . b)
metres             = angle * 6378100
radians            = metres / 6378100
```

## The numbers

The point this record pins -- a legacy pair **one degree apart on both axes**
-- measures:

| the value | the number |
|---|---|
| mongod 9.0.9 | `0.024682056391766433` |
| KryptonDB 1.0.0 | `0.024682056391766433` |

The identical point measures `0.0`, the diagonal at 45 degrees on both axes
measures `1.0471975511965976`, and the pair ten degrees east and twenty north
measures `0.3886629117282934`.

Before this record, KryptonDB answered `0.024682056391766436` for the
one-degree pair: the same distance, **three digits off in the last place**.

## Where each part of the value comes from

* the angle: `atan2(|a x b|, a . b)`, where `|a x b|` is the norm of the
  cross product of the two unit vectors (the square root of the sum of the
  squares of its parts) and `a . b` their dot product;
* the unit vector: `(cos(lng)cos(lat), sin(lng)cos(lat), sin(lat))`;
* the metres: the angle multiplied by the equatorial radius, 6378100 m;
* the radians: the metres divided by the same radius;
* the multiplier: the value the stage reports multiplied by
  `distanceMultiplier`, after the unit conversion.

KryptonDB's implementation is `crates/kryptondb-core/src/geo.rs`:
`legacy_point_distance_rad` (the radians) and `planar_distance` (the
coordinate units). The regression test is
`crates/kryptondb-core/tests/geo_legacy_distance.rs`.
