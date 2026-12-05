<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 98k docs/s | 36k docs/s | 2.73× |
| small | create index {i:1} | 1.4 ms | 26.6 ms | 19.10× |
| small | find_one by {i:1} (p50) | 118 µs | 212 µs | 1.80× |
| small | find_one by {i:1} (p95) | 305 µs | 547 µs | 1.80× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 1.1 ms | 1.2 ms | 1.13× |
| small | sort i:-1 limit 100 (p50) | 1.0 ms | 1.2 ms | 1.16× |
| small | count {i:>=half} (p50) | 224 µs | 704 µs | 3.14× |
| small | distinct g (p50) | 564 µs | 1.2 ms | 2.08× |
| small | $group 100 buckets (p50) | 1.3 ms | 2.0 ms | 1.54× |
| small | $match+$count over a scan (p50) | 216 µs | 696 µs | 3.22× |
| small | insert_one (p50) | 145 µs | 149 µs | 1.03× |
| small | update_one by _id (p50) | 113 µs | 162 µs | 1.43× |
| small | delete_one by _id (p50) | 104 µs | 127 µs | 1.22× |
| small | update_many 10% of docs (p50) | 897 µs | 2.0 ms | 2.24× |
| small | create index {g:1} | 1.2 ms | 24.3 ms | 20.34× |
| small | delete_many 10% of docs | 583 µs | 3.5 ms | 5.97× |
| small | $lookup+$count orders→users (p50) | 1.9 ms | 3.3 ms | 1.71× |
| small | project {g,s} i:>=half limit 10000 (p50) | 2.0 ms | 1.5 ms | 0.75× |
| small | sort s:-1 limit 100 (p50) | 1.7 ms | 1.8 ms | 1.09× |
| small | sort s:1 no limit (p50) | 6.0 ms | 6.0 ms | 1.00× |
| small | dropDatabase | 210 µs | 2.3 ms | 10.83× |
| medium | bulk insert | 127k docs/s | 113k docs/s | 1.12× |
| medium | create index {i:1} | 66.6 ms | 152.9 ms | 2.30× |
| medium | find_one by {i:1} (p50) | 109 µs | 158 µs | 1.45× |
| medium | find_one by {i:1} (p95) | 236 µs | 478 µs | 2.02× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 546 µs | 1.3 ms | 2.31× |
| medium | sort i:-1 limit 100 (p50) | 517 µs | 951 µs | 1.84× |
| medium | count {i:>=half} (p50) | 1.0 ms | 9.5 ms | 9.38× |
| medium | distinct g (p50) | 11.7 ms | 41.6 ms | 3.55× |
| medium | $group 100 buckets (p50) | 26.0 ms | 47.3 ms | 1.82× |
| medium | $match+$count over a scan (p50) | 4.0 ms | 8.5 ms | 2.11× |
| medium | insert_one (p50) | 299 µs | 109 µs | 0.36× |
| medium | update_one by _id (p50) | 281 µs | 134 µs | 0.48× |
| medium | delete_one by _id (p50) | 213 µs | 153 µs | 0.72× |
| medium | update_many 10% of docs (p50) | 34.4 ms | 107.8 ms | 3.14× |
| medium | create index {g:1} | 59.2 ms | 137.0 ms | 2.31× |
| medium | delete_many 10% of docs | 37.5 ms | 73.5 ms | 1.96× |
| medium | $lookup+$count orders→users (p50) | 53.3 ms | 131.7 ms | 2.47× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 30.6 ms | 38.8 ms | 1.27× |
| medium | sort s:-1 limit 100 (p50) | 30.8 ms | 37.6 ms | 1.22× |
| medium | sort s:1 no limit (p50) | 254.3 ms | 320.5 ms | 1.26× |
| medium | dropDatabase | 562 µs | 1.3 ms | 2.36× |
| huge | bulk insert | 128k docs/s | 115k docs/s | 1.11× |
| huge | create index {i:1} | 830.3 ms | 1.19 s | 1.44× |
| huge | find_one by {i:1} (p50) | 124 µs | 305 µs | 2.47× |
| huge | find_one by {i:1} (p95) | 258 µs | 783 µs | 3.04× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 646 µs | 885 µs | 1.37× |
| huge | sort i:-1 limit 100 (p50) | 618 µs | 783 µs | 1.27× |
| huge | count {i:>=half} (p50) | 11.9 ms | 89.6 ms | 7.54× |
| huge | distinct g (p50) | 135.3 ms | 434.6 ms | 3.21× |
| huge | $group 100 buckets (p50) | 218.9 ms | 493.6 ms | 2.25× |
| huge | $match+$count over a scan (p50) | 11.6 ms | 89.7 ms | 7.74× |
| huge | insert_one (p50) | 132 µs | 105 µs | 0.80× |
| huge | update_one by _id (p50) | 149 µs | 131 µs | 0.88× |
| huge | delete_one by _id (p50) | 111 µs | 157 µs | 1.42× |
| huge | update_many 10% of docs (p50) | 333.3 ms | 1.18 s | 3.53× |
| huge | create index {g:1} | 665.1 ms | 1.42 s | 2.14× |
| huge | delete_many 10% of docs | 440.6 ms | 920.7 ms | 2.09× |
| huge | $lookup+$count orders→users (p50) | 458.5 ms | 1.38 s | 3.02× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 32.8 ms | 42.6 ms | 1.30× |
| huge | sort s:-1 limit 100 (p50) | 273.0 ms | 311.7 ms | 1.14× |
| huge | sort s:1 no limit (p50) | 2.52 s | 3.67 s | 1.46× |
| huge | forkDatabase 500k (O(1) COW) | 182 µs | 2.23 s | 12264.06× |
| huge | dropDatabase | 177 µs | 395 µs | 2.23× |
