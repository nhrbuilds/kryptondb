<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [50000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| medium | bulk insert | 166k docs/s | 153k docs/s | 0.92× |
| medium | create index {i:1} | 61.7 ms | 69.1 ms | 1.12× |
| medium | find_one by {i:1} (p50) | 85 µs | 131 µs | 1.54× |
| medium | find_one by {i:1} (p95) | 160 µs | 292 µs | 1.83× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 384 µs | 605 µs | 1.57× |
| medium | sort i:-1 limit 100 (p50) | 392 µs | 472 µs | 1.21× |
| medium | count {i:>=half} (p50) | 819 µs | 3.8 ms | 4.65× |
| medium | distinct g (p50) | 8.5 ms | 16.1 ms | 1.90× |
| medium | $group 100 buckets (p50) | 11.8 ms | 35.9 ms | 3.04× |
| medium | $match+$count over a scan (p50) | 656 µs | 4.1 ms | 6.24× |
| medium | insert_one (p50) | 68 µs | 119 µs | 1.76× |
| medium | update_one by _id (p50) | 67 µs | 110 µs | 1.63× |
| medium | delete_one by _id (p50) | 74 µs | 104 µs | 1.39× |
| medium | update_many 10% of docs (p50) | 25.7 ms | 47.4 ms | 1.84× |
| medium | create index {g:1} | 40.7 ms | 48.0 ms | 1.18× |
| medium | delete_many 10% of docs | 30.6 ms | 38.9 ms | 1.27× |
| medium | $lookup+$count orders→users (p50) | 33.9 ms | 52.0 ms | 1.53× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 16.6 ms | 14.5 ms | 0.88× |
| medium | sort s:-1 limit 100 (p50) | 17.9 ms | 25.6 ms | 1.43× |
| medium | sort s:1 no limit (p50) | 131.6 ms | 129.7 ms | 0.99× |
| medium | dropDatabase | 167 µs | 723 µs | 4.34× |
