# Concurrent mixed workload

Workers: 4; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 1.897 | 8000 | 4217 |
| MongoDB | 1.992 | 8000 | 4016 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.050× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 0.982 | 1.041 |
| insert | 0.944 | 0.971 |
| update | 0.945 | 0.989 |
| delete | 0.904 | 0.965 |
