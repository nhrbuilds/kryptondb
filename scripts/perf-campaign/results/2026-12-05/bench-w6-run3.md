<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 116k docs/s | 33k docs/s | 3.50× |
| small | create index {i:1} | 1.7 ms | 24.5 ms | 14.20× |
| small | find_one by {i:1} (p50) | 165 µs | 176 µs | 1.06× |
| small | find_one by {i:1} (p95) | 245 µs | 351 µs | 1.43× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 952 µs | 861 µs | 0.90× |
| small | sort i:-1 limit 100 (p50) | 821 µs | 944 µs | 1.15× |
| small | count {i:>=half} (p50) | 195 µs | 427 µs | 2.18× |
| small | distinct g (p50) | 615 µs | 1.0 ms | 1.69× |
| small | $group 100 buckets (p50) | 1.3 ms | 1.9 ms | 1.49× |
| small | $match+$count over a scan (p50) | 198 µs | 576 µs | 2.92× |
| small | insert_one (p50) | 172 µs | 129 µs | 0.75× |
| small | update_one by _id (p50) | 162 µs | 150 µs | 0.92× |
| small | delete_one by _id (p50) | 156 µs | 135 µs | 0.87× |
| small | update_many 10% of docs (p50) | 1.4 ms | 2.1 ms | 1.47× |
| small | create index {g:1} | 1.7 ms | 38.5 ms | 22.71× |
| small | delete_many 10% of docs | 984 µs | 13.3 ms | 13.49× |
| small | $lookup+$count orders→users (p50) | 1.0 ms | 6.9 ms | 6.70× |
| small | project {g,s} i:>=half limit 10000 (p50) | 2.0 ms | 3.2 ms | 1.63× |
| small | sort s:-1 limit 100 (p50) | 2.0 ms | 3.9 ms | 1.93× |
| small | sort s:1 no limit (p50) | 5.9 ms | 11.2 ms | 1.89× |
| small | dropDatabase | 283 µs | 1.1 ms | 3.78× |
| medium | bulk insert | 116k docs/s | 102k docs/s | 1.13× |
| medium | create index {i:1} | 75.5 ms | 143.4 ms | 1.90× |
| medium | find_one by {i:1} (p50) | 127 µs | 223 µs | 1.75× |
| medium | find_one by {i:1} (p95) | 221 µs | 677 µs | 3.06× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 640 µs | 1.1 ms | 1.77× |
| medium | sort i:-1 limit 100 (p50) | 749 µs | 877 µs | 1.17× |
| medium | count {i:>=half} (p50) | 1.4 ms | 9.3 ms | 6.71× |
| medium | distinct g (p50) | 13.3 ms | 38.3 ms | 2.89× |
| medium | $group 100 buckets (p50) | 26.1 ms | 43.1 ms | 1.65× |
| medium | $match+$count over a scan (p50) | 1.3 ms | 8.4 ms | 6.33× |
| medium | insert_one (p50) | 155 µs | 149 µs | 0.96× |
| medium | update_one by _id (p50) | 140 µs | 161 µs | 1.15× |
| medium | delete_one by _id (p50) | 109 µs | 197 µs | 1.80× |
| medium | update_many 10% of docs (p50) | 32.8 ms | 110.4 ms | 3.37× |
| medium | create index {g:1} | 63.8 ms | 144.9 ms | 2.27× |
| medium | delete_many 10% of docs | 41.2 ms | 85.8 ms | 2.08× |
| medium | $lookup+$count orders→users (p50) | 40.0 ms | 132.2 ms | 3.31× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 27.0 ms | 32.0 ms | 1.19× |
| medium | sort s:-1 limit 100 (p50) | 25.2 ms | 34.8 ms | 1.38× |
| medium | sort s:1 no limit (p50) | 260.5 ms | 309.5 ms | 1.19× |
| medium | dropDatabase | 287 µs | 1.1 ms | 3.75× |
| huge | bulk insert | 137k docs/s | 113k docs/s | 1.21× |
| huge | create index {i:1} | 853.0 ms | 1.30 s | 1.53× |
| huge | find_one by {i:1} (p50) | 128 µs | 250 µs | 1.95× |
| huge | find_one by {i:1} (p95) | 222 µs | 496 µs | 2.23× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 712 µs | 884 µs | 1.24× |
| huge | sort i:-1 limit 100 (p50) | 690 µs | 1.1 ms | 1.57× |
| huge | count {i:>=half} (p50) | 10.6 ms | 84.7 ms | 7.95× |
| huge | distinct g (p50) | 108.0 ms | 401.2 ms | 3.71× |
| huge | $group 100 buckets (p50) | 229.4 ms | 464.6 ms | 2.03× |
| huge | $match+$count over a scan (p50) | 10.4 ms | 79.3 ms | 7.62× |
| huge | insert_one (p50) | 153 µs | 133 µs | 0.87× |
| huge | update_one by _id (p50) | 133 µs | 150 µs | 1.12× |
| huge | delete_one by _id (p50) | 117 µs | 144 µs | 1.23× |
| huge | update_many 10% of docs (p50) | 323.6 ms | 1.13 s | 3.49× |
| huge | create index {g:1} | 771.4 ms | 1.32 s | 1.70× |
| huge | delete_many 10% of docs | 449.6 ms | 900.3 ms | 2.00× |
| huge | $lookup+$count orders→users (p50) | 377.8 ms | 1.31 s | 3.46× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 29.6 ms | 33.5 ms | 1.13× |
| huge | sort s:-1 limit 100 (p50) | 232.7 ms | 311.7 ms | 1.34× |
| huge | sort s:1 no limit (p50) | 2.43 s | 3.20 s | 1.32× |
| huge | forkDatabase 500k (O(1) COW) | 150 µs | 1.98 s | 13182.90× |
| huge | dropDatabase | 125 µs | 783 µs | 6.25× |
