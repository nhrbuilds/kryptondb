#!/usr/bin/env python3
"""The `$queryStats` surface of MongoDB 9.0, measured against 9.0.8.

MongoDB 9.0 answers `$queryStats` with the query analyzer's shapes and
their metrics. This probe measures the SHAPE of that answer -- the
document's fields, the metric groups and names, the shape mongod builds
for a query, and the rules the stage itself follows -- so the record
can say exactly what a KryptonDB implementation has to produce.

Usage:
  probe_query_stats.py [--mongo9-port 27100] [--kryptondb-port 27199]
                        [--out <raw file>]
"""
from __future__ import annotations

import argparse
import datetime
import os
import sys

from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "query_stats_probe"
QUERIES = 1000


def run(client, body, admin=False):
    """One command, as its answer text."""
    try:
        reply = (client.admin if admin else client[DB]).command(body)
        if "cursor" in reply:
            docs = reply["cursor"].get("firstBatch", [])
            return "ok docs=%d keys=%s" % (len(docs), sorted(docs[0].keys()) if docs else [])
        interesting = {k: v for k, v in reply.items() if not k.startswith("$")}
        return "ok %s" % render(interesting)
    except OperationFailure as error:
        details = error.details
        message = (details.get("errmsg") if isinstance(details, dict) else str(details))
        name = (details.get("codeName") if isinstance(details, dict) else None)
        return "err %s %s %s" % (error.code, name, message)
    except Exception as error:  # noqa: BLE001
        return "error %s" % (str(error)[:160],)


def render(value, depth=0):
    if isinstance(value, dict):
        if depth > 4:
            return "{...}"
        return "{%s}" % ", ".join("%s: %s" % (k, render(v, depth + 1)) for k, v in value.items())
    if isinstance(value, (list, tuple)):
        if depth > 4:
            return "[...]"
        return "[%s]" % ", ".join(render(v, depth + 1) for v in value)
    return "%s(%r)" % (type(value).__name__, value)


def metric_names(docs):
    """Every metric group and name the documents carry, sorted."""
    names = set()
    for doc in docs:
        metrics = doc.get("metrics")
        if not isinstance(metrics, dict):
            continue
        for group, values in metrics.items():
            names.add("%s:" % group)
            if isinstance(values, dict):
                for name in values:
                    names.add(name)
    return sorted(names)


def shape_of(docs, db):
    """The query shape mongod builds for a find on the probe's database."""
    for doc in docs:
        shape = doc.get("key", {}).get("queryShape", {})
        if shape.get("cmdNs", {}).get("db") == db and shape.get("command") == "find":
            return shape
    return None


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo9-port", type=int, default=27100)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    mongo9 = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.mongo9_port,
                        serverSelectionTimeoutMS=8000)
    kdb = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.kryptondb_port,
                      serverSelectionTimeoutMS=8000)

    # The traffic the analyzer samples: the same find, over and over.
    for client in (mongo9, kdb):
        db = client[DB]
        try:
            db["c"].drop()
        except Exception:
            pass
        db["c"].insert_many([{"a": i, "s": "x", "d": datetime.datetime(2024, 1, 1)}
                               for i in range(5)])
        db["c"].create_index([("a", 1)])
        for _ in range(QUERIES):
            list(db["c"].find({"a": {"$lt": 3}, "s": "str",
                                  "d": {"$gt": datetime.datetime(2023, 1, 1)}}))

    lines = []
    for label, client in (("9.0.8", mongo9), ("kdb", kdb)):
        admin = client.admin
        cases = []
        cases.append(("the stage with no options",
                      run(client, {"aggregate": 1, "pipeline": [{"$queryStats": {}}],
                          "cursor": {}}, admin=True)))
        cases.append(("the stage with an unknown field",
                      run(client, {"aggregate": 1, "pipeline": [{"$queryStats": {"latencySLO": 1}}],
                          "cursor": {}}, admin=True)))
        cases.append(("the stage with an unknown field on a user database",
                      run(client, {"aggregate": 1, "pipeline": [{"$queryStats": {"bogus": 1}}],
                          "cursor": {}}, admin=False)))
        cases.append(("the stage on a user database",
                      run(client, {"aggregate": 1, "pipeline": [{"$queryStats": {}}],
                          "cursor": {}}, admin=False)))
        cases.append(("the stage on a collection",
                      run(client, {"aggregate": "c", "pipeline": [{"$queryStats": {}}],
                          "cursor": {}}, admin=False)))
        # The live shape of the answer.
        try:
            docs = list(admin.aggregate([{"$queryStats": {}}]))
            live = "ok docs=%d names=[%s]" % (len(docs), ", ".join(metric_names(docs)))
            shape = shape_of(docs, DB)
            live += " shape=%s" % render(shape)
        except OperationFailure as error:
            live = "err %s" % error.code
        cases.append(("the metrics and the query shape", live))
        lines.append("=== SERVER %s" % label)
        for title, answer in cases:
            lines.append("=== CASE %s" % title)
            lines.append("    answer : %s" % answer)
            lines.append("")

    version = mongo9.admin.command("buildInfo").get("version")
    header = ["# reference: mongod %s" % version,
              "# cases: 6",
              "# queries issued per server: %d" % QUERIES, ""]
    text = chr(10).join(lines)
    if args.out:
        os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
        with open(args.out, "w") as handle:
            handle.write(chr(10).join(header))
            handle.write(text)
            handle.write(chr(10))
        print("# raw output written to %s" % args.out)
    else:
        print(chr(10).join(header))
        print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
