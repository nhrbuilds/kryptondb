| Scale | Workload | kryptondb | mongod 8.3.9 | ratio (median of 3 runs) |
|---:|---|---:|---:|---:|
| small | bulk insert | 51k docs/s | 25k docs/s | 3.90x |
| small | create index {i:1} | 5.1 ms | 26.9 ms | 17.28x |
| small | find_one by {i:1} (p50) | 206 µs | 276 µs | 1.34x |
| small | find_one by {i:1} (p95) | 2.4 ms | 1.6 ms | 0.67x |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 797 µs | 1.4 ms | 1.53x |
| small | sort i:-1 limit 100 (p50) | 845 µs | 1.2 ms | 1.30x |
| small | count {i:>=half} (p50) | 211 µs | 760 µs | 3.61x |
| small | distinct g (p50) | 459 µs | 1.3 ms | 2.47x |
| small | $group 100 buckets (p50) | 2.2 ms | 2.7 ms | 1.83x |
| small | $match+$count over a scan (p50) | 290 µs | 886 µs | 3.17x |
| small | insert_one (p50) | 240 µs | 237 µs | 1.04x |
| small | update_one by _id (p50) | 197 µs | 191 µs | 0.97x |
| small | delete_one by _id (p50) | 179 µs | 187 µs | 1.04x |
| small | update_many 10% of docs (p50) | 943 µs | 2.5 ms | 2.61x |
| small | create index {g:1} | 2.8 ms | 27.6 ms | 15.94x |
| small | delete_many 10% of docs | 1.1 ms | 3.6 ms | 3.14x |
| small | $lookup+$count orders→users (p50) | 1.4 ms | 3.9 ms | 2.73x |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.8 ms | 2.1 ms | 1.20x |
| small | sort s:-1 limit 100 (p50) | 2.0 ms | 2.2 ms | 1.14x |
| small | sort s:1 no limit (p50) | 6.1 ms | 8.8 ms | 1.09x |
| small | dropDatabase | 401 µs | 4.1 ms | 5.90x |
| medium | bulk insert | 119k docs/s | 108k docs/s | 1.17x |
| medium | create index {i:1} | 63.8 ms | 145.7 ms | 2.28x |
| medium | find_one by {i:1} (p50) | 122 µs | 174 µs | 1.42x |
| medium | find_one by {i:1} (p95) | 196 µs | 421 µs | 2.15x |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 677 µs | 1000 µs | 1.48x |
| medium | sort i:-1 limit 100 (p50) | 609 µs | 2.5 ms | 3.35x |
| medium | count {i:>=half} (p50) | 1.1 ms | 11.0 ms | 9.94x |
| medium | distinct g (p50) | 12.7 ms | 42.1 ms | 3.32x |
| medium | $group 100 buckets (p50) | 23.9 ms | 50.0 ms | 2.09x |
| medium | $match+$count over a scan (p50) | 1.1 ms | 10.7 ms | 8.83x |
| medium | insert_one (p50) | 121 µs | 227 µs | 1.01x |
| medium | update_one by _id (p50) | 104 µs | 240 µs | 1.20x |
| medium | delete_one by _id (p50) | 97 µs | 216 µs | 2.21x |
| medium | update_many 10% of docs (p50) | 28.6 ms | 100.4 ms | 3.59x |
| medium | create index {g:1} | 54.4 ms | 141.1 ms | 2.59x |
| medium | delete_many 10% of docs | 34.9 ms | 83.4 ms | 2.31x |
| medium | $lookup+$count orders→users (p50) | 50.6 ms | 153.9 ms | 2.45x |
| medium | project {g,s} i:>=half limit 10000 (p50) | 26.1 ms | 38.7 ms | 1.31x |
| medium | sort s:-1 limit 100 (p50) | 25.8 ms | 33.3 ms | 1.29x |
| medium | sort s:1 no limit (p50) | 246.1 ms | 314.4 ms | 1.17x |
| medium | dropDatabase | 220 µs | 829 µs | 1.14x |
| huge | bulk insert | 123k docs/s | 107k docs/s | 1.14x |
| huge | create index {i:1} | 731.2 ms | 1.33 s | 1.82x |
| huge | find_one by {i:1} (p50) | 125 µs | 238 µs | 1.89x |
| huge | find_one by {i:1} (p95) | 289 µs | 580 µs | 2.00x |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 672 µs | 790 µs | 1.04x |
| huge | sort i:-1 limit 100 (p50) | 529 µs | 769 µs | 1.45x |
| huge | count {i:>=half} (p50) | 11.0 ms | 88.3 ms | 7.81x |
| huge | distinct g (p50) | 129.5 ms | 387.2 ms | 2.99x |
| huge | $group 100 buckets (p50) | 256.3 ms | 497.8 ms | 1.94x |
| huge | $match+$count over a scan (p50) | 11.7 ms | 103.1 ms | 7.55x |
| huge | insert_one (p50) | 283 µs | 202 µs | 0.90x |
| huge | update_one by _id (p50) | 240 µs | 260 µs | 1.08x |
| huge | delete_one by _id (p50) | 225 µs | 247 µs | 1.10x |
| huge | update_many 10% of docs (p50) | 338.2 ms | 1.25 s | 3.38x |
| huge | create index {g:1} | 732.8 ms | 1.64 s | 1.90x |
| huge | delete_many 10% of docs | 439.0 ms | 1.20 s | 1.74x |
| huge | $lookup+$count orders→users (p50) | 450.9 ms | 1.42 s | 2.44x |
| huge | project {g,s} i:>=half limit 10000 (p50) | 30.9 ms | 40.3 ms | 1.29x |
| huge | sort s:-1 limit 100 (p50) | 258.8 ms | 314.2 ms | 1.21x |
| huge | sort s:1 no limit (p50) | 2.71 s | 3.78 s | 1.33x |
| huge | forkDatabase 500k (O(1) COW) | 150 µs | 3.23 s | 14244.10x |
| huge | dropDatabase | 161 µs | 2.7 ms | 3.98x |
