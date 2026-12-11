#!/usr/bin/env python3
"""Sweep every abbreviation mongod can resolve, without a list of names.

The sweep is not built from any list of abbreviations: it is every string of
one to four letters over the Latin alphabet.  mongod resolves a zone
abbreviation or refuses it, so the answers alone say which abbreviations
exist.  Names longer than four letters are covered by the public lists
(the tz database and the published list of time zone abbreviations).
"""
from __future__ import annotations

import itertools
import json
import string
import sys
import time

from pymongo import MongoClient
from pymongo.errors import OperationFailure

URI = "mongodb://127.0.0.1:27017"
CLOCKS = ["2026-01-02T03:04:05", "2026-07-02T03:04:05", "2024-03-10T23:59:59"]


def offset_of(client, clock: str, name: str):
    """The offset in seconds mongod applies, or None if it refuses the name."""
    import calendar
    import time as _time
    wall = calendar.timegm(_time.strptime(clock, "%Y-%m-%dT%H:%M:%S")) * 1000
    pipeline = [{"$project": {"v": {"$toLong": {"$toDate": "%s %s" % (clock, name)}}}}]
    try:
        res = client["admin"].command(
            {"aggregate": "system.version", "pipeline": pipeline, "cursor": {}})
        batch = res.get("cursor", {}).get("firstBatch", [])
        if not batch:
            return None
        return (wall - batch[0]["v"]) // 1000
    except OperationFailure:
        return None


def main() -> int:
    client = MongoClient(URI, serverSelectionTimeoutMS=5000)
    client.admin.command("ping")
    version = client.server_info()["version"]
    print("mongod %s" % version, file=sys.stderr)

    letters = string.ascii_lowercase
    names = []
    for length in (1, 2, 3, 4):
        names.extend("".join(combo) for combo in itertools.product(letters, repeat=length))
    print("probing %d names" % len(names), file=sys.stderr)

    accepted = {}
    started = time.time()
    for index, name in enumerate(names):
        offset = offset_of(client, CLOCKS[0], name)
        if offset is not None:
            accepted[name] = offset
        if index % 50000 == 0 and index:
            print("  %d probed, %d accepted, %.0fs" % (index, len(accepted), time.time() - started),
                  file=sys.stderr)
    print("  done: %d probed, %d accepted, %.0fs" % (len(names), len(accepted), time.time() - started),
          file=sys.stderr)

    # Confirm each answer on two more dates and through $dateFromString.
    confirmed = []
    for name, offset in sorted(accepted.items()):
        others = [offset_of(client, clock, name) for clock in CLOCKS[1:]]
        legacy = None
        try:
            res = client["admin"].command({
                "aggregate": "system.version",
                "pipeline": [{"$project": {"v": {"$toLong": {"$dateFromString": {
                    "dateString": "%s %s" % (CLOCKS[0], name)}}}}}],
                "cursor": {}})
            batch = res.get("cursor", {}).get("firstBatch", [])
            legacy = batch[0]["v"] if batch else None
        except OperationFailure as exc:
            legacy = "ERR %s" % str(exc).split("'")[1] if "'" in str(exc) else "ERR"
        expected = offset_of(client, CLOCKS[0], name)
        confirmed.append({
            "abbrev": name,
            "offset_seconds": offset,
            "stable": all(o == offset for o in others),
            "legacy_value_ms": legacy,
        })
        print("%-5s %+7d stable=%s legacy=%s" % (name, offset, confirmed[-1]["stable"], legacy), flush=True)

    with open(sys.argv[1], "w", encoding="utf-8") as fh:
        for record in confirmed:
            fh.write(json.dumps(record) + "\n")
    print("accepted %d of %d probed names" % (len(accepted), len(names)), file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
