<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 8 cores, load 3.40/3.22/2.65 at start, ceiling 4.80 -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 113k docs/s | 33k docs/s | 3.40× |
| small | create index {i:1} | 1.3 ms | 25.3 ms | 19.54× |
| small | find_one by {i:1} (p50) | 131 µs | 171 µs | 1.30× |
| small | find_one by {i:1} (p95) | 253 µs | 422 µs | 1.67× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 790 µs | 965 µs | 1.22× |
| small | sort i:-1 limit 100 (p50) | 713 µs | 950 µs | 1.33× |
| small | count {i:>=half} (p50) | 207 µs | 759 µs | 3.67× |
| small | distinct g (p50) | 384 µs | 1.1 ms | 2.77× |
| small | $group 100 buckets (p50) | 1.1 ms | 2.3 ms | 2.14× |
| small | $match+$count over a scan (p50) | 163 µs | 644 µs | 3.94× |
| small | insert_one (p50) | 154 µs | 176 µs | 1.15× |
| small | update_one by _id (p50) | 136 µs | 181 µs | 1.33× |
| small | delete_one by _id (p50) | 124 µs | 171 µs | 1.37× |
| small | update_many 10% of docs (p50) | 706 µs | 2.4 ms | 3.44× |
| small | create index {g:1} | 1.1 ms | 25.9 ms | 24.45× |
| small | delete_many 10% of docs | 516 µs | 3.3 ms | 6.37× |
| small | $lookup+$count orders→users (p50) | 1.1 ms | 4.1 ms | 3.53× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.4 ms | 2.1 ms | 1.56× |
| small | sort s:-1 limit 100 (p50) | 1.6 ms | 2.1 ms | 1.29× |
| small | sort s:1 no limit (p50) | 5.5 ms | 6.5 ms | 1.17× |
| small | dropDatabase | 222 µs | 885 µs | 3.99× |
| medium | bulk insert | 131k docs/s | 111k docs/s | 1.18× |
| medium | create index {i:1} | 62.9 ms | 137.2 ms | 2.18× |
| medium | find_one by {i:1} (p50) | 125 µs | 169 µs | 1.35× |
| medium | find_one by {i:1} (p95) | 258 µs | 438 µs | 1.70× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 705 µs | 943 µs | 1.34× |
| medium | sort i:-1 limit 100 (p50) | 625 µs | 905 µs | 1.45× |
| medium | count {i:>=half} (p50) | 1.2 ms | 8.7 ms | 7.53× |
| medium | distinct g (p50) | 12.8 ms | 38.4 ms | 3.00× |
| medium | $group 100 buckets (p50) | 23.4 ms | 48.1 ms | 2.06× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 8.8 ms | 7.81× |
| medium | insert_one (p50) | 142 µs | 163 µs | 1.15× |
| medium | update_one by _id (p50) | 130 µs | 169 µs | 1.29× |
| medium | delete_one by _id (p50) | 116 µs | 162 µs | 1.39× |
| medium | update_many 10% of docs (p50) | 28.9 ms | 102.9 ms | 3.56× |
| medium | create index {g:1} | 56.6 ms | 135.5 ms | 2.39× |
| medium | delete_many 10% of docs | 38.9 ms | 88.7 ms | 2.28× |
| medium | $lookup+$count orders→users (p50) | 51.8 ms | 117.7 ms | 2.27× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 27.9 ms | 31.8 ms | 1.14× |
| medium | sort s:-1 limit 100 (p50) | 25.3 ms | 29.7 ms | 1.17× |
| medium | sort s:1 no limit (p50) | 235.4 ms | 288.2 ms | 1.22× |
| medium | dropDatabase | 220 µs | 969 µs | 4.40× |
| huge | bulk insert | 138k docs/s | 117k docs/s | 1.18× |
| huge | create index {i:1} | 690.5 ms | 1.14 s | 1.64× |
| huge | find_one by {i:1} (p50) | 134 µs | 262 µs | 1.95× |
| huge | find_one by {i:1} (p95) | 276 µs | 554 µs | 2.01× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 721 µs | 945 µs | 1.31× |
| huge | sort i:-1 limit 100 (p50) | 618 µs | 780 µs | 1.26× |
| huge | count {i:>=half} (p50) | 10.1 ms | 79.2 ms | 7.81× |
| huge | distinct g (p50) | 113.6 ms | 370.1 ms | 3.26× |
| huge | $group 100 buckets (p50) | 213.6 ms | 444.8 ms | 2.08× |
| huge | $match+$count over a scan (p50) | 10.8 ms | 79.6 ms | 7.40× |
| huge | insert_one (p50) | 149 µs | 166 µs | 1.12× |
| huge | update_one by _id (p50) | 137 µs | 179 µs | 1.30× |
| huge | delete_one by _id (p50) | 120 µs | 170 µs | 1.41× |
| huge | update_many 10% of docs (p50) | 294.3 ms | 976.9 ms | 3.32× |
| huge | create index {g:1} | 667.0 ms | 1.26 s | 1.90× |
| huge | delete_many 10% of docs | 462.5 ms | 828.2 ms | 1.79× |
| huge | $lookup+$count orders→users (p50) | 424.6 ms | 1.18 s | 2.79× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 25.7 ms | 32.3 ms | 1.26× |
| huge | sort s:-1 limit 100 (p50) | 225.9 ms | 289.0 ms | 1.28× |
| huge | sort s:1 no limit (p50) | 2.33 s | 3.10 s | 1.33× |
| huge | forkDatabase 500k (O(1) COW) | 113 µs | 1.73 s | 15402.80× |
| huge | dropDatabase | 109 µs | 826 µs | 7.55× |
<!-- load at end: 3.30/3.19/2.73 -->
