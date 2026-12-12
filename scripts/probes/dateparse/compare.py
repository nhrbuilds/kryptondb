#!/usr/bin/env python3
"""Compare the in-tree parser with the answers mongod gave.

Usage: compare.py <corpus.json> <mongod-answers.json> [harness] [limit]
"""
import binascii
import json
import subprocess
import sys


def describe(parts):
    if len(parts) != 2:
        return repr(parts)
    if parts[0] == "OK":
        return "OK %s" % parts[1]
    return "ERR %r" % binascii.unhexlify(parts[1]).decode("utf-8", "replace")


def main():
    corpus = json.load(open(sys.argv[1]))
    expected = json.load(open(sys.argv[2]))
    harness = sys.argv[3] if len(sys.argv) > 3 else "./harness"
    limit = int(sys.argv[4]) if len(sys.argv) > 4 else 40
    payload = "\n".join(text.encode("utf-8").hex() for text in corpus)
    proc = subprocess.run([harness], input=payload, capture_output=True, text=True)
    if proc.returncode != 0:
        print("harness failed:", proc.stderr[:2000])
        return 2
    got = proc.stdout.splitlines()
    if len(got) != len(corpus):
        print("harness produced %d lines for %d inputs" % (len(got), len(corpus)))
        return 2
    failures = []
    for text, want, line in zip(corpus, expected, got):
        parts = line.split("\t", 1)
        if want["status"] == "OK":
            ok = len(parts) == 2 and parts[0] == "OK" and parts[1] == str(want["value"])
        else:
            ok = (len(parts) == 2 and parts[0] == "ERR"
                  and binascii.unhexlify(parts[1]).decode("utf-8", "replace") == want["value"])
        if not ok:
            failures.append((text, want, parts))
    print("cases: %d, matches: %d, failures: %d"
          % (len(corpus), len(corpus) - len(failures), len(failures)))
    for text, want, parts in failures[:limit]:
        print("---")
        print("input:  %r" % text)
        print("mongod: %s %r" % (want["status"], want["value"]))
        print("ours:   %s" % describe(parts))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
