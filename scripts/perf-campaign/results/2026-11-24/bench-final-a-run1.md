<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 207k docs/s | 123k docs/s | 0.60× |
| small | create index {i:1} | 2.4 ms | 12.7 ms | 5.21× |
| small | find_one by {i:1} (p50) | 58 µs | 109 µs | 1.87× |
| small | find_one by {i:1} (p95) | 111 µs | 192 µs | 1.73× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 258 µs | 462 µs | 1.79× |
| small | sort i:-1 limit 100 (p50) | 224 µs | 419 µs | 1.87× |
| small | count {i:>=half} (p50) | 66 µs | 300 µs | 4.56× |
| small | distinct g (p50) | 282 µs | 388 µs | 1.38× |
| small | $group 100 buckets (p50) | 433 µs | 809 µs | 1.87× |
| small | $match+$count over a scan (p50) | 71 µs | 352 µs | 4.98× |
| small | insert_one (p50) | 58 µs | 98 µs | 1.68× |
| small | update_one by _id (p50) | 54 µs | 108 µs | 2.01× |
| small | delete_one by _id (p50) | 55 µs | 107 µs | 1.94× |
| small | update_many 10% of docs (p50) | 871 µs | 961 µs | 1.10× |
| small | create index {g:1} | 1.2 ms | 3.3 ms | 2.66× |
| small | delete_many 10% of docs | 573 µs | 1.4 ms | 2.43× |
| small | $lookup+$count orders→users (p50) | 668 µs | 2.0 ms | 3.00× |
| small | project {g,s} i:>=half limit 10000 (p50) | 608 µs | 816 µs | 1.34× |
| small | sort s:-1 limit 100 (p50) | 652 µs | 857 µs | 1.31× |
| small | sort s:1 no limit (p50) | 2.6 ms | 2.6 ms | 1.00× |
| small | dropDatabase | 97 µs | 532 µs | 5.50× |
| medium | bulk insert | 160k docs/s | 203k docs/s | 1.27× |
| medium | create index {i:1} | 43.9 ms | 49.9 ms | 1.14× |
| medium | find_one by {i:1} (p50) | 98 µs | 115 µs | 1.17× |
| medium | find_one by {i:1} (p95) | 145 µs | 225 µs | 1.56× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 482 µs | 388 µs | 0.80× |
| medium | sort i:-1 limit 100 (p50) | 371 µs | 523 µs | 1.41× |
| medium | count {i:>=half} (p50) | 549 µs | 3.7 ms | 6.81× |
| medium | distinct g (p50) | 7.5 ms | 15.7 ms | 2.09× |
| medium | $group 100 buckets (p50) | 9.2 ms | 15.8 ms | 1.71× |
| medium | $match+$count over a scan (p50) | 580 µs | 4.1 ms | 7.10× |
| medium | insert_one (p50) | 109 µs | 87 µs | 0.80× |
| medium | update_one by _id (p50) | 95 µs | 108 µs | 1.13× |
| medium | delete_one by _id (p50) | 90 µs | 92 µs | 1.02× |
| medium | update_many 10% of docs (p50) | 21.8 ms | 47.8 ms | 2.20× |
| medium | create index {g:1} | 37.5 ms | 48.6 ms | 1.30× |
| medium | delete_many 10% of docs | 25.7 ms | 44.2 ms | 1.72× |
| medium | $lookup+$count orders→users (p50) | 26.0 ms | 50.9 ms | 1.96× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.4 ms | 15.9 ms | 1.28× |
| medium | sort s:-1 limit 100 (p50) | 11.7 ms | 15.0 ms | 1.29× |
| medium | sort s:1 no limit (p50) | 110.8 ms | 111.3 ms | 1.00× |
| medium | dropDatabase | 112 µs | 639 µs | 5.73× |
| huge | bulk insert | 235k docs/s | 221k docs/s | 0.94× |
| huge | create index {i:1} | 514.8 ms | 453.2 ms | 0.88× |
| huge | find_one by {i:1} (p50) | 51 µs | 165 µs | 3.21× |
| huge | find_one by {i:1} (p95) | 182 µs | 273 µs | 1.50× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 274 µs | 399 µs | 1.46× |
| huge | sort i:-1 limit 100 (p50) | 252 µs | 408 µs | 1.62× |
| huge | count {i:>=half} (p50) | 5.0 ms | 34.2 ms | 6.83× |
| huge | distinct g (p50) | 72.5 ms | 149.3 ms | 2.06× |
| huge | $group 100 buckets (p50) | 83.6 ms | 166.9 ms | 2.00× |
| huge | $match+$count over a scan (p50) | 6.0 ms | 34.0 ms | 5.62× |
| huge | insert_one (p50) | 65 µs | 91 µs | 1.41× |
| huge | update_one by _id (p50) | 54 µs | 103 µs | 1.90× |
| huge | delete_one by _id (p50) | 52 µs | 92 µs | 1.77× |
| huge | update_many 10% of docs (p50) | 240.2 ms | 452.9 ms | 1.89× |
| huge | create index {g:1} | 505.7 ms | 555.4 ms | 1.10× |
| huge | delete_many 10% of docs | 306.5 ms | 400.8 ms | 1.31× |
| huge | $lookup+$count orders→users (p50) | 294.4 ms | 514.9 ms | 1.75× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 12.0 ms | 16.2 ms | 1.35× |
| huge | sort s:-1 limit 100 (p50) | 109.0 ms | 125.9 ms | 1.15× |
| huge | sort s:1 no limit (p50) | 978.8 ms | 1.18 s | 1.21× |
| huge | forkDatabase 500k (O(1) COW) | 127 µs | 941.8 ms | 7387.48× |
| huge | dropDatabase | 188 µs | 325 µs | 1.73× |
