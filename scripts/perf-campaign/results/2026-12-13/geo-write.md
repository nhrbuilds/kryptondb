# The geo WRITE refusals: what a geospatial index refuses to store

**Reference.** mongod **9.0.9** (`buildInfo.version` 9.0.9) on 127.0.0.1:27099,
run from Docker (`mongo:9.0.9`). The KryptonDB side is the **1.1.1** release binary
built from this tree, on 127.0.0.1:27199.

**Measured by** `scripts/perf-campaign/probe_geo_write.py` (122 cases). Every answer
quoted below -- the code, the message and the refusal's shape -- is re-derived from
the raw output by `scripts/perf-campaign/check_geo_write.py`, so this record cannot
drift from the measurement.

Writing to a collection with a geospatial index used to be **silently accepted** by
KryptonDB whatever the value was: a GeoJSON point with string coordinates, a scalar,
a location array with one element -- every one of them stored, where mongod refuses
the document. A silent wrong answer is the worst kind, so this record measures the
refusals themselves.

**The headline:** of the **122 cases**, KryptonDB answers **122 exactly as mongod
9.0.9 does** and **differs on none** -- the same code and the same message on the
insert path, the update path and the time-series paths. The `2d` index keeps its own
codes (16804, 13026, 13027, 13068); the `2dsphere` refusal is mongod's `510` and
`511` with its `errInfo` (see section 5).

## 1. The `2dsphere` index: mongod 9.0.9's rules

A `2dsphere` index refuses a document whose geo field it cannot turn into a
geometry. The refusal is `code 510` (`GeoKeyExtractionFailed`) with the message
*"Could not extract geo keys at path '<field>' for document with _id <id>: <reason>"*
and an `errInfo` that names the failing path, the underlying code and reason and the
failing element.

| the value | mongod 9.0.9 | KryptonDB 1.1.1 |
|---|---|---|
| geojson point with string coordinates | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string* |
| geojson point without coordinates | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 2: Point must be an array or object, instead got type missing* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 2: Point must be an array or object, instead got type missing* |
| geojson point with one coordinate | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 3: Point must only contain numeric elements, instead got type missing* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 3: Point must only contain numeric elements, instead got type missing* |
| geojson point with empty coordinates | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 4: Point must only contain numeric elements, instead got type missing* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 4: Point must only contain numeric elements, instead got type missing* |
| geojson point out of range | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 5: Longitude/latitude is out of bounds, lng: 200 lat: 0* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 5: Longitude/latitude is out of bounds, lng: 200 lat: 0* |
| geojson point lat out of range | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 6: Longitude/latitude is out of bounds, lng: 0 lat: 91* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 6: Longitude/latitude is out of bounds, lng: 0 lat: 91* |
| geojson point with altitude | **accepted** | **accepted** |
| geojson polygon | **accepted** | **accepted** |
| geojson linestring | **accepted** | **accepted** |
| geojson multipoint | **accepted** | **accepted** |
| geojson unknown type | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 11: unknown GeoJSON type 'Circle'* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 11: unknown GeoJSON type 'Circle'* |
| geojson type not a string | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 12: unknown GeoJSON type (type field missing or not a string)* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 12: unknown GeoJSON type (type field missing or not a string)* |
| document without a type | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 13: unknown GeoJSON type (type field missing or not a string)* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 13: unknown GeoJSON type (type field missing or not a string)* |
| document with one element | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 14: unknown GeoJSON type (type field missing or not a string)* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 14: unknown GeoJSON type (type field missing or not a string)* |
| document with a non numeric second element | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 15: unknown GeoJSON type (type field missing or not a string)* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 15: unknown GeoJSON type (type field missing or not a string)* |
| document with three elements | **accepted** | **accepted** |
| document with a non string type and a numeric pair | **accepted** | **accepted** |
| legacy pair | **accepted** | **accepted** |
| legacy pair of three | **accepted** | **accepted** |
| legacy array of one | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 20: Point must only contain numeric elements, instead got type missing* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 20: Point must only contain numeric elements, instead got type missing* |
| legacy array of strings | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 21: Point must only contain numeric elements, instead got type string* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 21: Point must only contain numeric elements, instead got type string* |
| legacy array with a non numeric second | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 22: Point must only contain numeric elements, instead got type string* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 22: Point must only contain numeric elements, instead got type string* |
| legacy array out of range | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 23: can't project geometry from FLAT CRS into spherical CRS* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 23: can't project geometry from FLAT CRS into spherical CRS* |
| legacy object | **accepted** | **accepted** |
| legacy object out of range | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 25: can't project geometry from FLAT CRS into spherical CRS* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 25: can't project geometry from FLAT CRS into spherical CRS* |
| empty array | **accepted** | **accepted** |
| empty document | **accepted** | **accepted** |
| null | **accepted** | **accepted** |
| scalar int | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 29: geo element must be an array or object, got int* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 29: geo element must be an array or object, got int* |
| scalar string | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 30: geo element must be an array or object, got string* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 30: geo element must be an array or object, got string* |
| scalar bool | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 31: geo element must be an array or object, got bool* | code 510 -- *Could not extract geo keys at path 'loc' for document with _id 31: geo element must be an array or object, got bool* |
| missing field | **accepted** | **accepted** |
| dotted path | code 510 -- *Could not extract geo keys at path 'p.q' for document with _id 1: Point must only contain numeric elements, instead got type string* | code 510 -- *Could not extract geo keys at path 'p.q' for document with _id 1: Point must only contain numeric elements, instead got type string* |

