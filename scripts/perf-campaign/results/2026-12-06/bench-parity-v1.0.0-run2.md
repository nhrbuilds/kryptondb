<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 68k docs/s | 32k docs/s | 2.09× |
| small | create index {i:1} | 2.6 ms | 25.4 ms | 9.78× |
| small | find_one by {i:1} (p50) | 119 µs | 183 µs | 1.53× |
| small | find_one by {i:1} (p95) | 184 µs | 425 µs | 2.31× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 694 µs | 984 µs | 1.42× |
| small | sort i:-1 limit 100 (p50) | 683 µs | 998 µs | 1.46× |
| small | count {i:>=half} (p50) | 126 µs | 692 µs | 5.48× |
| small | distinct g (p50) | 564 µs | 1.2 ms | 2.13× |
| small | $group 100 buckets (p50) | 1.0 ms | 2.2 ms | 2.17× |
| small | $match+$count over a scan (p50) | 122 µs | 650 µs | 5.33× |
| small | insert_one (p50) | 133 µs | 175 µs | 1.31× |
| small | update_one by _id (p50) | 124 µs | 187 µs | 1.51× |
| small | delete_one by _id (p50) | 118 µs | 185 µs | 1.57× |
| small | update_many 10% of docs (p50) | 1.6 ms | 2.7 ms | 1.63× |
| small | create index {g:1} | 2.7 ms | 25.8 ms | 9.58× |
| small | delete_many 10% of docs | 1.2 ms | 4.5 ms | 3.84× |
| small | $lookup+$count orders→users (p50) | 996 µs | 5.5 ms | 5.48× |
| small | project {g,s} i:>=half limit 10000 (p50) | 2.0 ms | 2.3 ms | 1.12× |
| small | sort s:-1 limit 100 (p50) | 1.8 ms | 2.4 ms | 1.33× |
| small | sort s:1 no limit (p50) | 6.2 ms | 6.6 ms | 1.07× |
| small | dropDatabase | 220 µs | 1.7 ms | 7.70× |
| medium | bulk insert | 90k docs/s | 89k docs/s | 1.02× |
| medium | create index {i:1} | 116.3 ms | 166.7 ms | 1.43× |
| medium | find_one by {i:1} (p50) | 148 µs | 196 µs | 1.33× |
| medium | find_one by {i:1} (p95) | 252 µs | 522 µs | 2.07× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 857 µs | 909 µs | 1.06× |
| medium | sort i:-1 limit 100 (p50) | 623 µs | 1.2 ms | 1.93× |
| medium | count {i:>=half} (p50) | 1.3 ms | 12.1 ms | 9.46× |
| medium | distinct g (p50) | 20.1 ms | 41.6 ms | 2.07× |
| medium | $group 100 buckets (p50) | 25.1 ms | 62.9 ms | 2.51× |
| medium | $match+$count over a scan (p50) | 1.3 ms | 10.3 ms | 7.82× |
| medium | insert_one (p50) | 149 µs | 180 µs | 1.20× |
| medium | update_one by _id (p50) | 142 µs | 180 µs | 1.26× |
| medium | delete_one by _id (p50) | 115 µs | 222 µs | 1.93× |
| medium | update_many 10% of docs (p50) | 71.9 ms | 123.2 ms | 1.71× |
| medium | create index {g:1} | 104.6 ms | 167.4 ms | 1.60× |
| medium | delete_many 10% of docs | 53.0 ms | 97.7 ms | 1.84× |
| medium | $lookup+$count orders→users (p50) | 51.6 ms | 146.9 ms | 2.85× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 37.7 ms | 37.4 ms | 0.99× |
| medium | sort s:-1 limit 100 (p50) | 35.0 ms | 41.9 ms | 1.20× |
| medium | sort s:1 no limit (p50) | 266.2 ms | 353.0 ms | 1.33× |
| medium | dropDatabase | 269 µs | 1.8 ms | 6.53× |
| huge | bulk insert | 89k docs/s | 103k docs/s | 0.87× |
| huge | create index {i:1} | 1.35 s | 1.43 s | 1.06× |
| huge | find_one by {i:1} (p50) | 142 µs | 337 µs | 2.37× |
| huge | find_one by {i:1} (p95) | 194 µs | 863 µs | 4.46× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 1.2 ms | 1.3 ms | 1.15× |
| huge | sort i:-1 limit 100 (p50) | 830 µs | 933 µs | 1.12× |
| huge | count {i:>=half} (p50) | 11.9 ms | 88.4 ms | 7.43× |
| huge | distinct g (p50) | 205.4 ms | 423.7 ms | 2.06× |
| huge | $group 100 buckets (p50) | 247.3 ms | 480.6 ms | 1.94× |
| huge | $match+$count over a scan (p50) | 11.4 ms | 89.8 ms | 7.87× |
| huge | insert_one (p50) | 144 µs | 139 µs | 0.96× |
| huge | update_one by _id (p50) | 123 µs | 166 µs | 1.35× |
| huge | delete_one by _id (p50) | 110 µs | 181 µs | 1.65× |
| huge | update_many 10% of docs (p50) | 745.7 ms | 1.16 s | 1.56× |
| huge | create index {g:1} | 1.09 s | 1.41 s | 1.29× |
| huge | delete_many 10% of docs | 599.0 ms | 915.3 ms | 1.53× |
| huge | $lookup+$count orders→users (p50) | 429.8 ms | 1.41 s | 3.27× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 40.1 ms | 34.1 ms | 0.85× |
| huge | sort s:-1 limit 100 (p50) | 336.3 ms | 346.3 ms | 1.03× |
| huge | sort s:1 no limit (p50) | 2.75 s | 3.50 s | 1.27× |
| huge | forkDatabase 500k (O(1) COW) | 85 µs | 6.14 s | 72329.16× |
| huge | dropDatabase | 135 µs | 578 µs | 4.28× |
