<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 46k docs/s | 162k docs/s | 3.54× |
| small | create index {i:1} | 6.9 ms | 2.9 ms | 0.42× |
| small | find_one by {i:1} (p50) | 55 µs | 111 µs | 2.03× |
| small | find_one by {i:1} (p95) | 115 µs | 197 µs | 1.70× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 311 µs | 416 µs | 1.34× |
| small | sort i:-1 limit 100 (p50) | 239 µs | 482 µs | 2.01× |
| small | count {i:>=half} (p50) | 59 µs | 332 µs | 5.61× |
| small | distinct g (p50) | 232 µs | 426 µs | 1.84× |
| small | $group 100 buckets (p50) | 533 µs | 788 µs | 1.48× |
| small | $match+$count over a scan (p50) | 78 µs | 338 µs | 4.35× |
| small | insert_one (p50) | 86 µs | 93 µs | 1.08× |
| small | update_one by _id (p50) | 57 µs | 109 µs | 1.90× |
| small | delete_one by _id (p50) | 58 µs | 104 µs | 1.80× |
| small | update_many 10% of docs (p50) | 595 µs | 1.0 ms | 1.75× |
| small | create index {g:1} | 690 µs | 3.3 ms | 4.78× |
| small | delete_many 10% of docs | 458 µs | 1.3 ms | 2.78× |
| small | $lookup+$count orders→users (p50) | 456 µs | 1.6 ms | 3.54× |
| small | project {g,s} i:>=half limit 10000 (p50) | 817 µs | 1.2 ms | 1.45× |
| small | sort s:-1 limit 100 (p50) | 682 µs | 1.2 ms | 1.81× |
| small | sort s:1 no limit (p50) | 1.9 ms | 2.7 ms | 1.46× |
| small | dropDatabase | 109 µs | 507 µs | 4.66× |
| medium | bulk insert | 199k docs/s | 217k docs/s | 1.09× |
| medium | create index {i:1} | 39.3 ms | 45.8 ms | 1.17× |
| medium | find_one by {i:1} (p50) | 55 µs | 120 µs | 2.20× |
| medium | find_one by {i:1} (p95) | 100 µs | 212 µs | 2.12× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 252 µs | 410 µs | 1.63× |
| medium | sort i:-1 limit 100 (p50) | 228 µs | 454 µs | 1.99× |
| medium | count {i:>=half} (p50) | 671 µs | 3.7 ms | 5.54× |
| medium | distinct g (p50) | 7.7 ms | 14.8 ms | 1.92× |
| medium | $group 100 buckets (p50) | 9.1 ms | 17.1 ms | 1.88× |
| medium | $match+$count over a scan (p50) | 669 µs | 3.9 ms | 5.80× |
| medium | insert_one (p50) | 55 µs | 91 µs | 1.65× |
| medium | update_one by _id (p50) | 53 µs | 102 µs | 1.92× |
| medium | delete_one by _id (p50) | 49 µs | 95 µs | 1.95× |
| medium | update_many 10% of docs (p50) | 21.9 ms | 42.7 ms | 1.95× |
| medium | create index {g:1} | 38.4 ms | 47.8 ms | 1.25× |
| medium | delete_many 10% of docs | 27.4 ms | 39.1 ms | 1.43× |
| medium | $lookup+$count orders→users (p50) | 24.7 ms | 47.3 ms | 1.91× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.3 ms | 13.8 ms | 1.13× |
| medium | sort s:-1 limit 100 (p50) | 12.3 ms | 15.5 ms | 1.25× |
| medium | sort s:1 no limit (p50) | 93.4 ms | 115.1 ms | 1.23× |
| medium | dropDatabase | 150 µs | 463 µs | 3.09× |
| huge | bulk insert | 243k docs/s | 217k docs/s | 0.90× |
| huge | create index {i:1} | 428.5 ms | 794.9 ms | 1.85× |
| huge | find_one by {i:1} (p50) | 54 µs | 223 µs | 4.11× |
| huge | find_one by {i:1} (p95) | 100 µs | 317 µs | 3.17× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 266 µs | 462 µs | 1.73× |
| huge | sort i:-1 limit 100 (p50) | 259 µs | 453 µs | 1.75× |
| huge | count {i:>=half} (p50) | 5.3 ms | 33.6 ms | 6.34× |
| huge | distinct g (p50) | 73.0 ms | 151.9 ms | 2.08× |
| huge | $group 100 buckets (p50) | 88.4 ms | 171.4 ms | 1.94× |
| huge | $match+$count over a scan (p50) | 5.1 ms | 34.6 ms | 6.80× |
| huge | insert_one (p50) | 58 µs | 91 µs | 1.59× |
| huge | update_one by _id (p50) | 60 µs | 114 µs | 1.91× |
| huge | delete_one by _id (p50) | 51 µs | 103 µs | 2.02× |
| huge | update_many 10% of docs (p50) | 229.7 ms | 443.4 ms | 1.93× |
| huge | create index {g:1} | 392.2 ms | 554.0 ms | 1.41× |
| huge | delete_many 10% of docs | 296.0 ms | 385.6 ms | 1.30× |
| huge | $lookup+$count orders→users (p50) | 222.9 ms | 497.8 ms | 2.23× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 12.2 ms | 13.7 ms | 1.12× |
| huge | sort s:-1 limit 100 (p50) | 109.1 ms | 150.3 ms | 1.38× |
| huge | sort s:1 no limit (p50) | 975.6 ms | 1.23 s | 1.26× |
| huge | forkDatabase 500k (O(1) COW) | 131 µs | 950.7 ms | 7280.97× |
| huge | dropDatabase | 147 µs | 257 µs | 1.75× |