The rules behind those answers, all measured:

- A **GeoJSON point** is the geometry; its coordinates must be numbers, and they
  must lie inside the WGS84 bounds (*"Longitude/latitude is out of bounds, lng: 200
  lat: 0"*).
- A **GeoJSON geometry of another kind** (a polygon, a line, a multi-point) is
  **accepted**: a `2dsphere` index stores them.
- A document whose `type` is **not a string** is not a GeoJSON geometry at all
  (*"unknown GeoJSON type (type field missing or not a string)"*). A document whose
  `type` is a string but an **unknown** one is refused by name (*"unknown GeoJSON
  type 'Circle'"*). A document whose `type` is not a string but whose first two
  elements are numbers is a **legacy pair** and is **accepted** -- the `type` key
  does not make it a geometry.
- A **legacy coordinate pair** -- `[x, y]` or `{x: .., y: ..}` -- is accepted, and
  it has the **flat projection's** own range: outside it, the refusal is *"can't
  project geometry from FLAT CRS into spherical CRS"*, not the WGS84 bounds message.
- A **scalar** is not a geometry (*"geo element must be an array or object, got
  int"*).
- A **null**, an **empty array**, an **empty document** and a **missing field** are
  all **accepted**: they are not indexed, and mongod stores the document.

## 2. The `2d` index: mongod's own codes

A `2d` index stores a **legacy coordinate pair** only, and it refuses everything else
with its own codes:

| the value | mongod 9.0.9 | KryptonDB 1.1.1 |
|---|---|---|
| geojson point with string coordinates | code 16804 -- *location object expected, location array not in correct format* | code 16804 -- *location object expected, location array not in correct format* |
| geojson point without coordinates | code 16804 -- *location object expected, location array not in correct format* | code 16804 -- *location object expected, location array not in correct format* |
| geojson point with one coordinate | code 16804 -- *location object expected, location array not in correct format* | code 16804 -- *location object expected, location array not in correct format* |
| geojson point with empty coordinates | code 16804 -- *location object expected, location array not in correct format* | code 16804 -- *location object expected, location array not in correct format* |
| geojson point out of range | code 16804 -- *location object expected, location array not in correct format* | code 16804 -- *location object expected, location array not in correct format* |
| geojson point lat out of range | code 16804 -- *location object expected, location array not in correct format* | code 16804 -- *location object expected, location array not in correct format* |
| geojson point with altitude | code 16804 -- *location object expected, location array not in correct format* | code 16804 -- *location object expected, location array not in correct format* |
| geojson polygon | code 16804 -- *location object expected, location array not in correct format* | code 16804 -- *location object expected, location array not in correct format* |
| geojson linestring | code 16804 -- *location object expected, location array not in correct format* | code 16804 -- *location object expected, location array not in correct format* |
| geojson multipoint | code 16804 -- *location object expected, location array not in correct format* | code 16804 -- *location object expected, location array not in correct format* |
| geojson unknown type | code 16804 -- *location object expected, location array not in correct format* | code 16804 -- *location object expected, location array not in correct format* |
| geojson type not a string | code 13026 -- *geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 12, loc: { type: 5, coordinates: [ 1.0, 2.0 ] } }* | code 13026 -- *geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 12, loc: { type: 5, coordinates: [ 1.0, 2.0 ] } }* |
| document without a type | code 13068 -- *geo field only has 1 element :: caused by :: { _id: 13, loc: { foo: 1 } }* | code 13068 -- *geo field only has 1 element :: caused by :: { _id: 13, loc: { foo: 1 } }* |
| document with one element | code 13068 -- *geo field only has 1 element :: caused by :: { _id: 14, loc: { x: 1.0 } }* | code 13068 -- *geo field only has 1 element :: caused by :: { _id: 14, loc: { x: 1.0 } }* |
| document with a non numeric second element | code 13026 -- *geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 15, loc: { x: 1.0, y: "a" } }* | code 13026 -- *geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 15, loc: { x: 1.0, y: "a" } }* |
| document with three elements | **accepted** | **accepted** |
| document with a non string type and a numeric pair | **accepted** | **accepted** |
| legacy pair | **accepted** | **accepted** |
| legacy pair of three | **accepted** | **accepted** |
| legacy array of one | code 13068 -- *geo field only has 1 element :: caused by :: { _id: 20, loc: [ 1.0 ] }* | code 13068 -- *geo field only has 1 element :: caused by :: { _id: 20, loc: [ 1.0 ] }* |
| legacy array of strings | code 16804 -- *location object expected, location array not in correct format* | code 16804 -- *location object expected, location array not in correct format* |
| legacy array with a non numeric second | code 13026 -- *geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 22, loc: [ 1.0, "b" ] }* | code 13026 -- *geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: { _id: 22, loc: [ 1.0, "b" ] }* |
| legacy array out of range | code 13027 -- *point not in interval of [ -180, 180 ] :: caused by :: { _id: 23, loc: [ 200.0, 0.0 ] }* | code 13027 -- *point not in interval of [ -180, 180 ] :: caused by :: { _id: 23, loc: [ 200.0, 0.0 ] }* |
| legacy object | **accepted** | **accepted** |
| legacy object out of range | code 13027 -- *point not in interval of [ -180, 180 ] :: caused by :: { _id: 25, loc: { x: 200.0, y: 0.0 } }* | code 13027 -- *point not in interval of [ -180, 180 ] :: caused by :: { _id: 25, loc: { x: 200.0, y: 0.0 } }* |
| empty array | **accepted** | **accepted** |
| empty document | **accepted** | **accepted** |
| null | **accepted** | **accepted** |
| scalar int | **accepted** | **accepted** |
| scalar string | **accepted** | **accepted** |
| scalar bool | **accepted** | **accepted** |
| missing field | **accepted** | **accepted** |

