# Concurrent mixed workload

Workers: 8; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 5.756 | 16000 | 2780 |
| MongoDB | 6.336 | 16000 | 2525 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.101× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 2.913 | 3.263 |
| insert | 2.840 | 3.132 |
| update | 2.898 | 3.136 |
| delete | 2.800 | 3.083 |
