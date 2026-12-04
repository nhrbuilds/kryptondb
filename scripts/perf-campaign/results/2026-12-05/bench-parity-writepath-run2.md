<!-- NOTE: this file was produced by the PRE-FIX harness, whose ratio column was
     `mongod ÷ kryptondb` for EVERY row. For the two THROUGHPUT rows (docs/s, where more
     is better) that inverted the meaning: the corrected ratio is `kryptondb ÷ mongod`.
     Corrected here: medium bulk insert 1.18×, huge bulk insert 1.11×.
     Every latency row is unchanged (its direction was already correct).
     Superseded by bench-parity-writepath-run3.md / -run4.md, produced by the fixed
     harness. -->
<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (mongod ÷ kryptondb) |
|---:|---|---:|---:|---:|
| medium | bulk insert | 86k docs/s | 73k docs/s | 0.85× |
| medium | create index {i:1} | 134.5 ms | 141.2 ms | 1.05× |
| medium | find_one by {i:1} (p50) | 150 µs | 196 µs | 1.30× |
| medium | find_one by {i:1} (p95) | 283 µs | 637 µs | 2.25× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 857 µs | 848 µs | 0.99× |
| medium | sort i:-1 limit 100 (p50) | 659 µs | 916 µs | 1.39× |
| medium | count {i:>=half} (p50) | 1.5 ms | 9.9 ms | 6.60× |
| medium | distinct g (p50) | 23.5 ms | 43.0 ms | 1.83× |
| medium | $group 100 buckets (p50) | 25.4 ms | 47.2 ms | 1.85× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 10.0 ms | 9.54× |
| medium | insert_one (p50) | 166 µs | 168 µs | 1.01× |
| medium | update_one by _id (p50) | 123 µs | 168 µs | 1.37× |
| medium | delete_one by _id (p50) | 117 µs | 179 µs | 1.53× |
| medium | update_many 10% of docs (p50) | 70.8 ms | 120.0 ms | 1.69× |
| medium | create index {g:1} | 100.8 ms | 137.1 ms | 1.36× |
| medium | delete_many 10% of docs | 63.0 ms | 103.3 ms | 1.64× |
| medium | $lookup+$count orders→users (p50) | 52.2 ms | 160.9 ms | 3.08× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 42.3 ms | 40.2 ms | 0.95× |
| medium | sort s:-1 limit 100 (p50) | 32.3 ms | 38.2 ms | 1.18× |
| medium | sort s:1 no limit (p50) | 287.4 ms | 348.4 ms | 1.21× |
| medium | dropDatabase | 534 µs | 800 µs | 1.50× |
| huge | bulk insert | 91k docs/s | 82k docs/s | 0.90× |
| huge | create index {i:1} | 1.47 s | 1.49 s | 1.01× |
| huge | find_one by {i:1} (p50) | 122 µs | 285 µs | 2.33× |
| huge | find_one by {i:1} (p95) | 234 µs | 942 µs | 4.02× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 1.1 ms | 1.2 ms | 1.03× |
| huge | sort i:-1 limit 100 (p50) | 827 µs | 1.4 ms | 1.69× |
| huge | count {i:>=half} (p50) | 12.0 ms | 103.1 ms | 8.56× |
| huge | distinct g (p50) | 202.7 ms | 470.5 ms | 2.32× |
| huge | $group 100 buckets (p50) | 249.0 ms | 551.6 ms | 2.21× |
| huge | $match+$count over a scan (p50) | 11.1 ms | 109.8 ms | 9.88× |
| huge | insert_one (p50) | 122 µs | 297 µs | 2.43× |
| huge | update_one by _id (p50) | 109 µs | 387 µs | 3.57× |
| huge | delete_one by _id (p50) | 105 µs | 253 µs | 2.42× |
| huge | update_many 10% of docs (p50) | 666.1 ms | 1.37 s | 2.06× |
| huge | create index {g:1} | 1.15 s | 1.56 s | 1.36× |
| huge | delete_many 10% of docs | 616.6 ms | 960.0 ms | 1.56× |
| huge | $lookup+$count orders→users (p50) | 543.0 ms | 1.45 s | 2.67× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 37.3 ms | 43.6 ms | 1.17× |
| huge | sort s:-1 limit 100 (p50) | 316.9 ms | 365.3 ms | 1.15× |
| huge | sort s:1 no limit (p50) | 2.85 s | 3.83 s | 1.34× |
| huge | forkDatabase 500k (O(1) COW) | 93 µs | 2.30 s | 24736.56× |
| huge | dropDatabase | 100 µs | 493 µs | 4.94× |
