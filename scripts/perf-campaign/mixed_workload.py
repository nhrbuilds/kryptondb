#!/usr/bin/env python3
"""Fixed-work concurrency probe with the same four operations on each server.

Example:
  python3 mixed_workload.py --kryptondb-uri mongodb://127.0.0.1:38217 \
    --mongo-uri mongodb://127.0.0.1:37217 --workers 4 --iterations 500
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from time import perf_counter

from pymongo import MongoClient

import host_budget


def run(uri, label, workers, iterations, seed_count):
    client = MongoClient(uri, serverSelectionTimeoutMS=3000)
    client.admin.command("ping")
    db = client["mixed_perf_probe"]
    db.drop_collection("items")
    coll = db["items"]
    coll.insert_many(
        [{"_id": i, "i": i, "value": i * 3} for i in range(seed_count)]
    )
    coll.create_index([("i", 1)])

    def worker(worker_id):
        completed = 0
        timings = {"read": 0.0, "insert": 0.0, "update": 0.0, "delete": 0.0}
        for seq in range(iterations):
            target = (worker_id * iterations + seq) % seed_count
            start = perf_counter()
            if coll.find_one({"i": target}, {"_id": 1}) is None:
                raise RuntimeError(f"{label}: indexed read missed {target}")
            timings["read"] += perf_counter() - start
            key = f"worker-{worker_id}-{seq}"
            start = perf_counter()
            coll.insert_one({"_id": key, "i": target, "value": 0})
            timings["insert"] += perf_counter() - start
            start = perf_counter()
            if coll.update_one({"_id": key}, {"$inc": {"value": 1}}).modified_count != 1:
                raise RuntimeError(f"{label}: update missed {key}")
            timings["update"] += perf_counter() - start
            start = perf_counter()
            if coll.delete_one({"_id": key}).deleted_count != 1:
                raise RuntimeError(f"{label}: delete missed {key}")
            timings["delete"] += perf_counter() - start
            completed += 4
        return completed, timings

    start = perf_counter()
    with ThreadPoolExecutor(max_workers=workers) as pool:
        results = list(pool.map(worker, range(workers)))
    completed = sum(result[0] for result in results)
    timings = {
        operation: sum(result[1][operation] for result in results) / (workers * iterations) * 1000
        for operation in ("read", "insert", "update", "delete")
    }
    elapsed = perf_counter() - start
    remaining = coll.count_documents({})
    sample = coll.find_one({"_id": seed_count // 2})
    if remaining != seed_count or sample != {
        "_id": seed_count // 2,
        "i": seed_count // 2,
        "value": (seed_count // 2) * 3,
    }:
        raise RuntimeError(f"{label}: post-run state mismatch: count={remaining}, sample={sample}")
    client.close()
    return elapsed, completed, completed / elapsed, timings


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kryptondb-uri", default="mongodb://127.0.0.1:28017")
    parser.add_argument("--mongo-uri", default="mongodb://127.0.0.1:27099")
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--iterations", type=int, default=500)
    parser.add_argument("--seed-count", type=int, default=1000)
    parser.add_argument("--out", type=Path)
    host_budget.add_arguments(parser)
    args = parser.parse_args()
    if min(args.workers, args.iterations, args.seed_count) < 1:
        parser.error("workers, iterations, and seed-count must be positive")

    # Pin to part of the machine before the worker threads start, so the
    # host keeps cores to breathe on and the reading is about the servers.
    _, _, budget_line = host_budget.start(args, need_mb=256)

    kryptondb = run(args.kryptondb_uri, "kryptondb", args.workers, args.iterations, args.seed_count)
    mongo = run(args.mongo_uri, "MongoDB", args.workers, args.iterations, args.seed_count)
    body = [
        "# Concurrent mixed workload",
        "",
        f"Workers: {args.workers}; iterations per worker: {args.iterations}; "
        f"seed documents: {args.seed_count}.",
        "Each iteration performs one indexed read, one insert, one update, and one delete.",
        "Both servers passed the post-run count and sample-document checks.",
        "",
        "| Server | Elapsed (s) | Commands | Commands/s |",
        "|---|---:|---:|---:|",
        f"| kryptondb | {kryptondb[0]:.3f} | {kryptondb[1]} | {kryptondb[2]:.0f} |",
        f"| MongoDB | {mongo[0]:.3f} | {mongo[1]} | {mongo[2]:.0f} |",
        f"| kryptondb / MongoDB throughput | n/a | n/a | {kryptondb[2] / mongo[2]:.3f}× |",
        "",
        "Mean client-observed command latency across workers:",
        "",
        "| Operation | kryptondb (ms) | MongoDB (ms) |",
        "|---|---:|---:|",
        *[f"| {op} | {kryptondb[3][op]:.3f} | {mongo[3][op]:.3f} |" for op in ("read", "insert", "update", "delete")],
        "",
        budget_line,
        "",
        host_budget.load_after(),
        "",
    ]
    report = "\n".join(body)
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(report)
    print(report, end="")


if __name__ == "__main__":
    main()
