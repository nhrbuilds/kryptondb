<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 122k docs/s | 37k docs/s | 3.28× |
| small | create index {i:1} | 1.2 ms | 23.7 ms | 19.52× |
| small | find_one by {i:1} (p50) | 113 µs | 150 µs | 1.33× |
| small | find_one by {i:1} (p95) | 232 µs | 369 µs | 1.60× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 720 µs | 763 µs | 1.06× |
| small | sort i:-1 limit 100 (p50) | 713 µs | 770 µs | 1.08× |
| small | count {i:>=half} (p50) | 291 µs | 426 µs | 1.47× |
| small | distinct g (p50) | 810 µs | 883 µs | 1.09× |
| small | $group 100 buckets (p50) | 1.8 ms | 2.0 ms | 1.12× |
| small | $match+$count over a scan (p50) | 240 µs | 462 µs | 1.93× |
| small | insert_one (p50) | 215 µs | 150 µs | 0.70× |
| small | update_one by _id (p50) | 191 µs | 177 µs | 0.93× |
| small | delete_one by _id (p50) | 157 µs | 126 µs | 0.80× |
| small | update_many 10% of docs (p50) | 1.6 ms | 2.9 ms | 1.82× |
| small | create index {g:1} | 1.9 ms | 23.2 ms | 12.44× |
| small | delete_many 10% of docs | 963 µs | 4.4 ms | 4.55× |
| small | $lookup+$count orders→users (p50) | 1.2 ms | 2.9 ms | 2.42× |
| small | project {g,s} i:>=half limit 10000 (p50) | 2.5 ms | 2.0 ms | 0.78× |
| small | sort s:-1 limit 100 (p50) | 2.7 ms | 2.0 ms | 0.73× |
| small | sort s:1 no limit (p50) | 5.8 ms | 6.9 ms | 1.20× |
| small | dropDatabase | 154 µs | 587 µs | 3.81× |
| medium | bulk insert | 108k docs/s | 101k docs/s | 1.07× |
| medium | create index {i:1} | 77.3 ms | 136.5 ms | 1.77× |
| medium | find_one by {i:1} (p50) | 128 µs | 160 µs | 1.25× |
| medium | find_one by {i:1} (p95) | 239 µs | 535 µs | 2.24× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 651 µs | 732 µs | 1.12× |
| medium | sort i:-1 limit 100 (p50) | 627 µs | 914 µs | 1.46× |
| medium | count {i:>=half} (p50) | 895 µs | 8.1 ms | 9.06× |
| medium | distinct g (p50) | 12.4 ms | 34.5 ms | 2.78× |
| medium | $group 100 buckets (p50) | 23.8 ms | 43.9 ms | 1.84× |
| medium | $match+$count over a scan (p50) | 1.2 ms | 8.6 ms | 7.39× |
| medium | insert_one (p50) | 101 µs | 127 µs | 1.26× |
| medium | update_one by _id (p50) | 89 µs | 154 µs | 1.72× |
| medium | delete_one by _id (p50) | 88 µs | 156 µs | 1.77× |
| medium | update_many 10% of docs (p50) | 28.3 ms | 110.1 ms | 3.89× |
| medium | create index {g:1} | 53.9 ms | 148.3 ms | 2.75× |
| medium | delete_many 10% of docs | 36.4 ms | 93.0 ms | 2.55× |
| medium | $lookup+$count orders→users (p50) | 48.5 ms | 128.8 ms | 2.66× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 28.2 ms | 32.3 ms | 1.14× |
| medium | sort s:-1 limit 100 (p50) | 26.9 ms | 33.1 ms | 1.23× |
| medium | sort s:1 no limit (p50) | 265.7 ms | 327.2 ms | 1.23× |
| medium | dropDatabase | 226 µs | 643 µs | 2.85× |
| huge | bulk insert | 129k docs/s | 110k docs/s | 1.17× |
| huge | create index {i:1} | 897.4 ms | 1.29 s | 1.44× |
| huge | find_one by {i:1} (p50) | 106 µs | 430 µs | 4.04× |
| huge | find_one by {i:1} (p95) | 196 µs | 1.2 ms | 6.05× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 539 µs | 1.2 ms | 2.20× |
| huge | sort i:-1 limit 100 (p50) | 544 µs | 775 µs | 1.43× |
| huge | count {i:>=half} (p50) | 11.1 ms | 80.5 ms | 7.23× |
| huge | distinct g (p50) | 114.0 ms | 404.1 ms | 3.54× |
| huge | $group 100 buckets (p50) | 246.5 ms | 510.8 ms | 2.07× |
| huge | $match+$count over a scan (p50) | 11.5 ms | 79.9 ms | 6.93× |
| huge | insert_one (p50) | 123 µs | 125 µs | 1.02× |
| huge | update_one by _id (p50) | 139 µs | 188 µs | 1.35× |
| huge | delete_one by _id (p50) | 139 µs | 181 µs | 1.30× |
| huge | update_many 10% of docs (p50) | 309.2 ms | 1.12 s | 3.63× |
| huge | create index {g:1} | 682.6 ms | 1.36 s | 1.99× |
| huge | delete_many 10% of docs | 443.7 ms | 867.9 ms | 1.96× |
| huge | $lookup+$count orders→users (p50) | 393.8 ms | 1.37 s | 3.49× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 31.8 ms | 35.5 ms | 1.12× |
| huge | sort s:-1 limit 100 (p50) | 242.4 ms | 310.9 ms | 1.28× |
| huge | sort s:1 no limit (p50) | 2.53 s | 3.44 s | 1.36× |
| huge | forkDatabase 500k (O(1) COW) | 103 µs | 1.84 s | 17885.32× |
| huge | dropDatabase | 108 µs | 399 µs | 3.70× |
