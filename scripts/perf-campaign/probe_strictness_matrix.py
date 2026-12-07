#!/usr/bin/env python3
"""The strictness matrix: which command fields mongod accepts, and which it refuses.

WHAT THIS PROBES. Phase 6 enforces a CLOSED field set per command, and the
message mongod uses names its IDL request type -- "BSON field
'FindCommandRequest.readPreference' is an unknown field." KryptonDB has no
table of those type names and no table of the fields each command accepts.
Both are measured here, against the two live servers:

  1. per command, per candidate field: accepted, refused-as-unknown-field
     (with mongod's exact code, codeName and errmsg), or refused for some
     other reason -- which means the IDL knows the name, whatever the value
     was;
  2. the IDL TYPE NAME mongod uses for each command, read out of the refusal
     it produces for a field mongod does not know;
  3. the same question one level down: aggregation stage documents, query
     operator documents, index specifications, concern shapes, and the geo
     key sets;
  4. the fields the in-repo mongodb 3.10.2 driver actually sends, so that a
     field a real client sends is never banned.

Every answer is a MEASUREMENT of the two live servers; nothing is read out of
the source.

Usage:
  probe_strictness_matrix.py [--mongo-port 27099] [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse
import sys

from bson import Binary, Int64, Timestamp
from pymongo import MongoClient

# The values used for a candidate field. A field is only ever sent with a
# value of a plausible shape, so that a refusal is about the NAME, not about
# a nonsense value.
V = {
    "filter": {},
    "query": {},
    "sort": {"a": 1},
    "limit": 2,
    "skip": 1,
    "projection": {"a": 1},
    "fields": {"a": 1},
    "hint": {"a": 1},
    "comment": "x",
    "maxTimeMS": 1000,
    "batchSize": 1,
    "allowDiskUse": True,
    "allowPartialResults": True,
    "readConcern": {"level": "local"},
    "readPreference": "primary",
    "$readPreference": {"mode": "primary"},
    "let": {"x": 1},
    "noCursorTimeout": True,
    "singleBatch": True,
    "returnKey": True,
    "showRecordId": True,
    "tailable": True,
    "awaitData": True,
    "min": {"a": 1},
    "max": {"a": 2},
    "collation": {"locale": "en"},
    "sessionId": {"id": Binary(b"\x01" * 16, 4)},
    "txnNumber": 1,
    "lsid": {"id": Binary(b"\x01" * 16, 4)},
    "$db": "sm",
    "$clusterTime": {"clusterTime": Timestamp(1, 1)},
    "apiVersion": "1",
    "apiStrict": True,
    "bypassDocumentValidation": True,
    "writeConcern": {"w": 1},
    "ordered": True,
    "arrayFilters": [{"a.b": {"$gt": 1}}],
    "upsert": True,
    "explain": False,
    "cursor": {},
    "pipeline": [],
    "nameOnly": False,
    "name": "sm",
    "collection": "sm",
    # mongod wants a cursor id as a long, not an int (probed 8.3.9): an
    # int makes it refuse every field of the command for the wrong reason.
    "cursors": [Int64(1)],
    "index": "a_1",
    "new": True,
    "remove": False,
    "update": {"$set": {"a": 1}},
    "key": "a",
    "size": 100,
    "capped": False,
    "timeseries": {"timeField": "t"},
    "validator": {"$jsonSchema": {"required": ["a"]}},
    "validationLevel": "moderate",
    "validationAction": "error",
    "viewOn": "sm",
    "clusteredIndex": {"key": {"_id": 1}},
    "expireAfterSeconds": 60,
    "timeField": "t",
    "metaField": "m",
    "granularity": "seconds",
    "bucketSize": 100,
    "indexes": [{"key": {"a": 1}, "name": "a_1"}],
    "commitQuorum": "majority",
    "maxAwaitTimeMS": 100,
    "oplogReplay": True,
    "transactionOptions": {"readConcern": {"level": "snapshot"}},
    "afterClusterTime": Timestamp(1, 1),
    "shardVersion": [],
    "zzUnknownField": 1,
    # The query-settings family. mongod 8.3.9 refuses querySettings with a
    # PER-COMMAND code (7923000 on find/distinct, 7708001 on aggregate) and
    # no IDL type name, and refuses queryKnobs with the 40415 IDL form.
    "querySettings": {},
    "queryKnobs": {},
}

# Every candidate field, tried against every command: a field mongod refuses
# on one command and accepts on another is exactly the per-command set Phase 6
# needs, and a shared allowlist would get it wrong.
ALL_FIELDS = sorted(V.keys())

# The commands KryptonDB dispatches that a client actually sends. The base
# body must be valid on BOTH servers, so that the only thing under test is
# the extra field.
COMMANDS = [
    ("find", {"find": "sm", "filter": {}}, False),
    ("aggregate", {"aggregate": "sm", "pipeline": [], "cursor": {}}, False),
    ("count", {"count": "sm", "query": {}}, False),
    ("distinct", {"distinct": "sm", "key": "a"}, False),
    ("insert", {"insert": "sm", "documents": [{"a": 1}]}, False),
    ("update", {"update": "sm", "updates": [{"q": {}, "u": {"$set": {"a": 1}}}]}, False),
    ("delete", {"delete": "sm", "deletes": [{"q": {}, "limit": 1}]}, False),
    ("getMore", {"getMore": Int64(0), "collection": "sm"}, False),
    ("killCursors", {"killCursors": "sm", "cursors": [Int64(1)]}, False),
    ("listCollections", {"listCollections": 1}, False),
    ("listIndexes", {"listIndexes": "sm"}, False),
    ("create", {"create": "sm"}, True),
    ("collMod", {"collMod": "sm"}, True),
    ("createIndexes", {"createIndexes": "sm", "indexes": [{"key": {"a": 1}, "name": "a_1"}]}, True),
    ("drop", {"drop": "sm"}, True),
    ("dropIndexes", {"dropIndexes": "sm", "index": "a_1"}, True),
    ("findAndModify", {"findAndModify": "sm", "query": {}, "update": {"$set": {"a": 1}}}, True),
    ("hello", {"hello": 1}, False),
    ("ping", {"ping": 1}, False),
    ("buildInfo", {"buildInfo": 1}, False),
    ("connectionStatus", {"connectionStatus": 1}, False),
    ("serverStatus", {"serverStatus": 1}, False),
    ("getParameter", {"getParameter": 1, "featureCompatibilityVersion": 1}, False),
    ("listDatabases", {"listDatabases": 1}, False),
    ("features", {"features": 1}, False),
    ("dbCheck", {"dbCheck": "sm"}, True),
    ("getDatabaseVersion", {"getDatabaseVersion": "sm"}, True),
    ("applyOps", {"applyOps": []}, False),
    ("appendOplogNote", {"appendOplogNote": 1, "oplogNote": "x"}, False),
    ("internalRenameIfOptionsAndIndexesMatch",
     {"internalRenameIfOptionsAndIndexesMatch": "sm", "toCollection": "sm2",
      "dropTarget": False}, True),
    ("connPoolSync", {"connPoolSync": 1}, False),
    ("flushRouterConfig", {"flushRouterConfig": 1}, False),
    ("runtimeStatus", {"runtimeStatus": 1}, False),
    ("checkShardingIndex", {"checkShardingIndex": "sm"}, True),
]

# The fields the in-repo mongodb 3.10.2 driver actually sends, per command.
# Read out of the driver's option structs (mongodb-3.10.2/src/coll/options.rs):
# max_time is renamed to maxTimeMS, selection_criteria is renamed to
# readPreference, cursor_type and max_await_time are handled in the operation
# and sent as tailable / awaitData / singleBatch, and the handshake adds
# backpressure, loadBalanced, compression, client, speculativeAuthenticate,
# saslSupportedMechs, apiVersion and apiStrict.
DRIVER_FIELDS = {
    "find": ["allowDiskUse", "allowPartialResults", "batchSize", "comment", "cursorType",
             "hint", "limit", "max", "maxAwaitTime", "maxScan", "maxTime", "min",
             "noCursorTimeout", "projection", "readConcern", "returnKey",
             "selectionCriteria", "showRecordId", "skip", "sort", "collation", "let"],
    "aggregate": ["allowDiskUse", "batchSize", "bypassDocumentValidation", "collation",
                  "comment", "hint", "maxAwaitTime", "maxTime", "readConcern",
                  "readPreference", "writeConcern", "let"],
    "count": ["hint", "limit", "maxTime", "skip", "collation", "selectionCriteria",
              "readConcern", "comment"],
    "distinct": ["maxTime", "selectionCriteria", "readConcern", "collation", "comment", "hint"],
    "insert": ["bypassDocumentValidation", "writeConcern", "comment"],
    "update": ["arrayFilters", "bypassDocumentValidation", "upsert", "collation", "hint",
               "writeConcern", "let", "comment", "sort"],
    "delete": ["collation", "writeConcern", "hint", "let", "comment"],
    "listIndexes": ["maxTime", "batchSize", "comment"],
    "findAndModify": ["arrayFilters", "bypassDocumentValidation", "maxTime", "projection",
                      "returnDocument", "sort", "upsert", "writeConcern", "collation",
                      "hint", "let", "comment"],
    "createIndexes": ["commitQuorum", "maxTime", "writeConcern", "comment"],
    "drop": ["writeConcern", "encryptedFields"],
    "dropIndexes": ["maxTime", "writeConcern", "comment"],
    "hello": ["backpressure", "loadBalanced", "compression", "client",
              "speculativeAuthenticate", "saslSupportedMechs", "apiVersion", "apiStrict"],
}


def classify(exc):
    """('unknown-field' | 'known-refused' | 'accepted', code, codeName, errmsg)."""
    code = getattr(exc, "code", None)
    name = getattr(exc, "_error_labels", None)
    code_name = None
    for attr in ("code_name", "codeName"):
        code_name = getattr(exc, attr, None)
        if code_name:
            break
    msg = str(exc).split(", full error:")[0][:220]
    if code == 40415 and "unknown field" in msg:
        return ("unknown-field", code, code_name, msg)
    if code is None:
        return ("unreachable", code, code_name, msg)
    return ("known-refused", code, code_name, msg)


def idl_type_from(msg):
    """'BSON field 'FindCommandRequest.readPreference' is an unknown field.'"""
    start = msg.find("BSON field '")
    if start == -1:
        return None
    rest = msg[start + len("BSON field '"):]
    end = rest.find("'")
    if end == -1:
        return None
    return rest[:end].split(".")[0]


def run(db, body):
    try:
        db.command(body)
        return ("accepted", None, None, "")
    except Exception as exc:  # noqa: BLE001 - the error IS the measurement
        return classify(exc)


def fresh_name(body, tag):
    """A command that creates or drops something gets its own namespace."""
    out = {}
    for key, value in body.items():
        if isinstance(value, str) and value.startswith("sm"):
            out[key] = "sm_" + tag + value[2:]
        else:
            out[key] = value
    return out


def probe_commands(db):
    """Every candidate field against every command."""
    results = {}
    for name, base, fresh in COMMANDS:
        rows = {}
        for index, field in enumerate(ALL_FIELDS):
            tag = "%s_%d" % (name, index)
            body = fresh_name(base, tag) if fresh else dict(base)
            body[field] = V[field]
            if fresh:
                # BOTH servers must see the same namespace state, or the
                # comparison measures the namespace and not the field.
                target = body.get(name)
                if isinstance(target, str):
                    try:
                        db.create_collection(target)
                    except Exception:  # noqa: BLE001 - already there is fine
                        pass
            rows[field] = run(db, body)
        results[name] = rows
        if fresh:
            for index in range(len(ALL_FIELDS)):
                try:
                    db.drop_collection("sm_%s_%d" % (name, index))
                except Exception:  # noqa: BLE001
                    pass
    return results


def probe_stage_documents(db):
    """An unknown key INSIDE a stage document."""
    cases = [
        ("$match", {"$match": {"a": 1, "zzUnknown": 1}}),
        ("$project", {"$project": {"a": 1, "zzUnknown": 1}}),
        ("$group", {"$group": {"_id": None, "zzUnknown": {"$sum": 1}}}),
        ("$sort", {"$sort": {"a": 1, "zzUnknown": 1}}),
        ("$unwind", {"$unwind": {"path": "$arr", "zzUnknown": 1}}),
        ("$limit", {"$limit": 1, "zzUnknown": 1}),
        ("$addFields", {"$addFields": {"b": 1, "zzUnknown": 1}}),
        ("$bucket", {"$bucket": {"groupBy": "$a", "boundaries": [0, 10],
                                 "default": "o", "zzUnknown": 1}}),
        ("$lookup", {"$lookup": {"from": "sm2", "localField": "a",
                                 "foreignField": "a", "as": "z", "zzUnknown": 1}}),
        ("$geoNear", {"$geoNear": {"near": [0, 0], "key": "loc",
                                   "spherical": True, "zzUnknown": 1}}),
        ("$setWindowFields", {"$setWindowFields": {"partitionBy": "$a",
                                                   "sortBy": {"a": 1},
                                                   "output": {"o": {"$sum": 1}},
                                                   "zzUnknown": 1}}),
        ("$merge", {"$merge": {"into": "m_matrix", "zzUnknown": 1}}),
    ]
    out = {}
    for name, stage in cases:
        body = {"aggregate": "sm", "pipeline": [stage], "cursor": {}}
        out[name] = run(db, body)
    return out


def probe_operator_documents(db):
    """Unknown keys, wrong types and wrong arity inside a query operator."""
    poly = [[[-1, -1], [-1, 1], [1, 1], [1, -1], [-1, -1]]]
    cases = [
        ("$eq unknown key", {"a": {"$eq": 1, "zzUnknown": 1}}),
        ("$gt wrong type", {"a": {"$gt": "x"}}),
        ("$in wrong arity", {"a": {"$in": 1}}),
        ("$not unknown key", {"a": {"$not": {"$eq": 1, "zzUnknown": 1}}}),
        ("$elemMatch unknown key", {"arr": {"$elemMatch": {"a": 1, "zzUnknown": 1}}}),
        ("$text unknown key", {"$text": {"$search": "a", "zzUnknown": 1}}),
        ("$near unknown key", {"loc": {"$near": [0, 0], "zzUnknown": 1}}),
        ("$near sibling $maxDistance",
         {"loc": {"$near": [0, 0], "$maxDistance": 1}}),
        ("$nearSphere sibling $maxDistance",
         {"loc": {"$nearSphere": {"$geometry": {"type": "Point", "coordinates": [0, 0]},
                                  "$maxDistance": 1}}}),
        ("$nearSphere misspelled maxDistance",
         {"loc": {"$nearSphere": {"$geometry": {"type": "Point", "coordinates": [0, 0]},
                                  "maxDistance": 1}}}),
        ("$geoWithin sibling $maxDistance",
         {"loc": {"$geoWithin": {"$geometry": {"type": "Polygon", "coordinates": poly}},
                  "$maxDistance": 1}}),
        ("$geoWithin unknown key",
         {"loc": {"$geoWithin": {"$geometry": {"type": "Polygon", "coordinates": poly},
                                 "zzUnknown": 1}}}),
        ("$geoWithin $geometry unknown key",
         {"loc": {"$geoWithin": {"$geometry": {"type": "Polygon", "coordinates": poly,
                                               "zzUnknown": 1}}}}),
        ("standalone $minDistance", {"loc": {"$minDistance": 1}}),
        ("standalone $maxDistance", {"loc": {"$maxDistance": 1}}),
    ]
    out = {}
    for name, filt in cases:
        out[name] = run(db, {"find": "sm", "filter": filt, "limit": 1})
    return out


def probe_index_specs(db):
    """The index specification, one option at a time."""
    cases = [
        ("unknown field", {"key": {"a": 1}, "name": "a_1", "zzUnknown": 1}),
        ("weights int", {"key": {"a": "text"}, "name": "a_text", "weights": {"a": 5}}),
        ("weights double", {"key": {"a": "text"}, "name": "a_text", "weights": {"a": 5.0}}),
        ("storageEngine", {"key": {"a": 1}, "name": "a_1",
                            "storageEngine": {"wiredTiger": {"configString": "x=1"}}}),
        ("bucketSize", {"key": {"a": 1}, "name": "a_1", "bucketSize": 100}),
        ("hidden", {"key": {"a": 1}, "name": "a_1", "hidden": True}),
        ("partialFilterExpression", {"key": {"a": 1}, "name": "a_1",
                                     "partialFilterExpression": {"b": {"$gt": 1}}}),
        ("expireAfterSeconds", {"key": {"t": 1}, "name": "t_1", "expireAfterSeconds": 60}),
        ("collation", {"key": {"a": 1}, "name": "a_1", "collation": {"locale": "en"}}),
        ("sparse", {"key": {"a": 1}, "name": "a_1", "sparse": True}),
        ("unique", {"key": {"a": 1}, "name": "a_1", "unique": True}),
        ("2dsphere", {"key": {"loc": "2dsphere"}, "name": "loc_2dsphere"}),
        ("2d", {"key": {"p": "2d"}, "name": "p_2d"}),
        ("text", {"key": {"a": "text"}, "name": "a_text"}),
        ("wildcard", {"key": {"a.$**": 1}, "name": "a_$_**_1"}),
        ("default_language", {"key": {"a": "text"}, "name": "a_text",
                              "default_language": "english"}),
        ("bits", {"key": {"a": 1}, "name": "a_1", "bits": 1}),
        ("min/max", {"key": {"a": 1}, "name": "a_1", "min": 1, "max": 10}),
        ("background", {"key": {"a": 1}, "name": "a_1", "background": True}),
        ("hashed", {"key": {"a": "hashed"}, "name": "a_hashed"}),
    ]
    out = {}
    for name, spec in cases:
        db["idx_matrix"].drop()
        body = {"createIndexes": "idx_matrix", "indexes": [spec]}
        out[name] = run(db, body)
    db["idx_matrix"].drop()
    return out


def probe_concerns(db):
    """The read and write concern shapes."""
    cases = [
        ("readConcern local", {"find": "sm", "filter": {}, "readConcern": {"level": "local"}}),
        ("readConcern majority",
         {"find": "sm", "filter": {}, "readConcern": {"level": "majority"}}),
        ("readConcern snapshot",
         {"find": "sm", "filter": {}, "readConcern": {"level": "snapshot"}}),
        ("readConcern unknown level",
         {"find": "sm", "filter": {}, "readConcern": {"level": "zzUnknown"}}),
        ("readConcern unknown key",
         {"find": "sm", "filter": {}, "readConcern": {"zzUnknown": 1}}),
        ("writeConcern w=1", {"insert": "sm", "documents": [{"a": 1}],
                               "writeConcern": {"w": 1}}),
        ("writeConcern w=majority", {"insert": "sm", "documents": [{"a": 1}],
                                     "writeConcern": {"w": "majority"}}),
        ("writeConcern w=0", {"insert": "sm", "documents": [{"a": 1}],
                              "writeConcern": {"w": 0}}),
        ("writeConcern j", {"insert": "sm", "documents": [{"a": 1}],
                            "writeConcern": {"w": 1, "j": True}}),
        ("writeConcern wtimeout", {"insert": "sm", "documents": [{"a": 1}],
                                   "writeConcern": {"w": 1, "wtimeout": 1000}}),
        ("writeConcern unknown key", {"insert": "sm", "documents": [{"a": 1}],
                                      "writeConcern": {"zzUnknown": 1}}),
        ("writeConcern unknown w", {"insert": "sm", "documents": [{"a": 1}],
                                    "writeConcern": {"w": "zzUnknown"}}),
    ]
    out = {}
    for name, body in cases:
        out[name] = run(db, body)
    return out


def seed(client):
    db = client["sm_matrix"]
    for name in ("sm", "sm2", "idx_matrix"):
        db[name].drop()
    db["sm"].insert_many([{"_id": i, "a": i, "arr": [i],
                           "loc": {"type": "Point", "coordinates": [float(i % 3), 0.0]}}
                          for i in range(5)])
    db["sm2"].insert_many([{"_id": i, "a": i} for i in range(5)])
    db["sm"].create_index([("a", 1)])
    db["sm"].create_index([("loc", "2dsphere")])


def print_rows(title, a, b):
    print("=== " + title)
    for key in a:
        va, ca, na, ma = a[key]
        vb, cb, nb, mb = b.get(key, ("-", None, None, ""))
        same = (va == vb) and (ca == cb)
        print("  %-38s mongod=%-14s kryptondb=%-14s%s"
              % (key, va, vb, "" if same else "   <-- DIFFERS"))
        if not same:
            if ma:
                print("      mongod:    code=%s %s %s" % (ca, na or "", ma))
            if mb:
                print("      kryptondb: code=%s %s %s" % (cb, nb or "", mb))


def build_table(cmds_a, cmds_b):
    """The machine-readable table Phase 6 enforces.

    For every command: the IDL type name mongod uses, and per candidate field
    what mongod does (accepted / unknown-field / refused-for-another-reason)
    and what KryptonDB does. The closed set per command is the set of fields
    mongod does NOT refuse as unknown; everything else mongod refuses as
    unknown is a field KryptonDB must refuse too.
    """
    table = {}
    for name in sorted(cmds_a):
        idl = None
        for field in sorted(cmds_a[name]):
            state, _code, _cn, msg = cmds_a[name][field]
            if state == "unknown-field":
                idl = idl_type_from(msg)
                break
        fields = {}
        for field in sorted(cmds_a[name]):
            state, code, code_name, msg = cmds_a[name][field]
            kstate, kcode, kcode_name, kmsg = cmds_b.get(name, {}).get(
                field, ("-", None, None, ""))
            fields[field] = {
                "mongod": state,
                "mongod_code": code,
                "mongod_code_name": code_name,
                "mongod_message": msg,
                "kryptondb": kstate,
                "kryptondb_code": kcode,
                "kryptondb_code_name": kcode_name,
                "kryptondb_message": kmsg,
                "differs": state != kstate or code != kcode,
            }
        table[name] = {"idl_type": idl, "fields": fields}
    return table


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--mongo-port", type=int, default=27099)
    ap.add_argument("--kryptondb-port", type=int, default=27199)
    ap.add_argument("--json-out", default=None,
                    help="also write the machine-readable per-command table here")
    args = ap.parse_args()

    mongo = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.mongo_port,
                        serverSelectionTimeoutMS=8000, socketTimeoutMS=45000)
    kdb = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % args.kryptondb_port,
                      serverSelectionTimeoutMS=8000, socketTimeoutMS=45000)
    seed(mongo)
    seed(kdb)

    print("=== REFERENCE mongod %s" % mongo.admin.command("buildInfo").get("version"))
    print("=== REFERENCE kryptondb %s" % kdb.admin.command("buildInfo").get("version"))

    cmds_a = probe_commands(mongo["sm_matrix"])
    cmds_b = probe_commands(kdb["sm_matrix"])

    print("=== IDL TYPE NAMES (mongod, from its own unknown-field refusal)")
    for name in sorted(cmds_a):
        found = None
        for field in sorted(cmds_a[name]):
            state, code, _cn, msg = cmds_a[name][field]
            if state == "unknown-field":
                found = idl_type_from(msg)
                break
        print("  %-42s %s" % (name, found if found else "(no unknown-field refusal seen)"))

    for name in sorted(cmds_a):
        print_rows("COMMAND " + name, cmds_a[name], cmds_b[name])

    print_rows("STAGE DOCUMENTS", probe_stage_documents(mongo["sm_matrix"]),
               probe_stage_documents(kdb["sm_matrix"]))
    print_rows("OPERATOR DOCUMENTS", probe_operator_documents(mongo["sm_matrix"]),
               probe_operator_documents(kdb["sm_matrix"]))
    print_rows("INDEX SPECIFICATIONS", probe_index_specs(mongo["sm_matrix"]),
               probe_index_specs(kdb["sm_matrix"]))
    print_rows("CONCERN SHAPES", probe_concerns(mongo["sm_matrix"]),
               probe_concerns(kdb["sm_matrix"]))

    print("=== DRIVER FIELDS (mongodb 3.10.2) -- mongod's answer per field")
    for name in sorted(DRIVER_FIELDS):
        for field in DRIVER_FIELDS[name]:
            state = cmds_a.get(name, {}).get(field)
            if state is None:
                continue
            verdict = state[0]
            wire = field
            if wire == "maxTime":
                wire = "maxTimeMS"
            elif wire == "selectionCriteria":
                wire = "readPreference"
            elif wire == "cursorType":
                wire = "tailable/singleBatch"
            elif wire == "maxAwaitTime":
                wire = "awaitData"
            elif wire == "returnDocument":
                wire = "new/remove"
            elif wire == "maxScan":
                wire = "maxScan"
            print("  %-16s %-22s mongod=%-14s kryptondb=%s"
                  % (name, field, verdict, cmds_b.get(name, {}).get(field, ("-",))[0]))

    if args.json_out:
        import json
        table = build_table(cmds_a, cmds_b)
        with open(args.json_out, "w") as handle:
            json.dump(table, handle, indent=1, sort_keys=True)
            handle.write("\n")

    # Leave neither server carrying the probe's scratch namespaces.
    for client in (mongo, kdb):
        try:
            client.drop_database("sm_matrix")
        except Exception:  # noqa: BLE001
            pass

    mongo.close()
    kdb.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
