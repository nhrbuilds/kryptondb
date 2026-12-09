<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 8 cores, load 3.04/3.15/3.32 at start, ceiling 4.80 -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 137k docs/s | 34k docs/s | 3.99× |
| small | create index {i:1} | 1.1 ms | 23.8 ms | 21.75× |
| small | find_one by {i:1} (p50) | 115 µs | 144 µs | 1.25× |
| small | find_one by {i:1} (p95) | 234 µs | 322 µs | 1.38× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 641 µs | 762 µs | 1.19× |
| small | sort i:-1 limit 100 (p50) | 618 µs | 773 µs | 1.25× |
| small | count {i:>=half} (p50) | 115 µs | 446 µs | 3.87× |
| small | distinct g (p50) | 366 µs | 915 µs | 2.50× |
| small | $group 100 buckets (p50) | 885 µs | 1.8 ms | 2.01× |
| small | $match+$count over a scan (p50) | 114 µs | 484 µs | 4.25× |
| small | insert_one (p50) | 110 µs | 134 µs | 1.22× |
| small | update_one by _id (p50) | 102 µs | 134 µs | 1.31× |
| small | delete_one by _id (p50) | 95 µs | 130 µs | 1.37× |
| small | update_many 10% of docs (p50) | 792 µs | 2.2 ms | 2.77× |
| small | create index {g:1} | 1.4 ms | 26.3 ms | 18.61× |
| small | delete_many 10% of docs | 724 µs | 2.7 ms | 3.80× |
| small | $lookup+$count orders→users (p50) | 682 µs | 3.2 ms | 4.74× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.1 ms | 1.7 ms | 1.49× |
| small | sort s:-1 limit 100 (p50) | 1.4 ms | 1.9 ms | 1.36× |
| small | sort s:1 no limit (p50) | 5.1 ms | 5.9 ms | 1.17× |
| small | dropDatabase | 129 µs | 789 µs | 6.10× |
| medium | bulk insert | 141k docs/s | 118k docs/s | 1.20× |
| medium | create index {i:1} | 58.7 ms | 130.6 ms | 2.23× |
| medium | find_one by {i:1} (p50) | 105 µs | 139 µs | 1.32× |
| medium | find_one by {i:1} (p95) | 183 µs | 292 µs | 1.59× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 713 µs | 805 µs | 1.13× |
| medium | sort i:-1 limit 100 (p50) | 593 µs | 927 µs | 1.56× |
| medium | count {i:>=half} (p50) | 1.1 ms | 8.1 ms | 7.13× |
| medium | distinct g (p50) | 11.9 ms | 37.8 ms | 3.19× |
| medium | $group 100 buckets (p50) | 21.5 ms | 44.8 ms | 2.08× |
| medium | $match+$count over a scan (p50) | 1.3 ms | 8.5 ms | 6.41× |
| medium | insert_one (p50) | 140 µs | 115 µs | 0.82× |
| medium | update_one by _id (p50) | 111 µs | 124 µs | 1.11× |
| medium | delete_one by _id (p50) | 104 µs | 123 µs | 1.19× |
| medium | update_many 10% of docs (p50) | 28.5 ms | 97.4 ms | 3.41× |
| medium | create index {g:1} | 55.7 ms | 136.2 ms | 2.45× |
| medium | delete_many 10% of docs | 35.5 ms | 78.2 ms | 2.20× |
| medium | $lookup+$count orders→users (p50) | 45.7 ms | 111.1 ms | 2.43× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 24.6 ms | 31.1 ms | 1.27× |
| medium | sort s:-1 limit 100 (p50) | 23.4 ms | 29.9 ms | 1.27× |
| medium | sort s:1 no limit (p50) | 226.9 ms | 284.3 ms | 1.25× |
| medium | dropDatabase | 198 µs | 699 µs | 3.53× |
| huge | bulk insert | 149k docs/s | 124k docs/s | 1.20× |
| huge | create index {i:1} | 660.6 ms | 1.19 s | 1.81× |
| huge | find_one by {i:1} (p50) | 111 µs | 228 µs | 2.05× |
| huge | find_one by {i:1} (p95) | 189 µs | 586 µs | 3.10× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 695 µs | 749 µs | 1.08× |
| huge | sort i:-1 limit 100 (p50) | 611 µs | 945 µs | 1.55× |
| huge | count {i:>=half} (p50) | 10.6 ms | 77.6 ms | 7.29× |
| huge | distinct g (p50) | 111.3 ms | 368.6 ms | 3.31× |
| huge | $group 100 buckets (p50) | 207.2 ms | 440.1 ms | 2.12× |
| huge | $match+$count over a scan (p50) | 10.2 ms | 81.6 ms | 8.03× |
| huge | insert_one (p50) | 118 µs | 119 µs | 1.01× |
| huge | update_one by _id (p50) | 99 µs | 131 µs | 1.32× |
| huge | delete_one by _id (p50) | 95 µs | 136 µs | 1.42× |
| huge | update_many 10% of docs (p50) | 283.1 ms | 964.6 ms | 3.41× |
| huge | create index {g:1} | 641.1 ms | 1.20 s | 1.88× |
| huge | delete_many 10% of docs | 465.2 ms | 788.4 ms | 1.69× |
| huge | $lookup+$count orders→users (p50) | 392.0 ms | 1.12 s | 2.85× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 26.1 ms | 34.2 ms | 1.31× |
| huge | sort s:-1 limit 100 (p50) | 276.5 ms | 285.7 ms | 1.03× |
| huge | sort s:1 no limit (p50) | 2.28 s | 3.06 s | 1.34× |
| huge | forkDatabase 500k (O(1) COW) | 103 µs | 1.66 s | 16094.24× |
| huge | dropDatabase | 95 µs | 509 µs | 5.34× |
<!-- load at end: 3.21/3.20/3.31 -->
