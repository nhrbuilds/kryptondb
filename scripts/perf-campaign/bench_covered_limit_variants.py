#!/usr/bin/env python3
"""The covered lane's small-limit shapes, measured against the fetch lane.

A covered find with a small limit over a wide range is the shape that found
the covered lane's own walk: the lane collected its whole range before
applying skip and limit, so `limit(100)` over half a collection read every key
in the range -- 10.9 ms against mongod's 0.6 ms. This harness measures that
shape and its neighbours (covered and fetching, sorted and unsorted, with and
without a limit), so a regression in the shared index scan shows up as a ratio.

It seeds its own corpus: 500,000 documents, an index on `i`.

Usage: bench_covered_limit_variants.py [--kryptondb-port 27199]
                                      [--mongo-port 27099] [--rounds 5]
                                      [--out FILE]
"""
from __future__ import annotations

import argparse
import statistics
import sys
import time

from pymongo import MongoClient

import host_budget


N = 500_000
DB = "bench_variants"
# Reps per side per round. Five gave a round whose median moved by a fifth
# between runs, which is what let a round dip below parity when both servers'
# noise lined up; fifteen makes the round's estimate the difference between
# the servers rather than a five-sample draw.
REPS = 15


def seed(client) -> None:
    client.drop_database(DB)
    db = client[DB]
    bulk = []
    for i in range(N):
        bulk.append({"_id": i, "i": i, "s": "v%d" % (i % 100_000), "pad": "x" * 40})
        if len(bulk) == 50_000:
            db.c.insert_many(bulk)
            bulk = []
    if bulk:
        db.c.insert_many(bulk)
    db.c.create_index([("i", 1)])


def one(coll, filt, proj, sort, limit) -> int:
    """One query, returning how many documents it answered."""
    cur = coll.find(filt, proj) if proj is not None else coll.find(filt)
    if sort:
        cur = cur.sort(sort)
    if limit:
        cur = cur.limit(limit)
    return len(list(cur))


def timed(coll, filt, proj, sort, limit) -> float:
    """One timed query, in microseconds."""
    t = time.perf_counter()
    one(coll, filt, proj, sort, limit)
    return (time.perf_counter() - t) * 1e6


HALF = N // 2
COVERED = {"i": 1, "_id": 0}
SHAPES = [
    ("A covered + sort asc + limit 100", {"i": {"$gte": HALF}}, COVERED, [("i", 1)], 100),
    ("B covered + limit 100, no sort", {"i": {"$gte": HALF}}, COVERED, None, 100),
    ("C fetch + sort asc + limit 100", {"i": {"$gte": HALF}}, None, [("i", 1)], 100),
    ("D fetch + limit 100, no sort", {"i": {"$gte": HALF}}, None, None, 100),
    ("E covered + sort desc + limit 100", {"i": {"$gte": HALF}}, COVERED, [("i", -1)], 100),
    ("F covered + sort asc, no limit", {"i": {"$gte": HALF}}, COVERED, [("i", 1)], None),
]


def pace(plan: dict, allow_loaded: bool, max_wait: int = 180) -> int:
    """Wait for the machine to come back under the budget's load ceiling."""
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
    ap.add_argument("--rounds", type=int, default=5)
    ap.add_argument("--out", default=None)
    host_budget.add_arguments(ap)
    args = ap.parse_args()

    plan, pinned, budget_line = host_budget.start(args, need_mb=1024)
    trace = [budget_line]

    sides = [
        ("kryptondb", MongoClient("127.0.0.1", args.kryptondb_port, serverSelectionTimeoutMS=5000)),
        ("mongod", MongoClient("127.0.0.1", args.mongo_port, serverSelectionTimeoutMS=5000)),
    ]
    for _name, client in sides:
        seed(client)

    kcoll = sides[0][1][DB]["c"]
    mcoll = sides[1][1][DB]["c"]
    rounds = {label: {"kryptondb": [], "mongod": []} for label, *_ in SHAPES}
    for r in range(args.rounds):
        waited = pace(plan, args.allow_loaded)
        host = host_budget.read_host()
        trace.append("round %d: load %.2f/%.2f/%.2f before the round%s"
                     % (r + 1, host["load1"], host["load5"], host["load15"],
                        (" (waited %d s for it to settle)" % waited) if waited else ""))
        for label, filt, proj, sort, limit in SHAPES:
            # Both sides warm, then the two servers INTERLEAVE rep by rep: a
            # burst against one server and then the other measures the host's
            # drift, and at ~400 us a round the drift decides the ratio.
            one(kcoll, filt, proj, sort, limit)
            one(mcoll, filt, proj, sort, limit)
            kdb_samples = []
            mongo_samples = []
            for rep in range(REPS):
                if (rep + r) % 2 == 0:
                    kdb_samples.append(timed(kcoll, filt, proj, sort, limit))
                    mongo_samples.append(timed(mcoll, filt, proj, sort, limit))
                else:
                    mongo_samples.append(timed(mcoll, filt, proj, sort, limit))
                    kdb_samples.append(timed(kcoll, filt, proj, sort, limit))
            rounds[label]["kryptondb"].append(statistics.median(kdb_samples))
            rounds[label]["mongod"].append(statistics.median(mongo_samples))

    lines = []
    # Every round, so a dip can be read as a spike on one side rather than
    # guessed at from the summary alone.
    for label, *_ in SHAPES:
        for i, (k, m) in enumerate(zip(rounds[label]["kryptondb"], rounds[label]["mongod"])):
            lines.append("%s | round %d | kryptondb=%.1f us mongod=%.1f us ratio=%.2fx"
                         % (label, i + 1, k, m, m / k))
    for label, *_ in SHAPES:
        kdb = statistics.median(rounds[label]["kryptondb"])
        mongo = statistics.median(rounds[label]["mongod"])
        worst = min(m / k for m, k in zip(rounds[label]["mongod"], rounds[label]["kryptondb"]))
        lines.append("%s :: kryptondb=%.1f us mongod=%.1f us ratio=%.2fx worst=%.2fx"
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
