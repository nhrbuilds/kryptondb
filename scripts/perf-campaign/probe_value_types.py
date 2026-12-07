#!/usr/bin/env python3
"""Probe the BSON types of the values mongod answers.

Three families are measured here (mongod 8.3.9 and mongod 9.0.8, 2026-12-08):
a percentile and a median are always DOUBLEs; a $bucketAuto bucket's
_id.max is the largest key and its count is an Int32; the counters of
$collStats' latencyStats and of $indexStats' accesses.ops are plain
numbers. Every answer is written with its BSON TYPE.

Usage: probe_value_types.py [--mongo-port 27099] [--mongo9-port 27100]
                             [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse
import re

from bson.decimal128 import Decimal128
from bson.int64 import Int64
from pymongo import MongoClient


def typed(value):
    if isinstance(value, bool):
        return 'bool:%r' % value
    if isinstance(value, Int64):
        return 'int64:%d' % value
    if isinstance(value, int):
        return 'int32:%d' % value
    if isinstance(value, float):
        return 'double:%r' % value
    if isinstance(value, Decimal128):
        return 'decimal:%s' % value
    if isinstance(value, str):
        return 'string:%s' % value
    if isinstance(value, dict):
        return 'document:{%s}' % ','.join('%s=%s' % (k, typed(v)) for k, v in value.items())
    if isinstance(value, list):
        return 'array:[%s]' % ','.join(typed(v) for v in value)
    return '%s:%r' % (type(value).__name__, value)


def group_value(client, op):
    out = list(client['probevalues'].c.aggregate([{'$group': {'_id': None, 'r': op}}]))
    return out[0]['r']


def bucket_auto(client, buckets):
    out = list(client['probevalues'].c.aggregate([{'$bucketAuto': {'groupBy': '$i', 'buckets': buckets}}]))
    return [{'min': b['_id']['min'], 'max': b['_id']['max'], 'count': b['count']} for b in out]


def latency_stats(client):
    out = list(client['probevalues'].c.aggregate([{'$collStats': {'latencyStats': {}}}]))
    stats = out[0]['latencyStats']
    return {block: dict(stats[block]) for block in sorted(stats)}


def index_stats(client):
    out = list(client['probevalues'].c.aggregate([{'$indexStats': {}}]))
    return {d['name']: {'ops': d['accesses']['ops']} for d in out}


CASES = [
    ('$percentile of an integer', lambda c: group_value(c, {'$percentile': {'p': [0.5], 'input': '$i', 'method': 'approximate'}})),
    ('$percentile of a double', lambda c: group_value(c, {'$percentile': {'p': [0.5], 'input': '$d', 'method': 'approximate'}})),
    ('$percentile of a decimal', lambda c: group_value(c, {'$percentile': {'p': [0.5], 'input': '$dec', 'method': 'approximate'}})),
    ('$median of an integer', lambda c: group_value(c, {'$median': {'input': '$i', 'method': 'approximate'}})),
    ('$median of a double', lambda c: group_value(c, {'$median': {'input': '$d', 'method': 'approximate'}})),
    ('$median of a decimal', lambda c: group_value(c, {'$median': {'input': '$dec', 'method': 'approximate'}})),
    ('$bucketAuto with two buckets', lambda c: bucket_auto(c, 2)),
    ('$bucketAuto with three buckets', lambda c: bucket_auto(c, 3)),
    ("$collStats' latencyStats counters", latency_stats),
    ("$indexStats' accesses.ops", index_stats),
]


def types_only(text):
    """The answer with every number replaced: the shape, not the value."""
    return re.sub(r'\d+(\.\d+)?', '#', text)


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
        db = client['probevalues']
        try:
            db.c.drop()
        except Exception:
            pass
        db.c.insert_many([
            {'_id': 1, 'i': 5, 'd': 5.5, 'dec': Decimal128('5.5')},
            {'_id': 2, 'i': 7, 'd': 1.5, 'dec': Decimal128('1.5')},
            {'_id': 3, 'i': 9, 'd': 3.5, 'dec': Decimal128('3.5')},
        ])
        for title, fn in CASES:
            try:
                answers[(label, title)] = typed(fn(client))
            except Exception as exc:
                details = getattr(exc, 'details', None) or {}
                answers[(label, title)] = 'error %s %s' % (getattr(exc, 'code', '?'), details.get('errmsg', exc))
        client.close()

    agree = 0
    differ = 0
    for title, _fn in CASES:
        print('=== CASE %s' % title)
        for label, _port in servers:
            print('    %-7s: %s' % (label, answers[(label, title)]))
        # The latency counters count the HOST's operations, so only
        # their TYPE is comparable there.
        norm = types_only if 'latencyStats' in title else (lambda t: t)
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