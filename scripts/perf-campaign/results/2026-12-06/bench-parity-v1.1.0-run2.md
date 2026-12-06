<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 94k docs/s | 33k docs/s | 2.81× |
| small | create index {i:1} | 1.9 ms | 25.2 ms | 13.55× |
| small | find_one by {i:1} (p50) | 113 µs | 172 µs | 1.52× |
| small | find_one by {i:1} (p95) | 173 µs | 338 µs | 1.96× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 629 µs | 1000 µs | 1.59× |
| small | sort i:-1 limit 100 (p50) | 624 µs | 1.1 ms | 1.74× |
| small | count {i:>=half} (p50) | 133 µs | 637 µs | 4.79× |
| small | distinct g (p50) | 359 µs | 1.1 ms | 3.05× |
| small | $group 100 buckets (p50) | 943 µs | 2.3 ms | 2.43× |
| small | $match+$count over a scan (p50) | 127 µs | 748 µs | 5.88× |
| small | insert_one (p50) | 129 µs | 171 µs | 1.32× |
| small | update_one by _id (p50) | 118 µs | 173 µs | 1.47× |
| small | delete_one by _id (p50) | 104 µs | 191 µs | 1.84× |
| small | update_many 10% of docs (p50) | 1.1 ms | 3.1 ms | 2.97× |
| small | create index {g:1} | 1.6 ms | 27.6 ms | 17.20× |
| small | delete_many 10% of docs | 792 µs | 4.5 ms | 5.66× |
| small | $lookup+$count orders→users (p50) | 1.8 ms | 4.0 ms | 2.28× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.6 ms | 2.2 ms | 1.39× |
| small | sort s:-1 limit 100 (p50) | 1.7 ms | 2.4 ms | 1.44× |
| small | sort s:1 no limit (p50) | 5.9 ms | 6.9 ms | 1.16× |
| small | dropDatabase | 220 µs | 853 µs | 3.87× |
| medium | bulk insert | 112k docs/s | 104k docs/s | 1.08× |
| medium | create index {i:1} | 78.0 ms | 134.8 ms | 1.73× |
| medium | find_one by {i:1} (p50) | 114 µs | 166 µs | 1.46× |
| medium | find_one by {i:1} (p95) | 165 µs | 328 µs | 2.00× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 898 µs | 874 µs | 0.97× |
| medium | sort i:-1 limit 100 (p50) | 654 µs | 817 µs | 1.25× |
| medium | count {i:>=half} (p50) | 1.2 ms | 8.7 ms | 7.40× |
| medium | distinct g (p50) | 12.8 ms | 41.7 ms | 3.26× |
| medium | $group 100 buckets (p50) | 23.9 ms | 53.3 ms | 2.23× |
| medium | $match+$count over a scan (p50) | 1.2 ms | 10.9 ms | 9.26× |
| medium | insert_one (p50) | 116 µs | 132 µs | 1.14× |
| medium | update_one by _id (p50) | 114 µs | 154 µs | 1.35× |
| medium | delete_one by _id (p50) | 106 µs | 181 µs | 1.71× |
| medium | update_many 10% of docs (p50) | 29.8 ms | 110.7 ms | 3.71× |
| medium | create index {g:1} | 56.9 ms | 142.2 ms | 2.50× |
| medium | delete_many 10% of docs | 39.0 ms | 81.6 ms | 2.09× |
| medium | $lookup+$count orders→users (p50) | 55.3 ms | 123.7 ms | 2.24× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 33.4 ms | 38.6 ms | 1.16× |
| medium | sort s:-1 limit 100 (p50) | 29.7 ms | 38.0 ms | 1.28× |
| medium | sort s:1 no limit (p50) | 277.1 ms | 331.0 ms | 1.19× |
| medium | dropDatabase | 237 µs | 780 µs | 3.30× |
| huge | bulk insert | 120k docs/s | 102k docs/s | 1.18× |
| huge | create index {i:1} | 853.0 ms | 1.21 s | 1.42× |
| huge | find_one by {i:1} (p50) | 135 µs | 322 µs | 2.39× |
| huge | find_one by {i:1} (p95) | 282 µs | 675 µs | 2.39× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 671 µs | 1.1 ms | 1.61× |
| huge | sort i:-1 limit 100 (p50) | 974 µs | 1.1 ms | 1.16× |
| huge | count {i:>=half} (p50) | 11.5 ms | 97.1 ms | 8.44× |
| huge | distinct g (p50) | 141.5 ms | 406.7 ms | 2.87× |
| huge | $group 100 buckets (p50) | 261.4 ms | 500.9 ms | 1.92× |
| huge | $match+$count over a scan (p50) | 12.2 ms | 89.3 ms | 7.34× |
| huge | insert_one (p50) | 151 µs | 136 µs | 0.90× |
| huge | update_one by _id (p50) | 140 µs | 172 µs | 1.23× |
| huge | delete_one by _id (p50) | 151 µs | 140 µs | 0.93× |
| huge | update_many 10% of docs (p50) | 345.9 ms | 1.14 s | 3.31× |
| huge | create index {g:1} | 680.7 ms | 1.38 s | 2.03× |
| huge | delete_many 10% of docs | 466.8 ms | 888.8 ms | 1.90× |
| huge | $lookup+$count orders→users (p50) | 520.6 ms | 1.38 s | 2.65× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 31.0 ms | 38.4 ms | 1.24× |
| huge | sort s:-1 limit 100 (p50) | 243.8 ms | 348.7 ms | 1.43× |
| huge | sort s:1 no limit (p50) | 2.73 s | 3.47 s | 1.27× |
| huge | forkDatabase 500k (O(1) COW) | 132 µs | 1.93 s | 14648.25× |
| huge | dropDatabase | 99 µs | 985 µs | 9.95× |
