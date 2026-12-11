"""Probe mongod 8.3.9 for the geospatial PARSING rules and error wording.

Everything here is observed behaviour: the script only asks the server
questions and records the answers.  No MongoDB source is consulted.

Usage: python3 scripts/provenance/geo/probe_parse.py
"""
import json
import sys

from pymongo import MongoClient
from pymongo.errors import OperationFailure

URI = "mongodb://127.0.0.1:27017"
DB = "geoprobe"

client = MongoClient(URI)
db = client[DB]
db.drop_collection("t")
db.t.create_index([("loc", "2d")])
db.t.insert_one({"_id": 0, "loc": [0.0, 0.0]})


def ask(label, fn):
    """Run fn(), record its errmsg/code, or the fact that it succeeded."""
    try:
        fn()
        return {"label": label, "result": "ok"}
    except OperationFailure as exc:
        return {
            "label": label,
            "result": "error",
            "code": exc.code,
            "errmsg": exc.details.get("errmsg", str(exc)),
        }


def within(geom):
    """A $geoWithin with a $geometry: the geometry parser's own refusals."""
    def run():
        list(db.t.find({"loc": {"$geoWithin": {"$geometry": geom}}}))
    return run


def legacy_near(payload):
    """A $near with a legacy pair: the flat-point parser's own refusals."""
    def run():
        list(db.t.find({"loc": {"$near": payload}}))
    return run


def shape(spec):
    """A $geoWithin with a legacy shape: the shape parser's refusals."""
    def run():
        list(db.t.find({"loc": {"$geoWithin": spec}}))
    return run


cases = []

# --- 1. The BSON type names mongod names in a refusal -------------------
TYPES = {
    "string": "a",
    "bool": True,
    "null": None,
    "array": [1, 2],
    "object": {"a": 1},
    "date": {"$date": 0},
    "binary": {"$binary": {"base64": "AAAA", "subType": "00"}},
    "objectId": {"$oid": "000000000000000000000001"},
    "decimal": {"$numberDecimal": "1.5"},
    "regex": {"$regularExpression": {"pattern": "a", "options": ""}},
    "javascript": {"$code": "x"},
    "timestamp": {"$timestamp": {"t": 0, "i": 0}},
    "minKey": {"$minKey": 1},
    "maxKey": {"$maxKey": 1},
    "undefined": {"$undefined": True},
}
for name, value in TYPES.items():
    cases.append(
        ask(
            "bson-type-name/%s" % name,
            within({"type": "Point", "coordinates": [value, 0]}),
        )
    )
    cases.append(
        ask(
            "bson-type-name-second-element/%s" % name,
            within({"type": "Point", "coordinates": [0, value]}),
        )
    )

# --- 2. The flat coordinate pair ---------------------------------------
FLAT = [
    ("empty-array", []),
    ("one-element", [1]),
    ("three-elements", [1, 2, 3]),
    ("four-elements", [1, 2, 3, 4]),
    ("string-second", [1, "a"]),
    ("string-first", ["a", 1]),
    ("null-element", [None, 1]),
    ("bool-element", [True, 1]),
    ("array-element", [[1, 2], 1]),
    ("object-element", [{"a": 1}, 1]),
    ("empty-object", {}),
    ("object-two", {"a": 1, "b": 2}),
    ("object-three", {"a": 1, "b": 2, "c": 3}),
    ("object-bad-second", {"a": 1, "b": "x"}),
    ("scalar-int", 5),
    ("scalar-string", "x"),
    ("scalar-null", None),
    ("scalar-bool", True),
    ("scalar-double", 1.5),
]
for label, payload in FLAT:
    cases.append(ask("flat/%s" % label, legacy_near(payload)))

