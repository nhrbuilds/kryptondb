<!-- kryptondb 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
<!-- host: 8 cores, load 3.15/3.39/4.54 at start, ceiling 4.80 -->
| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (>1 = kryptondb faster; latency rows mongod ÷ kryptondb, throughput rows kryptondb ÷ mongod) |
|---:|---|---:|---:|---:|
| small | bulk insert | 84k docs/s | 34k docs/s | 2.45× |
| small | create index {i:1} | 2.8 ms | 24.1 ms | 8.52× |
| small | find_one by {i:1} (p50) | 123 µs | 164 µs | 1.33× |
| small | find_one by {i:1} (p95) | 210 µs | 378 µs | 1.80× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 673 µs | 939 µs | 1.39× |
| small | sort i:-1 limit 100 (p50) | 705 µs | 939 µs | 1.33× |
| small | count {i:>=half} (p50) | 155 µs | 496 µs | 3.20× |
| small | distinct g (p50) | 468 µs | 1.0 ms | 2.20× |
| small | $group 100 buckets (p50) | 1.5 ms | 2.2 ms | 1.47× |
| small | $match+$count over a scan (p50) | 198 µs | 643 µs | 3.25× |
| small | insert_one (p50) | 151 µs | 147 µs | 0.97× |
| small | update_one by _id (p50) | 141 µs | 153 µs | 1.09× |
| small | delete_one by _id (p50) | 129 µs | 147 µs | 1.14× |
| small | update_many 10% of docs (p50) | 1.2 ms | 2.2 ms | 1.91× |
| small | create index {g:1} | 1.8 ms | 24.6 ms | 14.02× |
| small | delete_many 10% of docs | 1.4 ms | 3.0 ms | 2.07× |
| small | $lookup+$count orders→users (p50) | 3.2 ms | 3.7 ms | 1.17× |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.4 ms | 2.0 ms | 1.40× |
| small | sort s:-1 limit 100 (p50) | 1.7 ms | 2.2 ms | 1.30× |
| small | sort s:1 no limit (p50) | 6.1 ms | 6.3 ms | 1.05× |
| small | dropDatabase | 226 µs | 732 µs | 3.23× |
| medium | bulk insert | 132k docs/s | 112k docs/s | 1.18× |
| medium | create index {i:1} | 60.9 ms | 134.3 ms | 2.20× |
| medium | find_one by {i:1} (p50) | 107 µs | 157 µs | 1.46× |
| medium | find_one by {i:1} (p95) | 169 µs | 389 µs | 2.30× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 591 µs | 899 µs | 1.52× |
| medium | sort i:-1 limit 100 (p50) | 631 µs | 859 µs | 1.36× |
| medium | count {i:>=half} (p50) | 1.1 ms | 8.5 ms | 8.04× |
| medium | distinct g (p50) | 11.5 ms | 37.2 ms | 3.23× |
| medium | $group 100 buckets (p50) | 22.4 ms | 44.3 ms | 1.98× |
| medium | $match+$count over a scan (p50) | 1.0 ms | 8.5 ms | 8.37× |
| medium | insert_one (p50) | 116 µs | 133 µs | 1.14× |
| medium | update_one by _id (p50) | 105 µs | 138 µs | 1.32× |
| medium | delete_one by _id (p50) | 97 µs | 134 µs | 1.39× |
| medium | update_many 10% of docs (p50) | 27.8 ms | 97.2 ms | 3.50× |
| medium | create index {g:1} | 52.4 ms | 133.9 ms | 2.56× |
| medium | delete_many 10% of docs | 36.4 ms | 83.4 ms | 2.30× |
| medium | $lookup+$count orders→users (p50) | 48.4 ms | 117.8 ms | 2.43× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 27.0 ms | 31.8 ms | 1.18× |
| medium | sort s:-1 limit 100 (p50) | 26.2 ms | 31.1 ms | 1.19× |
| medium | sort s:1 no limit (p50) | 229.7 ms | 284.6 ms | 1.24× |
| medium | dropDatabase | 279 µs | 757 µs | 2.72× |
| huge | bulk insert | 140k docs/s | 111k docs/s | 1.26× |
| huge | create index {i:1} | 712.6 ms | 1.24 s | 1.74× |
| huge | find_one by {i:1} (p50) | 113 µs | 272 µs | 2.40× |
| huge | find_one by {i:1} (p95) | 197 µs | 705 µs | 3.57× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 615 µs | 855 µs | 1.39× |
| huge | sort i:-1 limit 100 (p50) | 571 µs | 929 µs | 1.63× |
| huge | count {i:>=half} (p50) | 10.9 ms | 89.3 ms | 8.17× |
| huge | distinct g (p50) | 112.0 ms | 383.9 ms | 3.43× |
| huge | $group 100 buckets (p50) | 216.6 ms | 440.6 ms | 2.03× |
| huge | $match+$count over a scan (p50) | 11.6 ms | 81.2 ms | 7.01× |
| huge | insert_one (p50) | 141 µs | 137 µs | 0.97× |
| huge | update_one by _id (p50) | 129 µs | 150 µs | 1.16× |
| huge | delete_one by _id (p50) | 120 µs | 133 µs | 1.11× |
| huge | update_many 10% of docs (p50) | 291.6 ms | 991.2 ms | 3.40× |
| huge | create index {g:1} | 665.2 ms | 1.28 s | 1.92× |
| huge | delete_many 10% of docs | 459.2 ms | 845.3 ms | 1.84× |
| huge | $lookup+$count orders→users (p50) | 433.4 ms | 1.17 s | 2.69× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 27.0 ms | 32.4 ms | 1.20× |
| huge | sort s:-1 limit 100 (p50) | 235.8 ms | 297.4 ms | 1.26× |
| huge | sort s:1 no limit (p50) | 2.33 s | 3.09 s | 1.33× |
| huge | forkDatabase 500k (O(1) COW) | 121 µs | 1.74 s | 14338.07× |
| huge | dropDatabase | 190 µs | 536 µs | 2.82× |
<!-- load at end: 3.36/3.37/4.36 -->
