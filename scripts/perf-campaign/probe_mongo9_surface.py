#!/usr/bin/env python3
"""The eleven MongoDB 9.0-only surfaces, measured against 8.3.9 and 9.0.8.

Phase 1c of the 1.1.0 parity plan: the owner moved eleven surfaces to
MongoDB 9.0 and every other surface keeps its 8.3.9 measurement, so the
record for those eleven names the 9.0 build it came from.

Every case runs against BOTH servers -- the 8.3.9 reference on
127.0.0.1:27099 and the 9.0.8 reference on 127.0.0.1:27100 -- and the raw
output keeps both answers, so a difference is visible as a difference and
never as an absence.

Usage:
  probe_mongo9_surface.py [--mongo-port 27099] [--mongo9-port 27100]
                           [--kryptondb-port 27199] [--out <raw output file>]
"""
from __future__ import annotations

import argparse
import os
import sys

from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "mongo9_surface_probe"


# ---------------------------------------------------------------------------
# The helpers that render an answer
# ---------------------------------------------------------------------------


def type_name(value):
    """A BSON value's type name, the way mongod names its types."""
    return type(value).__name__


def render(value, depth=0):
    """A value as text: a document's keys, an array's items, a value's type."""
    if isinstance(value, dict):
        if depth > 4:
            return "{...}"
        return "{%s}" % ", ".join(
            "%s: %s" % (k, render(v, depth + 1)) for k, v in value.items())
    if isinstance(value, (list, tuple)):
        if depth > 4:
            return "[...]"
        return "[%s]" % ", ".join(render(v, depth + 1) for v in value)
    if isinstance(value, (bytes, bytearray)):
        return "binData"
    return "%s(%r)" % (type_name(value), value)


# The replica-set bookkeeping a write reply carries (the 9.0 reference
# runs as a single-node replica set, the 8.3.9 reference does not). It says
# nothing about the command, so it is dropped before the two answers are
# compared.
REPLICA_FIELDS = ("electionId", "opTime", "operationTime", "lastErrorObject",
                  "lastErrorMessage", "$clusterTime", "$code", "$hasNext",
                  "$db", "writeConcernError")


def metric_names(docs):
    """The metric groups and names the documents carry, sorted.

    The $queryStats answer is a list of query shapes, and WHICH shape comes
    first depends on the server's workload. The metric names are the same
    claim whatever the order, so they are collected over every document.
    """
    names = set()
    for doc in docs:
        if not isinstance(doc, dict):
            continue
        metrics = doc.get("metrics")
        if not isinstance(metrics, dict):
            continue
        for group, values in metrics.items():
            if not isinstance(values, dict):
                continue
            names.add("%s:" % group)
            for name in values:
                names.add(name)
    return sorted(names)


def run(client, body, admin=False):
    """One command, as its answer text."""
    try:
        reply = (client.admin if admin else client[DB]).command(body)
        if "cursor" in reply:
            docs = reply["cursor"].get("firstBatch", [])
            answer = "ok ns=%r docs=%d first=%s" % (
                reply["cursor"].get("ns"), len(docs),
                render(docs[0]) if docs else "-")
            names = metric_names(docs)
            if names:
                answer += " metrics=[%s]" % ", ".join(names)
            return answer
        interesting = {k: v for k, v in reply.items()
                       if not k.startswith("$") and k not in REPLICA_FIELDS}
        return "ok %s" % render(interesting)
    except OperationFailure as error:
        details = error.details
        message = (details.get("errmsg") if isinstance(details, dict)
                   else str(details))
        name = (details.get("codeName") if isinstance(details, dict) else None)
        extra = ""
        if isinstance(details, dict) and "writeErrors" in details:
            extra = " writeErrors=%s" % render(details["writeErrors"])
        if isinstance(details, dict) and "errInfo" in details:
            extra += " errInfo=%s" % render(details["errInfo"])
        return "err %s %s %s%s" % (error.code, name, message, extra)
    except Exception as error:  # noqa: BLE001 - the error IS the measurement
        return "error %s" % (str(error)[:160],)


