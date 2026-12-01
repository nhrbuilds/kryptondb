<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 166k docs/s | 104k docs/s | 0.63× |
| small | create index {i:1} | 1.0 ms | 3.9 ms | 3.75× |
| small | find_one by {i:1} (p50) | 68 µs | 124 µs | 1.82× |
| small | find_one by {i:1} (p95) | 87 µs | 215 µs | 2.46× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 264 µs | 552 µs | 2.09× |
| small | sort i:-1 limit 100 (p50) | 236 µs | 646 µs | 2.74× |
| small | count {i:>=half} (p50) | 59 µs | 344 µs | 5.78× |
| small | distinct g (p50) | 244 µs | 480 µs | 1.97× |
| small | $group 100 buckets (p50) | 475 µs | 883 µs | 1.86× |
| small | $match+$count over a scan (p50) | 91 µs | 297 µs | 3.25× |
| small | insert_one (p50) | 76 µs | 101 µs | 1.33× |
| small | update_one by _id (p50) | 64 µs | 125 µs | 1.97× |
| small | delete_one by _id (p50) | 62 µs | 107 µs | 1.73× |
| small | update_many 10% of docs (p50) | 622 µs | 2.0 ms | 3.23× |
| small | create index {g:1} | 682 µs | 5.2 ms | 7.60× |
| small | delete_many 10% of docs | 457 µs | 2.3 ms | 5.06× |
| small | $lookup+$count orders→users (p50) | 487 µs | 1.4 ms | 2.97× |
| small | project {g,s} i:>=half limit 10000 (p50) | 798 µs | 1.1 ms | 1.36× |
| small | sort s:-1 limit 100 (p50) | 694 µs | 908 µs | 1.31× |
| small | sort s:1 no limit (p50) | 2.9 ms | 3.9 ms | 1.32× |
| small | dropDatabase | 195 µs | 862 µs | 4.42× |
| medium | bulk insert | 200k docs/s | 212k docs/s | 1.06× |
| medium | create index {i:1} | 39.4 ms | 44.6 ms | 1.13× |
| medium | find_one by {i:1} (p50) | 86 µs | 110 µs | 1.28× |
| medium | find_one by {i:1} (p95) | 123 µs | 206 µs | 1.67× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 292 µs | 420 µs | 1.44× |
| medium | sort i:-1 limit 100 (p50) | 368 µs | 414 µs | 1.13× |
| medium | count {i:>=half} (p50) | 523 µs | 3.7 ms | 7.14× |
| medium | distinct g (p50) | 8.4 ms | 14.4 ms | 1.71× |
| medium | $group 100 buckets (p50) | 9.4 ms | 18.0 ms | 1.91× |
| medium | $match+$count over a scan (p50) | 478 µs | 3.9 ms | 8.11× |
| medium | insert_one (p50) | 99 µs | 101 µs | 1.02× |
| medium | update_one by _id (p50) | 89 µs | 112 µs | 1.26× |
| medium | delete_one by _id (p50) | 86 µs | 107 µs | 1.24× |
| medium | update_many 10% of docs (p50) | 22.8 ms | 45.9 ms | 2.01× |
| medium | create index {g:1} | 34.4 ms | 48.3 ms | 1.40× |
| medium | delete_many 10% of docs | 20.6 ms | 43.3 ms | 2.10× |
| medium | $lookup+$count orders→users (p50) | 25.8 ms | 49.9 ms | 1.93× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.5 ms | 14.9 ms | 1.19× |
| medium | sort s:-1 limit 100 (p50) | 11.8 ms | 14.4 ms | 1.22× |
| medium | sort s:1 no limit (p50) | 95.9 ms | 114.3 ms | 1.19× |
| medium | dropDatabase | 199 µs | 582 µs | 2.93× |
| huge | bulk insert | 239k docs/s | 219k docs/s | 0.92× |
| huge | create index {i:1} | 416.1 ms | 464.8 ms | 1.12× |
| huge | find_one by {i:1} (p50) | 56 µs | 165 µs | 2.95× |
| huge | find_one by {i:1} (p95) | 92 µs | 253 µs | 2.75× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 262 µs | 419 µs | 1.60× |
| huge | sort i:-1 limit 100 (p50) | 227 µs | 542 µs | 2.38× |
| huge | count {i:>=half} (p50) | 4.6 ms | 36.1 ms | 7.91× |
| huge | distinct g (p50) | 73.8 ms | 149.8 ms | 2.03× |
| huge | $group 100 buckets (p50) | 82.9 ms | 162.4 ms | 1.96× |
| huge | $match+$count over a scan (p50) | 4.8 ms | 34.7 ms | 7.20× |
| huge | insert_one (p50) | 76 µs | 89 µs | 1.17× |
| huge | update_one by _id (p50) | 54 µs | 104 µs | 1.93× |
| huge | delete_one by _id (p50) | 51 µs | 102 µs | 2.02× |
| huge | update_many 10% of docs (p50) | 244.8 ms | 427.3 ms | 1.75× |
| huge | create index {g:1} | 481.4 ms | 528.6 ms | 1.10× |
| huge | delete_many 10% of docs | 331.4 ms | 415.6 ms | 1.25× |
| huge | $lookup+$count orders→users (p50) | 238.4 ms | 590.4 ms | 2.48× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 12.4 ms | 17.0 ms | 1.37× |
| huge | sort s:-1 limit 100 (p50) | 111.4 ms | 150.3 ms | 1.35× |
| huge | sort s:1 no limit (p50) | 977.9 ms | 1.21 s | 1.24× |
| huge | forkDatabase 500k (O(1) COW) | 66 µs | 942.5 ms | 14192.67× |
| huge | dropDatabase | 162 µs | 370 µs | 2.29× |
