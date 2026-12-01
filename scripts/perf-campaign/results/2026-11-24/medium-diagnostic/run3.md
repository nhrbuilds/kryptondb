<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [50000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| medium | bulk insert | 193k docs/s | 183k docs/s | 0.95× |
| medium | create index {i:1} | 42.2 ms | 51.8 ms | 1.23× |
| medium | find_one by {i:1} (p50) | 55 µs | 160 µs | 2.93× |
| medium | find_one by {i:1} (p95) | 92 µs | 411 µs | 4.49× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 269 µs | 456 µs | 1.70× |
| medium | sort i:-1 limit 100 (p50) | 223 µs | 461 µs | 2.07× |
| medium | count {i:>=half} (p50) | 775 µs | 7.7 ms | 9.95× |
| medium | distinct g (p50) | 9.1 ms | 27.5 ms | 3.03× |
| medium | $group 100 buckets (p50) | 11.9 ms | 24.1 ms | 2.02× |
| medium | $match+$count over a scan (p50) | 642 µs | 4.7 ms | 7.31× |
| medium | insert_one (p50) | 55 µs | 101 µs | 1.85× |
| medium | update_one by _id (p50) | 66 µs | 120 µs | 1.83× |
| medium | delete_one by _id (p50) | 51 µs | 125 µs | 2.45× |
| medium | update_many 10% of docs (p50) | 25.2 ms | 51.4 ms | 2.04× |
| medium | create index {g:1} | 34.7 ms | 51.7 ms | 1.49× |
| medium | delete_many 10% of docs | 23.5 ms | 48.4 ms | 2.06× |
| medium | $lookup+$count orders→users (p50) | 30.3 ms | 53.8 ms | 1.77× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 13.5 ms | 15.7 ms | 1.16× |
| medium | sort s:-1 limit 100 (p50) | 13.2 ms | 15.2 ms | 1.15× |
| medium | sort s:1 no limit (p50) | 108.5 ms | 127.7 ms | 1.18× |
| medium | dropDatabase | 201 µs | 484 µs | 2.41× |
