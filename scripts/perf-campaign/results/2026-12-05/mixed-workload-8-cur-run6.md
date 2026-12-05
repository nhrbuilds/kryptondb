# Concurrent mixed workload

Workers: 8; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 5.838 | 16000 | 2741 |
| MongoDB | 6.384 | 16000 | 2506 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.094× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 2.948 | 3.226 |
| insert | 2.877 | 3.124 |
| update | 2.921 | 3.194 |
| delete | 2.886 | 3.120 |
