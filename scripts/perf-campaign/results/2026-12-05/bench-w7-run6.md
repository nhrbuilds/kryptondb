<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 128k docs/s | 37k docs/s | 3.43× |
| small | create index {i:1} | 1.1 ms | 24.6 ms | 23.14× |
| small | find_one by {i:1} (p50) | 109 µs | 160 µs | 1.47× |
| small | find_one by {i:1} (p95) | 215 µs | 375 µs | 1.74× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 705 µs | 1.0 ms | 1.47× |
| small | sort i:-1 limit 100 (p50) | 744 µs | 882 µs | 1.19× |
| small | count {i:>=half} (p50) | 158 µs | 676 µs | 4.28× |
| small | distinct g (p50) | 420 µs | 1.1 ms | 2.66× |
| small | $group 100 buckets (p50) | 1.1 ms | 2.1 ms | 1.87× |
| small | $match+$count over a scan (p50) | 141 µs | 626 µs | 4.44× |
| small | insert_one (p50) | 131 µs | 181 µs | 1.39× |
| small | update_one by _id (p50) | 120 µs | 188 µs | 1.56× |
| small | delete_one by _id (p50) | 95 µs | 192 µs | 2.02× |
| small | update_many 10% of docs (p50) | 622 µs | 2.9 ms | 4.72× |
| small | create index {g:1} | 3.2 ms | 23.6 ms | 7.37× |
| small | delete_many 10% of docs | 938 µs | 3.8 ms | 4.09× |
| small | $lookup+$count orders→users (p50) | 761 µs | 3.1 ms | 4.03× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.3 ms | 1.8 ms | 1.42× |
| small | sort s:-1 limit 100 (p50) | 1.5 ms | 2.2 ms | 1.48× |
| small | sort s:1 no limit (p50) | 4.8 ms | 6.5 ms | 1.35× |
| small | dropDatabase | 129 µs | 607 µs | 4.70× |
| medium | bulk insert | 111k docs/s | 101k docs/s | 1.10× |
| medium | create index {i:1} | 64.8 ms | 145.0 ms | 2.24× |
| medium | find_one by {i:1} (p50) | 163 µs | 183 µs | 1.12× |
| medium | find_one by {i:1} (p95) | 284 µs | 444 µs | 1.56× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 1.1 ms | 1.5 ms | 1.34× |
| medium | sort i:-1 limit 100 (p50) | 906 µs | 1.1 ms | 1.17× |
| medium | count {i:>=half} (p50) | 1.7 ms | 11.4 ms | 6.79× |
| medium | distinct g (p50) | 15.2 ms | 43.5 ms | 2.86× |
| medium | $group 100 buckets (p50) | 23.3 ms | 54.7 ms | 2.35× |
| medium | $match+$count over a scan (p50) | 1.8 ms | 10.9 ms | 5.98× |
| medium | insert_one (p50) | 148 µs | 147 µs | 1.00× |
| medium | update_one by _id (p50) | 143 µs | 150 µs | 1.04× |
| medium | delete_one by _id (p50) | 146 µs | 225 µs | 1.54× |
| medium | update_many 10% of docs (p50) | 33.8 ms | 109.4 ms | 3.24× |
| medium | create index {g:1} | 65.8 ms | 131.4 ms | 2.00× |
| medium | delete_many 10% of docs | 43.6 ms | 78.6 ms | 1.80× |
| medium | $lookup+$count orders→users (p50) | 58.2 ms | 114.8 ms | 1.97× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 36.1 ms | 34.4 ms | 0.95× |
| medium | sort s:-1 limit 100 (p50) | 30.3 ms | 37.0 ms | 1.22× |
| medium | sort s:1 no limit (p50) | 261.1 ms | 334.6 ms | 1.28× |
| medium | dropDatabase | 207 µs | 575 µs | 2.78× |
| huge | bulk insert | 131k docs/s | 44k docs/s | 2.95× |
| huge | create index {i:1} | 660.0 ms | 12.14 s | 18.39× |
| huge | find_one by {i:1} (p50) | 118 µs | 294 µs | 2.49× |
| huge | find_one by {i:1} (p95) | 202 µs | 670 µs | 3.32× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 534 µs | 870 µs | 1.63× |
| huge | sort i:-1 limit 100 (p50) | 507 µs | 1.4 ms | 2.82× |
| huge | count {i:>=half} (p50) | 10.8 ms | 94.8 ms | 8.79× |
| huge | distinct g (p50) | 133.9 ms | 402.8 ms | 3.01× |
| huge | $group 100 buckets (p50) | 242.1 ms | 473.1 ms | 1.95× |
| huge | $match+$count over a scan (p50) | 10.1 ms | 96.6 ms | 9.59× |
| huge | insert_one (p50) | 102 µs | 161 µs | 1.57× |
| huge | update_one by _id (p50) | 97 µs | 159 µs | 1.64× |
| huge | delete_one by _id (p50) | 84 µs | 153 µs | 1.81× |
| huge | update_many 10% of docs (p50) | 308.8 ms | 1.12 s | 3.62× |
| huge | create index {g:1} | 677.1 ms | 1.53 s | 2.25× |
| huge | delete_many 10% of docs | 455.3 ms | 923.8 ms | 2.03× |
| huge | $lookup+$count orders→users (p50) | 384.8 ms | 1.37 s | 3.56× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 28.3 ms | 32.6 ms | 1.15× |
| huge | sort s:-1 limit 100 (p50) | 272.7 ms | 332.6 ms | 1.22× |
| huge | sort s:1 no limit (p50) | 2.58 s | 3.49 s | 1.35× |
| huge | forkDatabase 500k (O(1) COW) | 139 µs | 2.17 s | 15627.42× |
| huge | dropDatabase | 107 µs | 511 µs | 4.79× |
