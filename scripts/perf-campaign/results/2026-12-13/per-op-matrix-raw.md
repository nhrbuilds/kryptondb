| Scale | Workload | kryptondb | mongod 9.0.9 | median | min | max |
|---:|---|---:|---:|---:|---:|---:|
| huge | $group 100 buckets (p50) | 76.4 ms | 114.7 ms | 1.50x | 1.49x | 1.59x |
| huge | $lookup+$count orders→users (p50) | 121.3 ms | 317.9 ms | 2.62x | 2.61x | 2.65x |
| huge | $match+$count over a scan (p50) | 607 µs | 22.1 ms | 36.35x | 35.80x | 36.48x |
| huge | bulk insert | 229k docs/s | 154k docs/s | 1.48x | 1.19x | 1.63x |
| huge | count {i:>=half} (p50) | 4.3 ms | 22.1 ms | 5.17x | 5.16x | 5.39x |
| huge | create index {g:1} | 236.0 ms | 412.3 ms | 1.75x | 1.65x | 2.00x |
| huge | create index {i:1} | 139.0 ms | 409.9 ms | 2.95x | 2.48x | 3.74x |
| huge | delete_many 10% of docs | 348.8 ms | 392.7 ms | 1.13x | 1.12x | 1.15x |
| huge | delete_one by _id (p50) | 116 µs | 167 µs | 1.44x | 1.25x | 1.46x |
| huge | distinct g (p50) | 43.4 ms | 123.4 ms | 2.84x | 2.81x | 2.97x |
| huge | dropDatabase | 202 µs | 413 µs | 2.05x | 1.99x | 5.12x |
| huge | find_one by {i:1} (p50) | 116 µs | 186 µs | 1.61x | 1.44x | 1.66x |
| huge | find_one by {i:1} (p95) | 229 µs | 379 µs | 1.66x | 1.31x | 1.89x |
| huge | forkDatabase 500k (O(1) COW) | 300 µs | 864.1 ms | 2883.41x | 2764.60x | 3762.44x |
| huge | insert_one (p50) | 146 µs | 174 µs | 1.19x | 1.15x | 1.22x |
| huge | project {g,s} i:>=half limit 10000 (p50) | 17.9 ms | 24.6 ms | 1.37x | 1.20x | 1.56x |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 885 µs | 953 µs | 1.08x | 1.08x | 1.13x |
| huge | sort i:-1 limit 100 (p50) | 710 µs | 841 µs | 1.18x | 1.14x | 1.19x |
| huge | sort s:-1 limit 100 (p50) | 71.4 ms | 88.1 ms | 1.23x | 1.22x | 1.23x |
| huge | sort s:1 no limit (p50) | 1.18 s | 1.32 s | 1.11x | 1.07x | 1.11x |
| huge | update_many 10% of docs (p50) | 119.2 ms | 330.5 ms | 2.77x | 2.69x | 2.80x |
| huge | update_one by _id (p50) | 127 µs | 172 µs | 1.35x | 1.31x | 1.44x |
| medium | $group 100 buckets (p50) | 7.6 ms | 12.0 ms | 1.58x | 1.56x | 1.60x |
| medium | $lookup+$count orders→users (p50) | 6.8 ms | 33.8 ms | 4.98x | 4.84x | 6.20x |
| medium | $match+$count over a scan (p50) | 120 µs | 2.5 ms | 21.20x | 19.86x | 22.37x |
| medium | bulk insert | 246k docs/s | 135k docs/s | 1.83x | 1.36x | 1.83x |
| medium | count {i:>=half} (p50) | 844 µs | 6.0 ms | 7.11x | 6.65x | 7.34x |
| medium | create index {g:1} | 18.5 ms | 78.6 ms | 4.24x | 2.72x | 4.27x |
| medium | create index {i:1} | 22.9 ms | 68.3 ms | 2.98x | 2.60x | 3.43x |
| medium | delete_many 10% of docs | 18.9 ms | 49.7 ms | 2.63x | 1.76x | 2.79x |
| medium | delete_one by _id (p50) | 65 µs | 95 µs | 1.47x | 1.44x | 1.54x |
| medium | distinct g (p50) | 3.9 ms | 12.7 ms | 3.28x | 3.20x | 3.31x |
| medium | dropDatabase | 384 µs | 1.1 ms | 2.83x | 2.46x | 3.43x |
| medium | find_one by {i:1} (p50) | 82 µs | 98 µs | 1.20x | 1.18x | 1.24x |
| medium | find_one by {i:1} (p95) | 158 µs | 204 µs | 1.29x | 1.22x | 1.60x |
| medium | insert_one (p50) | 82 µs | 100 µs | 1.22x | 1.18x | 1.22x |
| medium | project {g,s} i:>=half limit 10000 (p50) | 21.4 ms | 28.0 ms | 1.31x | 1.29x | 1.61x |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 767 µs | 949 µs | 1.24x | 1.21x | 1.26x |
| medium | sort i:-1 limit 100 (p50) | 764 µs | 973 µs | 1.27x | 1.26x | 1.28x |
| medium | sort s:-1 limit 100 (p50) | 7.4 ms | 10.6 ms | 1.44x | 1.38x | 1.75x |
| medium | sort s:1 no limit (p50) | 120.7 ms | 150.9 ms | 1.25x | 1.24x | 1.26x |
| medium | update_many 10% of docs (p50) | 9.8 ms | 35.0 ms | 3.57x | 3.33x | 3.63x |
| medium | update_one by _id (p50) | 71 µs | 101 µs | 1.43x | 1.42x | 1.45x |
| small | $group 100 buckets (p50) | 492 µs | 1.0 ms | 2.10x | 1.81x | 2.61x |
| small | $lookup+$count orders→users (p50) | 148 µs | 1.1 ms | 7.44x | 5.88x | 7.49x |
| small | $match+$count over a scan (p50) | 65 µs | 427 µs | 6.53x | 5.41x | 6.58x |
| small | bulk insert | 171k docs/s | 55k docs/s | 3.09x | 1.87x | 3.78x |
| small | count {i:>=half} (p50) | 104 µs | 294 µs | 2.82x | 2.80x | 2.89x |
| small | create index {g:1} | 499 µs | 11.6 ms | 23.32x | 17.58x | 26.73x |
| small | create index {i:1} | 577 µs | 5.7 ms | 9.87x | 6.05x | 10.10x |
| small | delete_many 10% of docs | 427 µs | 1.8 ms | 4.14x | 3.81x | 5.47x |
| small | delete_one by _id (p50) | 66 µs | 95 µs | 1.44x | 1.43x | 1.51x |
| small | distinct g (p50) | 147 µs | 450 µs | 3.05x | 2.95x | 3.93x |
| small | dropDatabase | 209 µs | 877 µs | 4.21x | 3.90x | 4.45x |
| small | find_one by {i:1} (p50) | 80 µs | 98 µs | 1.22x | 1.20x | 1.26x |
| small | find_one by {i:1} (p95) | 165 µs | 204 µs | 1.24x | 1.15x | 1.28x |
| small | insert_one (p50) | 83 µs | 98 µs | 1.18x | 1.18x | 1.24x |
| small | project {g,s} i:>=half limit 10000 (p50) | 844 µs | 1.6 ms | 1.84x | 1.40x | 1.98x |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 317 µs | 410 µs | 1.29x | 1.27x | 1.29x |
| small | sort i:-1 limit 100 (p50) | 294 µs | 399 µs | 1.36x | 1.32x | 1.36x |
| small | sort s:-1 limit 100 (p50) | 1.3 ms | 1.4 ms | 1.06x | 1.06x | 1.17x |
| small | sort s:1 no limit (p50) | 2.8 ms | 3.9 ms | 1.37x | 1.35x | 1.43x |
| small | update_many 10% of docs (p50) | 334 µs | 1.1 ms | 3.40x | 3.26x | 4.92x |
| small | update_one by _id (p50) | 71 µs | 99 µs | 1.39x | 1.39x | 1.45x |
