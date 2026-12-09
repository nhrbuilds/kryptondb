<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 8 cores, load 3.34/3.30/3.40 at start, ceiling 4.80 -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 119k docs/s | 36k docs/s | 3.29× |
| small | create index {i:1} | 1.1 ms | 23.5 ms | 20.58× |
| small | find_one by {i:1} (p50) | 107 µs | 142 µs | 1.32× |
| small | find_one by {i:1} (p95) | 178 µs | 307 µs | 1.73× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 593 µs | 792 µs | 1.34× |
| small | sort i:-1 limit 100 (p50) | 593 µs | 809 µs | 1.36× |
| small | count {i:>=half} (p50) | 177 µs | 441 µs | 2.50× |
| small | distinct g (p50) | 343 µs | 956 µs | 2.79× |
| small | $group 100 buckets (p50) | 876 µs | 1.9 ms | 2.13× |
| small | $match+$count over a scan (p50) | 124 µs | 508 µs | 4.09× |
| small | insert_one (p50) | 114 µs | 134 µs | 1.17× |
| small | update_one by _id (p50) | 104 µs | 144 µs | 1.38× |
| small | delete_one by _id (p50) | 93 µs | 132 µs | 1.42× |
| small | update_many 10% of docs (p50) | 1.1 ms | 2.4 ms | 2.32× |
| small | create index {g:1} | 1.1 ms | 24.4 ms | 23.00× |
| small | delete_many 10% of docs | 565 µs | 2.6 ms | 4.66× |
| small | $lookup+$count orders→users (p50) | 1.1 ms | 3.6 ms | 3.29× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.2 ms | 1.7 ms | 1.47× |
| small | sort s:-1 limit 100 (p50) | 1.4 ms | 1.9 ms | 1.30× |
| small | sort s:1 no limit (p50) | 4.8 ms | 5.9 ms | 1.24× |
| small | dropDatabase | 151 µs | 592 µs | 3.91× |
| medium | bulk insert | 141k docs/s | 115k docs/s | 1.22× |
| medium | create index {i:1} | 59.7 ms | 129.3 ms | 2.16× |
| medium | find_one by {i:1} (p50) | 104 µs | 153 µs | 1.47× |
| medium | find_one by {i:1} (p95) | 174 µs | 368 µs | 2.12× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 678 µs | 778 µs | 1.15× |
| medium | sort i:-1 limit 100 (p50) | 561 µs | 843 µs | 1.50× |
| medium | count {i:>=half} (p50) | 1.1 ms | 8.4 ms | 7.87× |
| medium | distinct g (p50) | 12.4 ms | 35.0 ms | 2.83× |
| medium | $group 100 buckets (p50) | 22.0 ms | 42.6 ms | 1.93× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 8.6 ms | 8.04× |
| medium | insert_one (p50) | 112 µs | 125 µs | 1.12× |
| medium | update_one by _id (p50) | 102 µs | 128 µs | 1.26× |
| medium | delete_one by _id (p50) | 94 µs | 127 µs | 1.35× |
| medium | update_many 10% of docs (p50) | 27.5 ms | 94.0 ms | 3.42× |
| medium | create index {g:1} | 53.1 ms | 132.0 ms | 2.49× |
| medium | delete_many 10% of docs | 35.4 ms | 74.6 ms | 2.11× |
| medium | $lookup+$count orders→users (p50) | 45.3 ms | 111.0 ms | 2.45× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 23.7 ms | 30.8 ms | 1.30× |
| medium | sort s:-1 limit 100 (p50) | 24.6 ms | 29.6 ms | 1.20× |
| medium | sort s:1 no limit (p50) | 223.0 ms | 284.1 ms | 1.27× |
| medium | dropDatabase | 229 µs | 782 µs | 3.42× |
| huge | bulk insert | 143k docs/s | 125k docs/s | 1.15× |
| huge | create index {i:1} | 668.6 ms | 1.18 s | 1.77× |
| huge | find_one by {i:1} (p50) | 121 µs | 219 µs | 1.80× |
| huge | find_one by {i:1} (p95) | 267 µs | 560 µs | 2.10× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 926 µs | 735 µs | 0.79× |
| huge | sort i:-1 limit 100 (p50) | 763 µs | 717 µs | 0.94× |
| huge | count {i:>=half} (p50) | 11.1 ms | 77.7 ms | 6.98× |
| huge | distinct g (p50) | 112.6 ms | 354.7 ms | 3.15× |
| huge | $group 100 buckets (p50) | 220.6 ms | 441.7 ms | 2.00× |
| huge | $match+$count over a scan (p50) | 10.6 ms | 86.8 ms | 8.16× |
| huge | insert_one (p50) | 124 µs | 144 µs | 1.16× |
| huge | update_one by _id (p50) | 108 µs | 159 µs | 1.48× |
| huge | delete_one by _id (p50) | 97 µs | 156 µs | 1.61× |
| huge | update_many 10% of docs (p50) | 282.4 ms | 1.14 s | 4.05× |
| huge | create index {g:1} | 634.3 ms | 1.26 s | 1.98× |
| huge | delete_many 10% of docs | 463.2 ms | 796.6 ms | 1.72× |
| huge | $lookup+$count orders→users (p50) | 407.0 ms | 1.11 s | 2.72× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 24.6 ms | 30.7 ms | 1.25× |
| huge | sort s:-1 limit 100 (p50) | 225.1 ms | 282.2 ms | 1.25× |
| huge | sort s:1 no limit (p50) | 2.27 s | 3.00 s | 1.32× |
| huge | forkDatabase 500k (O(1) COW) | 97 µs | 1.70 s | 17416.90× |
| huge | dropDatabase | 96 µs | 537 µs | 5.60× |
<!-- load at end: 3.04/3.15/3.32 -->
