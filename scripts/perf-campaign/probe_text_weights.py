#!/usr/bin/env python3
"""The text index `weights` option: mongod 8.3.9's contract, measured.

Phase 2 of the 1.1.0 parity plan. The plan assumed that mongod echoes the
client's own numeric type for a weight and that a non-object `weights` is a
single type error. Both assumptions are wrong: mongod converts EVERY
numeric weight to an int32 (saturating an int64, truncating a double,
rounding a decimal half to even) and it treats a string or an array
`weights` differently from every other non-object.

This probe measures the contract against the live mongod 8.3.9 reference
and runs the identical cases against the KryptonDB release binary, so the
record can state what agrees and what does not.

Every case runs on its own collection (mongod allows one text index per
collection) and the echo is read back with listIndexes.

Usage:
  probe_text_weights.py [--mongo-port 27099] [--kryptondb-port 27199]
                         [--out <raw output file>]
"""
from __future__ import annotations

import argparse
import datetime
import os
import sys

import bson
from bson import Binary, Code, Decimal128, Int64, MinKey, MaxKey, ObjectId, Regex, Timestamp
from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "tw_probe"


# --------------------------------------------------------------------------
# The cases.
# --------------------------------------------------------------------------

TEXT = {"t": "text"}
PLAIN = {"t": 1}

WEIGHT_TYPES = [
    ("int", 5),
    ("long", Int64(2 ** 40)),
    ("double", 2.5),
    ("decimal", Decimal128("2.5")),
    ("bool", True),
    ("null", None),
    ("date", datetime.datetime(2020, 1, 1, tzinfo=datetime.timezone.utc)),
    ("objectid", ObjectId()),
    ("timestamp", Timestamp(1, 1)),
    ("regex", Regex("a")),
    ("code", Code("x")),
    ("binData", Binary(b"x")),
    ("minKey", MinKey()),
    ("maxKey", MaxKey()),
]

MEMBER_TYPES = [
    ("bool", True),
    ("null", None),
    ("date", datetime.datetime(2020, 1, 1, tzinfo=datetime.timezone.utc)),
    ("objectid", ObjectId()),
    ("timestamp", Timestamp(1, 1)),
    ("regex", Regex("a")),
    ("code", Code("x")),
    ("binData", Binary(b"x")),
    ("minKey", MinKey()),
    ("maxKey", MaxKey()),
    ("string", "x"),
    ("array", [1]),
]

CONVERSIONS = [
    ("int32", 5, 5),
    ("int64", Int64(7), 7),
    ("double_1p5", 1.5, 1),
    ("double_99p5", 99.5, 99),
    ("double_0p9", 0.9, 0),
    ("decimal_2p5", Decimal128("2.5"), 2),
    ("decimal_3p5", Decimal128("3.5"), 4),
    ("decimal_0p5", Decimal128("0.5"), 0),
]

RANGES = [
    ("zero", 0, 0),
    ("negative", -1, -1),
    ("one", 1, None),
    ("max", 99999, None),
    ("over", 100000, 100000),
    ("int64_saturates", Int64(2147483648), 2147483647),
    ("int64_negative_saturates", Int64(-2147483649), -2147483648),
    ("decimal_99999p5", Decimal128("99999.5"), 100000),
    ("double_nan", float("nan"), 0),
]


