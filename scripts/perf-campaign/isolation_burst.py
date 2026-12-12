#!/usr/bin/env python3
"""Measure branch isolation and burst behaviour against a running KryptonDB.

Two questions a disposable-branch runtime has to answer with numbers:

  isolation  While one branch runs a heavy multi-connection workload, what does
             a quiet branch's p99 latency become? KryptonDB has no per-branch
             connection cap today, only one process-wide budget, so this is the
             baseline that shows how much a noisy agent can hurt its neighbours.

  burst      What happens when many branches are requested at once? Counts
             errors and drain time, because a burst that fails is worse than a
             burst that is slow.

Both modes talk to a server the caller has already started.

ISOLATION CAVEAT, and why this file spawns a subprocess: the noisy workload runs
in a SEPARATE PROCESS from the quiet sampler. An earlier version ran both in one
process, and the quiet branch's measured p99 was dominated by Python's GIL --
fifty busy threads starving the sampler thread -- rather than by anything the
server did. A number produced that way says nothing about branch isolation.
"""

from __future__ import annotations

import argparse
import json
import os
import signal
import statistics
import subprocess
import sys
import threading
import time
from pathlib import Path

try:
    from pymongo import MongoClient
except ImportError as error:  # pragma: no cover - depends on local environment
    raise SystemExit("Install PyMongo 4.x: python -m pip install pymongo") from error


TEMPLATE_DB = "app"
COLLECTION = "items"


