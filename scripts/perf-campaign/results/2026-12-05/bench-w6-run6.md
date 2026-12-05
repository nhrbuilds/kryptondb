<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 80k docs/s | 15k docs/s | 5.31× |
| small | create index {i:1} | 2.0 ms | 43.5 ms | 21.73× |
| small | find_one by {i:1} (p50) | 136 µs | 220 µs | 1.62× |
| small | find_one by {i:1} (p95) | 389 µs | 1.0 ms | 2.68× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 952 µs | 1.1 ms | 1.20× |
| small | sort i:-1 limit 100 (p50) | 861 µs | 1.3 ms | 1.49× |
| small | count {i:>=half} (p50) | 160 µs | 708 µs | 4.44× |
| small | distinct g (p50) | 619 µs | 1.3 ms | 2.09× |
| small | $group 100 buckets (p50) | 1.4 ms | 2.3 ms | 1.56× |
| small | $match+$count over a scan (p50) | 179 µs | 856 µs | 4.79× |
| small | insert_one (p50) | 140 µs | 143 µs | 1.02× |
| small | update_one by _id (p50) | 141 µs | 146 µs | 1.03× |
| small | delete_one by _id (p50) | 141 µs | 159 µs | 1.13× |
| small | update_many 10% of docs (p50) | 926 µs | 2.4 ms | 2.62× |
| small | create index {g:1} | 1.3 ms | 28.5 ms | 21.55× |
| small | delete_many 10% of docs | 704 µs | 3.0 ms | 4.21× |
| small | $lookup+$count orders→users (p50) | 1.0 ms | 3.4 ms | 3.32× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.7 ms | 1.7 ms | 1.01× |
| small | sort s:-1 limit 100 (p50) | 1.6 ms | 2.8 ms | 1.70× |
| small | sort s:1 no limit (p50) | 6.0 ms | 7.8 ms | 1.29× |
| small | dropDatabase | 379 µs | 606 µs | 1.60× |
| medium | bulk insert | 101k docs/s | 93k docs/s | 1.09× |
| medium | create index {i:1} | 89.0 ms | 141.7 ms | 1.59× |
| medium | find_one by {i:1} (p50) | 135 µs | 175 µs | 1.29× |
| medium | find_one by {i:1} (p95) | 419 µs | 686 µs | 1.64× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 822 µs | 902 µs | 1.10× |
| medium | sort i:-1 limit 100 (p50) | 610 µs | 952 µs | 1.56× |
| medium | count {i:>=half} (p50) | 1.2 ms | 9.6 ms | 7.85× |
| medium | distinct g (p50) | 14.7 ms | 41.8 ms | 2.84× |
| medium | $group 100 buckets (p50) | 26.4 ms | 53.5 ms | 2.03× |
| medium | $match+$count over a scan (p50) | 1.2 ms | 10.3 ms | 8.78× |
| medium | insert_one (p50) | 110 µs | 180 µs | 1.64× |
| medium | update_one by _id (p50) | 95 µs | 215 µs | 2.26× |
| medium | delete_one by _id (p50) | 118 µs | 208 µs | 1.76× |
| medium | update_many 10% of docs (p50) | 34.2 ms | 122.2 ms | 3.58× |
| medium | create index {g:1} | 64.9 ms | 171.9 ms | 2.65× |
| medium | delete_many 10% of docs | 42.7 ms | 92.7 ms | 2.17× |
| medium | $lookup+$count orders→users (p50) | 51.8 ms | 139.7 ms | 2.70× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 30.7 ms | 38.6 ms | 1.26× |
| medium | sort s:-1 limit 100 (p50) | 28.6 ms | 37.7 ms | 1.32× |
| medium | sort s:1 no limit (p50) | 270.5 ms | 324.1 ms | 1.20× |
| medium | dropDatabase | 261 µs | 1.1 ms | 4.09× |
| huge | bulk insert | 117k docs/s | 93k docs/s | 1.26× |
| huge | create index {i:1} | 891.4 ms | 1.67 s | 1.87× |
| huge | find_one by {i:1} (p50) | 162 µs | 426 µs | 2.62× |
| huge | find_one by {i:1} (p95) | 486 µs | 2.0 ms | 4.05× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 666 µs | 1.5 ms | 2.25× |
| huge | sort i:-1 limit 100 (p50) | 614 µs | 2.0 ms | 3.27× |
| huge | count {i:>=half} (p50) | 12.6 ms | 127.3 ms | 10.09× |
| huge | distinct g (p50) | 133.8 ms | 444.7 ms | 3.32× |
| huge | $group 100 buckets (p50) | 236.4 ms | 545.4 ms | 2.31× |
| huge | $match+$count over a scan (p50) | 11.5 ms | 102.4 ms | 8.86× |
| huge | insert_one (p50) | 125 µs | 151 µs | 1.21× |
| huge | update_one by _id (p50) | 97 µs | 141 µs | 1.46× |
| huge | delete_one by _id (p50) | 105 µs | 147 µs | 1.40× |
| huge | update_many 10% of docs (p50) | 380.3 ms | 1.26 s | 3.31× |
| huge | create index {g:1} | 884.0 ms | 1.55 s | 1.76× |
| huge | delete_many 10% of docs | 516.9 ms | 1.06 s | 2.05× |
| huge | $lookup+$count orders→users (p50) | 595.2 ms | 1.50 s | 2.52× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 30.5 ms | 54.3 ms | 1.78× |
| huge | sort s:-1 limit 100 (p50) | 240.7 ms | 352.9 ms | 1.47× |
| huge | sort s:1 no limit (p50) | 2.68 s | 3.60 s | 1.34× |
| huge | forkDatabase 500k (O(1) COW) | 1.3 ms | 2.21 s | 1731.61× |
| huge | dropDatabase | 364 µs | 616 µs | 1.69× |
