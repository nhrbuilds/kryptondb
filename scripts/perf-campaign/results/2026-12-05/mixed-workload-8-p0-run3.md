# Concurrent mixed workload

Workers: 8; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 5.677 | 16000 | 2818 |
| MongoDB | 6.112 | 16000 | 2618 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.077× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 2.828 | 3.111 |
| insert | 2.811 | 2.975 |
| update | 2.821 | 3.047 |
| delete | 2.807 | 3.023 |
