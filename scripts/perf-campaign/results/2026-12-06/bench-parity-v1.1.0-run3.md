<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 101k docs/s | 37k docs/s | 2.76× |
| small | create index {i:1} | 2.0 ms | 23.0 ms | 11.77× |
| small | find_one by {i:1} (p50) | 136 µs | 165 µs | 1.21× |
| small | find_one by {i:1} (p95) | 255 µs | 288 µs | 1.13× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 698 µs | 904 µs | 1.29× |
| small | sort i:-1 limit 100 (p50) | 726 µs | 1.0 ms | 1.38× |
| small | count {i:>=half} (p50) | 129 µs | 511 µs | 3.95× |
| small | distinct g (p50) | 404 µs | 1.0 ms | 2.51× |
| small | $group 100 buckets (p50) | 1.2 ms | 2.1 ms | 1.84× |
| small | $match+$count over a scan (p50) | 130 µs | 639 µs | 4.93× |
| small | insert_one (p50) | 179 µs | 158 µs | 0.88× |
| small | update_one by _id (p50) | 152 µs | 156 µs | 1.02× |
| small | delete_one by _id (p50) | 135 µs | 164 µs | 1.21× |
| small | update_many 10% of docs (p50) | 754 µs | 2.5 ms | 3.27× |
| small | create index {g:1} | 1.1 ms | 27.6 ms | 24.71× |
| small | delete_many 10% of docs | 566 µs | 3.9 ms | 6.96× |
| small | $lookup+$count orders→users (p50) | 881 µs | 4.5 ms | 5.14× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.7 ms | 2.3 ms | 1.31× |
| small | sort s:-1 limit 100 (p50) | 1.8 ms | 3.2 ms | 1.82× |
| small | sort s:1 no limit (p50) | 5.5 ms | 8.3 ms | 1.50× |
| small | dropDatabase | 262 µs | 725 µs | 2.77× |
| medium | bulk insert | 111k docs/s | 90k docs/s | 1.24× |
| medium | create index {i:1} | 76.9 ms | 136.2 ms | 1.77× |
| medium | find_one by {i:1} (p50) | 132 µs | 164 µs | 1.25× |
| medium | find_one by {i:1} (p95) | 245 µs | 335 µs | 1.36× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 779 µs | 925 µs | 1.19× |
| medium | sort i:-1 limit 100 (p50) | 710 µs | 957 µs | 1.35× |
| medium | count {i:>=half} (p50) | 1.3 ms | 8.9 ms | 6.89× |
| medium | distinct g (p50) | 13.8 ms | 39.7 ms | 2.89× |
| medium | $group 100 buckets (p50) | 25.0 ms | 51.6 ms | 2.06× |
| medium | $match+$count over a scan (p50) | 1.2 ms | 10.6 ms | 9.18× |
| medium | insert_one (p50) | 129 µs | 176 µs | 1.37× |
| medium | update_one by _id (p50) | 115 µs | 202 µs | 1.76× |
| medium | delete_one by _id (p50) | 110 µs | 168 µs | 1.53× |
| medium | update_many 10% of docs (p50) | 29.6 ms | 136.1 ms | 4.60× |
| medium | create index {g:1} | 53.5 ms | 189.6 ms | 3.54× |
| medium | delete_many 10% of docs | 40.7 ms | 98.3 ms | 2.41× |
| medium | $lookup+$count orders→users (p50) | 48.8 ms | 125.6 ms | 2.58× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 29.3 ms | 33.8 ms | 1.15× |
| medium | sort s:-1 limit 100 (p50) | 28.3 ms | 37.7 ms | 1.33× |
| medium | sort s:1 no limit (p50) | 276.4 ms | 343.5 ms | 1.24× |
| medium | dropDatabase | 308 µs | 680 µs | 2.21× |
| huge | bulk insert | 119k docs/s | 101k docs/s | 1.18× |
| huge | create index {i:1} | 768.5 ms | 1.33 s | 1.73× |
| huge | find_one by {i:1} (p50) | 117 µs | 263 µs | 2.25× |
| huge | find_one by {i:1} (p95) | 216 µs | 561 µs | 2.60× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 630 µs | 893 µs | 1.42× |
| huge | sort i:-1 limit 100 (p50) | 593 µs | 891 µs | 1.50× |
| huge | count {i:>=half} (p50) | 11.1 ms | 97.7 ms | 8.77× |
| huge | distinct g (p50) | 132.7 ms | 405.0 ms | 3.05× |
| huge | $group 100 buckets (p50) | 234.7 ms | 512.7 ms | 2.18× |
| huge | $match+$count over a scan (p50) | 11.6 ms | 98.3 ms | 8.50× |
| huge | insert_one (p50) | 119 µs | 259 µs | 2.17× |
| huge | update_one by _id (p50) | 117 µs | 272 µs | 2.33× |
| huge | delete_one by _id (p50) | 108 µs | 223 µs | 2.05× |
| huge | update_many 10% of docs (p50) | 355.3 ms | 1.17 s | 3.29× |
| huge | create index {g:1} | 772.5 ms | 1.59 s | 2.06× |
| huge | delete_many 10% of docs | 465.2 ms | 929.4 ms | 2.00× |
| huge | $lookup+$count orders→users (p50) | 438.8 ms | 1.44 s | 3.28× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 31.1 ms | 34.1 ms | 1.10× |
| huge | sort s:-1 limit 100 (p50) | 268.4 ms | 366.4 ms | 1.37× |
| huge | sort s:1 no limit (p50) | 2.71 s | 3.54 s | 1.31× |
| huge | forkDatabase 500k (O(1) COW) | 153 µs | 2.11 s | 13741.84× |
| huge | dropDatabase | 109 µs | 752 µs | 6.91× |
