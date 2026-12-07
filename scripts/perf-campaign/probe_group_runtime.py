from pymongo import MongoClient

cases = [
 ('asin', {'$asin': '$x'}),
 ('acos', {'$acos': '$x'}),
 ('atanh', {'$atanh': '$x'}),
 ('divide by zero', {'$divide': ['$x', 0]}),
 ('add a string', {'$add': ['$x', 'y']}),
 ('multiply a string', {'$multiply': ['$x', 'y']}),
 ('mod a string', {'$mod': ['$x', 'y']}),
 ('subtract a string', {'$subtract': ['$x', 'y']}),
 ('exp a string', {'$exp': '$x'}),
 ('sqrt a string', {'$sqrt': '$x'}),
 ('ln a string', {'$ln': '$x'}),
 ('concat a number', {'$concat': ['$x', 1]}),
 ('size a string', {'$size': '$x'}),
 ('toDecimal a string', {'$toDecimal': '$x'}),
 ('toInt a string', {'$toInt': '$x'}),
 ('pow a string base', {'$pow': ['$x', 2]}),
 ('atan2 a string', {'$atan2': ['$x', 1]}),
 ('bitAnd a string', {'$bitAnd': ['$x', 1]}),
]

for port, label in ((27099, 'mongo8'), (27100, 'mongo9'), (27199, 'kdb')):
    c = MongoClient('mongodb://127.0.0.1:%d' % port, directConnection=True, serverSelectionTimeoutMS=8000)
    db = c['probegroupwords']
    try:
        db.c.drop()
    except Exception:
        pass
    db.c.insert_one({'_id': 1, 'x': 2, 'y': 'str'})
    print('#####', label)
    for name, expr in cases:
        stage = {'$group': {'_id': None, 'a': {'$sum': expr}}}
        try:
            list(db.c.aggregate([stage], maxTimeMS=5000))
            print('  %-18s -> OK' % name)
        except Exception as e:
            d = getattr(e, 'details', None) or {}
            print('  %-18s -> %s %s' % (name, getattr(e, 'code', '?'), d.get('errmsg', e)))
    c.close()