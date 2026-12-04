<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| huge | bulk insert | 101k docs/s | 85k docs/s | 1.18× |
| huge | create index {i:1} | 1.39 s | 1.38 s | 0.99× |
| huge | find_one by {i:1} (p50) | 139 µs | 284 µs | 2.04× |
| huge | find_one by {i:1} (p95) | 354 µs | 828 µs | 2.34× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 929 µs | 1.0 ms | 1.12× |
| huge | sort i:-1 limit 100 (p50) | 610 µs | 833 µs | 1.37× |
| huge | count {i:>=half} (p50) | 13.1 ms | 102.7 ms | 7.87× |
| huge | distinct g (p50) | 221.8 ms | 429.9 ms | 1.94× |
| huge | $group 100 buckets (p50) | 224.4 ms | 539.9 ms | 2.41× |
| huge | $match+$count over a scan (p50) | 10.6 ms | 96.1 ms | 9.07× |
| huge | insert_one (p50) | 118 µs | 135 µs | 1.14× |
| huge | update_one by _id (p50) | 107 µs | 200 µs | 1.86× |
| huge | delete_one by _id (p50) | 105 µs | 141 µs | 1.34× |
| huge | update_many 10% of docs (p50) | 608.9 ms | 1.27 s | 2.08× |
| huge | create index {g:1} | 1.08 s | 1.53 s | 1.41× |
| huge | delete_many 10% of docs | 653.4 ms | 981.6 ms | 1.50× |
| huge | $lookup+$count orders→users (p50) | 655.8 ms | 1.45 s | 2.21× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 41.2 ms | 40.8 ms | 0.99× |
| huge | sort s:-1 limit 100 (p50) | 355.4 ms | 352.0 ms | 0.99× |
| huge | sort s:1 no limit (p50) | 3.10 s | 3.63 s | 1.17× |
| huge | forkDatabase 500k (O(1) COW) | 171 µs | 2.17 s | 12699.63× |
| huge | dropDatabase | 193 µs | 466 µs | 2.41× |
