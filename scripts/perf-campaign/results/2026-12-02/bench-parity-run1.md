<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (mongod ÷ kryptondb) |
|---:|---|---:|---:|---:|
| small | bulk insert | 97k docs/s | 79k docs/s | 0.82× |
| small | create index {i:1} | 2.0 ms | 7.4 ms | 3.70× |
| small | find_one by {i:1} (p50) | 121 µs | 185 µs | 1.53× |
| small | find_one by {i:1} (p95) | 160 µs | 452 µs | 2.83× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 644 µs | 863 µs | 1.34× |
| small | sort i:-1 limit 100 (p50) | 601 µs | 939 µs | 1.56× |
| small | count {i:>=half} (p50) | 141 µs | 571 µs | 4.04× |
| small | distinct g (p50) | 494 µs | 1.0 ms | 2.04× |
| small | $group 100 buckets (p50) | 928 µs | 1.9 ms | 2.07× |
| small | $match+$count over a scan (p50) | 148 µs | 506 µs | 3.43× |
| small | insert_one (p50) | 120 µs | 126 µs | 1.04× |
| small | update_one by _id (p50) | 120 µs | 128 µs | 1.07× |
| small | delete_one by _id (p50) | 121 µs | 133 µs | 1.10× |
| small | update_many 10% of docs (p50) | 1.1 ms | 2.0 ms | 1.78× |
| small | create index {g:1} | 1.5 ms | 6.8 ms | 4.52× |
| small | delete_many 10% of docs | 684 µs | 2.4 ms | 3.47× |
| small | $lookup+$count orders→users (p50) | 771 µs | 3.3 ms | 4.25× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.5 ms | 1.5 ms | 0.99× |
| small | sort s:-1 limit 100 (p50) | 1.3 ms | 1.8 ms | 1.40× |
| small | sort s:1 no limit (p50) | 4.6 ms | 6.2 ms | 1.35× |
| small | dropDatabase | 236 µs | 558 µs | 2.36× |
| medium | bulk insert | 107k docs/s | 117k docs/s | 1.10× |
| medium | create index {i:1} | 101.9 ms | 99.2 ms | 0.97× |
| medium | find_one by {i:1} (p50) | 114 µs | 161 µs | 1.42× |
| medium | find_one by {i:1} (p95) | 161 µs | 231 µs | 1.43× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 589 µs | 753 µs | 1.28× |
| medium | sort i:-1 limit 100 (p50) | 569 µs | 836 µs | 1.47× |
| medium | count {i:>=half} (p50) | 1.1 ms | 9.3 ms | 8.34× |
| medium | distinct g (p50) | 20.6 ms | 36.8 ms | 1.79× |
| medium | $group 100 buckets (p50) | 21.0 ms | 40.5 ms | 1.93× |
| medium | $match+$count over a scan (p50) | 958 µs | 8.8 ms | 9.16× |
| medium | insert_one (p50) | 118 µs | 112 µs | 0.94× |
| medium | update_one by _id (p50) | 114 µs | 145 µs | 1.27× |
| medium | delete_one by _id (p50) | 107 µs | 133 µs | 1.24× |
| medium | update_many 10% of docs (p50) | 54.1 ms | 90.3 ms | 1.67× |
| medium | create index {g:1} | 80.1 ms | 104.9 ms | 1.31× |
| medium | delete_many 10% of docs | 39.8 ms | 64.9 ms | 1.63× |
| medium | $lookup+$count orders→users (p50) | 41.6 ms | 108.3 ms | 2.61× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 29.9 ms | 31.8 ms | 1.07× |
| medium | sort s:-1 limit 100 (p50) | 29.3 ms | 29.0 ms | 0.99× |
| medium | sort s:1 no limit (p50) | 215.4 ms | 263.4 ms | 1.22× |
| medium | dropDatabase | 221 µs | 781 µs | 3.53× |
| huge | bulk insert | 110k docs/s | 124k docs/s | 1.12× |
| huge | create index {i:1} | 1.05 s | 1.07 s | 1.03× |
| huge | find_one by {i:1} (p50) | 98 µs | 263 µs | 2.69× |
| huge | find_one by {i:1} (p95) | 115 µs | 743 µs | 6.45× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 534 µs | 887 µs | 1.66× |
| huge | sort i:-1 limit 100 (p50) | 464 µs | 811 µs | 1.75× |
| huge | count {i:>=half} (p50) | 8.4 ms | 98.8 ms | 11.81× |
| huge | distinct g (p50) | 184.1 ms | 347.3 ms | 1.89× |
| huge | $group 100 buckets (p50) | 184.2 ms | 412.1 ms | 2.24× |
| huge | $match+$count over a scan (p50) | 8.8 ms | 87.7 ms | 9.95× |
| huge | insert_one (p50) | 151 µs | 137 µs | 0.91× |
| huge | update_one by _id (p50) | 143 µs | 136 µs | 0.95× |
| huge | delete_one by _id (p50) | 91 µs | 147 µs | 1.61× |
| huge | update_many 10% of docs (p50) | 582.4 ms | 937.8 ms | 1.61× |
| huge | create index {g:1} | 1.07 s | 1.19 s | 1.11× |
| huge | delete_many 10% of docs | 518.8 ms | 752.9 ms | 1.45× |
| huge | $lookup+$count orders→users (p50) | 384.6 ms | 1.13 s | 2.95× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 30.8 ms | 33.1 ms | 1.07× |
| huge | sort s:-1 limit 100 (p50) | 300.5 ms | 304.1 ms | 1.01× |
| huge | sort s:1 no limit (p50) | 2.43 s | 3.16 s | 1.30× |
| huge | forkDatabase 500k (O(1) COW) | 171 µs | 1.59 s | 9287.17× |
| huge | dropDatabase | 119 µs | 437 µs | 3.66× |
