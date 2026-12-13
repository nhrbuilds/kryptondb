<!-- kryptondb 9.0.9; mongod 9.0.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 4 cores, load 0.67/0.58/0.27 at start, ceiling 2.40 -->
| Scale | Workload | kryptondb | mongod 9.0.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
<!-- samples small | range {i:>=half} sort i:1 limit 100 (p50) | 1000 -->
<!-- samples small | sort i:-1 limit 100 (p50) | 1000 -->
<!-- samples small | count {i:>=half} (p50) | 1000 -->
<!-- samples small | distinct g (p50) | 1000 -->
<!-- samples small | $group 100 buckets (p50) | 1000 -->
<!-- samples small | $match+$count over a scan (p50) | 1000 -->
<!-- samples small | update_many 10% of docs (p50) | 1000 -->
<!-- samples small | $lookup+$count orders→users (p50) | 1000 -->
<!-- samples small | project {g,s} i:>=half limit 10000 (p50) | 1000 -->
<!-- samples small | sort s:-1 limit 100 (p50) | 1000 -->
<!-- samples small | sort s:1 no limit (p50) | 435 -->
| small | bulk insert | 174k docs/s | 93k docs/s | 1.87× |
| small | create index {i:1} | 1.1 ms | 6.9 ms | 6.05× |
| small | find_one by {i:1} (p50) | 75 µs | 94 µs | 1.26× |
| small | find_one by {i:1} (p95) | 135 µs | 155 µs | 1.15× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 317 µs | 410 µs | 1.29× |
| small | sort i:-1 limit 100 (p50) | 294 µs | 399 µs | 1.36× |
| small | count {i:>=half} (p50) | 104 µs | 294 µs | 2.82× |
| small | distinct g (p50) | 157 µs | 462 µs | 2.95× |
| small | $group 100 buckets (p50) | 458 µs | 1.2 ms | 2.61× |
| small | $match+$count over a scan (p50) | 68 µs | 447 µs | 6.58× |
| small | insert_one (p50) | 83 µs | 98 µs | 1.18× |
| small | update_one by _id (p50) | 71 µs | 99 µs | 1.39× |
| small | delete_one by _id (p50) | 65 µs | 93 µs | 1.43× |
| small | update_many 10% of docs (p50) | 334 µs | 1.1 ms | 3.40× |
| small | create index {g:1} | 560 µs | 9.8 ms | 17.58× |
| small | delete_many 10% of docs | 506 µs | 1.9 ms | 3.81× |
| small | $lookup+$count orders→users (p50) | 183 µs | 1.1 ms | 5.88× |
| small | project {g,s} i:>=half limit 10000 (p50) | 844 µs | 1.6 ms | 1.84× |
| small | sort s:-1 limit 100 (p50) | 1.3 ms | 1.4 ms | 1.06× |
| small | sort s:1 no limit (p50) | 2.8 ms | 3.9 ms | 1.37× |
| small | dropDatabase | 204 µs | 796 µs | 3.90× |
<!-- samples medium | range {i:>=half} sort i:1 limit 100 (p50) | 1000 -->
<!-- samples medium | sort i:-1 limit 100 (p50) | 1000 -->
<!-- samples medium | count {i:>=half} (p50) | 1000 -->
<!-- samples medium | distinct g (p50) | 226 -->
<!-- samples medium | $group 100 buckets (p50) | 131 -->
<!-- samples medium | $match+$count over a scan (p50) | 1000 -->
<!-- samples medium | update_many 10% of docs (p50) | 102 -->
<!-- samples medium | $lookup+$count orders→users (p50) | 58 -->
<!-- samples medium | project {g,s} i:>=half limit 10000 (p50) | 58 -->
<!-- samples medium | sort s:-1 limit 100 (p50) | 76 -->
<!-- samples medium | sort s:1 no limit (p50) | 20 -->
| medium | bulk insert | 225k docs/s | 165k docs/s | 1.36× |
| medium | create index {i:1} | 22.5 ms | 58.4 ms | 2.60× |
| medium | find_one by {i:1} (p50) | 86 µs | 107 µs | 1.24× |
| medium | find_one by {i:1} (p95) | 206 µs | 331 µs | 1.60× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 818 µs | 1.0 ms | 1.26× |
| medium | sort i:-1 limit 100 (p50) | 764 µs | 973 µs | 1.27× |
| medium | count {i:>=half} (p50) | 844 µs | 6.0 ms | 7.11× |
| medium | distinct g (p50) | 3.9 ms | 12.7 ms | 3.28× |
| medium | $group 100 buckets (p50) | 7.6 ms | 12.0 ms | 1.58× |
| medium | $match+$count over a scan (p50) | 120 µs | 2.5 ms | 21.20× |
| medium | insert_one (p50) | 82 µs | 100 µs | 1.22× |
| medium | update_one by _id (p50) | 72 µs | 103 µs | 1.42× |
| medium | delete_one by _id (p50) | 66 µs | 96 µs | 1.44× |
| medium | update_many 10% of docs (p50) | 9.8 ms | 35.0 ms | 3.57× |
| medium | create index {g:1} | 18.6 ms | 79.6 ms | 4.27× |
| medium | delete_many 10% of docs | 18.2 ms | 50.7 ms | 2.79× |
| medium | $lookup+$count orders→users (p50) | 6.7 ms | 32.6 ms | 4.84× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 17.9 ms | 28.8 ms | 1.61× |
| medium | sort s:-1 limit 100 (p50) | 7.2 ms | 12.7 ms | 1.75× |
| medium | sort s:1 no limit (p50) | 116.4 ms | 144.5 ms | 1.24× |
| medium | dropDatabase | 384 µs | 1.1 ms | 2.83× |
<!-- samples huge | range {i:>=half} sort i:1 limit 100 (p50) | 1000 -->
<!-- samples huge | sort i:-1 limit 100 (p50) | 1000 -->
<!-- samples huge | count {i:>=half} (p50) | 1000 -->
<!-- samples huge | distinct g (p50) | 24 -->
<!-- samples huge | $group 100 buckets (p50) | 20 -->
<!-- samples huge | $match+$count over a scan (p50) | 1000 -->
<!-- samples huge | update_many 10% of docs (p50) | 20 -->
<!-- samples huge | $lookup+$count orders→users (p50) | 20 -->
<!-- samples huge | project {g,s} i:>=half limit 10000 (p50) | 84 -->
<!-- samples huge | sort s:-1 limit 100 (p50) | 20 -->
<!-- samples huge | sort s:1 no limit (p50) | 20 -->
| huge | bulk insert | 190k docs/s | 159k docs/s | 1.19× |
| huge | create index {i:1} | 151.2 ms | 374.5 ms | 2.48× |
| huge | find_one by {i:1} (p50) | 103 µs | 148 µs | 1.44× |
| huge | find_one by {i:1} (p95) | 153 µs | 200 µs | 1.31× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 859 µs | 974 µs | 1.13× |
| huge | sort i:-1 limit 100 (p50) | 702 µs | 838 µs | 1.19× |
| huge | count {i:>=half} (p50) | 4.4 ms | 22.6 ms | 5.16× |
| huge | distinct g (p50) | 43.4 ms | 123.4 ms | 2.84× |
| huge | $group 100 buckets (p50) | 76.7 ms | 122.3 ms | 1.59× |
| huge | $match+$count over a scan (p50) | 635 µs | 23.2 ms | 36.48× |
| huge | insert_one (p50) | 146 µs | 174 µs | 1.19× |
| huge | update_one by _id (p50) | 122 µs | 176 µs | 1.44× |
| huge | delete_one by _id (p50) | 116 µs | 167 µs | 1.44× |
| huge | update_many 10% of docs (p50) | 118.8 ms | 332.7 ms | 2.80× |
| huge | create index {g:1} | 249.2 ms | 411.9 ms | 1.65× |
| huge | delete_many 10% of docs | 354.4 ms | 397.9 ms | 1.12× |
| huge | $lookup+$count orders→users (p50) | 121.3 ms | 317.9 ms | 2.62× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 20.1 ms | 24.2 ms | 1.20× |
| huge | sort s:-1 limit 100 (p50) | 71.4 ms | 88.1 ms | 1.23× |
| huge | sort s:1 no limit (p50) | 1.20 s | 1.29 s | 1.07× |
| huge | forkDatabase 500k (O(1) COW) | 215 µs | 807.2 ms | 3762.44× |
| huge | dropDatabase | 130 µs | 667 µs | 5.12× |
<!-- load at end: 1.00/0.88/0.50 -->
