<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 8 cores, load 3.08/3.15/2.79 at start, ceiling 4.80 -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 107k docs/s | 35k docs/s | 3.09× |
| small | create index {i:1} | 1.8 ms | 23.6 ms | 12.96× |
| small | find_one by {i:1} (p50) | 129 µs | 167 µs | 1.30× |
| small | find_one by {i:1} (p95) | 219 µs | 397 µs | 1.81× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 789 µs | 1.0 ms | 1.32× |
| small | sort i:-1 limit 100 (p50) | 735 µs | 1.0 ms | 1.39× |
| small | count {i:>=half} (p50) | 212 µs | 769 µs | 3.64× |
| small | distinct g (p50) | 383 µs | 973 µs | 2.54× |
| small | $group 100 buckets (p50) | 1.0 ms | 2.0 ms | 1.92× |
| small | $match+$count over a scan (p50) | 140 µs | 626 µs | 4.47× |
| small | insert_one (p50) | 161 µs | 190 µs | 1.18× |
| small | update_one by _id (p50) | 142 µs | 194 µs | 1.37× |
| small | delete_one by _id (p50) | 127 µs | 182 µs | 1.43× |
| small | update_many 10% of docs (p50) | 744 µs | 2.3 ms | 3.06× |
| small | create index {g:1} | 1.1 ms | 24.3 ms | 22.27× |
| small | delete_many 10% of docs | 550 µs | 3.2 ms | 5.89× |
| small | $lookup+$count orders→users (p50) | 1.1 ms | 3.6 ms | 3.27× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.4 ms | 2.0 ms | 1.48× |
| small | sort s:-1 limit 100 (p50) | 1.7 ms | 2.2 ms | 1.34× |
| small | sort s:1 no limit (p50) | 5.3 ms | 6.4 ms | 1.20× |
| small | dropDatabase | 147 µs | 698 µs | 4.76× |
| medium | bulk insert | 132k docs/s | 112k docs/s | 1.18× |
| medium | create index {i:1} | 64.3 ms | 137.8 ms | 2.14× |
| medium | find_one by {i:1} (p50) | 125 µs | 171 µs | 1.36× |
| medium | find_one by {i:1} (p95) | 276 µs | 471 µs | 1.71× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 690 µs | 925 µs | 1.34× |
| medium | sort i:-1 limit 100 (p50) | 591 µs | 879 µs | 1.49× |
| medium | count {i:>=half} (p50) | 1.1 ms | 8.9 ms | 7.92× |
| medium | distinct g (p50) | 12.8 ms | 38.0 ms | 2.98× |
| medium | $group 100 buckets (p50) | 23.1 ms | 45.3 ms | 1.96× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 8.3 ms | 7.41× |
| medium | insert_one (p50) | 144 µs | 176 µs | 1.22× |
| medium | update_one by _id (p50) | 126 µs | 184 µs | 1.46× |
| medium | delete_one by _id (p50) | 118 µs | 169 µs | 1.43× |
| medium | update_many 10% of docs (p50) | 29.0 ms | 98.2 ms | 3.38× |
| medium | create index {g:1} | 55.5 ms | 141.1 ms | 2.54× |
| medium | delete_many 10% of docs | 37.3 ms | 88.9 ms | 2.38× |
| medium | $lookup+$count orders→users (p50) | 47.7 ms | 120.3 ms | 2.52× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 25.4 ms | 32.9 ms | 1.29× |
| medium | sort s:-1 limit 100 (p50) | 25.6 ms | 32.0 ms | 1.25× |
| medium | sort s:1 no limit (p50) | 231.2 ms | 294.2 ms | 1.27× |
| medium | dropDatabase | 211 µs | 809 µs | 3.84× |
| huge | bulk insert | 140k docs/s | 117k docs/s | 1.20× |
| huge | create index {i:1} | 675.9 ms | 1.23 s | 1.83× |
| huge | find_one by {i:1} (p50) | 132 µs | 253 µs | 1.92× |
| huge | find_one by {i:1} (p95) | 230 µs | 692 µs | 3.01× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 732 µs | 1.1 ms | 1.47× |
| huge | sort i:-1 limit 100 (p50) | 668 µs | 895 µs | 1.34× |
| huge | count {i:>=half} (p50) | 10.9 ms | 80.8 ms | 7.38× |
| huge | distinct g (p50) | 113.8 ms | 393.6 ms | 3.46× |
| huge | $group 100 buckets (p50) | 214.1 ms | 474.3 ms | 2.22× |
| huge | $match+$count over a scan (p50) | 10.6 ms | 80.3 ms | 7.55× |
| huge | insert_one (p50) | 143 µs | 174 µs | 1.21× |
| huge | update_one by _id (p50) | 127 µs | 178 µs | 1.40× |
| huge | delete_one by _id (p50) | 117 µs | 164 µs | 1.40× |
| huge | update_many 10% of docs (p50) | 294.0 ms | 997.2 ms | 3.39× |
| huge | create index {g:1} | 733.9 ms | 1.29 s | 1.76× |
| huge | delete_many 10% of docs | 461.6 ms | 864.0 ms | 1.87× |
| huge | $lookup+$count orders→users (p50) | 410.4 ms | 1.15 s | 2.81× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 25.7 ms | 32.3 ms | 1.26× |
| huge | sort s:-1 limit 100 (p50) | 234.1 ms | 305.2 ms | 1.30× |
| huge | sort s:1 no limit (p50) | 2.34 s | 3.08 s | 1.32× |
| huge | forkDatabase 500k (O(1) COW) | 123 µs | 1.72 s | 13960.11× |
| huge | dropDatabase | 109 µs | 821 µs | 7.53× |
<!-- load at end: 3.15/3.17/2.86 -->
