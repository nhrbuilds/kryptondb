<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 90k docs/s | 32k docs/s | 2.79× |
| small | create index {i:1} | 1.4 ms | 27.6 ms | 19.54× |
| small | find_one by {i:1} (p50) | 190 µs | 216 µs | 1.13× |
| small | find_one by {i:1} (p95) | 431 µs | 511 µs | 1.18× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 1.0 ms | 1.1 ms | 1.03× |
| small | sort i:-1 limit 100 (p50) | 966 µs | 1.1 ms | 1.12× |
| small | count {i:>=half} (p50) | 248 µs | 548 µs | 2.21× |
| small | distinct g (p50) | 628 µs | 1.1 ms | 1.83× |
| small | $group 100 buckets (p50) | 1.4 ms | 2.2 ms | 1.55× |
| small | $match+$count over a scan (p50) | 165 µs | 781 µs | 4.73× |
| small | insert_one (p50) | 203 µs | 146 µs | 0.72× |
| small | update_one by _id (p50) | 186 µs | 149 µs | 0.80× |
| small | delete_one by _id (p50) | 169 µs | 142 µs | 0.84× |
| small | update_many 10% of docs (p50) | 776 µs | 2.5 ms | 3.16× |
| small | create index {g:1} | 1.2 ms | 27.1 ms | 23.54× |
| small | delete_many 10% of docs | 673 µs | 3.0 ms | 4.39× |
| small | $lookup+$count orders→users (p50) | 3.0 ms | 3.4 ms | 1.14× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.9 ms | 1.9 ms | 1.01× |
| small | sort s:-1 limit 100 (p50) | 2.0 ms | 2.2 ms | 1.14× |
| small | sort s:1 no limit (p50) | 6.8 ms | 6.8 ms | 0.99× |
| small | dropDatabase | 280 µs | 937 µs | 3.35× |
| medium | bulk insert | 118k docs/s | 53k docs/s | 2.21× |
| medium | create index {i:1} | 73.6 ms | 154.8 ms | 2.10× |
| medium | find_one by {i:1} (p50) | 157 µs | 231 µs | 1.47× |
| medium | find_one by {i:1} (p95) | 294 µs | 725 µs | 2.47× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 769 µs | 869 µs | 1.13× |
| medium | sort i:-1 limit 100 (p50) | 848 µs | 988 µs | 1.16× |
| medium | count {i:>=half} (p50) | 1.5 ms | 9.7 ms | 6.47× |
| medium | distinct g (p50) | 13.6 ms | 42.7 ms | 3.15× |
| medium | $group 100 buckets (p50) | 26.8 ms | 54.4 ms | 2.02× |
| medium | $match+$count over a scan (p50) | 1.6 ms | 11.1 ms | 6.95× |
| medium | insert_one (p50) | 141 µs | 151 µs | 1.07× |
| medium | update_one by _id (p50) | 152 µs | 196 µs | 1.29× |
| medium | delete_one by _id (p50) | 137 µs | 170 µs | 1.24× |
| medium | update_many 10% of docs (p50) | 38.2 ms | 121.3 ms | 3.18× |
| medium | create index {g:1} | 59.5 ms | 158.9 ms | 2.67× |
| medium | delete_many 10% of docs | 42.3 ms | 94.3 ms | 2.23× |
| medium | $lookup+$count orders→users (p50) | 56.6 ms | 175.8 ms | 3.10× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 30.1 ms | 40.9 ms | 1.36× |
| medium | sort s:-1 limit 100 (p50) | 27.1 ms | 45.0 ms | 1.66× |
| medium | sort s:1 no limit (p50) | 291.8 ms | 344.6 ms | 1.18× |
| medium | dropDatabase | 385 µs | 650 µs | 1.69× |
| huge | bulk insert | 115k docs/s | 87k docs/s | 1.32× |
| huge | create index {i:1} | 758.5 ms | 1.38 s | 1.83× |
| huge | find_one by {i:1} (p50) | 125 µs | 234 µs | 1.88× |
| huge | find_one by {i:1} (p95) | 224 µs | 515 µs | 2.30× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 725 µs | 779 µs | 1.08× |
| huge | sort i:-1 limit 100 (p50) | 690 µs | 836 µs | 1.21× |
| huge | count {i:>=half} (p50) | 10.7 ms | 81.6 ms | 7.63× |
| huge | distinct g (p50) | 144.2 ms | 424.3 ms | 2.94× |
| huge | $group 100 buckets (p50) | 227.0 ms | 505.4 ms | 2.23× |
| huge | $match+$count over a scan (p50) | 11.1 ms | 92.0 ms | 8.31× |
| huge | insert_one (p50) | 103 µs | 153 µs | 1.48× |
| huge | update_one by _id (p50) | 92 µs | 206 µs | 2.25× |
| huge | delete_one by _id (p50) | 84 µs | 275 µs | 3.27× |
| huge | update_many 10% of docs (p50) | 319.3 ms | 1.13 s | 3.55× |
| huge | create index {g:1} | 740.6 ms | 1.50 s | 2.03× |
| huge | delete_many 10% of docs | 463.4 ms | 848.6 ms | 1.83× |
| huge | $lookup+$count orders→users (p50) | 422.1 ms | 1.33 s | 3.15× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 33.9 ms | 37.5 ms | 1.11× |
| huge | sort s:-1 limit 100 (p50) | 258.3 ms | 319.4 ms | 1.24× |
| huge | sort s:1 no limit (p50) | 2.71 s | 3.50 s | 1.29× |
| huge | forkDatabase 500k (O(1) COW) | 149 µs | 1.90 s | 12786.74× |
| huge | dropDatabase | 235 µs | 610 µs | 2.60× |
