<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 146k docs/s | 137k docs/s | 0.94× |
| small | create index {i:1} | 1.2 ms | 3.1 ms | 2.61× |
| small | find_one by {i:1} (p50) | 61 µs | 110 µs | 1.81× |
| small | find_one by {i:1} (p95) | 99 µs | 208 µs | 2.11× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 261 µs | 396 µs | 1.52× |
| small | sort i:-1 limit 100 (p50) | 227 µs | 462 µs | 2.03× |
| small | count {i:>=half} (p50) | 59 µs | 323 µs | 5.46× |
| small | distinct g (p50) | 270 µs | 451 µs | 1.67× |
| small | $group 100 buckets (p50) | 456 µs | 760 µs | 1.67× |
| small | $match+$count over a scan (p50) | 71 µs | 305 µs | 4.27× |
| small | insert_one (p50) | 55 µs | 104 µs | 1.90× |
| small | update_one by _id (p50) | 53 µs | 103 µs | 1.93× |
| small | delete_one by _id (p50) | 51 µs | 91 µs | 1.80× |
| small | update_many 10% of docs (p50) | 914 µs | 1.2 ms | 1.30× |
| small | create index {g:1} | 935 µs | 3.2 ms | 3.40× |
| small | delete_many 10% of docs | 511 µs | 1.2 ms | 2.40× |
| small | $lookup+$count orders→users (p50) | 432 µs | 1.6 ms | 3.79× |
| small | project {g,s} i:>=half limit 10000 (p50) | 647 µs | 772 µs | 1.19× |
| small | sort s:-1 limit 100 (p50) | 603 µs | 868 µs | 1.44× |
| small | sort s:1 no limit (p50) | 1.9 ms | 2.4 ms | 1.25× |
| small | dropDatabase | 129 µs | 517 µs | 4.01× |
| medium | bulk insert | 226k docs/s | 94k docs/s | 0.41× |
| medium | create index {i:1} | 38.6 ms | 107.5 ms | 2.78× |
| medium | find_one by {i:1} (p50) | 51 µs | 211 µs | 4.12× |
| medium | find_one by {i:1} (p95) | 83 µs | 1.4 ms | 16.90× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 262 µs | 817 µs | 3.12× |
| medium | sort i:-1 limit 100 (p50) | 222 µs | 708 µs | 3.20× |
| medium | count {i:>=half} (p50) | 487 µs | 10.0 ms | 20.52× |
| medium | distinct g (p50) | 7.9 ms | 35.2 ms | 4.45× |
| medium | $group 100 buckets (p50) | 9.0 ms | 43.8 ms | 4.87× |
| medium | $match+$count over a scan (p50) | 785 µs | 10.6 ms | 13.51× |
| medium | insert_one (p50) | 56 µs | 182 µs | 3.23× |
| medium | update_one by _id (p50) | 54 µs | 229 µs | 4.27× |
| medium | delete_one by _id (p50) | 52 µs | 226 µs | 4.36× |
| medium | update_many 10% of docs (p50) | 22.0 ms | 119.6 ms | 5.45× |
| medium | create index {g:1} | 32.3 ms | 72.6 ms | 2.25× |
| medium | delete_many 10% of docs | 23.9 ms | 91.5 ms | 3.83× |
| medium | $lookup+$count orders→users (p50) | 26.1 ms | 123.4 ms | 4.73× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 13.6 ms | 38.6 ms | 2.84× |
| medium | sort s:-1 limit 100 (p50) | 13.5 ms | 31.2 ms | 2.31× |
| medium | sort s:1 no limit (p50) | 95.8 ms | 277.3 ms | 2.89× |
| medium | dropDatabase | 1.5 ms | 805 µs | 0.52× |
| huge | bulk insert | 109k docs/s | 221k docs/s | 2.02× |
| huge | create index {i:1} | 459.4 ms | 569.4 ms | 1.24× |
| huge | find_one by {i:1} (p50) | 110 µs | 166 µs | 1.51× |
| huge | find_one by {i:1} (p95) | 160 µs | 310 µs | 1.94× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 493 µs | 405 µs | 0.82× |
| huge | sort i:-1 limit 100 (p50) | 468 µs | 423 µs | 0.90× |
| huge | count {i:>=half} (p50) | 4.5 ms | 34.3 ms | 7.57× |
| huge | distinct g (p50) | 77.4 ms | 157.0 ms | 2.03× |
| huge | $group 100 buckets (p50) | 86.3 ms | 157.3 ms | 1.82× |
| huge | $match+$count over a scan (p50) | 4.3 ms | 34.4 ms | 7.95× |
| huge | insert_one (p50) | 55 µs | 96 µs | 1.76× |
| huge | update_one by _id (p50) | 74 µs | 99 µs | 1.33× |
| huge | delete_one by _id (p50) | 57 µs | 128 µs | 2.25× |
| huge | update_many 10% of docs (p50) | 231.8 ms | 435.6 ms | 1.88× |
| huge | create index {g:1} | 407.7 ms | 553.4 ms | 1.36× |
| huge | delete_many 10% of docs | 290.0 ms | 449.9 ms | 1.55× |
| huge | $lookup+$count orders→users (p50) | 221.4 ms | 512.3 ms | 2.31× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 12.5 ms | 13.8 ms | 1.10× |
| huge | sort s:-1 limit 100 (p50) | 116.5 ms | 139.7 ms | 1.20× |
| huge | sort s:1 no limit (p50) | 1.01 s | 1.27 s | 1.25× |
| huge | forkDatabase 500k (O(1) COW) | 118 µs | 955.9 ms | 8093.34× |
| huge | dropDatabase | 146 µs | 393 µs | 2.69× |
