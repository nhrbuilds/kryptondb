<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [50000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| medium | bulk insert | 202k docs/s | 143k docs/s | 0.71× |
| medium | create index {i:1} | 39.7 ms | 80.3 ms | 2.03× |
| medium | find_one by {i:1} (p50) | 61 µs | 149 µs | 2.45× |
| medium | find_one by {i:1} (p95) | 109 µs | 260 µs | 2.38× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 389 µs | 525 µs | 1.35× |
| medium | sort i:-1 limit 100 (p50) | 400 µs | 424 µs | 1.06× |
| medium | count {i:>=half} (p50) | 453 µs | 7.3 ms | 16.10× |
| medium | distinct g (p50) | 9.0 ms | 30.4 ms | 3.38× |
| medium | $group 100 buckets (p50) | 11.2 ms | 37.1 ms | 3.30× |
| medium | $match+$count over a scan (p50) | 590 µs | 7.4 ms | 12.51× |
| medium | insert_one (p50) | 58 µs | 123 µs | 2.12× |
| medium | update_one by _id (p50) | 54 µs | 136 µs | 2.53× |
| medium | delete_one by _id (p50) | 60 µs | 128 µs | 2.13× |
| medium | update_many 10% of docs (p50) | 23.6 ms | 72.1 ms | 3.06× |
| medium | create index {g:1} | 41.2 ms | 78.3 ms | 1.90× |
| medium | delete_many 10% of docs | 29.4 ms | 62.5 ms | 2.13× |
| medium | $lookup+$count orders→users (p50) | 33.2 ms | 86.4 ms | 2.60× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 13.5 ms | 20.8 ms | 1.54× |
| medium | sort s:-1 limit 100 (p50) | 12.9 ms | 23.6 ms | 1.83× |
| medium | sort s:1 no limit (p50) | 143.3 ms | 142.5 ms | 0.99× |
| medium | dropDatabase | 160 µs | 627 µs | 3.92× |
