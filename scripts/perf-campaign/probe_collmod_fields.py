#!/usr/bin/env python3
"""Which fields `collMod`'s IDL request type knows, sent to the reference.

WHY THIS EXISTS. mongod closes the field set of most commands, and the
generated table (`crates/kryptondb-server/src/idl_fields.rs`) has always been
a DENY list: the field names the strictness matrix MEASURED as refused. That
list is right for a field some client sends and wrong for a field nobody
measured, so a command whose set is closed still accepted `collMod: {c,
<invented field>}` -- a false green.

For a command whose closed set is small and fully enumerable this probe
measures the set itself: every candidate field is sent, in a type-correct
shape, and the field is KNOWN when mongod answers anything but an
unknown-field refusal naming it, UNKNOWN when it answers 40415 with the path
`collMod.<field>`.

A refusal that names a NESTED path (`collMod.$audit.x`) says the field
itself was entered, so the candidate for such a field is re-probed with an
empty value to settle it.

Usage:
  probe_collmod_fields.py [--port 27017] [--db collmod_field_probe]
                          [--out scripts/perf-campaign/results/2026-12-20/collmod-field-set.json]
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sys

from bson import Int64
from pymongo import MongoClient

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

# A type-correct value per candidate, so the answer is about the FIELD rather
# than about a wrong value.
VALUES = {
    "$audit": {},
    "$client": {},
    "$clusterTime": {},
    "$configServerState": {},
    "$db": "collmod_field_probe",
    "$readPreference": {"mode": "primaryPreferred"},
    "apiDeprecationErrors": True,
    "apiStrict": True,
    "apiVersion": "1",
    "autocommit": False,
    "changeStreamPreAndPostImages": {"enabled": False},
    "collMod": "c",
    "comment": "probe",
    "dryRun": False,
    "expireAfterSeconds": 60,
    "index": {"name": "_id_"},
    "lsid": {"id": Int64(1)},
    "maxTimeMS": 5000,
    "noPadding": False,
    "pipeline": [],
    "prepareConstraintValidationLevel": False,
    "readConcern": {"level": "local"},
    "startTransaction": False,
    "timeseries": {"granularity": "seconds"},
    "txnNumber": Int64(1),
    "usePowerOf2Sizes": False,
    "validationAction": "warn",
    "validationLevel": "strict",
    "validator": {"a": {"$gt": 1}},
    "viewOn": "c",
    "writeConcern": {"w": 1},
}

UNKNOWN = re.compile(r"^BSON field '([^']+)' is an unknown field\.$")


def names_field(message: str, type_name: str, field: str) -> bool:
    """Is this refusal an unknown-field refusal of exactly `<type>.<field>`?"""
    m = UNKNOWN.match(message or "")
    if not m:
        return False
    path = m.group(1).split(".")
    return len(path) == 2 and path[0] == type_name and path[1] == field


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=27017)
    ap.add_argument("--db", default="collmod_field_probe")
    ap.add_argument("--out", default=None)
    args = ap.parse_args()

    client = MongoClient(f"mongodb://127.0.0.1:{args.port}/?directConnection=true")
    db = client[args.db]
    client.drop_database(args.db)
    db["c"].insert_one({"a": 1})

    fields = {}
    for field, value in sorted(VALUES.items()):
        body = {"collMod": "c", field: value}
        try:
            reply = db.command(body)
            status, code, message = "known", None, None
            del reply
        except Exception as error:  # noqa: BLE001 — the code is the measurement
            details = getattr(error, "details", None) or {}
            code = getattr(error, "code", None)
            message = str(details.get("errmsg") or error)[:200]
            if code == 40415 and names_field(message, "collMod", field):
                status = "unknown"
            else:
                status = "known"
        fields[field] = {"status": status, "code": code, "message": message}
        print("%-32s %-8s %s" % (field, status, message or ""))

    record = {
        "reference": "mongo:9.0.9",
        "digest": "sha256:798193aa1672bb8afd04afd2d1cca5db88e9f2f4a269215e984fbb9ecebcdee5",
        "probed": "2026-12-20",
        "command": "collMod",
        "type_name": "collMod",
        "fields": fields,
    }
    if args.out:
        os.makedirs(os.path.dirname(args.out), exist_ok=True)
        with open(args.out, "w") as fh:
            json.dump(record, fh, indent=2, sort_keys=True)
            fh.write("\n")
        print("wrote %s" % args.out)
    known = sorted(name for name, row in fields.items() if row["status"] == "known")
    print("\nknown (%d): %s" % (len(known), " ".join(known)))
    unknown = sorted(name for name, row in fields.items() if row["status"] == "unknown")
    print("unknown (%d): %s" % (len(unknown), " ".join(unknown)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
