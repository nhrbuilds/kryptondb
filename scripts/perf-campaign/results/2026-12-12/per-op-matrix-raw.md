| Scale | Workload | kryptondb | mongod 9.0.9 | median | min | max |
|---:|---|---:|---:|---:|---:|---:|
| huge | $group 100 buckets (p50) | 72.4 ms | 120.3 ms | 1.66x | 1.63x | 1.67x |
| huge | $lookup+$count orders→users (p50) | 112.0 ms | 326.9 ms | 2.92x | 2.83x | 2.96x |
| huge | $match+$count over a scan (p50) | 4.3 ms | 21.9 ms | 5.15x | 3.99x | 5.24x |
| huge | bulk insert | 247k docs/s | 133k docs/s | 1.50x | 1.24x | 1.86x |
| huge | count {i:>=half} (p50) | 4.1 ms | 21.9 ms | 5.25x | 5.01x | 5.32x |
| huge | create index {g:1} | 220.9 ms | 454.3 ms | 1.88x | 1.76x | 2.06x |
| huge | create index {i:1} | 318.9 ms | 407.3 ms | 1.23x | 1.15x | 1.28x |
| huge | delete_many 10% of docs | 283.1 ms | 385.3 ms | 1.36x | 1.19x | 1.50x |
| huge | delete_one by _id (p50) | 65 µs | 95 µs | 1.45x | 1.43x | 1.51x |
| huge | distinct g (p50) | 39.9 ms | 125.7 ms | 3.15x | 3.07x | 3.42x |
| huge | dropDatabase | 166 µs | 429 µs | 3.42x | 2.58x | 5.00x |
| huge | find_one by {i:1} (p50) | 93 µs | 160 µs | 1.59x | 1.55x | 1.72x |
| huge | find_one by {i:1} (p95) | 117 µs | 195 µs | 1.57x | 1.54x | 1.67x |
| huge | forkDatabase 500k (O(1) COW) | 308 µs | 769.1 ms | 4682.27x | 2496.98x | 7146.68x |
| huge | insert_one (p50) | 82 µs | 97 µs | 1.24x | 1.18x | 1.27x |
| huge | project {g,s} i:>=half limit 10000 (p50) | 14.9 ms | 16.6 ms | 1.01x | 0.82x | 1.12x |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 641 µs | 702 µs | 1.16x | 1.09x | 1.33x |
| huge | sort i:-1 limit 100 (p50) | 521 µs | 638 µs | 1.22x | 1.16x | 1.40x |
| huge | sort s:-1 limit 100 (p50) | 68.6 ms | 99.7 ms | 1.45x | 1.35x | 1.68x |
| huge | sort s:1 no limit (p50) | 1.18 s | 1.29 s | 1.09x | 1.09x | 1.21x |
| huge | update_many 10% of docs (p50) | 119.8 ms | 331.5 ms | 2.77x | 2.71x | 2.81x |
| huge | update_one by _id (p50) | 72 µs | 99 µs | 1.38x | 1.37x | 1.46x |
| medium | $group 100 buckets (p50) | 7.8 ms | 12.5 ms | 1.36x | 1.22x | 1.60x |
| medium | $lookup+$count orders→users (p50) | 9.1 ms | 33.0 ms | 3.62x | 3.35x | 4.84x |
| medium | $match+$count over a scan (p50) | 396 µs | 2.6 ms | 6.47x | 3.92x | 8.17x |
| medium | bulk insert | 308k docs/s | 140k docs/s | 1.68x | 1.65x | 2.21x |
| medium | count {i:>=half} (p50) | 398 µs | 2.3 ms | 6.52x | 5.90x | 6.82x |
| medium | create index {g:1} | 18.2 ms | 46.9 ms | 2.89x | 2.58x | 4.05x |
| medium | create index {i:1} | 32.0 ms | 54.3 ms | 1.73x | 1.69x | 1.77x |
| medium | delete_many 10% of docs | 18.3 ms | 53.2 ms | 2.73x | 2.31x | 2.91x |
| medium | delete_one by _id (p50) | 65 µs | 93 µs | 1.45x | 1.43x | 1.46x |
| medium | distinct g (p50) | 4.3 ms | 12.6 ms | 2.89x | 2.74x | 3.10x |
| medium | dropDatabase | 319 µs | 811 µs | 2.54x | 1.35x | 3.14x |
| medium | find_one by {i:1} (p50) | 88 µs | 106 µs | 1.20x | 1.20x | 1.24x |
| medium | find_one by {i:1} (p95) | 132 µs | 203 µs | 1.35x | 1.20x | 1.54x |
| medium | insert_one (p50) | 83 µs | 97 µs | 1.18x | 1.16x | 1.18x |
| medium | project {g,s} i:>=half limit 10000 (p50) | 9.5 ms | 22.4 ms | 1.89x | 1.16x | 2.35x |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 326 µs | 394 µs | 1.21x | 1.20x | 1.26x |
| medium | sort i:-1 limit 100 (p50) | 297 µs | 372 µs | 1.30x | 1.25x | 1.32x |
| medium | sort s:-1 limit 100 (p50) | 10.5 ms | 10.7 ms | 1.14x | 1.02x | 1.33x |
| medium | sort s:1 no limit (p50) | 125.2 ms | 140.2 ms | 1.29x | 1.12x | 1.36x |
| medium | update_many 10% of docs (p50) | 13.6 ms | 33.9 ms | 3.08x | 2.50x | 3.60x |
| medium | update_one by _id (p50) | 70 µs | 99 µs | 1.40x | 1.39x | 1.41x |
| small | $group 100 buckets (p50) | 483 µs | 657 µs | 1.37x | 1.36x | 1.49x |
| small | $lookup+$count orders→users (p50) | 270 µs | 1.3 ms | 4.88x | 4.53x | 5.83x |
| small | $match+$count over a scan (p50) | 78 µs | 284 µs | 3.63x | 3.11x | 3.68x |
| small | bulk insert | 196k docs/s | 119k docs/s | 1.65x | 1.35x | 1.79x |
| small | count {i:>=half} (p50) | 128 µs | 337 µs | 2.82x | 2.63x | 2.86x |
| small | create index {g:1} | 524 µs | 6.0 ms | 11.40x | 9.59x | 11.68x |
| small | create index {i:1} | 935 µs | 4.7 ms | 5.39x | 5.04x | 7.05x |
| small | delete_many 10% of docs | 384 µs | 1.0 ms | 2.89x | 2.71x | 3.18x |
| small | delete_one by _id (p50) | 72 µs | 105 µs | 1.44x | 1.43x | 1.46x |
| small | distinct g (p50) | 208 µs | 375 µs | 2.06x | 1.80x | 2.41x |
| small | dropDatabase | 155 µs | 748 µs | 4.01x | 3.56x | 4.82x |
| small | find_one by {i:1} (p50) | 83 µs | 98 µs | 1.20x | 1.18x | 1.25x |
| small | find_one by {i:1} (p95) | 149 µs | 212 µs | 1.26x | 1.23x | 1.42x |
| small | insert_one (p50) | 90 µs | 109 µs | 1.21x | 1.20x | 1.23x |
| small | project {g,s} i:>=half limit 10000 (p50) | 517 µs | 758 µs | 1.45x | 1.35x | 1.47x |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 361 µs | 455 µs | 1.26x | 1.24x | 1.32x |
| small | sort i:-1 limit 100 (p50) | 329 µs | 446 µs | 1.36x | 1.30x | 1.46x |
| small | sort s:-1 limit 100 (p50) | 627 µs | 758 µs | 1.18x | 1.18x | 1.21x |
| small | sort s:1 no limit (p50) | 2.1 ms | 2.3 ms | 1.08x | 1.08x | 1.12x |
| small | update_many 10% of docs (p50) | 389 µs | 822 µs | 2.11x | 2.06x | 2.78x |
| small | update_one by _id (p50) | 79 µs | 112 µs | 1.39x | 1.39x | 1.42x |
