#!/usr/bin/env python3
"""The hashed-index key of every BSON value, on both servers.

The key is what `$toHashedIndexKey` answers, and it is the same number a
hashed index puts in its bounds. Both servers are asked the same question
about each value and the two answers are compared, so this is the probe that
finds a region or a layout this module has wrong.

The values below are the corners that decide the layout: a decimal of exactly
-2^63, a timestamp whose two halves must hash in a fixed order (two values,
each the other's key), a binary value of the old subtype, and a
code-with-scope's code, whose length prefix separates it from a plain code.
(The "undefined" value reads as a null on both sides, because the driver
normalises it before the server sees it, so it proves nothing either way.)

Usage: probe_hash_parity.py [mongod-port] [kryptondb-port]
"""
import sys

from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp
from bson.binary import UuidRepresentation
from bson.code import Code
from bson.dbref import DBRef
from pymongo import MongoClient

D = Decimal128
I64 = Int64

VALUES = [
    ("int32 5", 5),
    ("int64 5", I64(5)),
    ("double 5.0", 5.0),
    ("decimal 5", D("5")),
    ("int32 0", 0),
    ("double nan", float("nan")),
    ("int32 3", 3),
    ("double 3.7", 3.7),
    ("double 3.99", 3.99),
    ("double -3.7", -3.7),
    ("int64 max", I64(2**63 - 1)),
    ("double 1e300", 1e300),
    ("double inf", float("inf")),
    ("double -inf", float("-inf")),
    ("int64 min", I64(-2**63)),
    ("double 2^63", 9_223_372_036_854_775_808.0),
    ("double -2^63", -9_223_372_036_854_775_808.0),
    ("decimal i64 max", D("9223372036854775807")),
    ("decimal i64 max + .4", D("9223372036854775807.4")),
    ("decimal i64 max + .5", D("9223372036854775807.5")),
    ("decimal i64 min", D("-9223372036854775808")),
    ("decimal i64 min - .4", D("-9223372036854775808.4")),
    ("decimal i64 min - .5", D("-9223372036854775808.5")),
    ("decimal 1.5", D("1.5")),
    ("decimal 2.5", D("2.5")),
    ("decimal -1.5", D("-1.5")),
    ("decimal -2.5", D("-2.5")),
    ("decimal 0.5", D("0.5")),
    ("decimal 1E+4000", D("1E+4000")),
    ("decimal -1E+4000", D("-1E+4000")),
    ("decimal nan", D("NaN")),
    ("decimal inf", D("Infinity")),
    ("decimal -inf", D("-Infinity")),
    ("decimal 0", D("0")),
    ("decimal -0", D("-0")),
    ("string hello", "hello"),
    ("string empty", ""),
    ("string unicode", "ünïcode"),
    ("string with nul", "a\x00b"),
    ("symbol", None),  # filled below
    ("null", None),
    ("undefined", None),  # filled below
    ("document", {"x": 1}),
    ("document nested", {"b": {"c": 1}}),
    ("document with array", {"b": [1]}),
    ("document empty", {}),
    ("document order", {"a": 1, "b": 2}),
    ("document other order", {"b": 2, "a": 1}),
    ("array empty", []),
    ("array", [1, 2, 3]),
    ("array nested", [[1], [2]]),
    ("binary empty", Binary(b"")),
    ("binary payload", Binary(b"abc")),
    ("binary old subtype", Binary(b"abc", 2)),
    ("binary uuid", Binary(bytes(range(16)), 4)),
    ("objectid", ObjectId("5f0000000000000000000000")),
    ("true", True),
    ("false", False),
    ("date", None),  # filled below
    ("timestamp 2,1", Timestamp(2, 1)),
    ("timestamp 1,2", Timestamp(1, 2)),
    ("regex", Regex("^ab", "i")),
    ("javascript", Code("function(){}")),
    ("javascript with scope", Code("function(){}", {"a": 1})),
    ("minkey", MinKey()),
    ("maxkey", MaxKey()),
]

import datetime

from bson import Int64

VALUES = [(name, v) for name, v in VALUES]
# The three values pymongo needs a constructor for.
for i, (name, v) in enumerate(VALUES):
    if name == "date":
        VALUES[i] = (name, datetime.datetime(2020, 1, 1, tzinfo=datetime.timezone.utc))
    if name == "symbol":
        VALUES[i] = (name, "sym")


def key_of(client, value):
    client.drop_database("ph")
    client["ph"]["c"].insert_one({"x": 1})
    try:
        reply = client["ph"].command({"aggregate": "c", "pipeline": [
            {"$project": {"_id": 0, "k": {"$toHashedIndexKey": {"$literal": value}}}}],
            "cursor": {}})
    except Exception as error:  # noqa: BLE001
        return "refused %s %s" % (getattr(error, "code", "?"),
                                  getattr(error, "details", {}).get("errmsg", error))
    return repr(reply["cursor"]["firstBatch"][0]["k"])


def main():
    ports = [("mongod", 27017), ("kdb", 27118)] if len(sys.argv) < 3 else \
        [("mongod", int(sys.argv[1])), ("kdb", int(sys.argv[2]))]
    clients = [(name, MongoClient("mongodb://127.0.0.1:%d" % port)) for name, port in ports]
    differ = 0
    for name, value in VALUES:
        answers = [(who, key_of(c, value)) for who, c in clients]
        same = answers[0][1] == answers[1][1]
        if not same:
            differ += 1
        print("%-26s %-8s %s | %s" % (name, "same" if same else "DIFF",
                                      answers[0][1], answers[1][1]))
    print("\n%d of %d values differ" % (differ, len(VALUES)))


if __name__ == "__main__":
    main()
