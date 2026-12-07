#!/usr/bin/env python3
"""Probe the $group path's own failure wording and code.

mongod's $group path words an expression failure its own way and carries
its own codes: the code 7157803 ("Cannot apply $asin, value must be in
[-1, 1]"), the code 4848401 ("can't $divide by zero") and the code
7157723 ("only numbers and dates are allowed in an $add expression").

Every operator is probed with the same witness argument the expression
path uses, inside a $sum accumulator.

Usage:
  probe_group_words.py [--mongo-port 27099] [--mongo9-port 27100]
                        [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse
import importlib.util
import os

from pymongo import MongoClient

HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location(
    "expr_errors", os.path.join(HERE, "probe_expression_errors.py")
)
_mod = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_mod)
CASES = _mod.FOLD_CASES


def typed(value):
    if isinstance(value, dict):
        return 'document:{%s}' % ','.join('%s=%s' % (k, typed(v)) for k, v in value.items())
    if isinstance(value, list):
        return 'array:[%s]' % ','.join(typed(v) for v in value)
    return '%s:%r' % (type(value).__name__, value)


def run_case(client, op, arg):
    db = client['probegroupwords']
    try:
        db.c.drop()
    except Exception:
        pass
    db.c.insert_one({'_id': 1, 'x': 2, 'v': 10})
    stage = {'$group': {'_id': None, 'a': {'$sum': {op: arg}}}}
    try:
        out = list(db.c.aggregate([stage], maxTimeMS=5000))
    except Exception as exc:
        details = getattr(exc, 'details', None) or {}
        return 'error %s %s' % (getattr(exc, 'code', '?'), details.get('errmsg', exc))
    return 'ok ' + typed(out[0])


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
        for op, arg in CASES:
            answers[(label, op)] = run_case(client, op, arg)
        client.close()

    agree = 0
    differ = 0
    for op, _arg in CASES:
        print('=== CASE %s' % op)
        for label, _port in servers:
            print('    %-7s: %s' % (label, answers[(label, op)]))
        if answers[('mongo8', op)] == answers[('mongo9', op)] == answers[('kdb', op)]:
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