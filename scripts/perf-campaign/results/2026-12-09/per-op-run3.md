<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 135k docs/s | 35k docs/s | 3.90× |
| small | create index {i:1} | 1.1 ms | 22.7 ms | 21.49× |
| small | find_one by {i:1} (p50) | 105 µs | 146 µs | 1.39× |
| small | find_one by {i:1} (p95) | 202 µs | 373 µs | 1.84× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 667 µs | 868 µs | 1.30× |
| small | sort i:-1 limit 100 (p50) | 685 µs | 894 µs | 1.30× |
| small | count {i:>=half} (p50) | 160 µs | 444 µs | 2.77× |
| small | distinct g (p50) | 373 µs | 921 µs | 2.47× |
| small | $group 100 buckets (p50) | 970 µs | 1.8 ms | 1.85× |
| small | $match+$count over a scan (p50) | 151 µs | 480 µs | 3.17× |
| small | insert_one (p50) | 122 µs | 128 µs | 1.05× |
| small | update_one by _id (p50) | 114 µs | 133 µs | 1.17× |
| small | delete_one by _id (p50) | 102 µs | 137 µs | 1.35× |
| small | update_many 10% of docs (p50) | 758 µs | 2.0 ms | 2.61× |
| small | create index {g:1} | 1.1 ms | 24.0 ms | 21.99× |
| small | delete_many 10% of docs | 578 µs | 2.6 ms | 4.48× |
| small | $lookup+$count orders→users (p50) | 745 µs | 3.4 ms | 4.57× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.2 ms | 1.8 ms | 1.53× |
| small | sort s:-1 limit 100 (p50) | 1.4 ms | 1.8 ms | 1.25× |
| small | sort s:1 no limit (p50) | 5.3 ms | 5.8 ms | 1.09× |
| small | dropDatabase | 164 µs | 967 µs | 5.90× |
| medium | bulk insert | 149k docs/s | 109k docs/s | 1.38× |
| medium | create index {i:1} | 57.4 ms | 138.4 ms | 2.41× |
| medium | find_one by {i:1} (p50) | 100 µs | 166 µs | 1.66× |
| medium | find_one by {i:1} (p95) | 209 µs | 454 µs | 2.18× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 711 µs | 931 µs | 1.31× |
| medium | sort i:-1 limit 100 (p50) | 670 µs | 871 µs | 1.30× |
| medium | count {i:>=half} (p50) | 1.2 ms | 8.6 ms | 7.15× |
| medium | distinct g (p50) | 12.2 ms | 41.1 ms | 3.37× |
| medium | $group 100 buckets (p50) | 21.2 ms | 45.2 ms | 2.13× |
| medium | $match+$count over a scan (p50) | 971 µs | 8.6 ms | 8.83× |
| medium | insert_one (p50) | 121 µs | 123 µs | 1.01× |
| medium | update_one by _id (p50) | 103 µs | 124 µs | 1.20× |
| medium | delete_one by _id (p50) | 91 µs | 144 µs | 1.58× |
| medium | update_many 10% of docs (p50) | 27.3 ms | 98.0 ms | 3.59× |
| medium | create index {g:1} | 52.3 ms | 128.1 ms | 2.45× |
| medium | delete_many 10% of docs | 32.1 ms | 74.4 ms | 2.31× |
| medium | $lookup+$count orders→users (p50) | 44.0 ms | 107.7 ms | 2.45× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 23.3 ms | 30.5 ms | 1.31× |
| medium | sort s:-1 limit 100 (p50) | 23.1 ms | 30.1 ms | 1.30× |
| medium | sort s:1 no limit (p50) | 240.1 ms | 280.1 ms | 1.17× |
| medium | dropDatabase | 1.9 ms | 1.0 ms | 0.53× |
| huge | bulk insert | 150k docs/s | 128k docs/s | 1.17× |
| huge | create index {i:1} | 658.7 ms | 1.15 s | 1.75× |
| huge | find_one by {i:1} (p50) | 100 µs | 209 µs | 2.09× |
| huge | find_one by {i:1} (p95) | 188 µs | 532 µs | 2.82× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 672 µs | 699 µs | 1.04× |
| huge | sort i:-1 limit 100 (p50) | 670 µs | 973 µs | 1.45× |
| huge | count {i:>=half} (p50) | 10.3 ms | 80.2 ms | 7.81× |
| huge | distinct g (p50) | 117.3 ms | 358.9 ms | 3.06× |
| huge | $group 100 buckets (p50) | 208.2 ms | 423.2 ms | 2.03× |
| huge | $match+$count over a scan (p50) | 10.5 ms | 79.3 ms | 7.55× |
| huge | insert_one (p50) | 120 µs | 126 µs | 1.05× |
| huge | update_one by _id (p50) | 107 µs | 122 µs | 1.14× |
| huge | delete_one by _id (p50) | 98 µs | 119 µs | 1.21× |
| huge | update_many 10% of docs (p50) | 284.1 ms | 961.3 ms | 3.38× |
| huge | create index {g:1} | 639.8 ms | 1.22 s | 1.90× |
| huge | delete_many 10% of docs | 450.5 ms | 784.4 ms | 1.74× |
| huge | $lookup+$count orders→users (p50) | 444.7 ms | 1.09 s | 2.44× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 23.5 ms | 30.2 ms | 1.29× |
| huge | sort s:-1 limit 100 (p50) | 219.7 ms | 296.6 ms | 1.35× |
| huge | sort s:1 no limit (p50) | 2.24 s | 2.98 s | 1.33× |
| huge | forkDatabase 500k (O(1) COW) | 116 µs | 1.65 s | 14244.10× |
| huge | dropDatabase | 129 µs | 463 µs | 3.58× |
