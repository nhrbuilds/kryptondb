"""Recover mongod 8.3.9 exact geospatial DISTANCES from its own thresholds.

A maxDistance / center radius is inclusive, so the smallest double that
still selects the document IS the distance mongod computed.  Bisecting the
threshold recovers that double to the last bit, which is how the candidate
formulas below were told apart.

Usage: python3 scripts/provenance/geo/probe_distance.py
"""
import json
import math

from pymongo import MongoClient

URI = "mongodb://127.0.0.1:27017"
DB = "geoprobe"

client = MongoClient(URI)
db = client[DB]
R = 6378.1 * 1000.0


def bisect(included, lo, hi, iters=400):
    """The (lo, hi] bracket of the smallest double that included() accepts."""
    for _ in range(iters):
        mid = lo + (hi - lo) / 2.0
        if not (lo < mid < hi):
            break
        if included(mid):
            hi = mid
        else:
            lo = mid
    return lo, hi


def near_threshold(point, lo, hi, spherical=False):
    """The maxDistance at which point is still selected by near/nearSphere."""
    db.t.drop()
    db.t.create_index([("loc", "2d")])
    db.t.insert_one({"_id": 1, "loc": point})
    op = "$nearSphere" if spherical else "$near"
    query = {"loc": {op: [0.0, 0.0], "$maxDistance": 0.0}}

    def included(m):
        query["loc"]["$maxDistance"] = m
        return len(list(db.t.find(query))) == 1

    if not included(hi):
        return None
    return bisect(included, lo, hi)


def center_threshold(point, lo, hi):
    """The center radius at which point is still selected."""
    db.t.drop()
    db.t.create_index([("loc", "2d")])
    db.t.insert_one({"_id": 1, "loc": point})
    query = {"loc": {"$geoWithin": {"$center": [[0.0, 0.0], 0.0]}}}

    def included(r):
        query["loc"]["$geoWithin"]["$center"][1] = r
        return len(list(db.t.find(query))) == 1

    if not included(hi):
        return None
    return bisect(included, lo, hi)


def geo_near_distance(point, spherical, legacy=True):
    """The distance mongod geoNear reports for point."""
    db.t.drop()
    if legacy:
        db.t.create_index([("loc", "2d")])
        near = [0.0, 0.0]
    else:
        db.t.create_index([("loc", "2dsphere")])
        near = {"type": "Point", "coordinates": [0.0, 0.0]}
    db.t.insert_one({"_id": 1, "loc": point})
    out = list(
        db.t.aggregate(
            [
                {
                    "$geoNear": {
                        "near": near,
                        "distanceField": "d",
                        "spherical": spherical,
                        "key": "loc",
                    }
                }
            ]
        )
    )
    return out[0]["d"]


# --- the candidate formulas -------------------------------------------
def planar(a, b):
    dx = a[0] - b[0]
    dy = a[1] - b[1]
    if dx == 0.0:
        return abs(dy)
    if dy == 0.0:
        return abs(dx)
    return math.sqrt(dx * dx + dy * dy)


def nvector(a, b):
    """The n-vector formula: the cross product of the unit vectors, acosed."""
    x1 = math.radians(a[0])
    y1 = math.radians(a[1])
    x2 = math.radians(b[0])
    y2 = math.radians(b[1])
    cross = (
        math.cos(y1) * math.cos(x1) * math.cos(y2) * math.cos(x2)
        + math.cos(y1) * math.sin(x1) * math.cos(y2) * math.sin(x2)
        + math.sin(y1) * math.sin(y2)
    )
    if cross >= 1.0 or cross <= -1.0:
        return 0.0 if cross > 0.0 else math.pi
    return math.acos(cross)


def s2_angle(a, b):
    """The S2-style angle: atan2(|a x b|, a . b)."""
    phi1 = math.radians(a[1])
    theta1 = math.radians(a[0])
    phi2 = math.radians(b[1])
    theta2 = math.radians(b[0])
    x1 = math.cos(phi1) * math.cos(theta1)
    y1 = math.cos(phi1) * math.sin(theta1)
    z1 = math.sin(phi1)
    x2 = math.cos(phi2) * math.cos(theta2)
    y2 = math.cos(phi2) * math.sin(theta2)
    z2 = math.sin(phi2)
    cx = y1 * z2 - z1 * y2
    cy = z1 * x2 - x1 * z2
    cz = x1 * y2 - y1 * x2
    dot = x1 * x2 + y1 * y2 + z1 * z2
    return math.atan2(math.sqrt(cx * cx + cy * cy + cz * cz), dot)


def legacy_roundtrip(a, b):
    """The S2 angle, taken out to metres and divided back by the radius."""
    metres = s2_angle(a, b) * R
    return metres / R


report = {}

planar_report = []
for p in [[1.0, 0.0], [0.0, 1.0], [3.0, 4.0], [10.0, 20.0], [-30.0, 45.0]]:
    br = near_threshold(p, 0.0, 200.0)
    v = planar(p, [0.0, 0.0])
    planar_report.append({
        "point": p,
        "bracket": list(br),
        "euclid": v,
        "euclid_in_bracket": br[0] < v <= br[1],
    })
report["near_planar"] = planar_report

sphere_report = []
for p in [[1.0, 0.0], [0.0, 1.0], [1.0, 1.0], [10.0, 20.0], [179.0, 89.0], [0.001, 0.002]]:
    br = near_threshold(p, 0.0, 3.2, spherical=True)
    nv = nvector(p, [0.0, 0.0])
    s2 = s2_angle(p, [0.0, 0.0])
    lr = legacy_roundtrip(p, [0.0, 0.0])
    sphere_report.append({
        "point": p,
        "bracket": list(br),
        "nvector": nv,
        "nvector_in_bracket": br[0] < nv <= br[1],
        "s2_angle": s2,
        "s2_in_bracket": br[0] < s2 <= br[1],
        "legacy_roundtrip": lr,
        "legacy_in_bracket": br[0] < lr <= br[1],
    })
report["near_sphere"] = sphere_report

near_report = []
for p in [[1.0, 0.0], [1.0, 1.0], [10.0, 20.0]]:
    near_report.append({
        "point": p,
        "geo_near_2d_spherical": geo_near_distance(p, True, legacy=True),
        "geo_near_2d_planar": geo_near_distance(p, False, legacy=True),
    })
report["geo_near"] = near_report

center_report = []
for p in [[3.0, 4.0], [0.1, 0.3], [0.0, 0.1], [5.0, 0.0], [0.0, -5.0]]:
    br = center_threshold(p, 0.0, 100.0)
    v = planar(p, [0.0, 0.0])
    center_report.append({
        "point": p,
        "bracket": list(br),
        "euclid": v,
        "euclid_in_bracket": br[0] < v <= br[1],
    })
report["center"] = center_report

print(json.dumps(report, indent=1))
