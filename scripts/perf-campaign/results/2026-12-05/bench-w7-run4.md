<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 39k docs/s | 18k docs/s | 2.18× |
| small | create index {i:1} | 3.0 ms | 43.4 ms | 14.24× |
| small | find_one by {i:1} (p50) | 274 µs | 274 µs | 1.00× |
| small | find_one by {i:1} (p95) | 1.8 ms | 3.9 ms | 2.14× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 1.2 ms | 1.0 ms | 0.87× |
| small | sort i:-1 limit 100 (p50) | 1.3 ms | 916 µs | 0.73× |
| small | count {i:>=half} (p50) | 289 µs | 748 µs | 2.59× |
| small | distinct g (p50) | 681 µs | 1.3 ms | 1.92× |
| small | $group 100 buckets (p50) | 1.8 ms | 2.5 ms | 1.44× |
| small | $match+$count over a scan (p50) | 359 µs | 803 µs | 2.23× |
| small | insert_one (p50) | 306 µs | 178 µs | 0.58× |
| small | update_one by _id (p50) | 308 µs | 178 µs | 0.58× |
| small | delete_one by _id (p50) | 316 µs | 175 µs | 0.55× |
| small | update_many 10% of docs (p50) | 1.4 ms | 2.5 ms | 1.73× |
| small | create index {g:1} | 1.9 ms | 27.3 ms | 14.07× |
| small | delete_many 10% of docs | 1.4 ms | 3.5 ms | 2.47× |
| small | $lookup+$count orders→users (p50) | 1.4 ms | 5.7 ms | 4.05× |
| small | project {g,s} i:>=half limit 10000 (p50) | 2.2 ms | 2.6 ms | 1.19× |
| small | sort s:-1 limit 100 (p50) | 2.9 ms | 4.9 ms | 1.68× |
| small | sort s:1 no limit (p50) | 7.1 ms | 19.1 ms | 2.69× |
| small | dropDatabase | 360 µs | 1.1 ms | 3.17× |
| medium | bulk insert | 44k docs/s | 37k docs/s | 1.20× |
| medium | create index {i:1} | 99.1 ms | 296.4 ms | 2.99× |
| medium | find_one by {i:1} (p50) | 328 µs | 545 µs | 1.66× |
| medium | find_one by {i:1} (p95) | 7.0 ms | 3.9 ms | 0.56× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 10.5 ms | 8.5 ms | 0.81× |
| medium | sort i:-1 limit 100 (p50) | 5.7 ms | 4.7 ms | 0.83× |
| medium | count {i:>=half} (p50) | 10.7 ms | 24.9 ms | 2.32× |
| medium | distinct g (p50) | 35.8 ms | 72.3 ms | 2.02× |
| medium | $group 100 buckets (p50) | 57.3 ms | 91.4 ms | 1.59× |
| medium | $match+$count over a scan (p50) | 1.9 ms | 13.4 ms | 6.89× |
| medium | insert_one (p50) | 315 µs | 139 µs | 0.44× |
| medium | update_one by _id (p50) | 309 µs | 239 µs | 0.77× |
| medium | delete_one by _id (p50) | 320 µs | 229 µs | 0.71× |
| medium | update_many 10% of docs (p50) | 78.9 ms | 132.6 ms | 1.68× |
| medium | create index {g:1} | 141.0 ms | 175.3 ms | 1.24× |
| medium | delete_many 10% of docs | 66.2 ms | 328.5 ms | 4.96× |
| medium | $lookup+$count orders→users (p50) | 156.3 ms | 170.1 ms | 1.09× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 101.1 ms | 45.5 ms | 0.45× |
| medium | sort s:-1 limit 100 (p50) | 71.7 ms | 46.5 ms | 0.65× |
| medium | sort s:1 no limit (p50) | 689.7 ms | 454.2 ms | 0.66× |
| medium | dropDatabase | 521 µs | 1.7 ms | 3.19× |
| huge | bulk insert | 85k docs/s | 82k docs/s | 1.04× |
| huge | create index {i:1} | 827.2 ms | 1.50 s | 1.82× |
| huge | find_one by {i:1} (p50) | 196 µs | 415 µs | 2.11× |
| huge | find_one by {i:1} (p95) | 536 µs | 1.1 ms | 1.97× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 712 µs | 1.4 ms | 1.94× |
| huge | sort i:-1 limit 100 (p50) | 631 µs | 1.1 ms | 1.68× |
| huge | count {i:>=half} (p50) | 12.4 ms | 103.9 ms | 8.36× |
| huge | distinct g (p50) | 139.6 ms | 460.1 ms | 3.30× |
| huge | $group 100 buckets (p50) | 258.6 ms | 500.2 ms | 1.93× |
| huge | $match+$count over a scan (p50) | 12.2 ms | 89.6 ms | 7.37× |
| huge | insert_one (p50) | 129 µs | 149 µs | 1.15× |
| huge | update_one by _id (p50) | 126 µs | 143 µs | 1.14× |
| huge | delete_one by _id (p50) | 127 µs | 161 µs | 1.26× |
| huge | update_many 10% of docs (p50) | 362.5 ms | 1.18 s | 3.25× |
| huge | create index {g:1} | 762.0 ms | 1.63 s | 2.14× |
| huge | delete_many 10% of docs | 486.8 ms | 1.03 s | 2.11× |
| huge | $lookup+$count orders→users (p50) | 1.10 s | 1.39 s | 1.26× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 33.7 ms | 39.3 ms | 1.17× |
| huge | sort s:-1 limit 100 (p50) | 306.3 ms | 299.0 ms | 0.98× |
| huge | sort s:1 no limit (p50) | 3.42 s | 3.47 s | 1.01× |
| huge | forkDatabase 500k (O(1) COW) | 245 µs | 1.88 s | 7662.67× |
| huge | dropDatabase | 124 µs | 1.1 ms | 9.22× |
