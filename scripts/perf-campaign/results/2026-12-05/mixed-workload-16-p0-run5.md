# Concurrent mixed workload

Workers: 16; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 11.676 | 32000 | 2741 |
| MongoDB | 12.907 | 32000 | 2479 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.105× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 5.892 | 6.561 |
| insert | 5.802 | 6.386 |
| update | 5.722 | 6.366 |
| delete | 5.801 | 6.348 |
