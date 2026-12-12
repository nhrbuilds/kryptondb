#!/usr/bin/env python3
"""Show mongod's winning plan, and whether it re-checks the predicate.

This is the probe that decided the index lane's shape: mongod answers an
indexed range from the index key and does NOT re-check the predicate against
the record, so a filter that the index answers exactly comes back with no
residual `filter` stage, while a filter the index cannot answer comes back
with one.

Example:
  python3 probe_exact_plan.py
"""

import json

from pymongo import MongoClient

c = MongoClient('mongodb://127.0.0.1:27099/?directConnection=true')
db = c['exactprobe']
db.drop_collection('t')
t = db['t']
docs = [
  {'_id': 1, 'i': 10000},
  {'_id': 2, 'i': 10001},
  {'_id': 3, 'i': 9999},
  {'_id': 4, 'i': 10000.5},
  {'_id': 5, 'i': 'abc'},
  {'_id': 6, 'i': [5]},
  {'_id': 7, 'i': [10000]},
  {'_id': 8, 'i': [[10000]]},
  {'_id': 9, 'i': True},
  {'_id': 10, 'i': None},
  {'_id': 11, 'i': {'a': 1}},
  {'_id': 12, 'i': 10000, 's': 'x'},
  {'_id': 13},
]
t.insert_many(docs)
t.create_index([('i', 1)])


def show(filter_spec, label):
    ids = sorted(d['_id'] for d in t.find(filter_spec))
    ex = db.command('explain', {'find': 't', 'filter': filter_spec}, verbosity='queryPlanner')
    qp = ex.get('queryPlanner', ex)

    def strip(n):
        if isinstance(n, dict):
            return {k: strip(v) for k, v in n.items() if k not in ('$indexStats',)}
        if isinstance(n, list):
            return [strip(x) for x in n]
        return n

    print('===', label, json.dumps(filter_spec))
    print('  matches:', ids)
    print('  plan:', json.dumps(strip(qp.get('winningPlan', qp)), default=str)[:900])


show({'i': {'$gte': 10000}}, 'gte only')
show({'i': {'$gt': 10000}}, 'gt only')
show({'i': {'$gte': 10000}, 's': 'x'}, 'gte plus other')
show({'i': {'$gte': 10000, '$lt': 10001}}, 'gte+lt')
show({'i': {'$in': [10000, 10001]}}, 'in')
show({'i': {'$gte': 10000}, '_id': {'$gte': 1}}, 'gte plus _id range')
print('index info:', list(t.index_information().keys()))
print('multikey?', db.command('collStats', 't'))
