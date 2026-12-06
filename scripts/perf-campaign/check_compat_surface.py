#!/usr/bin/env python3
"""Check the compatibility record against the raw probe output.

The record is prose; the raw file is the measurement. This checker pulls the
numbers OUT OF THE RECORD and compares them with the numbers computed FROM
THE RAW FILE, so a headline that drifts from the measurement fails loudly
instead of being believed.

Usage:
  check_compat_surface.py [--raw RAW] [--record RECORD] [--facts]

  --facts   print the numbers computed from the raw file, then exit.
"""
from __future__ import annotations

import argparse
import re
import sys

BT = "\x60"
QUOTED = re.compile(BT + "([^" + BT + "]+)" + BT)
CMD_ROW_LABEL = "commands (" + BT + "listCommands" + BT + ")"

SECTION_MAP = {
    "aggregation stages": ["STAGES"],
    "query operators": ["OPERATORS"],
    "index options": ["INDEX OPTIONS"],
    "BSON types": ["BSON TYPES"],
    "read options": ["READ OPTIONS"],
    "write options": ["WRITE OPTIONS"],
    "geo queries, forms and order": ["GEO QUERIES", "GEO FORMS", "GEO NEAR ORDER"],
    "features": ["FEATURES"],
}


def parse_raw(text):
    facts = {"buckets": {}, "sections": {}}
    lines = text.split("\n")
    current = None
    for line in lines:
        if line.startswith("=== "):
            current = line[4:].split(" (")[0].strip()
            facts["sections"].setdefault(current, {"rows": 0, "diffs": 0})
            continue
        if current is None:
            continue
        if "DIFFERS" in line:
            facts["sections"][current]["rows"] += 1
            facts["sections"][current]["diffs"] += 1
        elif line.startswith("  ") and "mongod=" in line and "kryptondb=" in line:
            facts["sections"][current]["rows"] += 1

    m = re.search(r"=== COMMANDS mongod=(\d+) kryptondb=(\d+) missing=(\d+)", text)
    facts["cm"] = int(m.group(1))
    facts["ck"] = int(m.group(2))
    facts["missing"] = int(m.group(3))
    facts["missing_names"] = re.search(r"^  missing in kryptondb: (.*)$", text, re.M).group(1).split()
    facts["kdb_only"] = re.search(r"^  kryptondb only: (.*)$", text, re.M).group(1).split()

    m = re.search(r"=== MISSING COMMANDS BY CATEGORY \(disjoint buckets, sum=(\d+), missing=(\d+)\)", text)
    facts["bucket_sum"] = int(m.group(1))
    facts["bucket_missing"] = int(m.group(2))
    facts["sum_check_ok"] = "SUM_CHECK OK" in text

    in_buckets = False
    want_scope = False
    for line in lines:
        if line.startswith("=== MISSING COMMANDS BY CATEGORY"):
            in_buckets = True
            continue
        if not in_buckets:
            continue
        if line.startswith("  SUM_CHECK"):
            break
        if want_scope and line.startswith("      "):
            facts["scope_names"] = line.split()
            want_scope = False
            continue
        m = re.match(r"^  (.+?)\s{2,}(\d+)$", line)
        if m:
            name = m.group(1).strip()
            facts["buckets"][name] = int(m.group(2))
            if name.startswith("in scope"):
                want_scope = True

    facts["dispatch_summaries"] = {}
    for line in lines:
        m = re.match(r"^  SUMMARY (\S+)\s+(.*?)\s+(\d+): (.*)$", line)
        if m:
            names = m.group(4).split()
            if names == ["(none)"]:
                names = []
            facts["dispatch_summaries"][(m.group(1), m.group(2).strip())] = (int(m.group(3)), names)
    m = re.search(r"=== DISPATCH PROBE \((\d+) names in the diff\)", text)
    facts["dispatch_names"] = int(m.group(1)) if m else 0
    facts["alive"] = {}
    for label in ("mongod", "kryptondb"):
        m = re.search(r"^  " + label + r"\s+alive, version=(\S+)", text, re.M)
        facts["alive"][label] = m.group(1) if m else None
    m = re.search(r"=== REFERENCE mongod (\S+) fcv=(\S+)", text)
    facts["mongo_version"] = m.group(1) if m else None
    facts["mongo_fcv"] = m.group(2) if m else None
    m = re.search(r"=== REFERENCE kryptondb (\S+)", text)
    facts["kdb_version"] = m.group(1) if m else None
    return facts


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


