#!/usr/bin/env python3
"""Compare KryptonDB's and mongod's answers over indexed filter shapes.

This is the live check behind the index lane that answers the predicate from
the index key (`CollectionState::matching_records_by_exact_index`): the same
corpus and the same fifteen filters go to both servers, and the two answers
must agree on every one of them.

Example:
  python3 probe_exact_live.py \
    'mongodb://127.0.0.1:27199/?directConnection=true' \
    'mongodb://127.0.0.1:27099/?directConnection=true'
"""

import sys

from bson import Decimal128
from pymongo import MongoClient

kdb = MongoClient(sys.argv[1])
mongod = MongoClient(sys.argv[2])

docs = [
  {'_id': 1, 's': 1},
  {'_id': 2, 's': 5},
  {'_id': 3, 's': 10},
  {'_id': 4, 's': 10000},
  {'_id': 5, 's': 10001},
  {'_id': 6, 's': 5.0},
  {'_id': 7, 's': 10.5},
  {'_id': 8, 's': 10000.5},
  {'_id': 9, 's': Decimal128('5.00')},
  {'_id': 10, 's': Decimal128('10000.25')},
  {'_id': 11, 's': 'v0'},
  {'_id': 12, 's': 'v1'},
  {'_id': 13, 's': True},
  {'_id': 14, 's': None},
  {'_id': 15},
  {'_id': 16, 's': 10000, 't': 'x'},
]

filters = [
  {'s': {'$gte': 10}}, {'s': {'$gt': 10}}, {'s': {'$lt': 10}}, {'s': {'$lte': 10}},
  {'s': {'$gte': 5, '$lt': 10001}}, {'s': 5}, {'s': {'$eq': 5}}, {'s': 5.0},
  {'s': {'$in': [5, 'v0', 10000]}}, {'s': {'$ne': 5}}, {'s': {'$exists': True}},
  {'s': {'$gte': 10}, 't': 'x'}, {'s': None}, {'s': {'$gte': 'v'}}, {'s': {'$gte': 10000}},
]

for name, client in (('kdb', kdb), ('mongod', mongod)):
    db = client['exactlive']
    db.drop_collection('t')
    db['t'].insert_many(docs, ordered=False)
    db['t'].create_index([('s', 1)])

bad = 0
for f in filters:
    a = sorted(d['_id'] for d in kdb['exactlive']['t'].find(f))
    b = sorted(d['_id'] for d in mongod['exactlive']['t'].find(f))
    ok = a == b
    if not ok:
        bad += 1
    print(('OK  ' if ok else 'DIFF'), f, 'kdb', a, 'mongod', b)
print('differences:', bad)
