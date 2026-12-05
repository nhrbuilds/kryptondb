# Concurrent mixed workload

Workers: 16; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 13.612 | 32000 | 2351 |
| MongoDB | 12.712 | 32000 | 2517 |
| kryptondb / MongoDB throughput | n/a | n/a | 0.934× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 6.851 | 6.383 |
| insert | 6.721 | 6.244 |
| update | 6.758 | 6.288 |
| delete | 6.724 | 6.286 |
