<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 89k docs/s | 36k docs/s | 2.44× |
| small | create index {i:1} | 1.2 ms | 22.2 ms | 17.80× |
| small | find_one by {i:1} (p50) | 120 µs | 149 µs | 1.24× |
| small | find_one by {i:1} (p95) | 230 µs | 296 µs | 1.29× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 1.1 ms | 813 µs | 0.72× |
| small | sort i:-1 limit 100 (p50) | 956 µs | 749 µs | 0.78× |
| small | count {i:>=half} (p50) | 132 µs | 448 µs | 3.39× |
| small | distinct g (p50) | 724 µs | 879 µs | 1.21× |
| small | $group 100 buckets (p50) | 1.3 ms | 1.6 ms | 1.24× |
| small | $match+$count over a scan (p50) | 173 µs | 464 µs | 2.68× |
| small | insert_one (p50) | 153 µs | 140 µs | 0.92× |
| small | update_one by _id (p50) | 110 µs | 165 µs | 1.50× |
| small | delete_one by _id (p50) | 109 µs | 135 µs | 1.24× |
| small | update_many 10% of docs (p50) | 711 µs | 2.0 ms | 2.84× |
| small | create index {g:1} | 881 µs | 22.9 ms | 26.06× |
| small | delete_many 10% of docs | 506 µs | 2.5 ms | 4.94× |
| small | $lookup+$count orders→users (p50) | 1.4 ms | 3.7 ms | 2.66× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.5 ms | 1.6 ms | 1.09× |
| small | sort s:-1 limit 100 (p50) | 1.6 ms | 2.0 ms | 1.25× |
| small | sort s:1 no limit (p50) | 8.3 ms | 5.8 ms | 0.69× |
| small | dropDatabase | 176 µs | 605 µs | 3.43× |
| medium | bulk insert | 140k docs/s | 108k docs/s | 1.30× |
| medium | create index {i:1} | 55.6 ms | 137.1 ms | 2.47× |
| medium | find_one by {i:1} (p50) | 125 µs | 157 µs | 1.25× |
| medium | find_one by {i:1} (p95) | 230 µs | 402 µs | 1.75× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 549 µs | 999 µs | 1.82× |
| medium | sort i:-1 limit 100 (p50) | 807 µs | 930 µs | 1.15× |
| medium | count {i:>=half} (p50) | 1.0 ms | 8.9 ms | 8.59× |
| medium | distinct g (p50) | 13.3 ms | 38.6 ms | 2.90× |
| medium | $group 100 buckets (p50) | 25.4 ms | 45.8 ms | 1.80× |
| medium | $match+$count over a scan (p50) | 1.1 ms | 8.8 ms | 8.02× |
| medium | insert_one (p50) | 168 µs | 112 µs | 0.67× |
| medium | update_one by _id (p50) | 111 µs | 117 µs | 1.06× |
| medium | delete_one by _id (p50) | 99 µs | 125 µs | 1.25× |
| medium | update_many 10% of docs (p50) | 31.1 ms | 98.8 ms | 3.18× |
| medium | create index {g:1} | 52.6 ms | 131.2 ms | 2.50× |
| medium | delete_many 10% of docs | 36.9 ms | 91.2 ms | 2.47× |
| medium | $lookup+$count orders→users (p50) | 44.9 ms | 129.6 ms | 2.89× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 32.3 ms | 35.7 ms | 1.11× |
| medium | sort s:-1 limit 100 (p50) | 27.7 ms | 32.9 ms | 1.19× |
| medium | sort s:1 no limit (p50) | 243.7 ms | 299.0 ms | 1.23× |
| medium | dropDatabase | 186 µs | 960 µs | 5.16× |
| huge | bulk insert | 137k docs/s | 108k docs/s | 1.27× |
| huge | create index {i:1} | 713.8 ms | 1.25 s | 1.76× |
| huge | find_one by {i:1} (p50) | 136 µs | 253 µs | 1.86× |
| huge | find_one by {i:1} (p95) | 242 µs | 630 µs | 2.60× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 691 µs | 806 µs | 1.17× |
| huge | sort i:-1 limit 100 (p50) | 741 µs | 846 µs | 1.14× |
| huge | count {i:>=half} (p50) | 11.0 ms | 88.2 ms | 8.05× |
| huge | distinct g (p50) | 145.7 ms | 414.9 ms | 2.85× |
| huge | $group 100 buckets (p50) | 262.4 ms | 444.1 ms | 1.69× |
| huge | $match+$count over a scan (p50) | 11.3 ms | 81.1 ms | 7.18× |
| huge | insert_one (p50) | 151 µs | 134 µs | 0.89× |
| huge | update_one by _id (p50) | 118 µs | 259 µs | 2.20× |
| huge | delete_one by _id (p50) | 141 µs | 226 µs | 1.61× |
| huge | update_many 10% of docs (p50) | 317.9 ms | 1.09 s | 3.44× |
| huge | create index {g:1} | 576.5 ms | 1.36 s | 2.35× |
| huge | delete_many 10% of docs | 437.9 ms | 1.00 s | 2.29× |
| huge | $lookup+$count orders→users (p50) | 380.9 ms | 1.30 s | 3.42× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 32.2 ms | 38.3 ms | 1.19× |
| huge | sort s:-1 limit 100 (p50) | 278.3 ms | 378.0 ms | 1.36× |
| huge | sort s:1 no limit (p50) | 2.61 s | 3.40 s | 1.30× |
| huge | forkDatabase 500k (O(1) COW) | 167 µs | 1.81 s | 10845.72× |
| huge | dropDatabase | 134 µs | 524 µs | 3.89× |
