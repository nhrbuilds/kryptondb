#!/usr/bin/env python3
"""The mixed workload, driven by several CLIENT PROCESSES.

Why this exists: `mixed_workload.py` drives the workload from ONE Python
process, so the GIL caps the client long before the server does. On this host
each command then costs ~3 ms of wall time while the server's own service time
is ~10 us, and every server-side difference drowns in the client. This variant
spreads the same four operations (an indexed read, an insert, an update and a
delete) over N processes, each with its own connection, so the client is not
the bottleneck and the wire path is what gets measured.

The work is the same as `mixed_workload.py`, the checks are the same, and the
Post-run state check still runs: the collection must hold exactly the seed
documents again.

Example:
  python3 mixed_workload_mp.py --kryptondb-uri mongodb://127.0.0.1:27199 \\
    --mongo-uri mongodb://127.0.0.1:27099 --processes 8 --threads 2 \\
    --iterations 500 --seed-count 1000
"""

import argparse
import multiprocessing as mp
import time
from pathlib import Path

from pymongo import MongoClient

import host_budget

DB = "mixed_perf_probe"
COLL = "items"


def seed(client, seed_count):
    db = client[DB]
    db.drop_collection(COLL)
    coll = db[COLL]
    coll.insert_many(
        [{"_id": i, "i": i, "value": i * 3} for i in range(seed_count)]
    )
    coll.create_index([("i", 1)])


def worker(uri, process_id, thread_id, iterations, seed_count):
    """One client thread: read, insert, update, delete, in that order."""
    client = MongoClient(uri, serverSelectionTimeoutMS=3000)
    coll = client[DB][COLL]
    done = 0
    for seq in range(iterations):
        target = (process_id * 977 + thread_id * 31 + seq) % seed_count
        if coll.find_one({"i": target}, {"_id": 1}) is None:
            raise RuntimeError(f"indexed read missed {target}")
        key = f"p{process_id}-t{thread_id}-{seq}"
        coll.insert_one({"_id": key, "i": target, "value": 0})
        if coll.update_one({"_id": key}, {"$inc": {"value": 1}}).modified_count != 1:
            raise RuntimeError(f"update missed {key}")
        if coll.delete_one({"_id": key}).deleted_count != 1:
            raise RuntimeError(f"delete missed {key}")
        done += 4
    client.close()
    return done


def run(uri, label, processes, threads, iterations, seed_count):
    client = MongoClient(uri, serverSelectionTimeoutMS=3000)
    client.admin.command("ping")
    seed(client, seed_count)

    jobs = [
        (uri, pid, tid, iterations, seed_count)
        for pid in range(processes)
        for tid in range(threads)
    ]
    started = time.perf_counter()
    with mp.get_context("spawn").Pool(processes=processes) as pool:
        results = pool.starmap(worker, jobs)
    elapsed = time.perf_counter() - started
    completed = sum(results)

    remaining = client[DB][COLL].count_documents({})
    sample = client[DB][COLL].find_one({"_id": seed_count // 2})
    if remaining != seed_count or sample != {
        "_id": seed_count // 2,
        "i": seed_count // 2,
        "value": (seed_count // 2) * 3,
    }:
        raise RuntimeError(
            f"{label}: post-run state mismatch: count={remaining}, sample={sample}"
        )
    client.close()
    return elapsed, completed, completed / elapsed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kryptondb-uri", default="mongodb://127.0.0.1:28017")
    parser.add_argument("--mongo-uri", default="mongodb://127.0.0.1:27099")
    parser.add_argument("--processes", type=int, default=8)
    parser.add_argument("--threads", type=int, default=2)
    parser.add_argument("--iterations", type=int, default=500)
    parser.add_argument("--seed-count", type=int, default=1000)
    parser.add_argument("--out", type=Path)
    parser.add_argument(
        "--compare-label",
        default="MongoDB",
        help="what the second server is, for the report (it is not always MongoDB)",
    )
    parser.add_argument(
        "--kryptondb-label",
        default="kryptondb",
        help="what the first server is, for the report",
    )
    host_budget.add_arguments(parser)
    args = parser.parse_args()
    if min(args.processes, args.threads, args.iterations, args.seed_count) < 1:
        parser.error("processes, threads, iterations and seed-count must be positive")

    # Pin to part of the machine BEFORE any client process exists, so the
    # whole pool is confined and the host keeps cores to breathe on.
    # ~64 MB per client process plus the seed set, so the run is refused
    # when the machine cannot spare it.
    _, _, budget_line = host_budget.start(args, need_mb=256 + 64 * args.processes)

    workers = args.processes * args.threads
    kryptondb = run(
        args.kryptondb_uri, "kryptondb", args.processes, args.threads, args.iterations, args.seed_count
    )
    mongo = run(
        args.mongo_uri, "MongoDB", args.processes, args.threads, args.iterations, args.seed_count
    )
    body = [
        "# Concurrent mixed workload, multiple client processes",
        "",
        f"Client processes: {args.processes}; threads per process: {args.threads}; "
        f"workers in total: {workers}; iterations per worker: {args.iterations}; "
        f"seed documents: {args.seed_count}.",
        "",
        "Each worker performs one indexed read, one insert, one update and one delete.",
        "Both servers passed the post-run count and sample-document checks.",
        "",
        "| Server | Elapsed (s) | Commands | Commands/s |",
        "|---|---:|---:|---:|",
        f"| {args.kryptondb_label} | {kryptondb[0]:.3f} | {kryptondb[1]} | {kryptondb[2]:.0f} |",
        f"| {args.compare_label} | {mongo[0]:.3f} | {mongo[1]} | {mongo[2]:.0f} |",
        f"| {args.kryptondb_label} / {args.compare_label} throughput | n/a | n/a | "
        f"{kryptondb[2] / mongo[2]:.3f}x |",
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
