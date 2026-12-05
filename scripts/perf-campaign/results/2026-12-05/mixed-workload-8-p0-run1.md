# Concurrent mixed workload

Workers: 8; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 6.475 | 16000 | 2471 |
| MongoDB | 8.381 | 16000 | 1909 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.294× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 3.301 | 4.256 |
| insert | 3.209 | 4.125 |
| update | 3.154 | 4.235 |
| delete | 3.172 | 4.073 |
