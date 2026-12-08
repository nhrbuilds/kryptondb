#!/usr/bin/env python3
"""The CI differential job: mongod and KryptonDB must answer the same.

The roadmap's Tier 3 asks for "a mongod differential job" -- a CI job that
touches mongod and fails on any semantic difference. This is it.

It reuses the repository's own probes -- the case lists and the comparison
rules the records already use -- so CI and the records cannot drift:

* `probe_backlog_matrix` -- the 86-case matrix: values, BSON types, refusals;
* `probe_date_formats` -- 131 date strings, two operators.

The reference in CI is the `mongo:9.0.8` container, the same image the
release is measured against locally. The divergences that are DELIBERATE are
listed in `DELIBERATE`, each with the reason; anything else fails the job.

Usage:
  ci_differential.py --mongod-port 27117 --kryptondb-port 27118
"""
import argparse
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from pymongo import MongoClient

import probe_backlog_matrix as blm
import probe_date_formats as pdf


# The fields that name the SERVER or the SESSION, not the data. mongod
# answers with them; KryptonDB cannot, and a difference there measures the
# machine, not the software.
SERVER_FIELDS = ("$clusterTime", "operationTime", "opTime", "electionId",
                 "commitQuorum", "oidMachine", "host", "localTime", "uuid")


# The divergences the records name as DELIBERATE, with the reason. Each one is
# a difference that cannot be closed, because the two servers are measuring
# different things; `backlog-matrix.md` names them under "Deliberate, and
# recorded as such".
DELIBERATE = {
    # a random number: the two servers cannot agree by construction
    "research-9.0 2 | expression $rand":
        "a random value",
    # the wall clock: the two servers read it a moment apart
    "research-9.0 2 | expression $currentDate":
        "the wall clock",
    # mongod's WiredTiger allocates in 4 KiB blocks; KryptonDB is in-memory
    "research-9.0 5 | $collStats storageSize and totalIndexSize (engine accounting)":
        "the storage engine's own accounting",
    # the latency counters are the server's own history
    "research-9.0 5 | $collStats latencyStats types":
        "the server's own latency counters",
    # the operations running on the machine at that moment
    "research-9.0 6 | $currentOp on admin":
        "the operations running on the machine",
    # mongod lists every database on the host; KryptonDB only its own
    "research-9.0 6 | $listClusterCatalog on admin":
        "every database on the host",
    "research-9.0 6 | $listCatalog on admin":
        "every database on the host",
    # KryptonDB answers the wire version of the mongod it emulates (8.3),
    # so a driver talks to it the way it talks to mongod 8.3.9; the
    # MongoDB 9-only surfaces are measured on their own
    "research-9.0 4 | the hello reply's wire and message limits":
        "KryptonDB answers the 8.3 wire version on purpose",
}


def connect(port):
    client = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % port,
                         serverSelectionTimeoutMS=5000)
    client.admin.command("ping")
    return client


def strip_server_fields(value):
    """Drop the fields that name the server or the session."""
    if isinstance(value, dict):
        return dict((k, strip_server_fields(v)) for k, v in value.items()
                    if k not in SERVER_FIELDS)
    if isinstance(value, list):
        return [strip_server_fields(v) for v in value]
    return value


def check_backlog(mongo, kdb):
    """The 86-case matrix: every case, compared value by value."""
    failures = []
    for case in blm.cases():
        left = strip_server_fields(blm.run(mongo, case))
        right = strip_server_fields(blm.run(kdb, case))
        verdict, detail = blm.compare(left, right, case.get("focus"),
                                   bool(case.get("order_not_specified")),
                                   case.get("sort_key"))
        title = case["_section"] + " | " + case["_title"]
        if verdict == "agree" or title in DELIBERATE:
            continue
        failures.append((title, verdict, detail))
    return failures


def check_dates(mongo, kdb):
    """131 date strings, two operators, against the mongod in CI."""
    failures = []
    left_db = mongo["probedateformats"]
    right_db = kdb["probedateformats"]
    for text in pdf.DATE_STRINGS:
        for op, spec in (("$toDate", {"$toDate": text}),
                          ("$dateFromString",
                           {"$dateFromString": {"dateString": text}})):
            left = pdf.answer(left_db, spec)
            right = pdf.answer(right_db, spec)
            if left != right:
                failures.append(("%s | %r" % (op, text), "values-differ",
                                 "mongod %s / kryptondb %s" % (left, right)))
    return failures


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--mongod-port", type=int, default=27117)
    parser.add_argument("--kryptondb-port", type=int, default=27118)
    args = parser.parse_args()

    mongo = connect(args.mongod_port)
    kdb = connect(args.kryptondb_port)
    try:
        # the probes' own fixtures: the collections, the documents and the
        # indexes the cases read
        for client in (mongo, kdb):
            blm.seed(client)
            blm.setup_extra(client)
        failures = check_backlog(mongo, kdb) + check_dates(mongo, kdb)
    finally:
        mongo.close()
        kdb.close()

    if failures:
        print("FAILED: %d divergence(s) between mongod and kryptondb"
              % len(failures))
        for title, verdict, detail in failures:
            print("  %s" % title)
            print("     %s: %s" % (verdict, detail))
        return 1
    print("no divergence: the mongod in CI and kryptondb answer the same")
    return 0


if __name__ == "__main__":
    sys.exit(main())