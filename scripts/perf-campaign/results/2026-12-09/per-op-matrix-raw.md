| Scale | Workload | kryptondb | mongod 8.3.9 | median | min | max |
|---:|---|---:|---:|---:|---:|---:|
| huge | $group 100 buckets (p50) | 216.6 ms | 440.6 ms | 2.05x | 2.03x | 2.05x |
| huge | $lookup+$count orders→users (p50) | 433.4 ms | 1.17 s | 2.71x | 2.69x | 2.83x |
| huge | $match+$count over a scan (p50) | 11.6 ms | 81.2 ms | 7.01x | 5.76x | 7.87x |
| huge | bulk insert | 140k docs/s | 111k docs/s | 1.20x | 1.14x | 1.26x |
| huge | count {i:>=half} (p50) | 10.9 ms | 89.3 ms | 7.74x | 7.24x | 8.17x |
| huge | create index {g:1} | 665.2 ms | 1.28 s | 1.92x | 1.89x | 2.17x |
| huge | create index {i:1} | 712.6 ms | 1.24 s | 1.74x | 1.70x | 1.77x |
| huge | delete_many 10% of docs | 459.2 ms | 845.3 ms | 1.88x | 1.84x | 1.89x |
| huge | delete_one by _id (p50) | 120 µs | 133 µs | 1.29x | 1.11x | 1.32x |
| huge | distinct g (p50) | 112.0 ms | 383.9 ms | 3.43x | 3.37x | 3.48x |
| huge | dropDatabase | 190 µs | 536 µs | 4.57x | 2.82x | 8.46x |
| huge | find_one by {i:1} (p50) | 113 µs | 272 µs | 2.35x | 2.17x | 2.40x |
| huge | find_one by {i:1} (p95) | 197 µs | 705 µs | 3.00x | 2.96x | 3.57x |
| huge | forkDatabase 500k (O(1) COW) | 121 µs | 1.74 s | 14338.07x | 12183.81x | 14958.15x |
| huge | insert_one (p50) | 141 µs | 137 µs | 0.97x | 0.74x | 0.98x |
| huge | project {g,s} i:>=half limit 10000 (p50) | 27.0 ms | 32.4 ms | 1.23x | 1.20x | 1.31x |
| huge | range {i:>=half} sort i:1 limit 100 (p50) | 615 µs | 855 µs | 1.39x | 1.15x | 1.84x |
| huge | sort i:-1 limit 100 (p50) | 571 µs | 929 µs | 1.63x | 1.53x | 1.65x |
| huge | sort s:-1 limit 100 (p50) | 235.8 ms | 297.4 ms | 1.26x | 1.20x | 1.30x |
| huge | sort s:1 no limit (p50) | 2.33 s | 3.09 s | 1.33x | 1.33x | 1.33x |
| huge | update_many 10% of docs (p50) | 291.6 ms | 991.2 ms | 3.40x | 3.34x | 3.72x |
| huge | update_one by _id (p50) | 129 µs | 150 µs | 1.16x | 0.78x | 1.17x |
| medium | $group 100 buckets (p50) | 22.4 ms | 44.3 ms | 1.98x | 1.90x | 1.99x |
| medium | $lookup+$count orders→users (p50) | 48.4 ms | 117.8 ms | 2.43x | 2.40x | 2.89x |
| medium | $match+$count over a scan (p50) | 1.0 ms | 8.5 ms | 8.05x | 7.55x | 8.37x |
| medium | bulk insert | 132k docs/s | 112k docs/s | 1.18x | 1.15x | 1.20x |
| medium | count {i:>=half} (p50) | 1.1 ms | 8.5 ms | 7.69x | 7.44x | 8.04x |
| medium | create index {g:1} | 52.4 ms | 133.9 ms | 2.49x | 2.48x | 2.56x |
| medium | create index {i:1} | 60.9 ms | 134.3 ms | 2.20x | 2.00x | 2.22x |
| medium | delete_many 10% of docs | 36.4 ms | 83.4 ms | 2.21x | 2.10x | 2.30x |
| medium | delete_one by _id (p50) | 97 µs | 134 µs | 1.37x | 1.37x | 1.39x |
| medium | distinct g (p50) | 11.5 ms | 37.2 ms | 3.19x | 2.80x | 3.23x |
| medium | dropDatabase | 279 µs | 757 µs | 4.10x | 2.72x | 6.01x |
| medium | find_one by {i:1} (p50) | 107 µs | 157 µs | 1.33x | 1.31x | 1.46x |
| medium | find_one by {i:1} (p95) | 169 µs | 389 µs | 1.89x | 1.54x | 2.30x |
| medium | insert_one (p50) | 116 µs | 133 µs | 1.09x | 1.06x | 1.14x |
| medium | project {g,s} i:>=half limit 10000 (p50) | 27.0 ms | 31.8 ms | 1.28x | 1.18x | 1.30x |
| medium | range {i:>=half} sort i:1 limit 100 (p50) | 591 µs | 899 µs | 1.34x | 1.20x | 1.52x |
| medium | sort i:-1 limit 100 (p50) | 631 µs | 859 µs | 1.36x | 1.28x | 1.36x |
| medium | sort s:-1 limit 100 (p50) | 26.2 ms | 31.1 ms | 1.22x | 1.19x | 1.36x |
| medium | sort s:1 no limit (p50) | 229.7 ms | 284.6 ms | 1.27x | 1.24x | 1.33x |
| medium | update_many 10% of docs (p50) | 27.8 ms | 97.2 ms | 3.50x | 3.27x | 3.70x |
| medium | update_one by _id (p50) | 105 µs | 138 µs | 1.32x | 1.27x | 1.32x |
| small | $group 100 buckets (p50) | 1.5 ms | 2.2 ms | 1.85x | 1.47x | 2.07x |
| small | $lookup+$count orders→users (p50) | 3.2 ms | 3.7 ms | 3.96x | 1.17x | 4.30x |
| small | $match+$count over a scan (p50) | 198 µs | 643 µs | 3.25x | 3.17x | 4.03x |
| small | bulk insert | 84k docs/s | 34k docs/s | 3.11x | 2.45x | 3.15x |
| small | count {i:>=half} (p50) | 155 µs | 496 µs | 3.20x | 2.32x | 4.74x |
| small | create index {g:1} | 1.8 ms | 24.6 ms | 20.46x | 14.02x | 24.25x |
| small | create index {i:1} | 2.8 ms | 24.1 ms | 16.86x | 8.52x | 18.93x |
| small | delete_many 10% of docs | 1.4 ms | 3.0 ms | 2.85x | 2.07x | 5.80x |
| small | delete_one by _id (p50) | 129 µs | 147 µs | 1.24x | 1.14x | 1.41x |
| small | distinct g (p50) | 468 µs | 1.0 ms | 2.51x | 2.20x | 3.38x |
| small | dropDatabase | 226 µs | 732 µs | 3.30x | 3.23x | 3.32x |
| small | find_one by {i:1} (p50) | 123 µs | 164 µs | 1.33x | 1.18x | 1.38x |
| small | find_one by {i:1} (p95) | 210 µs | 378 µs | 1.80x | 0.89x | 1.85x |
| small | insert_one (p50) | 151 µs | 147 µs | 1.01x | 0.97x | 1.23x |
| small | project {g,s} i:>=half limit 10000 (p50) | 1.4 ms | 2.0 ms | 1.54x | 1.40x | 1.56x |
| small | range {i:>=half} sort i:1 limit 100 (p50) | 673 µs | 939 µs | 1.39x | 1.10x | 1.51x |
| small | sort i:-1 limit 100 (p50) | 705 µs | 939 µs | 1.33x | 1.03x | 1.59x |
| small | sort s:-1 limit 100 (p50) | 1.7 ms | 2.2 ms | 1.35x | 1.30x | 1.40x |
| small | sort s:1 no limit (p50) | 6.1 ms | 6.3 ms | 1.16x | 1.05x | 1.18x |
| small | update_many 10% of docs (p50) | 1.2 ms | 2.2 ms | 3.09x | 1.91x | 3.53x |
| small | update_one by _id (p50) | 141 µs | 153 µs | 1.24x | 1.09x | 1.45x |
