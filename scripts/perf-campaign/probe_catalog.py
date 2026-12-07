#!/usr/bin/env python3
"""Probe the catalog stages' answers.

mongod's $listCatalog names every index with an ident of its own ("idxIdent")
and its $listClusterCatalog lists every collection of the CLUSTER -- on a
standalone, of the server -- with the collection's own options.

Usage:
  probe_catalog.py [--mongo-port 27099] [--mongo9-port 27100]
                    [--kryptondb-port 27199]
"""
from __future__ import annotations

import argparse

from pymongo import MongoClient


def fields(doc):
    """The field names a catalog document carries."""
    return sorted(doc.keys())


def run_case(client, body, dbname):
    try:
        out = list(
            client[dbname]
            .command(dict(body, cursor={}))
            .get('cursor', {})
            .get('firstBatch', [])
        )
    except Exception as exc:
        details = getattr(exc, 'details', None) or {}
        return 'error %s %s' % (getattr(exc, 'code', '?'), details.get('errmsg', exc))
    if not out:
        return 'no documents'
    first = out[0]
    extra = ''
    if 'idxIdent' in first:
        extra = ' idxIdent=%d' % len(first['idxIdent'])
    return 'documents=%d fields=%s%s' % (len(out), ','.join(fields(first)), extra)


CASES = [
    (
        '$listCatalog at a database scope',
        {'aggregate': 1, 'pipeline': [{'$listCatalog': {}}]},
        'probecat',
    ),
    (
        '$listCatalog of one collection',
        {'aggregate': 'c', 'pipeline': [{'$listCatalog': {}}]},
        'probecat',
    ),
    (
        '$listClusterCatalog at admin',
        {'aggregate': 1, 'pipeline': [{'$listClusterCatalog': {}}]},
        'admin',
    ),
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
        client = MongoClient(
            'mongodb://127.0.0.1:%d' % port, directConnection=True, serverSelectionTimeoutMS=8000
        )
        db = client['probecat']
        try:
            db.c.drop()
        except Exception:
            pass
        db.c.insert_one({'_id': 1, 'v': 2})
        try:
            db.create_index([('v', 1)])
        except Exception:
            pass
        for title, stage, dbname in CASES:
            answers[(label, title)] = run_case(client, stage, dbname)
        client.close()

    agree = 0
    differ = 0
    for title, _stage, _dbname in CASES:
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