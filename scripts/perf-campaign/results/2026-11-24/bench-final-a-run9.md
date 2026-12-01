<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 121k docs/s | 141k docs/s | 1.16× |
| small | create index {i:1} | 1.5 ms | 4.1 ms | 2.71× |
| small | find_one by {i:1} (p50) | 74 µs | 134 µs | 1.80× |
| small | find_one by {i:1} (p95) | 123 µs | 272 µs | 2.21× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 326 µs | 501 µs | 1.54× |
| small | sort i:-1 limit 100 (p50) | 273 µs | 505 µs | 1.85× |
| small | count {i:>=half} (p50) | 88 µs | 300 µs | 3.43× |
| small | distinct g (p50) | 496 µs | 443 µs | 0.89× |
| small | $group 100 buckets (p50) | 750 µs | 954 µs | 1.27× |
| small | $match+$count over a scan (p50) | 87 µs | 348 µs | 3.98× |
| small | insert_one (p50) | 93 µs | 102 µs | 1.09× |
| small | update_one by _id (p50) | 108 µs | 103 µs | 0.96× |
| small | delete_one by _id (p50) | 76 µs | 101 µs | 1.34× |
| small | update_many 10% of docs (p50) | 965 µs | 880 µs | 0.91× |
| small | create index {g:1} | 1.3 ms | 3.3 ms | 2.54× |
| small | delete_many 10% of docs | 937 µs | 1.4 ms | 1.52× |
| small | $lookup+$count orders→users (p50) | 1.3 ms | 1.9 ms | 1.47× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.0 ms | 803 µs | 0.80× |
| small | sort s:-1 limit 100 (p50) | 1.0 ms | 909 µs | 0.89× |
| small | sort s:1 no limit (p50) | 2.3 ms | 2.3 ms | 0.98× |
| small | dropDatabase | 112 µs | 381 µs | 3.40× |
| medium | bulk insert | 232k docs/s | 225k docs/s | 0.97× |
| medium | create index {i:1} | 37.5 ms | 43.7 ms | 1.16× |
| medium | find_one by {i:1} (p50) | 50 µs | 130 µs | 2.61× |
| medium | find_one by {i:1} (p95) | 87 µs | 233 µs | 2.67× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 246 µs | 426 µs | 1.73× |
| medium | sort i:-1 limit 100 (p50) | 229 µs | 458 µs | 2.00× |
| medium | count {i:>=half} (p50) | 500 µs | 3.6 ms | 7.28× |
| medium | distinct g (p50) | 7.7 ms | 16.2 ms | 2.11× |
| medium | $group 100 buckets (p50) | 9.3 ms | 16.7 ms | 1.80× |
| medium | $match+$count over a scan (p50) | 478 µs | 3.9 ms | 8.14× |
| medium | insert_one (p50) | 57 µs | 95 µs | 1.69× |
| medium | update_one by _id (p50) | 55 µs | 94 µs | 1.72× |
| medium | delete_one by _id (p50) | 60 µs | 95 µs | 1.57× |
| medium | update_many 10% of docs (p50) | 23.1 ms | 42.5 ms | 1.84× |
| medium | create index {g:1} | 31.4 ms | 49.1 ms | 1.56× |
| medium | delete_many 10% of docs | 24.8 ms | 42.4 ms | 1.71× |
| medium | $lookup+$count orders→users (p50) | 24.6 ms | 48.2 ms | 1.96× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 11.9 ms | 13.8 ms | 1.17× |
| medium | sort s:-1 limit 100 (p50) | 12.2 ms | 15.0 ms | 1.23× |
| medium | sort s:1 no limit (p50) | 93.8 ms | 112.9 ms | 1.20× |
| medium | dropDatabase | 294 µs | 483 µs | 1.64× |
| huge | bulk insert | 246k docs/s | 217k docs/s | 0.88× |
| huge | create index {i:1} | 426.9 ms | 482.6 ms | 1.13× |
| huge | find_one by {i:1} (p50) | 80 µs | 176 µs | 2.20× |
| huge | find_one by {i:1} (p95) | 121 µs | 298 µs | 2.47× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 287 µs | 398 µs | 1.38× |
| huge | sort i:-1 limit 100 (p50) | 230 µs | 415 µs | 1.80× |
| huge | count {i:>=half} (p50) | 4.8 ms | 38.7 ms | 8.02× |
| huge | distinct g (p50) | 78.3 ms | 147.7 ms | 1.89× |
| huge | $group 100 buckets (p50) | 80.3 ms | 161.8 ms | 2.02× |
| huge | $match+$count over a scan (p50) | 5.0 ms | 36.2 ms | 7.21× |
| huge | insert_one (p50) | 56 µs | 86 µs | 1.53× |
| huge | update_one by _id (p50) | 54 µs | 104 µs | 1.94× |
| huge | delete_one by _id (p50) | 53 µs | 110 µs | 2.08× |
| huge | update_many 10% of docs (p50) | 226.2 ms | 460.5 ms | 2.04× |
| huge | create index {g:1} | 389.1 ms | 529.8 ms | 1.36× |
| huge | delete_many 10% of docs | 288.0 ms | 501.6 ms | 1.74× |
| huge | $lookup+$count orders→users (p50) | 225.7 ms | 493.8 ms | 2.19× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 12.6 ms | 13.6 ms | 1.07× |
| huge | sort s:-1 limit 100 (p50) | 110.0 ms | 145.6 ms | 1.32× |
| huge | sort s:1 no limit (p50) | 1.00 s | 1.30 s | 1.29× |
| huge | forkDatabase 500k (O(1) COW) | 95 µs | 997.1 ms | 10528.71× |
| huge | dropDatabase | 89 µs | 11.6 ms | 129.89× |
