<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 92k docs/s | 55k docs/s | 1.68× |
| small | create index {i:1} | 1.5 ms | 12.5 ms | 8.24× |
| small | find_one by {i:1} (p50) | 142 µs | 173 µs | 1.22× |
| small | find_one by {i:1} (p95) | 293 µs | 596 µs | 2.04× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 988 µs | 1.2 ms | 1.24× |
| small | sort i:-1 limit 100 (p50) | 964 µs | 1.3 ms | 1.38× |
| small | count {i:>=half} (p50) | 154 µs | 768 µs | 5.01× |
| small | distinct g (p50) | 492 µs | 1.1 ms | 2.29× |
| small | $group 100 buckets (p50) | 1.5 ms | 1.9 ms | 1.24× |
| small | $match+$count over a scan (p50) | 210 µs | 642 µs | 3.06× |
| small | insert_one (p50) | 139 µs | 138 µs | 0.99× |
| small | update_one by _id (p50) | 114 µs | 143 µs | 1.26× |
| small | delete_one by _id (p50) | 117 µs | 147 µs | 1.26× |
| small | update_many 10% of docs (p50) | 1.5 ms | 3.5 ms | 2.35× |
| small | create index {g:1} | 1.7 ms | 52.0 ms | 31.44× |
| small | delete_many 10% of docs | 900 µs | 12.5 ms | 13.86× |
| small | $lookup+$count orders→users (p50) | 814 µs | 12.6 ms | 15.42× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.4 ms | 3.7 ms | 2.56× |
| small | sort s:-1 limit 100 (p50) | 1.8 ms | 3.6 ms | 2.02× |
| small | sort s:1 no limit (p50) | 5.9 ms | 11.5 ms | 1.95× |
| small | dropDatabase | 227 µs | 937 µs | 4.12× |
| medium | bulk insert | 91k docs/s | 101k docs/s | 0.90× |
| medium | create index {i:1} | 81.1 ms | 163.3 ms | 2.01× |
| medium | find_one by {i:1} (p50) | 133 µs | 168 µs | 1.27× |
| medium | find_one by {i:1} (p95) | 395 µs | 527 µs | 1.34× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 649 µs | 846 µs | 1.30× |
| medium | sort i:-1 limit 100 (p50) | 878 µs | 1.0 ms | 1.14× |
| medium | count {i:>=half} (p50) | 1.4 ms | 9.5 ms | 6.79× |
| medium | distinct g (p50) | 14.3 ms | 37.6 ms | 2.63× |
| medium | $group 100 buckets (p50) | 27.1 ms | 44.8 ms | 1.65× |
| medium | $match+$count over a scan (p50) | 1.4 ms | 8.4 ms | 5.86× |
| medium | insert_one (p50) | 143 µs | 127 µs | 0.89× |
| medium | update_one by _id (p50) | 131 µs | 128 µs | 0.98× |
| medium | delete_one by _id (p50) | 125 µs | 153 µs | 1.23× |
| medium | update_many 10% of docs (p50) | 36.4 ms | 107.3 ms | 2.95× |
| medium | create index {g:1} | 64.4 ms | 141.2 ms | 2.19× |
| medium | delete_many 10% of docs | 42.8 ms | 85.3 ms | 1.99× |
| medium | $lookup+$count orders→users (p50) | 46.2 ms | 130.8 ms | 2.83× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 27.5 ms | 39.3 ms | 1.43× |
| medium | sort s:-1 limit 100 (p50) | 24.8 ms | 30.1 ms | 1.21× |
| medium | sort s:1 no limit (p50) | 241.8 ms | 317.6 ms | 1.31× |
| medium | dropDatabase | 228 µs | 856 µs | 3.75× |
| huge | bulk insert | 123k docs/s | 109k docs/s | 1.14× |
| huge | create index {i:1} | 867.3 ms | 1.27 s | 1.46× |
| huge | find_one by {i:1} (p50) | 127 µs | 246 µs | 1.95× |
| huge | find_one by {i:1} (p95) | 264 µs | 564 µs | 2.14× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 652 µs | 906 µs | 1.39× |
| huge | sort i:-1 limit 100 (p50) | 1.1 ms | 759 µs | 0.67× |
| huge | count {i:>=half} (p50) | 10.3 ms | 80.1 ms | 7.79× |
| huge | distinct g (p50) | 113.3 ms | 366.9 ms | 3.24× |
| huge | $group 100 buckets (p50) | 228.0 ms | 442.2 ms | 1.94× |
| huge | $match+$count over a scan (p50) | 11.1 ms | 89.1 ms | 8.06× |
| huge | insert_one (p50) | 147 µs | 149 µs | 1.01× |
| huge | update_one by _id (p50) | 136 µs | 145 µs | 1.07× |
| huge | delete_one by _id (p50) | 101 µs | 158 µs | 1.56× |
| huge | update_many 10% of docs (p50) | 299.1 ms | 1.05 s | 3.51× |
| huge | create index {g:1} | 823.0 ms | 1.37 s | 1.66× |
| huge | delete_many 10% of docs | 491.0 ms | 823.8 ms | 1.68× |
| huge | $lookup+$count orders→users (p50) | 479.2 ms | 1.23 s | 2.57× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 32.4 ms | 33.8 ms | 1.05× |
| huge | sort s:-1 limit 100 (p50) | 223.4 ms | 312.0 ms | 1.40× |
| huge | sort s:1 no limit (p50) | 2.44 s | 3.23 s | 1.33× |
| huge | forkDatabase 500k (O(1) COW) | 108 µs | 2.02 s | 18769.70× |
| huge | dropDatabase | 110 µs | 405 µs | 3.69× |
