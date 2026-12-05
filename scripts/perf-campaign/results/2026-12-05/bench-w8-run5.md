<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 111k docs/s | 27k docs/s | 4.16× |
| small | create index {i:1} | 1.3 ms | 24.1 ms | 18.88× |
| small | find_one by {i:1} (p50) | 168 µs | 178 µs | 1.06× |
| small | find_one by {i:1} (p95) | 348 µs | 465 µs | 1.34× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 842 µs | 870 µs | 1.03× |
| small | sort i:-1 limit 100 (p50) | 821 µs | 855 µs | 1.04× |
| small | count {i:>=half} (p50) | 205 µs | 640 µs | 3.12× |
| small | distinct g (p50) | 503 µs | 1.2 ms | 2.44× |
| small | $group 100 buckets (p50) | 1.3 ms | 2.5 ms | 1.89× |
| small | $match+$count over a scan (p50) | 164 µs | 524 µs | 3.19× |
| small | insert_one (p50) | 127 µs | 138 µs | 1.09× |
| small | update_one by _id (p50) | 113 µs | 157 µs | 1.39× |
| small | delete_one by _id (p50) | 107 µs | 157 µs | 1.47× |
| small | update_many 10% of docs (p50) | 764 µs | 2.7 ms | 3.51× |
| small | create index {g:1} | 1.0 ms | 31.1 ms | 30.63× |
| small | delete_many 10% of docs | 902 µs | 3.5 ms | 3.89× |
| small | $lookup+$count orders→users (p50) | 1.2 ms | 4.6 ms | 3.93× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.5 ms | 2.2 ms | 1.52× |
| small | sort s:-1 limit 100 (p50) | 2.0 ms | 2.0 ms | 1.01× |
| small | sort s:1 no limit (p50) | 5.5 ms | 7.6 ms | 1.37× |
| small | dropDatabase | 294 µs | 1.4 ms | 4.60× |
| medium | bulk insert | 94k docs/s | 80k docs/s | 1.17× |
| medium | create index {i:1} | 73.7 ms | 145.0 ms | 1.97× |
| medium | find_one by {i:1} (p50) | 169 µs | 183 µs | 1.08× |
| medium | find_one by {i:1} (p95) | 450 µs | 434 µs | 0.97× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 690 µs | 742 µs | 1.08× |
| medium | sort i:-1 limit 100 (p50) | 1.1 ms | 1.0 ms | 0.98× |
| medium | count {i:>=half} (p50) | 1.3 ms | 10.0 ms | 7.53× |
| medium | distinct g (p50) | 14.3 ms | 41.6 ms | 2.90× |
| medium | $group 100 buckets (p50) | 26.9 ms | 56.2 ms | 2.09× |
| medium | $match+$count over a scan (p50) | 1.2 ms | 11.0 ms | 9.26× |
| medium | insert_one (p50) | 126 µs | 165 µs | 1.32× |
| medium | update_one by _id (p50) | 96 µs | 165 µs | 1.71× |
| medium | delete_one by _id (p50) | 88 µs | 175 µs | 1.99× |
| medium | update_many 10% of docs (p50) | 33.3 ms | 135.9 ms | 4.08× |
| medium | create index {g:1} | 63.9 ms | 167.6 ms | 2.62× |
| medium | delete_many 10% of docs | 52.1 ms | 125.3 ms | 2.40× |
| medium | $lookup+$count orders→users (p50) | 55.5 ms | 171.5 ms | 3.09× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 33.5 ms | 46.0 ms | 1.37× |
| medium | sort s:-1 limit 100 (p50) | 32.0 ms | 42.7 ms | 1.33× |
| medium | sort s:1 no limit (p50) | 301.0 ms | 380.3 ms | 1.26× |
| medium | dropDatabase | 231 µs | 4.3 ms | 18.53× |
| huge | bulk insert | 113k docs/s | 110k docs/s | 1.03× |
| huge | create index {i:1} | 760.0 ms | 1.31 s | 1.72× |
| huge | find_one by {i:1} (p50) | 149 µs | 245 µs | 1.65× |
| huge | find_one by {i:1} (p95) | 350 µs | 548 µs | 1.57× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 822 µs | 823 µs | 1.00× |
| huge | sort i:-1 limit 100 (p50) | 592 µs | 839 µs | 1.42× |
| huge | count {i:>=half} (p50) | 12.8 ms | 84.2 ms | 6.59× |
| huge | distinct g (p50) | 140.1 ms | 400.1 ms | 2.86× |
| huge | $group 100 buckets (p50) | 291.4 ms | 451.0 ms | 1.55× |
| huge | $match+$count over a scan (p50) | 13.5 ms | 83.0 ms | 6.13× |
| huge | insert_one (p50) | 185 µs | 137 µs | 0.74× |
| huge | update_one by _id (p50) | 130 µs | 165 µs | 1.27× |
| huge | delete_one by _id (p50) | 127 µs | 144 µs | 1.14× |
| huge | update_many 10% of docs (p50) | 357.1 ms | 1.11 s | 3.12× |
| huge | create index {g:1} | 788.1 ms | 1.32 s | 1.67× |
| huge | delete_many 10% of docs | 523.5 ms | 878.0 ms | 1.68× |
| huge | $lookup+$count orders→users (p50) | 559.8 ms | 1.28 s | 2.29× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 29.7 ms | 35.7 ms | 1.20× |
| huge | sort s:-1 limit 100 (p50) | 252.8 ms | 343.7 ms | 1.36× |
| huge | sort s:1 no limit (p50) | 2.70 s | 3.58 s | 1.33× |
| huge | forkDatabase 500k (O(1) COW) | 148 µs | 1.88 s | 12659.15× |
| huge | dropDatabase | 178 µs | 435 µs | 2.45× |
