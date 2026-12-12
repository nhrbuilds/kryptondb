#!/usr/bin/env python3
"""The geospatial corpus: distances, the near family, containment, refusals.

The differential harness (`ci_differential.py`) runs every case here against
a live mongod and against KryptonDB and compares the two answers exactly.
The corpus is written from the *behaviour* the repository already pins, so a
rewrite of `geo.rs` is checked by something its author did not write:

* `scripts/perf-campaign/probe_geo_near.py` -- the `$near`/`$nearSphere`
  matrix: which operand each index type serves, the unit every distance is
  in, the bounds and their refusals;
* `probe_geo_geonear.py` -- the `$geoNear` stage and its distanceField;
* `probe_geo_strictness.py` -- the refusals and their exact wording;
* `probe_geo_write.py` -- the index's refusal of a document it cannot key.

What a case answers:

* a `$geoNear` aggregation answers its documents nearest first, each with the
  distance it measured -- the distance is compared bit for bit, and the
  distance's UNIT is part of the case: a legacy pair on a `2d` index measures
  planar coordinate units, a legacy pair with `$nearSphere` measures radians,
  and a GeoJSON point measures metres on a sphere of 6378.1 km;
* `$near`/`$nearSphere` answer their ids in distance order, and the cases
  here use points at DISTINCT distances only: mongod's order of equidistant
  points is its index's internal order, which is not part of the contract
  (`probe_geo_near.py` measures it as a divergence KryptonDB cannot close,
  so a tie case would only ever be a deliberate one);
* `$geoWithin`/`$geoIntersects` answer a SET of ids, compared as a set
  because the order of a containment scan is not part of the contract;
* a write against a geo index answers either "accepted" or the refusal's
  code and wording.
"""
from __future__ import annotations

import diff_value


DB = "diff_geo"

ORIGIN = {"type": "Point", "coordinates": [0.0, 0.0]}

# Four points, each at its OWN distance from the origin (0, 1, 2 and half a
# unit), so no case depends on the order of equidistant documents: mongod
# orders a tie by its index's internal order, which probe_geo_near.py
# measures as a divergence KryptonDB cannot close.
POINTS = [(0.0, 0.0), (1.0, 0.0), (0.0, 2.0), (0.0, 0.5)]

# A one degree square around the origin, counter-clockwise (a counter-
# clockwise outer ring is the interior mongod keeps).
SQUARE = {"type": "Polygon", "coordinates": [[
    [-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0], [-1.0, -1.0]]]}

# The same square with its ring reversed: a clockwise ring is the
# complement of its interior.
SQUARE_REVERSED = {"type": "Polygon", "coordinates": [[
    [-1.0, -1.0], [-1.0, 1.0], [1.0, 1.0], [1.0, -1.0], [-1.0, -1.0]]]}

# A five degree box that straddles the antimeridian.
MERIDIAN_BOX = {"type": "Polygon", "coordinates": [[
    [175.0, -5.0], [-175.0, -5.0], [-175.0, 5.0], [175.0, 5.0],
    [175.0, -5.0]]]}


def _legacy_docs():
    return [{"_id": number + 1, "loc": list(point)}
            for number, point in enumerate(POINTS)]


def _geojson_docs():
    return [{"_id": number + 1,
             "loc": {"type": "Point", "coordinates": list(point)}}
            for number, point in enumerate(POINTS)]


def _geo_near(section, title, index, docs, near, ordered=True, **options):
    """An aggregation whose first stage is `$geoNear`."""
    stage = {"near": near, "key": "loc", "distanceField": "d"}
    stage.update(options)
    return {"_section": section, "_title": title, "index": index,
            "docs": docs, "ordered": ordered,
            "body": {"aggregate": "@coll",
                     "pipeline": [{"$geoNear": stage}], "cursor": {}}}


def _find(section, title, index, docs, filter, ordered=False, **body):
    """A `find` with a geo predicate."""
    out = {"_section": section, "_title": title, "index": index,
           "docs": docs, "ordered": ordered,
           "body": dict({"find": "@coll", "filter": filter,
                         "projection": {"_id": 1}}, **body)}
    return out


