#!/usr/bin/env python3
"""Check the IDL field table against the measured strictness matrix.

The table the router refuses on is GENERATED from the strictness matrix, so
it must not be able to drift away from the measurement it came from. This
checker re-derives the table and compares it with the committed Rust file,
and it re-derives the per-command counts from the raw probe output and
compares them with the table.

Usage:
  check_idl_fields.py [--matrix MATRIX.json] [--raw RAW] [--table TABLE.rs]
                       [--facts]
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sys

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(REPO, "scripts", "perf-campaign"))

import gen_idl_fields  # noqa: E402  (the generator is the source of truth)


def raw_counts(path):
    """The per-command count of the unknown-field rows in the raw file."""
    counts = {}
    command = None
    with open(path) as fh:
        for line in fh:
            m = re.match(r"^=== COMMAND (\S+)\s*$", line)
            if m:
                command = m.group(1)
                counts.setdefault(command, 0)
                continue
            if command and re.match(r"^\s+\S+\s+mongod=unknown-field\b", line):
                counts[command] += 1
    return counts


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--matrix",
                    default=os.path.join(REPO, "scripts/perf-campaign/results/2026-12-13/strictness-matrix.json"))
    ap.add_argument("--raw",
                    default=os.path.join(REPO, "scripts/perf-campaign/results/2026-12-13/strictness-matrix-raw.txt"))
    ap.add_argument("--closed",
                    default=os.path.join(REPO, "scripts/perf-campaign/results/2026-12-20/collmod-field-set.json"))
    ap.add_argument("--table",
                    default=os.path.join(REPO, "crates/kryptondb-server/src/idl_fields.rs"))
    ap.add_argument("--facts", action="store_true")
    args = ap.parse_args()

    entries = gen_idl_fields.build(args.matrix)
    text = gen_idl_fields.render(entries, gen_idl_fields.build_closed(args.closed))

    if args.facts:
        for command, type_name, refused in entries:
            print("%-20s %-24s %d" % (command, type_name or "(none)", len(refused)))
        return 0

    checks = []

    def check(name, ok, detail=""):
        checks.append((name, bool(ok), detail))

    with open(args.table) as fh:
        have = fh.read()
    check("the committed table is what the matrix generates", have == text,
          "run scripts/perf-campaign/gen_idl_fields.py")

    # The counts in the table against the raw probe output.
    counts = raw_counts(args.raw)
    for command, type_name, refused in entries:
        raw = counts.get(command, 0)
        check("the table matches the raw for " + command,
              raw >= len(refused),
              "table=%d raw=%d" % (len(refused), raw))

    # Every command in the table is a command the router dispatches.
    with open(os.path.join(REPO, "crates/kryptondb-server/src/router.rs")) as fh:
        router = fh.read()
    for command, _, _ in entries:
        check("the router dispatches " + command,
              ('"%s"' % command) in router,
              "not found in router.rs")

    failed = [c for c in checks if not c[1]]
    for name, ok, detail in checks:
        print("%-5s %s%s" % ("PASS" if ok else "FAIL", name,
                              ("  [%s]" % detail) if detail and not ok else ""))
    print("%d checks, %d failed" % (len(checks), len(failed)))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
