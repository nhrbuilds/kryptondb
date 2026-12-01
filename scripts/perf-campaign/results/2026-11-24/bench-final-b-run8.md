<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 171k docs/s | 141k docs/s | 0.82× |
| small | create index {i:1} | 1.3 ms | 3.3 ms | 2.47× |
| small | find_one by {i:1} (p50) | 61 µs | 111 µs | 1.83× |
| small | find_one by {i:1} (p95) | 92 µs | 193 µs | 2.09× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 443 µs | 407 µs | 0.92× |
| small | sort i:-1 limit 100 (p50) | 245 µs | 446 µs | 1.82× |
| small | count {i:>=half} (p50) | 92 µs | 291 µs | 3.17× |
| small | distinct g (p50) | 243 µs | 454 µs | 1.87× |
| small | $group 100 buckets (p50) | 486 µs | 830 µs | 1.71× |
| small | $match+$count over a scan (p50) | 60 µs | 334 µs | 5.59× |
| small | insert_one (p50) | 55 µs | 98 µs | 1.77× |
| small | update_one by _id (p50) | 54 µs | 88 µs | 1.63× |
| small | delete_one by _id (p50) | 49 µs | 102 µs | 2.06× |
| small | update_many 10% of docs (p50) | 602 µs | 888 µs | 1.48× |
| small | create index {g:1} | 833 µs | 3.0 ms | 3.56× |
| small | delete_many 10% of docs | 531 µs | 1.3 ms | 2.35× |
| small | $lookup+$count orders→users (p50) | 704 µs | 1.5 ms | 2.18× |
| small | project {g,s} i:>=half limit 10000 (p50) | 680 µs | 775 µs | 1.14× |
| small | sort s:-1 limit 100 (p50) | 621 µs | 898 µs | 1.45× |
| small | sort s:1 no limit (p50) | 2.0 ms | 2.3 ms | 1.13× |
| small | dropDatabase | 198 µs | 406 µs | 2.05× |
| medium | bulk insert | 213k docs/s | 202k docs/s | 0.95× |
| medium | create index {i:1} | 39.8 ms | 45.9 ms | 1.15× |
| medium | find_one by {i:1} (p50) | 53 µs | 115 µs | 2.16× |
| medium | find_one by {i:1} (p95) | 85 µs | 192 µs | 2.26× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 273 µs | 460 µs | 1.69× |
| medium | sort i:-1 limit 100 (p50) | 326 µs | 458 µs | 1.40× |
| medium | count {i:>=half} (p50) | 665 µs | 4.5 ms | 6.78× |
| medium | distinct g (p50) | 8.2 ms | 14.9 ms | 1.82× |
| medium | $group 100 buckets (p50) | 9.2 ms | 16.1 ms | 1.75× |
| medium | $match+$count over a scan (p50) | 486 µs | 3.9 ms | 7.99× |
| medium | insert_one (p50) | 54 µs | 96 µs | 1.78× |
| medium | update_one by _id (p50) | 52 µs | 88 µs | 1.68× |
| medium | delete_one by _id (p50) | 56 µs | 100 µs | 1.76× |
| medium | update_many 10% of docs (p50) | 21.8 ms | 41.1 ms | 1.89× |
| medium | create index {g:1} | 33.0 ms | 54.2 ms | 1.64× |
| medium | delete_many 10% of docs | 22.7 ms | 41.1 ms | 1.81× |
| medium | $lookup+$count orders→users (p50) | 24.5 ms | 48.4 ms | 1.97× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.3 ms | 13.3 ms | 1.08× |
| medium | sort s:-1 limit 100 (p50) | 13.0 ms | 13.8 ms | 1.06× |
| medium | sort s:1 no limit (p50) | 105.6 ms | 126.3 ms | 1.20× |
| medium | dropDatabase | 132 µs | 463 µs | 3.50× |
| huge | bulk insert | 240k docs/s | 189k docs/s | 0.79× |
| huge | create index {i:1} | 413.9 ms | 736.2 ms | 1.78× |
| huge | find_one by {i:1} (p50) | 49 µs | 204 µs | 4.13× |
| huge | find_one by {i:1} (p95) | 92 µs | 555 µs | 6.01× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 251 µs | 633 µs | 2.52× |
| huge | sort i:-1 limit 100 (p50) | 225 µs | 678 µs | 3.02× |
| huge | count {i:>=half} (p50) | 4.7 ms | 43.4 ms | 9.21× |
| huge | distinct g (p50) | 70.1 ms | 158.5 ms | 2.26× |
| huge | $group 100 buckets (p50) | 82.3 ms | 162.9 ms | 1.98× |
| huge | $match+$count over a scan (p50) | 4.4 ms | 34.0 ms | 7.77× |
| huge | insert_one (p50) | 55 µs | 95 µs | 1.72× |
| huge | update_one by _id (p50) | 56 µs | 102 µs | 1.80× |
| huge | delete_one by _id (p50) | 50 µs | 98 µs | 1.94× |
| huge | update_many 10% of docs (p50) | 226.5 ms | 439.0 ms | 1.94× |
| huge | create index {g:1} | 402.5 ms | 530.8 ms | 1.32× |
| huge | delete_many 10% of docs | 311.8 ms | 413.4 ms | 1.33× |
| huge | $lookup+$count orders→users (p50) | 235.8 ms | 499.4 ms | 2.12× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 13.2 ms | 13.8 ms | 1.05× |
| huge | sort s:-1 limit 100 (p50) | 114.5 ms | 147.7 ms | 1.29× |
| huge | sort s:1 no limit (p50) | 975.0 ms | 1.23 s | 1.26× |
| huge | forkDatabase 500k (O(1) COW) | 80 µs | 1.12 s | 14052.80× |
| huge | dropDatabase | 130 µs | 315 µs | 2.43× |
