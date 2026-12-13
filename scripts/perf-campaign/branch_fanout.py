#!/usr/bin/env python3
"""Measure disposable branch setup, one test write, and cleanup vs mongod.

This is a local, same-host workload comparison, not a general MongoDB benchmark.
It starts isolated temporary servers, loads the same JSON-lines fixture, creates
one secondary index, fans out N branches, inserts one marker per branch, then
drops every branch. MongoDB's copy baseline uses $out plus index creation.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import pathlib
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from dataclasses import asdict, dataclass

try:
    from pymongo import MongoClient
except ImportError as error:  # pragma: no cover - depends on local environment
    raise SystemExit("Install PyMongo 4.x to run this campaign: python -m pip install pymongo") from error


TEMPLATE_DB = "app"
COLLECTION = "items"


@dataclass
class Sample:
    backend: str
    branches: int
    repeat: int
    branch_create_ms: float
    worker_write_ms: float
    branch_drop_ms: float
    lifecycle_ms: float
    rss_baseline_mib: float
    rss_after_create_mib: float
    rss_after_write_mib: float
    rss_after_drop_mib: float
    verified_documents: int


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def wait_for_mongo(uri: str, process: subprocess.Popen, label: str, timeout: float = 30) -> MongoClient:
    deadline = time.monotonic() + timeout
    client = MongoClient(uri, serverSelectionTimeoutMS=500, connectTimeoutMS=500)
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"{label} exited during startup with code {process.returncode}")
        try:
            client.admin.command("ping")
            return client
        except Exception:
            time.sleep(0.1)
    raise TimeoutError(f"{label} did not become ready within {timeout}s")


def rss_mib(pid: int) -> float:
    try:
        for line in pathlib.Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1]) / 1024
    except OSError:
        pass
    return 0.0


def write_fixture(path: pathlib.Path, docs: int, payload_bytes: int) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    payload = "x" * payload_bytes
    with path.open("w", encoding="utf-8") as output:
        for sequence in range(docs):
            doc = {
                "_id": f"fixture-{sequence:08d}",
                "sequence": sequence,
                "tenant": sequence % 32,
                "active": sequence % 5 != 0,
                "payload": payload,
            }
            output.write(json.dumps(doc, separators=(",", ":")) + "\n")


def run_parallel(count: int, operation, pool: concurrent.futures.ThreadPoolExecutor | None = None) -> None:
    """Run `operation(index)` for every index, concurrently.

    `pool` reuses an executor the caller already owns. The executor's own
    creation and teardown cost is milliseconds — measured at 4.951 ms with
    the pool and 0.453 ms without — so a phase that CREATES its pool charges
    the pool's setup to the operation it is trying to measure. The drop
    phase is the one this matters for: a drop costs a fraction of a
    millisecond, and the pool's setup costs more than the drop.
    """
    if pool is not None:
        futures = [pool.submit(operation, index) for index in range(count)]
        for future in concurrent.futures.as_completed(futures):
            future.result()
        return
    with concurrent.futures.ThreadPoolExecutor(max_workers=count) as owned:
        futures = [owned.submit(operation, index) for index in range(count)]
        for future in concurrent.futures.as_completed(futures):
            future.result()


def measure_kryptondb(client: MongoClient, pid: int, branch_count: int, repeat: int, docs: int) -> Sample:
    admin = client.admin
    names = [f"fanout_{repeat}_{index}" for index in range(branch_count)]
    baseline = rss_mib(pid)
    # ONE executor for the whole sample: creating and tearing one down costs
    # milliseconds, which is more than a drop costs, so a phase that owns its
    # pool would measure the pool.
    pool = concurrent.futures.ThreadPoolExecutor(max_workers=branch_count)
    try:
        started = time.perf_counter()
        run_parallel(branch_count, lambda index: admin.command({"forkDatabase": TEMPLATE_DB, "as": names[index]}), pool)
        created = time.perf_counter()
        after_create = rss_mib(pid)

        def worker(index: int) -> None:
            client[names[index]][COLLECTION].insert_one(
                {"_id": f"branch-marker-{repeat}-{index}", "kind": "branch-marker"}
            )

        run_parallel(branch_count, worker, pool)
        written = time.perf_counter()
        after_write = rss_mib(pid)
        verified = sum(client[name][COLLECTION].count_documents({}) for name in names)
        if verified != branch_count * (docs + 1):
            raise RuntimeError(f"kryptondb verification failed: expected {branch_count * (docs + 1)}, got {verified}")
        for name in names:
            index_names = {index["name"] for index in client[name][COLLECTION].list_indexes()}
            if "tenant_1" not in index_names:
                raise RuntimeError(f"kryptondb branch {name} did not inherit the tenant_1 index")

        # The drop window starts HERE: the verification above (a count and a
        # listIndexes per branch) is not a drop, and charging it to the drop
        # phase is what made the recorded "~6 ms per drop" an artifact.
        drops_started = time.perf_counter()
        run_parallel(branch_count, lambda index: client.admin.command({"dropDatabase": names[index]}), pool)
        dropped = time.perf_counter()
    finally:
        pool.shutdown(wait=True)
    time.sleep(0.25)  # allow kryptondb's asynchronous database reaper to settle
    after_drop = rss_mib(pid)
    return Sample(
        "kryptondb", branch_count, repeat,
        (created - started) * 1000,
        (written - created) * 1000,
        (dropped - drops_started) * 1000,
        (dropped - started) * 1000,
        baseline, after_create, after_write, after_drop, verified,
    )


def measure_mongod(client: MongoClient, pid: int, branch_count: int, repeat: int, docs: int) -> Sample:
    source = client[TEMPLATE_DB][COLLECTION]
    names = [f"fanout_{repeat}_{index}" for index in range(branch_count)]
    baseline = rss_mib(pid)
    # ONE executor for the whole sample, for the same reason as kryptondb's.
    pool = concurrent.futures.ThreadPoolExecutor(max_workers=branch_count)
    try:
        started = time.perf_counter()

        def create(index: int) -> None:
            target = names[index]
            list(source.aggregate([{"$out": {"db": target, "coll": COLLECTION}}], allowDiskUse=True))
            client[target][COLLECTION].create_index([("tenant", 1)], name="tenant_1")

        run_parallel(branch_count, create, pool)
        created = time.perf_counter()
        after_create = rss_mib(pid)

        def worker(index: int) -> None:
            client[names[index]][COLLECTION].insert_one(
                {"_id": f"branch-marker-{repeat}-{index}", "kind": "branch-marker"}
            )

        run_parallel(branch_count, worker, pool)
        written = time.perf_counter()
        after_write = rss_mib(pid)
        verified = sum(client[name][COLLECTION].count_documents({}) for name in names)
        if verified != branch_count * (docs + 1):
            raise RuntimeError(f"mongod verification failed: expected {branch_count * (docs + 1)}, got {verified}")
        for name in names:
            index_names = {index["name"] for index in client[name][COLLECTION].list_indexes()}
            if "tenant_1" not in index_names:
                raise RuntimeError(f"mongod branch {name} is missing the tenant_1 index")

        # The drop window starts HERE, for the same reason as kryptondb's.
        drops_started = time.perf_counter()
        run_parallel(branch_count, lambda index: client.drop_database(names[index]), pool)
        dropped = time.perf_counter()
    finally:
        pool.shutdown(wait=True)
    after_drop = rss_mib(pid)
    return Sample(
        "mongod", branch_count, repeat,
        (created - started) * 1000,
        (written - created) * 1000,
        (dropped - drops_started) * 1000,
        (dropped - started) * 1000,
        baseline, after_create, after_write, after_drop, verified,
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kryptondb-bin", default="target/release/kryptondb")
    parser.add_argument("--mongod-bin", default="mongod")
    parser.add_argument("--docs", type=int, default=10_000)
    parser.add_argument("--payload-bytes", type=int, default=128)
    parser.add_argument("--branches", default="1,10,100")
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--output", type=pathlib.Path)
    args = parser.parse_args()
    kryptondb_bin = shutil.which(args.kryptondb_bin) if os.sep not in args.kryptondb_bin else args.kryptondb_bin
    mongod_bin = shutil.which(args.mongod_bin)
    if not kryptondb_bin or not pathlib.Path(kryptondb_bin).is_file():
        parser.error(f"kryptondb binary not found: {args.kryptondb_bin} (build with cargo build --release -p kryptondb-cli)")
    if not mongod_bin:
        parser.error(f"mongod binary not found: {args.mongod_bin}")
    if args.docs < 1 or args.repeats < 1 or args.payload_bytes < 0:
        parser.error("docs and repeats must be positive; payload-bytes must not be negative")
    try:
        branch_counts = [int(value) for value in args.branches.split(",")]
    except ValueError:
        parser.error("--branches must be comma-separated positive integers")
    if not branch_counts or any(value < 1 for value in branch_counts):
        parser.error("--branches must contain positive integers")

    samples: list[Sample] = []
    with tempfile.TemporaryDirectory(prefix="kryptondb-branch-fanout-") as temporary:
        root = pathlib.Path(temporary)
        fixture = root / "fixture" / TEMPLATE_DB / f"{COLLECTION}.json"
        write_fixture(fixture, args.docs, args.payload_bytes)
        kryptondb_port, mongo_port = free_port(), free_port()
        while mongo_port == kryptondb_port:
            mongo_port = free_port()
        kryptondb_log = (root / "kryptondb.log").open("w+")
        mongo_log = (root / "mongod.log").open("w+")
        (root / "mongodata").mkdir()
        kryptondb_process = subprocess.Popen(
            [kryptondb_bin, "run", "--port", str(kryptondb_port), "--no-socket",
             "--seed", str(fixture.parent.parent)],
            stdout=kryptondb_log, stderr=subprocess.STDOUT,
        )
        mongo_process = subprocess.Popen(
            [mongod_bin, "--dbpath", str(root / "mongodata"), "--port", str(mongo_port),
             "--bind_ip", "127.0.0.1", "--quiet"],
            stdout=mongo_log, stderr=subprocess.STDOUT,
        )
        kryptondb_client = mongo_client = None
        try:
            kryptondb_client = wait_for_mongo(f"mongodb://127.0.0.1:{kryptondb_port}/?directConnection=true", kryptondb_process, "kryptondb")
            mongo_client = wait_for_mongo(f"mongodb://127.0.0.1:{mongo_port}/?directConnection=true", mongo_process, "mongod")
            kryptondb_collection = kryptondb_client[TEMPLATE_DB][COLLECTION]
            mongo_collection = mongo_client[TEMPLATE_DB][COLLECTION]
            expected = args.docs
            if kryptondb_collection.count_documents({}) != expected:
                raise RuntimeError("kryptondb did not load the generated fixture")
            for collection in (kryptondb_collection, mongo_collection):
                collection.create_index([("tenant", 1)], name="tenant_1")
            if mongo_collection.count_documents({}) == 0:
                docs = []
                with fixture.open(encoding="utf-8") as source:
                    for line in source:
                        docs.append(json.loads(line))
                        if len(docs) == 1000:
                            mongo_collection.insert_many(docs, ordered=False)
                            docs.clear()
                if docs:
                    mongo_collection.insert_many(docs, ordered=False)
            if mongo_collection.count_documents({}) != expected:
                raise RuntimeError("mongod seed count does not match kryptondb")
            kryptondb_client.admin.command("ping")
            mongo_client.admin.command("ping")

            print(f"host=local mongod={mongo_client.server_info()['version']} docs={args.docs} payload_bytes={args.payload_bytes} repeats={args.repeats}")
            print("mongod branch method=$out+secondary-index; kryptondb branch method=forkDatabase; marker=1 inserted document per branch")
            for repeat in range(1, args.repeats + 1):
                ordered = [("kryptondb", measure_kryptondb), ("mongod", measure_mongod)]
                if repeat % 2 == 0:
                    ordered.reverse()
                for branch_count in branch_counts:
                    for backend, measure in ordered:
                        if backend == "kryptondb":
                            sample = measure(kryptondb_client, kryptondb_process.pid, branch_count, repeat, args.docs)
                        else:
                            sample = measure(mongo_client, mongo_process.pid, branch_count, repeat, args.docs)
                        samples.append(sample)
                        print(json.dumps(asdict(sample), sort_keys=True), flush=True)
            if args.output:
                args.output.parent.mkdir(parents=True, exist_ok=True)
                args.output.write_text("\n".join(json.dumps(asdict(sample), sort_keys=True) for sample in samples) + "\n", encoding="utf-8")
                print(f"results={args.output}")
        finally:
            if kryptondb_client is not None:
                kryptondb_client.close()
            if mongo_client is not None:
                mongo_client.close()
            for process in (kryptondb_process, mongo_process):
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=8)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()
            kryptondb_log.close()
            mongo_log.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
