<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 93k docs/s | 16k docs/s | 5.92× |
| small | create index {i:1} | 1.7 ms | 46.4 ms | 26.57× |
| small | find_one by {i:1} (p50) | 130 µs | 279 µs | 2.14× |
| small | find_one by {i:1} (p95) | 282 µs | 765 µs | 2.71× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 814 µs | 944 µs | 1.16× |
| small | sort i:-1 limit 100 (p50) | 860 µs | 824 µs | 0.96× |
| small | count {i:>=half} (p50) | 136 µs | 597 µs | 4.38× |
| small | distinct g (p50) | 395 µs | 1.0 ms | 2.61× |
| small | $group 100 buckets (p50) | 1.1 ms | 1.9 ms | 1.72× |
| small | $match+$count over a scan (p50) | 147 µs | 518 µs | 3.53× |
| small | insert_one (p50) | 134 µs | 144 µs | 1.07× |
| small | update_one by _id (p50) | 115 µs | 159 µs | 1.38× |
| small | delete_one by _id (p50) | 108 µs | 153 µs | 1.42× |
| small | update_many 10% of docs (p50) | 764 µs | 3.1 ms | 4.04× |
| small | create index {g:1} | 1.4 ms | 25.4 ms | 18.59× |
| small | delete_many 10% of docs | 624 µs | 6.3 ms | 10.11× |
| small | $lookup+$count orders→users (p50) | 1.3 ms | 3.8 ms | 2.87× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.5 ms | 1.9 ms | 1.26× |
| small | sort s:-1 limit 100 (p50) | 1.6 ms | 2.1 ms | 1.34× |
| small | sort s:1 no limit (p50) | 5.3 ms | 7.2 ms | 1.36× |
| small | dropDatabase | 473 µs | 877 µs | 1.85× |
| medium | bulk insert | 108k docs/s | 97k docs/s | 1.11× |
| medium | create index {i:1} | 82.6 ms | 152.8 ms | 1.85× |
| medium | find_one by {i:1} (p50) | 110 µs | 169 µs | 1.54× |
| medium | find_one by {i:1} (p95) | 223 µs | 551 µs | 2.47× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 596 µs | 1.0 ms | 1.68× |
| medium | sort i:-1 limit 100 (p50) | 632 µs | 919 µs | 1.45× |
| medium | count {i:>=half} (p50) | 1.1 ms | 9.3 ms | 8.61× |
| medium | distinct g (p50) | 11.7 ms | 39.6 ms | 3.39× |
| medium | $group 100 buckets (p50) | 22.1 ms | 48.6 ms | 2.20× |
| medium | $match+$count over a scan (p50) | 1.0 ms | 9.3 ms | 9.11× |
| medium | insert_one (p50) | 106 µs | 144 µs | 1.36× |
| medium | update_one by _id (p50) | 110 µs | 190 µs | 1.73× |
| medium | delete_one by _id (p50) | 103 µs | 167 µs | 1.62× |
| medium | update_many 10% of docs (p50) | 30.7 ms | 110.0 ms | 3.58× |
| medium | create index {g:1} | 62.2 ms | 137.8 ms | 2.21× |
| medium | delete_many 10% of docs | 43.0 ms | 87.6 ms | 2.04× |
| medium | $lookup+$count orders→users (p50) | 49.7 ms | 120.3 ms | 2.42× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 30.9 ms | 35.8 ms | 1.16× |
| medium | sort s:-1 limit 100 (p50) | 26.4 ms | 34.0 ms | 1.29× |
| medium | sort s:1 no limit (p50) | 250.1 ms | 303.7 ms | 1.21× |
| medium | dropDatabase | 192 µs | 570 µs | 2.97× |
| huge | bulk insert | 128k docs/s | 98k docs/s | 1.31× |
| huge | create index {i:1} | 941.3 ms | 1.27 s | 1.35× |
| huge | find_one by {i:1} (p50) | 146 µs | 241 µs | 1.65× |
| huge | find_one by {i:1} (p95) | 413 µs | 601 µs | 1.45× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 589 µs | 744 µs | 1.26× |
| huge | sort i:-1 limit 100 (p50) | 674 µs | 1.1 ms | 1.64× |
| huge | count {i:>=half} (p50) | 10.4 ms | 83.9 ms | 8.05× |
| huge | distinct g (p50) | 119.5 ms | 377.2 ms | 3.15× |
| huge | $group 100 buckets (p50) | 224.3 ms | 440.3 ms | 1.96× |
| huge | $match+$count over a scan (p50) | 9.9 ms | 88.0 ms | 8.92× |
| huge | insert_one (p50) | 107 µs | 164 µs | 1.53× |
| huge | update_one by _id (p50) | 99 µs | 169 µs | 1.71× |
| huge | delete_one by _id (p50) | 100 µs | 154 µs | 1.53× |
| huge | update_many 10% of docs (p50) | 338.5 ms | 1.08 s | 3.20× |
| huge | create index {g:1} | 760.5 ms | 1.37 s | 1.80× |
| huge | delete_many 10% of docs | 480.7 ms | 902.2 ms | 1.88× |
| huge | $lookup+$count orders→users (p50) | 488.5 ms | 1.25 s | 2.55× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 31.2 ms | 37.3 ms | 1.20× |
| huge | sort s:-1 limit 100 (p50) | 238.2 ms | 314.3 ms | 1.32× |
| huge | sort s:1 no limit (p50) | 2.44 s | 3.19 s | 1.30× |
| huge | forkDatabase 500k (O(1) COW) | 244 µs | 2.11 s | 8621.82× |
| huge | dropDatabase | 187 µs | 434 µs | 2.33× |
