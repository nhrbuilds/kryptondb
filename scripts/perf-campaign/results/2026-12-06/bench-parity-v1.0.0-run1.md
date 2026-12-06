<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 70k docs/s | 35k docs/s | 2.03× |
| small | create index {i:1} | 3.3 ms | 26.2 ms | 7.96× |
| small | find_one by {i:1} (p50) | 114 µs | 190 µs | 1.66× |
| small | find_one by {i:1} (p95) | 177 µs | 470 µs | 2.65× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 661 µs | 1.1 ms | 1.64× |
| small | sort i:-1 limit 100 (p50) | 638 µs | 1.0 ms | 1.62× |
| small | count {i:>=half} (p50) | 142 µs | 861 µs | 6.05× |
| small | distinct g (p50) | 580 µs | 1.1 ms | 1.95× |
| small | $group 100 buckets (p50) | 975 µs | 2.4 ms | 2.48× |
| small | $match+$count over a scan (p50) | 124 µs | 784 µs | 6.33× |
| small | insert_one (p50) | 139 µs | 167 µs | 1.20× |
| small | update_one by _id (p50) | 109 µs | 197 µs | 1.81× |
| small | delete_one by _id (p50) | 114 µs | 190 µs | 1.66× |
| small | update_many 10% of docs (p50) | 1.3 ms | 2.6 ms | 1.98× |
| small | create index {g:1} | 2.2 ms | 27.2 ms | 12.11× |
| small | delete_many 10% of docs | 1.2 ms | 3.0 ms | 2.55× |
| small | $lookup+$count orders→users (p50) | 819 µs | 4.2 ms | 5.09× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.8 ms | 2.3 ms | 1.32× |
| small | sort s:-1 limit 100 (p50) | 1.5 ms | 2.7 ms | 1.79× |
| small | sort s:1 no limit (p50) | 5.8 ms | 8.0 ms | 1.38× |
| small | dropDatabase | 145 µs | 866 µs | 5.99× |
| medium | bulk insert | 76k docs/s | 102k docs/s | 0.75× |
| medium | create index {i:1} | 121.3 ms | 154.3 ms | 1.27× |
| medium | find_one by {i:1} (p50) | 130 µs | 212 µs | 1.63× |
| medium | find_one by {i:1} (p95) | 279 µs | 566 µs | 2.03× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 619 µs | 1.4 ms | 2.31× |
| medium | sort i:-1 limit 100 (p50) | 572 µs | 1.1 ms | 1.94× |
| medium | count {i:>=half} (p50) | 1.2 ms | 10.3 ms | 8.88× |
| medium | distinct g (p50) | 24.4 ms | 43.4 ms | 1.78× |
| medium | $group 100 buckets (p50) | 22.8 ms | 48.8 ms | 2.14× |
| medium | $match+$count over a scan (p50) | 1.2 ms | 11.4 ms | 9.40× |
| medium | insert_one (p50) | 136 µs | 206 µs | 1.51× |
| medium | update_one by _id (p50) | 123 µs | 211 µs | 1.72× |
| medium | delete_one by _id (p50) | 103 µs | 204 µs | 1.97× |
| medium | update_many 10% of docs (p50) | 74.5 ms | 109.2 ms | 1.47× |
| medium | create index {g:1} | 103.6 ms | 178.3 ms | 1.72× |
| medium | delete_many 10% of docs | 52.1 ms | 179.4 ms | 3.44× |
| medium | $lookup+$count orders→users (p50) | 54.8 ms | 146.0 ms | 2.66× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 41.4 ms | 38.7 ms | 0.93× |
| medium | sort s:-1 limit 100 (p50) | 34.5 ms | 33.0 ms | 0.96× |
| medium | sort s:1 no limit (p50) | 297.9 ms | 342.6 ms | 1.15× |
| medium | dropDatabase | 202 µs | 965 µs | 4.77× |
| huge | bulk insert | 91k docs/s | 104k docs/s | 0.88× |
| huge | create index {i:1} | 1.29 s | 1.33 s | 1.03× |
| huge | find_one by {i:1} (p50) | 124 µs | 265 µs | 2.14× |
| huge | find_one by {i:1} (p95) | 239 µs | 597 µs | 2.50× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 827 µs | 893 µs | 1.08× |
| huge | sort i:-1 limit 100 (p50) | 724 µs | 1.0 ms | 1.41× |
| huge | count {i:>=half} (p50) | 12.3 ms | 86.3 ms | 7.00× |
| huge | distinct g (p50) | 209.9 ms | 405.7 ms | 1.93× |
| huge | $group 100 buckets (p50) | 244.1 ms | 471.3 ms | 1.93× |
| huge | $match+$count over a scan (p50) | 12.0 ms | 97.6 ms | 8.10× |
| huge | insert_one (p50) | 153 µs | 227 µs | 1.49× |
| huge | update_one by _id (p50) | 126 µs | 298 µs | 2.36× |
| huge | delete_one by _id (p50) | 122 µs | 254 µs | 2.09× |
| huge | update_many 10% of docs (p50) | 707.4 ms | 1.14 s | 1.61× |
| huge | create index {g:1} | 1.23 s | 1.43 s | 1.16× |
| huge | delete_many 10% of docs | 629.6 ms | 876.2 ms | 1.39× |
| huge | $lookup+$count orders→users (p50) | 561.9 ms | 1.34 s | 2.39× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 38.6 ms | 38.4 ms | 1.00× |
| huge | sort s:-1 limit 100 (p50) | 321.3 ms | 315.8 ms | 0.98× |
| huge | sort s:1 no limit (p50) | 2.76 s | 3.51 s | 1.27× |
| huge | forkDatabase 500k (O(1) COW) | 108 µs | 1.96 s | 18143.98× |
| huge | dropDatabase | 114 µs | 483 µs | 4.23× |
