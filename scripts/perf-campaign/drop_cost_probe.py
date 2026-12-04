#!/usr/bin/env python3
"""Isolate what makes dropDatabase expensive on the wire.

In-process, dropping a diverged branch costs microseconds. Over the wire the
same command costs milliseconds, and at 1000 branches it is 87% of the whole
branch lifecycle. This separates the possible causes:

  fixed       the command's own overhead (locks, change-stream events)
  template    cost that grows with the template the branch was forked from
  divergence  cost that appears only once the branch has written something

For each template size it times dropDatabase for an untouched branch and for a
branch that wrote one document, so the three effects can be told apart.
"""

from __future__ import annotations

import argparse
import json
import statistics
import sys
import time
from pathlib import Path

try:
    from pymongo import MongoClient
except ImportError as error:  # pragma: no cover - depends on local environment
    raise SystemExit("Install PyMongo 4.x: python -m pip install pymongo") from error


TEMPLATE_DB = "probe_template"
COLLECTION = "items"


def median(values: list[float]) -> float:
    return statistics.median(values) if values else 0.0


def run_size(uri: str, docs: int, repeats: int) -> dict:
    client = MongoClient(uri, serverSelectionTimeoutMS=10000)
    admin = client.admin
    template = client[TEMPLATE_DB][COLLECTION]
    template.drop()
    template.insert_many(
        [{"_id": i, "i": i, "v": "x" * 40} for i in range(docs)], ordered=False
    )
    template.create_index([("i", 1)], name="i_1")

    untouched: list[float] = []
    diverged: list[float] = []
    fork_ms: list[float] = []

    for repeat in range(repeats):
        plain = f"plain_{repeat}"
        wrote = f"wrote_{repeat}"

        started = time.perf_counter()
        admin.command({"forkDatabase": TEMPLATE_DB, "as": plain})
        fork_ms.append((time.perf_counter() - started) * 1000)

        admin.command({"forkDatabase": TEMPLATE_DB, "as": wrote})
        client[wrote][COLLECTION].insert_one({"_id": "marker", "kind": "marker"})

        started = time.perf_counter()
        admin.command({"dropDatabase": plain})
        untouched.append((time.perf_counter() - started) * 1000)

        started = time.perf_counter()
        admin.command({"dropDatabase": wrote})
        diverged.append((time.perf_counter() - started) * 1000)

    template.drop()
    client.close()
    return {
        "template_docs": docs,
        "repeats": repeats,
        "fork_ms": median(fork_ms),
        "drop_untouched_ms": median(untouched),
        "drop_diverged_ms": median(diverged),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--uri", default="mongodb://127.0.0.1:27017/?directConnection=true")
    parser.add_argument("--sizes", default="100,10000,100000")
    parser.add_argument("--repeats", type=int, default=5)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()

    results = [run_size(args.uri, int(size), args.repeats) for size in args.sizes.split(",")]

    print(f"{'template':>10} {'fork ms':>9} {'drop untouched':>16} {'drop diverged':>15} {'diverged/untouched':>20}")
    print("-" * 76)
    for row in results:
        ratio = row["drop_diverged_ms"] / row["drop_untouched_ms"] if row["drop_untouched_ms"] else 0.0
        print(
            f"{row['template_docs']:>10} {row['fork_ms']:>9.3f} "
            f"{row['drop_untouched_ms']:>16.3f} {row['drop_diverged_ms']:>15.3f} {ratio:>19.2f}x"
        )

    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
