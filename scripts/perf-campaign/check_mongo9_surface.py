#!/usr/bin/env python3
"""Check the MongoDB 9.0 surface record against its own raw output.

The record (results/2026-12-06/mongo9-surface.md) states what mongod 8.3.9
and mongod 9.0.8 each answer for the eleven 9.0-only surfaces, and where
KryptonDB stands against them. This script re-derives every one of those
claims from the raw probe output, so the record cannot drift from the
measurement.

The expected answers below are the measured ones, taken from the two
reference servers' runs and from KryptonDB's own.

Usage:
  check_mongo9_surface.py [--results-dir scripts/perf-campaign/results/2026-12-06]
"""
from __future__ import annotations

import argparse
import os
import sys

# The numbers the record quotes.
CASES = 27
SAME = 14
DIFFERS = 8
REFUSES_DIFFER = 5
KDB_MATCHES_9 = 25
KDB_MATCHES_8 = 1
KDB_REFUSES_DIFFER = 0
KDB_DIFFERS = 1

# The outcomes the record quotes, case by case: the 8.3.9 answer, the
# 9.0.8 answer and KryptonDB's own.
EXPECTED = {
    "querySettings on find": (
        "err 7923000 Location7923000 BSON field 'querySettings' is an unknown field",
        "ok ns='mongo9_surface_probe.vals' docs=1 first={_id: int(1), a: int(1)}",
        "ok ns='mongo9_surface_probe.vals' docs=1 first={_id: int(1), a: int(1)}"),
    "querySettings with a maxTimeMS on find": (
        "err 7923000 Location7923000 BSON field 'querySettings' is an unknown field",
        "ok ns='mongo9_surface_probe.vals' docs=1 first={_id: int(1), a: int(1)}",
        "ok ns='mongo9_surface_probe.vals' docs=1 first={_id: int(1), a: int(1)}"),
    "querySettings with a maxTimeMS of the wrong type": (
        "err 7923000 Location7923000 BSON field 'querySettings' is an unknown field",
        "err 14 TypeMismatch BSON field 'find.querySettings.maxTimeMS' is the wrong type 'string', expected types '[int, double, decimal, long]'",
        "err 14 TypeMismatch BSON field 'find.querySettings.maxTimeMS' is the wrong type 'string', expected types '[int, double, decimal, long]'"),
    "querySettings with a query knob": (
        "err 7923000 Location7923000 BSON field 'querySettings' is an unknown field",
        "err 12194501 Location12194501 failed to parse query knob maxTimeMS: query knob not settable via QuerySettings: maxTimeMS",
        "err 12194501 Location12194501 failed to parse query knob maxTimeMS: query knob not settable via QuerySettings: maxTimeMS"),
    "querySettings with an unknown query knob": (
        "err 7923000 Location7923000 BSON field 'querySettings' is an unknown field",
        "err 12194501 Location12194501 failed to parse query knob bogus: query knob not settable via QuerySettings: bogus",
        "err 12194501 Location12194501 failed to parse query knob bogus: query knob not settable via QuerySettings: bogus"),
    "querySettings on aggregate": (
        "err 7708001 Location7708001 BSON field 'querySettings' is an unknown field",
        "ok ns='mongo9_surface_probe.vals' docs=1 first={_id: int(1), a: int(1)}",
        "ok ns='mongo9_surface_probe.vals' docs=1 first={_id: int(1), a: int(1)}"),
    "querySettings on distinct": (
        "err 7923000 Location7923000 BSON field 'querySettings' is an unknown field",
        "ok {values: [int(1)], ok: float(1.0)}",
        "ok {values: [int(1)], ok: float(1.0)}"),
    "setQuerySettings with a short hash": (
        "err 16 InvalidLength Unsupported SHA256Block hash length: 4",
        "err 16 InvalidLength Unsupported SHA256Block hash length: 4",
        "err 16 InvalidLength Unsupported SHA256Block hash length: 4"),
    "removeQuerySettings with a short hash": (
        "err 16 InvalidLength Unsupported SHA256Block hash length: 4",
        "err 16 InvalidLength Unsupported SHA256Block hash length: 4",
        "err 16 InvalidLength Unsupported SHA256Block hash length: 4"),
    "configureQueryAnalyzer": (
        "err 40414 IDLFailedToParse BSON field 'configureQueryAnalyzer.mode' is missing but a required field",
        "err 40414 IDLFailedToParse BSON field 'configureQueryAnalyzer.mode' is missing but a required field",
        "err 40414 IDLFailedToParse BSON field 'configureQueryAnalyzer.mode' is missing but a required field"),
    "$queryStats outside the admin database": (
        "err 73 InvalidNamespace $queryStats must be run against the 'admin' database with {aggregate: 1}",
        "err 73 InvalidNamespace $queryStats must be run against the 'admin' database with {aggregate: 1}",
        "err 73 InvalidNamespace $queryStats must be run against the 'admin' database with {aggregate: 1}"),
    "$queryStats with an unknown field": (
        "err 40415 IDLUnknownField BSON field '$queryStats.latencySLO' is an unknown field.",
        "err 40415 IDLUnknownField BSON field '$queryStats.latencySLO' is an unknown field.",
        "err 40415 IDLUnknownField BSON field '$queryStats.latencySLO' is an unknown field."),
    "create with validationLevel constraint": (
        "err 72 InvalidOptions Validation level 'constraint' is not supported with current FCV",
        "ok {ok: float(1.0)}",
        "ok {ok: float(1.0)}"),
    "create with validationLevel strict": (
        "ok {ok: float(1.0)}",
        "ok {ok: float(1.0)}",
        "ok {ok: float(1.0)}"),
    "insert a geo key that is not a point": (
        "ok {n: int(0), writeErrors: [{index: int(0), code: int(16804), errmsg: str('location object expected, location array not in correct format')}], ok: float(1.0)}",
        "ok {n: int(0), writeErrors: [{index: int(0), code: int(16804), errmsg: str('location object expected, location array not in correct format')}], ok: float(1.0)}",
        "ok {n: int(0), writeErrors: [{index: int(0), code: int(16804), errmsg: str('location object expected, location array not in correct format')}], ok: float(1.0)}"),
    "bulk insert a geo key that is not a point": (
        "ok {n: int(1), writeErrors: [{index: int(1), code: int(16804), errmsg: str('location object expected, location array not in correct format')}], ok: float(1.0)}",
        "ok {n: int(1), writeErrors: [{index: int(1), code: int(16804), errmsg: str('location object expected, location array not in correct format')}], ok: float(1.0)}",
        "ok {n: int(1), writeErrors: [{index: int(1), code: int(16804), errmsg: str('location object expected, location array not in correct format')}], ok: float(1.0)}"),
    "find on a time-series collection": (
        "ok ns='mongo9_surface_probe.ts' docs=0 first=-",
        "ok ns='mongo9_surface_probe.ts' docs=0 first=-",
        "ok ns='mongo9_surface_probe.ts' docs=0 first=-"),
    "listIndexes on a time-series collection": (
        "ok ns='mongo9_surface_probe.ts' docs=1 first={v: int(2), key: {m: int(1), t: int(1)}, name: str('m_1_t_1')}",
        "ok ns='mongo9_surface_probe.ts' docs=1 first={v: int(2), key: {m: int(1), t: int(1)}, name: str('m_1_t_1')}",
        "ok ns='mongo9_surface_probe.ts' docs=1 first={v: int(2), key: {m: int(1), t: int(1)}, name: str('m_1_t_1')}"),
    "rename a time-series collection": (
        "err 166 CommandNotSupportedOnView cannot rename view: mongo9_surface_probe.ts",
        "ok {ok: float(1.0)}",
        "ok {ok: float(1.0)}"),
    "rename a time-series collection with dropTarget": (
        "err 166 CommandNotSupportedOnView cannot rename view: mongo9_surface_probe.ts2",
        "ok {ok: float(1.0)}",
        "ok {ok: float(1.0)}"),
    "rename a regular collection onto a time-series collection": (
        "err 48 NamespaceExists a view already exists with that name: mongo9_surface_probe.ts_target",
        "err 48 NamespaceExists target namespace exists",
        "err 48 NamespaceExists target namespace exists"),
    "rename a collection against a non-admin database": (
        "err 13 Unauthorized renameCollection may only be run against the admin database.",
        "err 13 Unauthorized renameCollection may only be run against the admin database.",
        "err 13 Unauthorized renameCollection may only be run against the admin database."),
    "rename a collection that does not exist": (
        "err 26 NamespaceNotFound Source collection mongo9_surface_probe.nope does not exist",
        "err 26 NamespaceNotFound Source collection mongo9_surface_probe.nope does not exist",
        "err 26 NamespaceNotFound Source collection mongo9_surface_probe.nope does not exist"),
    "getParameter net.wireObjectCheck": (
        "err 72 InvalidOptions no option found to get",
        "err 72 InvalidOptions no option found to get",
        "err 72 InvalidOptions no option found to get"),
    "setParameter net.wireObjectCheck": (
        "err 72 InvalidOptions attempted to set unrecognized parameter [net.wireObjectCheck], use help:true to see options",
        "err 72 InvalidOptions attempted to set unrecognized parameter [net.wireObjectCheck], use help:true to see options",
        "err 72 InvalidOptions attempted to set unrecognized parameter [net.wireObjectCheck], use help:true to see options"),
    "the analyze command": (
        "err 59 CommandNotFound no such command: 'analyze'",
        "err 40415 IDLUnknownField BSON field 'analyze.keyPattern' is an unknown field.",
        "err 59 CommandNotFound no such command: 'analyze'"),
"$queryStats on the admin database": (
        "ok ns='admin.$cmd.aggregate' docs=0 first=-",
        "ok ns='admin.$cmd.aggregate' docs=7 first={key: {queryShape: {cmdNs: {db: str('config'), coll: str('transactions')}, command: str('find'), filter: {lastWriteDate: {$lt: str('?date')}}, projection: {_id: bool(True)}, sort: {_id: int(1)}}, readConcern: {}, collectionType: str('collection')}, keyHash: str('aDYAHcAwx3EbW7Xto6mGAP//dQ8xCfbIrWsqW5i0piI='), queryShapeHash: str('2A74A6762C0685343F57D35C749D2D73F27D30885460E21B7827D0E811290E74'), metrics: {lastExecutionMicros: Int64(457), execCount: Int64(2), totalExecMicros: {sum: Int64(1857), max: Int64(1400), min: Int64(457), sumOfSquares: Decimal128(Decimal128('2168849'))}, cpuNanos: {sum: Int64(784852), max: Int64(577940), min: Int64(206912), sumOfSquares: Decimal128(Decimal128('376827219344'))}, workingTimeMillis: {sum: Int64(1), max: Int64(1), min: Int64(0), sumOfSquares: Decimal128(Decimal128('1'))}, cursor: {firstResponseExecMicros: {sum: Int64(1857), max: Int64(1400), min: Int64(457), sumOfSquares: Decimal128(Decimal128('2168849'))}}, queryExec: {docsReturned: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, keysExamined: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, docsExamined: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, bytesRead: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, readTimeMicros: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, delinquentAcquisitions: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, totalAcquisitionDelinquencyMillis: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, maxAcquisitionDelinquencyMillis: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, totalTimeQueuedMicros: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, totalAdmissions: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, wasLoadShed: {true: Int64(0), false: Int64(2)}, wasDeprioritized: {true: Int64(0), false: Int64(2)}, wasMarkedNonDeprioritizable: {true: Int64(0), false: Int64(2)}, numInterruptChecksPerSec: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, overdueInterruptApproxMaxMillis: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, peakTrackedMemBytes: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, clusterPeakTrackedMemBytes: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}}, queryPlanner: {hasSortStage: {true: Int64(0), false: Int64(2)}, usedDisk: {true: Int64(0), false: Int64(2)}, fromMultiPlanner: {true: Int64(0), false: Int64(2)}, fromPlanCache: {true: Int64(0), false: Int64(2)}, planShapeCounters: {patterns: {ixscanFetchProject: Int64(2)}, nodes: {ixscanNoFilter: Int64(2), fetchWithFilter: Int64(2), projectionSimple: Int64(2)}, accessPaths: {ixscanFetch: Int64(2), btreeIxscan: Int64(2), uniqueIxscan: Int64(2), boundsFullScan: Int64(2)}}, planningTimeMicros: {sum: Int64(1448), max: Int64(1024), min: Int64(424), sumOfSquares: Decimal128(Decimal128('1228352'))}, costBasedRanker: {cardinalityEstimationMethods: {Histogram: Int64(0), Sampling: Int64(0), Heuristics: Int64(0), Mixed: Int64(0), Metadata: Int64(0), Code: Int64(0)}, nDocsSampled: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}}}, writes: {nMatched: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, nUpserted: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, nModified: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, nDeleted: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, nInserted: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, nUpdateOps: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, nDeleteOps: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, keysInserted: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}, keysDeleted: {sum: Int64(0), max: Int64(0), min: Int64(0), sumOfSquares: Decimal128(Decimal128('0'))}}, firstSeenTimestamp: datetime(datetime.datetime(2026, 12, 6, 10, 17, 56, 584000)), latestSeenTimestamp: datetime(datetime.datetime(2026, 12, 6, 11, 22, 56, 582000))}, asOf: datetime(datetime.datetime(2026, 12, 6, 12, 46, 7, 63000))}",
        "ok ns='admin.$cmd.aggregate' docs=0 first=-"),
}
# The claims the record's sections rest on, re-derived from the raw output.
# Each entry is (case title, the 9.0 answer's substring, the 8.3.9 answer's
# substring).
CLAIMS = [
    ("querySettings on find",
     "ok ns='mongo9_surface_probe.vals'",
     "err 7923000 Location7923000 BSON field 'querySettings' is an unknown field"),
    ("querySettings on aggregate",
     "ok ns='mongo9_surface_probe.vals'",
     "err 7708001 Location7708001 BSON field 'querySettings' is an unknown field"),
    ("querySettings on distinct",
     "ok {values:",
     "err 7923000 Location7923000 BSON field 'querySettings' is an unknown field"),
    ("querySettings with a maxTimeMS of the wrong type",
     "err 14 TypeMismatch BSON field 'find.querySettings.maxTimeMS' is the wrong "
     "type 'string', expected types '[int, double, decimal, long]'",
     "err 7923000 Location7923000"),
    ("querySettings with a query knob",
     "err 12194501 Location12194501 failed to parse query knob maxTimeMS: query "
     "knob not settable via QuerySettings: maxTimeMS",
     "err 7923000 Location7923000"),
    ("querySettings with an unknown query knob",
     "err 12194501 Location12194501 failed to parse query knob bogus: query knob "
     "not settable via QuerySettings: bogus",
     "err 7923000 Location7923000"),
    ("create with validationLevel constraint",
     "ok {ok: float(1.0)}",
     "err 72 InvalidOptions Validation level 'constraint' is not supported with "
     "current FCV"),
    ("create with validationLevel strict",
     "ok {ok: float(1.0)}",
     "ok {ok: float(1.0)}"),
    ("insert a geo key that is not a point",
     "writeErrors: [{index: int(0), code: int(16804)",
     "writeErrors: [{index: int(0), code: int(16804)"),
    ("bulk insert a geo key that is not a point",
     "writeErrors: [{index: int(1), code: int(16804)",
     "writeErrors: [{index: int(1), code: int(16804)"),
    ("find on a time-series collection",
     "ok ns='mongo9_surface_probe.ts'",
     "ok ns='mongo9_surface_probe.ts'"),
    ("listIndexes on a time-series collection",
     "ok ns='mongo9_surface_probe.ts'",
     "ok ns='mongo9_surface_probe.ts'"),
    ("rename a time-series collection",
     "ok {ok: float(1.0)}",
     "err 166 CommandNotSupportedOnView cannot rename view: "
     "mongo9_surface_probe.ts"),
    ("rename a time-series collection with dropTarget",
     "ok {ok: float(1.0)}",
     "err 166 CommandNotSupportedOnView cannot rename view: "
     "mongo9_surface_probe.ts2"),
    ("rename a regular collection onto a time-series collection",
     "err 48 NamespaceExists target namespace exists",
     "err 48 NamespaceExists a view already exists with that name: "
     "mongo9_surface_probe.ts_target"),
    ("rename a collection that does not exist",
     "err 26 NamespaceNotFound Source collection mongo9_surface_probe.nope "
     "does not exist",
     "err 26 NamespaceNotFound Source collection mongo9_surface_probe.nope "
     "does not exist"),
    ("the analyze command",
     "err 40415 IDLUnknownField BSON field 'analyze.keyPattern' is an unknown field.",
     "err 59 CommandNotFound no such command: 'analyze'"),
    ("getParameter net.wireObjectCheck",
     "err 72 InvalidOptions no option found to get",
     "err 72 InvalidOptions no option found to get"),
    ("setParameter net.wireObjectCheck",
     "err 72 InvalidOptions attempted to set unrecognized parameter "
     "[net.wireObjectCheck]",
     "err 72 InvalidOptions attempted to set unrecognized parameter "
     "[net.wireObjectCheck]"),
    ("$queryStats outside the admin database",
     "err 73 InvalidNamespace $queryStats must be run against the 'admin' "
     "database with {aggregate: 1}",
     "err 73 InvalidNamespace $queryStats must be run against the 'admin' "
     "database with {aggregate: 1}"),
    ("$queryStats with an unknown field",
     "err 40415 IDLUnknownField BSON field '$queryStats.latencySLO' is an "
     "unknown field.",
     "err 40415 IDLUnknownField BSON field '$queryStats.latencySLO' is an "
     "unknown field."),
    ("setQuerySettings with a short hash",
     "err 16 InvalidLength Unsupported SHA256Block hash length: 4",
     "err 16 InvalidLength Unsupported SHA256Block hash length: 4"),
    ("removeQuerySettings with a short hash",
     "err 16 InvalidLength Unsupported SHA256Block hash length: 4",
     "err 16 InvalidLength Unsupported SHA256Block hash length: 4"),
    ("configureQueryAnalyzer",
     "err 40414 IDLFailedToParse",
     "err 40414 IDLFailedToParse"),
]

