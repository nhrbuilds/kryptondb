# Concurrent mixed workload

Workers: 8; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 7.472 | 16000 | 2141 |
| MongoDB | 7.120 | 16000 | 2247 |
| kryptondb / MongoDB throughput | n/a | n/a | 0.953× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 3.729 | 3.674 |
| insert | 3.702 | 3.474 |
| update | 3.681 | 3.525 |
| delete | 3.682 | 3.486 |