def percentile(values: list[float], fraction: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    index = min(len(ordered) - 1, int(len(ordered) * fraction))
    return ordered[index]


def seed_template(uri: str, docs: int) -> None:
    client = MongoClient(uri, serverSelectionTimeoutMS=5000)
    coll = client[TEMPLATE_DB][COLLECTION]
    coll.drop()
    coll.insert_many(
        [{"_id": i, "i": i, "value": i * 3} for i in range(docs)], ordered=False
    )
    coll.create_index([("i", 1)], name="i_1")
    client.close()


def run_noisy(uri: str, connections: int, docs: int, status_path: Path) -> int:
    """Saturate one branch until SIGTERM, then write a status file.

    Runs as its own process so its threads cannot contend for the GIL with the
    quiet sampler in the parent.
    """
    stop = threading.Event()
    errors: list[str] = []
    ops = [0] * connections
    lock = threading.Lock()

    def handle_signal(_signum, _frame):
        stop.set()

    signal.signal(signal.SIGTERM, handle_signal)
    signal.signal(signal.SIGINT, handle_signal)

    def worker(worker_id: int) -> None:
        client = MongoClient(uri, serverSelectionTimeoutMS=5000)
        coll = client["noisy"][COLLECTION]
        sequence = 0
        local_ops = 0
        try:
            while not stop.is_set():
                key = f"noisy-{worker_id}-{sequence}"
                coll.insert_one({"_id": key, "i": sequence % docs, "value": 0})
                coll.update_one({"_id": key}, {"$inc": {"value": 1}})
                sequence += 1
                local_ops += 2
        except Exception as error:  # noqa: BLE001 - reported, not raised
            with lock:
                errors.append(f"worker {worker_id}: {error}")
        finally:
            with lock:
                ops[worker_id] = local_ops
            client.close()

    threads = [threading.Thread(target=worker, args=(index,)) for index in range(connections)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()

    status_path.parent.mkdir(parents=True, exist_ok=True)
    status_path.write_text(
        json.dumps(
            {"operations": sum(ops), "errors": len(errors), "error_sample": errors[:3]},
            sort_keys=True,
        )
        + "\n",
        encoding="utf-8",
    )
    return 0


def measure_isolation(
    uri: str, noisy_connections: int, quiet_ops: int, docs: int, warmup: float
) -> dict:
    admin = MongoClient(uri, serverSelectionTimeoutMS=5000)
    for name in ("quiet", "noisy"):
        admin.drop_database(name)
        admin.admin.command({"forkDatabase": TEMPLATE_DB, "as": name})
    admin.close()

    quiet = MongoClient(uri, serverSelectionTimeoutMS=5000)
    quiet_coll = quiet["quiet"][COLLECTION]

    def quiet_sample(ops: int) -> list[float]:
        latencies: list[float] = []
        for sequence in range(ops):
            target = sequence % docs
            started = time.perf_counter()
            if quiet_coll.find_one({"i": target}, {"_id": 1}) is None:
                raise RuntimeError(f"quiet branch missed document {target}")
            latencies.append((time.perf_counter() - started) * 1000)
        return latencies

    baseline = quiet_sample(quiet_ops)

    status_path = Path(os.environ.get("KRYPTONDB_ISOLATION_STATUS", "/tmp/kryptondb-isolation-status.json"))
    if status_path.exists():
        status_path.unlink()

    child = subprocess.Popen(
        [
            sys.executable, "-B", os.path.abspath(__file__),
            "--mode", "noisy",
            "--uri", uri,
            "--noisy-connections", str(noisy_connections),
            "--docs", str(docs),
            "--status", str(status_path),
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    try:
        time.sleep(warmup)  # let the noisy branch reach steady state before sampling
        loaded = quiet_sample(quiet_ops)
    finally:
        child.terminate()
        try:
            child.wait(timeout=15)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()

    noisy_status = {}
    if status_path.exists():
        try:
            noisy_status = json.loads(status_path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            noisy_status = {}
        status_path.unlink(missing_ok=True)

    quiet.close()
    admin = MongoClient(uri, serverSelectionTimeoutMS=5000)
    for name in ("quiet", "noisy"):
        admin.drop_database(name)
    admin.close()

    return {
        "mode": "isolation",
        "noisy_process": "separate",
        "noisy_connections": noisy_connections,
        "quiet_ops": quiet_ops,
        "baseline_p50_ms": percentile(baseline, 0.50),
        "baseline_p99_ms": percentile(baseline, 0.99),
        "loaded_p50_ms": percentile(loaded, 0.50),
        "loaded_p99_ms": percentile(loaded, 0.99),
        "p99_ratio": (
            percentile(loaded, 0.99) / percentile(baseline, 0.99)
            if percentile(baseline, 0.99)
            else 0.0
        ),
        "baseline_mean_ms": statistics.fmean(baseline) if baseline else 0.0,
        "loaded_mean_ms": statistics.fmean(loaded) if loaded else 0.0,
        "noisy_operations": noisy_status.get("operations", 0),
        "noisy_errors": noisy_status.get("errors", 0),
        "noisy_error_sample": noisy_status.get("error_sample", []),
    }


def measure_burst(uri: str, branches: int, docs: int) -> dict:
    admin = MongoClient(uri, serverSelectionTimeoutMS=10000)
    names = [f"burst_{index}" for index in range(branches)]
    errors: list[str] = []
    lock = threading.Lock()
    barrier = threading.Barrier(branches)

    def create(name: str) -> None:
        client = MongoClient(uri, serverSelectionTimeoutMS=10000)
        try:
            barrier.wait(timeout=30)
            client.admin.command({"forkDatabase": TEMPLATE_DB, "as": name})
        except Exception as error:  # noqa: BLE001 - counted, not raised
            with lock:
                errors.append(f"{name}: {error}")
        finally:
            client.close()

    threads = [threading.Thread(target=create, args=(name,)) for name in names]
    started = time.perf_counter()
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    drained = time.perf_counter()

    live = 0
    for name in names:
        try:
            if admin[name][COLLECTION].count_documents({}) == docs:
                live += 1
        except Exception:  # noqa: BLE001 - a failed branch is a failure
            pass

    for name in names:
        try:
            admin.drop_database(name)
        except Exception:  # noqa: BLE001 - cleanup is best effort
            pass
    admin.close()

    return {
        "mode": "burst",
        "requested": branches,
        "errors": len(errors),
        "error_sample": errors[:3],
        "served_correctly": live,
        "drain_seconds": drained - started,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--uri", default="mongodb://127.0.0.1:27017/?directConnection=true")
    parser.add_argument("--mode", choices=("isolation", "burst", "noisy"), required=True)
    parser.add_argument("--docs", type=int, default=1000)
    parser.add_argument("--noisy-connections", type=int, default=50)
    parser.add_argument("--quiet-ops", type=int, default=2000)
    parser.add_argument("--warmup", type=float, default=1.0)
    parser.add_argument("--branches", type=int, default=500)
    parser.add_argument("--status", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()

    if args.mode == "noisy":
        if args.status is None:
            parser.error("--mode noisy requires --status")
        return run_noisy(args.uri, args.noisy_connections, args.docs, args.status)

    seed_template(args.uri, args.docs)
    if args.mode == "isolation":
        result = measure_isolation(
            args.uri, args.noisy_connections, args.quiet_ops, args.docs, args.warmup
        )
    else:
        result = measure_burst(args.uri, args.branches, args.docs)

    print(json.dumps(result, sort_keys=True))
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(result, sort_keys=True) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
