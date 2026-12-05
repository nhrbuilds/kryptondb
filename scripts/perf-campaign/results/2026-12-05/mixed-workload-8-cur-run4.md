# Concurrent mixed workload

Workers: 8; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 6.170 | 16000 | 2593 |
| MongoDB | 6.265 | 16000 | 2554 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.015× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 3.115 | 3.213 |
| insert | 3.083 | 3.079 |
| update | 3.070 | 3.095 |
| delete | 3.036 | 3.067 |
