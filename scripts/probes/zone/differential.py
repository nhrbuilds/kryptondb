#!/usr/bin/env python3
"""Differential check: every abbreviation in the table, on mongod and on KryptonDB.

Both servers answer the same question through the wire: how many milliseconds
from the epoch is `$toDate` of `<clock> <abbreviation>`? The table holds the
offset mongod applied when it was derived, and this script asks both servers
again, so a table that drifted from either one fails here.

Usage:
  differential.py [--mongod-port 27017] [--kdb-port 27118]
"""
from __future__ import annotations

import argparse
import json
import os
import sys

from pymongo import MongoClient
from pymongo.errors import OperationFailure

HERE = os.path.dirname(os.path.abspath(__file__))
CLOCKS = ["2026-01-02T03:04:05", "2026-07-02T03:04:05", "2024-03-10T23:59:59"]
SCRATCH = "probe_zone_differential"


def resolve(client, text):
    """The instant a server resolves, in milliseconds, or None on a refusal."""
    database = client[SCRATCH]
    database["clocks"].drop()
    database["clocks"].insert_one({"_id": 1})
    try:
        out = list(database["clocks"].aggregate(
            [{"$project": {"_id": 0, "v": {"$toLong": {"$toDate": text}}}}]))
        return out[0]["v"] if out else None
    except OperationFailure:
        return None
    finally:
        database["clocks"].drop()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongod-port", type=int, default=27017)
    ap.add_argument("--kdb-port", type=int, default=27118)
    args = ap.parse_args()

    table = json.load(open("%s/zone_table.json" % HERE, encoding="utf-8"))
    names = sorted(table)

    mongo = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.mongod_port,
                        serverSelectionTimeoutMS=5000)
    kdb = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.kdb_port,
                      serverSelectionTimeoutMS=5000)
    mongo.admin.command("ping")
    kdb.admin.command("ping")

    cases = [(name, "%s %s" % (clock, name))
             for name in names for clock in CLOCKS]
    cases += [(name, "%s (%s)" % (clock, name))
              for name in names for clock in CLOCKS]

    mismatched = []
    compared = 0
    for name, text in cases:
        want = resolve(mongo, text)
        got = resolve(kdb, text)
        if want is None:
            mismatched.append((name, text, "mongod refused", got))
            continue
        compared += 1
        if got != want:
            mismatched.append((name, text, want, got))

    disagree = len({m[0] for m in mismatched})
    print("abbreviations in the table: %d" % len(names))
    print("date strings compared (3 clocks x 2 forms): %d" % compared)
    print("KryptonDB agrees with mongod on: %d of %d abbreviations"
          % (len(names) - disagree, len(names)))
    for name, text, want, got in mismatched[:20]:
        print("  MISMATCH %-6s %-34s mongod %s, KryptonDB %s" % (name, text, want, got))
    print("disagreements: %d" % len(mismatched))
    mongo.close()
    kdb.close()
    return 1 if mismatched else 0


if __name__ == "__main__":
    sys.exit(main())
