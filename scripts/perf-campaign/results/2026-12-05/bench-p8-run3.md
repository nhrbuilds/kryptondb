<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 98k docs/s | 14k docs/s | 7.12× |
| small | create index {i:1} | 1.6 ms | 22.7 ms | 14.58× |
| small | find_one by {i:1} (p50) | 136 µs | 224 µs | 1.65× |
| small | find_one by {i:1} (p95) | 241 µs | 596 µs | 2.48× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 819 µs | 854 µs | 1.04× |
| small | sort i:-1 limit 100 (p50) | 792 µs | 808 µs | 1.02× |
| small | count {i:>=half} (p50) | 160 µs | 459 µs | 2.87× |
| small | distinct g (p50) | 599 µs | 887 µs | 1.48× |
| small | $group 100 buckets (p50) | 1.3 ms | 2.1 ms | 1.64× |
| small | $match+$count over a scan (p50) | 163 µs | 576 µs | 3.53× |
| small | insert_one (p50) | 153 µs | 144 µs | 0.94× |
| small | update_one by _id (p50) | 116 µs | 145 µs | 1.25× |
| small | delete_one by _id (p50) | 118 µs | 149 µs | 1.26× |
| small | update_many 10% of docs (p50) | 862 µs | 2.1 ms | 2.41× |
| small | create index {g:1} | 1.4 ms | 32.7 ms | 24.17× |
| small | delete_many 10% of docs | 681 µs | 2.5 ms | 3.73× |
| small | $lookup+$count orders→users (p50) | 1.2 ms | 4.1 ms | 3.47× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.6 ms | 2.4 ms | 1.48× |
| small | sort s:-1 limit 100 (p50) | 1.9 ms | 2.4 ms | 1.27× |
| small | sort s:1 no limit (p50) | 5.4 ms | 7.4 ms | 1.36× |
| small | dropDatabase | 132 µs | 661 µs | 4.99× |
| medium | bulk insert | 116k docs/s | 100k docs/s | 1.16× |
| medium | create index {i:1} | 78.4 ms | 143.4 ms | 1.83× |
| medium | find_one by {i:1} (p50) | 126 µs | 159 µs | 1.27× |
| medium | find_one by {i:1} (p95) | 228 µs | 358 µs | 1.57× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 836 µs | 850 µs | 1.02× |
| medium | sort i:-1 limit 100 (p50) | 651 µs | 1.0 ms | 1.58× |
| medium | count {i:>=half} (p50) | 1.3 ms | 8.5 ms | 6.76× |
| medium | distinct g (p50) | 12.3 ms | 38.1 ms | 3.10× |
| medium | $group 100 buckets (p50) | 21.9 ms | 48.5 ms | 2.21× |
| medium | $match+$count over a scan (p50) | 1.4 ms | 9.7 ms | 6.83× |
| medium | insert_one (p50) | 116 µs | 165 µs | 1.42× |
| medium | update_one by _id (p50) | 90 µs | 148 µs | 1.64× |
| medium | delete_one by _id (p50) | 125 µs | 151 µs | 1.21× |
| medium | update_many 10% of docs (p50) | 29.0 ms | 110.0 ms | 3.80× |
| medium | create index {g:1} | 58.9 ms | 142.9 ms | 2.43× |
| medium | delete_many 10% of docs | 38.2 ms | 90.7 ms | 2.37× |
| medium | $lookup+$count orders→users (p50) | 44.6 ms | 124.3 ms | 2.79× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 30.4 ms | 33.5 ms | 1.10× |
| medium | sort s:-1 limit 100 (p50) | 27.6 ms | 34.7 ms | 1.26× |
| medium | sort s:1 no limit (p50) | 244.8 ms | 317.6 ms | 1.30× |
| medium | dropDatabase | 488 µs | 1.1 ms | 2.34× |
| huge | bulk insert | 115k docs/s | 114k docs/s | 1.01× |
| huge | create index {i:1} | 769.4 ms | 1.25 s | 1.62× |
| huge | find_one by {i:1} (p50) | 151 µs | 352 µs | 2.33× |
| huge | find_one by {i:1} (p95) | 261 µs | 728 µs | 2.79× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 1.0 ms | 989 µs | 0.96× |
| huge | sort i:-1 limit 100 (p50) | 659 µs | 962 µs | 1.46× |
| huge | count {i:>=half} (p50) | 10.5 ms | 93.7 ms | 8.91× |
| huge | distinct g (p50) | 128.2 ms | 367.0 ms | 2.86× |
| huge | $group 100 buckets (p50) | 219.4 ms | 437.6 ms | 1.99× |
| huge | $match+$count over a scan (p50) | 9.9 ms | 81.5 ms | 8.20× |
| huge | insert_one (p50) | 120 µs | 142 µs | 1.18× |
| huge | update_one by _id (p50) | 95 µs | 140 µs | 1.47× |
| huge | delete_one by _id (p50) | 103 µs | 120 µs | 1.16× |
| huge | update_many 10% of docs (p50) | 348.7 ms | 1.04 s | 2.99× |
| huge | create index {g:1} | 768.4 ms | 1.33 s | 1.73× |
| huge | delete_many 10% of docs | 464.9 ms | 829.9 ms | 1.78× |
| huge | $lookup+$count orders→users (p50) | 468.5 ms | 1.26 s | 2.68× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 27.7 ms | 37.6 ms | 1.36× |
| huge | sort s:-1 limit 100 (p50) | 233.9 ms | 326.3 ms | 1.40× |
| huge | sort s:1 no limit (p50) | 2.48 s | 3.25 s | 1.31× |
| huge | forkDatabase 500k (O(1) COW) | 114 µs | 1.96 s | 17288.71× |
| huge | dropDatabase | 221 µs | 589 µs | 2.66× |
