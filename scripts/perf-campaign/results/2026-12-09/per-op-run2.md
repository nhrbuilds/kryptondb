<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 82k docs/s | 18k docs/s | 4.47× |
| small | create index {i:1} | 1.8 ms | 30.3 ms | 17.28× |
| small | find_one by {i:1} (p50) | 218 µs | 284 µs | 1.30× |
| small | find_one by {i:1} (p95) | 2.3 ms | 1.5 ms | 0.66× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 2.0 ms | 3.0 ms | 1.53× |
| small | sort i:-1 limit 100 (p50) | 1.2 ms | 1.3 ms | 1.07× |
| small | count {i:>=half} (p50) | 199 µs | 1.0 ms | 5.08× |
| small | distinct g (p50) | 576 µs | 1.4 ms | 2.37× |
| small | $group 100 buckets (p50) | 1.4 ms | 2.6 ms | 1.83× |
| small | $match+$count over a scan (p50) | 307 µs | 1.0 ms | 3.30× |
| small | insert_one (p50) | 248 µs | 257 µs | 1.04× |
| small | update_one by _id (p50) | 226 µs | 168 µs | 0.74× |
| small | delete_one by _id (p50) | 217 µs | 191 µs | 0.88× |
| small | update_many 10% of docs (p50) | 1.3 ms | 2.5 ms | 1.93× |
| small | create index {g:1} | 1.6 ms | 25.3 ms | 15.94× |
| small | delete_many 10% of docs | 2.2 ms | 2.7 ms | 1.22× |
| small | $lookup+$count orders→users (p50) | 2.9 ms | 4.6 ms | 1.60× |
| small | project {g,s} i:>=half limit 10000 (p50) | 3.1 ms | 1.9 ms | 0.63× |
| small | sort s:-1 limit 100 (p50) | 3.8 ms | 2.3 ms | 0.62× |
| small | sort s:1 no limit (p50) | 14.3 ms | 7.8 ms | 0.55× |
| small | dropDatabase | 446 µs | 968 µs | 2.17× |
| medium | bulk insert | 97k docs/s | 84k docs/s | 1.17× |
| medium | create index {i:1} | 75.1 ms | 166.5 ms | 2.22× |
| medium | find_one by {i:1} (p50) | 166 µs | 201 µs | 1.21× |
| medium | find_one by {i:1} (p95) | 579 µs | 713 µs | 1.23× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 1.2 ms | 1.9 ms | 1.61× |
| medium | sort i:-1 limit 100 (p50) | 890 µs | 3.0 ms | 3.35× |
| medium | count {i:>=half} (p50) | 1.4 ms | 18.0 ms | 13.28× |
| medium | distinct g (p50) | 14.2 ms | 43.7 ms | 3.08× |
| medium | $group 100 buckets (p50) | 28.7 ms | 56.3 ms | 1.96× |
| medium | $match+$count over a scan (p50) | 1.4 ms | 10.6 ms | 7.50× |
| medium | insert_one (p50) | 201 µs | 188 µs | 0.93× |
| medium | update_one by _id (p50) | 313 µs | 215 µs | 0.69× |
| medium | delete_one by _id (p50) | 170 µs | 418 µs | 2.46× |
| medium | update_many 10% of docs (p50) | 34.8 ms | 127.7 ms | 3.67× |
| medium | create index {g:1} | 65.5 ms | 205.3 ms | 3.13× |
| medium | delete_many 10% of docs | 48.8 ms | 99.3 ms | 2.04× |
| medium | $lookup+$count orders→users (p50) | 63.9 ms | 127.5 ms | 1.99× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 35.8 ms | 38.7 ms | 1.08× |
| medium | sort s:-1 limit 100 (p50) | 30.0 ms | 37.0 ms | 1.23× |
| medium | sort s:1 no limit (p50) | 325.2 ms | 357.1 ms | 1.10× |
| medium | dropDatabase | 879 µs | 998 µs | 1.14× |
| huge | bulk insert | 120k docs/s | 115k docs/s | 1.04× |
| huge | create index {i:1} | 769.4 ms | 1.57 s | 2.04× |
| huge | find_one by {i:1} (p50) | 187 µs | 184 µs | 0.99× |
| huge | find_one by {i:1} (p95) | 388 µs | 420 µs | 1.08× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 1.4 ms | 705 µs | 0.50× |
| huge | sort i:-1 limit 100 (p50) | 946 µs | 730 µs | 0.77× |
| huge | count {i:>=half} (p50) | 14.2 ms | 78.3 ms | 5.51× |
| huge | distinct g (p50) | 167.8 ms | 364.6 ms | 2.17× |
| huge | $group 100 buckets (p50) | 274.2 ms | 424.7 ms | 1.55× |
| huge | $match+$count over a scan (p50) | 11.4 ms | 82.1 ms | 7.22× |
| huge | insert_one (p50) | 154 µs | 139 µs | 0.90× |
| huge | update_one by _id (p50) | 130 µs | 141 µs | 1.08× |
| huge | delete_one by _id (p50) | 200 µs | 128 µs | 0.64× |
| huge | update_many 10% of docs (p50) | 355.4 ms | 950.9 ms | 2.68× |
| huge | create index {g:1} | 837.9 ms | 1.21 s | 1.44× |
| huge | delete_many 10% of docs | 529.9 ms | 769.4 ms | 1.45× |
| huge | $lookup+$count orders→users (p50) | 527.4 ms | 1.12 s | 2.12× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 27.4 ms | 29.7 ms | 1.08× |
| huge | sort s:-1 limit 100 (p50) | 254.4 ms | 297.2 ms | 1.17× |
| huge | sort s:1 no limit (p50) | 2.51 s | 3.02 s | 1.20× |
| huge | forkDatabase 500k (O(1) COW) | 180 µs | 1.75 s | 9760.97× |
| huge | dropDatabase | 122 µs | 484 µs | 3.98× |
