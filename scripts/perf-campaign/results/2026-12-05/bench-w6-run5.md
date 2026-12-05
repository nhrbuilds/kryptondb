<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 103k docs/s | 16k docs/s | 6.28× |
| small | create index {i:1} | 1.6 ms | 51.4 ms | 32.86× |
| small | find_one by {i:1} (p50) | 108 µs | 165 µs | 1.53× |
| small | find_one by {i:1} (p95) | 175 µs | 452 µs | 2.59× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 699 µs | 1.0 ms | 1.45× |
| small | sort i:-1 limit 100 (p50) | 653 µs | 978 µs | 1.50× |
| small | count {i:>=half} (p50) | 123 µs | 548 µs | 4.44× |
| small | distinct g (p50) | 417 µs | 1.2 ms | 2.78× |
| small | $group 100 buckets (p50) | 1.2 ms | 2.0 ms | 1.65× |
| small | $match+$count over a scan (p50) | 186 µs | 600 µs | 3.23× |
| small | insert_one (p50) | 149 µs | 144 µs | 0.97× |
| small | update_one by _id (p50) | 151 µs | 160 µs | 1.06× |
| small | delete_one by _id (p50) | 139 µs | 145 µs | 1.05× |
| small | update_many 10% of docs (p50) | 1.1 ms | 2.1 ms | 1.92× |
| small | create index {g:1} | 1.4 ms | 24.8 ms | 18.07× |
| small | delete_many 10% of docs | 692 µs | 3.0 ms | 4.34× |
| small | $lookup+$count orders→users (p50) | 727 µs | 4.2 ms | 5.79× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.3 ms | 1.8 ms | 1.39× |
| small | sort s:-1 limit 100 (p50) | 1.4 ms | 2.3 ms | 1.62× |
| small | sort s:1 no limit (p50) | 5.0 ms | 6.9 ms | 1.40× |
| small | dropDatabase | 233 µs | 1.9 ms | 8.11× |
| medium | bulk insert | 120k docs/s | 106k docs/s | 1.13× |
| medium | create index {i:1} | 71.4 ms | 137.6 ms | 1.93× |
| medium | find_one by {i:1} (p50) | 106 µs | 146 µs | 1.38× |
| medium | find_one by {i:1} (p95) | 207 µs | 316 µs | 1.53× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 543 µs | 1000 µs | 1.84× |
| medium | sort i:-1 limit 100 (p50) | 488 µs | 749 µs | 1.53× |
| medium | count {i:>=half} (p50) | 1.1 ms | 8.7 ms | 7.83× |
| medium | distinct g (p50) | 11.8 ms | 39.3 ms | 3.33× |
| medium | $group 100 buckets (p50) | 23.4 ms | 49.4 ms | 2.11× |
| medium | $match+$count over a scan (p50) | 1.2 ms | 9.7 ms | 8.26× |
| medium | insert_one (p50) | 125 µs | 146 µs | 1.16× |
| medium | update_one by _id (p50) | 101 µs | 153 µs | 1.52× |
| medium | delete_one by _id (p50) | 117 µs | 147 µs | 1.26× |
| medium | update_many 10% of docs (p50) | 29.4 ms | 118.5 ms | 4.03× |
| medium | create index {g:1} | 64.3 ms | 136.0 ms | 2.12× |
| medium | delete_many 10% of docs | 38.4 ms | 83.5 ms | 2.17× |
| medium | $lookup+$count orders→users (p50) | 44.6 ms | 117.4 ms | 2.63× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 28.7 ms | 32.0 ms | 1.12× |
| medium | sort s:-1 limit 100 (p50) | 26.4 ms | 33.8 ms | 1.28× |
| medium | sort s:1 no limit (p50) | 252.0 ms | 314.5 ms | 1.25× |
| medium | dropDatabase | 421 µs | 627 µs | 1.49× |
| huge | bulk insert | 138k docs/s | 111k docs/s | 1.24× |
| huge | create index {i:1} | 833.9 ms | 1.22 s | 1.46× |
| huge | find_one by {i:1} (p50) | 110 µs | 258 µs | 2.34× |
| huge | find_one by {i:1} (p95) | 185 µs | 727 µs | 3.94× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 604 µs | 820 µs | 1.36× |
| huge | sort i:-1 limit 100 (p50) | 513 µs | 1.4 ms | 2.79× |
| huge | count {i:>=half} (p50) | 9.6 ms | 87.0 ms | 9.10× |
| huge | distinct g (p50) | 106.6 ms | 392.8 ms | 3.69× |
| huge | $group 100 buckets (p50) | 225.8 ms | 476.9 ms | 2.11× |
| huge | $match+$count over a scan (p50) | 9.6 ms | 89.7 ms | 9.30× |
| huge | insert_one (p50) | 125 µs | 115 µs | 0.92× |
| huge | update_one by _id (p50) | 93 µs | 127 µs | 1.36× |
| huge | delete_one by _id (p50) | 108 µs | 133 µs | 1.23× |
| huge | update_many 10% of docs (p50) | 336.9 ms | 1.07 s | 3.19× |
| huge | create index {g:1} | 844.0 ms | 1.37 s | 1.62× |
| huge | delete_many 10% of docs | 541.8 ms | 862.5 ms | 1.59× |
| huge | $lookup+$count orders→users (p50) | 439.1 ms | 1.35 s | 3.07× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 27.6 ms | 39.6 ms | 1.43× |
| huge | sort s:-1 limit 100 (p50) | 239.2 ms | 346.0 ms | 1.45× |
| huge | sort s:1 no limit (p50) | 2.46 s | 3.46 s | 1.41× |
| huge | forkDatabase 500k (O(1) COW) | 203 µs | 2.25 s | 11056.62× |
| huge | dropDatabase | 351 µs | 1.6 ms | 4.49× |
