<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| medium | bulk insert | 75k docs/s | 96k docs/s | 0.78× |
| medium | create index {i:1} | 116.3 ms | 126.3 ms | 1.09× |
| medium | find_one by {i:1} (p50) | 130 µs | 165 µs | 1.27× |
| medium | find_one by {i:1} (p95) | 309 µs | 548 µs | 1.78× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 898 µs | 1.2 ms | 1.35× |
| medium | sort i:-1 limit 100 (p50) | 938 µs | 1.1 ms | 1.18× |
| medium | count {i:>=half} (p50) | 1.1 ms | 11.5 ms | 10.42× |
| medium | distinct g (p50) | 22.7 ms | 46.3 ms | 2.04× |
| medium | $group 100 buckets (p50) | 24.3 ms | 57.3 ms | 2.36× |
| medium | $match+$count over a scan (p50) | 977 µs | 9.8 ms | 10.04× |
| medium | insert_one (p50) | 129 µs | 156 µs | 1.21× |
| medium | update_one by _id (p50) | 127 µs | 172 µs | 1.36× |
| medium | delete_one by _id (p50) | 107 µs | 220 µs | 2.05× |
| medium | update_many 10% of docs (p50) | 67.9 ms | 116.2 ms | 1.71× |
| medium | create index {g:1} | 93.1 ms | 129.4 ms | 1.39× |
| medium | delete_many 10% of docs | 54.8 ms | 92.9 ms | 1.70× |
| medium | $lookup+$count orders→users (p50) | 50.9 ms | 134.0 ms | 2.63× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 40.1 ms | 42.7 ms | 1.06× |
| medium | sort s:-1 limit 100 (p50) | 33.6 ms | 39.4 ms | 1.17× |
| medium | sort s:1 no limit (p50) | 312.6 ms | 346.3 ms | 1.11× |
| medium | dropDatabase | 186 µs | 604 µs | 3.25× |
| huge | bulk insert | 88k docs/s | 99k docs/s | 0.88× |
| huge | create index {i:1} | 1.31 s | 1.37 s | 1.05× |
| huge | find_one by {i:1} (p50) | 116 µs | 325 µs | 2.81× |
| huge | find_one by {i:1} (p95) | 376 µs | 1.1 ms | 2.91× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 611 µs | 1.1 ms | 1.76× |
| huge | sort i:-1 limit 100 (p50) | 764 µs | 1.0 ms | 1.37× |
| huge | count {i:>=half} (p50) | 11.0 ms | 98.1 ms | 8.88× |
| huge | distinct g (p50) | 233.2 ms | 397.8 ms | 1.71× |
| huge | $group 100 buckets (p50) | 224.7 ms | 538.8 ms | 2.40× |
| huge | $match+$count over a scan (p50) | 10.9 ms | 90.1 ms | 8.24× |
| huge | insert_one (p50) | 140 µs | 152 µs | 1.09× |
| huge | update_one by _id (p50) | 134 µs | 160 µs | 1.19× |
| huge | delete_one by _id (p50) | 132 µs | 149 µs | 1.13× |
| huge | update_many 10% of docs (p50) | 802.6 ms | 1.24 s | 1.55× |
| huge | create index {g:1} | 1.20 s | 1.52 s | 1.27× |
| huge | delete_many 10% of docs | 613.1 ms | 1.17 s | 1.91× |
| huge | $lookup+$count orders→users (p50) | 528.7 ms | 1.47 s | 2.79× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 39.7 ms | 37.1 ms | 0.93× |
| huge | sort s:-1 limit 100 (p50) | 347.8 ms | 330.9 ms | 0.95× |
| huge | sort s:1 no limit (p50) | 2.85 s | 3.69 s | 1.29× |
| huge | forkDatabase 500k (O(1) COW) | 131 µs | 2.20 s | 16834.13× |
| huge | dropDatabase | 99 µs | 985 µs | 9.94× |
