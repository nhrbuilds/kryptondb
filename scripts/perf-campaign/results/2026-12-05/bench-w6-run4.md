<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 106k docs/s | 34k docs/s | 3.08× |
| small | create index {i:1} | 1.7 ms | 26.0 ms | 15.05× |
| small | find_one by {i:1} (p50) | 151 µs | 159 µs | 1.05× |
| small | find_one by {i:1} (p95) | 287 µs | 287 µs | 1.00× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 854 µs | 899 µs | 1.05× |
| small | sort i:-1 limit 100 (p50) | 850 µs | 841 µs | 0.99× |
| small | count {i:>=half} (p50) | 160 µs | 441 µs | 2.76× |
| small | distinct g (p50) | 462 µs | 1.0 ms | 2.25× |
| small | $group 100 buckets (p50) | 1.2 ms | 2.0 ms | 1.69× |
| small | $match+$count over a scan (p50) | 161 µs | 585 µs | 3.64× |
| small | insert_one (p50) | 133 µs | 141 µs | 1.06× |
| small | update_one by _id (p50) | 126 µs | 146 µs | 1.16× |
| small | delete_one by _id (p50) | 122 µs | 135 µs | 1.11× |
| small | update_many 10% of docs (p50) | 822 µs | 2.2 ms | 2.73× |
| small | create index {g:1} | 1.4 ms | 24.1 ms | 17.32× |
| small | delete_many 10% of docs | 875 µs | 3.1 ms | 3.53× |
| small | $lookup+$count orders→users (p50) | 811 µs | 3.5 ms | 4.31× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.5 ms | 2.0 ms | 1.37× |
| small | sort s:-1 limit 100 (p50) | 1.8 ms | 2.1 ms | 1.16× |
| small | sort s:1 no limit (p50) | 4.9 ms | 7.1 ms | 1.45× |
| small | dropDatabase | 201 µs | 750 µs | 3.74× |
| medium | bulk insert | 110k docs/s | 104k docs/s | 1.06× |
| medium | create index {i:1} | 80.1 ms | 141.7 ms | 1.77× |
| medium | find_one by {i:1} (p50) | 128 µs | 191 µs | 1.50× |
| medium | find_one by {i:1} (p95) | 237 µs | 446 µs | 1.88× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 782 µs | 832 µs | 1.06× |
| medium | sort i:-1 limit 100 (p50) | 936 µs | 923 µs | 0.99× |
| medium | count {i:>=half} (p50) | 1.3 ms | 8.8 ms | 6.58× |
| medium | distinct g (p50) | 13.4 ms | 34.6 ms | 2.59× |
| medium | $group 100 buckets (p50) | 25.6 ms | 44.8 ms | 1.75× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 9.0 ms | 7.92× |
| medium | insert_one (p50) | 113 µs | 129 µs | 1.14× |
| medium | update_one by _id (p50) | 120 µs | 160 µs | 1.34× |
| medium | delete_one by _id (p50) | 119 µs | 162 µs | 1.36× |
| medium | update_many 10% of docs (p50) | 30.9 ms | 109.7 ms | 3.55× |
| medium | create index {g:1} | 59.1 ms | 148.5 ms | 2.51× |
| medium | delete_many 10% of docs | 40.7 ms | 88.0 ms | 2.16× |
| medium | $lookup+$count orders→users (p50) | 42.4 ms | 133.2 ms | 3.14× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 26.9 ms | 35.0 ms | 1.30× |
| medium | sort s:-1 limit 100 (p50) | 23.8 ms | 31.0 ms | 1.30× |
| medium | sort s:1 no limit (p50) | 241.5 ms | 307.5 ms | 1.27× |
| medium | dropDatabase | 228 µs | 748 µs | 3.28× |
| huge | bulk insert | 137k docs/s | 115k docs/s | 1.19× |
| huge | create index {i:1} | 853.7 ms | 1.30 s | 1.52× |
| huge | find_one by {i:1} (p50) | 114 µs | 331 µs | 2.91× |
| huge | find_one by {i:1} (p95) | 165 µs | 1.9 ms | 11.46× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 543 µs | 933 µs | 1.72× |
| huge | sort i:-1 limit 100 (p50) | 523 µs | 1.3 ms | 2.51× |
| huge | count {i:>=half} (p50) | 9.9 ms | 77.4 ms | 7.85× |
| huge | distinct g (p50) | 110.0 ms | 363.8 ms | 3.31× |
| huge | $group 100 buckets (p50) | 225.2 ms | 454.3 ms | 2.02× |
| huge | $match+$count over a scan (p50) | 11.2 ms | 87.0 ms | 7.74× |
| huge | insert_one (p50) | 150 µs | 192 µs | 1.28× |
| huge | update_one by _id (p50) | 116 µs | 181 µs | 1.56× |
| huge | delete_one by _id (p50) | 116 µs | 189 µs | 1.63× |
| huge | update_many 10% of docs (p50) | 309.1 ms | 1.05 s | 3.39× |
| huge | create index {g:1} | 838.6 ms | 1.39 s | 1.66× |
| huge | delete_many 10% of docs | 485.4 ms | 1.19 s | 2.46× |
| huge | $lookup+$count orders→users (p50) | 460.7 ms | 1.25 s | 2.71× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 30.0 ms | 36.7 ms | 1.22× |
| huge | sort s:-1 limit 100 (p50) | 243.0 ms | 287.8 ms | 1.18× |
| huge | sort s:1 no limit (p50) | 2.41 s | 3.22 s | 1.34× |
| huge | forkDatabase 500k (O(1) COW) | 98 µs | 2.01 s | 20394.90× |
| huge | dropDatabase | 160 µs | 562 µs | 3.51× |
