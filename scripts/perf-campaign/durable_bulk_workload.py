"""Compare acknowledged journaled bulk writes on kryptondb durable mode and MongoDB.

Start kryptondb with `--data-dir DIR --durability fsync`; MongoDB uses `j:true`.
"""
import argparse
from pathlib import Path
from time import perf_counter

from pymongo import MongoClient
from pymongo.write_concern import WriteConcern


def run(uri, label, documents, batch_size):
    client = MongoClient(uri, serverSelectionTimeoutMS=5000)
    client.admin.command("ping")
    db = client["durable_bulk_probe"]
    db.drop_collection("items")
    coll = db.get_collection("items", write_concern=WriteConcern(w=1, j=True))
    start = perf_counter()
    for offset in range(0, documents, batch_size):
        end = min(offset + batch_size, documents)
        coll.insert_many(
            [{"_id": i, "value": i * 7, "payload": f"record-{i}"} for i in range(offset, end)]
        )
    elapsed = perf_counter() - start
    count = coll.count_documents({})
    client.close()
    if count != documents:
        raise RuntimeError(f"{label}: expected {documents} documents, found {count}")
    return elapsed, documents / elapsed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kryptondb-uri", default="mongodb://127.0.0.1:28017")
    parser.add_argument("--mongo-uri", default="mongodb://127.0.0.1:27099")
    parser.add_argument("--documents", type=int, default=50_000)
    parser.add_argument("--batch-size", type=int, default=1_000)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if min(args.documents, args.batch_size) < 1:
        parser.error("documents and batch-size must be positive")

    kryptondb = run(args.kryptondb_uri, "kryptondb", args.documents, args.batch_size)
    mongo = run(args.mongo_uri, "MongoDB", args.documents, args.batch_size)
    report = "\n".join([
        "# Durable bulk writes", "",
        f"Documents: {args.documents}; batch size: {args.batch_size}; acknowledged with journal sync.",
        "Both servers passed the final document-count check.", "",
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
