<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 57k docs/s | 28k docs/s | 1.99× |
| small | create index {i:1} | 5.5 ms | 31.6 ms | 5.77× |
| small | find_one by {i:1} (p50) | 250 µs | 251 µs | 1.00× |
| small | find_one by {i:1} (p95) | 640 µs | 829 µs | 1.30× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 889 µs | 997 µs | 1.12× |
| small | sort i:-1 limit 100 (p50) | 949 µs | 1.0 ms | 1.06× |
| small | count {i:>=half} (p50) | 202 µs | 752 µs | 3.73× |
| small | distinct g (p50) | 498 µs | 1.1 ms | 2.21× |
| small | $group 100 buckets (p50) | 1.7 ms | 3.1 ms | 1.76× |
| small | $match+$count over a scan (p50) | 253 µs | 1.5 ms | 5.76× |
| small | insert_one (p50) | 287 µs | 224 µs | 0.78× |
| small | update_one by _id (p50) | 238 µs | 265 µs | 1.11× |
| small | delete_one by _id (p50) | 252 µs | 221 µs | 0.88× |
| small | update_many 10% of docs (p50) | 2.7 ms | 2.1 ms | 0.78× |
| small | create index {g:1} | 5.4 ms | 30.1 ms | 5.57× |
| small | delete_many 10% of docs | 4.0 ms | 3.1 ms | 0.77× |
| small | $lookup+$count orders→users (p50) | 6.8 ms | 3.2 ms | 0.47× |
| small | project {g,s} i:>=half limit 10000 (p50) | 7.7 ms | 2.9 ms | 0.38× |
| small | sort s:-1 limit 100 (p50) | 5.7 ms | 3.8 ms | 0.67× |
| small | sort s:1 no limit (p50) | 7.1 ms | 14.3 ms | 2.02× |
| small | dropDatabase | 279 µs | 1.1 ms | 3.78× |
| medium | bulk insert | 48k docs/s | 55k docs/s | 0.87× |
| medium | create index {i:1} | 195.4 ms | 208.3 ms | 1.07× |
| medium | find_one by {i:1} (p50) | 297 µs | 388 µs | 1.31× |
| medium | find_one by {i:1} (p95) | 1.4 ms | 968 µs | 0.70× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 1.1 ms | 1.6 ms | 1.40× |
| medium | sort i:-1 limit 100 (p50) | 1.2 ms | 1.3 ms | 1.09× |
| medium | count {i:>=half} (p50) | 2.1 ms | 13.2 ms | 6.27× |
| medium | distinct g (p50) | 18.5 ms | 45.9 ms | 2.49× |
| medium | $group 100 buckets (p50) | 66.0 ms | 51.8 ms | 0.79× |
| medium | $match+$count over a scan (p50) | 4.5 ms | 12.1 ms | 2.70× |
| medium | insert_one (p50) | 363 µs | 208 µs | 0.57× |
| medium | update_one by _id (p50) | 350 µs | 192 µs | 0.55× |
| medium | delete_one by _id (p50) | 356 µs | 201 µs | 0.56× |
| medium | update_many 10% of docs (p50) | 39.4 ms | 138.4 ms | 3.51× |
| medium | create index {g:1} | 110.3 ms | 184.2 ms | 1.67× |
| medium | delete_many 10% of docs | 74.7 ms | 125.9 ms | 1.69× |
| medium | $lookup+$count orders→users (p50) | 144.8 ms | 145.6 ms | 1.01× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 39.9 ms | 39.1 ms | 0.98× |
| medium | sort s:-1 limit 100 (p50) | 29.4 ms | 37.5 ms | 1.28× |
| medium | sort s:1 no limit (p50) | 398.4 ms | 370.5 ms | 0.93× |
| medium | dropDatabase | 3.4 ms | 1.4 ms | 0.41× |
| huge | bulk insert | 85k docs/s | 94k docs/s | 0.91× |
| huge | create index {i:1} | 882.7 ms | 1.48 s | 1.68× |
| huge | find_one by {i:1} (p50) | 240 µs | 364 µs | 1.51× |
| huge | find_one by {i:1} (p95) | 1.3 ms | 814 µs | 0.64× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 864 µs | 1.1 ms | 1.31× |
| huge | sort i:-1 limit 100 (p50) | 1.2 ms | 1.4 ms | 1.20× |
| huge | count {i:>=half} (p50) | 13.8 ms | 110.6 ms | 8.02× |
| huge | distinct g (p50) | 147.9 ms | 394.2 ms | 2.67× |
| huge | $group 100 buckets (p50) | 299.2 ms | 538.8 ms | 1.80× |
| huge | $match+$count over a scan (p50) | 27.3 ms | 111.7 ms | 4.08× |
| huge | insert_one (p50) | 291 µs | 157 µs | 0.54× |
| huge | update_one by _id (p50) | 156 µs | 242 µs | 1.55× |
| huge | delete_one by _id (p50) | 145 µs | 219 µs | 1.50× |
| huge | update_many 10% of docs (p50) | 324.3 ms | 1.27 s | 3.93× |
| huge | create index {g:1} | 770.7 ms | 1.71 s | 2.22× |
| huge | delete_many 10% of docs | 550.9 ms | 1.02 s | 1.84× |
| huge | $lookup+$count orders→users (p50) | 666.5 ms | 1.45 s | 2.18× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 87.9 ms | 46.2 ms | 0.53× |
| huge | sort s:-1 limit 100 (p50) | 297.1 ms | 372.8 ms | 1.25× |
| huge | sort s:1 no limit (p50) | 3.25 s | 3.71 s | 1.14× |
| huge | forkDatabase 500k (O(1) COW) | 200 µs | 2.10 s | 10484.80× |
| huge | dropDatabase | 144 µs | 466 µs | 3.23× |
