<!-- kryptondb 9.0.9; mongod 9.0.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 4 cores, load 1.00/0.88/0.50 at start, ceiling 2.40 -->
| Scale | Workload | kryptondb | mongod 9.0.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
<!-- samples small | range {i:>=half} sort i:1 limit 100 (p50) | 1000 -->
<!-- samples small | sort i:-1 limit 100 (p50) | 1000 -->
<!-- samples small | count {i:>=half} (p50) | 1000 -->
<!-- samples small | distinct g (p50) | 1000 -->
<!-- samples small | $group 100 buckets (p50) | 1000 -->
<!-- samples small | $match+$count over a scan (p50) | 1000 -->
<!-- samples small | update_many 10% of docs (p50) | 1000 -->
<!-- samples small | $lookup+$count orders→users (p50) | 1000 -->
<!-- samples small | project {g,s} i:>=half limit 10000 (p50) | 1000 -->
<!-- samples small | sort s:-1 limit 100 (p50) | 1000 -->
<!-- samples small | sort s:1 no limit (p50) | 254 -->
| small | bulk insert | 205k docs/s | 54k docs/s | 3.78× |
| small | create index {i:1} | 665 µs | 6.7 ms | 10.10× |
| small | find_one by {i:1} (p50) | 80 µs | 98 µs | 1.22× |
| small | find_one by {i:1} (p95) | 111 µs | 142 µs | 1.28× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 336 µs | 433 µs | 1.29× |
| small | sort i:-1 limit 100 (p50) | 310 µs | 422 µs | 1.36× |
| small | count {i:>=half} (p50) | 117 µs | 327 µs | 2.80× |
| small | distinct g (p50) | 144 µs | 566 µs | 3.93× |
| small | $group 100 buckets (p50) | 492 µs | 1.0 ms | 2.10× |
| small | $match+$count over a scan (p50) | 65 µs | 427 µs | 6.53× |
| small | insert_one (p50) | 98 µs | 121 µs | 1.24× |
| small | update_one by _id (p50) | 88 µs | 127 µs | 1.45× |
| small | delete_one by _id (p50) | 82 µs | 124 µs | 1.51× |
| small | update_many 10% of docs (p50) | 293 µs | 953 µs | 3.26× |
| small | create index {g:1} | 499 µs | 11.6 ms | 23.32× |
| small | delete_many 10% of docs | 486 µs | 2.7 ms | 5.47× |
| small | $lookup+$count orders→users (p50) | 145 µs | 1.1 ms | 7.49× |
| small | project {g,s} i:>=half limit 10000 (p50) | 756 µs | 1.5 ms | 1.98× |
| small | sort s:-1 limit 100 (p50) | 1.4 ms | 1.5 ms | 1.06× |
| small | sort s:1 no limit (p50) | 2.7 ms | 3.8 ms | 1.43× |
| small | dropDatabase | 218 µs | 968 µs | 4.45× |
<!-- samples medium | range {i:>=half} sort i:1 limit 100 (p50) | 1000 -->
<!-- samples medium | sort i:-1 limit 100 (p50) | 1000 -->
<!-- samples medium | count {i:>=half} (p50) | 1000 -->
<!-- samples medium | distinct g (p50) | 201 -->
<!-- samples medium | $group 100 buckets (p50) | 128 -->
<!-- samples medium | $match+$count over a scan (p50) | 1000 -->
<!-- samples medium | update_many 10% of docs (p50) | 89 -->
<!-- samples medium | $lookup+$count orders→users (p50) | 64 -->
<!-- samples medium | project {g,s} i:>=half limit 10000 (p50) | 58 -->
<!-- samples medium | sort s:-1 limit 100 (p50) | 54 -->
<!-- samples medium | sort s:1 no limit (p50) | 20 -->
| medium | bulk insert | 246k docs/s | 135k docs/s | 1.83× |
| medium | create index {i:1} | 22.9 ms | 68.3 ms | 2.98× |
| medium | find_one by {i:1} (p50) | 86 µs | 102 µs | 1.18× |
| medium | find_one by {i:1} (p95) | 157 µs | 192 µs | 1.22× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 767 µs | 949 µs | 1.24× |
| medium | sort i:-1 limit 100 (p50) | 713 µs | 910 µs | 1.28× |
| medium | count {i:>=half} (p50) | 811 µs | 5.9 ms | 7.34× |
| medium | distinct g (p50) | 4.0 ms | 12.9 ms | 3.20× |
| medium | $group 100 buckets (p50) | 8.1 ms | 12.6 ms | 1.56× |
| medium | $match+$count over a scan (p50) | 129 µs | 2.6 ms | 19.86× |
| medium | insert_one (p50) | 82 µs | 100 µs | 1.22× |
| medium | update_one by _id (p50) | 71 µs | 101 µs | 1.43× |
| medium | delete_one by _id (p50) | 65 µs | 95 µs | 1.47× |
| medium | update_many 10% of docs (p50) | 10.8 ms | 35.8 ms | 3.33× |
| medium | create index {g:1} | 30.4 ms | 82.7 ms | 2.72× |
| medium | delete_many 10% of docs | 24.3 ms | 42.7 ms | 1.76× |
| medium | $lookup+$count orders→users (p50) | 6.8 ms | 33.8 ms | 4.98× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 19.0 ms | 24.4 ms | 1.29× |
| medium | sort s:-1 limit 100 (p50) | 7.9 ms | 10.9 ms | 1.38× |
| medium | sort s:1 no limit (p50) | 120.7 ms | 150.9 ms | 1.25× |
| medium | dropDatabase | 336 µs | 1.2 ms | 3.43× |
<!-- samples huge | range {i:>=half} sort i:1 limit 100 (p50) | 1000 -->
<!-- samples huge | sort i:-1 limit 100 (p50) | 1000 -->
<!-- samples huge | count {i:>=half} (p50) | 1000 -->
<!-- samples huge | distinct g (p50) | 20 -->
<!-- samples huge | $group 100 buckets (p50) | 20 -->
<!-- samples huge | $match+$count over a scan (p50) | 1000 -->
<!-- samples huge | update_many 10% of docs (p50) | 20 -->
<!-- samples huge | $lookup+$count orders→users (p50) | 20 -->
<!-- samples huge | project {g,s} i:>=half limit 10000 (p50) | 83 -->
<!-- samples huge | sort s:-1 limit 100 (p50) | 20 -->
<!-- samples huge | sort s:1 no limit (p50) | 20 -->
| huge | bulk insert | 229k docs/s | 154k docs/s | 1.48× |
| huge | create index {i:1} | 139.0 ms | 409.9 ms | 2.95× |
| huge | find_one by {i:1} (p50) | 116 µs | 186 µs | 1.61× |
| huge | find_one by {i:1} (p95) | 198 µs | 373 µs | 1.89× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 885 µs | 953 µs | 1.08× |
| huge | sort i:-1 limit 100 (p50) | 715 µs | 816 µs | 1.14× |
| huge | count {i:>=half} (p50) | 4.3 ms | 22.1 ms | 5.17× |
| huge | distinct g (p50) | 42.9 ms | 127.5 ms | 2.97× |
| huge | $group 100 buckets (p50) | 76.4 ms | 114.7 ms | 1.50× |
| huge | $match+$count over a scan (p50) | 607 µs | 22.1 ms | 36.35× |
| huge | insert_one (p50) | 148 µs | 171 µs | 1.15× |
| huge | update_one by _id (p50) | 133 µs | 175 µs | 1.31× |
| huge | delete_one by _id (p50) | 130 µs | 162 µs | 1.25× |
| huge | update_many 10% of docs (p50) | 122.1 ms | 328.4 ms | 2.69× |
| huge | create index {g:1} | 236.0 ms | 412.3 ms | 1.75× |
| huge | delete_many 10% of docs | 351.1 ms | 402.4 ms | 1.15× |
| huge | $lookup+$count orders→users (p50) | 122.4 ms | 319.7 ms | 2.61× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 15.0 ms | 23.3 ms | 1.56× |
| huge | sort s:-1 limit 100 (p50) | 72.4 ms | 88.1 ms | 1.22× |
| huge | sort s:1 no limit (p50) | 1.18 s | 1.32 s | 1.11× |
| huge | forkDatabase 500k (O(1) COW) | 288 µs | 797.4 ms | 2764.60× |
| huge | dropDatabase | 253 µs | 505 µs | 1.99× |
<!-- load at end: 1.03/1.02/0.68 -->
