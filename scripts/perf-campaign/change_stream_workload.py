"""Compare insert throughput while a change-stream consumer is active.

MongoDB must run as a replica set for change streams. kryptondb can use its normal
wire endpoint. The script checks that the consumer receives every insert.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from time import perf_counter, sleep

from pymongo import MongoClient


def run(uri, label, documents, batch_size):
    client = MongoClient(uri, serverSelectionTimeoutMS=5000)
    client.admin.command("ping")
    db = client["change_stream_probe"]
    db.drop_collection("items")
    db.create_collection("items")
    coll = db["items"]
    stream = coll.watch(max_await_time_ms=250)
    # Drive the initial aggregate/getMore before writes start, so the server
    # has installed the watcher and captured its resume position.
    initial = stream.try_next()
    if initial is not None:
        stream.close()
        client.close()
        raise RuntimeError(f"{label}: unexpected event before timed inserts")
    received = []
    errors = []

    def consume():
        try:
            deadline = perf_counter() + 20
            while len(received) < documents and perf_counter() < deadline:
                event = stream.try_next()
                if event is None:
                    sleep(0.001)
                    continue
                if event.get("operationType") == "insert":
                    received.append(event)
        except Exception as exc:  # surfaced in the main thread below
            errors.append(exc)

    pool = ThreadPoolExecutor(max_workers=1)
    consumer = pool.submit(consume)
    start = perf_counter()
    for offset in range(0, documents, batch_size):
        end = min(offset + batch_size, documents)
        coll.insert_many(
            [{"_id": i, "value": i * 7} for i in range(offset, end)]
        )
    write_seconds = perf_counter() - start
    try:
        consumer.result(timeout=22)
    except TimeoutError as exc:
        stream.close()
        pool.shutdown(wait=False, cancel_futures=True)
        raise RuntimeError(f"{label}: timed out after {len(received)} events") from exc
    pool.shutdown(wait=True)
    stream.close()
    if errors:
        raise RuntimeError(f"{label}: change stream failed: {errors[0]}")
    if len(received) != documents or coll.count_documents({}) != documents:
        raise RuntimeError(
            f"{label}: parity failure; events={len(received)}, documents={coll.count_documents({})}"
        )
    client.close()
    return write_seconds, documents / write_seconds


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kryptondb-uri", default="mongodb://127.0.0.1:28017")
    parser.add_argument("--mongo-uri", default="mongodb://127.0.0.1:27099/?replicaSet=rs0")
    parser.add_argument("--documents", type=int, default=10_000)
    parser.add_argument("--batch-size", type=int, default=500)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if min(args.documents, args.batch_size) < 1:
        parser.error("documents and batch-size must be positive")

    kryptondb = run(args.kryptondb_uri, "kryptondb", args.documents, args.batch_size)
    mongo = run(args.mongo_uri, "MongoDB", args.documents, args.batch_size)
    report = "\n".join([
        "# Inserts with an active change stream", "",
        f"Documents: {args.documents}; batch size: {args.batch_size}.",
        "Both consumers received every insert and both collections passed the count check.", "",
        "| Server | Write time (s) | docs/s |",
        "|---|---:|---:|",
        f"| kryptondb | {kryptondb[0]:.3f} | {kryptondb[1]:.0f} |",
        f"| MongoDB | {mongo[0]:.3f} | {mongo[1]:.0f} |",
        f"| kryptondb / MongoDB throughput | n/a | {kryptondb[1] / mongo[1]:.3f}× |", "",
    ])
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(report)
    print(report, end="")


if __name__ == "__main__":
    main()
