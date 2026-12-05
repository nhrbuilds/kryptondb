# Concurrent mixed workload

Workers: 16; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 12.262 | 32000 | 2610 |
| MongoDB | 12.619 | 32000 | 2536 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.029× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 6.196 | 6.384 |
| insert | 6.063 | 6.194 |
| update | 6.097 | 6.256 |
| delete | 6.052 | 6.225 |