The rules behind those answers, all measured:

- A **GeoJSON geometry** is not a legacy coordinate pair (*"location object expected,
  location array not in correct format"*, code 16804) -- including a document whose
  `type` is a string but not a geometry.
- A **one-element** location -- an array or a document -- is *"geo field only has 1
  element"* (code 13068).
- A location whose values are not all numbers is *"geo values must be 'legacy
  coordinate pairs' for 2d indexes"* (code 13026). The **first** element decides:
  a non-numeric first element is the malformed array (16804), a non-numeric **second**
  element is the value that is not a coordinate pair (13026).
- A document is read as a pair by its **first two elements**, whatever comes after
  them.
- The **longitude** is range-checked (*"point not in interval of [ -180, 180 ]"*, code
  13027); the latitude is not.
- A **scalar** is accepted: a `2d` index simply does not index it.

## 3. The time-series collection's own paths

A time-series collection with a `2dsphere` index has **two** paths, and mongod
reports them differently:

| the measurement | mongod 9.0.9 | KryptonDB 1.1.1 |
|---|---|---|
| 2dsphere: geojson point with string coordinates | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string* |
| 2dsphere: geojson point without coordinates | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must be an array or object, instead got type missing* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must be an array or object, instead got type missing* |
| 2dsphere: geojson point with one coordinate | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type missing* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type missing* |
| 2dsphere: geojson point with empty coordinates | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type missing* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type missing* |
| 2dsphere: geojson point out of range | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Longitude/latitude is out of bounds, lng: 200 lat: 0* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Longitude/latitude is out of bounds, lng: 200 lat: 0* |
| 2dsphere: geojson point lat out of range | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Longitude/latitude is out of bounds, lng: 0 lat: 91* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Longitude/latitude is out of bounds, lng: 0 lat: 91* |
| 2dsphere: geojson point with altitude | **accepted** | **accepted** |
| 2dsphere: geojson polygon | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Time-series collections '2dsphere' indexes only support point data* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Time-series collections '2dsphere' indexes only support point data* |
| 2dsphere: geojson linestring | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Time-series collections '2dsphere' indexes only support point data* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Time-series collections '2dsphere' indexes only support point data* |
| 2dsphere: geojson multipoint | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Time-series collections '2dsphere' indexes only support point data* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Time-series collections '2dsphere' indexes only support point data* |
| 2dsphere: geojson unknown type | code 511 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type 'Circle'* | code 511 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type 'Circle'* |
| 2dsphere: geojson type not a string | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)* |
| 2dsphere: document without a type | code 511 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)* | code 511 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)* |
| 2dsphere: document with one element | code 511 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)* | code 511 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)* |
| 2dsphere: document with a non numeric second element | code 511 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)* | code 511 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): unknown GeoJSON type (type field missing or not a string)* |
| 2dsphere: document with three elements | **accepted** | **accepted** |
| 2dsphere: document with a non string type and a numeric pair | **accepted** | **accepted** |
| 2dsphere: legacy pair | **accepted** | **accepted** |
| 2dsphere: legacy pair of three | **accepted** | **accepted** |
| 2dsphere: legacy array of one | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type missing* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type missing* |
| 2dsphere: legacy array of strings | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string* |
| 2dsphere: legacy array with a non numeric second | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string* |
| 2dsphere: legacy array out of range | code 167551 -- *Can't extract geo keys: Longitude/latitude is out of bounds, lng: 200 lat: 0* | code 167551 -- *Can't extract geo keys: Longitude/latitude is out of bounds, lng: 200 lat: 0* |
| 2dsphere: legacy object | **accepted** | **accepted** |
| 2dsphere: legacy object out of range | code 167551 -- *Plan executor error during update :: caused by :: Can't extract geo keys: Longitude/latitude is out of bounds, lng: 200 lat: 0* | code 167551 -- *Plan executor error during update :: caused by :: Can't extract geo keys: Longitude/latitude is out of bounds, lng: 200 lat: 0* |
| 2dsphere: empty array | **accepted** | **accepted** |
| 2dsphere: empty document | **accepted** | **accepted** |
| 2dsphere: null | **accepted** | **accepted** |
| 2dsphere: scalar int | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): geo element must be an array or object, got int* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): geo element must be an array or object, got int* |
| 2dsphere: scalar string | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): geo element must be an array or object, got string* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): geo element must be an array or object, got string* |
| 2dsphere: scalar bool | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): geo element must be an array or object, got bool* | code 511 -- *Could not extract geo keys at path 'data.loc' for document with _id ObjectId('*'): geo element must be an array or object, got bool* |
| 2dsphere: missing field | **accepted** | **accepted** |
| meta 2dsphere: geojson point with string coordinates | code 510 -- *Could not extract geo keys at path 'meta.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string* | code 510 -- *Could not extract geo keys at path 'meta.loc' for document with _id ObjectId('*'): Point must only contain numeric elements, instead got type string* |

