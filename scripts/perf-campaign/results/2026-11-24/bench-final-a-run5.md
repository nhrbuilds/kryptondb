<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 199k docs/s | 136k docs/s | 0.68× |
| small | create index {i:1} | 1.1 ms | 4.0 ms | 3.77× |
| small | find_one by {i:1} (p50) | 58 µs | 110 µs | 1.91× |
| small | find_one by {i:1} (p95) | 97 µs | 184 µs | 1.91× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 247 µs | 464 µs | 1.88× |
| small | sort i:-1 limit 100 (p50) | 228 µs | 598 µs | 2.62× |
| small | count {i:>=half} (p50) | 64 µs | 255 µs | 3.98× |
| small | distinct g (p50) | 251 µs | 360 µs | 1.44× |
| small | $group 100 buckets (p50) | 541 µs | 994 µs | 1.84× |
| small | $match+$count over a scan (p50) | 69 µs | 295 µs | 4.26× |
| small | insert_one (p50) | 55 µs | 100 µs | 1.81× |
| small | update_one by _id (p50) | 60 µs | 113 µs | 1.89× |
| small | delete_one by _id (p50) | 52 µs | 106 µs | 2.05× |
| small | update_many 10% of docs (p50) | 928 µs | 918 µs | 0.99× |
| small | create index {g:1} | 727 µs | 3.2 ms | 4.46× |
| small | delete_many 10% of docs | 531 µs | 1.5 ms | 2.79× |
| small | $lookup+$count orders→users (p50) | 440 µs | 2.1 ms | 4.78× |
| small | project {g,s} i:>=half limit 10000 (p50) | 617 µs | 1.0 ms | 1.63× |
| small | sort s:-1 limit 100 (p50) | 696 µs | 1.1 ms | 1.54× |
| small | sort s:1 no limit (p50) | 2.0 ms | 3.5 ms | 1.81× |
| small | dropDatabase | 75 µs | 457 µs | 6.07× |
| medium | bulk insert | 200k docs/s | 229k docs/s | 1.14× |
| medium | create index {i:1} | 39.0 ms | 45.9 ms | 1.18× |
| medium | find_one by {i:1} (p50) | 55 µs | 123 µs | 2.22× |
| medium | find_one by {i:1} (p95) | 102 µs | 234 µs | 2.29× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 291 µs | 405 µs | 1.39× |
| medium | sort i:-1 limit 100 (p50) | 269 µs | 433 µs | 1.61× |
| medium | count {i:>=half} (p50) | 443 µs | 3.5 ms | 7.95× |
| medium | distinct g (p50) | 8.4 ms | 15.1 ms | 1.80× |
| medium | $group 100 buckets (p50) | 9.3 ms | 16.1 ms | 1.73× |
| medium | $match+$count over a scan (p50) | 592 µs | 4.2 ms | 7.17× |
| medium | insert_one (p50) | 58 µs | 100 µs | 1.74× |
| medium | update_one by _id (p50) | 59 µs | 127 µs | 2.15× |
| medium | delete_one by _id (p50) | 50 µs | 105 µs | 2.10× |
| medium | update_many 10% of docs (p50) | 24.9 ms | 43.0 ms | 1.72× |
| medium | create index {g:1} | 33.8 ms | 47.6 ms | 1.41× |
| medium | delete_many 10% of docs | 24.5 ms | 36.5 ms | 1.49× |
| medium | $lookup+$count orders→users (p50) | 23.9 ms | 53.1 ms | 2.22× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.2 ms | 14.2 ms | 1.16× |
| medium | sort s:-1 limit 100 (p50) | 12.3 ms | 13.8 ms | 1.12× |
| medium | sort s:1 no limit (p50) | 95.5 ms | 124.2 ms | 1.30× |
| medium | dropDatabase | 114 µs | 1.1 ms | 9.23× |
| huge | bulk insert | 211k docs/s | 196k docs/s | 0.93× |
| huge | create index {i:1} | 423.2 ms | 1.05 s | 2.47× |
| huge | find_one by {i:1} (p50) | 84 µs | 122 µs | 1.44× |
| huge | find_one by {i:1} (p95) | 142 µs | 216 µs | 1.51× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 285 µs | 383 µs | 1.34× |
| huge | sort i:-1 limit 100 (p50) | 224 µs | 450 µs | 2.00× |
| huge | count {i:>=half} (p50) | 4.4 ms | 33.4 ms | 7.53× |
| huge | distinct g (p50) | 71.3 ms | 148.4 ms | 2.08× |
| huge | $group 100 buckets (p50) | 81.0 ms | 161.0 ms | 1.99× |
| huge | $match+$count over a scan (p50) | 4.4 ms | 31.8 ms | 7.19× |
| huge | insert_one (p50) | 56 µs | 100 µs | 1.80× |
| huge | update_one by _id (p50) | 54 µs | 104 µs | 1.92× |
| huge | delete_one by _id (p50) | 51 µs | 96 µs | 1.88× |
| huge | update_many 10% of docs (p50) | 228.6 ms | 442.8 ms | 1.94× |
| huge | create index {g:1} | 402.2 ms | 528.2 ms | 1.31× |
| huge | delete_many 10% of docs | 307.5 ms | 423.4 ms | 1.38× |
| huge | $lookup+$count orders→users (p50) | 226.0 ms | 483.4 ms | 2.14× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 12.2 ms | 17.1 ms | 1.40× |
| huge | sort s:-1 limit 100 (p50) | 109.4 ms | 170.0 ms | 1.55× |
| huge | sort s:1 no limit (p50) | 955.3 ms | 1.20 s | 1.26× |
| huge | forkDatabase 500k (O(1) COW) | 95 µs | 968.9 ms | 10251.45× |
| huge | dropDatabase | 146 µs | 294 µs | 2.01× |
