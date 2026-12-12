#!/usr/bin/env python3
"""Differential: the score two servers give the same text index and query.

For every case, both servers index one value with the same weights and answer
the same `$text` query; the two scores are compared bit for bit, and so is
whether they match at all. A score is a double, so a difference in the last
bit is a difference.

Usage:
  probe_text_rust_diff.py [--mongod-port 27017] [--kdb-port 27118]
"""
from __future__ import annotations

import argparse
import struct
import sys

from pymongo import MongoClient

DB = "probe_small_ports"
FILLER = ["bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel",
          "india", "juliet", "kilo", "lima", "mike"]


def bits(x):
    return struct.pack(">d", float(x)).hex()


def score(client, name, weight, value):
    """The score the server gives the value for the term "alpha", or None."""
    database = client[DB]
    database[name].drop()
    database.command("createIndexes", name,
                     indexes=[{"key": {"t": "text"}, "name": "tx",
                               "weights": {"t": weight}}])
    database[name].insert_many([{"_id": 1, "t": value}])
    out = list(database[name].find({"$text": {"$search": "alpha"}},
                                   {"score": {"$meta": "textScore"}}))
    database[name].drop()
    return out[0]["score"] if out else None


def cases():
    out = []
    for weight in [1, 2, 3, 5, 7, 10]:
        for count in [1, 2, 3, 5]:
            for extra in [0, 1, 2, 5, 10]:
                words = ["alpha"] * count + [FILLER[i] for i in range(extra)]
                out.append((weight, " ".join(words)))
    # the edges the formula has to get right
    out += [
        (1, "alpha"),
        (5, "alpha"),
        (7, "Alpha"),
        (3, "ALPHA"),
        (2, "alpha "),
        (4, " alpha"),
        (1, "the quick brown fox"),
        (1, "the quick brown fox jumps over the lazy dog"),
        (1, "alpha the"),
        (6, "alpha,alpha;alpha"),
        (1, "alpha-alpha"),
        (2, "alpha alpha alpha alpha alpha"),
        (9, "alpha bravo charlie delta echo"),
    ]
    return out


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongod-port", type=int, default=27017)
    ap.add_argument("--kdb-port", type=int, default=27118)
    args = ap.parse_args()

    mongo = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.mongod_port,
                        serverSelectionTimeoutMS=5000)
    kdb = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.kdb_port,
                      serverSelectionTimeoutMS=5000)
    mongo.admin.command("ping")
    kdb.admin.command("ping")

    bad = 0
    all_cases = cases()
    for index, (weight, value) in enumerate(all_cases):
        name = "ts_diff_%d" % index
        want = score(mongo, name, weight, value)
        got = score(kdb, name, weight, value)
        if want is None or got is None:
            if want is not got:
                bad += 1
                print("MATCH DIFFERS w=%s value=%r: mongod=%r kryptondb=%r"
                      % (weight, value, want, got))
            continue
        if bits(want) != bits(got):
            bad += 1
            print("MISMATCH w=%s value=%r: mongod=%r (%s) kryptondb=%r (%s)"
                  % (weight, value, want, bits(want), got, bits(got)))

    print("%d cases, %d mismatches" % (len(all_cases), bad))
    mongo.close()
    kdb.close()
    return 0 if not bad else 1


if __name__ == "__main__":
    sys.exit(main())
