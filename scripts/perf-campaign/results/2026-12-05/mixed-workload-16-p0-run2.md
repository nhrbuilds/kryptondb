# Concurrent mixed workload

Workers: 16; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 11.423 | 32000 | 2801 |
| MongoDB | 12.855 | 32000 | 2489 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.125× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 5.772 | 6.484 |
| insert | 5.692 | 6.380 |
| update | 5.665 | 6.318 |
| delete | 5.561 | 6.394 |
