<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 119k docs/s | 30k docs/s | 4.00× |
| small | create index {i:1} | 1.4 ms | 27.6 ms | 19.19× |
| small | find_one by {i:1} (p50) | 202 µs | 188 µs | 0.93× |
| small | find_one by {i:1} (p95) | 703 µs | 514 µs | 0.73× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 1.0 ms | 1.0 ms | 0.97× |
| small | sort i:-1 limit 100 (p50) | 982 µs | 1.0 ms | 1.03× |
| small | count {i:>=half} (p50) | 158 µs | 650 µs | 4.10× |
| small | distinct g (p50) | 526 µs | 1.3 ms | 2.47× |
| small | $group 100 buckets (p50) | 1.3 ms | 2.5 ms | 1.87× |
| small | $match+$count over a scan (p50) | 327 µs | 764 µs | 2.34× |
| small | insert_one (p50) | 215 µs | 195 µs | 0.91× |
| small | update_one by _id (p50) | 201 µs | 216 µs | 1.08× |
| small | delete_one by _id (p50) | 170 µs | 218 µs | 1.28× |
| small | update_many 10% of docs (p50) | 1.3 ms | 3.2 ms | 2.52× |
| small | create index {g:1} | 1.2 ms | 25.8 ms | 20.97× |
| small | delete_many 10% of docs | 716 µs | 2.6 ms | 3.57× |
| small | $lookup+$count orders→users (p50) | 1.3 ms | 4.0 ms | 2.99× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.5 ms | 4.0 ms | 2.66× |
| small | sort s:-1 limit 100 (p50) | 1.9 ms | 3.5 ms | 1.89× |
| small | sort s:1 no limit (p50) | 6.8 ms | 15.0 ms | 2.22× |
| small | dropDatabase | 230 µs | 1.3 ms | 5.49× |
| medium | bulk insert | 98k docs/s | 96k docs/s | 1.02× |
| medium | create index {i:1} | 87.9 ms | 168.3 ms | 1.91× |
| medium | find_one by {i:1} (p50) | 167 µs | 297 µs | 1.78× |
| medium | find_one by {i:1} (p95) | 577 µs | 1.0 ms | 1.75× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 1.1 ms | 1.2 ms | 1.02× |
| medium | sort i:-1 limit 100 (p50) | 889 µs | 1.3 ms | 1.51× |
| medium | count {i:>=half} (p50) | 1.8 ms | 13.3 ms | 7.20× |
| medium | distinct g (p50) | 17.0 ms | 42.5 ms | 2.51× |
| medium | $group 100 buckets (p50) | 27.9 ms | 44.4 ms | 1.59× |
| medium | $match+$count over a scan (p50) | 1.3 ms | 8.8 ms | 6.78× |
| medium | insert_one (p50) | 219 µs | 153 µs | 0.70× |
| medium | update_one by _id (p50) | 144 µs | 140 µs | 0.97× |
| medium | delete_one by _id (p50) | 135 µs | 135 µs | 1.00× |
| medium | update_many 10% of docs (p50) | 35.0 ms | 99.1 ms | 2.83× |
| medium | create index {g:1} | 60.8 ms | 150.2 ms | 2.47× |
| medium | delete_many 10% of docs | 42.8 ms | 88.6 ms | 2.07× |
| medium | $lookup+$count orders→users (p50) | 56.5 ms | 138.3 ms | 2.45× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 33.9 ms | 36.8 ms | 1.09× |
| medium | sort s:-1 limit 100 (p50) | 27.6 ms | 35.9 ms | 1.30× |
| medium | sort s:1 no limit (p50) | 272.5 ms | 338.7 ms | 1.24× |
| medium | dropDatabase | 191 µs | 732 µs | 3.83× |
| huge | bulk insert | 122k docs/s | 101k docs/s | 1.20× |
| huge | create index {i:1} | 906.3 ms | 1.29 s | 1.42× |
| huge | find_one by {i:1} (p50) | 139 µs | 283 µs | 2.04× |
| huge | find_one by {i:1} (p95) | 269 µs | 790 µs | 2.94× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 646 µs | 925 µs | 1.43× |
| huge | sort i:-1 limit 100 (p50) | 607 µs | 846 µs | 1.39× |
| huge | count {i:>=half} (p50) | 11.8 ms | 97.1 ms | 8.22× |
| huge | distinct g (p50) | 133.6 ms | 442.5 ms | 3.31× |
| huge | $group 100 buckets (p50) | 266.7 ms | 491.2 ms | 1.84× |
| huge | $match+$count over a scan (p50) | 11.3 ms | 84.4 ms | 7.46× |
| huge | insert_one (p50) | 176 µs | 132 µs | 0.75× |
| huge | update_one by _id (p50) | 142 µs | 128 µs | 0.90× |
| huge | delete_one by _id (p50) | 127 µs | 143 µs | 1.13× |
| huge | update_many 10% of docs (p50) | 375.0 ms | 1.05 s | 2.80× |
| huge | create index {g:1} | 888.3 ms | 1.23 s | 1.39× |
| huge | delete_many 10% of docs | 772.3 ms | 842.4 ms | 1.09× |
| huge | $lookup+$count orders→users (p50) | 490.6 ms | 1.28 s | 2.61× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 31.8 ms | 39.1 ms | 1.23× |
| huge | sort s:-1 limit 100 (p50) | 281.5 ms | 325.1 ms | 1.15× |
| huge | sort s:1 no limit (p50) | 2.67 s | 3.41 s | 1.27× |
| huge | forkDatabase 500k (O(1) COW) | 322 µs | 1.90 s | 5900.46× |
| huge | dropDatabase | 225 µs | 612 µs | 2.72× |
