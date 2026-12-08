#!/usr/bin/env python3
"""Probe the date strings mongod accepts, and how it words a refusal.

Measured against mongod 8.3.9 (27099) and mongod 9.0.8 (27100): both
accept the same date strings and word a refusal the same way -- the
words carry the date parser's own position ("Error parsing date string
'abc'; 0: passing a time zone identifier as part of the string is not
allowed 'a'") and the shape ("an incomplete date/time string has been
found, with elements missing: \"x\"").

Usage: probe_date_formats.py [--mongo-port 27099] [--mongo9-port 27100]
                             [--kryptondb-port 27199] [--out FILE]
"""
from __future__ import annotations

import argparse

from pymongo import MongoClient


# The date strings the measurement covers: the ISO family mongod accepts,
# the other shapes it accepts, and the shapes it refuses.
DATE_STRINGS = [
    # the ISO 8601 family
    "2026-01-02", "2026-01-02T03:04:05", "2026-01-02T03:04:05Z",
    "2026-01-02T03:04:05.123Z", "2026-01-02T03:04:05.123456Z",
    "2026-01-02T03:04:05.123456789Z", "2026-01-02T03:04:05.123456789012Z",
    "2026-01-02T03:04:05.1Z", "2026-01-02T03:04:05+05:30",
    "2026-01-02T03:04:05+0530", "2026-01-02T03:04:05+05",
    "2026-01-02T03:04:05-05:00", "2026-01-02T03:04:05.123+0530",
    "2026-01-02T03:04:05.123+05", "2026-01-02T03:04:05.123-05:00",
    "2026-01-02T03:04:05.123456+05:30", "2026-01-02 03:04:05",
    "2026-01-02 03:04:05.123", "2026-1-2", "2026-01-02T3:04:05",
    "2026-01-02T00:00:00z", "1970-01-01T00:00:00Z", "2026-01-02T03:04:05+00:00",
    # the other shapes mongod accepts
    "20260301", "03/01/2026", "2026/01/02", "01-02-2026", "12/31/1999 23:59:59",
    "2026-W09-5", "2026-W09", "2026W095", "Jan 2, 2026", "2 Jan 2026",
    "02 Jan 2026", "Tue, 02 Jan 2026",
    # the time zone names mongod accepts
    "2026-01-02T03:04:05 EST", "2026-01-02T03:04:05 CET",
    "2026-01-02T03:04:05 PST", "2026-01-02T03:04:05 EDT",
    "2026-07-02T03:04:05 EST", "2026-07-02T03:04:05 EDT",
    "2026-01-02T03:04:05 (EST)", "2026-01-02T03:04:05 UTC",
    "2026-01-02T03:04:05 (UTC)", "2026-01-02T03:04:05 GMT",
    "2026-01-02T03:04:05 GMT+1", "2026-01-02T03:04:05 GMT-5",
    "2026-01-02 03:04:05 EST", "2026-01-02 03:04:05.123 EST",
    # the shapes mongod refuses
    "", " ", "  ", "\t", "2026  ", "x", "a", "Z", "UTC", "EST", "GMT",
    "xy", "xyz", "abcd", "abcdefg", "abc", "2026", "2026-", "2026-0", "2026-01",
    "2026-01-", "2026-01-0", "2026-01-02T", "2026-01-02T0", "2026-01-02T00",
    "2026-01-02T00:", "2026-01-02T00:0", "2026-01-02T00:00", "2026-01-02T00:00:",
    "2026-01-02T00:00:0", "2026-01-02T00:00:00", "2026-01-02T00:00:00.",
    "-", "--", "---", "/", "//", "1", "12", "123", "1234", "12345", "123456",
    "12345678", "T", "t", "+", "++", "+1", "-1", "2026-01-02T00:00:00+",
    "2026-01-02T00:00:00-", "2026-01-02T00:00:00ZZ", "2026-01-02T00:00:00Z ",
    " 2026-01-02T00:00:00Z", "Jan", "Jan 2", "Jan 2,", "2026 Jan 2",
    "2026-W09-", "2026-13-01", "2026-00-01", "2026-01-32", "2026-01-00",
    "2026-02-30", "2026-02-29", "2024-02-29", "2026-01-02T25:00:00",
    "2026-01-02T03:60:00", "2026-01-02T03:04:60", "2026-01-02T03:04:05,123",
    "2026-01-02T03:04:05 ZZZ", "2026-01-02T03:04:05 America/New_York",
    "2026.01.02", "not-a-date", "now", "today", "tomorrow", "yesterday",
    "+1 day", "-3 hours", "next monday",
]


def answer(db, spec):
    """The value the server answers, or the wording of its refusal."""
    try:
        out = db.command("aggregate", 1,
                         pipeline=[{"$documents": [{"_id": 1}]},
                                   {"$project": {"x": spec}}],
                         cursor={})
        batch = out["cursor"]["firstBatch"]
        return "OK %s" % (batch[0]["x"] if batch else None)
    except Exception as exc:  # noqa: BLE001 - the wording is the measurement
        text = str(exc).split(", full error")[0]
        marker = "Failed to optimize pipeline :: caused by :: "
        if marker in text:
            text = text.split(marker)[-1]
        return "ERR %s" % text


def probe(port, label, out):
    client = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % port,
                         serverSelectionTimeoutMS=5000)
    db = client["probedateformats"]
    for text in DATE_STRINGS:
        for op, spec in (("$toDate", {"$toDate": text}),
                          ("$dateFromString",
                           {"$dateFromString": {"dateString": text}})):
            out.write("=== CASE %s | %s | %s\n" % (label, op, text))
            out.write("    answer: %s\n" % answer(db, spec))
    client.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--mongo-port", type=int, default=27099)
    parser.add_argument("--mongo9-port", type=int, default=27100)
    parser.add_argument("--kryptondb-port", type=int, default=27199)
    parser.add_argument("--out", default="-")
    args = parser.parse_args()
    out = sys.stdout if args.out == "-" else open(args.out, "w")
    try:
        probe(args.mongo_port, "mongod", out)
        probe(args.mongo9_port, "mongo9", out)
        probe(args.kryptondb_port, "kdb", out)
    finally:
        if out is not sys.stdout:
            out.close()


if __name__ == "__main__":
    import sys
    main()
