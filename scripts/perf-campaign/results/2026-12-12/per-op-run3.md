<!-- kryptondb 9.0.9; mongod 9.0.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 4 cores, load 1.06/1.20/1.14 at start, ceiling 2.40 -->
| Scale | Workload | kryptondb | mongod 9.0.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 212k docs/s | 119k docs/s | 1.79× |
| small | create index {i:1} | 751 µs | 5.3 ms | 7.05× |
| small | find_one by {i:1} (p50) | 74 µs | 93 µs | 1.25× |
| small | find_one by {i:1} (p95) | 116 µs | 142 µs | 1.23× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 307 µs | 382 µs | 1.24× |
| small | sort i:-1 limit 100 (p50) | 284 µs | 367 µs | 1.30× |
| small | count {i:>=half} (p50) | 95 µs | 269 µs | 2.82× |
| small | distinct g (p50) | 183 µs | 442 µs | 2.41× |
| small | $group 100 buckets (p50) | 422 µs | 628 µs | 1.49× |
| small | $match+$count over a scan (p50) | 83 µs | 259 µs | 3.11× |
| small | insert_one (p50) | 78 µs | 96 µs | 1.23× |
| small | update_one by _id (p50) | 70 µs | 97 µs | 1.39× |
| small | delete_one by _id (p50) | 64 µs | 91 µs | 1.43× |
| small | update_many 10% of docs (p50) | 387 µs | 797 µs | 2.06× |
| small | create index {g:1} | 477 µs | 4.6 ms | 9.59× |
| small | delete_many 10% of docs | 338 µs | 977 µs | 2.89× |
| small | $lookup+$count orders→users (p50) | 201 µs | 1.2 ms | 5.83× |
| small | project {g,s} i:>=half limit 10000 (p50) | 509 µs | 686 µs | 1.35× |
| small | sort s:-1 limit 100 (p50) | 601 µs | 708 µs | 1.18× |
| small | sort s:1 no limit (p50) | 2.1 ms | 2.4 ms | 1.12× |
| small | dropDatabase | 156 µs | 624 µs | 4.01× |
| medium | bulk insert | 258k docs/s | 157k docs/s | 1.65× |
| medium | create index {i:1} | 31.3 ms | 54.2 ms | 1.73× |
| medium | find_one by {i:1} (p50) | 91 µs | 113 µs | 1.24× |
| medium | find_one by {i:1} (p95) | 130 µs | 156 µs | 1.20× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 314 µs | 397 µs | 1.26× |
| medium | sort i:-1 limit 100 (p50) | 288 µs | 376 µs | 1.30× |
| medium | count {i:>=half} (p50) | 340 µs | 2.3 ms | 6.82× |
| medium | distinct g (p50) | 4.0 ms | 12.3 ms | 3.10× |
| medium | $group 100 buckets (p50) | 8.9 ms | 12.2 ms | 1.36× |
| medium | $match+$count over a scan (p50) | 509 µs | 4.2 ms | 8.17× |
| medium | insert_one (p50) | 82 µs | 96 µs | 1.18× |
| medium | update_one by _id (p50) | 70 µs | 98 µs | 1.39× |
| medium | delete_one by _id (p50) | 63 µs | 92 µs | 1.45× |
| medium | update_many 10% of docs (p50) | 11.0 ms | 34.0 ms | 3.08× |
| medium | create index {g:1} | 18.5 ms | 75.1 ms | 4.05× |
| medium | delete_many 10% of docs | 18.6 ms | 50.6 ms | 2.73× |
| medium | $lookup+$count orders→users (p50) | 9.6 ms | 32.1 ms | 3.35× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 11.8 ms | 22.2 ms | 1.89× |
| medium | sort s:-1 limit 100 (p50) | 11.4 ms | 12.9 ms | 1.14× |
| medium | sort s:1 no limit (p50) | 118.1 ms | 152.1 ms | 1.29× |
| medium | dropDatabase | 615 µs | 829 µs | 1.35× |
| huge | bulk insert | 228k docs/s | 152k docs/s | 1.50× |
| huge | create index {i:1} | 335.4 ms | 412.0 ms | 1.23× |
| huge | find_one by {i:1} (p50) | 120 µs | 191 µs | 1.59× |
| huge | find_one by {i:1} (p95) | 199 µs | 312 µs | 1.57× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 452 µs | 599 µs | 1.33× |
| huge | sort i:-1 limit 100 (p50) | 369 µs | 518 µs | 1.40× |
| huge | count {i:>=half} (p50) | 4.3 ms | 22.5 ms | 5.25× |
| huge | distinct g (p50) | 39.7 ms | 121.6 ms | 3.07× |
| huge | $group 100 buckets (p50) | 72.2 ms | 118.1 ms | 1.63× |
| huge | $match+$count over a scan (p50) | 4.2 ms | 22.1 ms | 5.24× |
| huge | insert_one (p50) | 89 µs | 111 µs | 1.24× |
| huge | update_one by _id (p50) | 82 µs | 119 µs | 1.46× |
| huge | delete_one by _id (p50) | 75 µs | 114 µs | 1.51× |
| huge | update_many 10% of docs (p50) | 119.6 ms | 335.7 ms | 2.81× |
| huge | create index {g:1} | 243.3 ms | 427.2 ms | 1.76× |
| huge | delete_many 10% of docs | 288.4 ms | 342.0 ms | 1.19× |
| huge | $lookup+$count orders→users (p50) | 116.7 ms | 344.8 ms | 2.96× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 15.0 ms | 12.4 ms | 0.82× |
| huge | sort s:-1 limit 100 (p50) | 75.8 ms | 127.3 ms | 1.68× |
| huge | sort s:1 no limit (p50) | 1.14 s | 1.38 s | 1.21× |
| huge | forkDatabase 500k (O(1) COW) | 167 µs | 782.8 ms | 4682.27× |
| huge | dropDatabase | 130 µs | 443 µs | 3.42× |
<!-- load at end: 1.04/1.17/1.13 -->
