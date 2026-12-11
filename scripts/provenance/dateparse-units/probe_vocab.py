#!/usr/bin/env python3
"""Measure every relative-unit word a live mongod accepts, and what it is worth.

The base string is a plain date; a relative expression is only read when the
string carries a date of its own, so the measurement is

    "<base> 1 <word> ago"      the distance back from the base
    "<base> +1 <word>"         the distance forward from the base
    "<base> 2 <word> ago"      the distance back for two units
    "<base> next <word>"       the forward shift the keyword form makes

Every answer is the value mongod gives or the exact wording of its refusal.
Usage: probe_vocab.py <words.json> <out.json>
"""
import json
import sys

from pymongo import MongoClient

URI = "mongodb://127.0.0.1:27017/?directConnection=true"
BASE = "2026-01-02"


def ask(client, text):
    try:
        reply = client["probe"].command(
            "aggregate", 1,
            pipeline=[{"$documents": [{"_id": 1}]},
                      {"$project": {"x": {"$toDate": text}}}],
            cursor={})
        row = reply["cursor"]["firstBatch"][0]
        return {"status": "OK", "value": int(row["x"].timestamp() * 1000)}
    except Exception as error:
        message = str(error)
        marker = "caused by :: "
        if marker in message:
            message = message.split(marker, 1)[1]
        message = message.split(", full error:", 1)[0].strip()
        return {"status": "ERR", "error": message}


def main():
    words = json.load(open(sys.argv[1]))
    client = MongoClient(URI, serverSelectionTimeoutMS=5000)
    base = ask(client, BASE)
    print("base:", base, file=sys.stderr)
    out = {"base": base, "words": {}}
    for word in words:
        entry = {}
        for key, text in (
            ("ago1", "%s 1 %s ago" % (BASE, word)),
            ("ago2", "%s 2 %s ago" % (BASE, word)),
            ("plus1", "%s +1 %s" % (BASE, word)),
            ("next", "%s next %s" % (BASE, word)),
            ("last", "%s last %s" % (BASE, word)),
        ):
            entry[key] = ask(client, text)
        out["words"][word] = entry
        summary = {}
        for key, value in entry.items():
            if value["status"] == "OK":
                summary[key] = value["value"] - base["value"]
            else:
                summary[key] = "ERR"
        print("  %-14s %s" % (word, json.dumps(summary)), file=sys.stderr)
    json.dump(out, open(sys.argv[2], "w"), indent=1, sort_keys=True)
    client.close()


if __name__ == "__main__":
    main()
