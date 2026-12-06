#!/usr/bin/env python3
"""The `bucketSize` index option: mongod 8.3.9's contract, measured.

Phase 3 of the 1.1.0 parity plan. The plan asked two questions before the
phase could be shaped: is `bucketSize` accepted on any index or only on a
time-series collection's index, and does mongod CHANGE RESULTS with it, or
is it index metadata?

The measurement says: mongod accepts it on ANY index, with ANY numeric
value, stores it as a double, and the time-series buckets are identical with
and without it. It is index metadata.

Every case runs on its own collection against both servers; the echo is
read back with listIndexes.

Usage:
  probe_bucket_size.py [--mongo-port 27099] [--kryptondb-port 27199]
                       [--out <raw output file>]
"""
from __future__ import annotations

import argparse
import datetime
import os
import sys

from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp
from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "bs_probe"

ACCEPTED = [
    ("int32", 100),
    ("int64", Int64(7)),
    ("double", 2.5),
    ("decimal", Decimal128("2.5")),
    ("zero", 0),
    ("negative", -1),
    ("huge", 2 ** 40),
]

REFUSED = [
    ("string", "100"),
    ("null", None),
    ("bool", True),
    ("array", [1]),
    ("object", {"a": 1}),
    ("date", datetime.datetime(2026, 1, 1, tzinfo=datetime.timezone.utc)),
    ("objectid", ObjectId()),
    ("timestamp", Timestamp(1, 1)),
    ("regex", Regex("a")),
    ("code", Code("x")),
    ("binData", Binary(b"x")),
    ("minKey", MinKey()),
    ("maxKey", MaxKey()),
]


def build_cases():
    """The case list: (title, [spec, ...], timeseries?) triples."""
    cases = []
    for name, value in ACCEPTED:
        cases.append(("accepted_%s" % name,
                      [{"key": {"a": 1}, "name": "a_1", "bucketSize": value}],
                      False))
    for name, value in REFUSED:
        cases.append(("refused_%s" % name,
                      [{"key": {"a": 1}, "name": "a_1", "bucketSize": value}],
                      False))
    # A time-series collection's index.
    cases.append(("time_series_index",
                  [{"key": {"m": 1}, "name": "m_1", "bucketSize": 60}],
                  True))
    # No bucket size at all: the echo carries none.
    cases.append(("no_bucket_size", [{"key": {"a": 1}, "name": "a_1"}], False))
    # The order of the refusals: mongod checks the type of the option BEFORE
    # it complains about a missing key or name, and it checks the index
    # version before the type.
    cases.append(("order_no_key",
                  [{"name": "a_1", "bucketSize": "100"}], False))
    cases.append(("order_no_name",
                  [{"key": {"a": 1}, "bucketSize": "100"}], False))
    cases.append(("order_v3",
                  [{"key": {"a": 1}, "name": "a_1", "v": 3,
                    "bucketSize": "100"}], False))
    cases.append(("order_unknown_field",
                  [{"key": {"a": 1}, "name": "a_1", "bucketSize": "100",
                    "zzUnknown": 1}], False))
    return cases


def bson_type(value):
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, int):
        return "int32"
    if isinstance(value, Int64):
        return "int64"
    if isinstance(value, float):
        return "double"
    if isinstance(value, Decimal128):
        return "decimal128"
    if isinstance(value, str):
        return "string"
    if isinstance(value, dict):
        return "document"
    if isinstance(value, list):
        return "array"
    if isinstance(value, ObjectId):
        return "objectId"
    if isinstance(value, Timestamp):
        return "timestamp"
    if isinstance(value, bytes):
        return "binData"
    if value is None:
        return "null"
    if isinstance(value, Regex):
        return "regex"
    if isinstance(value, Code):
        return "javascript"
    if isinstance(value, MinKey):
        return "minKey"
    if isinstance(value, MaxKey):
        return "maxKey"
    return type(value).__name__


def run_case(client, coll, specs, timeseries):
    """One createIndexes + listIndexes round. Returns a summary dict."""
    db = client[DB]
    try:
        db.drop_collection(coll)
    except Exception:
        pass
    if timeseries:
        db.command({"create": coll,
                    "timeseries": {"timeField": "t", "metaField": "m",
                                  "granularity": "hours"}})
    else:
        try:
            db.create_collection(coll)
        except Exception:
            pass
    out = {"code": None, "codeName": None, "errmsg": None, "ok": False}
    try:
        reply = db.command({"createIndexes": coll, "indexes": specs})
        out["ok"] = bool(reply.get("ok"))
    except OperationFailure as error:
        out["code"] = error.code
        details = error.details
        if isinstance(details, dict):
            out["codeName"] = details.get("codeName")
            out["errmsg"] = details.get("errmsg")
        else:
            out["errmsg"] = str(details)
    out["bucket_size"] = None
    try:
        reply = db.command({"listIndexes": coll})
        batch = reply.get("cursor", {}).get("firstBatch", [])
        for entry in batch:
            if entry.get("name") == specs[0].get("name"):
                if "bucketSize" in entry:
                    value = entry["bucketSize"]
                    out["bucket_size"] = (bson_type(value), value)
    except OperationFailure as error:
        out["echo_error"] = error.code
    return out


