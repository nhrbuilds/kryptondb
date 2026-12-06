#!/usr/bin/env python3
"""Measure the geo WRITE refusals: a geospatial index refuses a document it
cannot key, and the refusal carries mongod's code, message and errInfo.

Three servers are measured side by side:
  * mongod 8.3.9 on --mongo-port (the project's reference server),
  * mongod 9.0.8 on --mongo9-port (the MongoDB 9.0 reference),
  * kryptondb on --kryptondb-port.

Every value shape is written to a collection with a 2dsphere index and to
one with a 2d index, and the outcome (accepted, or the code and the
message mongod reports) is recorded per server.

Usage:
  probe_geo_write.py --mongo-port 27099 --mongo9-port 27100 \\
      --kryptondb-port 27199 --out results/2026-12-06/geo-write-raw.txt
"""
from __future__ import annotations

import argparse
import datetime
import json
import re
import sys

from pymongo import MongoClient
from pymongo.errors import OperationFailure

# The value shapes, case by case: the name, the value written to the indexed
# field, and whether the field is present at all.
VALUES = [
    ("geojson point with string coordinates", {"type": "Point", "coordinates": ["a", "b"]}, True),
    ("geojson point without coordinates", {"type": "Point"}, True),
    ("geojson point with one coordinate", {"type": "Point", "coordinates": [1.0]}, True),
    ("geojson point with empty coordinates", {"type": "Point", "coordinates": []}, True),
    ("geojson point out of range", {"type": "Point", "coordinates": [200.0, 0.0]}, True),
    ("geojson point lat out of range", {"type": "Point", "coordinates": [0.0, 91.0]}, True),
    ("geojson point with altitude", {"type": "Point", "coordinates": [1.0, 2.0, 3.0]}, True),
    ("geojson polygon", {"type": "Polygon", "coordinates": [[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 0.0]]]}, True),
    ("geojson linestring", {"type": "LineString", "coordinates": [[0.0, 0.0], [1.0, 1.0]]}, True),
    ("geojson multipoint", {"type": "MultiPoint", "coordinates": [[0.0, 0.0], [1.0, 1.0]]}, True),
    ("geojson unknown type", {"type": "Circle", "coordinates": [1.0, 2.0]}, True),
    ("geojson type not a string", {"type": 5, "coordinates": [1.0, 2.0]}, True),
    ("document without a type", {"foo": 1}, True),
    ("document with one element", {"x": 1.0}, True),
    ("document with a non numeric second element", {"x": 1.0, "y": "a"}, True),
    ("document with three elements", {"x": 1.0, "y": 2.0, "z": 3.0}, True),
    ("document with a non string type and a numeric pair", {"type": 5, "y": 2.0}, True),
    ("legacy pair", [1.0, 2.0], True),
    ("legacy pair of three", [1.0, 2.0, 3.0], True),
    ("legacy array of one", [1.0], True),
    ("legacy array of strings", ["a", "b"], True),
    ("legacy array with a non numeric second", [1.0, "b"], True),
    ("legacy array out of range", [200.0, 0.0], True),
    ("legacy object", {"x": 1.0, "y": 2.0}, True),
    ("legacy object out of range", {"x": 200.0, "y": 0.0}, True),
    ("empty array", [], True),
    ("empty document", {}, True),
    ("null", None, True),
    ("scalar int", 7, True),
    ("scalar string", "s", True),
    ("scalar bool", True, True),
    ("missing field", None, False),
]


def outcome(fn):
    """The outcome of one write: accepted, or the code and message.

    A generated ObjectId is normalized: it differs between two runs, and the
    measurement is about the shape, not the id.
    """
    try:
        fn()
        return "ok"
    except OperationFailure as exc:
        details = exc.details if isinstance(exc.details, dict) else {}
        message = str(details.get("errmsg", ""))
        message = re.sub(r"ObjectId\('[0-9a-f]+'\)", "ObjectId('*')", message)
        return "err %s %s" % (exc.code, message)


def prepare(db, index_type):
    """The collection with its geospatial index, created fresh."""
    name = "g_%s" % index_type
    try:
        db.drop_collection(name)
    except Exception:
        pass
    db.create_collection(name)
    db.command(
        {
            "createIndexes": name,
            "indexes": [{"key": {"loc": index_type}, "name": "g"}],
        }
    )
    return name


def measure(db, index_type):
    """Every value shape written to the collection with this index."""
    name = prepare(db, index_type)
    out = []
    counter = [0]
    for label, value, present in VALUES:
        counter[0] += 1
        doc = {"_id": counter[0]}
        if present:
            doc["loc"] = value
        out.append(
            (
                "%s %s" % (index_type, label),
                outcome(lambda doc=doc: db[name].insert_one(doc)),
            )
        )
    return out


