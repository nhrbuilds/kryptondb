# Concurrent mixed workload

Workers: 16; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 11.820 | 32000 | 2707 |
| MongoDB | 14.502 | 32000 | 2207 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.227× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 5.959 | 7.341 |
| insert | 5.826 | 7.108 |
| update | 5.821 | 7.188 |
| delete | 5.855 | 7.127 |
