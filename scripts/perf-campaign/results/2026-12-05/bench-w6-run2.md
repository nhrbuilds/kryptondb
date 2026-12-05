<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 102k docs/s | 32k docs/s | 3.17× |
| small | create index {i:1} | 1.6 ms | 23.8 ms | 14.43× |
| small | find_one by {i:1} (p50) | 105 µs | 169 µs | 1.60× |
| small | find_one by {i:1} (p95) | 183 µs | 489 µs | 2.67× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 687 µs | 878 µs | 1.28× |
| small | sort i:-1 limit 100 (p50) | 736 µs | 999 µs | 1.36× |
| small | count {i:>=half} (p50) | 134 µs | 496 µs | 3.71× |
| small | distinct g (p50) | 444 µs | 1.2 ms | 2.76× |
| small | $group 100 buckets (p50) | 1.4 ms | 2.2 ms | 1.63× |
| small | $match+$count over a scan (p50) | 144 µs | 665 µs | 4.62× |
| small | insert_one (p50) | 143 µs | 165 µs | 1.16× |
| small | update_one by _id (p50) | 120 µs | 149 µs | 1.24× |
| small | delete_one by _id (p50) | 95 µs | 155 µs | 1.63× |
| small | update_many 10% of docs (p50) | 996 µs | 2.1 ms | 2.07× |
| small | create index {g:1} | 1.3 ms | 25.0 ms | 18.56× |
| small | delete_many 10% of docs | 653 µs | 2.9 ms | 4.49× |
| small | $lookup+$count orders→users (p50) | 664 µs | 3.9 ms | 5.90× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.6 ms | 1.8 ms | 1.15× |
| small | sort s:-1 limit 100 (p50) | 1.5 ms | 2.0 ms | 1.35× |
| small | sort s:1 no limit (p50) | 5.3 ms | 5.9 ms | 1.12× |
| small | dropDatabase | 202 µs | 923 µs | 4.56× |
| medium | bulk insert | 132k docs/s | 111k docs/s | 1.18× |
| medium | create index {i:1} | 81.7 ms | 126.9 ms | 1.55× |
| medium | find_one by {i:1} (p50) | 115 µs | 146 µs | 1.26× |
| medium | find_one by {i:1} (p95) | 218 µs | 413 µs | 1.89× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 525 µs | 821 µs | 1.56× |
| medium | sort i:-1 limit 100 (p50) | 666 µs | 1.3 ms | 2.01× |
| medium | count {i:>=half} (p50) | 970 µs | 9.6 ms | 9.91× |
| medium | distinct g (p50) | 10.9 ms | 41.5 ms | 3.79× |
| medium | $group 100 buckets (p50) | 21.5 ms | 46.9 ms | 2.18× |
| medium | $match+$count over a scan (p50) | 968 µs | 9.5 ms | 9.80× |
| medium | insert_one (p50) | 118 µs | 128 µs | 1.08× |
| medium | update_one by _id (p50) | 110 µs | 119 µs | 1.09× |
| medium | delete_one by _id (p50) | 118 µs | 143 µs | 1.21× |
| medium | update_many 10% of docs (p50) | 32.8 ms | 100.4 ms | 3.06× |
| medium | create index {g:1} | 70.3 ms | 133.8 ms | 1.90× |
| medium | delete_many 10% of docs | 40.6 ms | 80.5 ms | 1.98× |
| medium | $lookup+$count orders→users (p50) | 46.2 ms | 125.6 ms | 2.72× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 30.6 ms | 36.2 ms | 1.18× |
| medium | sort s:-1 limit 100 (p50) | 26.7 ms | 33.8 ms | 1.26× |
| medium | sort s:1 no limit (p50) | 249.5 ms | 308.8 ms | 1.24× |
| medium | dropDatabase | 211 µs | 732 µs | 3.46× |
| huge | bulk insert | 131k docs/s | 113k docs/s | 1.16× |
| huge | create index {i:1} | 964.4 ms | 1.23 s | 1.27× |
| huge | find_one by {i:1} (p50) | 124 µs | 480 µs | 3.86× |
| huge | find_one by {i:1} (p95) | 284 µs | 1.4 ms | 4.79× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 587 µs | 868 µs | 1.48× |
| huge | sort i:-1 limit 100 (p50) | 571 µs | 1.4 ms | 2.37× |
| huge | count {i:>=half} (p50) | 10.8 ms | 87.4 ms | 8.12× |
| huge | distinct g (p50) | 121.8 ms | 357.1 ms | 2.93× |
| huge | $group 100 buckets (p50) | 213.5 ms | 459.5 ms | 2.15× |
| huge | $match+$count over a scan (p50) | 10.3 ms | 84.3 ms | 8.19× |
| huge | insert_one (p50) | 150 µs | 129 µs | 0.86× |
| huge | update_one by _id (p50) | 149 µs | 132 µs | 0.89× |
| huge | delete_one by _id (p50) | 149 µs | 162 µs | 1.09× |
| huge | update_many 10% of docs (p50) | 344.4 ms | 1.08 s | 3.14× |
| huge | create index {g:1} | 716.3 ms | 1.41 s | 1.97× |
| huge | delete_many 10% of docs | 461.0 ms | 872.2 ms | 1.89× |
| huge | $lookup+$count orders→users (p50) | 381.8 ms | 1.30 s | 3.41× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 28.6 ms | 33.9 ms | 1.19× |
| huge | sort s:-1 limit 100 (p50) | 244.5 ms | 319.3 ms | 1.31× |
| huge | sort s:1 no limit (p50) | 2.39 s | 3.21 s | 1.34× |
| huge | forkDatabase 500k (O(1) COW) | 195 µs | 1.93 s | 9861.26× |
| huge | dropDatabase | 115 µs | 463 µs | 4.02× |