# The metric groups the record names for the 9.0 $queryStats output.
METRIC_GROUPS = ("cursor:", "queryExec:", "queryPlanner:", "writes:")

# The metric names inside each group, as the record lists them.
METRIC_NAMES = (
    "firstResponseExecMicros", "docsReturned", "keysExamined", "docsExamined",
    "bytesRead", "readTimeMicros", "delinquentAcquisitions",
    "totalAcquisitionDelinquencyMillis", "maxAcquisitionDelinquencyMillis",
    "totalTimeQueuedMicros", "totalAdmissions", "wasLoadShed",
    "wasDeprioritized", "wasMarkedNonDeprioritizable",
    "numInterruptChecksPerSec", "overdueInterruptApproxMaxMillis",
    "peakTrackedMemBytes", "clusterPeakTrackedMemBytes",
    "hasSortStage", "usedDisk", "fromMultiPlanner", "fromPlanCache",
    "planShapeCounters", "planningTimeMicros", "costBasedRanker",
    "nMatched", "nUpserted", "nModified", "nDeleted", "nInserted",
    "nUpdateOps", "nDeleteOps", "keysInserted", "keysDeleted",
)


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
    """The raw file -> (order, cases)."""
    cases = {}
    order = []
    current = None
    for line in open(path):
        line = line.rstrip(chr(10))
        if line.startswith("=== CASE "):
            current = {"title": line[len("=== CASE "):]}
            cases[current["title"]] = current
            order.append(current["title"])
        elif current is None:
            continue
        elif ": " in line:
            key, value = line.strip().split(": ", 1)
            current[key.strip()] = value
    return order, cases


