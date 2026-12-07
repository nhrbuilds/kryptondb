#!/usr/bin/env python3
"""Probe the two missing expression operators and the window's operators.

  * $currentDate as an EXPRESSION (mongod takes an empty object; a
    non-object is the code 10065 and a non-empty object the code
    9428201, both refused while the stage is parsed);
  * $mergeObjects in a $setWindowFields output (the merge of the
    window's documents);
  * an operator a $setWindowFields output does not know (the code 9,
    "Unrecognized window function, $X").

Measured on mongod 8.3.9, mongod 9.0.8 and KryptonDB (2026-12-08).

Usage:
  probe_missing_operators.py [--mongo-port 27099] [--mongo9-port 27100]
                              [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse
import re

from pymongo import MongoClient


def typed(value):
    if isinstance(value, dict):
        return 'document:{%s}' % ','.join('%s=%s' % (k, typed(v)) for k, v in value.items())
    if isinstance(value, list):
        return 'array:[%s]' % ','.join(typed(v) for v in value)
    if isinstance(value, bool):
        return 'bool:%r' % value
    if hasattr(value, 'year') and hasattr(value, 'hour'):
        return 'date:%s' % value.isoformat()
    if isinstance(value, int):
        return 'int32:%d' % value
    if isinstance(value, float):
        return 'double:%r' % value
    if isinstance(value, str):
        return 'string:%s' % value
    return '%s:%r' % (type(value).__name__, value)


CASES = [
    ('$currentDate with an empty object', {'$project': {'a': {'$currentDate': {}}}}),
    ('$currentDate with a boolean', {'$project': {'a': {'$currentDate': True}}}),
    ('$currentDate with an argument', {'$project': {'a': {'$currentDate': {'type': 'date'}}}}),
    ('$currentDate in $addFields', {'$addFields': {'a': {'$currentDate': {}}}}),
    ('$mergeObjects in a window output', {'$setWindowFields': {'partitionBy': '$x', 'sortBy': {'a': 1}, 'output': {'o': {'$mergeObjects': '$w'}}}}),
    ('an unknown window operator', {'$setWindowFields': {'partitionBy': '$x', 'sortBy': {'a': 1}, 'output': {'o': {'$bogusOperator': 1}}}}),
    ('$currentDate in a window output', {'$setWindowFields': {'partitionBy': '$x', 'sortBy': {'a': 1}, 'output': {'o': {'$currentDate': {}}}}}),
    ('$top of a field', {'$setWindowFields': {'partitionBy': '$x', 'sortBy': {'a': 1}, 'output': {'o': {'$top': {'output': '$v', 'sortBy': {'v': -1}}}}}}),
    ('$topN of a field', {'$setWindowFields': {'partitionBy': '$x', 'sortBy': {'a': 1}, 'output': {'o': {'$topN': {'output': '$v', 'n': 2, 'sortBy': {'v': -1}}}}}}),
    ('$bottom of a field', {'$setWindowFields': {'partitionBy': '$x', 'sortBy': {'a': 1}, 'output': {'o': {'$bottom': {'output': '$v', 'sortBy': {'v': 1}}}}}}),
    ('$bottomN of a field', {'$setWindowFields': {'partitionBy': '$x', 'sortBy': {'a': 1}, 'output': {'o': {'$bottomN': {'output': '$v', 'n': 2, 'sortBy': {'v': 1}}}}}}),
    ('$top without a sortBy', {'$setWindowFields': {'partitionBy': '$x', 'sortBy': {'a': 1}, 'output': {'o': {'$top': {'output': '$v'}}}}}),
]


def run_case(client, stage):
    db = client['probeops']
    try:
        out = list(db.c.aggregate([stage], maxTimeMS=5000))
    except Exception as exc:
        details = getattr(exc, 'details', None) or {}
        return 'error %s %s' % (getattr(exc, 'code', '?'), details.get('errmsg', exc))
    return typed(out[0]) if out else 'empty'


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument('--mongo-port', type=int, default=27099)
    ap.add_argument('--mongo9-port', type=int, default=27100)
    ap.add_argument('--kryptondb-port', type=int, default=27199)
    args = ap.parse_args()

    servers = [('mongo8', args.mongo_port), ('mongo9', args.mongo9_port), ('kdb', args.kryptondb_port)]
    answers = {}
    for label, port in servers:
        client = MongoClient('mongodb://127.0.0.1:%d' % port, directConnection=True, serverSelectionTimeoutMS=8000)
        db = client['probeops']
        try:
            db.c.drop()
        except Exception:
            pass
        db.c.insert_many([{'_id': 1, 'x': 'p', 'a': 1, 'w': {'k1': 1}, 'v': 10}, {'_id': 2, 'x': 'p', 'a': 2, 'w': {'k2': 2}, 'v': 30}])
        for title, stage in CASES:
            answers[(label, title)] = run_case(client, stage)
        client.close()

    agree = 0
    differ = 0
    for title, _stage in CASES:
        print('=== CASE %s' % title)
        for label, _port in servers:
            print('    %-7s: %s' % (label, answers[(label, title)]))
        # The current date is the moment of the call: only its TYPE is
        # comparable.
        norm = lambda t: re.sub(r'date:[0-9T:.\-]+', 'date:#', t)
        mongo = {norm(answers[('mongo8', title)]), norm(answers[('mongo9', title)])}
        if len(mongo) == 1 and norm(answers[('kdb', title)]) == norm(answers[('mongo8', title)]):
            agree += 1
            print('    verdict: agree')
        else:
            differ += 1
            print('    verdict: differs')
    print('=== SUMMARY')
    print('    cases: %d' % len(CASES))
    print('    agree: %d' % agree)
    print('    differ: %d' % differ)
    return 0


if __name__ == '__main__':
    raise SystemExit(main())