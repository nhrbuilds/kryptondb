<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| medium | bulk insert | 86k docs/s | 86k docs/s | 1.00× |
| medium | create index {i:1} | 118.9 ms | 141.8 ms | 1.19× |
| medium | find_one by {i:1} (p50) | 122 µs | 238 µs | 1.94× |
| medium | find_one by {i:1} (p95) | 272 µs | 693 µs | 2.55× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 906 µs | 1.1 ms | 1.24× |
| medium | sort i:-1 limit 100 (p50) | 688 µs | 925 µs | 1.34× |
| medium | count {i:>=half} (p50) | 1.2 ms | 9.4 ms | 7.53× |
| medium | distinct g (p50) | 21.9 ms | 44.2 ms | 2.02× |
| medium | $group 100 buckets (p50) | 24.5 ms | 55.3 ms | 2.26× |
| medium | $match+$count over a scan (p50) | 1.3 ms | 9.7 ms | 7.54× |
| medium | insert_one (p50) | 137 µs | 121 µs | 0.89× |
| medium | update_one by _id (p50) | 118 µs | 152 µs | 1.29× |
| medium | delete_one by _id (p50) | 102 µs | 146 µs | 1.42× |
| medium | update_many 10% of docs (p50) | 62.9 ms | 108.7 ms | 1.73× |
| medium | create index {g:1} | 100.3 ms | 130.8 ms | 1.30× |
| medium | delete_many 10% of docs | 54.0 ms | 93.9 ms | 1.74× |
| medium | $lookup+$count orders→users (p50) | 58.8 ms | 154.9 ms | 2.64× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 41.8 ms | 42.6 ms | 1.02× |
| medium | sort s:-1 limit 100 (p50) | 34.0 ms | 38.4 ms | 1.13× |
| medium | sort s:1 no limit (p50) | 286.6 ms | 348.9 ms | 1.22× |
| medium | dropDatabase | 431 µs | 728 µs | 1.69× |
| huge | bulk insert | 90k docs/s | 98k docs/s | 0.92× |
| huge | create index {i:1} | 1.18 s | 1.35 s | 1.14× |
| huge | find_one by {i:1} (p50) | 148 µs | 257 µs | 1.73× |
| huge | find_one by {i:1} (p95) | 361 µs | 697 µs | 1.93× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 781 µs | 1.3 ms | 1.67× |
| huge | sort i:-1 limit 100 (p50) | 835 µs | 859 µs | 1.03× |
| huge | count {i:>=half} (p50) | 12.5 ms | 95.6 ms | 7.65× |
| huge | distinct g (p50) | 225.3 ms | 433.0 ms | 1.92× |
| huge | $group 100 buckets (p50) | 227.4 ms | 513.0 ms | 2.26× |
| huge | $match+$count over a scan (p50) | 13.5 ms | 99.1 ms | 7.34× |
| huge | insert_one (p50) | 176 µs | 137 µs | 0.78× |
| huge | update_one by _id (p50) | 126 µs | 141 µs | 1.12× |
| huge | delete_one by _id (p50) | 114 µs | 175 µs | 1.53× |
| huge | update_many 10% of docs (p50) | 698.9 ms | 1.20 s | 1.72× |
| huge | create index {g:1} | 1.12 s | 1.54 s | 1.38× |
| huge | delete_many 10% of docs | 621.9 ms | 1.01 s | 1.62× |
| huge | $lookup+$count orders→users (p50) | 417.3 ms | 1.50 s | 3.59× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 38.0 ms | 36.9 ms | 0.97× |
| huge | sort s:-1 limit 100 (p50) | 312.1 ms | 350.3 ms | 1.12× |
| huge | sort s:1 no limit (p50) | 2.78 s | 3.59 s | 1.29× |
| huge | forkDatabase 500k (O(1) COW) | 98 µs | 2.23 s | 22712.13× |
| huge | dropDatabase | 352 µs | 488 µs | 1.39× |
