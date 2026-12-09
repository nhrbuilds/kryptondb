<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 8 cores, load 2.77/3.13/4.12 at start, ceiling 4.80 -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 109k docs/s | 34k docs/s | 3.15× |
| small | create index {i:1} | 1.5 ms | 25.8 ms | 16.86× |
| small | find_one by {i:1} (p50) | 111 µs | 154 µs | 1.38× |
| small | find_one by {i:1} (p95) | 182 µs | 338 µs | 1.85× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 661 µs | 998 µs | 1.51× |
| small | sort i:-1 limit 100 (p50) | 614 µs | 977 µs | 1.59× |
| small | count {i:>=half} (p50) | 129 µs | 612 µs | 4.74× |
| small | distinct g (p50) | 347 µs | 1.2 ms | 3.38× |
| small | $group 100 buckets (p50) | 989 µs | 2.0 ms | 2.07× |
| small | $match+$count over a scan (p50) | 145 µs | 585 µs | 4.03× |
| small | insert_one (p50) | 117 µs | 144 µs | 1.23× |
| small | update_one by _id (p50) | 104 µs | 150 µs | 1.45× |
| small | delete_one by _id (p50) | 104 µs | 147 µs | 1.41× |
| small | update_many 10% of docs (p50) | 658 µs | 2.3 ms | 3.53× |
| small | create index {g:1} | 1.3 ms | 27.6 ms | 20.46× |
| small | delete_many 10% of docs | 1.0 ms | 2.9 ms | 2.85× |
| small | $lookup+$count orders→users (p50) | 853 µs | 3.4 ms | 3.96× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.3 ms | 2.0 ms | 1.56× |
| small | sort s:-1 limit 100 (p50) | 1.7 ms | 2.2 ms | 1.35× |
| small | sort s:1 no limit (p50) | 5.2 ms | 6.1 ms | 1.18× |
| small | dropDatabase | 214 µs | 707 µs | 3.30× |
| medium | bulk insert | 128k docs/s | 112k docs/s | 1.15× |
| medium | create index {i:1} | 64.4 ms | 128.5 ms | 2.00× |
| medium | find_one by {i:1} (p50) | 114 µs | 152 µs | 1.33× |
| medium | find_one by {i:1} (p95) | 173 µs | 328 µs | 1.89× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 662 µs | 889 µs | 1.34× |
| medium | sort i:-1 limit 100 (p50) | 576 µs | 782 µs | 1.36× |
| medium | count {i:>=half} (p50) | 1.1 ms | 8.5 ms | 7.44× |
| medium | distinct g (p50) | 13.2 ms | 36.9 ms | 2.80× |
| medium | $group 100 buckets (p50) | 23.3 ms | 44.3 ms | 1.90× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 8.4 ms | 7.55× |
| medium | insert_one (p50) | 125 µs | 133 µs | 1.06× |
| medium | update_one by _id (p50) | 106 µs | 140 µs | 1.32× |
| medium | delete_one by _id (p50) | 106 µs | 145 µs | 1.37× |
| medium | update_many 10% of docs (p50) | 30.4 ms | 99.4 ms | 3.27× |
| medium | create index {g:1} | 55.8 ms | 139.2 ms | 2.49× |
| medium | delete_many 10% of docs | 38.8 ms | 81.4 ms | 2.10× |
| medium | $lookup+$count orders→users (p50) | 47.7 ms | 114.6 ms | 2.40× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 24.9 ms | 32.4 ms | 1.30× |
| medium | sort s:-1 limit 100 (p50) | 25.1 ms | 34.0 ms | 1.36× |
| medium | sort s:1 no limit (p50) | 231.2 ms | 293.1 ms | 1.27× |
| medium | dropDatabase | 231 µs | 1.4 ms | 6.01× |
| huge | bulk insert | 139k docs/s | 116k docs/s | 1.20× |
| huge | create index {i:1} | 725.1 ms | 1.28 s | 1.77× |
| huge | find_one by {i:1} (p50) | 111 µs | 261 µs | 2.35× |
| huge | find_one by {i:1} (p95) | 224 µs | 663 µs | 2.96× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 596 µs | 1.1 ms | 1.84× |
| huge | sort i:-1 limit 100 (p50) | 547 µs | 837 µs | 1.53× |
| huge | count {i:>=half} (p50) | 11.0 ms | 85.2 ms | 7.74× |
| huge | distinct g (p50) | 112.2 ms | 390.2 ms | 3.48× |
| huge | $group 100 buckets (p50) | 210.7 ms | 431.9 ms | 2.05× |
| huge | $match+$count over a scan (p50) | 13.9 ms | 80.2 ms | 5.76× |
| huge | insert_one (p50) | 219 µs | 163 µs | 0.74× |
| huge | update_one by _id (p50) | 212 µs | 166 µs | 0.78× |
| huge | delete_one by _id (p50) | 124 µs | 160 µs | 1.29× |
| huge | update_many 10% of docs (p50) | 298.7 ms | 998.1 ms | 3.34× |
| huge | create index {g:1} | 675.5 ms | 1.27 s | 1.89× |
| huge | delete_many 10% of docs | 457.1 ms | 860.6 ms | 1.88× |
| huge | $lookup+$count orders→users (p50) | 435.2 ms | 1.18 s | 2.71× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 24.8 ms | 32.5 ms | 1.31× |
| huge | sort s:-1 limit 100 (p50) | 224.9 ms | 292.6 ms | 1.30× |
| huge | sort s:1 no limit (p50) | 2.34 s | 3.11 s | 1.33× |
| huge | forkDatabase 500k (O(1) COW) | 118 µs | 1.76 s | 14958.15× |
| huge | dropDatabase | 115 µs | 525 µs | 4.57× |
<!-- load at end: 3.34/3.17/3.99 -->
