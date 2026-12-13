<!-- kryptondb 9.0.9; mongod 9.0.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 4 cores, load 1.03/1.02/0.68 at start, ceiling 2.40 -->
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
<!-- samples small | sort s:-1 limit 100 (p50) | 605 -->
<!-- samples small | sort s:1 no limit (p50) | 206 -->
| small | bulk insert | 171k docs/s | 55k docs/s | 3.09× |
| small | create index {i:1} | 577 µs | 5.7 ms | 9.87× |
| small | find_one by {i:1} (p50) | 70 µs | 84 µs | 1.20× |
| small | find_one by {i:1} (p95) | 165 µs | 204 µs | 1.24× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 299 µs | 380 µs | 1.27× |
| small | sort i:-1 limit 100 (p50) | 276 µs | 364 µs | 1.32× |
| small | count {i:>=half} (p50) | 93 µs | 268 µs | 2.89× |
| small | distinct g (p50) | 147 µs | 450 µs | 3.05× |
| small | $group 100 buckets (p50) | 656 µs | 1.2 ms | 1.81× |
| small | $match+$count over a scan (p50) | 76 µs | 412 µs | 5.41× |
| small | insert_one (p50) | 82 µs | 97 µs | 1.18× |
| small | update_one by _id (p50) | 72 µs | 101 µs | 1.39× |
| small | delete_one by _id (p50) | 66 µs | 95 µs | 1.44× |
| small | update_many 10% of docs (p50) | 289 µs | 1.4 ms | 4.92× |
| small | create index {g:1} | 442 µs | 11.8 ms | 26.73× |
| small | delete_many 10% of docs | 427 µs | 1.8 ms | 4.14× |
| small | $lookup+$count orders→users (p50) | 148 µs | 1.1 ms | 7.44× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.2 ms | 1.7 ms | 1.40× |
| small | sort s:-1 limit 100 (p50) | 1.6 ms | 1.8 ms | 1.17× |
| small | sort s:1 no limit (p50) | 2.7 ms | 3.7 ms | 1.35× |
| small | dropDatabase | 209 µs | 877 µs | 4.21× |
<!-- samples medium | range {i:>=half} sort i:1 limit 100 (p50) | 1000 -->
<!-- samples medium | sort i:-1 limit 100 (p50) | 1000 -->
<!-- samples medium | count {i:>=half} (p50) | 1000 -->
<!-- samples medium | distinct g (p50) | 223 -->
<!-- samples medium | $group 100 buckets (p50) | 131 -->
<!-- samples medium | $match+$count over a scan (p50) | 1000 -->
<!-- samples medium | update_many 10% of docs (p50) | 103 -->
<!-- samples medium | $lookup+$count orders→users (p50) | 102 -->
<!-- samples medium | project {g,s} i:>=half limit 10000 (p50) | 57 -->
<!-- samples medium | sort s:-1 limit 100 (p50) | 55 -->
<!-- samples medium | sort s:1 no limit (p50) | 20 -->
| medium | bulk insert | 255k docs/s | 139k docs/s | 1.83× |
| medium | create index {i:1} | 21.6 ms | 73.9 ms | 3.43× |
| medium | find_one by {i:1} (p50) | 82 µs | 98 µs | 1.20× |
| medium | find_one by {i:1} (p95) | 158 µs | 204 µs | 1.29× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 825 µs | 996 µs | 1.21× |
| medium | sort i:-1 limit 100 (p50) | 749 µs | 945 µs | 1.26× |
| medium | count {i:>=half} (p50) | 903 µs | 6.0 ms | 6.65× |
| medium | distinct g (p50) | 3.8 ms | 12.5 ms | 3.31× |
| medium | $group 100 buckets (p50) | 7.6 ms | 12.1 ms | 1.60× |
| medium | $match+$count over a scan (p50) | 115 µs | 2.6 ms | 22.37× |
| medium | insert_one (p50) | 81 µs | 96 µs | 1.18× |
| medium | update_one by _id (p50) | 70 µs | 101 µs | 1.45× |
| medium | delete_one by _id (p50) | 63 µs | 97 µs | 1.54× |
| medium | update_many 10% of docs (p50) | 9.8 ms | 35.6 ms | 3.63× |
| medium | create index {g:1} | 18.5 ms | 78.6 ms | 4.24× |
| medium | delete_many 10% of docs | 18.9 ms | 49.7 ms | 2.63× |
| medium | $lookup+$count orders→users (p50) | 5.3 ms | 32.8 ms | 6.20× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 21.4 ms | 28.0 ms | 1.31× |
| medium | sort s:-1 limit 100 (p50) | 7.4 ms | 10.6 ms | 1.44× |
| medium | sort s:1 no limit (p50) | 118.5 ms | 149.3 ms | 1.26× |
| medium | dropDatabase | 382 µs | 940 µs | 2.46× |
<!-- samples huge | range {i:>=half} sort i:1 limit 100 (p50) | 1000 -->
<!-- samples huge | sort i:-1 limit 100 (p50) | 1000 -->
<!-- samples huge | count {i:>=half} (p50) | 1000 -->
<!-- samples huge | distinct g (p50) | 24 -->
<!-- samples huge | $group 100 buckets (p50) | 20 -->
<!-- samples huge | $match+$count over a scan (p50) | 1000 -->
<!-- samples huge | update_many 10% of docs (p50) | 20 -->
<!-- samples huge | $lookup+$count orders→users (p50) | 20 -->
<!-- samples huge | project {g,s} i:>=half limit 10000 (p50) | 69 -->
<!-- samples huge | sort s:-1 limit 100 (p50) | 20 -->
<!-- samples huge | sort s:1 no limit (p50) | 20 -->
| huge | bulk insert | 216k docs/s | 133k docs/s | 1.63× |
| huge | create index {i:1} | 106.0 ms | 396.5 ms | 3.74× |
| huge | find_one by {i:1} (p50) | 130 µs | 215 µs | 1.66× |
| huge | find_one by {i:1} (p95) | 229 µs | 379 µs | 1.66× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 873 µs | 940 µs | 1.08× |
| huge | sort i:-1 limit 100 (p50) | 710 µs | 841 µs | 1.18× |
| huge | count {i:>=half} (p50) | 4.1 ms | 22.1 ms | 5.39× |
| huge | distinct g (p50) | 43.5 ms | 122.5 ms | 2.81× |
| huge | $group 100 buckets (p50) | 76.7 ms | 114.0 ms | 1.49× |
| huge | $match+$count over a scan (p50) | 621 µs | 22.2 ms | 35.80× |
| huge | insert_one (p50) | 144 µs | 176 µs | 1.22× |
| huge | update_one by _id (p50) | 127 µs | 172 µs | 1.35× |
| huge | delete_one by _id (p50) | 117 µs | 171 µs | 1.46× |
| huge | update_many 10% of docs (p50) | 119.2 ms | 330.5 ms | 2.77× |
| huge | create index {g:1} | 214.2 ms | 429.2 ms | 2.00× |
| huge | delete_many 10% of docs | 348.8 ms | 392.7 ms | 1.13× |
| huge | $lookup+$count orders→users (p50) | 121.3 ms | 321.0 ms | 2.65× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 17.9 ms | 24.6 ms | 1.37× |
| huge | sort s:-1 limit 100 (p50) | 71.4 ms | 87.7 ms | 1.23× |
| huge | sort s:1 no limit (p50) | 1.20 s | 1.34 s | 1.11× |
| huge | forkDatabase 500k (O(1) COW) | 300 µs | 864.1 ms | 2883.41× |
| huge | dropDatabase | 202 µs | 413 µs | 2.05× |
<!-- load at end: 1.00/1.01/0.79 -->
