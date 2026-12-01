<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 187k docs/s | 155k docs/s | 0.83× |
| small | create index {i:1} | 823 µs | 2.9 ms | 3.57× |
| small | find_one by {i:1} (p50) | 53 µs | 113 µs | 2.12× |
| small | find_one by {i:1} (p95) | 94 µs | 204 µs | 2.16× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 276 µs | 449 µs | 1.63× |
| small | sort i:-1 limit 100 (p50) | 218 µs | 499 µs | 2.29× |
| small | count {i:>=half} (p50) | 57 µs | 324 µs | 5.71× |
| small | distinct g (p50) | 253 µs | 385 µs | 1.53× |
| small | $group 100 buckets (p50) | 472 µs | 813 µs | 1.72× |
| small | $match+$count over a scan (p50) | 60 µs | 351 µs | 5.81× |
| small | insert_one (p50) | 57 µs | 79 µs | 1.38× |
| small | update_one by _id (p50) | 53 µs | 103 µs | 1.95× |
| small | delete_one by _id (p50) | 51 µs | 100 µs | 1.95× |
| small | update_many 10% of docs (p50) | 624 µs | 1.1 ms | 1.77× |
| small | create index {g:1} | 1.1 ms | 3.2 ms | 2.94× |
| small | delete_many 10% of docs | 501 µs | 1.3 ms | 2.68× |
| small | $lookup+$count orders→users (p50) | 510 µs | 1.3 ms | 2.49× |
| small | project {g,s} i:>=half limit 10000 (p50) | 611 µs | 831 µs | 1.36× |
| small | sort s:-1 limit 100 (p50) | 649 µs | 777 µs | 1.20× |
| small | sort s:1 no limit (p50) | 2.0 ms | 2.4 ms | 1.17× |
| small | dropDatabase | 125 µs | 782 µs | 6.27× |
| medium | bulk insert | 230k docs/s | 222k docs/s | 0.96× |
| medium | create index {i:1} | 37.5 ms | 44.0 ms | 1.17× |
| medium | find_one by {i:1} (p50) | 52 µs | 118 µs | 2.26× |
| medium | find_one by {i:1} (p95) | 101 µs | 204 µs | 2.02× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 277 µs | 396 µs | 1.43× |
| medium | sort i:-1 limit 100 (p50) | 226 µs | 411 µs | 1.82× |
| medium | count {i:>=half} (p50) | 580 µs | 3.6 ms | 6.25× |
| medium | distinct g (p50) | 7.8 ms | 14.5 ms | 1.85× |
| medium | $group 100 buckets (p50) | 9.8 ms | 16.3 ms | 1.65× |
| medium | $match+$count over a scan (p50) | 511 µs | 3.8 ms | 7.51× |
| medium | insert_one (p50) | 73 µs | 100 µs | 1.36× |
| medium | update_one by _id (p50) | 91 µs | 103 µs | 1.13× |
| medium | delete_one by _id (p50) | 60 µs | 105 µs | 1.74× |
| medium | update_many 10% of docs (p50) | 22.7 ms | 42.1 ms | 1.85× |
| medium | create index {g:1} | 31.9 ms | 50.2 ms | 1.57× |
| medium | delete_many 10% of docs | 25.1 ms | 37.7 ms | 1.50× |
| medium | $lookup+$count orders→users (p50) | 24.7 ms | 48.7 ms | 1.97× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.2 ms | 13.3 ms | 1.10× |
| medium | sort s:-1 limit 100 (p50) | 11.5 ms | 13.6 ms | 1.18× |
| medium | sort s:1 no limit (p50) | 92.6 ms | 118.3 ms | 1.28× |
| medium | dropDatabase | 192 µs | 424 µs | 2.21× |
| huge | bulk insert | 231k docs/s | 217k docs/s | 0.94× |
| huge | create index {i:1} | 449.0 ms | 465.1 ms | 1.04× |
| huge | find_one by {i:1} (p50) | 65 µs | 176 µs | 2.71× |
| huge | find_one by {i:1} (p95) | 117 µs | 278 µs | 2.39× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 254 µs | 392 µs | 1.54× |
| huge | sort i:-1 limit 100 (p50) | 225 µs | 368 µs | 1.64× |
| huge | count {i:>=half} (p50) | 5.6 ms | 35.8 ms | 6.43× |
| huge | distinct g (p50) | 75.5 ms | 149.3 ms | 1.98× |
| huge | $group 100 buckets (p50) | 99.4 ms | 166.5 ms | 1.67× |
| huge | $match+$count over a scan (p50) | 4.6 ms | 34.2 ms | 7.47× |
| huge | insert_one (p50) | 55 µs | 99 µs | 1.80× |
| huge | update_one by _id (p50) | 53 µs | 103 µs | 1.93× |
| huge | delete_one by _id (p50) | 57 µs | 98 µs | 1.74× |
| huge | update_many 10% of docs (p50) | 246.8 ms | 429.2 ms | 1.74× |
| huge | create index {g:1} | 425.5 ms | 548.0 ms | 1.29× |
| huge | delete_many 10% of docs | 295.8 ms | 412.8 ms | 1.40× |
| huge | $lookup+$count orders→users (p50) | 233.6 ms | 516.3 ms | 2.21× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 13.6 ms | 13.3 ms | 0.98× |
| huge | sort s:-1 limit 100 (p50) | 112.4 ms | 170.5 ms | 1.52× |
| huge | sort s:1 no limit (p50) | 996.4 ms | 1.18 s | 1.18× |
| huge | forkDatabase 500k (O(1) COW) | 197 µs | 952.3 ms | 4845.10× |
| huge | dropDatabase | 109 µs | 274 µs | 2.50× |