def measure_batch(db, index_type):
    """A good document and a bad one in one batch."""
    name = prepare(db, index_type)
    good = {"_id": 9001, "loc": {"type": "Point", "coordinates": [1.0, 2.0]}}
    bad = {"_id": 9002, "loc": {"type": "Point", "coordinates": ["a", "b"]}}
    try:
        db[name].insert_many([good, bad])
        return ("batch a good document and a bad one", "ok")
    except OperationFailure as exc:
        details = exc.details if isinstance(exc.details, dict) else {}
        errors = details.get("writeErrors") or []
        first = errors[0] if errors else {}
        return (
            "batch a good document and a bad one",
            "err %s %s" % (first.get("code"), first.get("errmsg")),
        )


def measure_dotted(db):
    """A geospatial index on a dotted path."""
    name = "g_dotted"
    try:
        db.drop_collection(name)
    except Exception:
        pass
    db.create_collection(name)
    db.command(
        {
            "createIndexes": name,
            "indexes": [{"key": {"p.q": "2dsphere"}, "name": "g"}],
        }
    )
    return [
        (
            "2dsphere dotted path",
            outcome(
                lambda: db[name].insert_one(
                    {"_id": 1, "p": {"q": {"type": "Point", "coordinates": ["a", "b"]}}}
                )
            ),
        )
    ]


def measure_two_indexes(db):
    """Two geospatial indexes: the first in catalog order reports."""
    name = "g_two"
    try:
        db.drop_collection(name)
    except Exception:
        pass
    db.create_collection(name)
    db.command(
        {
            "createIndexes": name,
            "indexes": [
                {"key": {"a": "2dsphere"}, "name": "idx_a"},
                {"key": {"b": "2d"}, "name": "idx_b"},
            ],
        }
    )
    return [
        (
            "two geo indexes both bad",
            outcome(
                lambda: db[name].insert_one(
                    {
                        "_id": 1,
                        "a": {"type": "Point", "coordinates": ["a", "b"]},
                        "b": [1.0],
                    }
                )
            ),
        )
    ]


def measure_timeseries(db):
    """The time-series collection's own paths: the data path and the meta path."""
    name = "ts_data"
    try:
        db.drop_collection(name)
    except Exception:
        pass
    db.command({"create": name, "timeseries": {"timeField": "t", "metaField": "m"}})
    db.command(
        {
            "createIndexes": name,
            "indexes": [{"key": {"loc": "2dsphere"}, "name": "g"}],
        }
    )
    out = []
    for label, value, present in VALUES:
        doc = {"t": datetime.datetime(2020, 1, 1), "m": 1}
        if present:
            doc["loc"] = value
        out.append(
            (
                "timeseries 2dsphere: %s" % label,
                outcome(lambda doc=doc: db[name].insert_one(doc)),
            )
        )
    # A geospatial index on the meta field is the meta path.
    meta = "ts_meta"
    try:
        db.drop_collection(meta)
    except Exception:
        pass
    db.command({"create": meta, "timeseries": {"timeField": "t", "metaField": "m"}})
    db.command(
        {
            "createIndexes": meta,
            "indexes": [{"key": {"m.loc": "2dsphere"}, "name": "g"}],
        }
    )
    out.append(
        (
            "timeseries meta 2dsphere: geojson point with string coordinates",
            outcome(
                lambda: db[meta].insert_one(
                    {
                        "t": datetime.datetime(2020, 1, 1),
                        "m": {"loc": {"type": "Point", "coordinates": ["a", "b"]}},
                    }
                )
            ),
        )
    )
    return out


BAD_POINT = {"type": "Point", "coordinates": ["a", "b"]}
GOOD_POINT = {"type": "Point", "coordinates": [1.0, 2.0]}


def state(fn, *fields):
    """A short description of a document's state: absent, or the fields."""
    doc = fn()
    if doc is None:
        return "absent"
    parts = []
    for field in fields:
        value = doc.get(field)
        if value is None:
            parts.append("%s=absent" % field)
        else:
            parts.append(
                "%s=%s" % (field, json.dumps(value, default=str, sort_keys=True))
            )
    return ", ".join(parts)


def make_collection(db, name, index, extra=None):
    """The collection with its geospatial index, created fresh."""
    try:
        db.drop_collection(name)
    except Exception:
        pass
    if extra:
        db.create_collection(name, **extra)
    else:
        db.create_collection(name)
    db.command(
        {
            "createIndexes": name,
            "indexes": [{"key": index, "name": "g"}],
        }
    )
    return name


