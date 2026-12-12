#!/usr/bin/env python3
"""Measure the relative-unit words a live mongod accepts, and what each is worth.

Each word is measured through $toDate, the operator KryptonDB answers for:

  * $dateDiff between $$NOW and the parsed date, in milliseconds, gives the
    distance the word moved the value. The distance a word moves it is
    measured against a baseline ("0 <word> ago") so that the clock moving
    between the two probes cancels out. The difference of the two distances
    is the exact worth of one unit.
  * whether mongod accepts the word at all, and the exact wording of the
    refusal when it does not.

Usage: probe_units.py <words.json> <out.json>
"""
import json
import sys

from pymongo import MongoClient

URI = "mongodb://127.0.0.1:27017/?directConnection=true"


def measure(client, text):
    """The distance in ms between now and the date the string names."""
    try:
        reply = client["probe"].command(
            "aggregate", 1,
            pipeline=[{"$documents": [{"_id": 1}]},
                      {"$project": {
                          "now": "$$NOW",
                          "p": {"$toDate": text},
                          "d": {"$dateDiff": {"startDate": "$$NOW",
                                              "endDate": "$p",
                                              "unit": "millisecond"}},
                      }}],
            cursor={},
        )
    except Exception as error:
        message = str(error)
        marker = "caused by :: "
        if marker in message:
            message = message.split(marker, 1)[1]
        message = message.split(", full error:", 1)[0].strip()
        return {"status": "ERR", "error": message}
    batch = reply["cursor"]["firstBatch"]
    if not batch:
        return {"status": "ERR", "error": "no batch"}
    row = batch[0]
    return {"status": "OK", "now": row["now"].timestamp() * 1000,
            "delta_ms": row["d"], "value": row["p"].timestamp() * 1000}


def main():
    words = json.load(open(sys.argv[1]))
    client = MongoClient(URI, serverSelectionTimeoutMS=5000)
    print("server:", client.server_info()["version"], file=sys.stderr)
    out = {}
    for word in words:
        entry = {}
        for count in (0, 1, 2):
            entry[str(count)] = measure(client, "%d %s ago" % (count, word))
        entry["plain"] = measure(client, "1 %s" % word)
        out[word] = entry
        print("  %-14s %s" % (word, json.dumps(
            {k: (v.get("delta_ms") if v["status"] == "OK" else "ERR")
             for k, v in entry.items()})), file=sys.stderr)
    json.dump(out, open(sys.argv[2], "w"), indent=2, sort_keys=True)
    client.close()
    print("measured %d words" % len(out), file=sys.stderr)


if __name__ == "__main__":
    main()
