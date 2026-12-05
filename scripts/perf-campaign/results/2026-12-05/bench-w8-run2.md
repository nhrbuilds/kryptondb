<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 39k docs/s | 27k docs/s | 1.45× |
| small | create index {i:1} | 1.5 ms | 25.0 ms | 17.00× |
| small | find_one by {i:1} (p50) | 175 µs | 546 µs | 3.12× |
| small | find_one by {i:1} (p95) | 586 µs | 4.7 ms | 8.10× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 776 µs | 4.8 ms | 6.12× |
| small | sort i:-1 limit 100 (p50) | 703 µs | 2.9 ms | 4.19× |
| small | count {i:>=half} (p50) | 153 µs | 1.4 ms | 8.94× |
| small | distinct g (p50) | 411 µs | 1.8 ms | 4.37× |
| small | $group 100 buckets (p50) | 1.3 ms | 7.0 ms | 5.24× |
| small | $match+$count over a scan (p50) | 155 µs | 2.0 ms | 12.71× |
| small | insert_one (p50) | 160 µs | 557 µs | 3.48× |
| small | update_one by _id (p50) | 160 µs | 701 µs | 4.39× |
| small | delete_one by _id (p50) | 119 µs | 487 µs | 4.11× |
| small | update_many 10% of docs (p50) | 1.5 ms | 4.1 ms | 2.65× |
| small | create index {g:1} | 1.6 ms | 38.5 ms | 24.39× |
| small | delete_many 10% of docs | 1.1 ms | 7.4 ms | 6.49× |
| small | $lookup+$count orders→users (p50) | 2.2 ms | 24.2 ms | 10.94× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.7 ms | 12.2 ms | 7.07× |
| small | sort s:-1 limit 100 (p50) | 2.1 ms | 7.8 ms | 3.76× |
| small | sort s:1 no limit (p50) | 7.2 ms | 13.0 ms | 1.80× |
| small | dropDatabase | 519 µs | 1.1 ms | 2.19× |
| medium | bulk insert | 36k docs/s | 79k docs/s | 0.45× |
| medium | create index {i:1} | 142.8 ms | 158.9 ms | 1.11× |
| medium | find_one by {i:1} (p50) | 265 µs | 304 µs | 1.15× |
| medium | find_one by {i:1} (p95) | 3.3 ms | 1.2 ms | 0.36× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 3.7 ms | 1.8 ms | 0.50× |
| medium | sort i:-1 limit 100 (p50) | 4.9 ms | 3.5 ms | 0.71× |
| medium | count {i:>=half} (p50) | 6.4 ms | 14.1 ms | 2.21× |
| medium | distinct g (p50) | 104.4 ms | 45.8 ms | 0.44× |
| medium | $group 100 buckets (p50) | 81.2 ms | 61.1 ms | 0.75× |
| medium | $match+$count over a scan (p50) | 2.9 ms | 13.0 ms | 4.52× |
| medium | insert_one (p50) | 336 µs | 460 µs | 1.37× |
| medium | update_one by _id (p50) | 320 µs | 516 µs | 1.61× |
| medium | delete_one by _id (p50) | 294 µs | 479 µs | 1.63× |
| medium | update_many 10% of docs (p50) | 73.0 ms | 165.6 ms | 2.27× |
| medium | create index {g:1} | 133.2 ms | 195.2 ms | 1.47× |
| medium | delete_many 10% of docs | 80.4 ms | 120.8 ms | 1.50× |
| medium | $lookup+$count orders→users (p50) | 181.6 ms | 185.1 ms | 1.02× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 59.1 ms | 53.9 ms | 0.91× |
| medium | sort s:-1 limit 100 (p50) | 59.3 ms | 66.5 ms | 1.12× |
| medium | sort s:1 no limit (p50) | 565.9 ms | 446.0 ms | 0.79× |
| medium | dropDatabase | 340 µs | 1.9 ms | 5.66× |
| huge | bulk insert | 104k docs/s | 78k docs/s | 1.34× |
| huge | create index {i:1} | 793.2 ms | 1.48 s | 1.86× |
| huge | find_one by {i:1} (p50) | 144 µs | 277 µs | 1.92× |
| huge | find_one by {i:1} (p95) | 298 µs | 794 µs | 2.66× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 1.3 ms | 889 µs | 0.69× |
| huge | sort i:-1 limit 100 (p50) | 945 µs | 891 µs | 0.94× |
| huge | count {i:>=half} (p50) | 12.7 ms | 98.4 ms | 7.75× |
| huge | distinct g (p50) | 137.9 ms | 428.5 ms | 3.11× |
| huge | $group 100 buckets (p50) | 266.3 ms | 528.6 ms | 1.98× |
| huge | $match+$count over a scan (p50) | 11.5 ms | 87.0 ms | 7.54× |
| huge | insert_one (p50) | 189 µs | 158 µs | 0.83× |
| huge | update_one by _id (p50) | 142 µs | 159 µs | 1.12× |
| huge | delete_one by _id (p50) | 139 µs | 152 µs | 1.09× |
| huge | update_many 10% of docs (p50) | 336.7 ms | 1.24 s | 3.67× |
| huge | create index {g:1} | 1.08 s | 1.62 s | 1.51× |
| huge | delete_many 10% of docs | 571.6 ms | 919.3 ms | 1.61× |
| huge | $lookup+$count orders→users (p50) | 443.8 ms | 1.46 s | 3.29× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 32.2 ms | 33.5 ms | 1.04× |
| huge | sort s:-1 limit 100 (p50) | 306.0 ms | 338.0 ms | 1.10× |
| huge | sort s:1 no limit (p50) | 3.69 s | 3.38 s | 0.91× |
| huge | forkDatabase 500k (O(1) COW) | 203 µs | 1.83 s | 9031.40× |
| huge | dropDatabase | 205 µs | 1.1 ms | 5.32× |
