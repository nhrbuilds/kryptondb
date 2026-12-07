#!/usr/bin/env python3
"""The `validationLevel: "constraint"` surface, measured against 9.0.8.

MongoDB 9.0 added a fourth validation level, `constraint`, and with it a
set of rules that hang off the STORED level: the level can only be
reached from an explicit `strict`, the validator is frozen while the
level is `constraint`, `warn` cannot be combined with it, and the
upgrade itself is a two-step protocol that starts with
`prepareConstraintValidationLevel`.

mongod 8.3.9 refuses the level outright (code 72, "Validation level
'constraint' is not supported with current FCV"), so the 8.3.9 column
of every case that needs a constraint collection says so.

Every case runs against ALL THREE servers -- the 8.3.9 reference on
127.0.0.1:27099, the 9.0.8 reference on 127.0.0.1:27100 and KryptonDB
on 127.0.0.1:27199 -- and each case records its own SETUP answer next
to the answer it measures, so a precondition that a server refuses is
visible instead of hidden.

Usage:
  probe_constraint_validation.py [--mongo-port 27099] [--mongo9-port 27100]
                                  [--kryptondb-port 27199] [--out <raw file>]
"""
from __future__ import annotations

import argparse
import os
import sys

from pymongo import MongoClient
from pymongo.errors import OperationFailure

DB = "constraint_validation_probe"

REPLICA_FIELDS = ("electionId", "opTime", "operationTime", "lastErrorObject",
                  "lastErrorMessage", "$clusterTime", "$code", "$hasNext",
                  "$db", "writeConcernError")


def render(value, depth=0):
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
    return "%s(%r)" % (type(value).__name__, value)


def run(client, body):
    """One command, as its answer text."""
    try:
        reply = client[DB].command(body)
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


def options(client, name):
    """A collection's listCollections options, rendered."""
    for entry in client[DB].list_collections():
        if entry["name"] == name:
            return "ok %s" % render(entry.get("options", {}))
    return "ok <no such collection>"


