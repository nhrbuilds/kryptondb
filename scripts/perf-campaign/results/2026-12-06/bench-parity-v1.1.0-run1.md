<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 95k docs/s | 32k docs/s | 2.99× |
| small | create index {i:1} | 1.5 ms | 26.3 ms | 17.82× |
| small | find_one by {i:1} (p50) | 121 µs | 166 µs | 1.37× |
| small | find_one by {i:1} (p95) | 217 µs | 299 µs | 1.38× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 841 µs | 929 µs | 1.11× |
| small | sort i:-1 limit 100 (p50) | 791 µs | 923 µs | 1.17× |
| small | count {i:>=half} (p50) | 143 µs | 549 µs | 3.85× |
| small | distinct g (p50) | 387 µs | 1.1 ms | 2.81× |
| small | $group 100 buckets (p50) | 1.2 ms | 2.1 ms | 1.78× |
| small | $match+$count over a scan (p50) | 137 µs | 598 µs | 4.38× |
| small | insert_one (p50) | 136 µs | 154 µs | 1.14× |
| small | update_one by _id (p50) | 118 µs | 164 µs | 1.39× |
| small | delete_one by _id (p50) | 113 µs | 154 µs | 1.37× |
| small | update_many 10% of docs (p50) | 721 µs | 2.2 ms | 3.03× |
| small | create index {g:1} | 1.1 ms | 25.8 ms | 22.59× |
| small | delete_many 10% of docs | 572 µs | 3.2 ms | 5.57× |
| small | $lookup+$count orders→users (p50) | 1.5 ms | 4.0 ms | 2.68× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.5 ms | 1.9 ms | 1.21× |
| small | sort s:-1 limit 100 (p50) | 1.7 ms | 2.1 ms | 1.27× |
| small | sort s:1 no limit (p50) | 6.1 ms | 6.2 ms | 1.02× |
| small | dropDatabase | 176 µs | 805 µs | 4.57× |
| medium | bulk insert | 107k docs/s | 95k docs/s | 1.12× |
| medium | create index {i:1} | 80.3 ms | 156.5 ms | 1.95× |
| medium | find_one by {i:1} (p50) | 133 µs | 169 µs | 1.27× |
| medium | find_one by {i:1} (p95) | 236 µs | 411 µs | 1.74× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 758 µs | 1.1 ms | 1.47× |
| medium | sort i:-1 limit 100 (p50) | 631 µs | 1.1 ms | 1.68× |
| medium | count {i:>=half} (p50) | 1.1 ms | 9.9 ms | 8.91× |
| medium | distinct g (p50) | 13.7 ms | 38.7 ms | 2.83× |
| medium | $group 100 buckets (p50) | 26.0 ms | 46.5 ms | 1.79× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 10.4 ms | 9.26× |
| medium | insert_one (p50) | 136 µs | 129 µs | 0.95× |
| medium | update_one by _id (p50) | 115 µs | 163 µs | 1.42× |
| medium | delete_one by _id (p50) | 115 µs | 165 µs | 1.44× |
| medium | update_many 10% of docs (p50) | 30.1 ms | 117.9 ms | 3.92× |
| medium | create index {g:1} | 55.4 ms | 164.5 ms | 2.97× |
| medium | delete_many 10% of docs | 39.3 ms | 93.1 ms | 2.37× |
| medium | $lookup+$count orders→users (p50) | 57.7 ms | 133.6 ms | 2.31× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 30.1 ms | 32.8 ms | 1.09× |
| medium | sort s:-1 limit 100 (p50) | 26.4 ms | 32.0 ms | 1.21× |
| medium | sort s:1 no limit (p50) | 276.7 ms | 353.1 ms | 1.28× |
| medium | dropDatabase | 199 µs | 711 µs | 3.58× |
| huge | bulk insert | 122k docs/s | 106k docs/s | 1.15× |
| huge | create index {i:1} | 836.9 ms | 1.33 s | 1.59× |
| huge | find_one by {i:1} (p50) | 117 µs | 290 µs | 2.47× |
| huge | find_one by {i:1} (p95) | 209 µs | 654 µs | 3.13× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 687 µs | 1.2 ms | 1.71× |
| huge | sort i:-1 limit 100 (p50) | 597 µs | 898 µs | 1.50× |
| huge | count {i:>=half} (p50) | 11.7 ms | 84.1 ms | 7.20× |
| huge | distinct g (p50) | 125.7 ms | 418.3 ms | 3.33× |
| huge | $group 100 buckets (p50) | 260.7 ms | 519.5 ms | 1.99× |
| huge | $match+$count over a scan (p50) | 11.0 ms | 82.3 ms | 7.49× |
| huge | insert_one (p50) | 135 µs | 137 µs | 1.01× |
| huge | update_one by _id (p50) | 105 µs | 203 µs | 1.92× |
| huge | delete_one by _id (p50) | 105 µs | 171 µs | 1.63× |
| huge | update_many 10% of docs (p50) | 311.6 ms | 1.16 s | 3.72× |
| huge | create index {g:1} | 803.8 ms | 1.43 s | 1.78× |
| huge | delete_many 10% of docs | 519.9 ms | 929.8 ms | 1.79× |
| huge | $lookup+$count orders→users (p50) | 462.7 ms | 1.40 s | 3.02× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 29.4 ms | 32.8 ms | 1.11× |
| huge | sort s:-1 limit 100 (p50) | 264.5 ms | 354.3 ms | 1.34× |
| huge | sort s:1 no limit (p50) | 2.70 s | 3.61 s | 1.34× |
| huge | forkDatabase 500k (O(1) COW) | 181 µs | 1.92 s | 10627.07× |
| huge | dropDatabase | 243 µs | 472 µs | 1.94× |
