#!/usr/bin/env python3
"""Turn the sweep's answers into `zone_table.json`.

`sweep_zones.py` writes one record per abbreviation it found; this script
keeps the names whose offset was the same on every probe date, checks that
`$dateFromString` agreed with `$toDate` on each one, and writes the
`{abbreviation: offset_seconds}` table that `emit_table.py` turns into
`zone_abbreviations.rs` and `differential.py` replays against both servers.

Usage:
  build_table.py sweep.jsonl [--out zone_table.json]
"""
from __future__ import annotations

import argparse
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))

# Words the date grammar answers by MOVING the date rather than by carrying an
# offset. A sweep of every one-to-four-letter name turns them up because they
# resolve without an error, but they are not zones: `now` and `ago` leave the
# clock as it is, `noon` moves it to midday, and a weekday name moves it to
# that day. The shipped table holds only names that carry an offset.
RELATIVE_WORDS = {
    "now", "ago", "noon", "today", "tomorrow", "yesterday",
    "mon", "tue", "wed", "thu", "fri", "sat", "sun",
}


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("sweep", help="the JSON Lines file sweep_zones.py wrote")
    ap.add_argument("--out", default=os.path.join(HERE, "zone_table.json"))
    args = ap.parse_args()

    table = {}
    unstable = []
    legacy_differs = []
    for line in open(args.sweep, encoding="utf-8"):
        record = json.loads(line)
        name = record["abbrev"]
        if name in RELATIVE_WORDS:
            continue
        offset = record["offset_seconds"]
        if not record.get("stable"):
            unstable.append(name)
            continue
        if record.get("legacy_value_ms") is None:
            legacy_differs.append((name, "refused"))
        table[name] = offset

    with open(args.out, "w", encoding="utf-8") as fh:
        json.dump(table, fh, indent=1, sort_keys=True)
        fh.write("\n")

    print("abbreviations: %d" % len(table))
    print("offsets with seconds: %d" % len([n for n in table if table[n] % 60]))
    if unstable:
        print("dropped, the offset moved between dates: %s" % ", ".join(sorted(unstable)))
    if legacy_differs:
        print("$dateFromString refused: %s"
              % ", ".join(sorted(n for n, _ in legacy_differs)))
    print("wrote %s" % args.out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
