#!/usr/bin/env python3
"""Measure the single-document and single-query rows a per-op matrix reads as
variance, alone.

`bench_parity` measures every workload once per run, so a single-document row
is one sample of a round trip and a busy host moves it by a factor of two.
This harness measures the rows that read below 1.00 in a matrix run -- a small
`find_one` p95, a huge `insert_one` p50, the `ping` floor that separates the
round trip from the work, the huge range-sort-limit row and the medium
`insert_one` row -- with five alternating rounds inside the host budget.

Usage: bench_per_op_weak.py [--kryptondb-port 27199] [--mongo-port 27099]
                            [--rounds 5] [--out FILE]
"""
from __future__ import annotations

import argparse
import statistics
import sys
import time

from pymongo import MongoClient

import host_budget


SMALL = 1_000
MEDIUM = 50_000
HUGE = 500_000
SAMPLES = 2_000  # a sub-millisecond call, measured for about a fifth of a second
FEW = 20  # the rows whose single sample costs ~200 ms
DB = "bench_weak"


def seed(client, name: str, docs: int) -> None:
    """A fresh collection of `docs` documents, indexed on `i`."""
    db = client[DB]
    db[name].drop()
    bulk = []
    for i in range(docs):
        bulk.append({"_id": i, "i": i, "s": "v%d" % (i % 1000), "pad": "x" * 40})
        if len(bulk) == 50_000:
            db[name].insert_many(bulk)
            bulk = []
    if bulk:
        db[name].insert_many(bulk)
    db[name].create_index([("i", 1)])


def seed_projected(client, name: str, docs: int) -> None:
    """A fresh collection for the projected range row: the shape the per-op
    matrix measures, with the `g` bucket field the projection keeps."""
    db = client[DB]
    db[name].drop()
    bulk = []
    for i in range(docs):
        bulk.append({"_id": i, "i": i, "g": i % 100, "s": "v%d" % (i % 1000),
                     "pad": "x" * 40})
        if len(bulk) == 50_000:
            db[name].insert_many(bulk)
            bulk = []
    if bulk:
        db[name].insert_many(bulk)
    db[name].create_index([("i", 1)])


def pct(samples: list[float], q: float) -> float:
    ordered = sorted(samples)
    return ordered[min(len(ordered) - 1, int(len(ordered) * q))]


def find_one_p95(client) -> float:
    coll = client[DB]["small"]
    samples = []
    for k in range(SAMPLES):
        i = (k * 7919) % SMALL
        t = time.perf_counter()
        coll.find_one({"i": i})
        samples.append((time.perf_counter() - t) * 1e6)
    return pct(samples, 0.95)


def huge_insert_p50(client) -> float:
    coll = client[DB]["huge"]
    samples = []
    for k in range(SAMPLES):
        doc = {"i": HUGE + k, "s": "w%d" % k, "pad": "x" * 40}
        t = time.perf_counter()
        coll.insert_one(doc)
        samples.append((time.perf_counter() - t) * 1e6)
    return pct(samples, 0.5)


def medium_insert_p50(client) -> float:
    coll = client[DB]["medium"]
    samples = []
    for k in range(SAMPLES):
        doc = {"i": MEDIUM + k, "s": "w%d" % k, "pad": "x" * 40}
        t = time.perf_counter()
        coll.insert_one(doc)
        samples.append((time.perf_counter() - t) * 1e6)
    return pct(samples, 0.5)


