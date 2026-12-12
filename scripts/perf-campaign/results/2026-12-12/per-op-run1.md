<!-- kryptondb 9.0.9; mongod 9.0.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 4 cores, load 0.47/1.23/1.14 at start, ceiling 2.40 -->
| Scale | Workload | kryptondb | mongod 9.0.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 196k docs/s | 119k docs/s | 1.65× |
| small | create index {i:1} | 935 µs | 4.7 ms | 5.04× |
| small | find_one by {i:1} (p50) | 83 µs | 98 µs | 1.18× |
| small | find_one by {i:1} (p95) | 149 µs | 212 µs | 1.42× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 361 µs | 455 µs | 1.26× |
| small | sort i:-1 limit 100 (p50) | 329 µs | 446 µs | 1.36× |
| small | count {i:>=half} (p50) | 128 µs | 337 µs | 2.63× |
| small | distinct g (p50) | 208 µs | 375 µs | 1.80× |
| small | $group 100 buckets (p50) | 483 µs | 657 µs | 1.36× |
| small | $match+$count over a scan (p50) | 78 µs | 284 µs | 3.63× |
| small | insert_one (p50) | 90 µs | 109 µs | 1.21× |
| small | update_one by _id (p50) | 79 µs | 112 µs | 1.42× |
| small | delete_one by _id (p50) | 72 µs | 105 µs | 1.46× |
| small | update_many 10% of docs (p50) | 389 µs | 822 µs | 2.11× |
| small | create index {g:1} | 524 µs | 6.0 ms | 11.40× |
| small | delete_many 10% of docs | 384 µs | 1.0 ms | 2.71× |
| small | $lookup+$count orders→users (p50) | 270 µs | 1.3 ms | 4.88× |
| small | project {g,s} i:>=half limit 10000 (p50) | 517 µs | 758 µs | 1.47× |
| small | sort s:-1 limit 100 (p50) | 627 µs | 758 µs | 1.21× |
| small | sort s:1 no limit (p50) | 2.1 ms | 2.3 ms | 1.08× |
| small | dropDatabase | 155 µs | 748 µs | 4.82× |
| medium | bulk insert | 308k docs/s | 140k docs/s | 2.21× |
| medium | create index {i:1} | 32.0 ms | 54.3 ms | 1.69× |
| medium | find_one by {i:1} (p50) | 88 µs | 106 µs | 1.20× |
| medium | find_one by {i:1} (p95) | 132 µs | 203 µs | 1.54× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 326 µs | 394 µs | 1.21× |
| medium | sort i:-1 limit 100 (p50) | 297 µs | 372 µs | 1.25× |
| medium | count {i:>=half} (p50) | 398 µs | 2.3 ms | 5.90× |
| medium | distinct g (p50) | 4.3 ms | 12.6 ms | 2.89× |
| medium | $group 100 buckets (p50) | 7.8 ms | 12.5 ms | 1.60× |
| medium | $match+$count over a scan (p50) | 396 µs | 2.6 ms | 6.47× |
| medium | insert_one (p50) | 83 µs | 97 µs | 1.16× |
| medium | update_one by _id (p50) | 70 µs | 99 µs | 1.41× |
| medium | delete_one by _id (p50) | 65 µs | 93 µs | 1.43× |
| medium | update_many 10% of docs (p50) | 13.6 ms | 33.9 ms | 2.50× |
| medium | create index {g:1} | 18.2 ms | 46.9 ms | 2.58× |
| medium | delete_many 10% of docs | 18.3 ms | 53.2 ms | 2.91× |
| medium | $lookup+$count orders→users (p50) | 9.1 ms | 33.0 ms | 3.62× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 9.5 ms | 22.4 ms | 2.35× |
| medium | sort s:-1 limit 100 (p50) | 10.5 ms | 10.7 ms | 1.02× |
| medium | sort s:1 no limit (p50) | 125.2 ms | 140.2 ms | 1.12× |
| medium | dropDatabase | 319 µs | 811 µs | 2.54× |
| huge | bulk insert | 247k docs/s | 133k docs/s | 1.86× |
| huge | create index {i:1} | 318.9 ms | 407.3 ms | 1.28× |
| huge | find_one by {i:1} (p50) | 93 µs | 160 µs | 1.72× |
| huge | find_one by {i:1} (p95) | 117 µs | 195 µs | 1.67× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 641 µs | 702 µs | 1.09× |
| huge | sort i:-1 limit 100 (p50) | 521 µs | 638 µs | 1.22× |
| huge | count {i:>=half} (p50) | 4.1 ms | 21.9 ms | 5.32× |
| huge | distinct g (p50) | 39.9 ms | 125.7 ms | 3.15× |
| huge | $group 100 buckets (p50) | 72.4 ms | 120.3 ms | 1.66× |
| huge | $match+$count over a scan (p50) | 4.3 ms | 21.9 ms | 5.15× |
| huge | insert_one (p50) | 82 µs | 97 µs | 1.18× |
| huge | update_one by _id (p50) | 72 µs | 99 µs | 1.38× |
| huge | delete_one by _id (p50) | 65 µs | 95 µs | 1.45× |
| huge | update_many 10% of docs (p50) | 119.8 ms | 331.5 ms | 2.77× |
| huge | create index {g:1} | 220.9 ms | 454.3 ms | 2.06× |
| huge | delete_many 10% of docs | 283.1 ms | 385.3 ms | 1.36× |
| huge | $lookup+$count orders→users (p50) | 112.0 ms | 326.9 ms | 2.92× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 14.9 ms | 16.6 ms | 1.12× |
| huge | sort s:-1 limit 100 (p50) | 68.6 ms | 99.7 ms | 1.45× |
| huge | sort s:1 no limit (p50) | 1.18 s | 1.29 s | 1.09× |
| huge | forkDatabase 500k (O(1) COW) | 308 µs | 769.1 ms | 2496.98× |
| huge | dropDatabase | 166 µs | 429 µs | 2.58× |
<!-- load at end: 1.05/1.25/1.15 -->
