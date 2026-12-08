#!/usr/bin/env python3
"""Check the `count`/`distinct` target proposal against its own raw output.

The record (results/2026-12-08/count-distinct-targets.md) proposes two
targets for the approved target table, and names the one shape that does not
meet its target. This script re-derives every number it quotes from the six
raw logs -- the median of each side's three rounds, the ratio of those
medians, and the worst single round -- so the proposal cannot drift from the
measurement.

Usage:
  check_count_distinct_targets.py [--results-dir scripts/perf-campaign/results/2026-12-08]
"""
from __future__ import annotations

import argparse
import glob
import os
import re
import statistics
import sys

# The shapes the harness measures.
SHAPES = [
    "count {$ne:{i:0}}",
    "count {$ne:{s:'v0'}}",
    "count {$regex:/^v1/}",
    "count {$exists:true} on pad",
    "distinct s (indexed, 100k values)",
    "distinct i (indexed, 500k values)",
]

# The rounds, and the side each one ran on.
ROUNDS = ["a", "b", "c"]

# The corpus the harness seeds: 500,000 documents, 100,000 distinct strings.
CORPUS_DOCS = 500000
CORPUS_DISTINCT = 100000


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, name, actual, expected):
        if actual == expected:
            self.passed += 1
        else:
            self.failed.append("%s: expected %r, got %r" % (name, expected, actual))


def parse_log(path):
    """The raw log -> ({shape: p50 ms}, the corpus spot-checks)."""
    times = {}
    docs = None
    distinct = None
    for line in open(path):
        line = line.strip()
        match = re.match(r"^(.*?) :: p50=(\d+)ms", line)
        if match:
            times[match.group(1)] = int(match.group(2))
            continue
        match = re.match(r"^countDocuments\(\{\}\) = (\d+)$", line)
        if match:
            docs = int(match.group(1))
            continue
        match = re.match(r"^distinct s length\s+= (\d+)$", line)
        if match:
            distinct = int(match.group(1))
    return times, docs, distinct


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default=os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                         "results", "2026-12-08"))
    args = ap.parse_args()

    raw = {}
    for path in sorted(glob.glob(os.path.join(args.results_dir,
                                              "count-distinct-*.txt"))):
        name = os.path.basename(path)[len("count-distinct-"):-len(".txt")]
        raw[name] = parse_log(path)
    if not raw:
        print("MISSING the raw logs in %s" % args.results_dir)
        return 1

    doc_path = os.path.join(args.results_dir, "count-distinct-targets.md")
    if not os.path.exists(doc_path):
        print("MISSING %s" % doc_path)
        return 1
    doc = open(doc_path).read()

    c = Checker()

    # -- the raw output itself --
    for side in ("kdb", "mongo"):
        for letter in ROUNDS:
            name = "%s-%s" % (side, letter)
            c.check("the raw log %s is present" % name, name in raw, True)
    for name, (times, docs, distinct) in raw.items():
        c.check("%s seeds the corpus" % name, docs, CORPUS_DOCS)
        c.check("%s reads the corpus's distinct values" % name, distinct,
                CORPUS_DISTINCT)

    for shape in SHAPES:
        kdb_rounds = {}
        mongo_rounds = {}
        for letter in ROUNDS:
            kdb_times = raw.get("kdb-" + letter, ({}, None, None))[0]
            mongo_times = raw.get("mongo-" + letter, ({}, None, None))[0]
            if shape not in kdb_times or shape not in mongo_times:
                c.check("%s is measured in every round" % shape, False, True)
                continue
            kdb_rounds[letter] = kdb_times[shape]
            mongo_rounds[letter] = mongo_times[shape]

        if len(kdb_rounds) != len(ROUNDS):
            continue

        kdb_median = statistics.median(kdb_rounds.values())
        mongo_median = statistics.median(mongo_rounds.values())
        ratio = mongo_median / kdb_median
        worst = min(mongo_rounds[letter] / kdb_rounds[letter]
                    for letter in ROUNDS)

        # the record quotes the two medians, the median ratio and the worst
        c.check("the record quotes the %s kryptondb median" % shape,
                "%d ms" % round(kdb_median) in doc, True)
        c.check("the record quotes the %s mongod median" % shape,
                "%d ms" % round(mongo_median) in doc, True)
        c.check("the record quotes the %s ratio" % shape,
                ("%.2f" % ratio) in doc, True)
        c.check("the record quotes the %s worst ratio" % shape,
                ("%.2f" % worst) in doc, True)

    if c.failed:
        print("FAILED %d of %d checks" % (len(c.failed), c.passed + len(c.failed)))
        for line in c.failed:
            print("  %s" % line)
        return 1
    print("all good: %d checks" % c.passed)
    return 0


if __name__ == "__main__":
    sys.exit(main())
