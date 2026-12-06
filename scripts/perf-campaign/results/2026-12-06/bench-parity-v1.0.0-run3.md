<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 62k docs/s | 35k docs/s | 1.77× |
| small | create index {i:1} | 2.8 ms | 28.8 ms | 10.21× |
| small | find_one by {i:1} (p50) | 138 µs | 168 µs | 1.22× |
| small | find_one by {i:1} (p95) | 300 µs | 368 µs | 1.23× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 789 µs | 867 µs | 1.10× |
| small | sort i:-1 limit 100 (p50) | 711 µs | 899 µs | 1.26× |
| small | count {i:>=half} (p50) | 217 µs | 563 µs | 2.60× |
| small | distinct g (p50) | 657 µs | 1.1 ms | 1.62× |
| small | $group 100 buckets (p50) | 1.2 ms | 2.1 ms | 1.76× |
| small | $match+$count over a scan (p50) | 223 µs | 649 µs | 2.91× |
| small | insert_one (p50) | 139 µs | 150 µs | 1.08× |
| small | update_one by _id (p50) | 121 µs | 159 µs | 1.31× |
| small | delete_one by _id (p50) | 107 µs | 149 µs | 1.39× |
| small | update_many 10% of docs (p50) | 3.6 ms | 2.9 ms | 0.80× |
| small | create index {g:1} | 5.1 ms | 25.4 ms | 4.95× |
| small | delete_many 10% of docs | 1.2 ms | 3.8 ms | 3.30× |
| small | $lookup+$count orders→users (p50) | 932 µs | 3.6 ms | 3.89× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.9 ms | 1.9 ms | 1.00× |
| small | sort s:-1 limit 100 (p50) | 1.9 ms | 2.1 ms | 1.09× |
| small | sort s:1 no limit (p50) | 5.5 ms | 6.2 ms | 1.13× |
| small | dropDatabase | 207 µs | 792 µs | 3.84× |
| medium | bulk insert | 92k docs/s | 103k docs/s | 0.89× |
| medium | create index {i:1} | 112.0 ms | 139.5 ms | 1.25× |
| medium | find_one by {i:1} (p50) | 123 µs | 168 µs | 1.37× |
| medium | find_one by {i:1} (p95) | 226 µs | 396 µs | 1.76× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 632 µs | 1.1 ms | 1.77× |
| medium | sort i:-1 limit 100 (p50) | 735 µs | 1.2 ms | 1.59× |
| medium | count {i:>=half} (p50) | 1.2 ms | 10.9 ms | 9.42× |
| medium | distinct g (p50) | 21.4 ms | 42.6 ms | 1.99× |
| medium | $group 100 buckets (p50) | 22.4 ms | 53.7 ms | 2.39× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 10.9 ms | 9.89× |
| medium | insert_one (p50) | 127 µs | 167 µs | 1.31× |
| medium | update_one by _id (p50) | 116 µs | 188 µs | 1.62× |
| medium | delete_one by _id (p50) | 101 µs | 159 µs | 1.58× |
| medium | update_many 10% of docs (p50) | 60.4 ms | 125.4 ms | 2.08× |
| medium | create index {g:1} | 90.0 ms | 187.4 ms | 2.08× |
| medium | delete_many 10% of docs | 53.6 ms | 82.3 ms | 1.54× |
| medium | $lookup+$count orders→users (p50) | 56.6 ms | 136.4 ms | 2.41× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 42.1 ms | 41.0 ms | 0.98× |
| medium | sort s:-1 limit 100 (p50) | 37.7 ms | 37.1 ms | 0.99× |
| medium | sort s:1 no limit (p50) | 272.3 ms | 323.6 ms | 1.19× |
| medium | dropDatabase | 220 µs | 1.1 ms | 5.21× |
| huge | bulk insert | 92k docs/s | 101k docs/s | 0.91× |
| huge | create index {i:1} | 1.27 s | 1.25 s | 0.99× |
| huge | find_one by {i:1} (p50) | 137 µs | 253 µs | 1.84× |
| huge | find_one by {i:1} (p95) | 260 µs | 557 µs | 2.14× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 725 µs | 813 µs | 1.12× |
| huge | sort i:-1 limit 100 (p50) | 646 µs | 804 µs | 1.25× |
| huge | count {i:>=half} (p50) | 11.5 ms | 87.1 ms | 7.55× |
| huge | distinct g (p50) | 228.3 ms | 411.3 ms | 1.80× |
| huge | $group 100 buckets (p50) | 225.5 ms | 529.4 ms | 2.35× |
| huge | $match+$count over a scan (p50) | 11.2 ms | 98.1 ms | 8.76× |
| huge | insert_one (p50) | 136 µs | 157 µs | 1.15× |
| huge | update_one by _id (p50) | 118 µs | 183 µs | 1.56× |
| huge | delete_one by _id (p50) | 106 µs | 164 µs | 1.56× |
| huge | update_many 10% of docs (p50) | 682.0 ms | 1.13 s | 1.66× |
| huge | create index {g:1} | 1.13 s | 1.51 s | 1.33× |
| huge | delete_many 10% of docs | 601.1 ms | 939.4 ms | 1.56× |
| huge | $lookup+$count orders→users (p50) | 458.9 ms | 1.35 s | 2.94× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 34.3 ms | 39.0 ms | 1.14× |
| huge | sort s:-1 limit 100 (p50) | 343.1 ms | 354.3 ms | 1.03× |
| huge | sort s:1 no limit (p50) | 2.84 s | 3.52 s | 1.24× |
| huge | forkDatabase 500k (O(1) COW) | 97 µs | 1.95 s | 20132.53× |
| huge | dropDatabase | 134 µs | 842 µs | 6.29× |
