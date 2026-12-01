<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 146k docs/s | 136k docs/s | 0.93× |
| small | create index {i:1} | 839 µs | 3.9 ms | 4.64× |
| small | find_one by {i:1} (p50) | 53 µs | 109 µs | 2.08× |
| small | find_one by {i:1} (p95) | 88 µs | 202 µs | 2.28× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 266 µs | 400 µs | 1.51× |
| small | sort i:-1 limit 100 (p50) | 235 µs | 617 µs | 2.63× |
| small | count {i:>=half} (p50) | 58 µs | 436 µs | 7.52× |
| small | distinct g (p50) | 229 µs | 402 µs | 1.76× |
| small | $group 100 buckets (p50) | 445 µs | 944 µs | 2.12× |
| small | $match+$count over a scan (p50) | 62 µs | 337 µs | 5.47× |
| small | insert_one (p50) | 55 µs | 95 µs | 1.72× |
| small | update_one by _id (p50) | 54 µs | 103 µs | 1.91× |
| small | delete_one by _id (p50) | 50 µs | 102 µs | 2.06× |
| small | update_many 10% of docs (p50) | 608 µs | 1.2 ms | 1.93× |
| small | create index {g:1} | 713 µs | 3.4 ms | 4.73× |
| small | delete_many 10% of docs | 595 µs | 1.2 ms | 2.09× |
| small | $lookup+$count orders→users (p50) | 491 µs | 1.7 ms | 3.38× |
| small | project {g,s} i:>=half limit 10000 (p50) | 675 µs | 829 µs | 1.23× |
| small | sort s:-1 limit 100 (p50) | 624 µs | 790 µs | 1.27× |
| small | sort s:1 no limit (p50) | 2.0 ms | 2.3 ms | 1.15× |
| small | dropDatabase | 211 µs | 647 µs | 3.06× |
| medium | bulk insert | 232k docs/s | 226k docs/s | 0.97× |
| medium | create index {i:1} | 38.1 ms | 53.6 ms | 1.40× |
| medium | find_one by {i:1} (p50) | 52 µs | 161 µs | 3.08× |
| medium | find_one by {i:1} (p95) | 92 µs | 618 µs | 6.68× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 261 µs | 957 µs | 3.67× |
| medium | sort i:-1 limit 100 (p50) | 241 µs | 768 µs | 3.18× |
| medium | count {i:>=half} (p50) | 623 µs | 8.4 ms | 13.54× |
| medium | distinct g (p50) | 7.9 ms | 31.1 ms | 3.95× |
| medium | $group 100 buckets (p50) | 9.1 ms | 35.0 ms | 3.85× |
| medium | $match+$count over a scan (p50) | 489 µs | 4.9 ms | 9.98× |
| medium | insert_one (p50) | 55 µs | 120 µs | 2.17× |
| medium | update_one by _id (p50) | 52 µs | 123 µs | 2.39× |
| medium | delete_one by _id (p50) | 49 µs | 111 µs | 2.28× |
| medium | update_many 10% of docs (p50) | 21.5 ms | 55.5 ms | 2.58× |
| medium | create index {g:1} | 31.4 ms | 59.5 ms | 1.90× |
| medium | delete_many 10% of docs | 25.2 ms | 40.1 ms | 1.59× |
| medium | $lookup+$count orders→users (p50) | 25.0 ms | 46.7 ms | 1.87× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 11.9 ms | 13.3 ms | 1.13× |
| medium | sort s:-1 limit 100 (p50) | 11.6 ms | 14.7 ms | 1.27× |
| medium | sort s:1 no limit (p50) | 93.6 ms | 115.3 ms | 1.23× |
| medium | dropDatabase | 209 µs | 609 µs | 2.91× |
| huge | bulk insert | 242k docs/s | 211k docs/s | 0.87× |
| huge | create index {i:1} | 433.5 ms | 473.2 ms | 1.09× |
| huge | find_one by {i:1} (p50) | 51 µs | 162 µs | 3.18× |
| huge | find_one by {i:1} (p95) | 85 µs | 278 µs | 3.28× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 266 µs | 408 µs | 1.53× |
| huge | sort i:-1 limit 100 (p50) | 263 µs | 430 µs | 1.63× |
| huge | count {i:>=half} (p50) | 4.8 ms | 36.2 ms | 7.50× |
| huge | distinct g (p50) | 72.2 ms | 147.8 ms | 2.05× |
| huge | $group 100 buckets (p50) | 85.8 ms | 166.1 ms | 1.94× |
| huge | $match+$count over a scan (p50) | 5.5 ms | 34.1 ms | 6.23× |
| huge | insert_one (p50) | 55 µs | 96 µs | 1.73× |
| huge | update_one by _id (p50) | 53 µs | 103 µs | 1.93× |
| huge | delete_one by _id (p50) | 52 µs | 112 µs | 2.15× |
| huge | update_many 10% of docs (p50) | 241.9 ms | 448.8 ms | 1.86× |
| huge | create index {g:1} | 407.3 ms | 521.8 ms | 1.28× |
| huge | delete_many 10% of docs | 381.4 ms | 411.7 ms | 1.08× |
| huge | $lookup+$count orders→users (p50) | 265.3 ms | 517.6 ms | 1.95× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 21.6 ms | 14.2 ms | 0.66× |
| huge | sort s:-1 limit 100 (p50) | 128.4 ms | 157.0 ms | 1.22× |
| huge | sort s:1 no limit (p50) | 972.4 ms | 1.20 s | 1.23× |
| huge | forkDatabase 500k (O(1) COW) | 91 µs | 933.8 ms | 10246.83× |
| huge | dropDatabase | 141 µs | 433 µs | 3.06× |