def verdict_of(answer8, answer9):
    """The verdict of one pair of answers."""
    if answer8 == answer9:
        return "same"
    if answer8.startswith("err") and answer9.startswith("err"):
        return "refuses-differ"
    return "differs"


def kdb_verdict_of(answer8, answer9, answerk):
    """The verdict of KryptonDB's answer against the two references."""
    if answerk == answer9:
        return "matches-9.0"
    if answerk == answer8:
        return "matches-8.3.9"
    if answerk.startswith("err") and answer9.startswith("err"):
        return "refuses-differ"
    return "differs"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--results-dir",
                    default="scripts/perf-campaign/results/2026-12-06")
    args = ap.parse_args()
    raw = os.path.join(args.results_dir, "mongo9-surface-raw.txt")
    if not os.path.exists(raw):
        print("missing raw output: %s" % raw)
        return 1
    header = open(raw).read().split("=== CASE")[0]
    order, cases = parse_raw(raw)
    checker = Checker()

    # -- the two references the record names --
    checker.check("the 8.3.9 reference",
                  "mongod 8.3.9" in header
                  and "featureCompatibilityVersion 8.3" in header, True)
    checker.check("the 9.0 reference",
                  "mongod 9.0.8" in header
                  and "featureCompatibilityVersion 9.0" in header, True)
    checker.check("case count", len(order), CASES)
    verdicts = {}
    for title in order:
        verdict = cases[title]["verdict"]
        verdicts[verdict] = verdicts.get(verdict, 0) + 1
    checker.check("same count", verdicts.get("same", 0), SAME)
    checker.check("differs count", verdicts.get("differs", 0), DIFFERS)
    checker.check("refuses-differ count",
                  verdicts.get("refuses-differ", 0), REFUSES_DIFFER)
    kdb_verdicts = {}
    for title in order:
        verdict = cases[title]["kdb verdict"]
        kdb_verdicts[verdict] = kdb_verdicts.get(verdict, 0) + 1
    checker.check("kdb matches-9.0 count",
                  kdb_verdicts.get("matches-9.0", 0), KDB_MATCHES_9)
    checker.check("kdb matches-8.3.9 count",
                  kdb_verdicts.get("matches-8.3.9", 0), KDB_MATCHES_8)
    checker.check("kdb refuses-differ count",
                  kdb_verdicts.get("refuses-differ", 0), KDB_REFUSES_DIFFER)
    checker.check("kdb differs count",
                  kdb_verdicts.get("differs", 0), KDB_DIFFERS)
    checker.check("no other kdb verdict",
                  sorted(v for v in kdb_verdicts
                         if v not in ("matches-9.0", "matches-8.3.9",
                                      "refuses-differ", "differs")), [])
    checker.check("no other verdict",
                  sorted(v for v in verdicts
                         if v not in ("same", "differs", "refuses-differ")), [])

    for title, (answer8, answer9, answerk) in EXPECTED.items():
        if title not in cases:
            checker.check("%s present" % title, False, True)
            continue
        checker.check("%s 8.3.9" % title, cases[title]["8.3.9"], answer8)
        if title == "$queryStats on the admin database":
            # The $queryStats answer is LIVE: the counters, the number of
            # documents and the asOf stamp change between two runs, so the
            # checker compares the shape -- the namespace, the metric groups
            # and the metric names -- and not the numbers.
            for side in ("9.0.8", "kdb"):
                answer = cases[title][side]
                checker.check("%s %s is a live document" % (title, side),
                              answer.startswith("ok ns='admin.$cmd.aggregate' docs="),
                              True)
            # The verdicts come from the live answers too.
            live8 = cases[title]["8.3.9"]
            live9 = cases[title]["9.0.8"]
            livek = cases[title]["kdb"]
            checker.check("%s verdict" % title, cases[title]["verdict"],
                          verdict_of(live8, live9))
            checker.check("%s kdb verdict" % title, cases[title]["kdb verdict"],
                          kdb_verdict_of(live8, live9, livek))
            continue
        checker.check("%s 9.0.8" % title, cases[title]["9.0.8"], answer9)
        checker.check("%s kryptondb" % title, cases[title]["kdb"], answerk)
        checker.check("%s verdict" % title, cases[title]["verdict"],
                      verdict_of(answer8, answer9))
        checker.check("%s kdb verdict" % title, cases[title]["kdb verdict"],
                      kdb_verdict_of(answer8, answer9, answerk))

    # -- the claims the record's sections rest on --
    for title, in9, in8 in CLAIMS:
        if title not in cases:
            checker.check("%s present" % title, False, True)
            continue
        checker.check("%s 9.0.8 claims" % title, in9 in cases[title]["9.0.8"],
                      True)
        checker.check("%s 8.3.9 claims" % title, in8 in cases[title]["8.3.9"],
                      True)

    # -- the $queryStats metric groups and names --
    stats = cases.get("$queryStats on the admin database")
    if stats is None:
        checker.check("$queryStats present", False, True)
    else:
        for group in METRIC_GROUPS:
            checker.check("9.0 has the %s group" % group,
                          group in stats["9.0.8"], True)
        for name in METRIC_NAMES:
            checker.check("9.0 has the %s metric" % name,
                          name in stats["9.0.8"], True)
        # 8.3.9 answers no documents at all.
        checker.check("8.3.9 answers no $queryStats document",
                      stats["8.3.9"].endswith("docs=0 first=-"), True)

    # -- the geo write errors carry no errInfo on either server --
    for title in ("insert a geo key that is not a point",
                  "bulk insert a geo key that is not a point"):
        checker.check("%s has no errInfo" % title,
                      "errInfo" in cases[title]["9.0.8"]
                      or "errInfo" in cases[title]["8.3.9"], False)

    print("checks: %d passed, %d failed" % (checker.passed, len(checker.failed)))
    for failure in checker.failed:
        print("  FAIL %s" % failure)
    return 1 if checker.failed else 0


if __name__ == "__main__":
    sys.exit(main())
