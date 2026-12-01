<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 208k docs/s | 165k docs/s | 0.79× |
| small | create index {i:1} | 785 µs | 3.3 ms | 4.16× |
| small | find_one by {i:1} (p50) | 66 µs | 112 µs | 1.69× |
| small | find_one by {i:1} (p95) | 98 µs | 184 µs | 1.87× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 276 µs | 428 µs | 1.55× |
| small | sort i:-1 limit 100 (p50) | 222 µs | 459 µs | 2.07× |
| small | count {i:>=half} (p50) | 61 µs | 335 µs | 5.52× |
| small | distinct g (p50) | 285 µs | 415 µs | 1.46× |
| small | $group 100 buckets (p50) | 492 µs | 772 µs | 1.57× |
| small | $match+$count over a scan (p50) | 92 µs | 352 µs | 3.84× |
| small | insert_one (p50) | 54 µs | 97 µs | 1.79× |
| small | update_one by _id (p50) | 53 µs | 102 µs | 1.94× |
| small | delete_one by _id (p50) | 49 µs | 91 µs | 1.84× |
| small | update_many 10% of docs (p50) | 562 µs | 1.0 ms | 1.79× |
| small | create index {g:1} | 739 µs | 3.4 ms | 4.67× |
| small | delete_many 10% of docs | 512 µs | 1.9 ms | 3.78× |
| small | $lookup+$count orders→users (p50) | 496 µs | 1.6 ms | 3.27× |
| small | project {g,s} i:>=half limit 10000 (p50) | 615 µs | 806 µs | 1.31× |
| small | sort s:-1 limit 100 (p50) | 700 µs | 823 µs | 1.18× |
| small | sort s:1 no limit (p50) | 1.9 ms | 2.4 ms | 1.28× |
| small | dropDatabase | 157 µs | 367 µs | 2.34× |
| medium | bulk insert | 231k docs/s | 216k docs/s | 0.94× |
| medium | create index {i:1} | 37.4 ms | 47.3 ms | 1.27× |
| medium | find_one by {i:1} (p50) | 52 µs | 118 µs | 2.29× |
| medium | find_one by {i:1} (p95) | 84 µs | 208 µs | 2.49× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 263 µs | 441 µs | 1.68× |
| medium | sort i:-1 limit 100 (p50) | 223 µs | 484 µs | 2.17× |
| medium | count {i:>=half} (p50) | 489 µs | 4.1 ms | 8.40× |
| medium | distinct g (p50) | 7.7 ms | 15.6 ms | 2.02× |
| medium | $group 100 buckets (p50) | 9.1 ms | 17.6 ms | 1.95× |
| medium | $match+$count over a scan (p50) | 494 µs | 3.9 ms | 7.91× |
| medium | insert_one (p50) | 55 µs | 85 µs | 1.56× |
| medium | update_one by _id (p50) | 78 µs | 104 µs | 1.33× |
| medium | delete_one by _id (p50) | 70 µs | 95 µs | 1.36× |
| medium | update_many 10% of docs (p50) | 22.1 ms | 42.7 ms | 1.93× |
| medium | create index {g:1} | 31.7 ms | 49.3 ms | 1.56× |
| medium | delete_many 10% of docs | 20.4 ms | 39.9 ms | 1.96× |
| medium | $lookup+$count orders→users (p50) | 24.7 ms | 48.1 ms | 1.95× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 11.9 ms | 13.0 ms | 1.09× |
| medium | sort s:-1 limit 100 (p50) | 11.9 ms | 13.5 ms | 1.14× |
| medium | sort s:1 no limit (p50) | 95.5 ms | 115.6 ms | 1.21× |
| medium | dropDatabase | 101 µs | 889 µs | 8.83× |
| huge | bulk insert | 239k docs/s | 203k docs/s | 0.85× |
| huge | create index {i:1} | 432.5 ms | 670.2 ms | 1.55× |
| huge | find_one by {i:1} (p50) | 56 µs | 198 µs | 3.52× |
| huge | find_one by {i:1} (p95) | 101 µs | 464 µs | 4.60× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 392 µs | 525 µs | 1.34× |
| huge | sort i:-1 limit 100 (p50) | 223 µs | 820 µs | 3.69× |
| huge | count {i:>=half} (p50) | 4.5 ms | 39.0 ms | 8.64× |
| huge | distinct g (p50) | 75.0 ms | 148.2 ms | 1.98× |
| huge | $group 100 buckets (p50) | 83.7 ms | 162.4 ms | 1.94× |
| huge | $match+$count over a scan (p50) | 5.0 ms | 37.3 ms | 7.53× |
| huge | insert_one (p50) | 55 µs | 92 µs | 1.68× |
| huge | update_one by _id (p50) | 53 µs | 131 µs | 2.46× |
| huge | delete_one by _id (p50) | 49 µs | 119 µs | 2.42× |
| huge | update_many 10% of docs (p50) | 239.0 ms | 459.8 ms | 1.92× |
| huge | create index {g:1} | 463.3 ms | 544.9 ms | 1.18× |
| huge | delete_many 10% of docs | 298.0 ms | 423.6 ms | 1.42× |
| huge | $lookup+$count orders→users (p50) | 225.2 ms | 506.3 ms | 2.25× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 12.0 ms | 14.0 ms | 1.16× |
| huge | sort s:-1 limit 100 (p50) | 108.2 ms | 178.8 ms | 1.65× |
| huge | sort s:1 no limit (p50) | 970.5 ms | 1.25 s | 1.28× |
| huge | forkDatabase 500k (O(1) COW) | 78 µs | 935.6 ms | 12064.78× |
| huge | dropDatabase | 85 µs | 288 µs | 3.40× |
