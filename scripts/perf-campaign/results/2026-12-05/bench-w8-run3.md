<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 136k docs/s | 23k docs/s | 5.81× |
| small | create index {i:1} | 1.9 ms | 36.4 ms | 18.93× |
| small | find_one by {i:1} (p50) | 112 µs | 247 µs | 2.21× |
| small | find_one by {i:1} (p95) | 197 µs | 860 µs | 4.36× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 744 µs | 1.5 ms | 2.00× |
| small | sort i:-1 limit 100 (p50) | 811 µs | 1.4 ms | 1.70× |
| small | count {i:>=half} (p50) | 130 µs | 657 µs | 5.05× |
| small | distinct g (p50) | 536 µs | 1.4 ms | 2.66× |
| small | $group 100 buckets (p50) | 1.5 ms | 3.0 ms | 2.00× |
| small | $match+$count over a scan (p50) | 203 µs | 881 µs | 4.35× |
| small | insert_one (p50) | 186 µs | 149 µs | 0.81× |
| small | update_one by _id (p50) | 194 µs | 164 µs | 0.85× |
| small | delete_one by _id (p50) | 165 µs | 131 µs | 0.79× |
| small | update_many 10% of docs (p50) | 772 µs | 2.1 ms | 2.67× |
| small | create index {g:1} | 847 µs | 27.2 ms | 32.06× |
| small | delete_many 10% of docs | 644 µs | 2.7 ms | 4.18× |
| small | $lookup+$count orders→users (p50) | 1.7 ms | 4.0 ms | 2.36× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.8 ms | 2.1 ms | 1.16× |
| small | sort s:-1 limit 100 (p50) | 1.6 ms | 2.1 ms | 1.28× |
| small | sort s:1 no limit (p50) | 5.8 ms | 7.2 ms | 1.23× |
| small | dropDatabase | 208 µs | 520 µs | 2.50× |
| medium | bulk insert | 126k docs/s | 95k docs/s | 1.33× |
| medium | create index {i:1} | 62.5 ms | 176.0 ms | 2.82× |
| medium | find_one by {i:1} (p50) | 113 µs | 190 µs | 1.68× |
| medium | find_one by {i:1} (p95) | 235 µs | 556 µs | 2.37× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 605 µs | 1.2 ms | 2.02× |
| medium | sort i:-1 limit 100 (p50) | 594 µs | 1.2 ms | 1.95× |
| medium | count {i:>=half} (p50) | 1.0 ms | 11.1 ms | 10.75× |
| medium | distinct g (p50) | 11.8 ms | 44.8 ms | 3.79× |
| medium | $group 100 buckets (p50) | 24.7 ms | 54.5 ms | 2.20× |
| medium | $match+$count over a scan (p50) | 1.3 ms | 10.2 ms | 8.06× |
| medium | insert_one (p50) | 188 µs | 152 µs | 0.81× |
| medium | update_one by _id (p50) | 133 µs | 171 µs | 1.29× |
| medium | delete_one by _id (p50) | 156 µs | 153 µs | 0.98× |
| medium | update_many 10% of docs (p50) | 29.9 ms | 112.4 ms | 3.76× |
| medium | create index {g:1} | 58.0 ms | 148.6 ms | 2.56× |
| medium | delete_many 10% of docs | 39.6 ms | 98.6 ms | 2.49× |
| medium | $lookup+$count orders→users (p50) | 45.4 ms | 138.8 ms | 3.06× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 30.2 ms | 37.9 ms | 1.25× |
| medium | sort s:-1 limit 100 (p50) | 26.7 ms | 32.2 ms | 1.21× |
| medium | sort s:1 no limit (p50) | 282.0 ms | 350.7 ms | 1.24× |
| medium | dropDatabase | 311 µs | 633 µs | 2.03× |
| huge | bulk insert | 119k docs/s | 103k docs/s | 1.15× |
| huge | create index {i:1} | 848.0 ms | 1.47 s | 1.73× |
| huge | find_one by {i:1} (p50) | 274 µs | 258 µs | 0.94× |
| huge | find_one by {i:1} (p95) | 3.7 ms | 669 µs | 0.18× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 2.2 ms | 1.7 ms | 0.78× |
| huge | sort i:-1 limit 100 (p50) | 884 µs | 1.2 ms | 1.32× |
| huge | count {i:>=half} (p50) | 13.7 ms | 109.7 ms | 8.00× |
| huge | distinct g (p50) | 138.6 ms | 428.7 ms | 3.09× |
| huge | $group 100 buckets (p50) | 265.2 ms | 532.6 ms | 2.01× |
| huge | $match+$count over a scan (p50) | 13.6 ms | 92.9 ms | 6.82× |
| huge | insert_one (p50) | 223 µs | 112 µs | 0.50× |
| huge | update_one by _id (p50) | 217 µs | 168 µs | 0.77× |
| huge | delete_one by _id (p50) | 211 µs | 150 µs | 0.71× |
| huge | update_many 10% of docs (p50) | 320.8 ms | 1.15 s | 3.58× |
| huge | create index {g:1} | 813.0 ms | 1.47 s | 1.81× |
| huge | delete_many 10% of docs | 489.8 ms | 984.3 ms | 2.01× |
| huge | $lookup+$count orders→users (p50) | 382.3 ms | 1.31 s | 3.41× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 33.6 ms | 40.8 ms | 1.21× |
| huge | sort s:-1 limit 100 (p50) | 278.7 ms | 364.4 ms | 1.31× |
| huge | sort s:1 no limit (p50) | 2.65 s | 3.41 s | 1.29× |
| huge | forkDatabase 500k (O(1) COW) | 118 µs | 1.80 s | 15350.11× |
| huge | dropDatabase | 179 µs | 661 µs | 3.69× |