def describe(out):
    if out["ok"]:
        return "accepted"
    return "code=%s codeName=%s errmsg=%s" % (out["code"], out["codeName"],
                                             out["errmsg"])


def verdict_of(mongo, kdb):
    """The comparison of the two sides."""
    if mongo["ok"] != kdb["ok"]:
        return "one-refuses"
    if not mongo["ok"]:
        if mongo["code"] == kdb["code"] and mongo["errmsg"] == kdb["errmsg"]:
            return "agree"
        return "refuses-differ"
    if mongo["bucket_size"] != kdb["bucket_size"]:
        return "echo-differs"
    return "agree"


def bucket_spans(client, coll):
    """mongod's time-series buckets, as (min, max) of their control."""
    db = client[DB]
    try:
        rows = list(db["system.buckets.%s" % coll].find({}, {"control": 1}))
    except Exception as error:
        return "err %s" % error
    spans = []
    for row in rows:
        control = row.get("control") or {}
        low = control.get("min") or {}
        high = control.get("max") or {}
        # The bucket's boundary DOCUMENTS; their times are the bucket's
        # range (their ids differ between two collections).
        spans.append((str(low.get("t")), str(high.get("t"))))
    return sorted(spans)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    mongo = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.mongo_port,
                        serverSelectionTimeoutMS=8000)
    kdb = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.kryptondb_port,
                      serverSelectionTimeoutMS=8000)
    for client in (mongo, kdb):
        try:
            client.drop_database(DB)
        except Exception:
            pass
    version = mongo.admin.command("buildInfo")["version"]
    fcv = mongo.admin.command({"getParameter": 1, "featureCompatibilityVersion": 1})

    lines = []
    counts = {}
    cases = build_cases()
    for number, (title, specs, timeseries) in enumerate(cases):
        coll = "c_%03d" % number
        m = run_case(mongo, coll, specs, timeseries)
        k = run_case(kdb, coll + "_k", specs, timeseries)
        verdict = verdict_of(m, k)
        counts[verdict] = counts.get(verdict, 0) + 1
        lines.append("=== CASE %s" % title)
        lines.append("    verdict: %s" % verdict)
        lines.append("    spec   : %r" % (specs,))
        lines.append("    mongo  : %s" % describe(m))
        lines.append("    kdb    : %s" % describe(k))
        lines.append("    mongo-bucketSize: %r" % (m["bucket_size"],))
        lines.append("    kdb-bucketSize  : %r" % (k["bucket_size"],))
        lines.append("")

    # -- does the bucket size change the bucketing? --
    spans = {}
    for label, extra in (("bs_plain", {}), ("bs_bucket", {"bucketSize": 60})):
        coll = "b_" + label
        try:
            mongo.drop_database(DB)
        except Exception:
            pass
        mongo[DB].command({"create": coll,
                              "timeseries": {"timeField": "t", "metaField": "m",
                                            "granularity": "hours"}})
        mongo[DB].command({"createIndexes": coll,
                           "indexes": [{"key": {"m": 1}, "name": "m_1", **extra}]})
        for i in range(6):
            mongo[DB][coll].insert_one({"t": datetime.datetime(2026, 1, 1)
                                        + datetime.timedelta(hours=i),
                                        "m": 1, "v": i})
        spans[label] = bucket_spans(mongo, coll)
    lines.append("=== CASE the_buckets_are_identical")
    lines.append("    verdict: %s" % ("agree" if spans["bs_plain"] == spans["bs_bucket"]
                                     else "differs"))
    lines.append("    plain : %r" % (spans["bs_plain"],))
    lines.append("    bucket: %r" % (spans["bs_bucket"],))
    lines.append("")
    counts["agree" if spans["bs_plain"] == spans["bs_bucket"] else "differs"] = \
        counts.get("agree" if spans["bs_plain"] == spans["bs_bucket"] else "differs", 0) + 1

    header = [
        "# reference: mongod %s, featureCompatibilityVersion %s"
        % (version, fcv["featureCompatibilityVersion"]["version"]),
        "# kryptondb: port %d" % args.kryptondb_port,
        "# cases: %d" % (len(cases) + 1),
    ]
    for verdict in sorted(counts):
        header.append("# %s: %d" % (verdict, counts[verdict]))
    header.append("")
    text = "\n".join(lines)
    if args.out:
        os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
        with open(args.out, "w") as handle:
            handle.write("\n".join(header))
            handle.write(text)
            handle.write("\n")
        print("# raw output written to %s" % args.out)
    else:
        print("\n".join(header))
        print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
