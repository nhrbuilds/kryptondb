# The legacy `$geoNear` distance: mongod 8.3.9's contract

**Reference.** mongod **8.3.9**, and mongod **9.0.8** (Docker `mongo:9.0.8`,
container `mongo-9-0-8`, `127.0.0.1:27100`, replica set `rs0`). The
KryptonDB side is the release binary built from this tree, on
`127.0.0.1:27199`.

**Measured by** `scripts/perf-campaign/probe_geo_near_legacy.py` (9 cases, 21
points each). Every answer and every message quoted below is re-derived from
the raw output by `scripts/perf-campaign/check_geo_near_legacy.py`, so this
record cannot drift from the measurement.

## What the plan asked, and what the measurement says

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
* **The radius is the equatorial one**: `6378.1 * 1000` = 6378100 m
  (`geoconstants.h:kRadiusOfEarthInMeters`). One degree from the origin is
  `0.017453292519943295` radians, and `111318.84502145034` metres.
* **The radians value is not the S2 angle.** `mongod` computes the angle in
  METRES -- `GeometryContainer::minDistance` multiplies by the radius
  (`geometry_container.cpp`) -- and the stage divides it back by the radius to
  report radians (`exec/classic/geo_near.cpp`, `setGeoNearDistance`). That
  round trip through the metres is the whole of the old backlog row **O8**:
  the bare angle is **three ULP off** on some points, and the round trip is
  what makes the last digits agree.
* **`distanceMultiplier` scales the value the stage reports**, after the unit
  conversion -- not the metres the unit came from. Measured at multipliers
  `1.0`, `2.0`, `0.5`, `3.7` and `0.001`, on every point.

The two mongods agree with each other on every case and every point.

## The formula

```
s2_point(lon, lat) = (cos(lng)cos(lat), sin(lng)cos(lat), sin(lat))
angle              = atan2(|a x b|, a . b)          -- Vector3::Angle
metres             = angle * 6378100                -- GeometryContainer::minDistance
radians            = metres / 6378100               -- exec/classic/geo_near.cpp
```

## The numbers

The point the backlog row named -- a legacy pair **one degree apart on both
axes** -- measures:

| the value | the number |
|---|---|
| mongod 8.3.9 | `0.024682056391766433` |
| mongod 9.0.8 | `0.024682056391766433` |
| KryptonDB | `0.024682056391766433` |

The identical point measures `0.0`, the diagonal at 45 degrees on both axes
measures `1.0471975511965976`, and the pair ten degrees east and twenty north
measures `0.3886629117282934`.

Before this record, KryptonDB answered `0.024682056391766436` for the
one-degree pair: the same distance, **three digits off in the last place**.

## Where the source lives

* the angle: `src/third_party/s2/util/math/vector3-inl.h`,
  `Vector3::Angle` = `atan2(this->CrossProd(va).Norm(), this->DotProd(va))`,
  with `Norm()` = `sqrt(Norm2())`;
* the unit vector: `src/third_party/s2/s2latlng.cc`, `S2LatLng::ToPoint`;
* the metres: `src/mongo/db/geo/geometry_container.cpp`,
  `GeometryContainer::minDistance` returns `minDistance * kRadiusOfEarthInMeters`;
* the radians: `src/mongo/db/exec/classic/geo_near.cpp`,
  `setGeoNearDistance(minDistance / kRadiusOfEarthInMeters)`;
* the multiplier: `src/mongo/db/exec/agg/geo_near_cursor_stage.cpp`,
  `getGeoNearDistance() * _distanceMultiplier`.

KryptonDB's implementation is `crates/kryptondb-core/src/geo.rs`:
`legacy_point_distance_rad` (the radians) and `planar_distance` (the
coordinate units). The regression test is
`crates/kryptondb-core/tests/geo_legacy_distance.rs`.
