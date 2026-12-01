<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 181k docs/s | 139k docs/s | 0.77× |
| small | create index {i:1} | 801 µs | 3.3 ms | 4.07× |
| small | find_one by {i:1} (p50) | 56 µs | 113 µs | 2.01× |
| small | find_one by {i:1} (p95) | 93 µs | 197 µs | 2.13× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 264 µs | 417 µs | 1.58× |
| small | sort i:-1 limit 100 (p50) | 229 µs | 423 µs | 1.85× |
| small | count {i:>=half} (p50) | 62 µs | 292 µs | 4.69× |
| small | distinct g (p50) | 267 µs | 419 µs | 1.57× |
| small | $group 100 buckets (p50) | 430 µs | 790 µs | 1.84× |
| small | $match+$count over a scan (p50) | 59 µs | 309 µs | 5.21× |
| small | insert_one (p50) | 55 µs | 97 µs | 1.77× |
| small | update_one by _id (p50) | 54 µs | 101 µs | 1.87× |
| small | delete_one by _id (p50) | 49 µs | 100 µs | 2.03× |
| small | update_many 10% of docs (p50) | 536 µs | 893 µs | 1.67× |
| small | create index {g:1} | 679 µs | 3.0 ms | 4.38× |
| small | delete_many 10% of docs | 539 µs | 1.2 ms | 2.16× |
| small | $lookup+$count orders→users (p50) | 626 µs | 1.5 ms | 2.35× |
| small | project {g,s} i:>=half limit 10000 (p50) | 672 µs | 755 µs | 1.12× |
| small | sort s:-1 limit 100 (p50) | 628 µs | 824 µs | 1.31× |
| small | sort s:1 no limit (p50) | 2.1 ms | 2.5 ms | 1.19× |
| small | dropDatabase | 112 µs | 429 µs | 3.85× |
| medium | bulk insert | 192k docs/s | 219k docs/s | 1.14× |
| medium | create index {i:1} | 37.6 ms | 45.3 ms | 1.20× |
| medium | find_one by {i:1} (p50) | 55 µs | 122 µs | 2.22× |
| medium | find_one by {i:1} (p95) | 88 µs | 209 µs | 2.36× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 266 µs | 424 µs | 1.59× |
| medium | sort i:-1 limit 100 (p50) | 375 µs | 427 µs | 1.14× |
| medium | count {i:>=half} (p50) | 431 µs | 3.9 ms | 8.94× |
| medium | distinct g (p50) | 8.2 ms | 14.8 ms | 1.81× |
| medium | $group 100 buckets (p50) | 8.9 ms | 16.6 ms | 1.87× |
| medium | $match+$count over a scan (p50) | 472 µs | 3.8 ms | 8.13× |
| medium | insert_one (p50) | 55 µs | 96 µs | 1.76× |
| medium | update_one by _id (p50) | 53 µs | 100 µs | 1.88× |
| medium | delete_one by _id (p50) | 49 µs | 92 µs | 1.87× |
| medium | update_many 10% of docs (p50) | 21.1 ms | 43.1 ms | 2.04× |
| medium | create index {g:1} | 32.4 ms | 51.6 ms | 1.59× |
| medium | delete_many 10% of docs | 24.0 ms | 38.8 ms | 1.62× |
| medium | $lookup+$count orders→users (p50) | 23.9 ms | 47.3 ms | 1.98× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 14.8 ms | 13.6 ms | 0.92× |
| medium | sort s:-1 limit 100 (p50) | 12.0 ms | 13.9 ms | 1.16× |
| medium | sort s:1 no limit (p50) | 94.3 ms | 113.1 ms | 1.20× |
| medium | dropDatabase | 134 µs | 603 µs | 4.49× |
| huge | bulk insert | 233k docs/s | 224k docs/s | 0.96× |
| huge | create index {i:1} | 424.8 ms | 450.3 ms | 1.06× |
| huge | find_one by {i:1} (p50) | 82 µs | 169 µs | 2.08× |
| huge | find_one by {i:1} (p95) | 115 µs | 257 µs | 2.24× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 397 µs | 387 µs | 0.97× |
| huge | sort i:-1 limit 100 (p50) | 229 µs | 508 µs | 2.22× |
| huge | count {i:>=half} (p50) | 4.4 ms | 36.1 ms | 8.14× |
| huge | distinct g (p50) | 74.7 ms | 144.0 ms | 1.93× |
| huge | $group 100 buckets (p50) | 80.6 ms | 163.3 ms | 2.03× |
| huge | $match+$count over a scan (p50) | 4.8 ms | 33.9 ms | 7.02× |
| huge | insert_one (p50) | 59 µs | 109 µs | 1.85× |
| huge | update_one by _id (p50) | 55 µs | 100 µs | 1.83× |
| huge | delete_one by _id (p50) | 53 µs | 111 µs | 2.12× |
| huge | update_many 10% of docs (p50) | 228.4 ms | 470.6 ms | 2.06× |
| huge | create index {g:1} | 411.9 ms | 615.1 ms | 1.49× |
| huge | delete_many 10% of docs | 291.3 ms | 392.8 ms | 1.35× |
| huge | $lookup+$count orders→users (p50) | 226.9 ms | 486.5 ms | 2.14× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 11.9 ms | 13.5 ms | 1.14× |
| huge | sort s:-1 limit 100 (p50) | 112.1 ms | 168.9 ms | 1.51× |
| huge | sort s:1 no limit (p50) | 943.4 ms | 1.26 s | 1.33× |
| huge | forkDatabase 500k (O(1) COW) | 96 µs | 970.5 ms | 10138.64× |
| huge | dropDatabase | 232 µs | 274 µs | 1.18× |
