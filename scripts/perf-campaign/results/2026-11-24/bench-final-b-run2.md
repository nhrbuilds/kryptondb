<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 145k docs/s | 164k docs/s | 1.13× |
| small | create index {i:1} | 1.1 ms | 3.0 ms | 2.70× |
| small | find_one by {i:1} (p50) | 55 µs | 132 µs | 2.39× |
| small | find_one by {i:1} (p95) | 96 µs | 232 µs | 2.41× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 321 µs | 504 µs | 1.57× |
| small | sort i:-1 limit 100 (p50) | 223 µs | 541 µs | 2.43× |
| small | count {i:>=half} (p50) | 68 µs | 502 µs | 7.41× |
| small | distinct g (p50) | 260 µs | 811 µs | 3.12× |
| small | $group 100 buckets (p50) | 520 µs | 1.5 ms | 2.94× |
| small | $match+$count over a scan (p50) | 82 µs | 517 µs | 6.28× |
| small | insert_one (p50) | 54 µs | 101 µs | 1.88× |
| small | update_one by _id (p50) | 55 µs | 143 µs | 2.59× |
| small | delete_one by _id (p50) | 53 µs | 137 µs | 2.62× |
| small | update_many 10% of docs (p50) | 509 µs | 2.2 ms | 4.30× |
| small | create index {g:1} | 744 µs | 5.6 ms | 7.50× |
| small | delete_many 10% of docs | 670 µs | 1.4 ms | 2.08× |
| small | $lookup+$count orders→users (p50) | 533 µs | 2.6 ms | 4.95× |
| small | project {g,s} i:>=half limit 10000 (p50) | 612 µs | 1.0 ms | 1.70× |
| small | sort s:-1 limit 100 (p50) | 720 µs | 926 µs | 1.29× |
| small | sort s:1 no limit (p50) | 2.0 ms | 3.1 ms | 1.54× |
| small | dropDatabase | 112 µs | 579 µs | 5.19× |
| medium | bulk insert | 209k docs/s | 229k docs/s | 1.09× |
| medium | create index {i:1} | 37.1 ms | 43.7 ms | 1.18× |
| medium | find_one by {i:1} (p50) | 53 µs | 110 µs | 2.06× |
| medium | find_one by {i:1} (p95) | 90 µs | 233 µs | 2.59× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 288 µs | 398 µs | 1.38× |
| medium | sort i:-1 limit 100 (p50) | 247 µs | 473 µs | 1.92× |
| medium | count {i:>=half} (p50) | 474 µs | 3.7 ms | 7.72× |
| medium | distinct g (p50) | 7.7 ms | 14.0 ms | 1.81× |
| medium | $group 100 buckets (p50) | 9.6 ms | 16.6 ms | 1.73× |
| medium | $match+$count over a scan (p50) | 663 µs | 4.0 ms | 6.00× |
| medium | insert_one (p50) | 56 µs | 104 µs | 1.86× |
| medium | update_one by _id (p50) | 55 µs | 104 µs | 1.90× |
| medium | delete_one by _id (p50) | 52 µs | 99 µs | 1.88× |
| medium | update_many 10% of docs (p50) | 22.2 ms | 41.0 ms | 1.85× |
| medium | create index {g:1} | 33.3 ms | 48.6 ms | 1.46× |
| medium | delete_many 10% of docs | 21.6 ms | 39.1 ms | 1.81× |
| medium | $lookup+$count orders→users (p50) | 24.9 ms | 53.4 ms | 2.14× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.1 ms | 13.3 ms | 1.10× |
| medium | sort s:-1 limit 100 (p50) | 12.1 ms | 13.6 ms | 1.12× |
| medium | sort s:1 no limit (p50) | 93.6 ms | 114.9 ms | 1.23× |
| medium | dropDatabase | 111 µs | 710 µs | 6.42× |
| huge | bulk insert | 218k docs/s | 215k docs/s | 0.99× |
| huge | create index {i:1} | 426.4 ms | 468.5 ms | 1.10× |
| huge | find_one by {i:1} (p50) | 64 µs | 169 µs | 2.63× |
| huge | find_one by {i:1} (p95) | 118 µs | 291 µs | 2.46× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 262 µs | 524 µs | 2.00× |
| huge | sort i:-1 limit 100 (p50) | 229 µs | 360 µs | 1.57× |
| huge | count {i:>=half} (p50) | 4.6 ms | 37.3 ms | 8.14× |
| huge | distinct g (p50) | 73.0 ms | 144.6 ms | 1.98× |
| huge | $group 100 buckets (p50) | 81.1 ms | 158.9 ms | 1.96× |
| huge | $match+$count over a scan (p50) | 4.8 ms | 33.6 ms | 7.04× |
| huge | insert_one (p50) | 55 µs | 89 µs | 1.62× |
| huge | update_one by _id (p50) | 53 µs | 105 µs | 1.96× |
| huge | delete_one by _id (p50) | 51 µs | 102 µs | 1.99× |
| huge | update_many 10% of docs (p50) | 245.6 ms | 435.6 ms | 1.77× |
| huge | create index {g:1} | 428.0 ms | 535.7 ms | 1.25× |
| huge | delete_many 10% of docs | 297.3 ms | 409.7 ms | 1.38× |
| huge | $lookup+$count orders→users (p50) | 286.4 ms | 639.2 ms | 2.23× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 17.5 ms | 14.3 ms | 0.81× |
| huge | sort s:-1 limit 100 (p50) | 120.9 ms | 154.0 ms | 1.27× |
| huge | sort s:1 no limit (p50) | 977.4 ms | 1.20 s | 1.23× |
| huge | forkDatabase 500k (O(1) COW) | 113 µs | 943.8 ms | 8373.41× |
| huge | dropDatabase | 157 µs | 297 µs | 1.89× |
