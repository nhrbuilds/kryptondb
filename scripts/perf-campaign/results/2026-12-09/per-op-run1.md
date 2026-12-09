<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 51k docs/s | 25k docs/s | 2.06× |
| small | create index {i:1} | 5.1 ms | 26.9 ms | 5.31× |
| small | find_one by {i:1} (p50) | 206 µs | 276 µs | 1.34× |
| small | find_one by {i:1} (p95) | 2.4 ms | 1.6 ms | 0.67× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 797 µs | 1.4 ms | 1.70× |
| small | sort i:-1 limit 100 (p50) | 845 µs | 1.2 ms | 1.38× |
| small | count {i:>=half} (p50) | 211 µs | 760 µs | 3.61× |
| small | distinct g (p50) | 459 µs | 1.3 ms | 2.78× |
| small | $group 100 buckets (p50) | 2.2 ms | 2.7 ms | 1.25× |
| small | $match+$count over a scan (p50) | 290 µs | 886 µs | 3.06× |
| small | insert_one (p50) | 240 µs | 237 µs | 0.99× |
| small | update_one by _id (p50) | 197 µs | 191 µs | 0.97× |
| small | delete_one by _id (p50) | 179 µs | 187 µs | 1.04× |
| small | update_many 10% of docs (p50) | 943 µs | 2.5 ms | 2.69× |
| small | create index {g:1} | 2.8 ms | 27.6 ms | 9.75× |
| small | delete_many 10% of docs | 1.1 ms | 3.6 ms | 3.14× |
| small | $lookup+$count orders→users (p50) | 1.4 ms | 3.9 ms | 2.73× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.8 ms | 2.1 ms | 1.20× |
| small | sort s:-1 limit 100 (p50) | 2.0 ms | 2.2 ms | 1.14× |
| small | sort s:1 no limit (p50) | 6.1 ms | 8.8 ms | 1.45× |
| small | dropDatabase | 401 µs | 4.1 ms | 10.17× |
| medium | bulk insert | 119k docs/s | 108k docs/s | 1.10× |
| medium | create index {i:1} | 63.8 ms | 145.7 ms | 2.28× |
| medium | find_one by {i:1} (p50) | 122 µs | 174 µs | 1.42× |
| medium | find_one by {i:1} (p95) | 196 µs | 421 µs | 2.15× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 677 µs | 1000 µs | 1.48× |
| medium | sort i:-1 limit 100 (p50) | 609 µs | 2.5 ms | 4.08× |
| medium | count {i:>=half} (p50) | 1.1 ms | 11.0 ms | 9.94× |
| medium | distinct g (p50) | 12.7 ms | 42.1 ms | 3.32× |
| medium | $group 100 buckets (p50) | 23.9 ms | 50.0 ms | 2.09× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 10.7 ms | 9.52× |
| medium | insert_one (p50) | 121 µs | 227 µs | 1.87× |
| medium | update_one by _id (p50) | 104 µs | 240 µs | 2.30× |
| medium | delete_one by _id (p50) | 97 µs | 216 µs | 2.21× |
| medium | update_many 10% of docs (p50) | 28.6 ms | 100.4 ms | 3.52× |
| medium | create index {g:1} | 54.4 ms | 141.1 ms | 2.59× |
| medium | delete_many 10% of docs | 34.9 ms | 83.4 ms | 2.39× |
| medium | $lookup+$count orders→users (p50) | 50.6 ms | 153.9 ms | 3.04× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 26.1 ms | 38.7 ms | 1.48× |
| medium | sort s:-1 limit 100 (p50) | 25.8 ms | 33.3 ms | 1.29× |
| medium | sort s:1 no limit (p50) | 246.1 ms | 314.4 ms | 1.28× |
| medium | dropDatabase | 220 µs | 829 µs | 3.77× |
| huge | bulk insert | 123k docs/s | 107k docs/s | 1.14× |
| huge | create index {i:1} | 731.2 ms | 1.33 s | 1.82× |
| huge | find_one by {i:1} (p50) | 125 µs | 238 µs | 1.89× |
| huge | find_one by {i:1} (p95) | 289 µs | 580 µs | 2.00× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 672 µs | 790 µs | 1.17× |
| huge | sort i:-1 limit 100 (p50) | 529 µs | 769 µs | 1.45× |
| huge | count {i:>=half} (p50) | 11.0 ms | 88.3 ms | 8.06× |
| huge | distinct g (p50) | 129.5 ms | 387.2 ms | 2.99× |
| huge | $group 100 buckets (p50) | 256.3 ms | 497.8 ms | 1.94× |
| huge | $match+$count over a scan (p50) | 11.7 ms | 103.1 ms | 8.83× |
| huge | insert_one (p50) | 283 µs | 202 µs | 0.72× |
| huge | update_one by _id (p50) | 240 µs | 260 µs | 1.08× |
| huge | delete_one by _id (p50) | 225 µs | 247 µs | 1.10× |
| huge | update_many 10% of docs (p50) | 338.2 ms | 1.25 s | 3.70× |
| huge | create index {g:1} | 732.8 ms | 1.64 s | 2.24× |
| huge | delete_many 10% of docs | 439.0 ms | 1.20 s | 2.74× |
| huge | $lookup+$count orders→users (p50) | 450.9 ms | 1.42 s | 3.14× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 30.9 ms | 40.3 ms | 1.30× |
| huge | sort s:-1 limit 100 (p50) | 258.8 ms | 314.2 ms | 1.21× |
| huge | sort s:1 no limit (p50) | 2.71 s | 3.78 s | 1.39× |
| huge | forkDatabase 500k (O(1) COW) | 150 µs | 3.23 s | 21551.32× |
| huge | dropDatabase | 161 µs | 2.7 ms | 16.62× |
