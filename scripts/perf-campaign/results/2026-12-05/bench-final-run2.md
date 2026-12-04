<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| huge | bulk insert | 116k docs/s | 109k docs/s | 1.06× |
| huge | create index {i:1} | 1.10 s | 1.18 s | 1.07× |
| huge | find_one by {i:1} (p50) | 103 µs | 240 µs | 2.32× |
| huge | find_one by {i:1} (p95) | 191 µs | 612 µs | 3.20× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 581 µs | 825 µs | 1.42× |
| huge | sort i:-1 limit 100 (p50) | 864 µs | 842 µs | 0.98× |
| huge | count {i:>=half} (p50) | 10.6 ms | 86.3 ms | 8.18× |
| huge | distinct g (p50) | 185.9 ms | 443.1 ms | 2.38× |
| huge | $group 100 buckets (p50) | 211.5 ms | 532.9 ms | 2.52× |
| huge | $match+$count over a scan (p50) | 10.9 ms | 96.2 ms | 8.83× |
| huge | insert_one (p50) | 130 µs | 156 µs | 1.20× |
| huge | update_one by _id (p50) | 115 µs | 185 µs | 1.61× |
| huge | delete_one by _id (p50) | 105 µs | 188 µs | 1.79× |
| huge | update_many 10% of docs (p50) | 509.1 ms | 1.21 s | 2.38× |
| huge | create index {g:1} | 973.8 ms | 1.45 s | 1.49× |
| huge | delete_many 10% of docs | 547.4 ms | 929.2 ms | 1.70× |
| huge | $lookup+$count orders→users (p50) | 470.7 ms | 1.35 s | 2.86× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 33.0 ms | 39.2 ms | 1.19× |
| huge | sort s:-1 limit 100 (p50) | 264.6 ms | 341.5 ms | 1.29× |
| huge | sort s:1 no limit (p50) | 2.45 s | 3.39 s | 1.38× |
| huge | forkDatabase 500k (O(1) COW) | 107 µs | 2.15 s | 20166.89× |
| huge | dropDatabase | 118 µs | 408 µs | 3.46× |
