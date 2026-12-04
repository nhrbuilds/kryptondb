<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 79k docs/s | 56k docs/s | 1.40× |
| small | create index {i:1} | 2.3 ms | 34.6 ms | 15.19× |
| small | find_one by {i:1} (p50) | 140 µs | 320 µs | 2.29× |
| small | find_one by {i:1} (p95) | 307 µs | 1.1 ms | 3.68× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 780 µs | 1.8 ms | 2.36× |
| small | sort i:-1 limit 100 (p50) | 730 µs | 1.3 ms | 1.84× |
| small | count {i:>=half} (p50) | 176 µs | 599 µs | 3.41× |
| small | distinct g (p50) | 560 µs | 1.0 ms | 1.79× |
| small | $group 100 buckets (p50) | 1.1 ms | 2.1 ms | 1.87× |
| small | $match+$count over a scan (p50) | 221 µs | 531 µs | 2.41× |
| small | insert_one (p50) | 127 µs | 137 µs | 1.08× |
| small | update_one by _id (p50) | 114 µs | 155 µs | 1.36× |
| small | delete_one by _id (p50) | 100 µs | 176 µs | 1.76× |
| small | update_many 10% of docs (p50) | 705 µs | 2.3 ms | 3.28× |
| small | create index {g:1} | 1.2 ms | 12.6 ms | 10.08× |
| small | delete_many 10% of docs | 807 µs | 3.2 ms | 3.94× |
| small | $lookup+$count orders→users (p50) | 918 µs | 3.9 ms | 4.28× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.4 ms | 1.9 ms | 1.34× |
| small | sort s:-1 limit 100 (p50) | 1.5 ms | 2.3 ms | 1.51× |
| small | sort s:1 no limit (p50) | 5.1 ms | 7.2 ms | 1.41× |
| small | dropDatabase | 147 µs | 716 µs | 4.86× |
| medium | bulk insert | 117k docs/s | 109k docs/s | 1.07× |
| medium | create index {i:1} | 74.0 ms | 168.5 ms | 2.28× |
| medium | find_one by {i:1} (p50) | 112 µs | 146 µs | 1.31× |
| medium | find_one by {i:1} (p95) | 177 µs | 318 µs | 1.79× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 576 µs | 932 µs | 1.62× |
| medium | sort i:-1 limit 100 (p50) | 715 µs | 751 µs | 1.05× |
| medium | count {i:>=half} (p50) | 1000 µs | 8.2 ms | 8.19× |
| medium | distinct g (p50) | 11.5 ms | 35.5 ms | 3.08× |
| medium | $group 100 buckets (p50) | 21.3 ms | 47.6 ms | 2.23× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 9.9 ms | 8.83× |
| medium | insert_one (p50) | 113 µs | 129 µs | 1.14× |
| medium | update_one by _id (p50) | 98 µs | 174 µs | 1.78× |
| medium | delete_one by _id (p50) | 101 µs | 171 µs | 1.69× |
| medium | update_many 10% of docs (p50) | 31.9 ms | 128.0 ms | 4.02× |
| medium | create index {g:1} | 56.9 ms | 213.6 ms | 3.75× |
| medium | delete_many 10% of docs | 41.2 ms | 80.7 ms | 1.96× |
| medium | $lookup+$count orders→users (p50) | 46.2 ms | 119.3 ms | 2.58× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 29.2 ms | 33.2 ms | 1.14× |
| medium | sort s:-1 limit 100 (p50) | 33.4 ms | 32.4 ms | 0.97× |
| medium | sort s:1 no limit (p50) | 245.2 ms | 316.7 ms | 1.29× |
| medium | dropDatabase | 204 µs | 639 µs | 3.14× |
| huge | bulk insert | 123k docs/s | 94k docs/s | 1.31× |
| huge | create index {i:1} | 928.2 ms | 1.28 s | 1.37× |
| huge | find_one by {i:1} (p50) | 164 µs | 259 µs | 1.58× |
| huge | find_one by {i:1} (p95) | 404 µs | 788 µs | 1.95× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 640 µs | 755 µs | 1.18× |
| huge | sort i:-1 limit 100 (p50) | 606 µs | 988 µs | 1.63× |
| huge | count {i:>=half} (p50) | 11.5 ms | 83.4 ms | 7.23× |
| huge | distinct g (p50) | 124.5 ms | 365.4 ms | 2.93× |
| huge | $group 100 buckets (p50) | 217.6 ms | 438.4 ms | 2.01× |
| huge | $match+$count over a scan (p50) | 9.9 ms | 86.7 ms | 8.73× |
| huge | insert_one (p50) | 109 µs | 159 µs | 1.45× |
| huge | update_one by _id (p50) | 101 µs | 170 µs | 1.68× |
| huge | delete_one by _id (p50) | 98 µs | 142 µs | 1.46× |
| huge | update_many 10% of docs (p50) | 335.7 ms | 1.07 s | 3.18× |
| huge | create index {g:1} | 705.3 ms | 1.40 s | 1.99× |
| huge | delete_many 10% of docs | 480.4 ms | 855.5 ms | 1.78× |
| huge | $lookup+$count orders→users (p50) | 394.0 ms | 1.31 s | 3.33× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 31.7 ms | 35.3 ms | 1.12× |
| huge | sort s:-1 limit 100 (p50) | 234.6 ms | 302.5 ms | 1.29× |
| huge | sort s:1 no limit (p50) | 2.46 s | 3.24 s | 1.31× |
| huge | forkDatabase 500k (O(1) COW) | 103 µs | 2.10 s | 20438.57× |
| huge | dropDatabase | 88 µs | 395 µs | 4.51× |