def measure_updates(db):
    """The UPDATE path: the refusal names the plan executor that ran it.

    The update, the upsert, the replacement and findAndModify all refuse a
    document the geospatial index cannot key, and the refusal carries
    mongod's plan-executor prefix (probed 9.0.8).
    """
    out = []

    name = make_collection(db, "g_update", {"loc": "2dsphere"})
    db[name].insert_one({"_id": 1, "loc": GOOD_POINT})
    out.append(
        (
            "update 2dsphere: $set a bad point",
            outcome(
                lambda: db[name].update_one(
                    {"_id": 1}, {"$set": {"loc": BAD_POINT}}
                )
            ),
        )
    )
    out.append(
        (
            "update 2dsphere: the document after the refusal",
            state(lambda: db[name].find_one({"_id": 1}), "loc"),
        )
    )
    out.append(
        (
            "update 2dsphere: $set a good point",
            outcome(
                lambda: db[name].update_one(
                    {"_id": 1}, {"$set": {"loc": GOOD_POINT}}
                )
            ),
        )
    )
    out.append(
        (
            "update 2dsphere: an upsert with a bad point",
            outcome(
                lambda: db[name].update_one(
                    {"_id": 2}, {"$set": {"loc": BAD_POINT}}, upsert=True
                )
            ),
        )
    )
    out.append(
        (
            "update 2dsphere: the upserted document after the refusal",
            state(lambda: db[name].find_one({"_id": 2}), "loc"),
        )
    )
    out.append(
        (
            "update 2dsphere: a replacement with a bad point",
            outcome(
                lambda: db[name].replace_one(
                    {"_id": 1}, {"_id": 1, "loc": BAD_POINT}
                )
            ),
        )
    )
    out.append(
        (
            "update 2dsphere: an update that does not touch the field",
            outcome(
                lambda: db[name].update_one({"_id": 1}, {"$set": {"x": 1}})
            ),
        )
    )
    out.append(
        (
            "findAndModify 2dsphere: $set a bad point",
            outcome(
                lambda: db[name].find_one_and_update(
                    {"_id": 1}, {"$set": {"loc": BAD_POINT}}
                )
            ),
        )
    )
    out.append(
        (
            "findAndModify 2dsphere: the document after the refusal",
            state(lambda: db[name].find_one({"_id": 1}), "loc"),
        )
    )
    out.append(
        (
            "update 2dsphere: $unset the field",
            outcome(
                lambda: db[name].update_one({"_id": 1}, {"$unset": {"loc": ""}})
            ),
        )
    )

    # The multi update: the documents it managed keep their change, and it
    # stops at the one the index refuses.
    multi = make_collection(db, "g_multi", {"loc": "2dsphere"})
    db[multi].insert_many(
        [
            {"_id": 1, "which": 1, "loc": GOOD_POINT},
            {"_id": 2, "which": 2, "loc": GOOD_POINT},
        ]
    )
    out.append(
        (
            "update 2dsphere multi: the refusal",
            outcome(
                lambda: db[multi].update_many(
                    {},
                    [
                        {
                            "$set": {
                                "tag": "touched",
                                "loc": {
                                    "$cond": {
                                        "if": {"$eq": ["$which", 2]},
                                        "then": BAD_POINT,
                                        "else": GOOD_POINT,
                                    }
                                },
                            }
                        }
                    ],
                )
            ),
        )
    )
    out.append(
        (
            "update 2dsphere multi: the first document after the refusal",
            state(lambda: db[multi].find_one({"_id": 1}), "tag"),
        )
    )
    out.append(
        (
            "update 2dsphere multi: the second document after the refusal",
            state(lambda: db[multi].find_one({"_id": 2}), "tag"),
        )
    )

    # The 2d index: its own codes, under the same prefix.
    two_d = make_collection(db, "g_update2d", {"p": "2d"})
    db[two_d].insert_one({"_id": 1, "p": [1.0, 2.0]})
    for label, value in (
        ("an out of range pair", [200.0, 0.0]),
        ("an array of one", [1.0]),
        ("an array of strings", ["a", "b"]),
    ):
        out.append(
            (
                "update 2d: %s" % label,
                outcome(
                    lambda value=value: db[two_d].update_one(
                        {"_id": 1}, {"$set": {"p": value}}
                    )
                ),
            )
        )

    # A geospatial index on a dotted path.
    dotted = make_collection(db, "g_update_dotted", {"p.q": "2dsphere"})
    db[dotted].insert_one({"_id": 1, "p": {"q": GOOD_POINT}})
    out.append(
        (
            "update 2dsphere dotted: $set a bad point",
            outcome(
                lambda: db[dotted].update_one(
                    {"_id": 1}, {"$set": {"p.q": BAD_POINT}}
                )
            ),
        )
    )
    out.append(
        (
            "update 2dsphere dotted: the document after the refusal",
            state(lambda: db[dotted].find_one({"_id": 1}), "p"),
        )
    )

    # The validator's refusal comes before the index's.
    validated = make_collection(
        db,
        "g_update_validator",
        {"loc": "2dsphere"},
        extra={"validator": {"loc": {"$type": "object"}}},
    )
    db[validated].insert_one({"_id": 1, "loc": GOOD_POINT})
    out.append(
        (
            "update 2dsphere: the validator refusal wins",
            outcome(
                lambda: db[validated].update_one(
                    {"_id": 1}, {"$set": {"loc": 5}}
                )
            ),
        )
    )
    return out




