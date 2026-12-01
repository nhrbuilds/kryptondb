<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 180k docs/s | 162k docs/s | 0.90× |
| small | create index {i:1} | 1.2 ms | 3.0 ms | 2.37× |
| small | find_one by {i:1} (p50) | 66 µs | 113 µs | 1.70× |
| small | find_one by {i:1} (p95) | 117 µs | 191 µs | 1.63× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 344 µs | 451 µs | 1.31× |
| small | sort i:-1 limit 100 (p50) | 260 µs | 472 µs | 1.82× |
| small | count {i:>=half} (p50) | 72 µs | 344 µs | 4.75× |
| small | distinct g (p50) | 480 µs | 405 µs | 0.84× |
| small | $group 100 buckets (p50) | 621 µs | 767 µs | 1.24× |
| small | $match+$count over a scan (p50) | 113 µs | 320 µs | 2.83× |
| small | insert_one (p50) | 66 µs | 95 µs | 1.45× |
| small | update_one by _id (p50) | 99 µs | 100 µs | 1.01× |
| small | delete_one by _id (p50) | 89 µs | 92 µs | 1.03× |
| small | update_many 10% of docs (p50) | 1.2 ms | 1.0 ms | 0.83× |
| small | create index {g:1} | 1.5 ms | 4.0 ms | 2.60× |
| small | delete_many 10% of docs | 551 µs | 1.3 ms | 2.44× |
| small | $lookup+$count orders→users (p50) | 628 µs | 1.3 ms | 2.04× |
| small | project {g,s} i:>=half limit 10000 (p50) | 597 µs | 748 µs | 1.25× |
| small | sort s:-1 limit 100 (p50) | 738 µs | 875 µs | 1.19× |
| small | sort s:1 no limit (p50) | 2.1 ms | 2.2 ms | 1.06× |
| small | dropDatabase | 78 µs | 463 µs | 5.94× |
| medium | bulk insert | 224k docs/s | 224k docs/s | 1.00× |
| medium | create index {i:1} | 38.8 ms | 44.8 ms | 1.15× |
| medium | find_one by {i:1} (p50) | 63 µs | 123 µs | 1.95× |
| medium | find_one by {i:1} (p95) | 104 µs | 210 µs | 2.03× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 521 µs | 458 µs | 0.88× |
| medium | sort i:-1 limit 100 (p50) | 512 µs | 577 µs | 1.13× |
| medium | count {i:>=half} (p50) | 563 µs | 4.6 ms | 8.20× |
| medium | distinct g (p50) | 8.4 ms | 14.5 ms | 1.72× |
| medium | $group 100 buckets (p50) | 10.0 ms | 17.5 ms | 1.75× |
| medium | $match+$count over a scan (p50) | 513 µs | 3.9 ms | 7.65× |
| medium | insert_one (p50) | 55 µs | 87 µs | 1.59× |
| medium | update_one by _id (p50) | 53 µs | 102 µs | 1.92× |
| medium | delete_one by _id (p50) | 50 µs | 105 µs | 2.11× |
| medium | update_many 10% of docs (p50) | 22.1 ms | 44.6 ms | 2.02× |
| medium | create index {g:1} | 33.6 ms | 49.8 ms | 1.48× |
| medium | delete_many 10% of docs | 24.8 ms | 40.7 ms | 1.64× |
| medium | $lookup+$count orders→users (p50) | 27.0 ms | 50.0 ms | 1.85× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.4 ms | 13.5 ms | 1.09× |
| medium | sort s:-1 limit 100 (p50) | 11.6 ms | 15.1 ms | 1.31× |
| medium | sort s:1 no limit (p50) | 94.9 ms | 115.1 ms | 1.21× |
| medium | dropDatabase | 140 µs | 524 µs | 3.74× |
| huge | bulk insert | 245k docs/s | 218k docs/s | 0.89× |
| huge | create index {i:1} | 426.3 ms | 473.7 ms | 1.11× |
| huge | find_one by {i:1} (p50) | 58 µs | 171 µs | 2.97× |
| huge | find_one by {i:1} (p95) | 111 µs | 246 µs | 2.22× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 267 µs | 443 µs | 1.66× |
| huge | sort i:-1 limit 100 (p50) | 327 µs | 443 µs | 1.35× |
| huge | count {i:>=half} (p50) | 4.4 ms | 35.1 ms | 7.96× |
| huge | distinct g (p50) | 72.8 ms | 143.2 ms | 1.97× |
| huge | $group 100 buckets (p50) | 81.0 ms | 165.1 ms | 2.04× |
| huge | $match+$count over a scan (p50) | 4.5 ms | 33.9 ms | 7.54× |
| huge | insert_one (p50) | 57 µs | 109 µs | 1.91× |
| huge | update_one by _id (p50) | 54 µs | 111 µs | 2.06× |
| huge | delete_one by _id (p50) | 52 µs | 109 µs | 2.11× |
| huge | update_many 10% of docs (p50) | 236.7 ms | 462.9 ms | 1.96× |
| huge | create index {g:1} | 400.3 ms | 532.7 ms | 1.33× |
| huge | delete_many 10% of docs | 308.4 ms | 397.7 ms | 1.29× |
| huge | $lookup+$count orders→users (p50) | 226.0 ms | 509.8 ms | 2.26× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 12.4 ms | 14.1 ms | 1.14× |
| huge | sort s:-1 limit 100 (p50) | 118.9 ms | 158.3 ms | 1.33× |
| huge | sort s:1 no limit (p50) | 973.7 ms | 1.27 s | 1.31× |
| huge | forkDatabase 500k (O(1) COW) | 89 µs | 936.7 ms | 10520.20× |
| huge | dropDatabase | 211 µs | 437 µs | 2.07× |
