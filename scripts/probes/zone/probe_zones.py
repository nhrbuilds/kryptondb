#!/usr/bin/env python3
"""Ask the live mongod what offset it applies to each candidate abbreviation.

The candidate universe is public: the abbreviations the system tz database
uses (zdump -v over every zone file) plus the military single letters.  For
each candidate we hand mongod a local wall clock and read back the instant it
resolved, so the offset in seconds falls out exactly.
"""
from __future__ import annotations

import calendar
import json
import sys
import time

from pymongo import MongoClient
from pymongo.errors import OperationFailure

URI = "mongodb://127.0.0.1:27017"
PROBE_DATES = ["2026-01-02T03:04:05", "2026-07-02T03:04:05", "2024-03-10T23:59:59"]


def wall_ms(clock: str) -> int:
    return calendar.timegm(time.strptime(clock, "%Y-%m-%dT%H:%M:%S")) * 1000


def ask(client, operator: str, text: str):
    """The instant mongod resolves, in milliseconds, or the refusal."""
    pipeline = [{"$project": {"v": {"$toLong": {operator: text}}}}]
    try:
        res = client["admin"].command(
            {"aggregate": "system.version", "pipeline": pipeline, "cursor": {}}
        )
        batch = res.get("cursor", {}).get("firstBatch", [])
        if not batch:
            return None, "no document"
        return batch[0]["v"], None
    except OperationFailure as exc:
        return None, str(exc)


def main() -> int:
    candidates = []
    seen = set()
    for raw in open(sys.argv[1], encoding="utf-8"):
        name = raw.strip()
        if not name:
            continue
        for variant in (name.lower(), name):
            if variant not in seen:
                seen.add(variant)
                candidates.append(variant)

    client = MongoClient(URI, serverSelectionTimeoutMS=5000)
    client.admin.command("ping")
    version = client.server_info()["version"]

    out = []
    for name in candidates:
        record = {"abbrev": name, "probes": []}
        for clock in PROBE_DATES:
            value, error = ask(client, "$toDate", "%s %s" % (clock, name))
            probe = {"clock": clock, "value_ms": value, "error": error}
            if value is not None:
                probe["offset_seconds"] = (wall_ms(clock) - value) // 1000
            record["probes"].append(probe)
        legacy_value, legacy_error = ask(client, "$dateFromString", "2026-01-02T03:04:05 %s" % name)
        record["legacy_value_ms"] = legacy_value
        record["legacy_error"] = legacy_error
        record["accepted"] = record["probes"][0]["value_ms"] is not None
        record["offset_seconds"] = record["probes"][0].get("offset_seconds")
        record["stable"] = len({p.get("offset_seconds") for p in record["probes"]}) == 1
        record["legacy_agrees"] = (
            legacy_value == record["probes"][0]["value_ms"]
            if record["accepted"]
            else legacy_error is not None
        )
        out.append(record)

    with open(sys.argv[2], "w", encoding="utf-8") as fh:
        for record in out:
            fh.write(json.dumps(record) + "\n")

    accepted = [r for r in out if r["accepted"]]
    for record in accepted:
        print("%-6s %+8d s  stable=%s legacy=%s" % (
            record["abbrev"], record["offset_seconds"], record["stable"], record["legacy_agrees"]))
    print("mongod %s: probed %d candidates, %d accepted" % (version, len(out), len(accepted)))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
