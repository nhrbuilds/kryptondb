<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (mongod ÷ kryptondb) |
|---:|---|---:|---:|---:|
| small | bulk insert | 75k docs/s | 66k docs/s | 0.89× |
| small | create index {i:1} | 2.6 ms | 7.7 ms | 3.00× |
| small | find_one by {i:1} (p50) | 116 µs | 176 µs | 1.51× |
| small | find_one by {i:1} (p95) | 208 µs | 324 µs | 1.56× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 593 µs | 1.1 ms | 1.89× |
| small | sort i:-1 limit 100 (p50) | 537 µs | 1.1 ms | 1.96× |
| small | count {i:>=half} (p50) | 106 µs | 838 µs | 7.93× |
| small | distinct g (p50) | 481 µs | 1.1 ms | 2.20× |
| small | $group 100 buckets (p50) | 820 µs | 1.8 ms | 2.23× |
| small | $match+$count over a scan (p50) | 101 µs | 455 µs | 4.52× |
| small | insert_one (p50) | 106 µs | 113 µs | 1.06× |
| small | update_one by _id (p50) | 103 µs | 124 µs | 1.21× |
| small | delete_one by _id (p50) | 110 µs | 120 µs | 1.10× |
| small | update_many 10% of docs (p50) | 1.6 ms | 1.9 ms | 1.19× |
| small | create index {g:1} | 2.0 ms | 6.7 ms | 3.39× |
| small | delete_many 10% of docs | 835 µs | 2.5 ms | 2.94× |
| small | $lookup+$count orders→users (p50) | 964 µs | 2.6 ms | 2.70× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.5 ms | 1.4 ms | 0.92× |
| small | sort s:-1 limit 100 (p50) | 1.3 ms | 1.6 ms | 1.24× |
| small | sort s:1 no limit (p50) | 4.4 ms | 5.1 ms | 1.16× |
| small | dropDatabase | 247 µs | 664 µs | 2.69× |
| medium | bulk insert | 118k docs/s | 135k docs/s | 1.14× |
| medium | create index {i:1} | 89.5 ms | 104.4 ms | 1.17× |
| medium | find_one by {i:1} (p50) | 99 µs | 146 µs | 1.48× |
| medium | find_one by {i:1} (p95) | 136 µs | 251 µs | 1.84× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 525 µs | 707 µs | 1.35× |
| medium | sort i:-1 limit 100 (p50) | 478 µs | 848 µs | 1.78× |
| medium | count {i:>=half} (p50) | 823 µs | 8.2 ms | 9.93× |
| medium | distinct g (p50) | 16.7 ms | 35.0 ms | 2.09× |
| medium | $group 100 buckets (p50) | 18.2 ms | 41.9 ms | 2.30× |
| medium | $match+$count over a scan (p50) | 899 µs | 8.1 ms | 9.03× |
| medium | insert_one (p50) | 106 µs | 110 µs | 1.04× |
| medium | update_one by _id (p50) | 94 µs | 114 µs | 1.22× |
| medium | delete_one by _id (p50) | 93 µs | 112 µs | 1.20× |
| medium | update_many 10% of docs (p50) | 53.9 ms | 90.7 ms | 1.68× |
| medium | create index {g:1} | 74.6 ms | 105.1 ms | 1.41× |
| medium | delete_many 10% of docs | 37.7 ms | 66.4 ms | 1.76× |
| medium | $lookup+$count orders→users (p50) | 40.7 ms | 102.2 ms | 2.51× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 29.3 ms | 32.0 ms | 1.09× |
| medium | sort s:-1 limit 100 (p50) | 26.7 ms | 30.5 ms | 1.14× |
| medium | sort s:1 no limit (p50) | 216.9 ms | 290.6 ms | 1.34× |
| medium | dropDatabase | 196 µs | 1.0 ms | 5.25× |
| huge | bulk insert | 113k docs/s | 42k docs/s | 0.38× |
| huge | create index {i:1} | 1.04 s | 1.37 s | 1.32× |
| huge | find_one by {i:1} (p50) | 126 µs | 279 µs | 2.21× |
| huge | find_one by {i:1} (p95) | 255 µs | 559 µs | 2.20× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 709 µs | 958 µs | 1.35× |
| huge | sort i:-1 limit 100 (p50) | 585 µs | 849 µs | 1.45× |
| huge | count {i:>=half} (p50) | 9.3 ms | 82.4 ms | 8.84× |
| huge | distinct g (p50) | 179.1 ms | 354.3 ms | 1.98× |
| huge | $group 100 buckets (p50) | 267.8 ms | 438.5 ms | 1.64× |
| huge | $match+$count over a scan (p50) | 37.4 ms | 77.5 ms | 2.07× |
| huge | insert_one (p50) | 360 µs | 112 µs | 0.31× |
| huge | update_one by _id (p50) | 348 µs | 118 µs | 0.34× |
| huge | delete_one by _id (p50) | 241 µs | 122 µs | 0.51× |
| huge | update_many 10% of docs (p50) | 839.3 ms | 951.0 ms | 1.13× |
| huge | create index {g:1} | 887.8 ms | 1.24 s | 1.39× |
| huge | delete_many 10% of docs | 482.6 ms | 799.1 ms | 1.66× |
| huge | $lookup+$count orders→users (p50) | 327.9 ms | 1.11 s | 3.38× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 30.2 ms | 34.2 ms | 1.13× |
| huge | sort s:-1 limit 100 (p50) | 313.9 ms | 278.5 ms | 0.89× |
| huge | sort s:1 no limit (p50) | 2.66 s | 3.31 s | 1.24× |
| huge | forkDatabase 500k (O(1) COW) | 186 µs | 2.12 s | 11434.49× |
| huge | dropDatabase | 140 µs | 640 µs | 4.57× |
