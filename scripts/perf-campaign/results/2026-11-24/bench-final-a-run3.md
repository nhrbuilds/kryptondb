<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 129k docs/s | 97k docs/s | 0.75× |
| small | create index {i:1} | 1.6 ms | 4.0 ms | 2.49× |
| small | find_one by {i:1} (p50) | 72 µs | 127 µs | 1.77× |
| small | find_one by {i:1} (p95) | 122 µs | 235 µs | 1.93× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 284 µs | 538 µs | 1.90× |
| small | sort i:-1 limit 100 (p50) | 261 µs | 626 µs | 2.40× |
| small | count {i:>=half} (p50) | 77 µs | 338 µs | 4.37× |
| small | distinct g (p50) | 246 µs | 380 µs | 1.55× |
| small | $group 100 buckets (p50) | 769 µs | 974 µs | 1.27× |
| small | $match+$count over a scan (p50) | 94 µs | 299 µs | 3.19× |
| small | insert_one (p50) | 76 µs | 93 µs | 1.23× |
| small | update_one by _id (p50) | 71 µs | 126 µs | 1.77× |
| small | delete_one by _id (p50) | 73 µs | 103 µs | 1.41× |
| small | update_many 10% of docs (p50) | 532 µs | 929 µs | 1.75× |
| small | create index {g:1} | 658 µs | 3.3 ms | 5.05× |
| small | delete_many 10% of docs | 483 µs | 1.3 ms | 2.63× |
| small | $lookup+$count orders→users (p50) | 455 µs | 1.4 ms | 3.01× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.0 ms | 993 µs | 0.99× |
| small | sort s:-1 limit 100 (p50) | 703 µs | 948 µs | 1.35× |
| small | sort s:1 no limit (p50) | 3.2 ms | 2.9 ms | 0.92× |
| small | dropDatabase | 1.1 ms | 2.3 ms | 2.10× |
| medium | bulk insert | 197k docs/s | 227k docs/s | 1.15× |
| medium | create index {i:1} | 39.4 ms | 44.6 ms | 1.13× |
| medium | find_one by {i:1} (p50) | 56 µs | 128 µs | 2.27× |
| medium | find_one by {i:1} (p95) | 94 µs | 262 µs | 2.77× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 251 µs | 554 µs | 2.21× |
| medium | sort i:-1 limit 100 (p50) | 225 µs | 554 µs | 2.46× |
| medium | count {i:>=half} (p50) | 656 µs | 4.1 ms | 6.19× |
| medium | distinct g (p50) | 8.4 ms | 14.4 ms | 1.72× |
| medium | $group 100 buckets (p50) | 9.6 ms | 16.7 ms | 1.75× |
| medium | $match+$count over a scan (p50) | 488 µs | 3.8 ms | 7.75× |
| medium | insert_one (p50) | 77 µs | 94 µs | 1.21× |
| medium | update_one by _id (p50) | 83 µs | 110 µs | 1.34× |
| medium | delete_one by _id (p50) | 75 µs | 104 µs | 1.39× |
| medium | update_many 10% of docs (p50) | 22.5 ms | 42.8 ms | 1.90× |
| medium | create index {g:1} | 33.0 ms | 48.4 ms | 1.47× |
| medium | delete_many 10% of docs | 27.9 ms | 39.7 ms | 1.42× |
| medium | $lookup+$count orders→users (p50) | 26.7 ms | 49.1 ms | 1.84× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.3 ms | 14.3 ms | 1.16× |
| medium | sort s:-1 limit 100 (p50) | 12.9 ms | 13.5 ms | 1.05× |
| medium | sort s:1 no limit (p50) | 99.7 ms | 148.3 ms | 1.49× |
| medium | dropDatabase | 197 µs | 476 µs | 2.41× |
| huge | bulk insert | 237k docs/s | 209k docs/s | 0.88× |
| huge | create index {i:1} | 467.5 ms | 598.8 ms | 1.28× |
| huge | find_one by {i:1} (p50) | 96 µs | 166 µs | 1.73× |
| huge | find_one by {i:1} (p95) | 125 µs | 262 µs | 2.10× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 263 µs | 479 µs | 1.82× |
| huge | sort i:-1 limit 100 (p50) | 369 µs | 422 µs | 1.14× |
| huge | count {i:>=half} (p50) | 4.6 ms | 36.1 ms | 7.93× |
| huge | distinct g (p50) | 72.1 ms | 147.1 ms | 2.04× |
| huge | $group 100 buckets (p50) | 80.1 ms | 168.1 ms | 2.10× |
| huge | $match+$count over a scan (p50) | 4.7 ms | 37.2 ms | 7.99× |
| huge | insert_one (p50) | 57 µs | 97 µs | 1.70× |
| huge | update_one by _id (p50) | 54 µs | 105 µs | 1.96× |
| huge | delete_one by _id (p50) | 53 µs | 91 µs | 1.73× |
| huge | update_many 10% of docs (p50) | 242.1 ms | 439.5 ms | 1.82× |
| huge | create index {g:1} | 413.0 ms | 541.3 ms | 1.31× |
| huge | delete_many 10% of docs | 290.8 ms | 432.5 ms | 1.49× |
| huge | $lookup+$count orders→users (p50) | 222.2 ms | 497.2 ms | 2.24× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 12.2 ms | 13.0 ms | 1.07× |
| huge | sort s:-1 limit 100 (p50) | 108.5 ms | 132.7 ms | 1.22× |
| huge | sort s:1 no limit (p50) | 994.9 ms | 1.20 s | 1.21× |
| huge | forkDatabase 500k (O(1) COW) | 79 µs | 937.9 ms | 11920.33× |
| huge | dropDatabase | 101 µs | 262 µs | 2.59× |
