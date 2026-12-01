<!-- KryptonDB 8.3.9; mongod 8.3.9 (standalone); scales [1000, 50000, 500000] -->
| Scale | Workload | KryptonDB | mongod 8.3.9 | ratio (mongod ÷ KryptonDB) |
|---:|---|---:|---:|---:|
| small | bulk insert | 153k docs/s | 135k docs/s | 0.88× |
| small | create index {i:1} | 1.0 ms | 3.7 ms | 3.52× |
| small | find_one by {i:1} (p50) | 55 µs | 114 µs | 2.07× |
| small | find_one by {i:1} (p95) | 89 µs | 191 µs | 2.15× |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 274 µs | 442 µs | 1.61× |
| small | sort i:-1 limit 100 (p50) | 247 µs | 474 µs | 1.92× |
| small | count {i:>=half} (p50) | 58 µs | 337 µs | 5.76× |
| small | distinct g (p50) | 271 µs | 407 µs | 1.50× |
| small | $group 100 buckets (p50) | 443 µs | 784 µs | 1.77× |
| small | $match+$count over a scan (p50) | 61 µs | 297 µs | 4.85× |
| small | insert_one (p50) | 55 µs | 101 µs | 1.83× |
| small | update_one by _id (p50) | 54 µs | 121 µs | 2.26× |
| small | delete_one by _id (p50) | 58 µs | 105 µs | 1.81× |
| small | update_many 10% of docs (p50) | 585 µs | 1.2 ms | 1.99× |
| small | create index {g:1} | 821 µs | 5.0 ms | 6.06× |
| small | delete_many 10% of docs | 532 µs | 1.3 ms | 2.39× |
| small | $lookup+$count orders→users (p50) | 528 µs | 1.3 ms | 2.38× |
| small | project {g,s} i:>=half limit 10000 (p50) | 626 µs | 869 µs | 1.39× |
| small | sort s:-1 limit 100 (p50) | 631 µs | 1.1 ms | 1.71× |
| small | sort s:1 no limit (p50) | 2.0 ms | 2.5 ms | 1.25× |
| small | dropDatabase | 212 µs | 596 µs | 2.82× |
| medium | bulk insert | 219k docs/s | 226k docs/s | 1.03× |
| medium | create index {i:1} | 38.0 ms | 48.7 ms | 1.28× |
| medium | find_one by {i:1} (p50) | 53 µs | 118 µs | 2.20× |
| medium | find_one by {i:1} (p95) | 94 µs | 234 µs | 2.49× |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 263 µs | 473 µs | 1.80× |
| medium | sort i:-1 limit 100 (p50) | 231 µs | 487 µs | 2.11× |
| medium | count {i:>=half} (p50) | 477 µs | 3.8 ms | 8.02× |
| medium | distinct g (p50) | 7.9 ms | 13.8 ms | 1.74× |
| medium | $group 100 buckets (p50) | 9.0 ms | 16.7 ms | 1.86× |
| medium | $match+$count over a scan (p50) | 672 µs | 3.8 ms | 5.72× |
| medium | insert_one (p50) | 56 µs | 89 µs | 1.58× |
| medium | update_one by _id (p50) | 59 µs | 101 µs | 1.72× |
| medium | delete_one by _id (p50) | 51 µs | 99 µs | 1.94× |
| medium | update_many 10% of docs (p50) | 22.8 ms | 44.0 ms | 1.93× |
| medium | create index {g:1} | 35.3 ms | 51.8 ms | 1.47× |
| medium | delete_many 10% of docs | 26.5 ms | 38.2 ms | 1.44× |
| medium | $lookup+$count orders→users (p50) | 24.8 ms | 58.0 ms | 2.34× |
| medium | project {g,s} i:>=half limit 10000 (p50) | 11.9 ms | 13.4 ms | 1.12× |
| medium | sort s:-1 limit 100 (p50) | 11.8 ms | 14.5 ms | 1.23× |
| medium | sort s:1 no limit (p50) | 93.2 ms | 125.2 ms | 1.34× |
| medium | dropDatabase | 154 µs | 505 µs | 3.28× |
| huge | bulk insert | 244k docs/s | 197k docs/s | 0.81× |
| huge | create index {i:1} | 435.4 ms | 476.6 ms | 1.09× |
| huge | find_one by {i:1} (p50) | 93 µs | 179 µs | 1.94× |
| huge | find_one by {i:1} (p95) | 155 µs | 427 µs | 2.75× |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 259 µs | 370 µs | 1.43× |
| huge | sort i:-1 limit 100 (p50) | 294 µs | 381 µs | 1.29× |
| huge | count {i:>=half} (p50) | 5.3 ms | 34.6 ms | 6.48× |
| huge | distinct g (p50) | 76.8 ms | 165.7 ms | 2.16× |
| huge | $group 100 buckets (p50) | 83.5 ms | 174.2 ms | 2.09× |
| huge | $match+$count over a scan (p50) | 4.8 ms | 37.2 ms | 7.77× |
| huge | insert_one (p50) | 75 µs | 103 µs | 1.38× |
| huge | update_one by _id (p50) | 54 µs | 103 µs | 1.93× |
| huge | delete_one by _id (p50) | 50 µs | 95 µs | 1.90× |
| huge | update_many 10% of docs (p50) | 230.1 ms | 472.8 ms | 2.05× |
| huge | create index {g:1} | 426.6 ms | 564.3 ms | 1.32× |
| huge | delete_many 10% of docs | 354.6 ms | 407.5 ms | 1.15× |
| huge | $lookup+$count orders→users (p50) | 225.7 ms | 619.0 ms | 2.74× |
| huge | project {g,s} i:>=half limit 10000 (p50) | 12.6 ms | 13.8 ms | 1.09× |
| huge | sort s:-1 limit 100 (p50) | 109.8 ms | 124.9 ms | 1.14× |
| huge | sort s:1 no limit (p50) | 962.4 ms | 1.22 s | 1.26× |
| huge | forkDatabase 500k (O(1) COW) | 67 µs | 976.8 ms | 14490.31× |
| huge | dropDatabase | 134 µs | 293 µs | 2.19× |
