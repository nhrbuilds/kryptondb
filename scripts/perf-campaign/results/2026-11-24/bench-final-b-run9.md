<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 144k docs/s | 161k docs/s | 1.11× |
| small | create index {i:1} | 935 µs | 3.0 ms | 3.17× |
| small | find_one by {i:1} (p50) | 55 µs | 111 µs | 2.03× |
| small | find_one by {i:1} (p95) | 91 µs | 179 µs | 1.96× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 273 µs | 400 µs | 1.47× |
| small | sort i:-1 limit 100 (p50) | 239 µs | 716 µs | 3.00× |
| small | count {i:>=half} (p50) | 68 µs | 279 µs | 4.08× |
| small | distinct g (p50) | 267 µs | 371 µs | 1.39× |
| small | $group 100 buckets (p50) | 528 µs | 1.7 ms | 3.16× |
| small | $match+$count over a scan (p50) | 60 µs | 738 µs | 12.38× |
| small | insert_one (p50) | 56 µs | 180 µs | 3.23× |
| small | update_one by _id (p50) | 54 µs | 189 µs | 3.47× |
| small | delete_one by _id (p50) | 52 µs | 149 µs | 2.90× |
| small | update_many 10% of docs (p50) | 559 µs | 1.7 ms | 3.05× |
| small | create index {g:1} | 692 µs | 5.1 ms | 7.39× |
| small | delete_many 10% of docs | 537 µs | 2.1 ms | 3.89× |
| small | $lookup+$count orders→users (p50) | 490 µs | 2.7 ms | 5.45× |
| small | project {g,s} i:>=half limit 10000 (p50) | 630 µs | 1.7 ms | 2.64× |
| small | sort s:-1 limit 100 (p50) | 674 µs | 1.5 ms | 2.21× |
| small | sort s:1 no limit (p50) | 2.0 ms | 3.4 ms | 1.71× |
| small | dropDatabase | 112 µs | 1.2 ms | 10.69× |
| medium | bulk insert | 180k docs/s | 219k docs/s | 1.22× |
| medium | create index {i:1} | 43.1 ms | 46.4 ms | 1.08× |
| medium | find_one by {i:1} (p50) | 86 µs | 116 µs | 1.35× |
| medium | find_one by {i:1} (p95) | 174 µs | 201 µs | 1.16× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 393 µs | 476 µs | 1.21× |
| medium | sort i:-1 limit 100 (p50) | 407 µs | 441 µs | 1.08× |
| medium | count {i:>=half} (p50) | 844 µs | 3.8 ms | 4.51× |
| medium | distinct g (p50) | 11.3 ms | 14.1 ms | 1.25× |
| medium | $group 100 buckets (p50) | 12.0 ms | 16.4 ms | 1.37× |
| medium | $match+$count over a scan (p50) | 930 µs | 3.9 ms | 4.14× |
| medium | insert_one (p50) | 163 µs | 90 µs | 0.55× |
| medium | update_one by _id (p50) | 157 µs | 103 µs | 0.66× |
| medium | delete_one by _id (p50) | 157 µs | 87 µs | 0.56× |
| medium | update_many 10% of docs (p50) | 27.7 ms | 42.2 ms | 1.52× |
| medium | create index {g:1} | 43.2 ms | 51.1 ms | 1.18× |
| medium | delete_many 10% of docs | 36.4 ms | 39.6 ms | 1.09× |
| medium | $lookup+$count orders→users (p50) | 35.0 ms | 48.5 ms | 1.38× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 13.8 ms | 13.3 ms | 0.97× |
| medium | sort s:-1 limit 100 (p50) | 12.7 ms | 13.6 ms | 1.08× |
| medium | sort s:1 no limit (p50) | 98.0 ms | 119.3 ms | 1.22× |
| medium | dropDatabase | 87 µs | 568 µs | 6.50× |
| huge | bulk insert | 237k docs/s | 202k docs/s | 0.85× |
| huge | create index {i:1} | 408.4 ms | 485.1 ms | 1.19× |
| huge | find_one by {i:1} (p50) | 74 µs | 178 µs | 2.40× |
| huge | find_one by {i:1} (p95) | 113 µs | 270 µs | 2.39× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 268 µs | 390 µs | 1.45× |
| huge | sort i:-1 limit 100 (p50) | 237 µs | 397 µs | 1.67× |
| huge | count {i:>=half} (p50) | 4.6 ms | 33.7 ms | 7.33× |
| huge | distinct g (p50) | 70.8 ms | 151.6 ms | 2.14× |
| huge | $group 100 buckets (p50) | 79.5 ms | 162.0 ms | 2.04× |
| huge | $match+$count over a scan (p50) | 5.7 ms | 34.2 ms | 6.05× |
| huge | insert_one (p50) | 55 µs | 95 µs | 1.71× |
| huge | update_one by _id (p50) | 54 µs | 88 µs | 1.64× |
| huge | delete_one by _id (p50) | 51 µs | 101 µs | 1.97× |
| huge | update_many 10% of docs (p50) | 223.8 ms | 436.2 ms | 1.95× |
| huge | create index {g:1} | 406.0 ms | 523.8 ms | 1.29× |
| huge | delete_many 10% of docs | 289.5 ms | 399.5 ms | 1.38× |
| huge | $lookup+$count orders→users (p50) | 222.1 ms | 501.0 ms | 2.26× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 12.3 ms | 13.5 ms | 1.10× |
| huge | sort s:-1 limit 100 (p50) | 108.9 ms | 152.6 ms | 1.40× |
| huge | sort s:1 no limit (p50) | 973.6 ms | 1.17 s | 1.21× |
| huge | forkDatabase 500k (O(1) COW) | 83 µs | 922.8 ms | 11183.32× |
| huge | dropDatabase | 150 µs | 504 µs | 3.36× |
