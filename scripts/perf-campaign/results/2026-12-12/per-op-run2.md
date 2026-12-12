<!-- kryptondb 9.0.9; mongod 9.0.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 4 cores, load 1.05/1.25/1.15 at start, ceiling 2.40 -->
| Scale | Workload | kryptondb | mongod 9.0.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 153k docs/s | 113k docs/s | 1.35× |
| small | create index {i:1} | 1.4 ms | 7.5 ms | 5.39× |
| small | find_one by {i:1} (p50) | 70 µs | 83 µs | 1.20× |
| small | find_one by {i:1} (p95) | 109 µs | 138 µs | 1.26× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 323 µs | 428 µs | 1.32× |
| small | sort i:-1 limit 100 (p50) | 293 µs | 427 µs | 1.46× |
| small | count {i:>=half} (p50) | 101 µs | 290 µs | 2.86× |
| small | distinct g (p50) | 181 µs | 373 µs | 2.06× |
| small | $group 100 buckets (p50) | 470 µs | 642 µs | 1.37× |
| small | $match+$count over a scan (p50) | 74 µs | 273 µs | 3.68× |
| small | insert_one (p50) | 81 µs | 97 µs | 1.20× |
| small | update_one by _id (p50) | 71 µs | 99 µs | 1.39× |
| small | delete_one by _id (p50) | 64 µs | 93 µs | 1.44× |
| small | update_many 10% of docs (p50) | 310 µs | 860 µs | 2.78× |
| small | create index {g:1} | 434 µs | 5.1 ms | 11.68× |
| small | delete_many 10% of docs | 317 µs | 1.0 ms | 3.18× |
| small | $lookup+$count orders→users (p50) | 218 µs | 988 µs | 4.53× |
| small | project {g,s} i:>=half limit 10000 (p50) | 459 µs | 665 µs | 1.45× |
| small | sort s:-1 limit 100 (p50) | 573 µs | 679 µs | 1.18× |
| small | sort s:1 no limit (p50) | 2.1 ms | 2.3 ms | 1.08× |
| small | dropDatabase | 169 µs | 601 µs | 3.56× |
| medium | bulk insert | 261k docs/s | 156k docs/s | 1.68× |
| medium | create index {i:1} | 40.5 ms | 71.5 ms | 1.77× |
| medium | find_one by {i:1} (p50) | 89 µs | 107 µs | 1.20× |
| medium | find_one by {i:1} (p95) | 182 µs | 245 µs | 1.35× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 330 µs | 397 µs | 1.20× |
| medium | sort i:-1 limit 100 (p50) | 291 µs | 384 µs | 1.32× |
| medium | count {i:>=half} (p50) | 368 µs | 2.4 ms | 6.52× |
| medium | distinct g (p50) | 4.6 ms | 12.6 ms | 2.74× |
| medium | $group 100 buckets (p50) | 9.9 ms | 12.0 ms | 1.22× |
| medium | $match+$count over a scan (p50) | 644 µs | 2.5 ms | 3.92× |
| medium | insert_one (p50) | 82 µs | 96 µs | 1.18× |
| medium | update_one by _id (p50) | 71 µs | 99 µs | 1.40× |
| medium | delete_one by _id (p50) | 64 µs | 93 µs | 1.46× |
| medium | update_many 10% of docs (p50) | 9.9 ms | 35.5 ms | 3.60× |
| medium | create index {g:1} | 18.0 ms | 52.1 ms | 2.89× |
| medium | delete_many 10% of docs | 17.2 ms | 39.8 ms | 2.31× |
| medium | $lookup+$count orders→users (p50) | 7.0 ms | 33.8 ms | 4.84× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 17.4 ms | 20.2 ms | 1.16× |
| medium | sort s:-1 limit 100 (p50) | 10.8 ms | 14.3 ms | 1.33× |
| medium | sort s:1 no limit (p50) | 114.8 ms | 156.0 ms | 1.36× |
| medium | dropDatabase | 339 µs | 1.1 ms | 3.14× |
| huge | bulk insert | 237k docs/s | 192k docs/s | 1.24× |
| huge | create index {i:1} | 355.6 ms | 407.3 ms | 1.15× |
| huge | find_one by {i:1} (p50) | 105 µs | 162 µs | 1.55× |
| huge | find_one by {i:1} (p95) | 153 µs | 235 µs | 1.54× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 714 µs | 827 µs | 1.16× |
| huge | sort i:-1 limit 100 (p50) | 674 µs | 784 µs | 1.16× |
| huge | count {i:>=half} (p50) | 4.4 ms | 22.1 ms | 5.01× |
| huge | distinct g (p50) | 39.6 ms | 135.2 ms | 3.42× |
| huge | $group 100 buckets (p50) | 72.0 ms | 120.2 ms | 1.67× |
| huge | $match+$count over a scan (p50) | 5.7 ms | 22.5 ms | 3.99× |
| huge | insert_one (p50) | 86 µs | 109 µs | 1.27× |
| huge | update_one by _id (p50) | 77 µs | 106 µs | 1.37× |
| huge | delete_one by _id (p50) | 72 µs | 103 µs | 1.43× |
| huge | update_many 10% of docs (p50) | 127.4 ms | 345.8 ms | 2.71× |
| huge | create index {g:1} | 258.6 ms | 485.4 ms | 1.88× |
| huge | delete_many 10% of docs | 295.9 ms | 443.7 ms | 1.50× |
| huge | $lookup+$count orders→users (p50) | 121.5 ms | 344.2 ms | 2.83× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 16.7 ms | 17.0 ms | 1.01× |
| huge | sort s:-1 limit 100 (p50) | 69.6 ms | 93.9 ms | 1.35× |
| huge | sort s:1 no limit (p50) | 1.15 s | 1.26 s | 1.09× |
| huge | forkDatabase 500k (O(1) COW) | 119 µs | 848.2 ms | 7146.68× |
| huge | dropDatabase | 163 µs | 817 µs | 5.00× |
<!-- load at end: 1.16/1.22/1.15 -->
