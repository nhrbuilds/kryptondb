# Concurrent mixed workload

Workers: 16; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 11.466 | 32000 | 2791 |
| MongoDB | 14.969 | 32000 | 2138 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.306× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 5.735 | 7.566 |
| insert | 5.636 | 7.384 |
| update | 5.670 | 7.380 |
| delete | 5.694 | 7.365 |
