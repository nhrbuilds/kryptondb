<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 181k docs/s | 98k docs/s | 0.54× |
| small | create index {i:1} | 918 µs | 3.3 ms | 3.61× |
| small | find_one by {i:1} (p50) | 68 µs | 112 µs | 1.64× |
| small | find_one by {i:1} (p95) | 89 µs | 200 µs | 2.26× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 267 µs | 514 µs | 1.93× |
| small | sort i:-1 limit 100 (p50) | 232 µs | 435 µs | 1.88× |
| small | count {i:>=half} (p50) | 58 µs | 284 µs | 4.90× |
| small | distinct g (p50) | 258 µs | 536 µs | 2.08× |
| small | $group 100 buckets (p50) | 424 µs | 800 µs | 1.89× |
| small | $match+$count over a scan (p50) | 57 µs | 369 µs | 6.51× |
| small | insert_one (p50) | 55 µs | 95 µs | 1.72× |
| small | update_one by _id (p50) | 54 µs | 104 µs | 1.93× |
| small | delete_one by _id (p50) | 49 µs | 87 µs | 1.78× |
| small | update_many 10% of docs (p50) | 507 µs | 1.4 ms | 2.71× |
| small | create index {g:1} | 715 µs | 3.8 ms | 5.29× |
| small | delete_many 10% of docs | 435 µs | 1.3 ms | 2.90× |
| small | $lookup+$count orders→users (p50) | 602 µs | 1.5 ms | 2.49× |
| small | project {g,s} i:>=half limit 10000 (p50) | 643 µs | 753 µs | 1.17× |
| small | sort s:-1 limit 100 (p50) | 654 µs | 828 µs | 1.27× |
| small | sort s:1 no limit (p50) | 1.9 ms | 2.3 ms | 1.18× |
| small | dropDatabase | 652 µs | 376 µs | 0.58× |
| medium | bulk insert | 221k docs/s | 192k docs/s | 0.87× |
| medium | create index {i:1} | 39.4 ms | 59.6 ms | 1.51× |
| medium | find_one by {i:1} (p50) | 50 µs | 150 µs | 2.98× |
| medium | find_one by {i:1} (p95) | 105 µs | 281 µs | 2.68× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 244 µs | 541 µs | 2.22× |
| medium | sort i:-1 limit 100 (p50) | 246 µs | 557 µs | 2.27× |
| medium | count {i:>=half} (p50) | 450 µs | 3.6 ms | 8.05× |
| medium | distinct g (p50) | 8.4 ms | 16.2 ms | 1.94× |
| medium | $group 100 buckets (p50) | 8.8 ms | 18.7 ms | 2.13× |
| medium | $match+$count over a scan (p50) | 740 µs | 5.2 ms | 7.06× |
| medium | insert_one (p50) | 55 µs | 112 µs | 2.02× |
| medium | update_one by _id (p50) | 53 µs | 117 µs | 2.21× |
| medium | delete_one by _id (p50) | 50 µs | 108 µs | 2.17× |
| medium | update_many 10% of docs (p50) | 21.9 ms | 47.3 ms | 2.16× |
| medium | create index {g:1} | 31.8 ms | 55.0 ms | 1.73× |
| medium | delete_many 10% of docs | 25.5 ms | 44.2 ms | 1.73× |
| medium | $lookup+$count orders→users (p50) | 25.3 ms | 52.2 ms | 2.07× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.5 ms | 15.6 ms | 1.26× |
| medium | sort s:-1 limit 100 (p50) | 12.0 ms | 14.0 ms | 1.16× |
| medium | sort s:1 no limit (p50) | 105.7 ms | 124.0 ms | 1.17× |
| medium | dropDatabase | 118 µs | 475 µs | 4.02× |
| huge | bulk insert | 236k docs/s | 183k docs/s | 0.78× |
| huge | create index {i:1} | 428.3 ms | 549.3 ms | 1.28× |
| huge | find_one by {i:1} (p50) | 51 µs | 262 µs | 5.18× |
| huge | find_one by {i:1} (p95) | 82 µs | 883 µs | 10.72× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 258 µs | 797 µs | 3.09× |
| huge | sort i:-1 limit 100 (p50) | 225 µs | 902 µs | 4.01× |
| huge | count {i:>=half} (p50) | 5.0 ms | 36.6 ms | 7.32× |
| huge | distinct g (p50) | 72.1 ms | 157.3 ms | 2.18× |
| huge | $group 100 buckets (p50) | 84.3 ms | 162.9 ms | 1.93× |
| huge | $match+$count over a scan (p50) | 4.6 ms | 34.9 ms | 7.61× |
| huge | insert_one (p50) | 55 µs | 88 µs | 1.59× |
| huge | update_one by _id (p50) | 56 µs | 104 µs | 1.86× |
| huge | delete_one by _id (p50) | 51 µs | 102 µs | 1.98× |
| huge | update_many 10% of docs (p50) | 232.5 ms | 465.3 ms | 2.00× |
| huge | create index {g:1} | 410.9 ms | 526.7 ms | 1.28× |
| huge | delete_many 10% of docs | 293.9 ms | 439.4 ms | 1.50× |
| huge | $lookup+$count orders→users (p50) | 222.0 ms | 504.5 ms | 2.27× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 12.6 ms | 13.9 ms | 1.10× |
| huge | sort s:-1 limit 100 (p50) | 108.9 ms | 167.5 ms | 1.54× |
| huge | sort s:1 no limit (p50) | 982.5 ms | 1.23 s | 1.25× |
| huge | forkDatabase 500k (O(1) COW) | 74 µs | 927.7 ms | 12596.68× |
| huge | dropDatabase | 91 µs | 332 µs | 3.63× |
