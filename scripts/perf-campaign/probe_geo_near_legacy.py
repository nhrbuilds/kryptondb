#!/usr/bin/env python3
"""The legacy `$geoNear` distance: mongod 8.3.9's contract, measured.

The `$near`/`$nearSphere` record (results/2026-12-06/geo-near.md) measured
which operand each index type serves and in which unit. This probe measures
the ONE thing that record could not: the distance VALUE itself, digit for
digit, for every shape the stage can take.

The measurement says:

* a legacy coordinate pair measures in **radians** on a `2dsphere` index with
  `spherical: true`, and in **coordinate units** on a `2d` index without it;
* a legacy pair on a `2d` index WITH `spherical: true` measures in radians
  too -- the pair is projected onto the sphere first;
* a GeoJSON point on a `2dsphere` index measures in **metres**;
* the radius is mongod's equatorial one, `6378.1 * 1000` = 6378100 m;
* the radians value is the angle in METRES divided back by the radius, and
  that double rounding is what makes the last digits agree;
* `distanceMultiplier` scales the value the stage reports, AFTER the unit
  conversion -- not the metres the unit came from.

Every case runs against mongod 8.3.9, mongod 9.0.8 and KryptonDB.

Usage:
  probe_geo_near_legacy.py [--mongo-port 27099] [--mongo9-port 27100]
                            [--kryptondb-port 27199]
                            [--out <raw output file>]
"""
from __future__ import annotations

import argparse
import os
import sys

from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "geo_near_legacy_probe"

# The points every case measures, relative to the origin. The list is fixed
# (not random) so the record can quote it: the axis-aligned cases, the ones
# the backlog row names, and a spread of latitudes and longitudes.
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

# The multipliers the value is scaled by, to pin the ORDER of the scaling.
MULTIPLIERS = [1.0, 2.0, 0.5, 3.7, 0.001]


def build_cases():
    """The case list: (title, collection, $geoNear spec) triples."""
    cases = []
    # -- the legacy pair on a 2dsphere index: radians --
    for near in ([0.0, 0.0], [30.0, 60.0]):
        tag = "origin" if near == [0.0, 0.0] else "30_60"
        cases.append((
            "sphere_legacy_%s" % tag,
            "sphere",
            {"near": list(near), "key": "loc", "distanceField": "d",
             "spherical": True},
        ))
    # -- the legacy pair on a 2d index: coordinate units, and radians --
    cases.append((
        "plane_legacy_origin",
        "plane",
        {"near": [0.0, 0.0], "key": "loc", "distanceField": "d"},
    ))
    cases.append((
        "plane_legacy_spherical_origin",
        "plane",
        {"near": [0.0, 0.0], "key": "loc", "distanceField": "d",
         "spherical": True},
    ))
    # -- the GeoJSON point on a 2dsphere index: metres --
    cases.append((
        "sphere_geometry_origin",
        "sphere",
        {"near": {"type": "Point", "coordinates": [0.0, 0.0]}, "key": "loc",
         "distanceField": "d"},
    ))
    # -- the multiplier, and the order it is applied in --
    for multiplier in MULTIPLIERS:
        if multiplier == 1.0:
            continue
        cases.append((
            "sphere_legacy_origin_multiplier_%s" % repr(multiplier),
            "sphere",
            {"near": [0.0, 0.0], "key": "loc", "distanceField": "d",
             "spherical": True, "distanceMultiplier": multiplier},
        ))
    return cases


def setup(client):
    """The two collections: a 2dsphere one of GeoJSON points, a 2d one of pairs."""
    db = client[DB]
    db["sphere"].drop()
    db["sphere"].create_index([("loc", "2dsphere")])
    db["sphere"].insert_many([
        {"_id": i, "loc": {"type": "Point", "coordinates": [p[0], p[1]]}}
        for i, p in enumerate(POINTS)
    ])
    db["plane"].drop()
    db["plane"].create_index([("loc", "2d")])
    db["plane"].insert_many([
        {"_id": i, "loc": [p[0], p[1]]} for i, p in enumerate(POINTS)
    ])


def measure(client, collection, spec):
    """The distances the stage reports, by point id."""
    db = client[DB]
    try:
        cursor = db[collection].aggregate([{"$geoNear": spec}])
        return dict((doc["_id"], repr(doc["d"])) for doc in cursor)
    except OperationFailure as exc:
        return "err %d %s" % (exc.code, exc.details.get("errmsg", ""))


def version_of(client):
    """The server's version string, for the raw file's header."""
    return client.server_info().get("version", "?")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--mongo9-port", type=int, default=27100)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    servers = [
        ("mongo", args.mongo_port),
        ("mongo9", args.mongo9_port),
        ("kdb", args.kryptondb_port),
    ]
    clients = {}
    for name, port in servers:
        client = MongoClient(
            "mongodb://127.0.0.1:%d/?directConnection=true" % port,
            serverSelectionTimeoutMS=5000,
        )
        client.server_info()
        setup(client)
        clients[name] = client

    cases = build_cases()
    lines = []
    counts = {}
    for title, collection, spec in cases:
        measured = {}
        for name, _ in servers:
            measured[name] = measure(clients[name], collection, spec)
        # The verdict compares the two mongods and KryptonDB, case by case,
        # digit for digit: the distances are compared as the printed doubles.
        values = []
        for name, _ in servers:
            value = measured[name]
            values.append(value if isinstance(value, str) else "map")
        verdict = "agree" if all(
            measured[name] == measured["mongo"] for name, _ in servers
        ) else "differs"
        counts[verdict] = counts.get(verdict, 0) + 1
        lines.append("=== CASE %s" % title)
        lines.append("    verdict: %s" % verdict)
        lines.append("    command: %r" % (spec,))
        for name, _ in servers:
            value = measured[name]
            if isinstance(value, str):
                lines.append("    %-6s : %s" % (name, value))
            else:
                lines.append("    %-6s :" % name)
                for point_id in sorted(value):
                    lines.append("        %d: %s" % (point_id, value[point_id]))
        lines.append("")

    header = [
        "# reference: mongod %s" % version_of(clients["mongo"]),
        "# reference: mongod %s (9.0)" % version_of(clients["mongo9"]),
        "# kryptondb: port %d" % args.kryptondb_port,
        "# cases: %d" % len(cases),
    ]
    for verdict in sorted(counts):
        header.append("# %s: %d" % (verdict, counts[verdict]))
    header.append("")

    for client in clients.values():
        client.close()

    text = "\n".join(header) + "\n".join(lines) + "\n"
    if args.out:
        os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
        with open(args.out, "w") as handle:
            handle.write(text)
        print("# raw output written to %s" % args.out)
    else:
        print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
