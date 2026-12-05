<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 15k docs/s | 29k docs/s | 0.52× |
| small | create index {i:1} | 8.4 ms | 27.8 ms | 3.31× |
| small | find_one by {i:1} (p50) | 220 µs | 182 µs | 0.83× |
| small | find_one by {i:1} (p95) | 676 µs | 481 µs | 0.71× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 1.1 ms | 861 µs | 0.78× |
| small | sort i:-1 limit 100 (p50) | 1.1 ms | 852 µs | 0.80× |
| small | count {i:>=half} (p50) | 171 µs | 538 µs | 3.15× |
| small | distinct g (p50) | 587 µs | 1.3 ms | 2.16× |
| small | $group 100 buckets (p50) | 1.8 ms | 2.1 ms | 1.17× |
| small | $match+$count over a scan (p50) | 200 µs | 541 µs | 2.71× |
| small | insert_one (p50) | 179 µs | 139 µs | 0.77× |
| small | update_one by _id (p50) | 151 µs | 165 µs | 1.09× |
| small | delete_one by _id (p50) | 126 µs | 154 µs | 1.23× |
| small | update_many 10% of docs (p50) | 1.3 ms | 2.5 ms | 1.99× |
| small | create index {g:1} | 1.1 ms | 26.4 ms | 23.44× |
| small | delete_many 10% of docs | 669 µs | 3.2 ms | 4.79× |
| small | $lookup+$count orders→users (p50) | 880 µs | 3.8 ms | 4.36× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.7 ms | 2.8 ms | 1.66× |
| small | sort s:-1 limit 100 (p50) | 2.9 ms | 2.1 ms | 0.75× |
| small | sort s:1 no limit (p50) | 7.1 ms | 6.8 ms | 0.96× |
| small | dropDatabase | 266 µs | 1.8 ms | 6.60× |
| medium | bulk insert | 113k docs/s | 34k docs/s | 3.33× |
| medium | create index {i:1} | 71.1 ms | 309.3 ms | 4.35× |
| medium | find_one by {i:1} (p50) | 170 µs | 587 µs | 3.46× |
| medium | find_one by {i:1} (p95) | 431 µs | 5.4 ms | 12.59× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 1.1 ms | 2.7 ms | 2.46× |
| medium | sort i:-1 limit 100 (p50) | 662 µs | 1.7 ms | 2.61× |
| medium | count {i:>=half} (p50) | 1.5 ms | 26.5 ms | 17.89× |
| medium | distinct g (p50) | 14.5 ms | 121.9 ms | 8.43× |
| medium | $group 100 buckets (p50) | 29.9 ms | 201.7 ms | 6.74× |
| medium | $match+$count over a scan (p50) | 1.8 ms | 30.0 ms | 16.30× |
| medium | insert_one (p50) | 273 µs | 423 µs | 1.55× |
| medium | update_one by _id (p50) | 288 µs | 527 µs | 1.83× |
| medium | delete_one by _id (p50) | 253 µs | 700 µs | 2.77× |
| medium | update_many 10% of docs (p50) | 78.9 ms | 401.6 ms | 5.09× |
| medium | create index {g:1} | 115.2 ms | 383.1 ms | 3.32× |
| medium | delete_many 10% of docs | 103.4 ms | 170.4 ms | 1.65× |
| medium | $lookup+$count orders→users (p50) | 140.7 ms | 173.9 ms | 1.24× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 35.9 ms | 55.3 ms | 1.54× |
| medium | sort s:-1 limit 100 (p50) | 33.2 ms | 46.4 ms | 1.39× |
| medium | sort s:1 no limit (p50) | 622.7 ms | 401.0 ms | 0.64× |
| medium | dropDatabase | 602 µs | 1.5 ms | 2.46× |
| huge | bulk insert | 77k docs/s | 71k docs/s | 1.09× |
| huge | create index {i:1} | 828.4 ms | 1.50 s | 1.81× |
| huge | find_one by {i:1} (p50) | 111 µs | 347 µs | 3.13× |
| huge | find_one by {i:1} (p95) | 235 µs | 2.9 ms | 12.43× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 575 µs | 1.5 ms | 2.67× |
| huge | sort i:-1 limit 100 (p50) | 676 µs | 998 µs | 1.48× |
| huge | count {i:>=half} (p50) | 13.2 ms | 100.5 ms | 7.63× |
| huge | distinct g (p50) | 135.9 ms | 432.3 ms | 3.18× |
| huge | $group 100 buckets (p50) | 256.3 ms | 517.3 ms | 2.02× |
| huge | $match+$count over a scan (p50) | 12.4 ms | 99.6 ms | 8.03× |
| huge | insert_one (p50) | 129 µs | 199 µs | 1.54× |
| huge | update_one by _id (p50) | 117 µs | 204 µs | 1.75× |
| huge | delete_one by _id (p50) | 110 µs | 250 µs | 2.26× |
| huge | update_many 10% of docs (p50) | 341.8 ms | 1.29 s | 3.79× |
| huge | create index {g:1} | 747.9 ms | 1.44 s | 1.93× |
| huge | delete_many 10% of docs | 496.6 ms | 952.3 ms | 1.92× |
| huge | $lookup+$count orders→users (p50) | 1.31 s | 1.58 s | 1.21× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 86.1 ms | 46.0 ms | 0.53× |
| huge | sort s:-1 limit 100 (p50) | 285.3 ms | 384.9 ms | 1.35× |
| huge | sort s:1 no limit (p50) | 3.30 s | 3.88 s | 1.18× |
| huge | forkDatabase 500k (O(1) COW) | 478 µs | 2.57 s | 5364.50× |
| huge | dropDatabase | 287 µs | 10.2 ms | 35.65× |
