# Concurrent mixed workload

Workers: 16; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 7.997 | 32000 | 4002 |
| MongoDB | 8.700 | 32000 | 3678 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.088× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 4.016 | 4.409 |
| insert | 3.946 | 4.299 |
| update | 3.979 | 4.301 |
| delete | 3.923 | 4.265 |