def cases():
    """The case list: every case a dict with a section, a title and a body."""
    out = []
    add = out.append
    legacy = _legacy_docs()
    geojson = _geojson_docs()

    # ------------------------------------------------------------------
    # The planar `2d` index: distances in coordinate units.
    # ------------------------------------------------------------------
    section = "planar-2d"
    add(_geo_near(section, "the planar distance in coordinate units",
                  "2d", legacy, [0.0, 0.0]))
    add(_geo_near(section, "a planar maxDistance",
                  "2d", legacy, [0.0, 0.0], maxDistance=0.75))
    add(_geo_near(section, "a planar minDistance",
                  "2d", legacy, [0.0, 0.0], minDistance=0.5))
    add(_geo_near(section, "a planar distanceMultiplier",
                  "2d", legacy, [0.0, 0.0], distanceMultiplier=2.0))
    add({"_section": section, "_title": "a planar $limit after the near",
         "index": "2d", "docs": legacy, "ordered": True,
         "body": {"aggregate": "@coll",
                  "pipeline": [{"$geoNear": {"near": [0.0, 0.0], "key": "loc",
                                             "distanceField": "d"}},
                               {"$limit": 2}], "cursor": {}}})
    add(_geo_near(section, "a geoNear limit option is refused",
                  "2d", legacy, [0.0, 0.0], limit=2))
    add(_geo_near(section, "a planar query filter",
                  "2d", legacy, [0.0, 0.0], query={"_id": {"$gt": 1}}))
    add(_geo_near(section, "a spherical legacy near on a 2d index",
                  "2d", legacy, [0.0, 0.0], spherical=True))
    add(_find(section, "a legacy $near on a 2d index",
              "2d", legacy, {"loc": {"$near": [0.0, 0.0]}}, ordered=True))
    add(_find(section, "a legacy $nearSphere on a 2d index",
              "2d", legacy, {"loc": {"$nearSphere": [0.0, 0.0]}},
              ordered=True))
    add(_find(section, "a legacy $near with a maxDistance",
              "2d", legacy,
              {"loc": {"$near": [0.0, 0.0], "$maxDistance": 0.75}},
              ordered=True))
    add(_find(section, "a legacy $near at an off-origin point",
              "2d", legacy, {"loc": {"$near": [1.0, 0.0]}}, ordered=True))

    # ------------------------------------------------------------------
    # The `2dsphere` index: great-circle distances in metres and radians.
    # ------------------------------------------------------------------
    section = "spherical-2dsphere"
    add(_geo_near(section, "the great-circle distance in metres",
                  "2dsphere", geojson, ORIGIN))
    add(_geo_near(section, "a heavy great-circle distance",
                  "2dsphere",
                  [{"_id": 1, "loc": {"type": "Point",
                                      "coordinates": [0.0, 0.0]}},
                   {"_id": 2, "loc": {"type": "Point",
                                      "coordinates": [90.0, 0.0]}},
                   {"_id": 3, "loc": {"type": "Point",
                                      "coordinates": [0.0, 45.0]}}],
                  ORIGIN))
    add(_geo_near(section, "a great-circle maxDistance in metres",
                  "2dsphere", geojson, ORIGIN, maxDistance=1000.0))
    add(_geo_near(section, "a great-circle minDistance in metres",
                  "2dsphere", geojson, ORIGIN, minDistance=100000.0))
    add(_geo_near(section, "a spherical GeoJSON near",
                  "2dsphere", geojson, ORIGIN, spherical=True))
    add(_geo_near(section, "a legacy near on a 2dsphere index",
                  "2dsphere", geojson, [0.0, 0.0]))
    add(_geo_near(section, "a legacy near with spherical on a 2dsphere index",
                  "2dsphere", geojson, [0.0, 0.0], spherical=True))
    add(_find(section, "a GeoJSON $near on a 2dsphere index",
              "2dsphere", geojson, {"loc": {"$near": ORIGIN}}, ordered=True))
    add(_find(section, "a GeoJSON $nearSphere on a 2dsphere index",
              "2dsphere", geojson, {"loc": {"$nearSphere": ORIGIN}},
              ordered=True))
    add(_find(section, "a GeoJSON $nearSphere with an inner maxDistance",
              "2dsphere", geojson,
              {"loc": {"$nearSphere": {"$geometry": ORIGIN,
                                       "$maxDistance": 1000.0}}},
              ordered=True))
    add(_find(section, "a GeoJSON $nearSphere with an inner minDistance",
              "2dsphere", geojson,
              {"loc": {"$nearSphere": {"$geometry": ORIGIN,
                                       "$minDistance": 100000.0}}},
              ordered=True))

    # ------------------------------------------------------------------
    # The antimeridian: the great circle has no seam.
    # ------------------------------------------------------------------
    section = "antimeridian"
    add(_geo_near(section, "a distance across the antimeridian",
                  "2dsphere",
                  [{"_id": 1, "loc": {"type": "Point",
                                      "coordinates": [179.0, 0.0]}},
                   {"_id": 2, "loc": {"type": "Point",
                                      "coordinates": [-179.0, 0.0]}},
                   {"_id": 3, "loc": {"type": "Point",
                                      "coordinates": [0.0, 0.0]}}],
                  {"type": "Point", "coordinates": [-179.0, 0.0]}))
    add(_find(section, "a box that straddles the antimeridian",
              "2dsphere",
              [{"_id": 1, "loc": {"type": "Point",
                                  "coordinates": [179.0, 0.0]}},
               {"_id": 2, "loc": {"type": "Point",
                                  "coordinates": [-179.0, 0.0]}},
               {"_id": 3, "loc": {"type": "Point",
                                  "coordinates": [0.0, 0.0]}}],
              {"loc": {"$geoWithin": {"$geometry": MERIDIAN_BOX}}}))
    add(_find(section, "a centreSphere that crosses the antimeridian",
              "2dsphere",
              [{"_id": 1, "loc": {"type": "Point",
                                  "coordinates": [179.0, 0.0]}},
               {"_id": 2, "loc": {"type": "Point",
                                  "coordinates": [-179.0, 0.0]}},
               {"_id": 3, "loc": {"type": "Point",
                                  "coordinates": [0.0, 0.0]}}],
              {"loc": {"$geoWithin": {"$centerSphere": [[180.0, 0.0],
                                                        0.1]}}}))
    add(_find(section, "the two names of the meridian meet",
              "2dsphere",
              [{"_id": 1, "loc": {"type": "Point",
                                  "coordinates": [180.0, 0.0]}},
               {"_id": 2, "loc": {"type": "Point",
                                  "coordinates": [-180.0, 0.0]}}],
              {"loc": {"$geoWithin": {"$centerSphere": [[180.0, 0.0],
                                                        0.001]}}}))

    # ------------------------------------------------------------------
    # Winding: the ring's direction decides which side is the interior.
    # ------------------------------------------------------------------
    section = "winding"
    add(_find(section, "a counter-clockwise ring keeps its interior",
              "2dsphere", geojson,
              {"loc": {"$geoWithin": {"$geometry": SQUARE}}}))
    add(_find(section, "a clockwise ring keeps the complement",
              "2dsphere", geojson,
              {"loc": {"$geoWithin": {"$geometry": SQUARE_REVERSED}}}))
    add(_find(section, "a polygon with a hole",
              "2dsphere",
              [{"_id": 1, "loc": {"type": "Point", "coordinates": [0.0, 0.0]}},
               {"_id": 2, "loc": {"type": "Point",
                                  "coordinates": [2.0, 2.0]}},
               {"_id": 3, "loc": {"type": "Point",
                                  "coordinates": [5.0, 5.0]}}],
              {"loc": {"$geoWithin": {"$geometry": {
                  "type": "Polygon", "coordinates": [
                      [[-3.0, -3.0], [3.0, -3.0], [3.0, 3.0], [-3.0, 3.0],
                       [-3.0, -3.0]],
                      [[-1.0, -1.0], [-1.0, 1.0], [1.0, 1.0], [1.0, -1.0],
                       [-1.0, -1.0]]]}}}}))
    add(_find(section, "a polygon that crosses itself",
              "2dsphere", geojson,
              {"loc": {"$geoWithin": {"$geometry": {
                  "type": "Polygon", "coordinates": [
                      [[-1.0, -1.0], [1.0, 1.0], [1.0, -1.0], [-1.0, 1.0],
                       [-1.0, -1.0]]]}}}}))

    # ------------------------------------------------------------------
    # Containment and intersection predicates.
    # ------------------------------------------------------------------
    section = "containment"
    add(_find(section, "$geoWithin a planar box",
              "2d", legacy,
              {"loc": {"$geoWithin": {"$box": [[-0.5, -0.5], [0.6, 0.6]]}}}))
    add(_find(section, "$geoWithin a planar polygon",
              "2d", legacy,
              {"loc": {"$geoWithin": {"$polygon": [[-1.0, -1.0], [1.0, -1.0],
                                                   [1.0, 1.0], [-1.0, 1.0]]}}}))
    add(_find(section, "$geoWithin a planar centre",
              "2d", legacy,
              {"loc": {"$geoWithin": {"$center": [[0.0, 0.0], 0.6]}}}))
    add(_find(section, "$geoWithin a centreSphere",
              "2dsphere", geojson,
              {"loc": {"$geoWithin": {"$centerSphere": [[0.0, 0.0],
                                                        0.01]}}}))
    add(_find(section, "$geoWithin a GeoJSON polygon",
              "2dsphere", geojson,
              {"loc": {"$geoWithin": {"$geometry": SQUARE}}}))
    add(_find(section, "$geoWithin a MultiPolygon",
              "2dsphere", geojson,
              {"loc": {"$geoWithin": {"$geometry": {
                  "type": "MultiPolygon",
                  "coordinates": [SQUARE["coordinates"],
                                  [[[10.0, 10.0], [11.0, 10.0], [11.0, 11.0],
                                    [10.0, 11.0], [10.0, 10.0]]]]}}}}))
    add(_find(section, "$geoWithin without an index",
              None, [_legacy_docs()[0], _legacy_docs()[3]],
              {"loc": {"$geoWithin": {"$box": [[-0.5, -0.5], [0.6, 0.6]]}}}))
    add(_find(section, "$geoIntersects a polygon over points",
              "2dsphere", geojson,
              {"loc": {"$geoIntersects": {"$geometry": SQUARE}}}))
    add(_find(section, "$geoIntersects a LineString over points",
              "2dsphere", geojson,
              {"loc": {"$geoIntersects": {"$geometry": {
                  "type": "LineString",
                  "coordinates": [[-2.0, 0.0], [2.0, 0.0]]}}}}))
    add(_find(section, "$geoIntersects a polygon over a LineString",
              "2dsphere",
              [{"_id": 1, "loc": {"type": "LineString",
                                  "coordinates": [[-5.0, 0.0], [5.0, 0.0]]}},
               {"_id": 2, "loc": {"type": "LineString",
                                  "coordinates": [[10.0, 0.0], [11.0, 0.0]]}}],
              {"loc": {"$geoIntersects": {"$geometry": SQUARE}}}))
    add(_find(section, "$geoIntersects without an index",
              None, geojson,
              {"loc": {"$geoIntersects": {"$geometry": SQUARE}}}))

    # ------------------------------------------------------------------
    # The near family's refusals: the code and the wording.
    # ------------------------------------------------------------------
    section = "refusals"
    add(_find(section, "a legacy $near on a 2dsphere index",
              "2dsphere", geojson, {"loc": {"$near": [0.0, 0.0]}}))
    add(_find(section, "a GeoJSON $near on a 2d index",
              "2d", legacy, {"loc": {"$near": ORIGIN}}))
    add(_find(section, "a sibling maxDistance beside a GeoJSON point",
              "2dsphere", geojson,
              {"loc": {"$near": {"$geometry": ORIGIN},
                       "$maxDistance": 0.75}}))
    add(_find(section, "a sibling minDistance beside a GeoJSON point",
              "2dsphere", geojson,
              {"loc": {"$nearSphere": {"$geometry": ORIGIN},
                       "$minDistance": 0.75}}))
    add(_find(section, "a text bound beside a legacy pair",
              "2d", legacy,
              {"loc": {"$near": [0.0, 0.0], "$maxDistance": "x"}}))
    add(_find(section, "a negative bound beside a legacy pair",
              "2d", legacy,
              {"loc": {"$near": [0.0, 0.0], "$maxDistance": -1}}))
    add(_find(section, "a negative inner maxDistance",
              "2dsphere", geojson,
              {"loc": {"$near": {"$geometry": ORIGIN,
                                 "$maxDistance": -1}}}))
    add(_find(section, "a misspelled operand option",
              "2dsphere", geojson,
              {"loc": {"$near": {"$geometry": ORIGIN, "maxDistance": 1}}}))
    add(_find(section, "a standalone minDistance",
              "2d", legacy, {"loc": {"$minDistance": 1}}))
    add(_find(section, "a standalone maxDistance",
              "2d", legacy, {"loc": {"$maxDistance": 1}}))
    add(_find(section, "a maxDistance beside $geoWithin",
              "2dsphere", geojson,
              {"loc": {"$geoWithin": SQUARE, "$maxDistance": 200000}}))
    add(_find(section, "a bogus field beside $geoWithin",
              "2dsphere", geojson,
              {"loc": {"$geoWithin": SQUARE, "$bogus": 1}}))
    add(_find(section, "an operand that is a number",
              "2d", legacy, {"loc": {"$near": 5}}))
    add(_find(section, "an operand of one element",
              "2d", legacy, {"loc": {"$near": [1.0]}}))
    add(_find(section, "an operand of three elements",
              "2d", legacy, {"loc": {"$near": [1.0, 2.0, 3.0]}}))
    add(_find(section, "an operand that is a polygon",
              "2dsphere", geojson, {"loc": {"$near": SQUARE}}))
    add(_find(section, "a natural sort beside $near",
              "2d", legacy, {"loc": {"$near": [0.0, 0.0]}},
              sort={"$natural": 1}))
    add({"_section": section, "_title": "a $near inside $match",
         "index": "2d", "docs": legacy, "ordered": True,
         "body": {"aggregate": "@coll",
                  "pipeline": [{"$match": {"loc": {"$near": [0.0, 0.0]}}}],
                  "cursor": {}}})

    # ------------------------------------------------------------------
    # The index's refusals of a document it cannot key.
    # ------------------------------------------------------------------
    section = "write-refusals"
    add(_insert(section, "a GeoJSON point out of range", "2dsphere",
                {"type": "Point", "coordinates": [200.0, 0.0]}))
    add(_insert(section, "a GeoJSON latitude out of range", "2dsphere",
                {"type": "Point", "coordinates": [0.0, 91.0]}))
    add(_insert(section, "a GeoJSON point with string coordinates",
                "2dsphere", {"type": "Point", "coordinates": ["a", "b"]}))
    add(_insert(section, "a GeoJSON point without coordinates", "2dsphere",
                {"type": "Point"}))
    add(_insert(section, "a GeoJSON unknown type", "2dsphere",
                {"type": "Circle", "coordinates": [1.0, 2.0]}))
    add(_insert(section, "a GeoJSON polygon with an open ring", "2dsphere",
                {"type": "Polygon", "coordinates": [
                    [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.5, 0.5]]]}))
    add(_insert(section, "a legacy pair out of range", "2d", [200.0, 0.0]))
    add(_insert(section, "a legacy pair with a string second", "2d",
                [1.0, "b"]))
    add(_insert(section, "a legacy pair of one", "2d", [1.0]))
    add(_insert(section, "a legacy document pair", "2d",
                {"x": 1.0, "y": 2.0}))
    add(_insert(section, "a document without a type", "2dsphere", {"foo": 1}))
    add(_insert(section, "a null value", "2dsphere", None))
    add(_insert(section, "a scalar", "2dsphere", 7))

    for number, case in enumerate(out):
        case["collection"] = "c_%03d" % number
    return out