The rules behind those answers, all measured:

- An index on a **measurement field** is the **`data`** path: the refusal is
  `code 511` (`GeoKeyExtractionFailedTimeseries`) and the path in the message and
  in the `errInfo` is `data.<field>`.
- An index on the **meta field** is the **`meta`** path: the refusal is `code 510`
  (the ordinary code) and the path is `meta.<field>`.
- A time-series `2dsphere` index stores **points only**: a polygon, a line or a
  multi-point is refused (*"Time-series collections '2dsphere' indexes only support
  point data"*).
- A **legacy coordinate pair** is accepted, and a measurement without the field is
  accepted.
- A legacy pair **outside the bounds** is refused with the time-series path's own
  code `167551` and the *"Can't extract geo keys: Longitude/latitude is out of
  bounds, lng: 200 lat: 0"* form of the message -- **not** the flat projection's
  refusal a normal collection gives, and with **no** `errInfo`.
- When the collection **already holds a bucket**, the write goes through the update
  path, and mongod names the plan executor in front of the refusal (*"Plan executor
  error during update :: caused by :: "*) -- but **only** for the refusals the
  **index** layer raises: a document that names no GeoJSON type at all, or one that
  names a type mongod does not know. Every other refusal of that path (a point with
  bad coordinates, a geometry that is not a point, a scalar, a legacy pair) is
  raised by the time-series layer and is **bare**.

## 4. The refusal's own shape

- The refusal is **per document**: it rides `writeErrors[]` with the document's index
  in the batch, and the **earlier documents of the batch stay written** -- measured
  on both servers, with the same `n`.
- The `2dsphere` refusal carries an **`errInfo`**: `failingPath`, `underlyingCode`
  (2), `underlyingReason` and `failingElement`. A value that is not a document rides
  wrapped in an `element` field; a document rides as it is. The time-series path's
  own bounds refusal carries **no** `errInfo`.
- The `2d` refusals carry **no** `errInfo`; two of their four codes name the
  offending document (*":: caused by :: { _id: 19, loc: [ 1.0 ] }"*).
- A geospatial index on a **dotted path** reports that path (*`p.q`*).
- With **two geospatial indexes**, the one **first in the catalog** reports.

## 5. The `2dsphere` codes the reference server uses

mongod 9.0.9 raises the `2dsphere` extraction failure with its own codes and
messages: `510` (`GeoKeyExtractionFailed`) and `511`
(`GeoKeyExtractionFailedTimeseries`), each with the `errInfo` above. KryptonDB
answers the same documents with the same codes and the same messages, so the
refusal a driver sees does not depend on which of the two servers it talks to.
The `2d` index's own codes (16804, 13026, 13027, 13068) are separate and are
matched too.

## 6. The UPDATE path: the plan executor's name

Writing a bad geometry was refused on the insert path; **updating** a document into
one was silently accepted, and the bad geometry was stored. Now the update path
refuses the document the index cannot key, in mongod's own shape.

| the case | mongod 9.0.9 | KryptonDB 1.1.1 |
|---|---|---|
| update 2dsphere: $set a bad point | code 510 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string* | code 510 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string* |
| update 2dsphere: the document after the refusal | *loc={"coordinates": [1.0, 2.0], "type": "Point"}* | *loc={"coordinates": [1.0, 2.0], "type": "Point"}* |
| update 2dsphere: $set a good point | **accepted** | **accepted** |
| update 2dsphere: an upsert with a bad point | code 510 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 2: Point must only contain numeric elements, instead got type string* | code 510 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 2: Point must only contain numeric elements, instead got type string* |
| update 2dsphere: the upserted document after the refusal | *absent* | *absent* |
| update 2dsphere: a replacement with a bad point | code 510 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string* | code 510 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string* |
| update 2dsphere: an update that does not touch the field | **accepted** | **accepted** |
| findAndModify 2dsphere: $set a bad point | code 510 -- *Plan executor error during findAndModify :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string* | code 510 -- *Plan executor error during findAndModify :: caused by :: Could not extract geo keys at path 'loc' for document with _id 1: Point must only contain numeric elements, instead got type string* |
| findAndModify 2dsphere: the document after the refusal | *loc={"coordinates": [1.0, 2.0], "type": "Point"}* | *loc={"coordinates": [1.0, 2.0], "type": "Point"}* |
| update 2dsphere: $unset the field | **accepted** | **accepted** |
| update 2dsphere multi: the refusal | code 510 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 2: Point must only contain numeric elements, instead got type string* | code 510 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'loc' for document with _id 2: Point must only contain numeric elements, instead got type string* |
| update 2dsphere multi: the first document after the refusal | *tag="touched"* | *tag="touched"* |
| update 2dsphere multi: the second document after the refusal | *tag=absent* | *tag=absent* |
| update 2d: an out of range pair | code 13027 -- *Plan executor error during update :: caused by :: point not in interval of [ -180, 180 ] :: caused by :: { _id: 1, p: [ 200.0, 0.0 ] }* | code 13027 -- *Plan executor error during update :: caused by :: point not in interval of [ -180, 180 ] :: caused by :: { _id: 1, p: [ 200.0, 0.0 ] }* |
| update 2d: an array of one | code 13068 -- *Plan executor error during update :: caused by :: geo field only has 1 element :: caused by :: { _id: 1, p: [ 1.0 ] }* | code 13068 -- *Plan executor error during update :: caused by :: geo field only has 1 element :: caused by :: { _id: 1, p: [ 1.0 ] }* |
| update 2d: an array of strings | code 16804 -- *Plan executor error during update :: caused by :: location object expected, location array not in correct format* | code 16804 -- *Plan executor error during update :: caused by :: location object expected, location array not in correct format* |
| update 2dsphere dotted: $set a bad point | code 510 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'p.q' for document with _id 1: Point must only contain numeric elements, instead got type string* | code 510 -- *Plan executor error during update :: caused by :: Could not extract geo keys at path 'p.q' for document with _id 1: Point must only contain numeric elements, instead got type string* |
| update 2dsphere dotted: the document after the refusal | *p={"q": {"coordinates": [1.0, 2.0], "type": "Point"}}* | *p={"q": {"coordinates": [1.0, 2.0], "type": "Point"}}* |
| update 2dsphere: the validator refusal wins | code 121 -- *Plan executor error during update :: caused by :: Document failed validation* | code 121 -- *Plan executor error during update :: caused by :: Document failed validation* |

The rules behind those answers, all measured:

- The refusal **names the plan executor** that ran it: *"Plan executor error during
  update :: caused by :: "* for the update path -- the update, the **upsert** and
  the **replacement** -- and *"Plan executor error during findAndModify :: caused by
  :: "* for **findAndModify**. Everything behind the prefix is the **9.0** message,
  the same one the insert path gives, with the same `errInfo`.
- The **code** is the `2dsphere` code 510, and the `2d` index keeps **its own**
  codes (13027, 13068, 16804) under the same prefix.
- The document is **not modified**, and an upsert that is refused **creates
  nothing**.
- A **multi update** applies the documents it managed and **stops** at the one the
  index refuses: the earlier document keeps its change, the refused one does not,
  and the statement counts **nothing** (`n` 0, `nModified` 0).
- A geospatial index on a **dotted path** reports that path (*`p.q`*).
- An update that does **not** touch the indexed field is accepted, and so is one
  that **removes** the field.
- The **validator's** refusal comes **first**: an update that breaks the validator
  *and* the index is reported as code 121 (*"Document failed validation"*), not as a
  geo refusal.

And the reply's own **shape** differs by command:

| the reply | mongod 9.0.9 | KryptonDB 1.1.1 |
|---|---|---|
| wire update: the refusal rides writeErrors | *ok=1.0 writeErrors=1 code=510 codeName=absent* | *ok=1.0 writeErrors=1 code=510 codeName=absent* |
| wire insert: the refusal rides writeErrors | *ok=1.0 writeErrors=1 code=510 codeName=absent* | *ok=1.0 writeErrors=1 code=510 codeName=absent* |
| wire findAndModify: the refusal is a command error | *ok=0.0 code=510 codeName=GeoKeyExtractionFailed* | *ok=0.0 code=510 codeName=GeoKeyExtractionFailed* |

- The **update** and the **insert** answer `ok=1.0` with the refusal in
  `writeErrors[]`, and that entry carries **no** `codeName`.
- **findAndModify** answers a **command error** of its own (`ok=0.0`) that names
  itself (`GeoKeyExtractionFailed` for the `2dsphere` code).

## 7. What this record does not cover

- A geo field holding an **array of geometries** (a multikey `2dsphere` index) is not
  measured here: KryptonDB reads the array as a legacy coordinate pair, mongod as a
  list of geometries. This is a known, recorded difference, not a silent one.
- The **time-series** collection's own update path is not measured here: mongod
  refuses every update of a time-series collection (code 72), so no geo refusal is
  reachable on it.
- The **duplicate key** error of the update path is a separate mechanism, measured
  on its own.

---

**Raw output:** `results/2026-12-13/geo-write-raw.txt` -- every case, both servers.
**Checker:** `scripts/perf-campaign/check_geo_write.py` (250 checks).
