<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 8 cores, load 3.36/3.37/4.36 at start, ceiling 4.80 -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 111k docs/s | 36k docs/s | 3.11× |
| small | create index {i:1} | 1.3 ms | 25.5 ms | 18.93× |
| small | find_one by {i:1} (p50) | 135 µs | 159 µs | 1.18× |
| small | find_one by {i:1} (p95) | 387 µs | 345 µs | 0.89× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 782 µs | 859 µs | 1.10× |
| small | sort i:-1 limit 100 (p50) | 862 µs | 887 µs | 1.03× |
| small | count {i:>=half} (p50) | 204 µs | 473 µs | 2.32× |
| small | distinct g (p50) | 402 µs | 1.0 ms | 2.51× |
| small | $group 100 buckets (p50) | 1.1 ms | 2.0 ms | 1.85× |
| small | $match+$count over a scan (p50) | 187 µs | 592 µs | 3.17× |
| small | insert_one (p50) | 143 µs | 144 µs | 1.01× |
| small | update_one by _id (p50) | 120 µs | 149 µs | 1.24× |
| small | delete_one by _id (p50) | 116 µs | 143 µs | 1.24× |
| small | update_many 10% of docs (p50) | 729 µs | 2.3 ms | 3.09× |
| small | create index {g:1} | 1.1 ms | 26.4 ms | 24.25× |
| small | delete_many 10% of docs | 584 µs | 3.4 ms | 5.80× |
| small | $lookup+$count orders→users (p50) | 877 µs | 3.8 ms | 4.30× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.3 ms | 2.0 ms | 1.54× |
| small | sort s:-1 limit 100 (p50) | 1.6 ms | 2.2 ms | 1.40× |
| small | sort s:1 no limit (p50) | 5.4 ms | 6.3 ms | 1.16× |
| small | dropDatabase | 367 µs | 1.2 ms | 3.32× |
| medium | bulk insert | 136k docs/s | 113k docs/s | 1.20× |
| medium | create index {i:1} | 60.5 ms | 134.0 ms | 2.22× |
| medium | find_one by {i:1} (p50) | 112 µs | 146 µs | 1.31× |
| medium | find_one by {i:1} (p95) | 204 µs | 314 µs | 1.54× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 699 µs | 836 µs | 1.20× |
| medium | sort i:-1 limit 100 (p50) | 672 µs | 858 µs | 1.28× |
| medium | count {i:>=half} (p50) | 1.1 ms | 8.6 ms | 7.69× |
| medium | distinct g (p50) | 11.8 ms | 37.5 ms | 3.19× |
| medium | $group 100 buckets (p50) | 22.1 ms | 44.0 ms | 1.99× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 8.6 ms | 8.05× |
| medium | insert_one (p50) | 119 µs | 130 µs | 1.09× |
| medium | update_one by _id (p50) | 108 µs | 138 µs | 1.27× |
| medium | delete_one by _id (p50) | 103 µs | 141 µs | 1.37× |
| medium | update_many 10% of docs (p50) | 27.1 ms | 100.3 ms | 3.70× |
| medium | create index {g:1} | 54.0 ms | 134.1 ms | 2.48× |
| medium | delete_many 10% of docs | 36.1 ms | 79.9 ms | 2.21× |
| medium | $lookup+$count orders→users (p50) | 45.8 ms | 132.3 ms | 2.89× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 25.2 ms | 32.1 ms | 1.28× |
| medium | sort s:-1 limit 100 (p50) | 25.5 ms | 31.2 ms | 1.22× |
| medium | sort s:1 no limit (p50) | 234.9 ms | 313.6 ms | 1.33× |
| medium | dropDatabase | 262 µs | 1.1 ms | 4.10× |
| huge | bulk insert | 133k docs/s | 116k docs/s | 1.14× |
| huge | create index {i:1} | 684.2 ms | 1.16 s | 1.70× |
| huge | find_one by {i:1} (p50) | 115 µs | 251 µs | 2.17× |
| huge | find_one by {i:1} (p95) | 200 µs | 600 µs | 3.00× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 850 µs | 974 µs | 1.15× |
| huge | sort i:-1 limit 100 (p50) | 604 µs | 998 µs | 1.65× |
| huge | count {i:>=half} (p50) | 11.0 ms | 79.8 ms | 7.24× |
| huge | distinct g (p50) | 111.1 ms | 374.7 ms | 3.37× |
| huge | $group 100 buckets (p50) | 211.9 ms | 433.7 ms | 2.05× |
| huge | $match+$count over a scan (p50) | 10.5 ms | 82.8 ms | 7.87× |
| huge | insert_one (p50) | 133 µs | 130 µs | 0.98× |
| huge | update_one by _id (p50) | 116 µs | 136 µs | 1.17× |
| huge | delete_one by _id (p50) | 105 µs | 139 µs | 1.32× |
| huge | update_many 10% of docs (p50) | 283.8 ms | 1.06 s | 3.72× |
| huge | create index {g:1} | 647.5 ms | 1.41 s | 2.17× |
| huge | delete_many 10% of docs | 457.2 ms | 864.6 ms | 1.89× |
| huge | $lookup+$count orders→users (p50) | 408.2 ms | 1.16 s | 2.83× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 26.3 ms | 32.2 ms | 1.23× |
| huge | sort s:-1 limit 100 (p50) | 243.7 ms | 291.7 ms | 1.20× |
| huge | sort s:1 no limit (p50) | 2.35 s | 3.13 s | 1.33× |
| huge | forkDatabase 500k (O(1) COW) | 143 µs | 1.74 s | 12183.81× |
| huge | dropDatabase | 108 µs | 915 µs | 8.46× |
<!-- load at end: 2.77/3.13/4.12 -->
