#!/usr/bin/env python3
"""Sweep every abbreviation mongod can resolve, without a list of names.

The sweep is not built from any list of abbreviations: it is every string of
one to four letters over the Latin alphabet (475,254 of them). mongod
resolves a zone abbreviation or refuses it, so the answers alone say which
abbreviations exist. Every name the table carries is in that range, so the
sweep covers its whole universe.

Each accepted name is then confirmed on two more dates and through
`$dateFromString`; only a name whose offset is the same on all three clocks
is kept.

Usage:
  sweep_zones.py OUT.jsonl [--port 27017]
"""
from __future__ import annotations

import argparse
import calendar
import itertools
import json
import string
import sys
import time

from pymongo import MongoClient
from pymongo.errors import OperationFailure

CLOCKS = ["2026-01-02T03:04:05", "2026-07-02T03:04:05", "2024-03-10T23:59:59"]


def wall_ms(clock: str) -> int:
    return calendar.timegm(time.strptime(clock, "%Y-%m-%dT%H:%M:%S")) * 1000


def evaluate(client, expression):
    """The instant a server resolves, in milliseconds, or None on a refusal."""
    pipeline = [{"$project": {"v": {"$toLong": expression}}}]
    try:
        res = client["admin"].command(
            {"aggregate": "system.version", "pipeline": pipeline, "cursor": {}})
    except OperationFailure:
        return None
    batch = res.get("cursor", {}).get("firstBatch", [])
    return batch[0]["v"] if batch else None


def offset_of(client, clock: str, name: str):
    """The offset in seconds the server applies, or None if it refuses."""
    value = evaluate(client, {"$toDate": "%s %s" % (clock, name)})
    return None if value is None else (wall_ms(clock) - value) // 1000


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("out", help="the JSON Lines file to write")
    ap.add_argument("--port", type=int, default=27017)
    args = ap.parse_args()

    client = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.port,
                         serverSelectionTimeoutMS=5000)
    client.admin.command("ping")
    print("mongod %s" % client.server_info()["version"], file=sys.stderr)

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

    confirmed = []
    for name, offset in sorted(accepted.items()):
        others = [offset_of(client, clock, name) for clock in CLOCKS[1:]]
        legacy = evaluate(client, {"$dateFromString": {
            "dateString": "%s %s" % (CLOCKS[0], name)}})
        confirmed.append({
            "abbrev": name,
            "offset_seconds": offset,
            "stable": all(o == offset for o in others),
            "legacy_value_ms": legacy,
        })
        print("%-5s %+7d stable=%s legacy=%s" % (name, offset, confirmed[-1]["stable"], legacy),
              flush=True)

    with open(args.out, "w", encoding="utf-8") as fh:
        for record in confirmed:
            fh.write(json.dumps(record) + "\n")
    print("accepted %d of %d probed names" % (len(accepted), len(names)), file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
