#!/usr/bin/env python3
"""Check the expression-failure record against its own raw output.

The record (results/2026-12-06/expression-errors.md) quotes the number of
cases, how many agree, the shape mongod uses for each kind of failure, the
number of operators mongod folds at optimize time, and the operators whose
own wording still differs. This script re-derives every one of those
numbers from the raw probe output -- and from the source of the server --
and fails if any of them has drifted.

Usage:
  check_expression_errors.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import os
import re
import sys

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
RUST_SOURCE = os.path.join(
    REPO, "crates", "kryptondb-server", "src", "commands", "expr_errors.rs"
)


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, name, actual, expected):
        if actual == expected:
            self.passed += 1
        else:
            self.failed.append("%s: expected %r, raw says %r" % (name, expected, actual))


def parse_raw(path):
    """The raw file -> (cases, fold cases).

    A case is (title, {label: (code, message)}, verdict); a fold case is
    (operator, {label: (shape, code, message)}).
    """
    cases = []
    folds = []
    current = None
    kind = None
    for line in open(path):
        line = line.rstrip("\n")
        if line.startswith("=== CASE "):
            current = {"title": line[len("=== CASE "):], "answers": {}, "verdict": None}
            cases.append(current)
            kind = "case"
        elif line.startswith("=== FOLD "):
            current = {"op": line[len("=== FOLD "):], "answers": {}}
            folds.append(current)
            kind = "fold"
        elif line.startswith("=== SUMMARY"):
            current = None
            kind = None
        elif current is None:
            continue
        elif kind == "case" and line.startswith("    verdict:"):
            current["verdict"] = line.split(":", 1)[1].strip()
        elif re.match(r"^    \S+\s*:", line):
            label = line[4:].split(":", 1)[0].strip()
            body = line.split(":", 1)[1].strip()
            if kind == "fold":
                shape = body.split("shape=", 1)[1].split()[0]
                rest = body.split("code=", 1)[1]
                code, _, message = rest.partition(" errmsg=")
                current["answers"][label] = (shape, code.strip(), message.strip())
            else:
                code, _, message = body.partition("code=")[2].partition(" errmsg=")
                current["answers"][label] = (code.strip(), message.strip())
    return cases, folds


def rust_foldable():
    """The FOLDABLE list of the server's source."""
    src = open(RUST_SOURCE).read()
    block = src.split("pub const FOLDABLE: &[&str] = &[", 1)[1]
    block = block.split("];", 1)[0]
    return set(re.findall(r'"(\$[a-zA-Z0-9]+)"', block))


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--results-dir",
        default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "results", "2026-12-06"),
    )
    args = ap.parse_args()

    raw_path = os.path.join(args.results_dir, "expression-errors-raw.txt")
    doc_path = os.path.join(args.results_dir, "expression-errors.md")
    for path in (raw_path, doc_path):
        if not os.path.exists(path):
            print("MISSING %s" % path)
            return 1

    cases, folds = parse_raw(raw_path)
    doc = open(doc_path).read()
    c = Checker()

    c.check("cases measured", len(cases), 34)
    c.check("every case has a verdict", sum(1 for case in cases if case["verdict"] is None), 0)
    c.check(
        "every case has three answers",
        sum(1 for case in cases if len(case["answers"]) != 3),
        0,
    )
    agree = [case for case in cases if case["verdict"] == "agree"]
    differ = [case for case in cases if case["verdict"] == "differs"]
    c.check("cases that agree", len(agree), 34)
    c.check("cases that differ", len(differ), 0)

    # The two mongods must agree with each other on every case.
    for case in cases:
        c.check(
            "the two mongods agree on %r" % case["title"],
            case["answers"].get("mongo8"),
            case["answers"].get("mongo9"),
        )

    # The operators mongod folds at optimize time.
    c.check("operators measured for folding", len(folds), 94)
    c.check(
        "every fold case has three answers",
        sum(1 for fold in folds if len(fold["answers"]) != 3),
        0,
    )
    folded8 = {f["op"] for f in folds if f["answers"]["mongo8"][0] == "FOLD"}
    folded9 = {f["op"] for f in folds if f["answers"]["mongo9"][0] == "FOLD"}
    c.check("mongod 8.3.9 folds", len(folded8), 94)
    c.check("mongod 9.0.8 folds", len(folded9), 94)
    c.check("the two mongods fold the same operators", folded8, folded9)

    # The server folds EXACTLY the operators mongod folds: the table in the
    # source and the measurement cannot drift.
    rust = rust_foldable()
    c.check("the server's FOLDABLE list", len(rust), 94)
    c.check("the server folds what mongod folds (8.3.9)", rust, folded8)
    c.check("the server folds what mongod folds (9.0.8)", rust, folded9)

    # The operators whose own WORDING still differs: the shape is right, the
    # words are not. The record names the number.
    worded = [
        f["op"]
        for f in folds
        if f["answers"]["mongo8"][1:] != f["answers"]["kdb"][1:]
    ]
    c.check("operators whose wording still differs", len(worded), 62)

    # The numbers the record quotes must be in the record.
    for number in ("34", "94", "62"):
        c.check("record quotes %s" % number, number in doc, True)
    for shape in (
        "Failed to optimize pipeline :: caused by ::",
        "Executor error during aggregate command on namespace:",
        "Invalid $project :: caused by ::",
        "Invalid $addFields :: caused by ::",
        "Unrecognized expression",
        "Unknown expression",
    ):
        c.check("record quotes the shape %r" % shape, shape in doc, True)

    for failure in c.failed:
        print("FAIL %s" % failure)
    print("%d checks passed, %d failed" % (c.passed, len(c.failed)))
    return 1 if c.failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
