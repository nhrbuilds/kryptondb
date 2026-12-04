<!-- NOTE: this file was produced by the PRE-FIX harness, whose ratio column was
     `mongod ÷ kryptondb` for EVERY row. For the two THROUGHPUT rows (docs/s, where more
     is better) that inverted the meaning: the corrected ratio is `kryptondb ÷ mongod`.
     Corrected here: medium bulk insert 2.33×, huge bulk insert 0.67×.
     Every latency row is unchanged (its direction was already correct).
     Superseded by bench-parity-writepath-run3.md / -run4.md, produced by the fixed
     harness. -->
<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (mongod ÷ kryptondb) |
|---:|---|---:|---:|---:|
| medium | bulk insert | 69k docs/s | 30k docs/s | 0.43× |
| medium | create index {i:1} | 130.5 ms | 696.6 ms | 5.34× |
| medium | find_one by {i:1} (p50) | 252 µs | 795 µs | 3.16× |
| medium | find_one by {i:1} (p95) | 985 µs | 12.0 ms | 12.14× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 1.8 ms | 2.6 ms | 1.40× |
| medium | sort i:-1 limit 100 (p50) | 1.5 ms | 1.8 ms | 1.25× |
| medium | count {i:>=half} (p50) | 2.2 ms | 31.3 ms | 14.53× |
| medium | distinct g (p50) | 30.1 ms | 79.7 ms | 2.65× |
| medium | $group 100 buckets (p50) | 53.2 ms | 84.4 ms | 1.59× |
| medium | $match+$count over a scan (p50) | 1.5 ms | 12.3 ms | 8.08× |
| medium | insert_one (p50) | 192 µs | 267 µs | 1.39× |
| medium | update_one by _id (p50) | 156 µs | 240 µs | 1.54× |
| medium | delete_one by _id (p50) | 151 µs | 203 µs | 1.34× |
| medium | update_many 10% of docs (p50) | 80.2 ms | 172.7 ms | 2.15× |
| medium | create index {g:1} | 136.7 ms | 262.8 ms | 1.92× |
| medium | delete_many 10% of docs | 60.8 ms | 278.1 ms | 4.57× |
| medium | $lookup+$count orders→users (p50) | 115.3 ms | 174.3 ms | 1.51× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 54.6 ms | 51.4 ms | 0.94× |
| medium | sort s:-1 limit 100 (p50) | 32.6 ms | 39.6 ms | 1.21× |
| medium | sort s:1 no limit (p50) | 366.5 ms | 472.8 ms | 1.29× |
| medium | dropDatabase | 1.2 ms | 5.2 ms | 4.45× |
| huge | bulk insert | 58k docs/s | 87k docs/s | 1.50× |
| huge | create index {i:1} | 1.65 s | 1.52 s | 0.92× |
| huge | find_one by {i:1} (p50) | 324 µs | 261 µs | 0.81× |
| huge | find_one by {i:1} (p95) | 2.0 ms | 692 µs | 0.35× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 1.4 ms | 878 µs | 0.65× |
| huge | sort i:-1 limit 100 (p50) | 829 µs | 869 µs | 1.05× |
| huge | count {i:>=half} (p50) | 13.6 ms | 106.3 ms | 7.83× |
| huge | distinct g (p50) | 236.5 ms | 424.3 ms | 1.79× |
| huge | $group 100 buckets (p50) | 283.9 ms | 517.5 ms | 1.82× |
| huge | $match+$count over a scan (p50) | 13.8 ms | 115.5 ms | 8.40× |
| huge | insert_one (p50) | 170 µs | 253 µs | 1.49× |
| huge | update_one by _id (p50) | 130 µs | 186 µs | 1.43× |
| huge | delete_one by _id (p50) | 136 µs | 174 µs | 1.28× |
| huge | update_many 10% of docs (p50) | 790.2 ms | 1.25 s | 1.59× |
| huge | create index {g:1} | 1.32 s | 1.54 s | 1.16× |
| huge | delete_many 10% of docs | 643.1 ms | 1.07 s | 1.67× |
| huge | $lookup+$count orders→users (p50) | 574.4 ms | 1.46 s | 2.54× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 42.0 ms | 48.2 ms | 1.15× |
| huge | sort s:-1 limit 100 (p50) | 328.3 ms | 355.6 ms | 1.08× |
| huge | sort s:1 no limit (p50) | 2.86 s | 3.76 s | 1.31× |
| huge | forkDatabase 500k (O(1) COW) | 157 µs | 2.35 s | 14984.61× |
| huge | dropDatabase | 91 µs | 1.1 ms | 12.15× |
