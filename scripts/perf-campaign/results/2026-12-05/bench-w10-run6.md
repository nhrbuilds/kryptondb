<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 115k docs/s | 32k docs/s | 3.61× |
| small | create index {i:1} | 1.3 ms | 29.6 ms | 22.47× |
| small | find_one by {i:1} (p50) | 130 µs | 206 µs | 1.59× |
| small | find_one by {i:1} (p95) | 212 µs | 469 µs | 2.22× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 761 µs | 1.0 ms | 1.36× |
| small | sort i:-1 limit 100 (p50) | 820 µs | 955 µs | 1.16× |
| small | count {i:>=half} (p50) | 144 µs | 913 µs | 6.34× |
| small | distinct g (p50) | 476 µs | 1.3 ms | 2.72× |
| small | $group 100 buckets (p50) | 1.1 ms | 2.3 ms | 2.02× |
| small | $match+$count over a scan (p50) | 178 µs | 1.1 ms | 6.26× |
| small | insert_one (p50) | 158 µs | 249 µs | 1.57× |
| small | update_one by _id (p50) | 126 µs | 268 µs | 2.13× |
| small | delete_one by _id (p50) | 104 µs | 214 µs | 2.05× |
| small | update_many 10% of docs (p50) | 689 µs | 3.0 ms | 4.40× |
| small | create index {g:1} | 1.9 ms | 29.1 ms | 15.43× |
| small | delete_many 10% of docs | 1.1 ms | 4.7 ms | 4.18× |
| small | $lookup+$count orders→users (p50) | 843 µs | 4.1 ms | 4.89× |
| small | project {g,s} i:>=half limit 10000 (p50) | 2.0 ms | 2.4 ms | 1.19× |
| small | sort s:-1 limit 100 (p50) | 2.1 ms | 2.7 ms | 1.33× |
| small | sort s:1 no limit (p50) | 5.6 ms | 6.6 ms | 1.18× |
| small | dropDatabase | 340 µs | 640 µs | 1.89× |
| medium | bulk insert | 123k docs/s | 103k docs/s | 1.20× |
| medium | create index {i:1} | 63.4 ms | 130.5 ms | 2.06× |
| medium | find_one by {i:1} (p50) | 104 µs | 157 µs | 1.51× |
| medium | find_one by {i:1} (p95) | 201 µs | 367 µs | 1.83× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 622 µs | 753 µs | 1.21× |
| medium | sort i:-1 limit 100 (p50) | 640 µs | 765 µs | 1.19× |
| medium | count {i:>=half} (p50) | 938 µs | 8.3 ms | 8.84× |
| medium | distinct g (p50) | 11.4 ms | 39.8 ms | 3.50× |
| medium | $group 100 buckets (p50) | 22.1 ms | 47.7 ms | 2.16× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 8.5 ms | 7.52× |
| medium | insert_one (p50) | 111 µs | 139 µs | 1.24× |
| medium | update_one by _id (p50) | 127 µs | 143 µs | 1.13× |
| medium | delete_one by _id (p50) | 111 µs | 162 µs | 1.46× |
| medium | update_many 10% of docs (p50) | 27.9 ms | 98.3 ms | 3.52× |
| medium | create index {g:1} | 51.9 ms | 146.9 ms | 2.83× |
| medium | delete_many 10% of docs | 34.8 ms | 71.6 ms | 2.06× |
| medium | $lookup+$count orders→users (p50) | 49.5 ms | 125.6 ms | 2.54× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 33.3 ms | 38.6 ms | 1.16× |
| medium | sort s:-1 limit 100 (p50) | 29.3 ms | 42.1 ms | 1.44× |
| medium | sort s:1 no limit (p50) | 257.0 ms | 308.0 ms | 1.20× |
| medium | dropDatabase | 935 µs | 831 µs | 0.89× |
| huge | bulk insert | 107k docs/s | 106k docs/s | 1.01× |
| huge | create index {i:1} | 866.9 ms | 1.27 s | 1.47× |
| huge | find_one by {i:1} (p50) | 188 µs | 230 µs | 1.22× |
| huge | find_one by {i:1} (p95) | 417 µs | 750 µs | 1.80× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 1.1 ms | 736 µs | 0.69× |
| huge | sort i:-1 limit 100 (p50) | 803 µs | 754 µs | 0.94× |
| huge | count {i:>=half} (p50) | 13.2 ms | 79.0 ms | 5.99× |
| huge | distinct g (p50) | 138.3 ms | 391.7 ms | 2.83× |
| huge | $group 100 buckets (p50) | 265.8 ms | 452.2 ms | 1.70× |
| huge | $match+$count over a scan (p50) | 13.8 ms | 90.0 ms | 6.50× |
| huge | insert_one (p50) | 241 µs | 136 µs | 0.56× |
| huge | update_one by _id (p50) | 223 µs | 147 µs | 0.66× |
| huge | delete_one by _id (p50) | 236 µs | 152 µs | 0.65× |
| huge | update_many 10% of docs (p50) | 316.2 ms | 1.12 s | 3.53× |
| huge | create index {g:1} | 643.5 ms | 1.34 s | 2.08× |
| huge | delete_many 10% of docs | 437.2 ms | 959.3 ms | 2.19× |
| huge | $lookup+$count orders→users (p50) | 451.8 ms | 1.28 s | 2.84× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 34.9 ms | 35.9 ms | 1.03× |
| huge | sort s:-1 limit 100 (p50) | 288.2 ms | 346.4 ms | 1.20× |
| huge | sort s:1 no limit (p50) | 2.54 s | 3.29 s | 1.30× |
| huge | forkDatabase 500k (O(1) COW) | 100 µs | 1.85 s | 18528.31× |
| huge | dropDatabase | 90 µs | 582 µs | 6.45× |