def find_table(all_tables, header0, ncols=None):
    for t in all_tables:
        if t and t[0] and t[0][0] == header0 and (ncols is None or len(t[0]) == ncols):
            return t
    return None


def first_number(cell):
    m = re.search(r"\d+", cell)
    return int(m.group(0)) if m else None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--raw", default="scripts/perf-campaign/results/2026-12-06/compat-surface-raw.txt")
    ap.add_argument("--record", default="scripts/perf-campaign/results/2026-12-06/compat-surface.md")
    ap.add_argument("--facts", action="store_true")
    args = ap.parse_args()

    with open(args.raw) as fh:
        facts = parse_raw(fh.read())
    if args.facts:
        for key in sorted(facts):
            print("%-18s %s" % (key, facts[key]))
        return 0

    with open(args.record) as fh:
        record = fh.read()
    tabs = tables(record)
    checks = []

    def check(name, ok, detail=""):
        checks.append((name, bool(ok), detail))

    headline = find_table(tabs, "surface")
    check("the record has a headline table", headline is not None)
    if headline is not None:
        rows_by_label = {r[0]: r for r in headline[1:] if len(r) >= 4}
        cmd_row = rows_by_label.get(CMD_ROW_LABEL)
        if cmd_row:
            m = re.search(r"(\d+) vs (\d+)", cmd_row[1])
            check("the headline's command counts match the raw",
                  m is not None and int(m.group(1)) == facts["cm"] and int(m.group(2)) == facts["ck"],
                  "record=%s raw=%d/%d" % (cmd_row[1], facts["cm"], facts["ck"]))
            m = re.search(r"(\d+) missing", cmd_row[3])
            check("the headline's missing-command count matches the raw",
                  m is not None and int(m.group(1)) == facts["missing"],
                  "record=%s raw=%d" % (cmd_row[3], facts["missing"]))
        for label, sections in SECTION_MAP.items():
            row = rows_by_label.get(label)
            if not row:
                check("the headline has a row for " + label, False)
                continue
            rows = sum(facts["sections"].get(s, {"rows": 0})["rows"] for s in sections)
            diffs = sum(facts["sections"].get(s, {"diffs": 0})["diffs"] for s in sections)
            identical = rows - diffs
            check("headline rows match the raw: " + label, first_number(row[1]) == rows,
                  "record=%s raw=%d" % (row[1], rows))
            check("headline identical match the raw: " + label, first_number(row[2]) == identical,
                  "record=%s raw=%d" % (row[2], identical))
            check("headline differ match the raw: " + label, first_number(row[3]) == diffs,
                  "record=%s raw=%d" % (row[3], diffs))

    buckets = find_table(tabs, "count")
    check("the record has a bucket table", buckets is not None)
    if buckets:
        out_of_purpose = None
        in_scope = None
        for r in buckets[1:]:
            cell = r[0]
            if "out of purpose" in cell:
                out_of_purpose = first_number(cell)
                continue
            if "in scope" in cell:
                in_scope = first_number(cell)
                continue
            m = re.match(r"(\d+)", cell)
            if not m:
                continue
            count = int(m.group(1))
            name = re.sub(r"\s*\(.*", "", r[1]).strip()
            raw_name = None
            for key in facts["buckets"]:
                if key == name or key.startswith(name):
                    raw_name = key
                    break
            check("bucket count matches the raw: " + name,
                  raw_name is not None and facts["buckets"][raw_name] == count,
                  "record=%d raw=%s" % (count, facts["buckets"].get(raw_name)))
        raw_scope = facts["buckets"].get("in scope for a standalone server")
        check("the record's in-scope count matches the raw", in_scope == raw_scope,
              "record=%s raw=%s" % (in_scope, raw_scope))
        raw_out = sum(v for k, v in facts["buckets"].items() if not k.startswith("in scope"))
        check("the record's out-of-purpose count matches the raw", out_of_purpose == raw_out,
              "record=%s raw=%d" % (out_of_purpose, raw_out))

    scope_tbl = find_table(tabs, "command", 4)
    check("the record has an in-scope command table", scope_tbl is not None)
    if scope_tbl:
        names = []
        for r in scope_tbl[1:]:
            q = QUOTED.findall(r[0])
            if q:
                names.append(q[0])
        check("the in-scope command table matches the raw bucket",
              sorted(names) == sorted(facts.get("scope_names", [])),
              "record=%s raw=%s" % (names, facts.get("scope_names")))

    only_tbl = find_table(tabs, "command", 2)
    check("the record has a kryptondb-only command table", only_tbl is not None)
    if only_tbl:
        names = []
        for r in only_tbl[1:]:
            q = QUOTED.findall(r[0])
            if q:
                names.append(q[0])
        check("the kryptondb-only command table matches the raw",
              sorted(names) == sorted(facts["kdb_only"]),
              "record=%s raw=%s" % (names, facts["kdb_only"]))

    def claim(label):
        for line in record.split("\n"):
            if line.startswith("**") and label in line:
                m = re.match(r"^\*\*(.*?)\((\d+)\):\*\*\s*(.*)$", line)
                if m:
                    return int(m.group(2)), QUOTED.findall(m.group(3))
        return None, []

    raw_disp = facts["dispatch_summaries"].get(("kryptondb", "dispatched but NOT advertised"), (0, []))
    raw_adv = facts["dispatch_summaries"].get(("kryptondb", "advertised but NOT dispatched"), (0, []))
    c1, n1 = claim("Dispatched but not advertised")
    c2, n2 = claim("Advertised but not dispatched")
    check("the dispatched-but-not-advertised list matches the raw",
          c1 == raw_disp[0] and sorted(n1) == sorted(raw_disp[1]),
          "record=%s %s raw=%s %s" % (c1, n1, raw_disp[0], raw_disp[1]))
    check("the advertised-but-not-dispatched list matches the raw",
          c2 == raw_adv[0] and sorted(n2) == sorted(raw_adv[1]),
          "record=%s %s raw=%s %s" % (c2, n2, raw_adv[0], raw_adv[1]))

    m = re.search(r"reference server: mongod \*\*([\d.]+)\*\*, FCV \*\*([\d.]+)\*\*", record)
    check("the record's reference version matches the raw",
          m is not None and m.group(1) == facts["mongo_version"] and m.group(2) == facts["mongo_fcv"],
          "record=%s raw=%s fcv=%s" % (m.groups() if m else None, facts["mongo_version"], facts["mongo_fcv"]))

    check("the probe's SUM_CHECK is OK", facts["sum_check_ok"])
    check("the buckets add up to the missing count",
          facts["bucket_sum"] == facts["missing"] == facts["bucket_missing"],
          "sum=%s missing=%s" % (facts["bucket_sum"], facts["missing"]))
    check("both servers were alive at the end of the probe",
          bool(facts["alive"].get("mongod")) and bool(facts["alive"].get("kryptondb")),
          "mongod=%s kryptondb=%s" % (facts["alive"].get("mongod"), facts["alive"].get("kryptondb")))
    check("the dispatch probe covered every name in the diff",
          facts["dispatch_names"] == facts["missing"] + len(facts["kdb_only"]),
          "probe=%d diff=%d" % (facts["dispatch_names"], facts["missing"] + len(facts["kdb_only"])))

    failed = [c for c in checks if not c[1]]
    for name, ok, detail in checks:
        print("%-5s %s%s" % ("PASS" if ok else "FAIL", name, ("  [%s]" % detail) if detail and not ok else ""))
    print("%d checks, %d failed" % (len(checks), len(failed)))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
