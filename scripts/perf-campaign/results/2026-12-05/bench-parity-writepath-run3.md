<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| medium | bulk insert | 82k docs/s | 74k docs/s | 1.11× |
| medium | create index {i:1} | 136.8 ms | 138.0 ms | 1.01× |
| medium | find_one by {i:1} (p50) | 165 µs | 181 µs | 1.10× |
| medium | find_one by {i:1} (p95) | 524 µs | 492 µs | 0.94× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 782 µs | 1.0 ms | 1.28× |
| medium | sort i:-1 limit 100 (p50) | 688 µs | 1.1 ms | 1.56× |
| medium | count {i:>=half} (p50) | 1.6 ms | 9.8 ms | 6.31× |
| medium | distinct g (p50) | 24.2 ms | 44.1 ms | 1.82× |
| medium | $group 100 buckets (p50) | 27.1 ms | 54.3 ms | 2.01× |
| medium | $match+$count over a scan (p50) | 1.5 ms | 9.4 ms | 6.23× |
| medium | insert_one (p50) | 148 µs | 173 µs | 1.16× |
| medium | update_one by _id (p50) | 114 µs | 208 µs | 1.82× |
| medium | delete_one by _id (p50) | 108 µs | 172 µs | 1.59× |
| medium | update_many 10% of docs (p50) | 62.8 ms | 117.6 ms | 1.87× |
| medium | create index {g:1} | 85.1 ms | 136.5 ms | 1.60× |
| medium | delete_many 10% of docs | 50.4 ms | 92.6 ms | 1.84× |
| medium | $lookup+$count orders→users (p50) | 48.7 ms | 128.0 ms | 2.63× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 34.9 ms | 37.3 ms | 1.07× |
| medium | sort s:-1 limit 100 (p50) | 30.8 ms | 37.1 ms | 1.20× |
| medium | sort s:1 no limit (p50) | 282.7 ms | 349.3 ms | 1.24× |
| medium | dropDatabase | 380 µs | 1.0 ms | 2.64× |
| huge | bulk insert | 89k docs/s | 100k docs/s | 0.89× |
| huge | create index {i:1} | 1.22 s | 1.35 s | 1.11× |
| huge | find_one by {i:1} (p50) | 117 µs | 311 µs | 2.67× |
| huge | find_one by {i:1} (p95) | 214 µs | 966 µs | 4.51× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 872 µs | 927 µs | 1.06× |
| huge | sort i:-1 limit 100 (p50) | 595 µs | 1.2 ms | 2.00× |
| huge | count {i:>=half} (p50) | 11.2 ms | 99.5 ms | 8.90× |
| huge | distinct g (p50) | 207.8 ms | 383.3 ms | 1.84× |
| huge | $group 100 buckets (p50) | 243.3 ms | 483.4 ms | 1.99× |
| huge | $match+$count over a scan (p50) | 10.6 ms | 94.0 ms | 8.91× |
| huge | insert_one (p50) | 136 µs | 136 µs | 1.00× |
| huge | update_one by _id (p50) | 114 µs | 141 µs | 1.24× |
| huge | delete_one by _id (p50) | 95 µs | 156 µs | 1.64× |
| huge | update_many 10% of docs (p50) | 685.9 ms | 1.28 s | 1.87× |
| huge | create index {g:1} | 1.05 s | 1.46 s | 1.39× |
| huge | delete_many 10% of docs | 590.4 ms | 1.06 s | 1.79× |
| huge | $lookup+$count orders→users (p50) | 399.0 ms | 1.58 s | 3.97× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 40.7 ms | 41.0 ms | 1.01× |
| huge | sort s:-1 limit 100 (p50) | 285.7 ms | 349.9 ms | 1.22× |
| huge | sort s:1 no limit (p50) | 2.79 s | 3.65 s | 1.31× |
| huge | forkDatabase 500k (O(1) COW) | 396 µs | 2.29 s | 5777.71× |
| huge | dropDatabase | 382 µs | 395 µs | 1.03× |
