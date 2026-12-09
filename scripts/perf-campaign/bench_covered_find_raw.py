#!/usr/bin/env python3
"""Measure the covered / index-only find shapes against mongod, server side.

The mongosh harness (`bench_covered_find.js`) converts every document into
a JavaScript object, and that client cost is larger than the server's. This
harness reads RAW BSON documents off the cursor instead, so the number is
the server's own work: three alternating rounds, the p50 of five reps after
a warm run, exactly like the count/distinct harness.

Usage: bench_covered_find_raw.py [--kryptondb-port 27199] [--mongo-port 27099]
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

import host_budget


# The shapes: two a covered index can answer (one numeric, one string), one
# it cannot (the projection names a field that is not in the key), and the
# two `$ne` shapes the roadmap asks about -- the lanes `count` answers from
# index entries, measured for `find`.
SHAPES = [
    ("covered range i>=0 limit 100k", {"i": {"$gte": 0}}, {"i": 1, "_id": 0}, 100000),
    ("covered range s>=v1 limit 100k", {"s": {"$gte": "v1"}}, {"s": 1, "_id": 0}, 100000),
    ("uncovered range i>=0 limit 100k", {"i": {"$gte": 0}}, {"pad": 1, "_id": 0}, 100000),
    ("find $ne i limit 100k", {"i": {"$ne": 0}}, {"i": 1, "_id": 0}, 100000),
    ("find $ne s limit 100k", {"s": {"$ne": "v0"}}, {"s": 1, "_id": 0}, 100000),
]


def drain(coll, filt, proj, limit):
    n = 0
    for _ in coll.find(filt, proj, limit=limit):
        n += 1
    return n


def pace(plan: dict, allow_loaded: bool, max_wait: int = 180) -> int:
    """Wait for the machine to come back under the budget's load ceiling.

    `load1` is a lagging one-minute average, so the previous round keeps the
    machine above the ceiling for minutes afterwards; measuring then would
    describe the previous round's residue rather than the two servers.
    Returns the seconds waited.
    """
    waited = 0
    while host_budget.read_host()["load1"] > plan["load_ceiling"]:
        if allow_loaded or waited >= max_wait:
            break
        time.sleep(5)
        waited += 5
    if not allow_loaded and host_budget.read_host()["load1"] > plan["load_ceiling"]:
        raise SystemExit(
            "refusing to benchmark a busy machine: load average %.2f is still "
            "above the ceiling %s after waiting %d s.\nPass --allow-loaded to run "
            "anyway (the result file will record that it was forced)."
            % (host_budget.read_host()["load1"], plan["load_ceiling"], waited))
    return waited

def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--rounds", type=int, default=3)
    ap.add_argument("--out", default=None)
    host_budget.add_arguments(ap)
    args = ap.parse_args()

    plan, pinned, budget_line = host_budget.start(args, need_mb=1024)
    trace = [budget_line]

    sides = [
        ("kryptondb", MongoClient("127.0.0.1", args.kryptondb_port, serverSelectionTimeoutMS=5000)),
        ("mongod", MongoClient("127.0.0.1", args.mongo_port, serverSelectionTimeoutMS=5000)),
    ]
    colls = {
        name: client["bench_covered"].get_collection(
            "c", codec_options=CodecOptions(document_class=RawBSONDocument))
        for name, client in sides
    }

    rounds = {label: {"kryptondb": [], "mongod": []} for label, *_ in SHAPES}
    for r in range(args.rounds):
        waited = pace(plan, args.allow_loaded)
        host = host_budget.read_host()
        trace.append("round %d: load %.2f/%.2f/%.2f before the round%s"
                     % (r + 1, host["load1"], host["load5"], host["load15"],
                        (" (waited %d s for it to settle)" % waited) if waited else ""))
        order = sides if r % 2 == 0 else list(reversed(sides))
        for name, _client in order:
            coll = colls[name]
            for label, filt, proj, limit in SHAPES:
                drain(coll, filt, proj, limit)  # warm
                samples = []
                for _ in range(5):
                    t = time.perf_counter()
                    n = drain(coll, filt, proj, limit)
                    samples.append((time.perf_counter() - t) * 1000.0)
                if n != limit:
                    print("%s returned %d documents, expected %d" % (label, n, limit))
                    return 1
                rounds[label][name].append(statistics.median(samples))

    lines = []
    for label, _f, _p, _l in SHAPES:
        kdb = statistics.median(rounds[label]["kryptondb"])
        mongo = statistics.median(rounds[label]["mongod"])
        worst = min(m / k for m, k in zip(rounds[label]["mongod"], rounds[label]["kryptondb"]))
        lines.append("%s :: kryptondb=%.1f ms mongod=%.1f ms ratio=%.2fx worst=%.2fx"
                     % (label, kdb, mongo, mongo / kdb, worst))
    trace.append(host_budget.load_after())
    out = "\n".join(lines + [""] + trace) + "\n"
    print(out, end="")
    if args.out:
        with open(args.out, "w") as fh:
            fh.write(out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