def _insert(section, title, index, value):
    """A case whose answer is whether the geo index accepts the write."""
    return {"_section": section, "_title": title, "index": index,
            "insert": {"_id": 1, "loc": value}, "body": None}


def seed(client):
    """A fresh database: every case builds its own collection."""
    client.drop_database(DB)


def setup(client, case, collection):
    """The collection a case reads: its index and its documents."""
    db = client[DB]
    db.drop_collection(collection)
    db.create_collection(collection)
    if case.get("index"):
        db.command({"createIndexes": collection,
                    "indexes": [{"key": {"loc": case["index"]},
                                 "name": "g"}]})
    if case.get("docs"):
        db[collection].insert_many([dict(doc) for doc in case["docs"]])


def _named(body, collection):
    resolved = {}
    for key, value in body.items():
        resolved[key] = collection if value == "@coll" else value
    return resolved


def run(client, case):
    """One case on one server, as the harness's comparable answer."""
    collection = case["collection"]
    setup(client, case, collection)
    if case.get("body") is None:
        return _run_insert(client, case, collection)
    body = _named(case["body"], collection)
    try:
        reply = client[DB].command(body)
    except Exception as error:  # noqa: BLE001 - the refusal IS the answer
        return dict(ok=False, **diff_value.error_of(error))
    if "cursor" not in reply:
        return {"ok": True, "answer": diff_value.answer_of(reply)}
    rows = [(doc.get("_id"), diff_value.render(doc.get("d")))
            for doc in reply["cursor"].get("firstBatch", [])]
    if not case.get("ordered"):
        rows = sorted(rows, key=lambda row: repr(row[0]))
    return {"ok": True, "answer": repr(rows)}


def _run_insert(client, case, collection):
    """A write against the geo index: accepted, or refused with its wording."""
    try:
        client[DB][collection].insert_one(dict(case["insert"]))
    except Exception as error:  # noqa: BLE001 - the refusal IS the answer
        return dict(ok=False, **diff_value.error_of(error))
    return {"ok": True, "answer": "accepted"}


def compare(left, right):
    """The two servers' answers -> (verdict, detail)."""
    return diff_value.compare(left, right)
