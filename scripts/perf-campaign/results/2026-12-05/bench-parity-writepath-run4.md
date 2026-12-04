<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| medium | bulk insert | 80k docs/s | 78k docs/s | 1.03× |
| medium | create index {i:1} | 113.6 ms | 141.5 ms | 1.25× |
| medium | find_one by {i:1} (p50) | 159 µs | 201 µs | 1.26× |
| medium | find_one by {i:1} (p95) | 452 µs | 660 µs | 1.46× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 832 µs | 908 µs | 1.09× |
| medium | sort i:-1 limit 100 (p50) | 997 µs | 1.4 ms | 1.45× |
| medium | count {i:>=half} (p50) | 1.3 ms | 12.2 ms | 9.71× |
| medium | distinct g (p50) | 22.8 ms | 50.8 ms | 2.22× |
| medium | $group 100 buckets (p50) | 23.8 ms | 61.0 ms | 2.56× |
| medium | $match+$count over a scan (p50) | 1.0 ms | 10.4 ms | 10.40× |
| medium | insert_one (p50) | 128 µs | 130 µs | 1.01× |
| medium | update_one by _id (p50) | 142 µs | 154 µs | 1.09× |
| medium | delete_one by _id (p50) | 114 µs | 162 µs | 1.41× |
| medium | update_many 10% of docs (p50) | 63.3 ms | 105.8 ms | 1.67× |
| medium | create index {g:1} | 92.5 ms | 124.1 ms | 1.34× |
| medium | delete_many 10% of docs | 53.4 ms | 85.2 ms | 1.60× |
| medium | $lookup+$count orders→users (p50) | 52.9 ms | 139.5 ms | 2.64× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 37.6 ms | 42.0 ms | 1.12× |
| medium | sort s:-1 limit 100 (p50) | 33.4 ms | 36.7 ms | 1.10× |
| medium | sort s:1 no limit (p50) | 287.3 ms | 388.3 ms | 1.35× |
| medium | dropDatabase | 512 µs | 1.2 ms | 2.30× |
| huge | bulk insert | 90k docs/s | 98k docs/s | 0.92× |
| huge | create index {i:1} | 1.16 s | 1.35 s | 1.17× |
| huge | find_one by {i:1} (p50) | 144 µs | 275 µs | 1.91× |
| huge | find_one by {i:1} (p95) | 368 µs | 928 µs | 2.52× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 1.0 ms | 1.1 ms | 1.02× |
| huge | sort i:-1 limit 100 (p50) | 675 µs | 891 µs | 1.32× |
| huge | count {i:>=half} (p50) | 12.9 ms | 97.6 ms | 7.55× |
| huge | distinct g (p50) | 228.2 ms | 422.6 ms | 1.85× |
| huge | $group 100 buckets (p50) | 259.9 ms | 520.5 ms | 2.00× |
| huge | $match+$count over a scan (p50) | 13.2 ms | 86.6 ms | 6.58× |
| huge | insert_one (p50) | 169 µs | 170 µs | 1.01× |
| huge | update_one by _id (p50) | 142 µs | 155 µs | 1.09× |
| huge | delete_one by _id (p50) | 138 µs | 163 µs | 1.18× |
| huge | update_many 10% of docs (p50) | 740.2 ms | 1.17 s | 1.57× |
| huge | create index {g:1} | 1.17 s | 1.45 s | 1.24× |
| huge | delete_many 10% of docs | 610.3 ms | 993.8 ms | 1.63× |
| huge | $lookup+$count orders→users (p50) | 528.5 ms | 1.49 s | 2.83× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 40.0 ms | 37.4 ms | 0.94× |
| huge | sort s:-1 limit 100 (p50) | 306.7 ms | 361.6 ms | 1.18× |
| huge | sort s:1 no limit (p50) | 2.95 s | 3.60 s | 1.22× |
| huge | forkDatabase 500k (O(1) COW) | 247 µs | 2.16 s | 8736.86× |
| huge | dropDatabase | 170 µs | 495 µs | 2.92× |
