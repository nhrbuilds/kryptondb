<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 39k docs/s | 27k docs/s | 1.46× |
| small | create index {i:1} | 1.8 ms | 25.9 ms | 14.22× |
| small | find_one by {i:1} (p50) | 326 µs | 230 µs | 0.71× |
| small | find_one by {i:1} (p95) | 2.9 ms | 933 µs | 0.33× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 1.6 ms | 885 µs | 0.55× |
| small | sort i:-1 limit 100 (p50) | 956 µs | 824 µs | 0.86× |
| small | count {i:>=half} (p50) | 350 µs | 537 µs | 1.53× |
| small | distinct g (p50) | 478 µs | 969 µs | 2.03× |
| small | $group 100 buckets (p50) | 1.2 ms | 2.2 ms | 1.82× |
| small | $match+$count over a scan (p50) | 144 µs | 562 µs | 3.89× |
| small | insert_one (p50) | 164 µs | 134 µs | 0.82× |
| small | update_one by _id (p50) | 127 µs | 319 µs | 2.51× |
| small | delete_one by _id (p50) | 119 µs | 504 µs | 4.24× |
| small | update_many 10% of docs (p50) | 902 µs | 8.8 ms | 9.74× |
| small | create index {g:1} | 1.3 ms | 45.5 ms | 34.93× |
| small | delete_many 10% of docs | 586 µs | 9.4 ms | 15.99× |
| small | $lookup+$count orders→users (p50) | 986 µs | 13.1 ms | 13.28× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.5 ms | 5.6 ms | 3.72× |
| small | sort s:-1 limit 100 (p50) | 1.7 ms | 6.4 ms | 3.74× |
| small | sort s:1 no limit (p50) | 6.9 ms | 19.2 ms | 2.78× |
| small | dropDatabase | 241 µs | 1.2 ms | 5.02× |
| medium | bulk insert | 45k docs/s | 81k docs/s | 0.56× |
| medium | create index {i:1} | 97.9 ms | 205.9 ms | 2.10× |
| medium | find_one by {i:1} (p50) | 244 µs | 243 µs | 1.00× |
| medium | find_one by {i:1} (p95) | 2.7 ms | 2.3 ms | 0.84× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 2.1 ms | 1.5 ms | 0.71× |
| medium | sort i:-1 limit 100 (p50) | 1.1 ms | 1.2 ms | 1.12× |
| medium | count {i:>=half} (p50) | 2.9 ms | 10.4 ms | 3.66× |
| medium | distinct g (p50) | 17.6 ms | 45.2 ms | 2.57× |
| medium | $group 100 buckets (p50) | 29.4 ms | 54.5 ms | 1.86× |
| medium | $match+$count over a scan (p50) | 2.4 ms | 10.7 ms | 4.54× |
| medium | insert_one (p50) | 198 µs | 159 µs | 0.81× |
| medium | update_one by _id (p50) | 149 µs | 251 µs | 1.68× |
| medium | delete_one by _id (p50) | 140 µs | 217 µs | 1.55× |
| medium | update_many 10% of docs (p50) | 33.2 ms | 144.2 ms | 4.34× |
| medium | create index {g:1} | 72.5 ms | 169.4 ms | 2.34× |
| medium | delete_many 10% of docs | 46.2 ms | 122.8 ms | 2.66× |
| medium | $lookup+$count orders→users (p50) | 53.5 ms | 149.8 ms | 2.80× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 36.5 ms | 40.4 ms | 1.11× |
| medium | sort s:-1 limit 100 (p50) | 30.2 ms | 42.2 ms | 1.40× |
| medium | sort s:1 no limit (p50) | 288.7 ms | 347.5 ms | 1.20× |
| medium | dropDatabase | 317 µs | 637 µs | 2.01× |
| huge | bulk insert | 122k docs/s | 102k docs/s | 1.20× |
| huge | create index {i:1} | 846.1 ms | 1.37 s | 1.62× |
| huge | find_one by {i:1} (p50) | 161 µs | 222 µs | 1.37× |
| huge | find_one by {i:1} (p95) | 301 µs | 557 µs | 1.85× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 826 µs | 1.1 ms | 1.34× |
| huge | sort i:-1 limit 100 (p50) | 957 µs | 1.6 ms | 1.64× |
| huge | count {i:>=half} (p50) | 13.5 ms | 79.7 ms | 5.90× |
| huge | distinct g (p50) | 136.4 ms | 387.2 ms | 2.84× |
| huge | $group 100 buckets (p50) | 247.8 ms | 470.7 ms | 1.90× |
| huge | $match+$count over a scan (p50) | 11.0 ms | 80.9 ms | 7.36× |
| huge | insert_one (p50) | 110 µs | 106 µs | 0.97× |
| huge | update_one by _id (p50) | 89 µs | 120 µs | 1.35× |
| huge | delete_one by _id (p50) | 90 µs | 131 µs | 1.46× |
| huge | update_many 10% of docs (p50) | 354.7 ms | 1.11 s | 3.13× |
| huge | create index {g:1} | 752.9 ms | 1.37 s | 1.82× |
| huge | delete_many 10% of docs | 473.6 ms | 927.2 ms | 1.96× |
| huge | $lookup+$count orders→users (p50) | 410.6 ms | 1.39 s | 3.38× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 29.4 ms | 34.1 ms | 1.16× |
| huge | sort s:-1 limit 100 (p50) | 260.5 ms | 333.0 ms | 1.28× |
| huge | sort s:1 no limit (p50) | 2.54 s | 3.74 s | 1.48× |
| huge | forkDatabase 500k (O(1) COW) | 173 µs | 2.03 s | 11719.74× |
| huge | dropDatabase | 302 µs | 427 µs | 1.42× |
