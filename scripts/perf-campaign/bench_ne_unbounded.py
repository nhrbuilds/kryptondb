#!/usr/bin/env python3
"""Measure the UNBOUNDED `$ne` shapes: a find with no limit, updateMany and
deleteMany, on a 100k-document corpus.

The bounded shapes live in `bench_covered_find_raw.py`; these are the ones a
`count`-style index-entry lane would have to serve, so they answer the
roadmap's "extend the count byte lanes to find, update and delete" line.

The corpus is re-seeded before every shape and before every rep of the two
write shapes, so a write measures a write and not a leftover.

Usage: bench_ne_unbounded.py [--kryptondb-port 27199] [--mongo-port 27099]
                              [--rounds 3] [--out FILE]
"""
from __future__ import annotations

import argparse
import statistics
import sys
import time

from bson.codec_options import CodecOptions
from bson.raw_bson import RawBSONDocument
from pymongo import MongoClient


N = 100_000
CARD = 20_000
DB = "bench_ne"


def seed(client):
    client.drop_database(DB)
    db = client[DB]
    bulk = []
    for i in range(N):
        bulk.append({"_id": i, "i": i, "s": "v%d" % (i % CARD), "pad": "x" * 40})
        if len(bulk) == 50_000:
            db.c.insert_many(bulk)
            bulk = []
    if bulk:
        db.c.insert_many(bulk)
    db.c.create_index([("i", 1)])
    db.c.create_index([("s", 1)])


def find_unbounded(coll):
    n = 0
    for _ in coll.find({"i": {"$ne": 0}}, {"i": 1, "_id": 0}):
        n += 1
    return n


SHAPES = [
    ("find $ne i, no limit", "find"),
    ("updateMany $ne i", "update"),
    ("deleteMany $ne i", "delete"),
]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--rounds", type=int, default=3)
    ap.add_argument("--reps", type=int, default=3)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    sides = [
        ("kryptondb", MongoClient("127.0.0.1", args.kryptondb_port, serverSelectionTimeoutMS=5000)),
        ("mongod", MongoClient("127.0.0.1", args.mongo_port, serverSelectionTimeoutMS=5000)),
    ]
    rounds = {label: {"kryptondb": [], "mongod": []} for label, _ in SHAPES}

    for r in range(args.rounds):
        order = sides if r % 2 == 0 else list(reversed(sides))
        for name, client in order:
            db = client[DB]
            coll = db.get_collection("c", codec_options=CodecOptions(document_class=RawBSONDocument))
            for label, kind in SHAPES:
                seed(client)
                samples = []
                for _ in range(args.reps):
                    t = time.perf_counter()
                    if kind == "find":
                        n = find_unbounded(coll)
                    elif kind == "update":
                        n = db.c.update_many({"i": {"$ne": 0}}, {"$set": {"t": 1}}).modified_count
                        seed(client)
                    else:
                        n = db.c.delete_many({"i": {"$ne": 0}}).deleted_count
                        seed(client)
                    samples.append((time.perf_counter() - t) * 1000.0)
                    if n != N - 1:
                        print("%s on %s answered %d, expected %d" % (label, name, n, N - 1))
                        return 1
                rounds[label][name].append(statistics.median(samples))

    lines = []
    # Every round, so the raw file carries the spread and not only a median.
    for label, _kind in SHAPES:
        for i, (k, m) in enumerate(zip(rounds[label]["kryptondb"],
                                       rounds[label]["mongod"])):
            lines.append("%s | round %d | kryptondb=%.1f ms mongod=%.1f ms ratio=%.2fx"
                         % (label, i + 1, k, m, m / k))
    for label, _kind in SHAPES:
        kdb = statistics.median(rounds[label]["kryptondb"])
        mongo = statistics.median(rounds[label]["mongod"])
        worst = min(m / k for m, k in zip(rounds[label]["mongod"], rounds[label]["kryptondb"]))
        lines.append("%s :: kryptondb=%.1f ms mongod=%.1f ms ratio=%.2fx worst=%.2fx"
                     % (label, kdb, mongo, mongo / kdb, worst))
    out = "\n".join(lines) + "\n"
    print(out, end="")
    if args.out:
        with open(args.out, "w") as fh:
            fh.write(out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
