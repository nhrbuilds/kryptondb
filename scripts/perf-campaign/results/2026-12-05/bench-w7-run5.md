<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 93k docs/s | 33k docs/s | 2.86× |
| small | create index {i:1} | 1.8 ms | 25.1 ms | 14.20× |
| small | find_one by {i:1} (p50) | 130 µs | 186 µs | 1.43× |
| small | find_one by {i:1} (p95) | 261 µs | 432 µs | 1.65× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 716 µs | 865 µs | 1.21× |
| small | sort i:-1 limit 100 (p50) | 803 µs | 944 µs | 1.18× |
| small | count {i:>=half} (p50) | 197 µs | 555 µs | 2.81× |
| small | distinct g (p50) | 431 µs | 1.3 ms | 2.95× |
| small | $group 100 buckets (p50) | 1.2 ms | 2.5 ms | 2.00× |
| small | $match+$count over a scan (p50) | 166 µs | 597 µs | 3.61× |
| small | insert_one (p50) | 148 µs | 156 µs | 1.06× |
| small | update_one by _id (p50) | 110 µs | 136 µs | 1.24× |
| small | delete_one by _id (p50) | 103 µs | 187 µs | 1.81× |
| small | update_many 10% of docs (p50) | 884 µs | 2.4 ms | 2.76× |
| small | create index {g:1} | 936 µs | 24.0 ms | 25.65× |
| small | delete_many 10% of docs | 580 µs | 3.1 ms | 5.28× |
| small | $lookup+$count orders→users (p50) | 723 µs | 3.6 ms | 4.92× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.6 ms | 1.7 ms | 1.04× |
| small | sort s:-1 limit 100 (p50) | 1.4 ms | 1.9 ms | 1.33× |
| small | sort s:1 no limit (p50) | 5.4 ms | 5.5 ms | 1.03× |
| small | dropDatabase | 177 µs | 459 µs | 2.59× |
| medium | bulk insert | 126k docs/s | 107k docs/s | 1.18× |
| medium | create index {i:1} | 58.1 ms | 125.4 ms | 2.16× |
| medium | find_one by {i:1} (p50) | 113 µs | 261 µs | 2.32× |
| medium | find_one by {i:1} (p95) | 209 µs | 621 µs | 2.97× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 699 µs | 1.5 ms | 2.12× |
| medium | sort i:-1 limit 100 (p50) | 584 µs | 1.3 ms | 2.15× |
| medium | count {i:>=half} (p50) | 972 µs | 9.6 ms | 9.87× |
| medium | distinct g (p50) | 12.3 ms | 39.2 ms | 3.19× |
| medium | $group 100 buckets (p50) | 24.7 ms | 50.0 ms | 2.02× |
| medium | $match+$count over a scan (p50) | 1.3 ms | 8.4 ms | 6.41× |
| medium | insert_one (p50) | 129 µs | 145 µs | 1.12× |
| medium | update_one by _id (p50) | 143 µs | 154 µs | 1.08× |
| medium | delete_one by _id (p50) | 121 µs | 138 µs | 1.15× |
| medium | update_many 10% of docs (p50) | 30.2 ms | 99.4 ms | 3.29× |
| medium | create index {g:1} | 59.4 ms | 160.8 ms | 2.71× |
| medium | delete_many 10% of docs | 41.3 ms | 117.6 ms | 2.85× |
| medium | $lookup+$count orders→users (p50) | 43.4 ms | 140.6 ms | 3.24× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 31.1 ms | 37.4 ms | 1.20× |
| medium | sort s:-1 limit 100 (p50) | 26.0 ms | 36.6 ms | 1.41× |
| medium | sort s:1 no limit (p50) | 257.2 ms | 355.7 ms | 1.38× |
| medium | dropDatabase | 454 µs | 1.1 ms | 2.51× |
| huge | bulk insert | 129k docs/s | 102k docs/s | 1.26× |
| huge | create index {i:1} | 776.4 ms | 1.27 s | 1.63× |
| huge | find_one by {i:1} (p50) | 198 µs | 278 µs | 1.40× |
| huge | find_one by {i:1} (p95) | 449 µs | 647 µs | 1.44× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 870 µs | 1.1 ms | 1.23× |
| huge | sort i:-1 limit 100 (p50) | 695 µs | 1.2 ms | 1.74× |
| huge | count {i:>=half} (p50) | 13.3 ms | 101.8 ms | 7.63× |
| huge | distinct g (p50) | 144.4 ms | 400.0 ms | 2.77× |
| huge | $group 100 buckets (p50) | 248.9 ms | 477.3 ms | 1.92× |
| huge | $match+$count over a scan (p50) | 14.9 ms | 101.5 ms | 6.83× |
| huge | insert_one (p50) | 203 µs | 215 µs | 1.06× |
| huge | update_one by _id (p50) | 171 µs | 225 µs | 1.31× |
| huge | delete_one by _id (p50) | 128 µs | 142 µs | 1.11× |
| huge | update_many 10% of docs (p50) | 327.0 ms | 1.11 s | 3.39× |
| huge | create index {g:1} | 851.9 ms | 1.86 s | 2.19× |
| huge | delete_many 10% of docs | 450.1 ms | 967.7 ms | 2.15× |
| huge | $lookup+$count orders→users (p50) | 512.0 ms | 1.36 s | 2.66× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 35.4 ms | 35.1 ms | 0.99× |
| huge | sort s:-1 limit 100 (p50) | 282.3 ms | 297.1 ms | 1.05× |
| huge | sort s:1 no limit (p50) | 2.64 s | 3.47 s | 1.32× |
| huge | forkDatabase 500k (O(1) COW) | 151 µs | 1.98 s | 13151.94× |
| huge | dropDatabase | 112 µs | 418 µs | 3.74× |
