<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 8 cores, load 3.30/3.19/2.73 at start, ceiling 4.80 -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 116k docs/s | 33k docs/s | 3.47× |
| small | create index {i:1} | 1.1 ms | 24.3 ms | 21.53× |
| small | find_one by {i:1} (p50) | 125 µs | 163 µs | 1.30× |
| small | find_one by {i:1} (p95) | 264 µs | 395 µs | 1.50× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 736 µs | 918 µs | 1.25× |
| small | sort i:-1 limit 100 (p50) | 706 µs | 948 µs | 1.34× |
| small | count {i:>=half} (p50) | 188 µs | 716 µs | 3.81× |
| small | distinct g (p50) | 364 µs | 1.0 ms | 2.79× |
| small | $group 100 buckets (p50) | 946 µs | 2.1 ms | 2.23× |
| small | $match+$count over a scan (p50) | 128 µs | 660 µs | 5.16× |
| small | insert_one (p50) | 142 µs | 171 µs | 1.20× |
| small | update_one by _id (p50) | 128 µs | 176 µs | 1.37× |
| small | delete_one by _id (p50) | 116 µs | 166 µs | 1.43× |
| small | update_many 10% of docs (p50) | 679 µs | 2.6 ms | 3.83× |
| small | create index {g:1} | 1.3 ms | 26.8 ms | 21.20× |
| small | delete_many 10% of docs | 575 µs | 3.6 ms | 6.33× |
| small | $lookup+$count orders→users (p50) | 777 µs | 3.7 ms | 4.82× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.3 ms | 2.0 ms | 1.54× |
| small | sort s:-1 limit 100 (p50) | 1.5 ms | 2.1 ms | 1.36× |
| small | sort s:1 no limit (p50) | 5.3 ms | 6.4 ms | 1.20× |
| small | dropDatabase | 169 µs | 1.2 ms | 6.94× |
| medium | bulk insert | 132k docs/s | 97k docs/s | 1.37× |
| medium | create index {i:1} | 62.1 ms | 138.9 ms | 2.24× |
| medium | find_one by {i:1} (p50) | 133 µs | 179 µs | 1.34× |
| medium | find_one by {i:1} (p95) | 232 µs | 487 µs | 2.10× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 692 µs | 965 µs | 1.40× |
| medium | sort i:-1 limit 100 (p50) | 616 µs | 816 µs | 1.33× |
| medium | count {i:>=half} (p50) | 1.2 ms | 9.0 ms | 7.53× |
| medium | distinct g (p50) | 11.8 ms | 38.5 ms | 3.27× |
| medium | $group 100 buckets (p50) | 23.1 ms | 45.1 ms | 1.95× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 8.6 ms | 7.53× |
| medium | insert_one (p50) | 148 µs | 171 µs | 1.15× |
| medium | update_one by _id (p50) | 128 µs | 172 µs | 1.34× |
| medium | delete_one by _id (p50) | 119 µs | 167 µs | 1.40× |
| medium | update_many 10% of docs (p50) | 27.5 ms | 100.2 ms | 3.64× |
| medium | create index {g:1} | 52.9 ms | 138.6 ms | 2.62× |
| medium | delete_many 10% of docs | 38.1 ms | 88.2 ms | 2.31× |
| medium | $lookup+$count orders→users (p50) | 48.8 ms | 124.0 ms | 2.54× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 25.1 ms | 32.1 ms | 1.28× |
| medium | sort s:-1 limit 100 (p50) | 24.7 ms | 30.5 ms | 1.24× |
| medium | sort s:1 no limit (p50) | 238.7 ms | 293.5 ms | 1.23× |
| medium | dropDatabase | 223 µs | 792 µs | 3.56× |
| huge | bulk insert | 139k docs/s | 117k docs/s | 1.19× |
| huge | create index {i:1} | 683.7 ms | 1.17 s | 1.71× |
| huge | find_one by {i:1} (p50) | 137 µs | 264 µs | 1.94× |
| huge | find_one by {i:1} (p95) | 347 µs | 610 µs | 1.76× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 747 µs | 956 µs | 1.28× |
| huge | sort i:-1 limit 100 (p50) | 624 µs | 807 µs | 1.29× |
| huge | count {i:>=half} (p50) | 9.7 ms | 81.2 ms | 8.33× |
| huge | distinct g (p50) | 115.7 ms | 376.3 ms | 3.25× |
| huge | $group 100 buckets (p50) | 216.6 ms | 438.3 ms | 2.02× |
| huge | $match+$count over a scan (p50) | 10.7 ms | 79.7 ms | 7.42× |
| huge | insert_one (p50) | 153 µs | 165 µs | 1.08× |
| huge | update_one by _id (p50) | 137 µs | 173 µs | 1.26× |
| huge | delete_one by _id (p50) | 124 µs | 162 µs | 1.30× |
| huge | update_many 10% of docs (p50) | 292.9 ms | 988.4 ms | 3.37× |
| huge | create index {g:1} | 643.6 ms | 1.28 s | 1.99× |
| huge | delete_many 10% of docs | 459.5 ms | 865.3 ms | 1.88× |
| huge | $lookup+$count orders→users (p50) | 428.5 ms | 1.18 s | 2.75× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 27.9 ms | 34.0 ms | 1.22× |
| huge | sort s:-1 limit 100 (p50) | 261.2 ms | 285.6 ms | 1.09× |
| huge | sort s:1 no limit (p50) | 2.34 s | 3.12 s | 1.33× |
| huge | forkDatabase 500k (O(1) COW) | 111 µs | 1.74 s | 15641.28× |
| huge | dropDatabase | 108 µs | 554 µs | 5.14× |
<!-- load at end: 3.08/3.15/2.79 -->
