#!/usr/bin/env python3
"""Check the IDL field strictness record against the raw probe output.

The record is prose; the raw file is the measurement. This checker pulls the
numbers OUT OF THE RECORD and compares them with the numbers computed FROM
THE RAW FILE, so a headline that drifts from the measurement fails loudly
instead of being believed.

Usage:
  check_idl_strictness.py [--raw RAW] [--record RECORD] [--facts]
"""
from __future__ import annotations

import argparse
import re
import sys


def parse_raw(text):
    facts = {"servers": {}}
    server = None
    for line in text.split("\n"):
        if line.startswith("=== SERVER "):
            server = line[len("=== SERVER "):].strip()
            facts["servers"].setdefault(server, {"rows": {}, "totals": {}})
            continue
        if server is None:
            continue
        m = re.match(r"^\s+(\S+)\s+(\S+)\s+verdict=(.*)$", line)
        if m:
            facts["servers"][server]["rows"][(m.group(1), m.group(2))] = m.group(3).strip()
            continue
        m = re.match(r"^\s+TOTAL refused=(\d+) accepted=(\d+) other=(\d+)$", line)
        if m:
            facts["servers"][server]["totals"] = {
                "refused": int(m.group(1)),
                "accepted": int(m.group(2)),
                "other": int(m.group(3)),
            }
    m = re.search(r"^# commands=(\d+) fields=(\d+)$", text, re.M)
    facts["commands"] = int(m.group(1)) if m else 0
    facts["fields"] = int(m.group(2)) if m else 0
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
                    default="scripts/perf-campaign/results/2026-12-12/idl-field-strictness-raw.txt")
    ap.add_argument("--record",
                    default="scripts/perf-campaign/results/2026-12-12/idl-field-strictness.md")
    ap.add_argument("--facts", action="store_true")
    args = ap.parse_args()

    with open(args.raw) as fh:
        facts = parse_raw(fh.read())
    if args.facts:
        print("commands", facts["commands"], "fields", facts["fields"])
        for server in sorted(facts["servers"]):
            print(server, facts["servers"][server]["totals"])
        return 0

    with open(args.record) as fh:
        record = fh.read()

    checks = []

    def check(name, ok, detail=""):
        checks.append((name, bool(ok), detail))

    m = re.search(r"^\| commands \| (\d+) \|$", record, re.M)
    check("the record has a headline table", m is not None)
    if m:
        check("the command count in the record matches the raw",
              int(m.group(1)) == facts["commands"],
              "record=%s raw=%d" % (m.group(1), facts["commands"]))
    m = re.search(r"^\| fields \| (\d+) \|$", record, re.M)
    if m:
        check("the field count in the record matches the raw",
              int(m.group(1)) == facts["fields"],
              "record=%s raw=%d" % (m.group(1), facts["fields"]))

    totals = None
    for t in tables(record):
        if t and t[0] and t[0][0] == "server":
            totals = t
            break
    check("the record has a totals table", totals is not None)
    if totals is not None:
        for row in totals[1:]:
            if all(set(cell) <= set("-: ") for cell in row):
                continue
            server = row[0]
            raw = facts["servers"].get(raw_label(server), {}).get("totals", {})
            for index, key in enumerate(("refused", "accepted", "other")):
                cell = row[1 + index] if len(row) > 1 + index else ""
                check("the record matches the raw: %s / %s" % (server, key),
                      cell == str(raw.get(key)),
                      "record=%s raw=%s" % (cell, raw.get(key)))

    per_command = None
    for t in tables(record):
        if t and t[0] and t[0][0] == "command":
            per_command = t
            break
    check("the record has a per-command table", per_command is not None)
    if per_command is not None:
        servers = per_command[0][1:]
        for row in per_command[1:]:
            if all(set(cell) <= set("-: ") for cell in row):
                continue
            command = row[0]
            for index, server in enumerate(servers):
                cell = row[1 + index] if len(row) > 1 + index else ""
                rows = facts["servers"].get(raw_label(server), {}).get("rows", {})
                count = sum(1 for (cmd, _f), verdict in rows.items()
                            if cmd == command and verdict == "refused")
                check("the record matches the raw: %s / %s" % (command, server),
                      cell == str(count),
                      "record=%s raw=%d" % (cell, count))

    failed = [c for c in checks if not c[1]]
    for name, ok, detail in checks:
        print("%-5s %s%s" % ("PASS" if ok else "FAIL", name,
                              ("  [%s]" % detail) if detail and not ok else ""))
    print("%d checks, %d failed" % (len(checks), len(failed)))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
