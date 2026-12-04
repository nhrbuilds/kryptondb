<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| medium | bulk insert | 86k docs/s | 81k docs/s | 1.06× |
| medium | create index {i:1} | 115.9 ms | 198.3 ms | 1.71× |
| medium | find_one by {i:1} (p50) | 142 µs | 198 µs | 1.39× |
| medium | find_one by {i:1} (p95) | 323 µs | 735 µs | 2.28× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 916 µs | 1.2 ms | 1.29× |
| medium | sort i:-1 limit 100 (p50) | 783 µs | 876 µs | 1.12× |
| medium | count {i:>=half} (p50) | 1.3 ms | 10.8 ms | 8.01× |
| medium | distinct g (p50) | 20.8 ms | 45.4 ms | 2.18× |
| medium | $group 100 buckets (p50) | 22.7 ms | 50.4 ms | 2.22× |
| medium | $match+$count over a scan (p50) | 1.4 ms | 9.9 ms | 6.94× |
| medium | insert_one (p50) | 128 µs | 161 µs | 1.26× |
| medium | update_one by _id (p50) | 110 µs | 156 µs | 1.41× |
| medium | delete_one by _id (p50) | 107 µs | 143 µs | 1.34× |
| medium | update_many 10% of docs (p50) | 67.5 ms | 114.7 ms | 1.70× |
| medium | create index {g:1} | 106.0 ms | 150.1 ms | 1.42× |
| medium | delete_many 10% of docs | 57.0 ms | 118.5 ms | 2.08× |
| medium | $lookup+$count orders→users (p50) | 52.4 ms | 154.1 ms | 2.94× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 40.7 ms | 41.1 ms | 1.01× |
| medium | sort s:-1 limit 100 (p50) | 32.9 ms | 33.9 ms | 1.03× |
| medium | sort s:1 no limit (p50) | 272.7 ms | 349.9 ms | 1.28× |
| medium | dropDatabase | 186 µs | 4.5 ms | 24.45× |
| huge | bulk insert | 89k docs/s | 87k docs/s | 1.02× |
| huge | create index {i:1} | 1.41 s | 1.35 s | 0.96× |
| huge | find_one by {i:1} (p50) | 123 µs | 256 µs | 2.09× |
| huge | find_one by {i:1} (p95) | 299 µs | 789 µs | 2.64× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 657 µs | 808 µs | 1.23× |
| huge | sort i:-1 limit 100 (p50) | 1.1 ms | 1.2 ms | 1.12× |
| huge | count {i:>=half} (p50) | 11.4 ms | 89.0 ms | 7.84× |
| huge | distinct g (p50) | 203.4 ms | 427.2 ms | 2.10× |
| huge | $group 100 buckets (p50) | 245.2 ms | 536.8 ms | 2.19× |
| huge | $match+$count over a scan (p50) | 11.1 ms | 94.2 ms | 8.47× |
| huge | insert_one (p50) | 137 µs | 146 µs | 1.07× |
| huge | update_one by _id (p50) | 112 µs | 203 µs | 1.80× |
| huge | delete_one by _id (p50) | 115 µs | 211 µs | 1.82× |
| huge | update_many 10% of docs (p50) | 704.8 ms | 1.25 s | 1.77× |
| huge | create index {g:1} | 1.07 s | 1.49 s | 1.39× |
| huge | delete_many 10% of docs | 599.4 ms | 1.08 s | 1.80× |
| huge | $lookup+$count orders→users (p50) | 467.0 ms | 1.45 s | 3.10× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 40.6 ms | 37.9 ms | 0.93× |
| huge | sort s:-1 limit 100 (p50) | 296.8 ms | 353.1 ms | 1.19× |
| huge | sort s:1 no limit (p50) | 2.84 s | 3.61 s | 1.27× |
| huge | forkDatabase 500k (O(1) COW) | 360 µs | 2.20 s | 6130.31× |
| huge | dropDatabase | 242 µs | 1.6 ms | 6.58× |
