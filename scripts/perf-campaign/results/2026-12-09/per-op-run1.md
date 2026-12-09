<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 8 cores, load 2.47/3.18/3.38 at start, ceiling 4.80 -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 91k docs/s | 35k docs/s | 2.58× |
| small | create index {i:1} | 2.6 ms | 24.0 ms | 9.10× |
| small | find_one by {i:1} (p50) | 118 µs | 157 µs | 1.34× |
| small | find_one by {i:1} (p95) | 192 µs | 361 µs | 1.88× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 676 µs | 812 µs | 1.20× |
| small | sort i:-1 limit 100 (p50) | 636 µs | 879 µs | 1.38× |
| small | count {i:>=half} (p50) | 147 µs | 514 µs | 3.51× |
| small | distinct g (p50) | 430 µs | 958 µs | 2.23× |
| small | $group 100 buckets (p50) | 1.3 ms | 1.9 ms | 1.50× |
| small | $match+$count over a scan (p50) | 159 µs | 578 µs | 3.64× |
| small | insert_one (p50) | 138 µs | 134 µs | 0.97× |
| small | update_one by _id (p50) | 127 µs | 135 µs | 1.06× |
| small | delete_one by _id (p50) | 116 µs | 136 µs | 1.17× |
| small | update_many 10% of docs (p50) | 911 µs | 2.3 ms | 2.54× |
| small | create index {g:1} | 1.6 ms | 23.9 ms | 14.56× |
| small | delete_many 10% of docs | 677 µs | 2.8 ms | 4.07× |
| small | $lookup+$count orders→users (p50) | 3.8 ms | 3.5 ms | 0.92× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.3 ms | 1.7 ms | 1.29× |
| small | sort s:-1 limit 100 (p50) | 1.8 ms | 1.9 ms | 1.07× |
| small | sort s:1 no limit (p50) | 6.1 ms | 5.9 ms | 0.96× |
| small | dropDatabase | 174 µs | 754 µs | 4.34× |
| medium | bulk insert | 141k docs/s | 113k docs/s | 1.25× |
| medium | create index {i:1} | 61.3 ms | 131.4 ms | 2.14× |
| medium | find_one by {i:1} (p50) | 104 µs | 155 µs | 1.49× |
| medium | find_one by {i:1} (p95) | 157 µs | 363 µs | 2.30× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 601 µs | 891 µs | 1.48× |
| medium | sort i:-1 limit 100 (p50) | 561 µs | 831 µs | 1.48× |
| medium | count {i:>=half} (p50) | 1.1 ms | 8.6 ms | 7.88× |
| medium | distinct g (p50) | 12.4 ms | 35.5 ms | 2.85× |
| medium | $group 100 buckets (p50) | 22.3 ms | 44.0 ms | 1.97× |
| medium | $match+$count over a scan (p50) | 1.0 ms | 8.4 ms | 8.01× |
| medium | insert_one (p50) | 115 µs | 130 µs | 1.13× |
| medium | update_one by _id (p50) | 108 µs | 156 µs | 1.45× |
| medium | delete_one by _id (p50) | 94 µs | 150 µs | 1.59× |
| medium | update_many 10% of docs (p50) | 27.9 ms | 99.8 ms | 3.58× |
| medium | create index {g:1} | 52.1 ms | 130.0 ms | 2.50× |
| medium | delete_many 10% of docs | 36.4 ms | 77.9 ms | 2.14× |
| medium | $lookup+$count orders→users (p50) | 45.7 ms | 111.1 ms | 2.43× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 23.7 ms | 30.9 ms | 1.31× |
| medium | sort s:-1 limit 100 (p50) | 24.3 ms | 29.6 ms | 1.22× |
| medium | sort s:1 no limit (p50) | 227.5 ms | 279.8 ms | 1.23× |
| medium | dropDatabase | 239 µs | 1.2 ms | 4.86× |
| huge | bulk insert | 148k docs/s | 123k docs/s | 1.20× |
| huge | create index {i:1} | 682.6 ms | 1.23 s | 1.80× |
| huge | find_one by {i:1} (p50) | 107 µs | 226 µs | 2.11× |
| huge | find_one by {i:1} (p95) | 166 µs | 529 µs | 3.19× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 552 µs | 774 µs | 1.40× |
| huge | sort i:-1 limit 100 (p50) | 535 µs | 707 µs | 1.32× |
| huge | count {i:>=half} (p50) | 10.5 ms | 77.9 ms | 7.43× |
| huge | distinct g (p50) | 109.5 ms | 353.6 ms | 3.23× |
| huge | $group 100 buckets (p50) | 202.5 ms | 411.4 ms | 2.03× |
| huge | $match+$count over a scan (p50) | 10.6 ms | 78.8 ms | 7.43× |
| huge | insert_one (p50) | 109 µs | 113 µs | 1.04× |
| huge | update_one by _id (p50) | 106 µs | 121 µs | 1.15× |
| huge | delete_one by _id (p50) | 98 µs | 127 µs | 1.30× |
| huge | update_many 10% of docs (p50) | 283.3 ms | 998.1 ms | 3.52× |
| huge | create index {g:1} | 639.2 ms | 1.22 s | 1.91× |
| huge | delete_many 10% of docs | 455.1 ms | 809.0 ms | 1.78× |
| huge | $lookup+$count orders→users (p50) | 409.2 ms | 1.09 s | 2.66× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 24.9 ms | 31.0 ms | 1.24× |
| huge | sort s:-1 limit 100 (p50) | 219.5 ms | 283.2 ms | 1.29× |
| huge | sort s:1 no limit (p50) | 2.23 s | 2.99 s | 1.34× |
| huge | forkDatabase 500k (O(1) COW) | 147 µs | 1.75 s | 11937.14× |
| huge | dropDatabase | 96 µs | 500 µs | 5.19× |
<!-- load at end: 3.34/3.30/3.40 -->
