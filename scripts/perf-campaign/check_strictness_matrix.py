#!/usr/bin/env python3
"""Check the strictness-matrix record against its own raw output.

The record (results/2026-12-06/strictness-matrix.md) quotes numbers. This
script re-derives every one of them from the raw probe output and the
machine-readable table, and fails if any of them has drifted. Nothing here
trusts the record: the record is the thing being checked.

Usage:
  check_strictness_matrix.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sys


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, name, actual, expected):
        if actual == expected:
            self.passed += 1
        else:
            self.failed.append("%s: expected %r, record says %r" % (name, expected, actual))


def parse_raw(path):
    """The raw file -> {section: {row: (mongod_state, kdb_state)}}."""
    sections = {}
    current = None
    row_re = re.compile(r"^  (.+?)\s+mongod=(\S+)\s+kryptondb=(\S+)\s*(<-- DIFFERS)?$")
    for line in open(path):
        line = line.rstrip("\n")
        if line.startswith("=== "):
            current = line[4:].strip()
            sections.setdefault(current, {})
            continue
        m = row_re.match(line)
        if m and current:
            sections[current][m.group(1).strip()] = (m.group(2), m.group(3))
    return sections


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                         "results", "2026-12-06"))
    args = ap.parse_args()

    raw_path = os.path.join(args.results_dir, "strictness-matrix-raw.txt")
    json_path = os.path.join(args.results_dir, "strictness-matrix.json")
    doc_path = os.path.join(args.results_dir, "strictness-matrix.md")
    for path in (raw_path, json_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    raw = parse_raw(raw_path)
    with open(json_path) as handle:
        table = json.load(handle)
    doc = open(doc_path).read()

    c = Checker()

    # -- the reference versions the record names --
    c.check("reference mongod version in raw",
            "=== REFERENCE mongod 8.3.9" in open(raw_path).read(), True)

    # -- the headline counts, re-derived from the raw rows --
    cmd_rows = {}
    for section, rows in raw.items():
        if section.startswith("COMMAND "):
            cmd_rows[section[len("COMMAND "):]] = rows

    categories = {}
    for rows in cmd_rows.values():
        for mongod, kdb in rows.values():
            categories[(mongod, kdb)] = categories.get((mongod, kdb), 0) + 1

    looser = sum(v for k, v in categories.items()
                 if k[0] in ("unknown-field", "known-refused") and k[1] == "accepted")
    unknown_accepted = categories.get(("unknown-field", "accepted"), 0)
    accepted_refused = sum(v for k, v in categories.items()
                           if k[0] == "accepted" and k[1] != "accepted")
    both_refused = categories.get(("known-refused", "known-refused"), 0)
    both_accepted = categories.get(("accepted", "accepted"), 0)
    unknown_refused = categories.get(("unknown-field", "known-refused"), 0)
    # Both refuse with the IDL form: the closed set.
    idl_closed = categories.get(("unknown-field", "unknown-field"), 0)

    c.check("looser pairs (mongod refuses, kdb accepts)", looser, 165)
    c.check("unknown-field refusals accepted by kdb", unknown_accepted, 2)
    c.check("mongod accepts, kdb refuses", accepted_refused, 90)
    c.check("both refuse the same way", both_refused, 358)
    c.check("both accept", both_accepted, 429)
    c.check("both refuse with the IDL form (the closed set)", idl_closed, 1367)
    c.check("mongod unknown-field, kdb refuses for another reason", unknown_refused, 73)
    c.check("every pair is in exactly one category",
            sum(categories.values()), sum(len(r) for r in cmd_rows.values()))
    c.check("looser + not-looser == total pairs",
            looser + accepted_refused + both_refused + both_accepted + unknown_refused
            + idl_closed,
            sum(len(r) for r in cmd_rows.values()))

    # -- the per-command table in the record --
    c.check("commands in the table", len(table), 34)
    c.check("candidate fields per command",
            sorted({len(v["fields"]) for v in table.values()}), [73])
    c.check("command rows in the raw file", len(cmd_rows), 34)

    # -- the IDL type names the record lists --
    measured = sorted(c for c, v in table.items() if v["idl_type"])
    c.check("IDL type names measured", len(measured), 24)
    c.check("find IDL type name", table["find"]["idl_type"], "FindCommandRequest")
    c.check("distinct IDL type name", table["distinct"]["idl_type"], "distinctCommandRequest")
    c.check("dbCheck IDL type name is empty", table["dbCheck"]["idl_type"], "")
    c.check("not measured", len([c for c, v in table.items() if v["idl_type"] is None]), 9)

    # -- the number the record's own table sums to --
    total_unknown = sum(1 for rows in cmd_rows.values()
                         for mongod, _kdb in rows.values() if mongod == "unknown-field")
    c.check("total unknown-field refusals", total_unknown, 1442)
    c.check("total pairs", sum(len(r) for r in cmd_rows.values()), 2482)

    # -- every number the record quotes must appear in it --
    for number in ("165", "163", "158", "1,367", "2", "90", "431",
                   "1,442", "2,482", "3,650", "358", "73", "429"):
        c.check("record quotes %s" % number, number in doc, True)

    # -- the raw file must be the one the record describes --
    c.check("raw file line count",
            len(open(raw_path).read().splitlines()), 3650)

    # -- the query-settings family must be in the table, with its own
    #    refusal shape, and the record must quote the measured codes -----
    for command in ("find", "aggregate", "distinct"):
        row = table.get(command, {}).get("fields", {}).get("querySettings")
        if row is None:
            c.check("querySettings is in the table for %s" % command, False, True)
            continue
        c.check("mongod refuses querySettings on %s" % command,
                row["mongod"] != "accepted", True)
        c.check("kryptondb accepts querySettings on %s" % command,
                row["kryptondb"], "accepted")
    c.check("querySettings on find carries mongod's 7923000",
            table["find"]["fields"]["querySettings"]["mongod_code"], 7923000)
    c.check("querySettings on aggregate carries mongod's 7708001",
            table["aggregate"]["fields"]["querySettings"]["mongod_code"], 7708001)
    c.check("queryKnobs on find is refused in the 40415 IDL form",
            table["find"]["fields"]["queryKnobs"]["mongod_code"], 40415)
    for code in ("7923000", "7708001"):
        c.check("record quotes the measured querySettings code %s" % code,
                code in doc, True)

    print("checks passed: %d" % c.passed)
    if c.failed:
        for line in c.failed:
            print("FAILED  %s" % line)
        return 1
    print("FAILED  0")
    return 0


if __name__ == "__main__":
    sys.exit(main())
