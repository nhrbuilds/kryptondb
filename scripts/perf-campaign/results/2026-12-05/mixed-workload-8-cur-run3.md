# Concurrent mixed workload

Workers: 8; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 5.624 | 16000 | 2845 |
| MongoDB | 6.339 | 16000 | 2524 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.127× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 2.867 | 3.276 |
| insert | 2.762 | 3.072 |
| update | 2.815 | 3.145 |
| delete | 2.740 | 3.096 |
