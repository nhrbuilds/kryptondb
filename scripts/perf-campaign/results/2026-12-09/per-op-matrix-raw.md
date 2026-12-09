| Scale | Workload | kryptondb | mongod 8.3.9 | median | min | max |
|---:|---|---:|---:|---:|---:|---:|
| huge | $group 100 buckets (p50) | 213.6 ms | 444.8 ms | 2.08x | 2.02x | 2.22x |
| huge | $lookup+$count orders→users (p50) | 424.6 ms | 1.18 s | 2.79x | 2.75x | 2.81x |
| huge | $match+$count over a scan (p50) | 10.8 ms | 79.6 ms | 7.42x | 7.40x | 7.55x |
| huge | bulk insert | 138k docs/s | 117k docs/s | 1.19x | 1.18x | 1.20x |
| huge | count {i:>=half} (p50) | 10.1 ms | 79.2 ms | 7.81x | 7.38x | 8.33x |
| huge | create index {g:1} | 667.0 ms | 1.26 s | 1.90x | 1.76x | 1.99x |
| huge | create index {i:1} | 690.5 ms | 1.14 s | 1.71x | 1.64x | 1.83x |
| huge | delete_many 10% of docs | 462.5 ms | 828.2 ms | 1.87x | 1.79x | 1.88x |
| huge | delete_one by _id (p50) | 120 µs | 170 µs | 1.40x | 1.30x | 1.41x |
| huge | distinct g (p50) | 113.6 ms | 370.1 ms | 3.26x | 3.25x | 3.46x |
| huge | dropDatabase | 109 µs | 826 µs | 7.53x | 5.14x | 7.55x |
| huge | find_one by {i:1} (p50) | 134 µs | 262 µs | 1.94x | 1.92x | 1.95x |
| huge | find_one by {i:1} (p95) | 276 µs | 554 µs | 2.01x | 1.76x | 3.01x |
| huge | forkDatabase 500k (O(1) COW) | 113 µs | 1.73 s | 15402.80x | 13960.11x | 15641.28x |
| huge | insert_one (p50) | 149 µs | 166 µs | 1.12x | 1.08x | 1.21x |
| huge | project {g,s} i:>=half limit 10000 (p50) | 25.7 ms | 32.3 ms | 1.26x | 1.22x | 1.26x |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 721 µs | 945 µs | 1.31x | 1.28x | 1.47x |
| huge | sort i:-1 limit 100 (p50) | 618 µs | 780 µs | 1.29x | 1.26x | 1.34x |
| huge | sort s:-1 limit 100 (p50) | 225.9 ms | 289.0 ms | 1.28x | 1.09x | 1.30x |
| huge | sort s:1 no limit (p50) | 2.33 s | 3.10 s | 1.33x | 1.32x | 1.33x |
| huge | update_many 10% of docs (p50) | 294.3 ms | 976.9 ms | 3.37x | 3.32x | 3.39x |
| huge | update_one by _id (p50) | 137 µs | 179 µs | 1.30x | 1.26x | 1.40x |
| medium | $group 100 buckets (p50) | 23.4 ms | 48.1 ms | 1.96x | 1.95x | 2.06x |
| medium | $lookup+$count orders→users (p50) | 51.8 ms | 117.7 ms | 2.52x | 2.27x | 2.54x |
| medium | $match+$count over a scan (p50) | 1.1 ms | 8.8 ms | 7.53x | 7.41x | 7.81x |
| medium | bulk insert | 131k docs/s | 111k docs/s | 1.18x | 1.18x | 1.37x |
| medium | count {i:>=half} (p50) | 1.2 ms | 8.7 ms | 7.53x | 7.53x | 7.92x |
| medium | create index {g:1} | 56.6 ms | 135.5 ms | 2.54x | 2.39x | 2.62x |
| medium | create index {i:1} | 62.9 ms | 137.2 ms | 2.18x | 2.14x | 2.24x |
| medium | delete_many 10% of docs | 38.9 ms | 88.7 ms | 2.31x | 2.28x | 2.38x |
| medium | delete_one by _id (p50) | 116 µs | 162 µs | 1.40x | 1.39x | 1.43x |
| medium | distinct g (p50) | 12.8 ms | 38.4 ms | 3.00x | 2.98x | 3.27x |
| medium | dropDatabase | 220 µs | 969 µs | 3.84x | 3.56x | 4.40x |
| medium | find_one by {i:1} (p50) | 125 µs | 169 µs | 1.35x | 1.34x | 1.36x |
| medium | find_one by {i:1} (p95) | 258 µs | 438 µs | 1.71x | 1.70x | 2.10x |
| medium | insert_one (p50) | 142 µs | 163 µs | 1.15x | 1.15x | 1.22x |
| medium | project {g,s} i:>=half limit 10000 (p50) | 27.9 ms | 31.8 ms | 1.28x | 1.14x | 1.29x |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 705 µs | 943 µs | 1.34x | 1.34x | 1.40x |
| medium | sort i:-1 limit 100 (p50) | 625 µs | 905 µs | 1.45x | 1.33x | 1.49x |
| medium | sort s:-1 limit 100 (p50) | 25.3 ms | 29.7 ms | 1.24x | 1.17x | 1.25x |
| medium | sort s:1 no limit (p50) | 235.4 ms | 288.2 ms | 1.23x | 1.22x | 1.27x |
| medium | update_many 10% of docs (p50) | 28.9 ms | 102.9 ms | 3.56x | 3.38x | 3.64x |
| medium | update_one by _id (p50) | 130 µs | 169 µs | 1.34x | 1.29x | 1.46x |
| small | $group 100 buckets (p50) | 1.1 ms | 2.3 ms | 2.14x | 1.92x | 2.23x |
| small | $lookup+$count orders→users (p50) | 1.1 ms | 4.1 ms | 3.53x | 3.27x | 4.82x |
| small | $match+$count over a scan (p50) | 163 µs | 644 µs | 4.47x | 3.94x | 5.16x |
| small | bulk insert | 113k docs/s | 33k docs/s | 3.40x | 3.09x | 3.47x |
| small | count {i:>=half} (p50) | 207 µs | 759 µs | 3.67x | 3.64x | 3.81x |
| small | create index {g:1} | 1.1 ms | 25.9 ms | 22.27x | 21.20x | 24.45x |
| small | create index {i:1} | 1.3 ms | 25.3 ms | 19.54x | 12.96x | 21.53x |
| small | delete_many 10% of docs | 516 µs | 3.3 ms | 6.33x | 5.89x | 6.37x |
| small | delete_one by _id (p50) | 124 µs | 171 µs | 1.43x | 1.37x | 1.43x |
| small | distinct g (p50) | 384 µs | 1.1 ms | 2.77x | 2.54x | 2.79x |
| small | dropDatabase | 222 µs | 885 µs | 4.76x | 3.99x | 6.94x |
| small | find_one by {i:1} (p50) | 131 µs | 171 µs | 1.30x | 1.30x | 1.30x |
| small | find_one by {i:1} (p95) | 253 µs | 422 µs | 1.67x | 1.50x | 1.81x |
| small | insert_one (p50) | 154 µs | 176 µs | 1.18x | 1.15x | 1.20x |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.4 ms | 2.1 ms | 1.54x | 1.48x | 1.56x |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 790 µs | 965 µs | 1.25x | 1.22x | 1.32x |
| small | sort i:-1 limit 100 (p50) | 713 µs | 950 µs | 1.34x | 1.33x | 1.39x |
| small | sort s:-1 limit 100 (p50) | 1.6 ms | 2.1 ms | 1.34x | 1.29x | 1.36x |
| small | sort s:1 no limit (p50) | 5.5 ms | 6.5 ms | 1.20x | 1.17x | 1.20x |
| small | update_many 10% of docs (p50) | 706 µs | 2.4 ms | 3.44x | 3.06x | 3.83x |
| small | update_one by _id (p50) | 136 µs | 181 µs | 1.37x | 1.33x | 1.37x |
