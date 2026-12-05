# Concurrent mixed workload

Workers: 8; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 5.814 | 16000 | 2752 |
| MongoDB | 6.011 | 16000 | 2662 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.034× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 2.928 | 3.064 |
| insert | 2.882 | 2.904 |
| update | 2.875 | 3.008 |
| delete | 2.847 | 2.951 |
