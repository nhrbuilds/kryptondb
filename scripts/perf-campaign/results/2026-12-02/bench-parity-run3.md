<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (mongod ÷ kryptondb) |
|---:|---|---:|---:|---:|
| small | bulk insert | 82k docs/s | 63k docs/s | 0.77× |
| small | create index {i:1} | 2.1 ms | 7.3 ms | 3.39× |
| small | find_one by {i:1} (p50) | 173 µs | 415 µs | 2.41× |
| small | find_one by {i:1} (p95) | 271 µs | 1.2 ms | 4.45× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 998 µs | 1.4 ms | 1.35× |
| small | sort i:-1 limit 100 (p50) | 934 µs | 1.6 ms | 1.72× |
| small | count {i:>=half} (p50) | 269 µs | 807 µs | 3.00× |
| small | distinct g (p50) | 820 µs | 1.4 ms | 1.66× |
| small | $group 100 buckets (p50) | 1.2 ms | 2.7 ms | 2.15× |
| small | $match+$count over a scan (p50) | 281 µs | 784 µs | 2.79× |
| small | insert_one (p50) | 233 µs | 247 µs | 1.06× |
| small | update_one by _id (p50) | 244 µs | 274 µs | 1.12× |
| small | delete_one by _id (p50) | 177 µs | 179 µs | 1.01× |
| small | update_many 10% of docs (p50) | 1.4 ms | 2.8 ms | 1.93× |
| small | create index {g:1} | 1.9 ms | 8.8 ms | 4.57× |
| small | delete_many 10% of docs | 923 µs | 3.3 ms | 3.54× |
| small | $lookup+$count orders→users (p50) | 867 µs | 3.8 ms | 4.33× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.9 ms | 2.3 ms | 1.20× |
| small | sort s:-1 limit 100 (p50) | 1.5 ms | 2.4 ms | 1.56× |
| small | sort s:1 no limit (p50) | 6.1 ms | 7.1 ms | 1.16× |
| small | dropDatabase | 277 µs | 996 µs | 3.60× |
| medium | bulk insert | 88k docs/s | 86k docs/s | 0.98× |
| medium | create index {i:1} | 116.8 ms | 143.7 ms | 1.23× |
| medium | find_one by {i:1} (p50) | 248 µs | 499 µs | 2.01× |
| medium | find_one by {i:1} (p95) | 373 µs | 2.7 ms | 7.14× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 905 µs | 5.0 ms | 5.51× |
| medium | sort i:-1 limit 100 (p50) | 1.2 ms | 1.8 ms | 1.56× |
| medium | count {i:>=half} (p50) | 1.8 ms | 12.2 ms | 6.87× |
| medium | distinct g (p50) | 31.4 ms | 41.9 ms | 1.33× |
| medium | $group 100 buckets (p50) | 25.6 ms | 44.1 ms | 1.72× |
| medium | $match+$count over a scan (p50) | 1.5 ms | 9.7 ms | 6.32× |
| medium | insert_one (p50) | 202 µs | 135 µs | 0.67× |
| medium | update_one by _id (p50) | 115 µs | 140 µs | 1.22× |
| medium | delete_one by _id (p50) | 153 µs | 126 µs | 0.82× |
| medium | update_many 10% of docs (p50) | 68.4 ms | 112.3 ms | 1.64× |
| medium | create index {g:1} | 92.0 ms | 133.8 ms | 1.45× |
| medium | delete_many 10% of docs | 47.7 ms | 89.3 ms | 1.87× |
| medium | $lookup+$count orders→users (p50) | 37.7 ms | 155.6 ms | 4.12× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 33.1 ms | 45.8 ms | 1.38× |
| medium | sort s:-1 limit 100 (p50) | 32.7 ms | 51.7 ms | 1.58× |
| medium | sort s:1 no limit (p50) | 297.7 ms | 316.0 ms | 1.06× |
| medium | dropDatabase | 343 µs | 961 µs | 2.80× |
| huge | bulk insert | 62k docs/s | 96k docs/s | 1.55× |
| huge | create index {i:1} | 1.22 s | 1.22 s | 1.00× |
| huge | find_one by {i:1} (p50) | 105 µs | 209 µs | 2.00× |
| huge | find_one by {i:1} (p95) | 146 µs | 312 µs | 2.13× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 538 µs | 629 µs | 1.17× |
| huge | sort i:-1 limit 100 (p50) | 507 µs | 632 µs | 1.25× |
| huge | count {i:>=half} (p50) | 10.7 ms | 99.0 ms | 9.25× |
| huge | distinct g (p50) | 244.3 ms | 399.7 ms | 1.64× |
| huge | $group 100 buckets (p50) | 229.3 ms | 474.1 ms | 2.07× |
| huge | $match+$count over a scan (p50) | 9.9 ms | 90.3 ms | 9.09× |
| huge | insert_one (p50) | 103 µs | 204 µs | 1.98× |
| huge | update_one by _id (p50) | 92 µs | 205 µs | 2.23× |
| huge | delete_one by _id (p50) | 86 µs | 129 µs | 1.51× |
| huge | update_many 10% of docs (p50) | 669.5 ms | 1.12 s | 1.68× |
| huge | create index {g:1} | 999.8 ms | 1.46 s | 1.46× |
| huge | delete_many 10% of docs | 510.2 ms | 1.02 s | 2.00× |
| huge | $lookup+$count orders→users (p50) | 582.3 ms | 1.20 s | 2.06× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 39.1 ms | 41.6 ms | 1.06× |
| huge | sort s:-1 limit 100 (p50) | 636.7 ms | 349.9 ms | 0.55× |
| huge | sort s:1 no limit (p50) | 5.14 s | 3.85 s | 0.75× |
| huge | forkDatabase 500k (O(1) COW) | 203 µs | 3.87 s | 19013.26× |
| huge | dropDatabase | 174 µs | 1.0 ms | 5.95× |
