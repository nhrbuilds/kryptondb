#!/usr/bin/env python3
"""Differential check: every abbreviation in the new table, on mongod and on KryptonDB."""
from __future__ import annotations

import json
import os
import subprocess

from pymongo import MongoClient
from pymongo.errors import OperationFailure

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, "..", "..", ".."))
BINARY = os.path.join(REPO, "target", "debug", "kdb_probe")
CLOCKS = ["2026-01-02T03:04:05", "2026-07-02T03:04:05", "2024-03-10T23:59:59"]
client = MongoClient("mongodb://127.0.0.1:27017")


def mongod_ms(text):
    pipeline = [{"$project": {"v": {"$toLong": {"$toDate": text}}}}]
    try:
        res = client["admin"].command(
            {"aggregate": "system.version", "pipeline": pipeline, "cursor": {}})
        batch = res.get("cursor", {}).get("firstBatch", [])
        return batch[0]["v"] if batch else None
    except OperationFailure:
        return None


def main():
    table = json.load(open("%s/zone_table.json" % HERE, encoding="utf-8"))
    names = sorted(table)

    cases = []
    for name in names:
        for clock in CLOCKS:
            for text in ("%s %s" % (clock, name), "%s (%s)" % (clock, name)):
                cases.append((name, text))

    stdin = "".join("%s\t%s\n" % (name, text) for name, text in cases)
    proc = subprocess.run([BINARY], input=stdin, capture_output=True, text=True, check=True)
    kdb = {}
    for line in proc.stdout.splitlines():
        record = json.loads(line)
        kdb[record["text"]] = record

    mismatched = []
    compared = 0
    for name, text in cases:
        want = mongod_ms(text)
        got = kdb[text].get("value_ms")
        if want is None:
            mismatched.append((name, text, "mongod refused", got))
            continue
        compared += 1
        if got != want:
            mismatched.append((name, text, want, got))
    print("abbreviations in the table: %d" % len(names))
    print("date strings compared (3 clocks x 2 forms): %d" % compared)
    disagree = len({m[0] for m in mismatched})
    print("KryptonDB agrees with mongod on: %d of %d abbreviations"
          % (len(names) - disagree, len(names)))
    for name, text, want, got in mismatched[:20]:
        print("  MISMATCH %-6s %-34s mongod %s, KryptonDB %s" % (name, text, want, got))
    print("disagreements: %d" % len(mismatched))
    return 1 if mismatched else 0


if __name__ == "__main__":
    raise SystemExit(main())
