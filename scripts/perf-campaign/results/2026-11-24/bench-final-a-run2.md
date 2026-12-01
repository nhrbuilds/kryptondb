<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 139k docs/s | 132k docs/s | 0.95× |
| small | create index {i:1} | 823 µs | 3.5 ms | 4.25× |
| small | find_one by {i:1} (p50) | 69 µs | 110 µs | 1.59× |
| small | find_one by {i:1} (p95) | 92 µs | 188 µs | 2.04× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 292 µs | 429 µs | 1.47× |
| small | sort i:-1 limit 100 (p50) | 228 µs | 467 µs | 2.05× |
| small | count {i:>=half} (p50) | 57 µs | 360 µs | 6.29× |
| small | distinct g (p50) | 242 µs | 465 µs | 1.92× |
| small | $group 100 buckets (p50) | 444 µs | 780 µs | 1.75× |
| small | $match+$count over a scan (p50) | 87 µs | 345 µs | 3.96× |
| small | insert_one (p50) | 55 µs | 96 µs | 1.74× |
| small | update_one by _id (p50) | 54 µs | 92 µs | 1.71× |
| small | delete_one by _id (p50) | 50 µs | 98 µs | 1.95× |
| small | update_many 10% of docs (p50) | 498 µs | 1.0 ms | 2.07× |
| small | create index {g:1} | 751 µs | 4.2 ms | 5.62× |
| small | delete_many 10% of docs | 537 µs | 1.5 ms | 2.81× |
| small | $lookup+$count orders→users (p50) | 631 µs | 1.7 ms | 2.77× |
| small | project {g,s} i:>=half limit 10000 (p50) | 640 µs | 749 µs | 1.17× |
| small | sort s:-1 limit 100 (p50) | 617 µs | 878 µs | 1.42× |
| small | sort s:1 no limit (p50) | 1.9 ms | 2.3 ms | 1.20× |
| small | dropDatabase | 106 µs | 450 µs | 4.25× |
| medium | bulk insert | 230k docs/s | 210k docs/s | 0.91× |
| medium | create index {i:1} | 38.1 ms | 43.7 ms | 1.15× |
| medium | find_one by {i:1} (p50) | 54 µs | 112 µs | 2.09× |
| medium | find_one by {i:1} (p95) | 87 µs | 190 µs | 2.18× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 256 µs | 445 µs | 1.74× |
| medium | sort i:-1 limit 100 (p50) | 238 µs | 458 µs | 1.92× |
| medium | count {i:>=half} (p50) | 507 µs | 3.6 ms | 7.07× |
| medium | distinct g (p50) | 7.8 ms | 13.9 ms | 1.78× |
| medium | $group 100 buckets (p50) | 9.2 ms | 16.0 ms | 1.73× |
| medium | $match+$count over a scan (p50) | 608 µs | 3.7 ms | 6.10× |
| medium | insert_one (p50) | 57 µs | 91 µs | 1.61× |
| medium | update_one by _id (p50) | 54 µs | 104 µs | 1.94× |
| medium | delete_one by _id (p50) | 65 µs | 86 µs | 1.33× |
| medium | update_many 10% of docs (p50) | 21.5 ms | 42.5 ms | 1.97× |
| medium | create index {g:1} | 30.9 ms | 46.8 ms | 1.51× |
| medium | delete_many 10% of docs | 24.5 ms | 39.4 ms | 1.61× |
| medium | $lookup+$count orders→users (p50) | 23.7 ms | 100.3 ms | 4.23× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.0 ms | 20.9 ms | 1.74× |
| medium | sort s:-1 limit 100 (p50) | 12.4 ms | 13.9 ms | 1.12× |
| medium | sort s:1 no limit (p50) | 92.0 ms | 109.3 ms | 1.19× |
| medium | dropDatabase | 156 µs | 498 µs | 3.19× |
| huge | bulk insert | 235k docs/s | 206k docs/s | 0.88× |
| huge | create index {i:1} | 427.7 ms | 505.4 ms | 1.18× |
| huge | find_one by {i:1} (p50) | 72 µs | 166 µs | 2.29× |
| huge | find_one by {i:1} (p95) | 111 µs | 249 µs | 2.24× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 277 µs | 338 µs | 1.22× |
| huge | sort i:-1 limit 100 (p50) | 224 µs | 411 µs | 1.84× |
| huge | count {i:>=half} (p50) | 4.9 ms | 34.0 ms | 6.95× |
| huge | distinct g (p50) | 72.7 ms | 141.1 ms | 1.94× |
| huge | $group 100 buckets (p50) | 81.6 ms | 157.7 ms | 1.93× |
| huge | $match+$count over a scan (p50) | 4.6 ms | 33.9 ms | 7.46× |
| huge | insert_one (p50) | 55 µs | 89 µs | 1.61× |
| huge | update_one by _id (p50) | 54 µs | 102 µs | 1.89× |
| huge | delete_one by _id (p50) | 57 µs | 102 µs | 1.80× |
| huge | update_many 10% of docs (p50) | 236.8 ms | 429.6 ms | 1.81× |
| huge | create index {g:1} | 410.7 ms | 515.2 ms | 1.25× |
| huge | delete_many 10% of docs | 287.7 ms | 395.4 ms | 1.37× |
| huge | $lookup+$count orders→users (p50) | 226.0 ms | 495.6 ms | 2.19× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 11.7 ms | 13.8 ms | 1.18× |
| huge | sort s:-1 limit 100 (p50) | 110.9 ms | 131.3 ms | 1.18× |
| huge | sort s:1 no limit (p50) | 970.4 ms | 1.26 s | 1.30× |
| huge | forkDatabase 500k (O(1) COW) | 69 µs | 967.3 ms | 14016.05× |
| huge | dropDatabase | 145 µs | 322 µs | 2.22× |
