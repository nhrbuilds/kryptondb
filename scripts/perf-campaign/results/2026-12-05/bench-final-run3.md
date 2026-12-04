<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| huge | bulk insert | 100k docs/s | 95k docs/s | 1.05× |
| huge | create index {i:1} | 1.39 s | 1.30 s | 0.93× |
| huge | find_one by {i:1} (p50) | 172 µs | 238 µs | 1.39× |
| huge | find_one by {i:1} (p95) | 427 µs | 636 µs | 1.49× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 1.1 ms | 971 µs | 0.86× |
| huge | sort i:-1 limit 100 (p50) | 1.1 ms | 784 µs | 0.71× |
| huge | count {i:>=half} (p50) | 13.3 ms | 95.6 ms | 7.20× |
| huge | distinct g (p50) | 204.6 ms | 409.3 ms | 2.00× |
| huge | $group 100 buckets (p50) | 227.9 ms | 500.2 ms | 2.20× |
| huge | $match+$count over a scan (p50) | 11.7 ms | 91.8 ms | 7.84× |
| huge | insert_one (p50) | 171 µs | 143 µs | 0.84× |
| huge | update_one by _id (p50) | 115 µs | 144 µs | 1.26× |
| huge | delete_one by _id (p50) | 101 µs | 157 µs | 1.55× |
| huge | update_many 10% of docs (p50) | 535.4 ms | 1.15 s | 2.15× |
| huge | create index {g:1} | 1.09 s | 1.37 s | 1.25× |
| huge | delete_many 10% of docs | 566.0 ms | 912.3 ms | 1.61× |
| huge | $lookup+$count orders→users (p50) | 422.6 ms | 1.54 s | 3.63× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 35.7 ms | 35.5 ms | 0.99× |
| huge | sort s:-1 limit 100 (p50) | 298.5 ms | 352.8 ms | 1.18× |
| huge | sort s:1 no limit (p50) | 2.77 s | 3.46 s | 1.25× |
| huge | forkDatabase 500k (O(1) COW) | 174 µs | 2.20 s | 12617.89× |
| huge | dropDatabase | 125 µs | 1.4 ms | 11.26× |
