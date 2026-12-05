# Concurrent mixed workload

Workers: 16; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 11.481 | 32000 | 2787 |
| MongoDB | 12.824 | 32000 | 2495 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.117× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 5.815 | 6.466 |
| insert | 5.663 | 6.312 |
| update | 5.683 | 6.325 |
| delete | 5.675 | 6.337 |
