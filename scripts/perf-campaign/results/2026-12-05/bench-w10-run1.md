<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 104k docs/s | 32k docs/s | 3.23× |
| small | create index {i:1} | 1.3 ms | 26.2 ms | 20.03× |
| small | find_one by {i:1} (p50) | 106 µs | 168 µs | 1.58× |
| small | find_one by {i:1} (p95) | 199 µs | 461 µs | 2.31× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 738 µs | 918 µs | 1.24× |
| small | sort i:-1 limit 100 (p50) | 782 µs | 807 µs | 1.03× |
| small | count {i:>=half} (p50) | 159 µs | 512 µs | 3.21× |
| small | distinct g (p50) | 468 µs | 1.1 ms | 2.26× |
| small | $group 100 buckets (p50) | 1.0 ms | 2.0 ms | 1.92× |
| small | $match+$count over a scan (p50) | 181 µs | 538 µs | 2.97× |
| small | insert_one (p50) | 125 µs | 144 µs | 1.15× |
| small | update_one by _id (p50) | 140 µs | 139 µs | 0.99× |
| small | delete_one by _id (p50) | 120 µs | 208 µs | 1.73× |
| small | update_many 10% of docs (p50) | 756 µs | 3.3 ms | 4.43× |
| small | create index {g:1} | 1.1 ms | 27.4 ms | 24.97× |
| small | delete_many 10% of docs | 567 µs | 3.6 ms | 6.38× |
| small | $lookup+$count orders→users (p50) | 821 µs | 4.3 ms | 5.18× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.5 ms | 2.5 ms | 1.66× |
| small | sort s:-1 limit 100 (p50) | 1.7 ms | 3.0 ms | 1.80× |
| small | sort s:1 no limit (p50) | 6.4 ms | 6.0 ms | 0.94× |
| small | dropDatabase | 248 µs | 540 µs | 2.18× |
| medium | bulk insert | 133k docs/s | 118k docs/s | 1.13× |
| medium | create index {i:1} | 70.5 ms | 124.1 ms | 1.76× |
| medium | find_one by {i:1} (p50) | 104 µs | 147 µs | 1.42× |
| medium | find_one by {i:1} (p95) | 154 µs | 332 µs | 2.16× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 533 µs | 741 µs | 1.39× |
| medium | sort i:-1 limit 100 (p50) | 497 µs | 774 µs | 1.56× |
| medium | count {i:>=half} (p50) | 886 µs | 8.1 ms | 9.15× |
| medium | distinct g (p50) | 11.2 ms | 36.2 ms | 3.24× |
| medium | $group 100 buckets (p50) | 24.1 ms | 45.0 ms | 1.87× |
| medium | $match+$count over a scan (p50) | 1.2 ms | 8.3 ms | 7.09× |
| medium | insert_one (p50) | 136 µs | 126 µs | 0.93× |
| medium | update_one by _id (p50) | 110 µs | 125 µs | 1.14× |
| medium | delete_one by _id (p50) | 92 µs | 126 µs | 1.37× |
| medium | update_many 10% of docs (p50) | 30.0 ms | 91.6 ms | 3.06× |
| medium | create index {g:1} | 57.3 ms | 125.9 ms | 2.20× |
| medium | delete_many 10% of docs | 39.1 ms | 71.0 ms | 1.81× |
| medium | $lookup+$count orders→users (p50) | 52.0 ms | 112.0 ms | 2.15× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 27.3 ms | 36.7 ms | 1.34× |
| medium | sort s:-1 limit 100 (p50) | 23.1 ms | 38.2 ms | 1.66× |
| medium | sort s:1 no limit (p50) | 250.6 ms | 320.8 ms | 1.28× |
| medium | dropDatabase | 193 µs | 814 µs | 4.22× |
| huge | bulk insert | 131k docs/s | 105k docs/s | 1.24× |
| huge | create index {i:1} | 762.2 ms | 1.38 s | 1.81× |
| huge | find_one by {i:1} (p50) | 109 µs | 261 µs | 2.40× |
| huge | find_one by {i:1} (p95) | 191 µs | 530 µs | 2.78× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 957 µs | 1.1 ms | 1.17× |
| huge | sort i:-1 limit 100 (p50) | 620 µs | 799 µs | 1.29× |
| huge | count {i:>=half} (p50) | 11.1 ms | 92.3 ms | 8.33× |
| huge | distinct g (p50) | 130.2 ms | 415.3 ms | 3.19× |
| huge | $group 100 buckets (p50) | 220.2 ms | 512.2 ms | 2.33× |
| huge | $match+$count over a scan (p50) | 10.0 ms | 95.1 ms | 9.51× |
| huge | insert_one (p50) | 121 µs | 149 µs | 1.24× |
| huge | update_one by _id (p50) | 105 µs | 161 µs | 1.54× |
| huge | delete_one by _id (p50) | 102 µs | 158 µs | 1.54× |
| huge | update_many 10% of docs (p50) | 336.7 ms | 1.25 s | 3.71× |
| huge | create index {g:1} | 703.0 ms | 1.55 s | 2.21× |
| huge | delete_many 10% of docs | 471.8 ms | 1.12 s | 2.37× |
| huge | $lookup+$count orders→users (p50) | 515.8 ms | 1.41 s | 2.74× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 33.2 ms | 35.7 ms | 1.08× |
| huge | sort s:-1 limit 100 (p50) | 269.0 ms | 350.8 ms | 1.30× |
| huge | sort s:1 no limit (p50) | 2.73 s | 3.85 s | 1.41× |
| huge | forkDatabase 500k (O(1) COW) | 211 µs | 4.12 s | 19538.43× |
| huge | dropDatabase | 263 µs | 992 µs | 3.77× |