# The cases: (title, setup commands, the command under test, the way the
# answer is read). The setup runs first and its answer is recorded next
# to the case's own answer.
CASES = [
    ("create with validationLevel constraint",
     [],
     {"create": "c", "validator": {"a": {"$gt": 10}},
      "validationLevel": "constraint"},
     "command"),
    ("create with validationLevel constraint and warn",
     [],
     {"create": "cw", "validator": {"a": {"$gt": 10}},
      "validationLevel": "constraint", "validationAction": "warn"},
     "command"),
    ("create with validationLevel constraint and no validator",
     [],
     {"create": "cn", "validationLevel": "constraint"},
     "command"),
    ("create with validationLevel strict",
     [],
     {"create": "cs", "validator": {"a": {"$gt": 10}},
      "validationLevel": "strict"},
     "command"),
    ("create with a validator and no level",
     [],
     {"create": "cu", "validator": {"a": {"$gt": 10}}},
     "command"),
    ("create with validationLevel bogus",
     [],
     {"create": "cb", "validationLevel": "bogus"},
     "command"),
    ("create with validationAction bogus",
     [],
     {"create": "ca", "validationAction": "yell"},
     "command"),
    ("create a time-series collection with a validationLevel",
     [],
     {"create": "cts", "timeseries": {"timeField": "t"},
      "validationLevel": "strict"},
     "command"),
    ("insert a valid document into a constraint collection",
     [{"create": "k", "validator": {"a": {"$gt": 10}},
       "validationLevel": "constraint"}],
     {"insert": "k", "documents": [{"_id": 1, "a": 11}]},
     "command"),
    ("insert an invalid document into a constraint collection",
     [{"create": "k", "validator": {"a": {"$gt": 10}},
       "validationLevel": "constraint"}],
     {"insert": "k", "documents": [{"_id": 2, "a": 1}]},
     "command"),
    ("update a valid document into an invalid one",
     [{"create": "k", "validator": {"a": {"$gt": 10}},
       "validationLevel": "constraint"},
      {"insert": "k", "documents": [{"_id": 3, "a": 11}]}],
     {"update": "k", "updates": [{"q": {"_id": 3}, "u": {"$set": {"a": 2}}}]},
     "command"),
    ("collMod the validator of a constraint collection",
     [{"create": "k", "validator": {"a": {"$gt": 10}},
       "validationLevel": "constraint"}],
     {"collMod": "k", "validator": {"a": {"$gt": 100}}},
     "command"),
    ("collMod a constraint collection to the warn action",
     [{"create": "k", "validator": {"a": {"$gt": 10}},
       "validationLevel": "constraint"}],
     {"collMod": "k", "validationAction": "warn"},
     "command"),
    ("collMod a constraint collection back to strict",
     [{"create": "k", "validator": {"a": {"$gt": 10}},
       "validationLevel": "constraint"}],
     {"collMod": "k", "validationLevel": "strict"},
     "command"),
    ("collMod a constraint collection to constraint again",
     [{"create": "k", "validator": {"a": {"$gt": 10}},
       "validationLevel": "constraint"}],
     {"collMod": "k", "validationLevel": "constraint"},
     "command"),
    ("collMod a strict collection to constraint",
     [{"create": "cs", "validator": {"a": {"$gt": 10}},
       "validationLevel": "strict"}],
     {"collMod": "cs", "validationLevel": "constraint"},
     "command"),
    ("collMod a collection without a level to constraint",
     [{"create": "cu", "validator": {"a": {"$gt": 10}}}],
     {"collMod": "cu", "validationLevel": "constraint"},
     "command"),
    ("collMod a strict collection to constraint with a validator",
     [{"create": "cs", "validator": {"a": {"$gt": 10}},
       "validationLevel": "strict"}],
     {"collMod": "cs", "validationLevel": "constraint",
      "validator": {"a": {"$gt": 100}}},
     "command"),
    ("collMod with a bogus validationLevel",
     [{"create": "cs", "validator": {"a": {"$gt": 10}},
       "validationLevel": "strict"}],
     {"collMod": "cs", "validationLevel": "bogus"},
     "command"),
    ("collMod a strict collection to constraint with a validator and warn",
     [{"create": "cs", "validator": {"a": {"$gt": 10}},
       "validationLevel": "strict"}],
     {"collMod": "cs", "validationLevel": "constraint",
      "validator": {"a": {"$gt": 100}}, "validationAction": "warn"},
     "command"),
    ("collMod a moderate collection to constraint with warn",
     [{"create": "cm", "validator": {"a": {"$gt": 10}},
       "validationLevel": "moderate"}],
     {"collMod": "cm", "validationLevel": "constraint",
      "validationAction": "warn"},
     "command"),
    ("the prepare flag and then the upgrade",
     [{"create": "cs", "validator": {"a": {"$gt": 10}},
       "validationLevel": "strict"},
      {"collMod": "cs", "prepareConstraintValidationLevel": True}],
     {"collMod": "cs", "validationLevel": "constraint"},
     "command"),
    ("the prepare flag and the upgrade in one collMod",
     [{"create": "cs", "validator": {"a": {"$gt": 10}},
       "validationLevel": "strict"}],
     {"collMod": "cs", "prepareConstraintValidationLevel": True,
      "validationLevel": "constraint"},
     "command"),
    ("the validator cannot change while the flag is set",
     [{"create": "cs", "validator": {"a": {"$gt": 10}},
       "validationLevel": "strict"},
      {"collMod": "cs", "prepareConstraintValidationLevel": True}],
     {"collMod": "cs", "validator": {"a": {"$gt": 100}}},
     "command"),
    ("the prepare flag with a wrong type",
     [{"create": "cs", "validator": {"a": {"$gt": 10}},
       "validationLevel": "strict"}],
     {"collMod": "cs", "prepareConstraintValidationLevel": "yes"},
     "command"),
    ("the prepare flag on a collection without a level, then the upgrade",
     [{"create": "cn", "validator": {"a": {"$gt": 10}}},
      {"collMod": "cn", "prepareConstraintValidationLevel": True}],
     {"collMod": "cn", "validationLevel": "constraint"},
     "command"),
    ("the upgrade with a document that breaks the validator",
     [{"create": "cw"},
      {"insert": "cw", "documents": [{"_id": 9, "a": 5}]},
      {"insert": "cw", "documents": [{"_id": 5, "a": 50}]},
      {"insert": "cw", "documents": [{"_id": 2, "a": 1}]},
      {"collMod": "cw", "validator": {"a": {"$gt": 10}}},
      {"collMod": "cw", "prepareConstraintValidationLevel": True}],
     {"collMod": "cw", "validationLevel": "constraint"},
     "command"),
    ("the options of a constraint collection",
     [{"create": "k", "validator": {"a": {"$gt": 10}},
       "validationLevel": "constraint"}],
     None,
     "options:k"),
]


def prepare(client):
    """The collections the cases drop and rebuild."""
    db = client[DB]
    for name in ("c", "cw", "cn", "cs", "cm", "cu", "cb", "ca", "cts", "k"):
        try:
            db.drop_collection(name)
        except Exception:
            pass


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
        prepare(client)
    version8 = mongo.admin.command("buildInfo")["version"]
    version9 = mongo9.admin.command("buildInfo")["version"]

    lines = []
    for title, setup, body, kind in CASES:
        answers = {}
        setups = {}
        for name, client in (("8.3.9", mongo), ("9.0.8", mongo9),
                             ("kdb", kdb)):
            prepare(client)
            setup_answer = "-"
            for command in setup:
                setup_answer = run(client, command)
            if kind == "options:k":
                answer = options(client, "k")
            else:
                answer = run(client, body)
            setups[name] = setup_answer
            answers[name] = answer
        lines.append("=== CASE %s" % title)
        for name in ("8.3.9", "9.0.8", "kdb"):
            lines.append("    %s setup : %s" % (name, setups[name]))
            lines.append("    %s : %s" % (name, answers[name]))
        lines.append("")

    header = [
        "# reference 8: mongod %s" % version8,
        "# reference 9: mongod %s" % version9,
        "# cases: %d" % len(CASES),
        "",
    ]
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
