<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 209k docs/s | 162k docs/s | 0.77× |
| small | create index {i:1} | 788 µs | 3.1 ms | 3.99× |
| small | find_one by {i:1} (p50) | 56 µs | 127 µs | 2.28× |
| small | find_one by {i:1} (p95) | 97 µs | 239 µs | 2.46× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 260 µs | 527 µs | 2.02× |
| small | sort i:-1 limit 100 (p50) | 232 µs | 446 µs | 1.93× |
| small | count {i:>=half} (p50) | 56 µs | 285 µs | 5.09× |
| small | distinct g (p50) | 241 µs | 415 µs | 1.73× |
| small | $group 100 buckets (p50) | 472 µs | 761 µs | 1.61× |
| small | $match+$count over a scan (p50) | 63 µs | 347 µs | 5.49× |
| small | insert_one (p50) | 54 µs | 95 µs | 1.77× |
| small | update_one by _id (p50) | 54 µs | 102 µs | 1.88× |
| small | delete_one by _id (p50) | 50 µs | 90 µs | 1.78× |
| small | update_many 10% of docs (p50) | 510 µs | 916 µs | 1.79× |
| small | create index {g:1} | 706 µs | 3.3 ms | 4.72× |
| small | delete_many 10% of docs | 476 µs | 1.3 ms | 2.75× |
| small | $lookup+$count orders→users (p50) | 436 µs | 1.7 ms | 4.01× |
| small | project {g,s} i:>=half limit 10000 (p50) | 644 µs | 753 µs | 1.17× |
| small | sort s:-1 limit 100 (p50) | 667 µs | 891 µs | 1.33× |
| small | sort s:1 no limit (p50) | 2.1 ms | 2.2 ms | 1.08× |
| small | dropDatabase | 95 µs | 470 µs | 4.93× |
| medium | bulk insert | 225k docs/s | 181k docs/s | 0.80× |
| medium | create index {i:1} | 38.7 ms | 55.6 ms | 1.44× |
| medium | find_one by {i:1} (p50) | 52 µs | 134 µs | 2.57× |
| medium | find_one by {i:1} (p95) | 95 µs | 298 µs | 3.13× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 241 µs | 384 µs | 1.59× |
| medium | sort i:-1 limit 100 (p50) | 229 µs | 552 µs | 2.40× |
| medium | count {i:>=half} (p50) | 444 µs | 4.0 ms | 9.00× |
| medium | distinct g (p50) | 8.0 ms | 17.9 ms | 2.24× |
| medium | $group 100 buckets (p50) | 9.1 ms | 16.9 ms | 1.85× |
| medium | $match+$count over a scan (p50) | 650 µs | 4.0 ms | 6.14× |
| medium | insert_one (p50) | 54 µs | 95 µs | 1.74× |
| medium | update_one by _id (p50) | 53 µs | 93 µs | 1.74× |
| medium | delete_one by _id (p50) | 50 µs | 117 µs | 2.35× |
| medium | update_many 10% of docs (p50) | 22.1 ms | 45.2 ms | 2.05× |
| medium | create index {g:1} | 34.7 ms | 48.2 ms | 1.39× |
| medium | delete_many 10% of docs | 24.4 ms | 37.4 ms | 1.53× |
| medium | $lookup+$count orders→users (p50) | 24.7 ms | 51.4 ms | 2.08× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.2 ms | 16.0 ms | 1.31× |
| medium | sort s:-1 limit 100 (p50) | 11.7 ms | 15.4 ms | 1.31× |
| medium | sort s:1 no limit (p50) | 96.0 ms | 148.2 ms | 1.54× |
| medium | dropDatabase | 534 µs | 676 µs | 1.27× |
| huge | bulk insert | 233k docs/s | 202k docs/s | 0.87× |
| huge | create index {i:1} | 428.1 ms | 494.3 ms | 1.15× |
| huge | find_one by {i:1} (p50) | 53 µs | 169 µs | 3.18× |
| huge | find_one by {i:1} (p95) | 102 µs | 273 µs | 2.69× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 255 µs | 448 µs | 1.76× |
| huge | sort i:-1 limit 100 (p50) | 226 µs | 405 µs | 1.79× |
| huge | count {i:>=half} (p50) | 4.3 ms | 37.3 ms | 8.67× |
| huge | distinct g (p50) | 70.6 ms | 150.1 ms | 2.13× |
| huge | $group 100 buckets (p50) | 81.7 ms | 171.8 ms | 2.10× |
| huge | $match+$count over a scan (p50) | 4.3 ms | 34.4 ms | 7.98× |
| huge | insert_one (p50) | 56 µs | 93 µs | 1.65× |
| huge | update_one by _id (p50) | 55 µs | 117 µs | 2.12× |
| huge | delete_one by _id (p50) | 52 µs | 92 µs | 1.78× |
| huge | update_many 10% of docs (p50) | 229.0 ms | 415.8 ms | 1.82× |
| huge | create index {g:1} | 395.7 ms | 531.0 ms | 1.34× |
| huge | delete_many 10% of docs | 292.3 ms | 413.4 ms | 1.41× |
| huge | $lookup+$count orders→users (p50) | 223.6 ms | 490.1 ms | 2.19× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 11.8 ms | 13.1 ms | 1.11× |
| huge | sort s:-1 limit 100 (p50) | 110.6 ms | 164.5 ms | 1.49× |
| huge | sort s:1 no limit (p50) | 966.3 ms | 1.19 s | 1.23× |
| huge | forkDatabase 500k (O(1) COW) | 115 µs | 1.21 s | 10495.79× |
| huge | dropDatabase | 126 µs | 7.4 ms | 58.79× |
