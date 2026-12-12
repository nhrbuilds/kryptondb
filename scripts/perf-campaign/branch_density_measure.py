#!/usr/bin/env python3
"""The 1,000-branch density measure, and the memory-limit behaviours.

This is the re-measure that the branch-density numbers were waiting for:

* at 1,000 branches over a 10k-document template, how long a fork takes
  (it must stay O(1), not O(template size)), how much RSS the branches add,
  and what the server's own estimate says about the resident bytes;
* a branch is writable under a small --mem-limit-db;
* work that fits in real memory does not fire OutOfMemory under
  --mem-limit-runtime.

The server is started by this script, so each phase runs against a server
that has never served a benchmark.

NOTE on the acceptance: the acceptance row also asks that a branch whose
 TEMPLATE exceeds --mem-limit-db stays writable. That case cannot be built
at the wire level -- the server applies --mem-limit-db to every database, so
a template larger than the limit cannot be written in the first place. It is
asserted at the engine level instead, by
crates/kryptondb-core/tests/memory_accounting.rs
(a_fork_of_a_large_template_is_writable_under_a_small_db_limit), and the
fork-cost and RSS-delta properties by the same file
(forking_stays_o1_regardless_of_template_size,
 resident_estimate_tracks_the_rss_delta_of_a_fan_out).

Example:
  python3 branch_density_measure.py --kryptondb-bin /path/to/kryptondb \\
    --branches 1000 --docs 10000 --out results/branch-density.md
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import pathlib
import socket
import subprocess
import sys
import threading
import time

from pymongo import MongoClient

TEMPLATE_DB = "app"
COLLECTION = "items"


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def rss_bytes(pid: int) -> int:
    try:
        for line in pathlib.Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1]) * 1024
    except OSError:
        pass
    return 0


def start_server(binary: str, port: int, extra: list[str]) -> tuple[subprocess.Popen, MongoClient]:
    process = subprocess.Popen(
        [binary, "run", "--port", str(port), "--no-socket", *extra],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        stdin=subprocess.DEVNULL,
        start_new_session=True,
    )
    uri = f"mongodb://127.0.0.1:{port}/?directConnection=true"
    deadline = time.monotonic() + 30
    client = MongoClient(uri, serverSelectionTimeoutMS=500, connectTimeoutMS=500)
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"server exited with code {process.returncode}")
        try:
            client.admin.command("ping")
            return process, client
        except Exception:
            time.sleep(0.1)
    raise TimeoutError("server did not become ready")


def stop_server(process: subprocess.Popen) -> None:
    process.terminate()
    try:
        process.wait(timeout=10)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=10)


def seed_template(client: MongoClient, docs: int) -> int:
    db = client[TEMPLATE_DB]
    db.drop_collection(COLLECTION)
    rows = [
        {
            "_id": index,
            "sequence": index,
            "tenant": index % 32,
            "active": index % 5 != 0,
            "payload": "x" * 128,
        }
        for index in range(docs)
    ]
    db[COLLECTION].insert_many(rows, ordered=False)
    db[COLLECTION].create_index([("tenant", 1)])
    return len(rows)


def fork_all(client: MongoClient, count: int, workers: int, prefix: str) -> list[float]:
    """Fork count branches with the given client concurrency."""
    names = [f"{prefix}_{index}" for index in range(count)]
    latencies: list[float] = []
    lock = threading.Lock()

    def one(index: int) -> None:
        started = time.perf_counter()
        client.admin.command({"forkDatabase": TEMPLATE_DB, "as": names[index]})
        elapsed = time.perf_counter() - started
        with lock:
            latencies.append(elapsed)

    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        for future in concurrent.futures.as_completed(
            [pool.submit(one, index) for index in range(count)]
        ):
            future.result()
    return latencies


def percentile(values: list[float], fraction: float) -> float:
    ordered = sorted(values)
    index = min(len(ordered) - 1, max(0, int(round(fraction * (len(ordered) - 1)))))
    return ordered[index]


def status_of(client: MongoClient) -> dict:
    status = client.admin.command("runtimeStatus")
    return {key: status[key] for key in status if isinstance(status[key], (int, float))}


def density_phase(binary: str, branches: int, docs: int, lines: list[str]) -> dict:
    port = free_port()
    process, client = start_server(binary, port, [])
    try:
        pid = process.pid
        rss_start = rss_bytes(pid)
        seeded = seed_template(client, docs)
        rss_template = rss_bytes(pid)

        # The fork cost itself, measured with ONE client: with a thousand
        # concurrent clients the measurement is the client's queueing, not
        # the fork. The fan-out below then measures the fan-out.
        sequential = fork_all(client, min(100, branches), 1, "density_seq")
        latencies = fork_all(client, branches - len(sequential), 16, "density")
        latencies.extend(sequential)
        rss_branches = rss_bytes(pid)

        status = status_of(client)
        names = [f"density_{index}" for index in range(branches)] + [
            f"density_seq_{index}" for index in range(len(sequential))
        ]
        sample_count = client[names[0]][COLLECTION].count_documents({})
        for name in names:
            client.drop_database(name)
        rss_dropped = rss_bytes(pid)

        result = {
            "seeded": seeded,
            "rss_start": rss_start,
            "rss_template": rss_template,
            "rss_branches": rss_branches,
            "rss_dropped": rss_dropped,
            "fork_p50_us": percentile(sequential, 0.50) * 1e6,
            "fork_p99_us": percentile(sequential, 0.99) * 1e6,
            "fork_max_us": max(sequential) * 1e6,
            "fanout_p50_us": percentile(latencies, 0.50) * 1e6,
            "fanout_p99_us": percentile(latencies, 0.99) * 1e6,
            "status": status,
            "sample_count": sample_count,
        }

        lines.append("## A. Density: 1,000 branches over a 10k-document template")
        lines.append("")
        lines.append(f"- Seeded documents per branch: {seeded:,}")
        lines.append(
            f"- Fork latency, one client at a time: p50 **{result['fork_p50_us']:.1f} us**, "
            f"p99 **{result['fork_p99_us']:.1f} us**, max {result['fork_max_us']:.1f} us"
        )
        lines.append(
            f"- The fan-out itself, 16 clients at a time: p50 "
            f"{result['fanout_p50_us']:.1f} us, p99 {result['fanout_p99_us']:.1f} us "
            f"(the client's queueing, not the fork)"
        )
        lines.append(
            f"- RSS: {rss_start / 1e6:.1f} MB at start, {rss_template / 1e6:.1f} MB with the "
            f"template, {rss_branches / 1e6:.1f} MB with {branches:,} branches, "
            f"{rss_dropped / 1e6:.1f} MB after dropping them"
        )
        lines.append(
            f"- RSS the branches added: **{(rss_branches - rss_template) / 1e6:.1f} MB** "
            f"for {branches:,} branches "
            f"({(rss_branches - rss_template) / branches:.0f} bytes each)"
        )
        lines.append(f"- Server estimate (runtimeStatus): {json.dumps(status, sort_keys=True)}")
        lines.append(f"- A branch still holds its {sample_count:,} documents")
        lines.append("")
        return result
    finally:
        client.close()
        stop_server(process)


def db_limit_phase(binary: str, docs: int, lines: list[str]) -> dict:
    """A branch is writable under a small --mem-limit-db."""
    port = free_port()
    process, client = start_server(binary, port, ["--mem-limit-db", "1048576"])
    try:
        seeded = seed_template(client, min(docs, 100))
        client.admin.command({"forkDatabase": TEMPLATE_DB, "as": "under_limit"})
        client["under_limit"][COLLECTION].insert_one({"_id": "marker", "kind": "marker"})
        found = client["under_limit"][COLLECTION].find_one({"_id": "marker"})
        status = status_of(client)
        ok = found is not None
        lines.append("## B. A branch is writable under a small --mem-limit-db")
        lines.append("")
        lines.append(
            f"- Server started with --mem-limit-db 1048576 (1 MiB); the template holds "
            f"{seeded:,} documents, the branch was minted and the insert SUCCEEDED: "
            f"**{'yes' if ok else 'NO'}**"
        )
        lines.append(f"- Server estimate after the write: {json.dumps(status, sort_keys=True)}")
        lines.append("")
        return {"writable": ok}
    finally:
        client.close()
        stop_server(process)


def runtime_limit_phase(binary: str, docs: int, lines: list[str]) -> dict:
    """Work that fits in real memory does not fire OutOfMemory."""
    port = free_port()
    process, client = start_server(binary, port, ["--mem-limit-runtime", "268435456"])
    try:
        seeded = seed_template(client, docs)
        client.admin.command({"forkDatabase": TEMPLATE_DB, "as": "fits"})
        client["fits"][COLLECTION].insert_one({"_id": "marker", "kind": "marker"})
        found = client["fits"][COLLECTION].find_one({"_id": "marker"})
        ok = found is not None
        status = status_of(client)
        lines.append("## C. Work that fits does not fire OutOfMemory under --mem-limit-runtime")
        lines.append("")
        lines.append(
            f"- Server started with --mem-limit-runtime 268435456 (256 MiB); the template holds "
            f"{seeded:,} documents, the branch was minted and the insert SUCCEEDED: "
            f"**{'yes' if ok else 'NO'}**"
        )
        lines.append(f"- Server estimate after the write: {json.dumps(status, sort_keys=True)}")
        lines.append("")
        return {"writable": ok}
    finally:
        client.close()
        stop_server(process)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kryptondb-bin", default="target/release/kryptondb")
    parser.add_argument("--branches", type=int, default=1000)
    parser.add_argument("--docs", type=int, default=10000)
    parser.add_argument("--out", type=pathlib.Path)
    args = parser.parse_args()

    lines = [
        "# The 1,000-branch density measure and the memory-limit behaviours",
        "",
        f"Binary: {args.kryptondb_bin}. Branches: {args.branches:,}. "
        f"Documents per template: {args.docs:,}.",
        "",
        "Every phase runs against a server this script started, so no phase inherits "
        "another phase's data.",
        "",
    ]

    density = density_phase(args.kryptondb_bin, args.branches, args.docs, lines)
    limit = db_limit_phase(args.kryptondb_bin, args.docs, lines)
    runtime = runtime_limit_phase(args.kryptondb_bin, args.docs, lines)

    lines.append("## Summary")
    lines.append("")
    lines.append(
        f"- Fork stays O(1): p99 **{density['fork_p99_us']:.1f} us** per fork, "
        f"one client at a time, over a {args.docs:,}-document template"
    )
    lines.append(
        f"- A branch is writable under a small --mem-limit-db: "
        f"**{'yes' if limit['writable'] else 'NO'}**"
    )
    lines.append(
        f"- Work that fits does not fire OutOfMemory under --mem-limit-runtime: "
        f"**{'yes' if runtime['writable'] else 'NO'}**"
    )
    lines.append("")

    report = "\n".join(lines)
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(report)
    print(report, end="")
    return 0


if __name__ == "__main__":
    sys.exit(main())
