<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [50000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| medium | bulk insert | 208k docs/s | 163k docs/s | 0.79× |
| medium | create index {i:1} | 39.8 ms | 50.7 ms | 1.27× |
| medium | find_one by {i:1} (p50) | 49 µs | 127 µs | 2.58× |
| medium | find_one by {i:1} (p95) | 110 µs | 238 µs | 2.17× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 254 µs | 609 µs | 2.39× |
| medium | sort i:-1 limit 100 (p50) | 220 µs | 448 µs | 2.04× |
| medium | count {i:>=half} (p50) | 399 µs | 7.3 ms | 18.19× |
| medium | distinct g (p50) | 8.3 ms | 31.0 ms | 3.73× |
| medium | $group 100 buckets (p50) | 10.7 ms | 20.5 ms | 1.93× |
| medium | $match+$count over a scan (p50) | 641 µs | 3.7 ms | 5.76× |
| medium | insert_one (p50) | 78 µs | 102 µs | 1.31× |
| medium | update_one by _id (p50) | 78 µs | 114 µs | 1.47× |
| medium | delete_one by _id (p50) | 53 µs | 109 µs | 2.07× |
| medium | update_many 10% of docs (p50) | 23.3 ms | 50.7 ms | 2.18× |
| medium | create index {g:1} | 38.9 ms | 75.4 ms | 1.94× |
| medium | delete_many 10% of docs | 30.1 ms | 38.7 ms | 1.28× |
| medium | $lookup+$count orders→users (p50) | 35.4 ms | 50.5 ms | 1.43× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 13.4 ms | 14.8 ms | 1.11× |
| medium | sort s:-1 limit 100 (p50) | 13.9 ms | 16.4 ms | 1.18× |
| medium | sort s:1 no limit (p50) | 101.4 ms | 124.2 ms | 1.22× |
| medium | dropDatabase | 176 µs | 408 µs | 2.33× |
