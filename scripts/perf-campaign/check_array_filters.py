#!/usr/bin/env python3
"""Check the arrayFilters record against the raw probe output.

The record is prose; the raw file is the measurement. This checker pulls the
verdicts OUT OF THE RECORD and compares them with the verdicts computed
FROM THE RAW FILE, so a headline that drifts from the measurement fails
loudly instead of being believed.

Usage:
  check_array_filters.py [--raw RAW] [--record RECORD] [--facts]
"""
from __future__ import annotations

import argparse
import re
import sys


def parse_raw(text):
    facts = {}
    server = None
    for line in text.split("\n"):
        if line.startswith("=== SERVER "):
            server = line[len("=== SERVER "):].strip()
            facts.setdefault(server, {})
            continue
        m = re.match(r"^\s+(\S+)\s+verdict=(.*)$", line)
        if m and server:
            facts[server][m.group(1)] = m.group(2).strip()
    return facts


def raw_label(cell):
    """The raw capture's own label for a record's answer column."""
    lowered = cell.lower()
    if lowered.startswith("kryptondb"):
        return "kryptondb"
    if lowered.startswith("mongod"):
        return "mongod"
    return cell


def tables(text):
    out = []
    cur = []
    for line in text.split("\n"):
        if line.startswith("|"):
            cur.append([c.strip() for c in line.strip().strip("|").split("|")])
        elif cur:
            out.append(cur)
            cur = []
    if cur:
        out.append(cur)
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--raw",
                    default="scripts/perf-campaign/results/2026-12-12/array-filters-raw.txt")
    ap.add_argument("--record",
                    default="scripts/perf-campaign/results/2026-12-12/array-filters.md")
    ap.add_argument("--facts", action="store_true")
    args = ap.parse_args()

    with open(args.raw) as fh:
        facts = parse_raw(fh.read())
    if args.facts:
        for server in sorted(facts):
            print(server, facts[server])
        return 0

    with open(args.record) as fh:
        record = fh.read()

    checks = []

    def check(name, ok, detail=""):
        checks.append((name, bool(ok), detail))

    table = None
    for t in tables(record):
        if t and t[0] and t[0][0] == "case":
            table = t
            break
    check("the record has a verdict table", table is not None)
    if table is not None:
        header = table[0]
        servers = header[1:]
        for row in table[1:]:
            if all(set(cell) <= set("-: ") for cell in row):
                # the markdown separator row
                continue
            case = row[0]
            for index, server in enumerate(servers):
                cell = row[1 + index] if len(row) > 1 + index else ""
                raw = facts.get(raw_label(server), {}).get(case)
                check("the record matches the raw: %s / %s" % (case, server),
                      raw is not None and cell == raw,
                      "record=%s raw=%s" % (cell, raw))
    check("the raw file carries every server",
          set(facts) == {"mongod", "kryptondb"},
          "servers=%s" % sorted(facts))

    failed = [c for c in checks if not c[1]]
    for name, ok, detail in checks:
        print("%-5s %s%s" % ("PASS" if ok else "FAIL", name,
                              ("  [%s]" % detail) if detail and not ok else ""))
    print("%d checks, %d failed" % (len(checks), len(failed)))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
