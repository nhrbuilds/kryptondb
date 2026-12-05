<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 110k docs/s | 35k docs/s | 3.17× |
| small | create index {i:1} | 1.3 ms | 28.4 ms | 22.26× |
| small | find_one by {i:1} (p50) | 114 µs | 160 µs | 1.40× |
| small | find_one by {i:1} (p95) | 240 µs | 424 µs | 1.77× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 866 µs | 827 µs | 0.96× |
| small | sort i:-1 limit 100 (p50) | 920 µs | 959 µs | 1.04× |
| small | count {i:>=half} (p50) | 158 µs | 568 µs | 3.61× |
| small | distinct g (p50) | 591 µs | 949 µs | 1.61× |
| small | $group 100 buckets (p50) | 1.3 ms | 3.1 ms | 2.29× |
| small | $match+$count over a scan (p50) | 177 µs | 830 µs | 4.70× |
| small | insert_one (p50) | 181 µs | 140 µs | 0.77× |
| small | update_one by _id (p50) | 141 µs | 140 µs | 0.99× |
| small | delete_one by _id (p50) | 126 µs | 154 µs | 1.23× |
| small | update_many 10% of docs (p50) | 884 µs | 2.2 ms | 2.44× |
| small | create index {g:1} | 1.1 ms | 27.8 ms | 24.16× |
| small | delete_many 10% of docs | 700 µs | 2.6 ms | 3.78× |
| small | $lookup+$count orders→users (p50) | 1.2 ms | 4.0 ms | 3.27× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.8 ms | 2.0 ms | 1.15× |
| small | sort s:-1 limit 100 (p50) | 1.4 ms | 2.4 ms | 1.75× |
| small | sort s:1 no limit (p50) | 5.1 ms | 7.0 ms | 1.36× |
| small | dropDatabase | 762 µs | 769 µs | 1.01× |
| medium | bulk insert | 106k docs/s | 98k docs/s | 1.09× |
| medium | create index {i:1} | 71.9 ms | 160.6 ms | 2.24× |
| medium | find_one by {i:1} (p50) | 225 µs | 289 µs | 1.29× |
| medium | find_one by {i:1} (p95) | 524 µs | 903 µs | 1.72× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 921 µs | 1.5 ms | 1.59× |
| medium | sort i:-1 limit 100 (p50) | 1.1 ms | 1.2 ms | 1.06× |
| medium | count {i:>=half} (p50) | 1.5 ms | 10.5 ms | 7.06× |
| medium | distinct g (p50) | 17.7 ms | 44.2 ms | 2.49× |
| medium | $group 100 buckets (p50) | 28.5 ms | 49.8 ms | 1.75× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 9.0 ms | 8.37× |
| medium | insert_one (p50) | 151 µs | 119 µs | 0.79× |
| medium | update_one by _id (p50) | 148 µs | 117 µs | 0.79× |
| medium | delete_one by _id (p50) | 149 µs | 122 µs | 0.82× |
| medium | update_many 10% of docs (p50) | 33.7 ms | 103.1 ms | 3.06× |
| medium | create index {g:1} | 56.7 ms | 139.3 ms | 2.46× |
| medium | delete_many 10% of docs | 42.1 ms | 77.9 ms | 1.85× |
| medium | $lookup+$count orders→users (p50) | 69.1 ms | 156.5 ms | 2.27× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 37.3 ms | 51.2 ms | 1.37× |
| medium | sort s:-1 limit 100 (p50) | 30.3 ms | 40.0 ms | 1.32× |
| medium | sort s:1 no limit (p50) | 273.7 ms | 346.2 ms | 1.26× |
| medium | dropDatabase | 244 µs | 1.1 ms | 4.56× |
| huge | bulk insert | 116k docs/s | 101k docs/s | 1.15× |
| huge | create index {i:1} | 900.7 ms | 1.37 s | 1.52× |
| huge | find_one by {i:1} (p50) | 115 µs | 323 µs | 2.80× |
| huge | find_one by {i:1} (p95) | 212 µs | 968 µs | 4.57× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 544 µs | 853 µs | 1.57× |
| huge | sort i:-1 limit 100 (p50) | 495 µs | 1.3 ms | 2.59× |
| huge | count {i:>=half} (p50) | 10.4 ms | 103.5 ms | 9.99× |
| huge | distinct g (p50) | 119.9 ms | 441.8 ms | 3.68× |
| huge | $group 100 buckets (p50) | 278.5 ms | 498.7 ms | 1.79× |
| huge | $match+$count over a scan (p50) | 14.0 ms | 78.2 ms | 5.57× |
| huge | insert_one (p50) | 189 µs | 123 µs | 0.65× |
| huge | update_one by _id (p50) | 126 µs | 124 µs | 0.98× |
| huge | delete_one by _id (p50) | 148 µs | 143 µs | 0.96× |
| huge | update_many 10% of docs (p50) | 296.0 ms | 1.04 s | 3.51× |
| huge | create index {g:1} | 703.2 ms | 1.27 s | 1.80× |
| huge | delete_many 10% of docs | 479.0 ms | 813.0 ms | 1.70× |
| huge | $lookup+$count orders→users (p50) | 538.6 ms | 1.41 s | 2.62× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 32.4 ms | 38.4 ms | 1.19× |
| huge | sort s:-1 limit 100 (p50) | 280.4 ms | 324.9 ms | 1.16× |
| huge | sort s:1 no limit (p50) | 2.86 s | 4.27 s | 1.49× |
| huge | forkDatabase 500k (O(1) COW) | 121 µs | 4.39 s | 36385.61× |
| huge | dropDatabase | 108 µs | 701 µs | 6.50× |
