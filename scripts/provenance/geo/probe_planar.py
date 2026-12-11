"""Probe mongod 8.3.9 for the PLANAR polygon containment rules (2d index).

A $polygon on a 2d index is a ray cast with the boundary INCLUDED.  This
probe records which points mongod selects, so the ray-casting rule can be
written from the answers rather than from any source.

Usage: python3 scripts/provenance/geo/probe_planar.py
"""
import json

from pymongo import MongoClient

client = MongoClient("mongodb://127.0.0.1:27017")
db = client["geoprobe"]

db.t.drop()
db.t.create_index([("loc", "2d")])

SQUARE = [[0, 0], [10, 0], [10, 10], [0, 10]]
TRIANGLE = [[0, 0], [10, 0], [5, 10]]
CONCAVE = [[0, 0], [10, 0], [10, 10], [5, 5], [0, 10]]

POINTS = [
    [5, 5], [0, 0], [10, 0], [10, 10], [0, 10],
    [5, 0], [0, 5], [10, 5], [5, 10],
    [-0.0001, 5], [10.0001, 5], [5, -0.0001], [5, 10.0001],
    [15, 15], [-5, -5], [2, 1], [1, 2],
]

report = []
for name, poly in [("square", SQUARE), ("triangle", TRIANGLE), ("concave", CONCAVE)]:
    for p in POINTS:
        db.t.drop()
        db.t.create_index([("loc", "2d")])
        db.t.insert_one({"_id": 1, "loc": p})
        hits = len(list(db.t.find({"loc": {"$geoWithin": {"$polygon": poly}}})))
        report.append({"poly": name, "point": p, "selected": hits == 1})

# The $center boundary: a point exactly at the radius.
center_report = []
for p in [[3, 4], [0, 5], [5, 0], [0, -5], [4, 3]]:
    for r in [5, 4.999999999999999]:
        db.t.drop()
        db.t.create_index([("loc", "2d")])
        db.t.insert_one({"_id": 1, "loc": p})
        hits = len(list(db.t.find({"loc": {"$geoWithin": {"$center": [[0, 0], r]}}})))
        center_report.append({"point": p, "radius": r, "selected": hits == 1})
report.append({"center": center_report})

print(json.dumps(report, indent=1))
