<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 181k docs/s | 158k docs/s | 0.87× |
| small | create index {i:1} | 753 µs | 3.1 ms | 4.06× |
| small | find_one by {i:1} (p50) | 73 µs | 110 µs | 1.51× |
| small | find_one by {i:1} (p95) | 115 µs | 183 µs | 1.59× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 446 µs | 407 µs | 0.91× |
| small | sort i:-1 limit 100 (p50) | 253 µs | 425 µs | 1.68× |
| small | count {i:>=half} (p50) | 66 µs | 313 µs | 4.72× |
| small | distinct g (p50) | 243 µs | 457 µs | 1.88× |
| small | $group 100 buckets (p50) | 448 µs | 757 µs | 1.69× |
| small | $match+$count over a scan (p50) | 61 µs | 350 µs | 5.70× |
| small | insert_one (p50) | 55 µs | 94 µs | 1.70× |
| small | update_one by _id (p50) | 53 µs | 102 µs | 1.92× |
| small | delete_one by _id (p50) | 51 µs | 90 µs | 1.77× |
| small | update_many 10% of docs (p50) | 648 µs | 877 µs | 1.35× |
| small | create index {g:1} | 678 µs | 3.2 ms | 4.65× |
| small | delete_many 10% of docs | 513 µs | 1.5 ms | 2.97× |
| small | $lookup+$count orders→users (p50) | 441 µs | 1.6 ms | 3.74× |
| small | project {g,s} i:>=half limit 10000 (p50) | 615 µs | 773 µs | 1.26× |
| small | sort s:-1 limit 100 (p50) | 693 µs | 872 µs | 1.26× |
| small | sort s:1 no limit (p50) | 1.9 ms | 2.4 ms | 1.26× |
| small | dropDatabase | 80 µs | 445 µs | 5.55× |
| medium | bulk insert | 218k docs/s | 213k docs/s | 0.98× |
| medium | create index {i:1} | 37.6 ms | 42.3 ms | 1.12× |
| medium | find_one by {i:1} (p50) | 55 µs | 114 µs | 2.08× |
| medium | find_one by {i:1} (p95) | 89 µs | 208 µs | 2.35× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 248 µs | 390 µs | 1.58× |
| medium | sort i:-1 limit 100 (p50) | 224 µs | 480 µs | 2.14× |
| medium | count {i:>=half} (p50) | 586 µs | 3.7 ms | 6.26× |
| medium | distinct g (p50) | 7.8 ms | 14.0 ms | 1.80× |
| medium | $group 100 buckets (p50) | 8.9 ms | 16.7 ms | 1.86× |
| medium | $match+$count over a scan (p50) | 594 µs | 3.7 ms | 6.26× |
| medium | insert_one (p50) | 54 µs | 90 µs | 1.66× |
| medium | update_one by _id (p50) | 53 µs | 107 µs | 2.00× |
| medium | delete_one by _id (p50) | 53 µs | 92 µs | 1.75× |
| medium | update_many 10% of docs (p50) | 21.6 ms | 42.0 ms | 1.94× |
| medium | create index {g:1} | 33.0 ms | 47.8 ms | 1.45× |
| medium | delete_many 10% of docs | 24.1 ms | 36.6 ms | 1.52× |
| medium | $lookup+$count orders→users (p50) | 26.2 ms | 48.9 ms | 1.86× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 12.0 ms | 14.2 ms | 1.18× |
| medium | sort s:-1 limit 100 (p50) | 13.2 ms | 14.2 ms | 1.07× |
| medium | sort s:1 no limit (p50) | 97.2 ms | 113.3 ms | 1.17× |
| medium | dropDatabase | 142 µs | 481 µs | 3.38× |
| huge | bulk insert | 245k docs/s | 215k docs/s | 0.88× |
| huge | create index {i:1} | 427.3 ms | 458.3 ms | 1.07× |
| huge | find_one by {i:1} (p50) | 87 µs | 176 µs | 2.02× |
| huge | find_one by {i:1} (p95) | 154 µs | 261 µs | 1.70× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 305 µs | 410 µs | 1.34× |
| huge | sort i:-1 limit 100 (p50) | 356 µs | 423 µs | 1.19× |
| huge | count {i:>=half} (p50) | 6.1 ms | 42.6 ms | 7.00× |
| huge | distinct g (p50) | 78.6 ms | 148.7 ms | 1.89× |
| huge | $group 100 buckets (p50) | 79.5 ms | 159.1 ms | 2.00× |
| huge | $match+$count over a scan (p50) | 4.5 ms | 34.2 ms | 7.65× |
| huge | insert_one (p50) | 58 µs | 89 µs | 1.55× |
| huge | update_one by _id (p50) | 53 µs | 102 µs | 1.91× |
| huge | delete_one by _id (p50) | 54 µs | 104 µs | 1.90× |
| huge | update_many 10% of docs (p50) | 238.3 ms | 455.7 ms | 1.91× |
| huge | create index {g:1} | 461.9 ms | 682.1 ms | 1.48× |
| huge | delete_many 10% of docs | 293.0 ms | 413.3 ms | 1.41× |
| huge | $lookup+$count orders→users (p50) | 229.4 ms | 480.1 ms | 2.09× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 11.9 ms | 13.8 ms | 1.16× |
| huge | sort s:-1 limit 100 (p50) | 107.3 ms | 169.8 ms | 1.58× |
| huge | sort s:1 no limit (p50) | 965.7 ms | 1.27 s | 1.32× |
| huge | forkDatabase 500k (O(1) COW) | 119 µs | 939.9 ms | 7907.27× |
| huge | dropDatabase | 139 µs | 400 µs | 2.88× |
