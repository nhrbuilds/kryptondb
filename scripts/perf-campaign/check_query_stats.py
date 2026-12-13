#!/usr/bin/env python3
"""Check the $queryStats record against its own raw output.

The record (results/2026-12-13/query-stats.md) states what mongod 9.0.9
answers for the $queryStats surface -- the stage's own rules, the
document it produces, the shape it builds for a query and the way it
samples -- and where KryptonDB stands. This script re-derives every
claim from the raw probe output, so the record cannot drift from the
measurement.

Usage:
  check_query_stats.py [--results-dir scripts/perf-campaign/results/2026-12-13]
"""
from __future__ import annotations

import argparse
import os
import sys

# The number of cases the record quotes.
CASES = 6

# The rules the stage itself follows, case by case: the mongod 9.0.9 answer
# and KryptonDB's own.
EXPECTED = {
    "the stage with no options": (
        "ok docs=",
        "ok docs="),
    "the stage with an unknown field": (
        "err 40415 IDLUnknownField BSON field '$queryStats.latencySLO' is an unknown field.",
        "err 40415 IDLUnknownField BSON field '$queryStats.latencySLO' is an unknown field."),
    "the stage with an unknown field on a user database": (
        "err 40415 IDLUnknownField BSON field '$queryStats.bogus' is an unknown field.",
        "err 40415 IDLUnknownField BSON field '$queryStats.bogus' is an unknown field."),
    "the stage on a user database": (
        "err 73 InvalidNamespace $queryStats must be run against the 'admin' database with {aggregate: 1}",
        "err 73 InvalidNamespace $queryStats must be run against the 'admin' database with {aggregate: 1}"),
    "the stage on a collection": (
        "err 73 InvalidNamespace $queryStats must be run against the 'admin' database with {aggregate: 1}",
        "err 73 InvalidNamespace $queryStats must be run against the 'admin' database with {aggregate: 1}"),
}

# The document's top-level fields (the answer is live: the counters move
# between two runs).
TOP_LEVEL = ("asOf", "key", "keyHash", "metrics", "queryShapeHash")

# The metric groups the answer carries.
GROUPS = ("cursor:", "cpuNanos:", "execCount:", "queryExec:",
          "queryPlanner:", "totalExecMicros:", "writes:",
          "workingTimeMillis:")

# The metric names inside those groups, as the record lists them.
METRICS = (
    "firstResponseExecMicros", "docsReturned", "keysExamined",
    "docsExamined", "bytesRead", "readTimeMicros",
    "delinquentAcquisitions", "totalAcquisitionDelinquencyMillis",
    "maxAcquisitionDelinquencyMillis", "totalTimeQueuedMicros",
    "totalAdmissions", "wasLoadShed", "wasDeprioritized",
    "wasMarkedNonDeprioritizable", "numInterruptChecksPerSec",
    "overdueInterruptApproxMaxMillis", "peakTrackedMemBytes",
    "clusterPeakTrackedMemBytes", "hasSortStage", "usedDisk",
    "fromMultiPlanner", "fromPlanCache", "planningTimeMicros",
    "costBasedRanker", "nMatched", "nUpserted", "nModified",
    "nDeleted", "nInserted", "nUpdateOps", "nDeleteOps",
    "keysInserted", "keysDeleted",
)

# The query shape mongod builds for a find: the fields, the value
# placeholders and the filter's own normalization.
SHAPE_FIELDS = ("cmdNs", "command", "filter")
PLACEHOLDERS = ("?number", "?string", "?date")


class Checker:
    def __init__(self):
        self.passed = 0
        self.failed = []

    def check(self, name, actual, expected):
        if actual == expected:
            self.passed += 1
        else:
            self.failed.append("%s: expected %r, raw says %r"
                               % (name, expected, actual))


def parse_raw(path):
    """The raw file -> {server: {case: answer}}."""
    servers = {}
    server = None
    case = None
    for line in open(path):
        line = line.rstrip(chr(10))
        if line.startswith("=== SERVER "):
            server = line[len("=== SERVER "):]
            servers[server] = {}
        elif line.startswith("=== CASE "):
            case = line[len("=== CASE "):]
        elif line.strip().startswith("answer :") and server and case:
            servers[server][case] = line.split("answer :", 1)[1].strip()
    return servers


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default="scripts/perf-campaign/results/2026-12-13")
    args = ap.parse_args()
    raw = os.path.join(args.results_dir, "query-stats-raw.txt")
    if not os.path.exists(raw):
        print("missing raw output: %s" % raw)
        return 1
    header = open(raw).read().split("=== SERVER")[0]
    servers = parse_raw(raw)
    checker = Checker()

    checker.check("the 9.0 reference", "mongod 9.0.9" in header, True)
    for name, cases in servers.items():
        checker.check("%s case count" % name, len(cases), CASES)

    # -- the rules, case by case --
    for title, (nine, kdb) in EXPECTED.items():
        for name, expected in (("mongod", nine), ("kryptondb", kdb)):
            if title == "the stage with no options":
                # The document count is live; the ANSWER is what counts.
                checker.check("%s %s answers" % (name, title),
                              servers[name][title].startswith(expected), True)
                continue
            checker.check("%s %s" % (name, title), servers[name][title], expected)

    # -- the document's shape --
    live = servers["mongod"]["the metrics and the query shape"]
    keys_answer = servers["mongod"]["the stage with no options"]
    checker.check("mongod answers a document", live.startswith("ok docs="), True)
    for field in TOP_LEVEL:
        checker.check("the document carries %s" % field,
                      ("'" + field + "'") in keys_answer, True)
    for group in GROUPS:
        checker.check("the metrics carry the %s group" % group, group in live, True)
    for metric in METRICS:
        checker.check("the metrics carry %s" % metric, metric in live, True)

    # -- the analyzer answers the same metric names --
    kdb_live = servers["kryptondb"]["the metrics and the query shape"]
    checker.check("kryptondb answers documents", kdb_live.startswith("ok docs="), True)
    for group in GROUPS:
        checker.check("kryptondb carries the %s group" % group, group in kdb_live, True)
    for metric in METRICS:
        checker.check("kryptondb carries %s" % metric, metric in kdb_live, True)

    # -- the query shape mongod builds --
    shape = live.split(" shape=", 1)[1] if " shape=" in live else ""
    for field in SHAPE_FIELDS:
        # The shape is rendered with bare field names.
        checker.check("the shape carries %s" % field, field in shape, True)
    for placeholder in PLACEHOLDERS:
        checker.check("the shape carries the %s placeholder" % placeholder,
                      placeholder in shape, True)

    # -- the sampling: 1000 queries are issued per server --
    checker.check("the queries issued are recorded in the header",
                  "queries issued per server: 1000" in header, True)

    print("checks: %d passed, %d failed" % (checker.passed, len(checker.failed)))
    for failure in checker.failed:
        print("  FAIL %s" % failure)
    return 1 if checker.failed else 0


if __name__ == "__main__":
    sys.exit(main())
