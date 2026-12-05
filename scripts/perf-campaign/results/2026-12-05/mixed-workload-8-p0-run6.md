# Concurrent mixed workload

Workers: 8; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 5.886 | 16000 | 2718 |
| MongoDB | 5.984 | 16000 | 2674 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.017× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 2.964 | 3.055 |
| insert | 2.904 | 2.934 |
| update | 2.930 | 2.992 |
| delete | 2.909 | 2.938 |
