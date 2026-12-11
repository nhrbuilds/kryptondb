#!/usr/bin/env python3
"""Differential check of the relative-unit forms: mongod against the in-tree parser.

Every form is asked of both, and the answers are compared as the *shift* the
form applies to the bare date it carries. The shift is the comparison because
the two read a date that carries no zone differently: mongod reads it in the
timezone its process runs in, the in-tree parser reads it as UTC. Each side
measures against its own answer for the bare date, so that difference cancels.

Usage: differential.py <forms.json> [harness]
"""
import binascii
import json
import subprocess
import sys

from pymongo import MongoClient

URI = "mongodb://127.0.0.1:27017/?directConnection=true"


def mongod_value(client, text):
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


def ours_values(harness, texts):
    payload = "\n".join(text.encode("utf-8").hex() for text in texts)
    proc = subprocess.run([harness], input=payload, capture_output=True, text=True)
    if proc.returncode != 0:
        raise SystemExit("harness failed: " + proc.stderr[:2000])
    lines = proc.stdout.splitlines()
    if len(lines) != len(texts):
        raise SystemExit("harness gave %d lines for %d inputs" % (len(lines), len(texts)))
    out = []
    for line in lines:
        parts = line.split("\t", 1)
        if parts[0] == "OK":
            out.append({"status": "OK", "value": int(parts[1])})
        else:
            message = binascii.unhexlify(parts[1]).decode("utf-8", "replace")
            out.append({"status": "ERR", "error": message})
    return out


def main():
    entries = json.load(open(sys.argv[1]))
    harness = sys.argv[2] if len(sys.argv) > 2 else "harness"
    client = MongoClient(URI, serverSelectionTimeoutMS=5000)
    bases = sorted({entry["base"] for entry in entries})
    mongod = dict(zip(bases, [mongod_value(client, b) for b in bases]))
    ours = dict(zip(bases, ours_values(harness, bases)))
    agree = 0
    bad = []
    worded = []
    for entry in entries:
        text = entry["form"]
        base = entry["base"]
        m = mongod_value(client, text)
        o = ours_values(harness, [text])[0]
        if m["status"] == "OK" and o["status"] == "OK":
            m_shift = m["value"] - mongod[base]["value"]
            o_shift = o["value"] - ours[base]["value"]
            if m_shift == o_shift:
                agree += 1
            else:
                bad.append((text, "shift %d" % m_shift, "shift %d" % o_shift))
        elif m["status"] == "ERR" and o["status"] == "ERR":
            if m["error"] == o["error"]:
                agree += 1
            else:
                worded.append((text, m["error"], o["error"]))
        else:
            bad.append((text, "mongod " + m["status"] + " " + m.get("error", ""),
                        "ours " + o["status"] + " " + o.get("error", "")))
    print("")
    print("forms: %d   agreeing: %d   disagreeing: %d   both refuse in other words: %d"
          % (len(entries), agree, len(bad), len(worded)))
    for text, a, b in bad:
        print("---")
        print("form:   %r" % text)
        print("mongod: %s" % a)
        print("ours:   %s" % b)
    for text, a, b in worded:
        print("~~~")
        print("form:   %r" % text)
        print("mongod: %s" % a)
        print("ours:   %s" % b)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
