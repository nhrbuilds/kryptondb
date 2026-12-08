#!/usr/bin/env python3
"""Check the legacy `$geoNear` distance record against its own raw output.

The record (results/2026-12-06/geo-near-legacy.md) states mongod 8.3.9's
contract for the stage's distance VALUE: the unit each shape measures in, the
radius, the rounding the radians value carries, and the order the
`distanceMultiplier` is applied in. This script re-derives every one of those
claims from the raw probe output -- it recomputes each distance from mongod's
own formula and compares the recomputed double, digit for digit, with the
double mongod answered.

Usage:
  check_geo_near_legacy.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import math
import os
import re
import sys

# mongod's equatorial radius, `geoconstants.h:kRadiusOfEarthInMeters`.
RADIUS = 6378.1 * 1000.0

# The points the probe measures, and the distance mongod answers for the one
# the backlog row names (the legacy pair, one degree apart).
POINTS = [
    (0.0, 0.0),
    (1.0, 0.0),
    (0.0, 1.0),
    (1.0, 1.0),
    (2.0, 0.0),
    (0.5, 0.5),
    (10.0, 20.0),
    (-30.0, 45.0),
    (179.0, 89.0),
    (120.0, -60.0),
    (0.001, 0.002),
    (45.0, 45.0),
    (0.0, 89.0),
    (89.0, 0.0),
    (1.0, -1.0),
    (3.0, 4.0),
    (-179.0, -89.0),
    (60.0, 60.0),
    (15.0, -30.0),
    (0.0, 30.0),
    (30.0, 0.0),
]

# The distance mongod answers for the legacy pair one degree apart: the row
# the backlog names (O8).
ONE_DEGREE_APART = 0.024682056391766433

# The distance mongod answers for the identical point, and for the pair
# 45 degrees from the origin on both axes.
IDENTICAL = 0.0
DIAGONAL_45 = 1.0471975511965976


def s2_point(lon, lat):
    """The unit vector `S2LatLng::ToPoint` builds (`s2latlng.cc`)."""
    phi = lat * (math.pi / 180.0)
    theta = lon * (math.pi / 180.0)
    cosphi = math.cos(phi)
    return (
        math.cos(theta) * cosphi,
        math.sin(theta) * cosphi,
        math.sin(phi),
    )


def s2_angle_rad(lon1, lat1, lon2, lat2):
    """The angle between two points: `Vector3::Angle` (`vector3-inl.h`)."""
    x1, y1, z1 = s2_point(lon1, lat1)
    x2, y2, z2 = s2_point(lon2, lat2)
    cx = y1 * z2 - z1 * y2
    cy = z1 * x2 - x1 * z2
    cz = x1 * y2 - y1 * x2
    norm = math.sqrt(cx * cx + cy * cy + cz * cz)
    dot = x1 * x2 + y1 * y2 + z1 * z2
    return math.atan2(norm, dot)


def radians_distance(lon, lat, near_lon=0.0, near_lat=0.0):
    """The radians value mongod reports for a legacy pair.

    `GeometryContainer::minDistance` returns the angle in METRES
    (`geometry_container.cpp` multiplies by `kRadiusOfEarthInMeters`) and
    the stage divides it back by the radius to report radians
    (`exec/classic/geo_near.cpp`). The double rounding is the point: it is
    what makes the last digits agree with mongod's.
    """
    meters = s2_angle_rad(near_lon, near_lat, lon, lat) * RADIUS
    return meters / RADIUS


def meters_distance(lon, lat, near_lon=0.0, near_lat=0.0):
    """The metres value mongod reports for a GeoJSON point."""
    return s2_angle_rad(near_lon, near_lat, lon, lat) * RADIUS


def planar_distance(lon, lat, near_lon=0.0, near_lat=0.0):
    """The coordinate-unit value mongod reports for a legacy pair on a 2d index."""
    dx = lon - near_lon
    dy = lat - near_lat
    if dx == 0.0:
        return abs(dy)
    if dy == 0.0:
        return abs(dx)
    return math.sqrt(dx * dx + dy * dy)


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, name, actual, expected):
        if actual == expected:
            self.passed += 1
        else:
            self.failed.append("%s: expected %r, got %r" % (name, expected, actual))


def parse_raw(path):
    """The raw file -> a dict of case title -> {server: {point id: value}}."""
    cases = {}
    current = None
    server = None
    for line in open(path):
        line = line.rstrip("\n")
        if line.startswith("=== CASE "):
            current = line[len("=== CASE "):]
            cases[current] = {}
            server = None
        elif current is None:
            continue
        elif line.startswith("    verdict:"):
            cases[current]["verdict"] = line.split(":", 1)[1].strip()
        elif line.startswith("    command:"):
            cases[current]["command"] = line.split(":", 1)[1].strip()
        elif line.startswith("    ") and line.strip().endswith(":"):
            server = line.split(":", 1)[0].strip()
            cases[current][server] = {}
        elif line.startswith("        ") and server:
            point_id, value = line.strip().split(":", 1)
            cases[current][server][int(point_id)] = value.strip()
    return cases


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                         "results", "2026-12-06"))
    args = ap.parse_args()

    raw_path = os.path.join(args.results_dir, "geo-near-legacy-raw.txt")
    doc_path = os.path.join(args.results_dir, "geo-near-legacy.md")
    for path in (raw_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    cases = parse_raw(raw_path)
    doc = open(doc_path).read()
    c = Checker()

    # -- the cases the record lists must all be in the raw output --
    for title in ("sphere_legacy_origin", "sphere_legacy_30_60",
                  "plane_legacy_origin", "plane_legacy_spherical_origin",
                  "sphere_geometry_origin"):
        c.check("the case %s is measured" % title, title in cases, True)
    c.check("every case has a verdict",
            sum(1 for case in cases.values() if "verdict" not in case), 0)

    # -- the radians value: recompute mongod's own formula, digit for digit --
    for title, near in (("sphere_legacy_origin", (0.0, 0.0)),
                        ("sphere_legacy_30_60", (30.0, 60.0))):
        case = cases.get(title, {})
        for server in ("mongo", "mongo9", "kdb"):
            values = case.get(server)
            if not values:
                c.check("the case %s answers on %s" % (title, server), False, True)
                continue
            wrong = []
            for point_id, value in sorted(values.items()):
                want = repr(radians_distance(POINTS[point_id][0],
                                             POINTS[point_id][1],
                                             near[0], near[1]))
                if value != want:
                    wrong.append((point_id, value, want))
            c.check("%s on %s follows mongod's formula" % (title, server),
                    wrong, [])

    # -- the planar value, in coordinate units --
    case = cases.get("plane_legacy_origin", {})
    for server in ("mongo", "mongo9", "kdb"):
        values = case.get(server)
        if not values:
            c.check("the planar case answers on %s" % server, False, True)
            continue
        wrong = []
        for point_id, value in sorted(values.items()):
            want = repr(planar_distance(POINTS[point_id][0], POINTS[point_id][1]))
            if value != want:
                wrong.append((point_id, value, want))
        c.check("the planar value on %s is in coordinate units" % server, wrong, [])

    # -- the metres value --
    case = cases.get("sphere_geometry_origin", {})
    for server in ("mongo", "mongo9", "kdb"):
        values = case.get(server)
        if not values:
            c.check("the geometry case answers on %s" % server, False, True)
            continue
        wrong = []
        for point_id, value in sorted(values.items()):
            want = repr(meters_distance(POINTS[point_id][0], POINTS[point_id][1]))
            if value != want:
                wrong.append((point_id, value, want))
        c.check("the metres value on %s" % server, wrong, [])

    # -- the multiplier is applied AFTER the unit conversion --
    for multiplier in (2.0, 0.5, 3.7, 0.001):
        title = "sphere_legacy_origin_multiplier_%s" % repr(multiplier)
        case = cases.get(title, {})
        for server in ("mongo", "mongo9", "kdb"):
            values = case.get(server)
            if not values:
                c.check("the multiplier case %s answers on %s" % (title, server),
                        False, True)
                continue
            wrong = []
            for point_id, value in sorted(values.items()):
                want = repr(radians_distance(POINTS[point_id][0],
                                             POINTS[point_id][1]) * multiplier)
                if value != want:
                    wrong.append((point_id, value, want))
            c.check("the multiplier %s on %s scales the radians value"
                    % (repr(multiplier), server), wrong, [])

    # -- the numbers the record quotes --
    c.check("the record's one-degree-apart distance",
            repr(ONE_DEGREE_APART) in doc, True)
    c.check("the record's identical-point distance",
            repr(IDENTICAL) in doc, True)
    c.check("the record's 45-degree diagonal",
            repr(DIAGONAL_45) in doc, True)
    c.check("the record's radius",
            "6378100" in doc or "6378.1" in doc, True)

    # -- the raw output's own verdicts: all three servers must agree --
    differing = sorted(title for title, case in cases.items()
                       if case.get("verdict") != "agree")
    c.check("no case differs between the servers", differing, [])

    if c.failed:
        print("FAILED %d of %d checks" % (len(c.failed), c.passed + len(c.failed)))
        for failure in c.failed:
            print("  %s" % failure)
        return 1
    print("all good: %d checks" % c.passed)
    return 0


if __name__ == "__main__":
    sys.exit(main())