def build_cases():
    """The case list: (title, [spec, ...]) pairs."""
    cases = []
    # The weights field's own type.
    for name, value in WEIGHT_TYPES:
        cases.append(("type_%s" % name,
                      [{"key": TEXT, "name": "tx", "weights": value}]))
    cases.append(("type_int_non_text",
                  [{"key": PLAIN, "name": "tx", "weights": 5}]))
    cases.append(("type_string",
                  [{"key": TEXT, "name": "tx", "weights": "x"}]))
    cases.append(("type_array",
                  [{"key": TEXT, "name": "tx", "weights": [1]}]))
    cases.append(("type_string_non_text",
                  [{"key": PLAIN, "name": "tx", "weights": "x"}]))
    # A weight's own type.
    for name, value in MEMBER_TYPES:
        cases.append(("member_%s" % name,
                      [{"key": TEXT, "name": "tx", "weights": {"b": value}}]))
    # The weight's range.
    for name, value, _ in RANGES:
        cases.append(("range_%s" % name,
                      [{"key": TEXT, "name": "tx", "weights": {"b": value}}]))
    # The conversion of an accepted weight.
    for name, value, _ in CONVERSIONS:
        cases.append(("conversion_%s" % name,
                      [{"key": TEXT, "name": "tx", "weights": {"b": value}}]))
    # The echo.
    cases.append(("echo_default", [{"key": TEXT, "name": "tx"}]))
    cases.append(("echo_partial",
                  [{"key": {"a": "text", "b": "text"}, "name": "tx",
                    "weights": {"b": 7}}]))
    cases.append(("echo_field_outside_the_key",
                  [{"key": TEXT, "name": "tx", "weights": {"zzz": 5}}]))
    cases.append(("echo_sorted_by_field_name",
                  [{"key": {"b": "text", "a": "text"}, "name": "tx",
                    "weights": {"z": 1, "a": 2}}]))
    # The order of the refusals.
    cases.append(("order_type_without_a_key",
                  [{"name": "tx", "weights": 5}]))
    cases.append(("order_type_without_a_name",
                  [{"key": TEXT, "weights": 5}]))
    cases.append(("order_type_with_v3",
                  [{"key": TEXT, "name": "tx", "v": 3, "weights": 5}]))
    cases.append(("order_non_text_with_an_empty_name",
                  [{"key": PLAIN, "name": "", "weights": {"b": 5}}]))
    cases.append(("order_empty_name_and_a_bad_weight",
                  [{"key": TEXT, "name": "", "weights": {"b": True}}]))
    cases.append(("order_bad_language_and_a_bad_weight",
                  [{"key": TEXT, "name": "tx", "default_language": "klingon",
                    "weights": {"b": True}}]))
    # The neighbours of the weights option.
    cases.append(("a_bad_language_on_a_non_text_index",
                  [{"key": PLAIN, "name": "tx", "default_language": "klingon"}]))
    # mongod validates EVERY spec of a createIndexes before it creates any
    # of them: one invalid spec leaves the collection without an index.
    cases.append(("multi_spec_with_an_invalid_one",
                  [{"key": TEXT, "name": "tx"},
                   {"key": PLAIN, "name": "t1", "weights": {"b": 0}}]))
    return cases


# --------------------------------------------------------------------------
# Running one case.
# --------------------------------------------------------------------------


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
    if isinstance(value, bson.Regex):
        return "regex"
    if isinstance(value, bson.Code):
        return "javascript"
    if isinstance(value, MinKey):
        return "minKey"
    if isinstance(value, MaxKey):
        return "maxKey"
    return type(value).__name__


def run_case(client, coll, specs):
    """One createIndexes + listIndexes round. Returns a summary dict."""
    db = client[DB]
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
    # The echo: the first spec's index.
    out["weights"] = None
    out["key"] = None
    out["name"] = None
    try:
        reply = db.command({"listIndexes": coll})
        batch = reply.get("cursor", {}).get("firstBatch", [])
        for entry in batch:
            if entry.get("name") == specs[0].get("name"):
                out["name"] = entry.get("name")
                out["key"] = entry.get("key")
                weights = entry.get("weights")
                if isinstance(weights, dict):
                    out["weights"] = [(k, bson_type(weights[k]), weights[k])
                                       for k in weights]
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
    if mongo["weights"] != kdb["weights"] or mongo["key"] != kdb["key"]:
        return "echo-differs"
    return "agree"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    mongo = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.mongo_port,
                        serverSelectionTimeoutMS=10000)
    kdb = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.kryptondb_port,
                      serverSelectionTimeoutMS=10000)
    # A fresh database on both sides: the cases create collections, and a
    # collection left over from an earlier run would carry an old index.
    for client in (mongo, kdb):
        try:
            client.drop_database(DB)
        except Exception:
            pass
    version = mongo.admin.command("buildInfo")["version"]
    fcv = mongo.admin.command({"getParameter": 1, "featureCompatibilityVersion": 1})
    print("# reference: mongod %s, featureCompatibilityVersion %s"
          % (version, fcv["featureCompatibilityVersion"]["version"]))
    print("# kryptondb: port %d" % args.kryptondb_port)

    lines = []
    counts = {}
    for number, (title, specs) in enumerate(build_cases()):
        coll = "c_%03d" % number
        m = run_case(mongo, coll, specs)
        k = run_case(kdb, coll + "_k", specs)
        verdict = verdict_of(m, k)
        counts[verdict] = counts.get(verdict, 0) + 1
        lines.append("=== CASE %s" % title)
        lines.append("    verdict: %s" % verdict)
        lines.append("    spec   : %r" % (specs,))
        lines.append("    mongo  : %s" % describe(m))
        lines.append("    kdb    : %s" % describe(k))
        lines.append("    mongo-weights: %r" % (m["weights"],))
        lines.append("    kdb-weights  : %r" % (k["weights"],))
        lines.append("    mongo-key   : %r" % (m["key"],))
        lines.append("    kdb-key     : %r" % (k["key"],))
        lines.append("")

    print("# cases: %d" % len(build_cases()))
    for verdict in sorted(counts):
        print("# %s: %d" % (verdict, counts[verdict]))

    header = [
        "# reference: mongod %s, featureCompatibilityVersion %s"
        % (version, fcv["featureCompatibilityVersion"]["version"]),
        "# kryptondb: port %d" % args.kryptondb_port,
        "# cases: %d" % len(build_cases()),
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
        print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
