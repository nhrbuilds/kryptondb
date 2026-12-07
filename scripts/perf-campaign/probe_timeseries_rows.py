#!/usr/bin/env python3
"""Probe the time-series rows mongod enforces.

Three things (probed on mongod 8.3.9 and mongod 9.0.8, 2026-12-08): a
time-series collection may not carry a validator; the options echo carries
the EFFECTIVE bucket span; and a time-series bucket namespace may not be
created directly.

Usage:
  probe_timeseries_rows.py [--mongo-port 27099] [--mongo9-port 27100]
                            [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse

from pymongo import MongoClient


def create(client, name, options):
    try:
        cmd = {'create': name}
        cmd.update(options)
        client['probets'].command(cmd)
        return 'ok'
    except Exception as exc:
        details = getattr(exc, 'details', None) or {}
        return 'error %s %s' % (getattr(exc, 'code', '?'), details.get('errmsg', exc))


def options_echo(client):
    try:
        info = client['probets'].command({'listCollections': 1, 'filter': {'name': 'ts2'}})
    except Exception as exc:
        details = getattr(exc, 'details', None) or {}
        return 'error %s %s' % (getattr(exc, 'code', '?'), details.get('errmsg', exc))
    for coll in info.get('cursor', {}).get('firstBatch', []):
        ts = (coll.get('options') or {}).get('timeseries') or {}
        return 'timeField=%s metaField=%s granularity=%s bucketMaxSpanSeconds=%s' % (
            ts.get('timeField'),
            ts.get('metaField'),
            ts.get('granularity'),
            ts.get('bucketMaxSpanSeconds'),
        )
    return 'no collection'


CASES = [
    ('a time-series collection with a validator', lambda c: create(c, 'ts1', {
        'timeseries': {'timeField': 't'},
        'validator': {'t': {'$type': 'int'}},
        'validationLevel': 'moderate',
    })),
    ('the options echo of a time-series collection', options_echo),
    ('a time-series bucket namespace', lambda c: create(c, 'system.buckets.manual', {
        'timeseries': {'timeField': 't'},
    })),
    ('a plain collection in the bucket namespace', lambda c: create(c, 'system.buckets.plain', {})),
]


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
        db = client['probets']
        for name in ('ts1', 'ts2', 'system.buckets.manual', 'system.buckets.plain'):
            try:
                db.drop_collection(name)
            except Exception:
                pass
        # The collection the options echo reads.
        cmd = {'create': 'ts2'}
        cmd.update({'timeseries': {'timeField': 't', 'metaField': 'm', 'granularity': 'hours'}})
        try:
            db.command(cmd)
        except Exception:
            pass
        for title, fn in CASES:
            answers[(label, title)] = fn(client)
        client.close()

    agree = 0
    differ = 0
    for title, _fn in CASES:
        print('=== CASE %s' % title)
        for label, _port in servers:
            print('    %-7s: %s' % (label, answers[(label, title)]))
        mongo = {answers[('mongo8', title)], answers[('mongo9', title)]}
        if len(mongo) == 1 and answers[('kdb', title)] == answers[('mongo8', title)]:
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