def huge_range_sort_limit_p50(client) -> float:
    """`range {i:>=half} sort i:1 limit 100` at the huge scale."""
    coll = client[DB]["huge"]
    samples = []
    for _ in range(FEW):
        t = time.perf_counter()
        list(coll.find({"i": {"$gte": HUGE // 2}}, {"i": 1, "_id": 0})
                 .sort("i", 1).limit(100))
        samples.append((time.perf_counter() - t) * 1e6)
    return pct(samples, 0.5)


def medium_sort_desc_limit_p50(client) -> float:
    """`sort s:-1 limit 100` at the medium scale: an in-memory sort that stops
    after the first hundred rows."""
    coll = client[DB]["medium"]
    samples = []
    for _ in range(FEW):
        t = time.perf_counter()
        n = len(list(coll.find({}, {"_id": 0, "i": 1, "s": 1})
                          .sort("s", -1).limit(100)))
        samples.append((time.perf_counter() - t) * 1e6)
    return pct(samples, 0.5)


def huge_projected_range_p50(client) -> float:
    """`project {g,s} i:>=half limit 10000` at the huge scale."""
    coll = client[DB]["huge_proj"]
    samples = []
    for _ in range(FEW):
        t = time.perf_counter()
        n = 0
        for _d in coll.find({"i": {"$gte": HUGE // 2}}, {"g": 1, "s": 1},
                            limit=10_000, batch_size=10_000):
            n += 1
        samples.append((time.perf_counter() - t) * 1e6)
    return pct(samples, 0.5)


def ping_p50(client) -> float:
    samples = []
    for _ in range(SAMPLES):
        t = time.perf_counter()
        client.admin.command("ping")
        samples.append((time.perf_counter() - t) * 1e6)
    return pct(samples, 0.5)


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
        seed(client, "small", SMALL)
        seed(client, "huge", HUGE)
        seed(client, "medium", MEDIUM)
        seed_projected(client, "huge_proj", HUGE)

    shapes = {"small_find_p95": find_one_p95, "huge_ping": ping_p50,
              "huge_insert": huge_insert_p50, "medium_insert": medium_insert_p50,
              "huge_range_sort_limit": huge_range_sort_limit_p50,
              "medium_sort_desc_limit": medium_sort_desc_limit_p50,
              "huge_projected_range": huge_projected_range_p50}
    rounds = {label: {"kryptondb": [], "mongod": []} for label in shapes}

    for r in range(args.rounds):
        waited = pace(plan, args.allow_loaded)
        host = host_budget.read_host()
        trace.append("round %d: load %.2f/%.2f/%.2f before the round%s"
                     % (r + 1, host["load1"], host["load5"], host["load15"],
                        (" (waited %d s for it to settle)" % waited) if waited else ""))
        order = sides if r % 2 == 0 else list(reversed(sides))
        for name, client in order:
            # The corpora are seeded once: re-seeding inside the measured window
            # retires the previous state on KryptonDB and hands the reaper a
            # free to do while the p95 is being sampled, which is a cost of the
            # harness's ordering, not of the read.
            for label, fn in shapes.items():
                if label == "huge_insert":
                    continue  # measured after the ping, so the floor is fresh
                rounds[label][name].append(fn(client))
            rounds["huge_insert"][name].append(huge_insert_p50(client))

    lines = []
    for label in ("small_find_p95", "huge_ping", "huge_insert", "medium_insert",
                  "huge_range_sort_limit", "medium_sort_desc_limit",
                  "huge_projected_range"):
        kdb = statistics.median(rounds[label]["kryptondb"])
        mongo = statistics.median(rounds[label]["mongod"])
        lines.append("%-22s  kryptondb %10.1f us | mongod %10.1f us | ratio %.2fx"
                     % (label, kdb, mongo, mongo / kdb))
    kdb_write = statistics.median(rounds["huge_insert"]["kryptondb"]) - statistics.median(rounds["huge_ping"]["kryptondb"])
    mongo_write = statistics.median(rounds["huge_insert"]["mongod"]) - statistics.median(rounds["huge_ping"]["mongod"])
    lines.append("the write itself adds: kryptondb %.1f us | mongod %.1f us"
                 % (kdb_write, mongo_write))
    trace.append(host_budget.load_after())
    out = "\n".join(lines + [""] + trace) + "\n"
    print(out, end="")
    if args.out:
        with open(args.out, "w") as fh:
            fh.write(out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
