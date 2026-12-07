#!/usr/bin/env python3
"""Probe the $currentOp stage's answer.

mongod answers $currentOp with one document per running command (probed on
mongod 8.3.9 and mongod 9.0.8, 2026-12-08). The COUNT is the host's data --
the operations that happen to be running -- so the probe compares the
document's SHAPE: the fields it carries.

Usage:
  probe_current_op.py [--mongo-port 27099] [--mongo9-port 27100]
                       [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse

from pymongo import MongoClient


def run_case(client):
    try:
        out = list(
            client['admin']
            .command({'aggregate': 1, 'pipeline': [{'$currentOp': {}}], 'cursor': {}})
            .get('cursor', {})
            .get('firstBatch', [])
        )
    except Exception as exc:
        details = getattr(exc, 'details', None) or {}
        return 'error %s %s' % (getattr(exc, 'code', '?'), details.get('errmsg', exc))
    if not out:
        return 'no documents'
    fields = set()
    for d in out:
        fields |= set(d.keys())
    return 'documents=%d fields=%s' % (len(out), ','.join(sorted(fields)))


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument('--mongo-port', type=int, default=27099)
    ap.add_argument('--mongo9-port', type=int, default=27100)
    ap.add_argument('--kryptondb-port', type=int, default=27199)
    args = ap.parse_args()

    servers = [('mongo8', args.mongo_port), ('mongo9', args.mongo9_port), ('kdb', args.kryptondb_port)]
    answers = {}
    for label, port in servers:
        client = MongoClient(
            'mongodb://127.0.0.1:%d' % port, directConnection=True, serverSelectionTimeoutMS=8000
        )
        answers[label] = run_case(client)
        client.close()

    print('=== CASE $currentOp at admin')
    for label, _port in servers:
        print('    %-7s: %s' % (label, answers[label]))
    shapes = {a.split('fields=')[1] for a in answers.values() if 'fields=' in a}
    print('    verdict: %s' % ('agree' if len(shapes) == 1 else 'differs'))
    print('=== SUMMARY')
    print('    cases: 1')
    print('    agree: %d' % (1 if len(shapes) == 1 else 0))
    print('    differ: %d' % (0 if len(shapes) == 1 else 1))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())