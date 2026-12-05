# Concurrent mixed workload

Workers: 16; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 11.823 | 32000 | 2706 |
| MongoDB | 12.389 | 32000 | 2583 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.048× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 5.973 | 6.211 |
| insert | 5.804 | 6.080 |
| update | 5.891 | 6.192 |
| delete | 5.854 | 6.123 |
