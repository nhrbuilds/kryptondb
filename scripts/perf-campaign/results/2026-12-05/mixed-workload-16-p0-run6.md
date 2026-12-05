# Concurrent mixed workload

Workers: 16; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 12.868 | 32000 | 2487 |
| MongoDB | 13.843 | 32000 | 2312 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.076× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 6.473 | 6.985 |
| insert | 6.351 | 6.817 |
| update | 6.322 | 6.897 |
| delete | 6.340 | 6.830 |