# --- 3. The GeoJSON geometry parser -------------------------------------
GEOJSON = [
    ("point-ok", {"type": "Point", "coordinates": [1, 2]}),
    ("point-altitude", {"type": "Point", "coordinates": [1, 2, 3]}),
    ("point-four", {"type": "Point", "coordinates": [1, 2, 3, 4]}),
    ("point-no-coordinates", {"type": "Point"}),
    ("point-coordinates-string", {"type": "Point", "coordinates": "x"}),
    ("point-coordinates-object", {"type": "Point", "coordinates": {"x": 1, "y": 2}}),
    ("point-coordinates-empty-array", {"type": "Point", "coordinates": []}),
    ("point-coordinates-one", {"type": "Point", "coordinates": [1]}),
    ("point-lng-190", {"type": "Point", "coordinates": [190, 0]}),
    ("point-lat-91", {"type": "Point", "coordinates": [0, 91]}),
    ("point-lng-181", {"type": "Point", "coordinates": [181, 0]}),
    ("no-type", {"coordinates": [1, 2]}),
    ("type-not-string", {"type": 5, "coordinates": [1, 2]}),
    ("unknown-type", {"type": "Bogus", "coordinates": [1, 2]}),
    ("empty-type", {"type": "", "coordinates": [1, 2]}),
    ("linestring-ok", {"type": "LineString", "coordinates": [[1, 2], [3, 4]]}),
    ("linestring-one", {"type": "LineString", "coordinates": [[1, 2]]}),
    ("linestring-empty", {"type": "LineString", "coordinates": []}),
    ("linestring-not-array", {"type": "LineString", "coordinates": 5}),
    ("linestring-bad-vertex", {"type": "LineString", "coordinates": [[1, 2], ["x", 4]]}),
    ("linestring-lng-190", {"type": "LineString", "coordinates": [[90, 0], [190, 0]]}),
    ("linestring-lat-91", {"type": "LineString", "coordinates": [[0, 0], [0, 91]]}),
    ("polygon-ok", {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 0]]]}),
    ("polygon-empty", {"type": "Polygon", "coordinates": []}),
    ("polygon-unclosed", {"type": "Polygon", "coordinates": [[[0, 0], [10, 0], [10, 10], [0, 10]]]}),
    ("polygon-two-vertices", {"type": "Polygon", "coordinates": [[[0, 0], [10, 0], [0, 0]]]}),
    ("polygon-crossing", {"type": "Polygon", "coordinates": [[[0, 0], [10, 10], [10, 0], [0, 10], [0, 0]]]}),
    ("polygon-ring-not-array", {"type": "Polygon", "coordinates": [5]}),
    ("polygon-vertex-not-array", {"type": "Polygon", "coordinates": [[5]]}),
    ("polygon-hole", {"type": "Polygon", "coordinates": [[[0, 0], [10, 0], [10, 10], [0, 10], [0, 0]], [[2, 2], [4, 2], [4, 4], [2, 2]]]}),
    ("multipoint-ok", {"type": "MultiPoint", "coordinates": [[1, 2], [3, 4]]}),
    ("multipoint-empty", {"type": "MultiPoint", "coordinates": []}),
    ("multipoint-bad", {"type": "MultiPoint", "coordinates": ["x"]}),
    ("multilinestring-ok", {"type": "MultiLineString", "coordinates": [[[1, 2], [3, 4]]]}),
    ("multilinestring-empty", {"type": "MultiLineString", "coordinates": []}),
    ("multilinestring-one-vertex", {"type": "MultiLineString", "coordinates": [[[1, 2]]]}),
    ("multilinestring-line-not-array", {"type": "MultiLineString", "coordinates": [5]}),
    ("multipolygon-ok", {"type": "MultiPolygon", "coordinates": [[[[0, 0], [1, 0], [1, 1], [0, 0]]]]}),
    ("multipolygon-empty", {"type": "MultiPolygon", "coordinates": []}),
    ("multipolygon-poly-not-array", {"type": "MultiPolygon", "coordinates": [5]}),
    ("geomcoll-ok", {"type": "GeometryCollection", "geometries": [{"type": "Point", "coordinates": [1, 2]}]}),
    ("geomcoll-empty", {"type": "GeometryCollection", "geometries": []}),
    ("geomcoll-no-geometries", {"type": "GeometryCollection"}),
    ("geomcoll-element-not-object", {"type": "GeometryCollection", "geometries": [5]}),
    ("geomcoll-nested", {"type": "GeometryCollection", "geometries": [{"type": "GeometryCollection", "geometries": []}]}),
    ("geomcoll-bad-element", {"type": "GeometryCollection", "geometries": [{"type": "Bogus", "coordinates": []}]}),
]
for label, geom in GEOJSON:
    cases.append(ask("geojson/%s" % label, within(geom)))

# --- 4. The query shape parser ------------------------------------------
SHAPES = [
    ("center-ok", {"$center": [[0, 0], 1]}),
    ("center-one-field", {"$center": [[0, 0]]}),
    ("center-three-fields", {"$center": [[0, 0], 1, 2]}),
    ("center-negative-radius", {"$center": [[0, 0], -1]}),
    ("center-string-radius", {"$center": [[0, 0], "x"]}),
    ("center-null-radius", {"$center": [[0, 0], None]}),
    ("center-bad-center", {"$center": ["x", 1]}),
    ("center-not-array", {"$center": "x"}),
    ("center-object-center", {"$center": [{"x": 1, "y": 2}, 1]}),
    ("centersphere-ok", {"$centerSphere": [[0, 0], 1]}),
    ("centersphere-one-field", {"$centerSphere": [[0, 0]]}),
    ("centersphere-three-fields", {"$centerSphere": [[0, 0], 1, 2]}),
    ("centersphere-negative-radius", {"$centerSphere": [[0, 0], -1]}),
    ("box-ok", {"$box": [[0, 0], [1, 1]]}),
    ("box-one-field", {"$box": [[0, 0]]}),
    ("box-three-fields", {"$box": [[0, 0], [1, 1], [2, 2]]}),
    ("box-bad-corner", {"$box": ["x", [1, 1]]}),
    ("polygon-ok", {"$polygon": [[0, 0], [1, 0], [1, 1]]}),
    ("polygon-two", {"$polygon": [[0, 0], [1, 1]]}),
    ("polygon-one", {"$polygon": [[0, 0]]}),
    ("polygon-empty", {"$polygon": []}),
    ("polygon-bad-vertex", {"$polygon": [[0, 0], [1, 0], ["x", 1]]}),
    ("polygon-not-array", {"$polygon": "x"}),
    ("unknown-specifier", {"$bogus": 1}),
    ("two-specifiers", {"$center": [[0, 0], 1], "$box": [[0, 0], [1, 1]]}),
    ("empty-doc", {}),
    ("geometry-ok", {"$geometry": {"type": "Point", "coordinates": [1, 2]}}),
    ("geometry-bad", {"$geometry": {"type": "Bogus", "coordinates": []}}),
]
for label, spec in SHAPES:
    cases.append(ask("shape/%s" % label, shape(spec)))

print(json.dumps(cases, indent=1))
