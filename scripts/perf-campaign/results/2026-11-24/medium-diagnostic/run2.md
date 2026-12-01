<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [50000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| medium | bulk insert | 191k docs/s | 187k docs/s | 0.97× |
| medium | create index {i:1} | 44.2 ms | 60.7 ms | 1.37× |
| medium | find_one by {i:1} (p50) | 53 µs | 158 µs | 3.01× |
| medium | find_one by {i:1} (p95) | 95 µs | 300 µs | 3.15× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 245 µs | 621 µs | 2.53× |
| medium | sort i:-1 limit 100 (p50) | 230 µs | 667 µs | 2.90× |
| medium | count {i:>=half} (p50) | 717 µs | 7.1 ms | 9.85× |
| medium | distinct g (p50) | 8.9 ms | 24.8 ms | 2.79× |
| medium | $group 100 buckets (p50) | 10.4 ms | 33.7 ms | 3.24× |
| medium | $match+$count over a scan (p50) | 721 µs | 3.8 ms | 5.30× |
| medium | insert_one (p50) | 55 µs | 104 µs | 1.90× |
| medium | update_one by _id (p50) | 54 µs | 102 µs | 1.88× |
| medium | delete_one by _id (p50) | 53 µs | 92 µs | 1.72× |
| medium | update_many 10% of docs (p50) | 23.9 ms | 45.0 ms | 1.88× |
| medium | create index {g:1} | 39.6 ms | 48.9 ms | 1.23× |
| medium | delete_many 10% of docs | 32.9 ms | 75.2 ms | 2.28× |
| medium | $lookup+$count orders→users (p50) | 36.3 ms | 90.3 ms | 2.49× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 13.3 ms | 22.5 ms | 1.70× |
| medium | sort s:-1 limit 100 (p50) | 13.9 ms | 17.7 ms | 1.27× |
| medium | sort s:1 no limit (p50) | 105.1 ms | 125.5 ms | 1.19× |
| medium | dropDatabase | 104 µs | 513 µs | 4.92× |
