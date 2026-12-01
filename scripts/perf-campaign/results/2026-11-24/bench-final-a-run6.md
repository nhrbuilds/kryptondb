<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 175k docs/s | 166k docs/s | 0.95× |
| small | create index {i:1} | 951 µs | 3.7 ms | 3.92× |
| small | find_one by {i:1} (p50) | 64 µs | 110 µs | 1.72× |
| small | find_one by {i:1} (p95) | 93 µs | 185 µs | 1.98× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 248 µs | 433 µs | 1.75× |
| small | sort i:-1 limit 100 (p50) | 249 µs | 458 µs | 1.84× |
| small | count {i:>=half} (p50) | 59 µs | 309 µs | 5.22× |
| small | distinct g (p50) | 265 µs | 396 µs | 1.50× |
| small | $group 100 buckets (p50) | 456 µs | 793 µs | 1.74× |
| small | $match+$count over a scan (p50) | 60 µs | 337 µs | 5.63× |
| small | insert_one (p50) | 54 µs | 94 µs | 1.75× |
| small | update_one by _id (p50) | 55 µs | 103 µs | 1.88× |
| small | delete_one by _id (p50) | 51 µs | 101 µs | 1.99× |
| small | update_many 10% of docs (p50) | 561 µs | 1.0 ms | 1.82× |
| small | create index {g:1} | 701 µs | 3.9 ms | 5.59× |
| small | delete_many 10% of docs | 493 µs | 1.6 ms | 3.16× |
| small | $lookup+$count orders→users (p50) | 497 µs | 1.5 ms | 3.11× |
| small | project {g,s} i:>=half limit 10000 (p50) | 686 µs | 789 µs | 1.15× |
| small | sort s:-1 limit 100 (p50) | 634 µs | 903 µs | 1.42× |
| small | sort s:1 no limit (p50) | 1.9 ms | 2.3 ms | 1.19× |
| small | dropDatabase | 138 µs | 605 µs | 4.38× |
| medium | bulk insert | 229k docs/s | 213k docs/s | 0.93× |
| medium | create index {i:1} | 37.6 ms | 46.8 ms | 1.25× |
| medium | find_one by {i:1} (p50) | 55 µs | 115 µs | 2.09× |
| medium | find_one by {i:1} (p95) | 95 µs | 220 µs | 2.31× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 276 µs | 435 µs | 1.57× |
| medium | sort i:-1 limit 100 (p50) | 231 µs | 440 µs | 1.90× |
| medium | count {i:>=half} (p50) | 492 µs | 3.5 ms | 7.10× |
| medium | distinct g (p50) | 8.3 ms | 15.2 ms | 1.84× |
| medium | $group 100 buckets (p50) | 8.9 ms | 16.5 ms | 1.85× |
| medium | $match+$count over a scan (p50) | 536 µs | 3.8 ms | 7.03× |
| medium | insert_one (p50) | 55 µs | 92 µs | 1.67× |
| medium | update_one by _id (p50) | 53 µs | 103 µs | 1.93× |
| medium | delete_one by _id (p50) | 50 µs | 108 µs | 2.15× |
| medium | update_many 10% of docs (p50) | 22.2 ms | 46.6 ms | 2.10× |
| medium | create index {g:1} | 31.7 ms | 48.1 ms | 1.51× |
| medium | delete_many 10% of docs | 26.5 ms | 38.6 ms | 1.46× |
| medium | $lookup+$count orders→users (p50) | 24.4 ms | 46.8 ms | 1.92× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.3 ms | 13.6 ms | 1.10× |
| medium | sort s:-1 limit 100 (p50) | 12.2 ms | 28.5 ms | 2.33× |
| medium | sort s:1 no limit (p50) | 94.8 ms | 120.4 ms | 1.27× |
| medium | dropDatabase | 97 µs | 929 µs | 9.61× |
| huge | bulk insert | 236k docs/s | 221k docs/s | 0.94× |
| huge | create index {i:1} | 446.6 ms | 561.4 ms | 1.26× |
| huge | find_one by {i:1} (p50) | 52 µs | 176 µs | 3.39× |
| huge | find_one by {i:1} (p95) | 124 µs | 260 µs | 2.09× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 276 µs | 469 µs | 1.70× |
| huge | sort i:-1 limit 100 (p50) | 225 µs | 444 µs | 1.98× |
| huge | count {i:>=half} (p50) | 4.9 ms | 43.6 ms | 8.88× |
| huge | distinct g (p50) | 78.2 ms | 167.1 ms | 2.14× |
| huge | $group 100 buckets (p50) | 82.5 ms | 172.5 ms | 2.09× |
| huge | $match+$count over a scan (p50) | 5.1 ms | 35.6 ms | 6.95× |
| huge | insert_one (p50) | 55 µs | 104 µs | 1.89× |
| huge | update_one by _id (p50) | 54 µs | 108 µs | 2.00× |
| huge | delete_one by _id (p50) | 51 µs | 102 µs | 2.02× |
| huge | update_many 10% of docs (p50) | 223.5 ms | 453.6 ms | 2.03× |
| huge | create index {g:1} | 395.5 ms | 533.6 ms | 1.35× |
| huge | delete_many 10% of docs | 295.4 ms | 427.2 ms | 1.45× |
| huge | $lookup+$count orders→users (p50) | 232.7 ms | 564.2 ms | 2.42× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 14.9 ms | 17.2 ms | 1.16× |
| huge | sort s:-1 limit 100 (p50) | 116.4 ms | 136.3 ms | 1.17× |
| huge | sort s:1 no limit (p50) | 975.7 ms | 1.28 s | 1.31× |
| huge | forkDatabase 500k (O(1) COW) | 107 µs | 967.6 ms | 9042.72× |
| huge | dropDatabase | 112 µs | 277 µs | 2.48× |
