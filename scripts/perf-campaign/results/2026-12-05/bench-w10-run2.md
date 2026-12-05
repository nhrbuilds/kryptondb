<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 49k docs/s | 12k docs/s | 4.20× |
| small | create index {i:1} | 2.2 ms | 56.0 ms | 25.07× |
| small | find_one by {i:1} (p50) | 285 µs | 536 µs | 1.88× |
| small | find_one by {i:1} (p95) | 2.3 ms | 6.5 ms | 2.86× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 1.4 ms | 1.7 ms | 1.26× |
| small | sort i:-1 limit 100 (p50) | 1.4 ms | 2.2 ms | 1.62× |
| small | count {i:>=half} (p50) | 334 µs | 2.4 ms | 7.09× |
| small | distinct g (p50) | 845 µs | 3.7 ms | 4.35× |
| small | $group 100 buckets (p50) | 2.6 ms | 4.0 ms | 1.52× |
| small | $match+$count over a scan (p50) | 382 µs | 1.5 ms | 3.83× |
| small | insert_one (p50) | 315 µs | 408 µs | 1.30× |
| small | update_one by _id (p50) | 293 µs | 520 µs | 1.77× |
| small | delete_one by _id (p50) | 320 µs | 465 µs | 1.45× |
| small | update_many 10% of docs (p50) | 4.0 ms | 10.5 ms | 2.60× |
| small | create index {g:1} | 1.8 ms | 72.6 ms | 41.16× |
| small | delete_many 10% of docs | 7.7 ms | 18.3 ms | 2.39× |
| small | $lookup+$count orders→users (p50) | 5.7 ms | 43.9 ms | 7.75× |
| small | project {g,s} i:>=half limit 10000 (p50) | 8.0 ms | 13.0 ms | 1.62× |
| small | sort s:-1 limit 100 (p50) | 6.9 ms | 6.9 ms | 1.00× |
| small | sort s:1 no limit (p50) | 24.5 ms | 11.2 ms | 0.46× |
| small | dropDatabase | 22.1 ms | 1.0 ms | 0.05× |
| medium | bulk insert | 40k docs/s | 62k docs/s | 0.65× |
| medium | create index {i:1} | 346.7 ms | 194.4 ms | 0.56× |
| medium | find_one by {i:1} (p50) | 275 µs | 484 µs | 1.76× |
| medium | find_one by {i:1} (p95) | 2.0 ms | 1.4 ms | 0.71× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 936 µs | 2.4 ms | 2.59× |
| medium | sort i:-1 limit 100 (p50) | 810 µs | 1.6 ms | 1.99× |
| medium | count {i:>=half} (p50) | 1.8 ms | 19.3 ms | 10.72× |
| medium | distinct g (p50) | 15.9 ms | 49.2 ms | 3.09× |
| medium | $group 100 buckets (p50) | 61.7 ms | 56.7 ms | 0.92× |
| medium | $match+$count over a scan (p50) | 1.9 ms | 17.6 ms | 9.47× |
| medium | insert_one (p50) | 307 µs | 369 µs | 1.20× |
| medium | update_one by _id (p50) | 290 µs | 438 µs | 1.51× |
| medium | delete_one by _id (p50) | 197 µs | 437 µs | 2.21× |
| medium | update_many 10% of docs (p50) | 34.2 ms | 248.8 ms | 7.28× |
| medium | create index {g:1} | 63.7 ms | 381.3 ms | 5.99× |
| medium | delete_many 10% of docs | 41.8 ms | 244.4 ms | 5.85× |
| medium | $lookup+$count orders→users (p50) | 52.7 ms | 203.6 ms | 3.86× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 37.1 ms | 40.0 ms | 1.08× |
| medium | sort s:-1 limit 100 (p50) | 29.6 ms | 38.6 ms | 1.30× |
| medium | sort s:1 no limit (p50) | 329.5 ms | 347.8 ms | 1.06× |
| medium | dropDatabase | 420 µs | 772 µs | 1.84× |
| huge | bulk insert | 106k docs/s | 92k docs/s | 1.16× |
| huge | create index {i:1} | 1.40 s | 1.47 s | 1.05× |
| huge | find_one by {i:1} (p50) | 306 µs | 699 µs | 2.28× |
| huge | find_one by {i:1} (p95) | 1.8 ms | 7.3 ms | 3.99× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 804 µs | 1.2 ms | 1.47× |
| huge | sort i:-1 limit 100 (p50) | 2.0 ms | 1.3 ms | 0.67× |
| huge | count {i:>=half} (p50) | 30.1 ms | 110.8 ms | 3.68× |
| huge | distinct g (p50) | 184.4 ms | 449.3 ms | 2.44× |
| huge | $group 100 buckets (p50) | 251.9 ms | 613.8 ms | 2.44× |
| huge | $match+$count over a scan (p50) | 11.8 ms | 287.0 ms | 24.29× |
| huge | insert_one (p50) | 135 µs | 462 µs | 3.42× |
| huge | update_one by _id (p50) | 138 µs | 450 µs | 3.26× |
| huge | delete_one by _id (p50) | 141 µs | 466 µs | 3.30× |
| huge | update_many 10% of docs (p50) | 363.3 ms | 2.37 s | 6.52× |
| huge | create index {g:1} | 870.2 ms | 2.87 s | 3.30× |
| huge | delete_many 10% of docs | 526.3 ms | 2.01 s | 3.82× |
| huge | $lookup+$count orders→users (p50) | 755.9 ms | 1.85 s | 2.45× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 67.4 ms | 46.8 ms | 0.69× |
| huge | sort s:-1 limit 100 (p50) | 454.8 ms | 459.8 ms | 1.01× |
| huge | sort s:1 no limit (p50) | 3.19 s | 4.28 s | 1.34× |
| huge | forkDatabase 500k (O(1) COW) | 297 µs | 3.65 s | 12260.69× |
| huge | dropDatabase | 339 µs | 457 µs | 1.35× |
