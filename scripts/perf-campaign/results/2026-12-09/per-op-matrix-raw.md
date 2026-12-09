| Scale | Workload | kryptondb | mongod 8.3.9 | median | min | max |
|---:|---|---:|---:|---:|---:|---:|
| huge | $group 100 buckets (p50) | 202.5 ms | 411.4 ms | 2.03x | 2.00x | 2.12x |
| huge | $lookup+$count orders→users (p50) | 409.2 ms | 1.09 s | 2.72x | 2.66x | 2.85x |
| huge | $match+$count over a scan (p50) | 10.6 ms | 78.8 ms | 8.03x | 7.43x | 8.16x |
| huge | bulk insert | 148k docs/s | 123k docs/s | 1.20x | 1.15x | 1.20x |
| huge | count {i:>=half} (p50) | 10.5 ms | 77.9 ms | 7.29x | 6.98x | 7.43x |
| huge | create index {g:1} | 639.2 ms | 1.22 s | 1.91x | 1.88x | 1.98x |
| huge | create index {i:1} | 682.6 ms | 1.23 s | 1.80x | 1.77x | 1.81x |
| huge | delete_many 10% of docs | 455.1 ms | 809.0 ms | 1.72x | 1.69x | 1.78x |
| huge | delete_one by _id (p50) | 98 µs | 127 µs | 1.42x | 1.30x | 1.61x |
| huge | distinct g (p50) | 109.5 ms | 353.6 ms | 3.23x | 3.15x | 3.31x |
| huge | dropDatabase | 96 µs | 500 µs | 5.34x | 5.19x | 5.60x |
| huge | find_one by {i:1} (p50) | 107 µs | 226 µs | 2.05x | 1.80x | 2.11x |
| huge | find_one by {i:1} (p95) | 166 µs | 529 µs | 3.10x | 2.10x | 3.19x |
| huge | forkDatabase 500k (O(1) COW) | 147 µs | 1.75 s | 16094.24x | 11937.14x | 17416.90x |
| huge | insert_one (p50) | 109 µs | 113 µs | 1.04x | 1.01x | 1.16x |
| huge | project {g,s} i:>=half limit 10000 (p50) | 24.9 ms | 31.0 ms | 1.25x | 1.24x | 1.31x |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 552 µs | 774 µs | 1.08x | 0.79x | 1.40x |
| huge | sort i:-1 limit 100 (p50) | 535 µs | 707 µs | 1.32x | 0.94x | 1.55x |
| huge | sort s:-1 limit 100 (p50) | 219.5 ms | 283.2 ms | 1.25x | 1.03x | 1.29x |
| huge | sort s:1 no limit (p50) | 2.23 s | 2.99 s | 1.34x | 1.32x | 1.34x |
| huge | update_many 10% of docs (p50) | 283.3 ms | 998.1 ms | 3.52x | 3.41x | 4.05x |
| huge | update_one by _id (p50) | 106 µs | 121 µs | 1.32x | 1.15x | 1.48x |
| medium | $group 100 buckets (p50) | 22.3 ms | 44.0 ms | 1.97x | 1.93x | 2.08x |
| medium | $lookup+$count orders→users (p50) | 45.7 ms | 111.1 ms | 2.43x | 2.43x | 2.45x |
| medium | $match+$count over a scan (p50) | 1.0 ms | 8.4 ms | 8.01x | 6.41x | 8.04x |
| medium | bulk insert | 141k docs/s | 113k docs/s | 1.22x | 1.20x | 1.25x |
| medium | count {i:>=half} (p50) | 1.1 ms | 8.6 ms | 7.87x | 7.13x | 7.88x |
| medium | create index {g:1} | 52.1 ms | 130.0 ms | 2.49x | 2.45x | 2.50x |
| medium | create index {i:1} | 61.3 ms | 131.4 ms | 2.16x | 2.14x | 2.23x |
| medium | delete_many 10% of docs | 36.4 ms | 77.9 ms | 2.14x | 2.11x | 2.20x |
| medium | delete_one by _id (p50) | 94 µs | 150 µs | 1.35x | 1.19x | 1.59x |
| medium | distinct g (p50) | 12.4 ms | 35.5 ms | 2.85x | 2.83x | 3.19x |
| medium | dropDatabase | 239 µs | 1.2 ms | 3.53x | 3.42x | 4.86x |
| medium | find_one by {i:1} (p50) | 104 µs | 155 µs | 1.47x | 1.32x | 1.49x |
| medium | find_one by {i:1} (p95) | 157 µs | 363 µs | 2.12x | 1.59x | 2.30x |
| medium | insert_one (p50) | 115 µs | 130 µs | 1.12x | 0.82x | 1.13x |
| medium | project {g,s} i:>=half limit 10000 (p50) | 23.7 ms | 30.9 ms | 1.30x | 1.27x | 1.31x |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 601 µs | 891 µs | 1.15x | 1.13x | 1.48x |
| medium | sort i:-1 limit 100 (p50) | 561 µs | 831 µs | 1.50x | 1.48x | 1.56x |
| medium | sort s:-1 limit 100 (p50) | 24.3 ms | 29.6 ms | 1.22x | 1.20x | 1.27x |
| medium | sort s:1 no limit (p50) | 227.5 ms | 279.8 ms | 1.25x | 1.23x | 1.27x |
| medium | update_many 10% of docs (p50) | 27.9 ms | 99.8 ms | 3.42x | 3.41x | 3.58x |
| medium | update_one by _id (p50) | 108 µs | 156 µs | 1.26x | 1.11x | 1.45x |
| small | $group 100 buckets (p50) | 1.3 ms | 1.9 ms | 2.01x | 1.50x | 2.13x |
| small | $lookup+$count orders→users (p50) | 3.8 ms | 3.5 ms | 3.29x | 0.92x | 4.74x |
| small | $match+$count over a scan (p50) | 159 µs | 578 µs | 4.09x | 3.64x | 4.25x |
| small | bulk insert | 91k docs/s | 35k docs/s | 3.29x | 2.58x | 3.99x |
| small | count {i:>=half} (p50) | 147 µs | 514 µs | 3.51x | 2.50x | 3.87x |
| small | create index {g:1} | 1.6 ms | 23.9 ms | 18.61x | 14.56x | 23.00x |
| small | create index {i:1} | 2.6 ms | 24.0 ms | 20.58x | 9.10x | 21.75x |
| small | delete_many 10% of docs | 677 µs | 2.8 ms | 4.07x | 3.80x | 4.66x |
| small | delete_one by _id (p50) | 116 µs | 136 µs | 1.37x | 1.17x | 1.42x |
| small | distinct g (p50) | 430 µs | 958 µs | 2.50x | 2.23x | 2.79x |
| small | dropDatabase | 174 µs | 754 µs | 4.34x | 3.91x | 6.10x |
| small | find_one by {i:1} (p50) | 118 µs | 157 µs | 1.32x | 1.25x | 1.34x |
| small | find_one by {i:1} (p95) | 192 µs | 361 µs | 1.73x | 1.38x | 1.88x |
| small | insert_one (p50) | 138 µs | 134 µs | 1.17x | 0.97x | 1.22x |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.3 ms | 1.7 ms | 1.47x | 1.29x | 1.49x |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 676 µs | 812 µs | 1.20x | 1.19x | 1.34x |
| small | sort i:-1 limit 100 (p50) | 636 µs | 879 µs | 1.36x | 1.25x | 1.38x |
| small | sort s:-1 limit 100 (p50) | 1.8 ms | 1.9 ms | 1.30x | 1.07x | 1.36x |
| small | sort s:1 no limit (p50) | 6.1 ms | 5.9 ms | 1.17x | 0.96x | 1.24x |
| small | update_many 10% of docs (p50) | 911 µs | 2.3 ms | 2.54x | 2.32x | 2.77x |
| small | update_one by _id (p50) | 127 µs | 135 µs | 1.31x | 1.06x | 1.38x |
