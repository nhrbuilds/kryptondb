<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 185k docs/s | 157k docs/s | 0.85× |
| small | create index {i:1} | 792 µs | 2.9 ms | 3.67× |
| small | find_one by {i:1} (p50) | 68 µs | 110 µs | 1.62× |
| small | find_one by {i:1} (p95) | 93 µs | 197 µs | 2.13× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 251 µs | 416 µs | 1.66× |
| small | sort i:-1 limit 100 (p50) | 224 µs | 453 µs | 2.02× |
| small | count {i:>=half} (p50) | 57 µs | 358 µs | 6.30× |
| small | distinct g (p50) | 270 µs | 419 µs | 1.55× |
| small | $group 100 buckets (p50) | 461 µs | 831 µs | 1.80× |
| small | $match+$count over a scan (p50) | 81 µs | 328 µs | 4.04× |
| small | insert_one (p50) | 55 µs | 93 µs | 1.69× |
| small | update_one by _id (p50) | 53 µs | 102 µs | 1.90× |
| small | delete_one by _id (p50) | 56 µs | 94 µs | 1.69× |
| small | update_many 10% of docs (p50) | 515 µs | 893 µs | 1.74× |
| small | create index {g:1} | 697 µs | 3.2 ms | 4.59× |
| small | delete_many 10% of docs | 531 µs | 1.2 ms | 2.24× |
| small | $lookup+$count orders→users (p50) | 593 µs | 1.3 ms | 2.26× |
| small | project {g,s} i:>=half limit 10000 (p50) | 661 µs | 875 µs | 1.32× |
| small | sort s:-1 limit 100 (p50) | 650 µs | 773 µs | 1.19× |
| small | sort s:1 no limit (p50) | 2.0 ms | 2.4 ms | 1.21× |
| small | dropDatabase | 86 µs | 685 µs | 8.00× |
| medium | bulk insert | 230k docs/s | 219k docs/s | 0.95× |
| medium | create index {i:1} | 38.2 ms | 46.3 ms | 1.21× |
| medium | find_one by {i:1} (p50) | 52 µs | 121 µs | 2.33× |
| medium | find_one by {i:1} (p95) | 87 µs | 205 µs | 2.34× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 266 µs | 432 µs | 1.63× |
| medium | sort i:-1 limit 100 (p50) | 248 µs | 445 µs | 1.80× |
| medium | count {i:>=half} (p50) | 531 µs | 3.9 ms | 7.39× |
| medium | distinct g (p50) | 8.1 ms | 14.2 ms | 1.74× |
| medium | $group 100 buckets (p50) | 9.3 ms | 16.3 ms | 1.74× |
| medium | $match+$count over a scan (p50) | 474 µs | 3.7 ms | 7.72× |
| medium | insert_one (p50) | 54 µs | 87 µs | 1.60× |
| medium | update_one by _id (p50) | 55 µs | 105 µs | 1.92× |
| medium | delete_one by _id (p50) | 49 µs | 91 µs | 1.85× |
| medium | update_many 10% of docs (p50) | 21.6 ms | 45.3 ms | 2.10× |
| medium | create index {g:1} | 41.5 ms | 48.1 ms | 1.16× |
| medium | delete_many 10% of docs | 20.3 ms | 37.9 ms | 1.86× |
| medium | $lookup+$count orders→users (p50) | 25.3 ms | 47.4 ms | 1.87× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.4 ms | 13.8 ms | 1.12× |
| medium | sort s:-1 limit 100 (p50) | 12.0 ms | 13.7 ms | 1.15× |
| medium | sort s:1 no limit (p50) | 93.1 ms | 110.6 ms | 1.19× |
| medium | dropDatabase | 118 µs | 432 µs | 3.66× |
| huge | bulk insert | 228k docs/s | 220k docs/s | 0.97× |
| huge | create index {i:1} | 463.2 ms | 534.7 ms | 1.15× |
| huge | find_one by {i:1} (p50) | 59 µs | 162 µs | 2.77× |
| huge | find_one by {i:1} (p95) | 106 µs | 239 µs | 2.25× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 269 µs | 417 µs | 1.55× |
| huge | sort i:-1 limit 100 (p50) | 292 µs | 432 µs | 1.48× |
| huge | count {i:>=half} (p50) | 4.4 ms | 35.4 ms | 8.12× |
| huge | distinct g (p50) | 75.2 ms | 156.7 ms | 2.08× |
| huge | $group 100 buckets (p50) | 83.4 ms | 164.2 ms | 1.97× |
| huge | $match+$count over a scan (p50) | 4.9 ms | 36.6 ms | 7.53× |
| huge | insert_one (p50) | 55 µs | 106 µs | 1.94× |
| huge | update_one by _id (p50) | 53 µs | 132 µs | 2.48× |
| huge | delete_one by _id (p50) | 51 µs | 97 µs | 1.91× |
| huge | update_many 10% of docs (p50) | 229.2 ms | 442.1 ms | 1.93× |
| huge | create index {g:1} | 401.2 ms | 532.4 ms | 1.33× |
| huge | delete_many 10% of docs | 291.0 ms | 399.7 ms | 1.37× |
| huge | $lookup+$count orders→users (p50) | 229.3 ms | 514.7 ms | 2.24× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 11.9 ms | 13.9 ms | 1.16× |
| huge | sort s:-1 limit 100 (p50) | 112.5 ms | 160.1 ms | 1.42× |
| huge | sort s:1 no limit (p50) | 963.9 ms | 1.20 s | 1.25× |
| huge | forkDatabase 500k (O(1) COW) | 71 µs | 991.6 ms | 13914.44× |
| huge | dropDatabase | 211 µs | 266 µs | 1.26× |