def measure_wire_shapes(db):
    """The reply's own shape: a writeError in the batch, or a command error.

    The update and the insert answer with ok=1.0 and the refusal in
    writeErrors[]; findAndModify answers with a command error of its own.
    """
    name = make_collection(db, "g_wire", {"loc": "2dsphere"})
    db[name].insert_one({"_id": 1, "loc": GOOD_POINT})
    out = []

    for label, command in (
        (
            "wire update: the refusal rides writeErrors",
            {
                "update": name,
                "updates": [
                    {"q": {"_id": 1}, "u": {"$set": {"loc": BAD_POINT}}}
                ],
            },
        ),
        (
            "wire insert: the refusal rides writeErrors",
            {"insert": name, "documents": [{"_id": 2, "loc": BAD_POINT}]},
        ),
    ):
        reply = db.command(command)
        errors = reply.get("writeErrors") or []
        first = errors[0] if errors else {}
        out.append(
            (
                label,
                "ok=%s writeErrors=%d code=%s codeName=%s"
                % (
                    reply.get("ok"),
                    len(errors),
                    first.get("code"),
                    first.get("codeName", "absent"),
                ),
            )
        )

    try:
        db.command(
            {
                "findAndModify": name,
                "query": {"_id": 1},
                "update": {"$set": {"loc": BAD_POINT}},
            }
        )
        shape = "ok=1.0 (the refusal was not raised)"
    except OperationFailure as exc:
        details = exc.details if isinstance(exc.details, dict) else {}
        shape = "ok=%s code=%s codeName=%s" % (
            details.get("ok"),
            details.get("code"),
            details.get("codeName", "absent"),
        )
    out.append(("wire findAndModify: the refusal is a command error", shape))
    return out


def run(client, dbname):
    db = client[dbname]
    out = []
    for index_type in ("2dsphere", "2d"):
        out.extend(measure(db, index_type))
    out.append(measure_batch(db, "2dsphere"))
    out.extend(measure_dotted(db))
    out.extend(measure_two_indexes(db))
    out.extend(measure_timeseries(db))
    out.extend(measure_updates(db))
    out.extend(measure_wire_shapes(db))
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--mongo-port", type=int, default=27099)
    parser.add_argument("--mongo9-port", type=int, default=27100)
    parser.add_argument("--kryptondb-port", type=int, default=27199)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()

    clients = {
        "mongo8": MongoClient("mongodb://127.0.0.1:%d/" % args.mongo_port, directConnection=True),
        "mongo9": MongoClient(
            "mongodb://127.0.0.1:%d/?directConnection=true" % args.mongo9_port
        ),
        "kryptondb": MongoClient(
            "mongodb://127.0.0.1:%d/" % args.kryptondb_port, directConnection=True
        ),
    }

    results = {}
    lines = []
    for name, client in clients.items():
        version = client.server_info()["version"]
        lines.append("# %s version %s" % (name, version))
        results[name] = run(client, "geo_write_probe")
        for label, value in results[name]:
            lines.append("%s | %s" % (label, value))

    # The table: every case, every server.
    labels = [label for label, _ in results["mongo8"]]
    lines.append("")
    lines.append("# case | mongo8 | mongo9 | kryptondb")
    agree9 = 0
    agree8 = 0
    differ = 0
    for i, label in enumerate(labels):
        m8 = results["mongo8"][i][1]
        m9 = results["mongo9"][i][1]
        kdb = results["kryptondb"][i][1]
        if kdb == m9:
            agree9 += 1
        elif kdb == m8:
            agree8 += 1
        else:
            differ += 1
        lines.append("%s | %s | %s | %s" % (label, m8, m9, kdb))
    lines.append("")
    lines.append(
        "# kryptondb matches 9.0: %d, matches 8.3.9: %d, differs: %d"
        % (agree9, agree8, differ),
    )

    with open(args.out, "w", encoding="utf-8") as handle:
        handle.write("\n".join(lines) + "\n")
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main())