# ---------------------------------------------------------------------------
# The setup: the collections the cases read
# ---------------------------------------------------------------------------


def setup(client):
    """The collections the cases read."""
    db = client[DB]
    for name in ("geo", "ts", "ts2", "ts_renamed", "ts_target", "plain",
                 "vals", "c_constraint", "c_strict"):
        try:
            db.drop_collection(name)
        except Exception:
            pass
    db.create_collection("geo")
    db.command({"createIndexes": "geo",
                "indexes": [{"key": {"loc": "2d"}, "name": "g"}]})
    db.create_collection("vals")
    db["vals"].insert_one({"_id": 1, "a": 1})
    db.command({"create": "ts",
                "timeseries": {"timeField": "t", "metaField": "m"}})
    db.command({"create": "ts2",
                "timeseries": {"timeField": "t", "metaField": "m"}})
    db.command({"create": "ts_target",
                "timeseries": {"timeField": "t", "metaField": "m"}})
    db.create_collection("plain")


# ---------------------------------------------------------------------------
# The cases
# ---------------------------------------------------------------------------


def build_cases():
    """The case list: (title, body, admin) triples."""
    find = {"find": "vals"}
    return [
        # -- 1. querySettings as a command field --
        ("querySettings on find", dict(find, querySettings={}), False),
        ("querySettings with a maxTimeMS on find",
         dict(find, querySettings={"maxTimeMS": 1000}), False),
        ("querySettings with a maxTimeMS of the wrong type",
         dict(find, querySettings={"maxTimeMS": "x"}), False),
        ("querySettings with a query knob",
         dict(find, querySettings={"queryKnobs": {"maxTimeMS": 1000}}), False),
        ("querySettings with an unknown query knob",
         dict(find, querySettings={"queryKnobs": {"bogus": 1}}), False),
        ("querySettings on aggregate",
         {"aggregate": "vals", "pipeline": [], "cursor": {},
          "querySettings": {"maxTimeMS": 1000}}, False),
        ("querySettings on distinct",
         {"distinct": "vals", "key": "a",
          "querySettings": {"maxTimeMS": 1000}}, False),
        # -- 2. the query settings commands --
        ("setQuerySettings with a short hash",
         {"setQuerySettings": "aabbccdd", "settings": {"maxTimeMS": 1000}},
         True),
        ("removeQuerySettings with a short hash",
         {"removeQuerySettings": "aabbccdd"}, True),
        ("configureQueryAnalyzer",
         {"configureQueryAnalyzer": {"mode": "off"}}, True),
        # -- 3. the $queryStats output --
        ("$queryStats outside the admin database",
         {"aggregate": "vals", "pipeline": [{"$queryStats": {}}], "cursor": {}},
         False),
        ("$queryStats with an unknown field",
         {"aggregate": 1, "pipeline": [{"$queryStats": {"latencySLO": 1}}],
          "cursor": {}}, True),
        ("$queryStats on the admin database",
         {"aggregate": 1, "pipeline": [{"$queryStats": {}}], "cursor": {}},
         True),
        # -- 4. validationLevel --
        ("create with validationLevel constraint",
         {"create": "c_constraint", "validator": {"a": {"$gt": 0}},
          "validationLevel": "constraint"}, False),
        ("create with validationLevel strict",
         {"create": "c_strict", "validator": {"a": {"$gt": 0}},
          "validationLevel": "strict"}, False),
        # -- 5. the geo error codes and the write errors --
        ("insert a geo key that is not a point",
         {"insert": "geo", "documents": [
             {"_id": 1, "loc": {"type": "Point", "coordinates": ["a", "b"]}}]},
         False),
        ("bulk insert a geo key that is not a point",
         {"insert": "geo", "documents": [
             {"_id": 2, "loc": [0, 0]},
             {"_id": 3, "loc": {"type": "Point", "coordinates": ["a", "b"]}}]},
         False),
        # -- 6. the time-series surfaces --
        ("find on a time-series collection", {"find": "ts"}, False),
        ("listIndexes on a time-series collection",
         {"listIndexes": "ts"}, False),
        ("rename a time-series collection",
         {"renameCollection": DB + ".ts", "to": DB + ".ts_renamed"}, True),
        ("rename a time-series collection with dropTarget",
         {"renameCollection": DB + ".ts2", "to": DB + ".ts_target",
          "dropTarget": True}, True),
        ("rename a regular collection onto a time-series collection",
         {"renameCollection": DB + ".plain", "to": DB + ".ts_target"}, True),
        ("rename a collection that does not exist",
         {"renameCollection": DB + ".nope", "to": DB + ".nope2"}, True),
        ("rename a collection against a non-admin database",
         {"renameCollection": DB + ".plain", "to": DB + ".plain_renamed"}, False),
        # -- 7. the BSON validation --
        ("getParameter net.wireObjectCheck",
         {"getParameter": 1, "net.wireObjectCheck": 1}, True),
        ("setParameter net.wireObjectCheck",
         {"setParameter": 1, "net.wireObjectCheck": False}, True),
        # -- 8. a command 9.0 has and 8.3.9 does not --
        ("the analyze command",
         {"analyze": DB + ".vals", "keyPattern": {"a": 1}}, True),
    ]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--mongo9-port", type=int, default=27100)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    mongo = MongoClient(
        "mongodb://127.0.0.1:%d/?directConnection=true" % args.mongo_port,
        serverSelectionTimeoutMS=8000)
    mongo9 = MongoClient(
        "mongodb://127.0.0.1:%d/?directConnection=true" % args.mongo9_port,
        serverSelectionTimeoutMS=8000)
    kdb = MongoClient(
        "mongodb://127.0.0.1:%d/?directConnection=true" % args.kryptondb_port,
        serverSelectionTimeoutMS=8000)
    for client in (mongo, mongo9, kdb):
        setup(client)
    version8 = mongo.admin.command("buildInfo")["version"]
    version9 = mongo9.admin.command("buildInfo")["version"]
    fcv8 = mongo.admin.command(
        {"getParameter": 1, "featureCompatibilityVersion": 1})
    fcv9 = mongo9.admin.command(
        {"getParameter": 1, "featureCompatibilityVersion": 1})

    lines = []
    counts = {}
    kdb_counts = {}
    cases = build_cases()
    for title, body, admin in cases:
        answer8 = run(mongo, body, admin)
        answer9 = run(mongo9, body, admin)
        answerk = run(kdb, body, admin)
        if answer8 == answer9:
            verdict = "same"
        elif answer9.startswith("err") and answer8.startswith("err"):
            verdict = "refuses-differ"
        else:
            verdict = "differs"
        counts[verdict] = counts.get(verdict, 0) + 1
        if answerk == answer9:
            kdb_verdict = "matches-9.0"
        elif answerk == answer8:
            kdb_verdict = "matches-8.3.9"
        elif answerk.startswith("err") and answer9.startswith("err"):
            kdb_verdict = "refuses-differ"
        else:
            kdb_verdict = "differs"
        kdb_counts[kdb_verdict] = kdb_counts.get(kdb_verdict, 0) + 1
        lines.append("=== CASE %s" % title)
        lines.append("    verdict: %s" % verdict)
        lines.append("    kdb verdict: %s" % kdb_verdict)
        lines.append("    command: %r" % (body,))
        lines.append("    8.3.9 : %s" % answer8)
        lines.append("    9.0.8 : %s" % answer9)
        lines.append("    kdb   : %s" % answerk)
        lines.append("")

    header = [
        "# reference 8: mongod %s, featureCompatibilityVersion %s"
        % (version8, fcv8["featureCompatibilityVersion"]["version"]),
        "# reference 9: mongod %s, featureCompatibilityVersion %s"
        % (version9, fcv9["featureCompatibilityVersion"]["version"]),
        "# cases: %d" % (len(cases),),
    ]
    for verdict in sorted(counts):
        header.append("# %s: %d" % (verdict, counts[verdict]))
    for verdict in sorted(kdb_counts):
        header.append("# kdb %s: %d" % (verdict, kdb_counts[verdict]))
    header.append("")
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
