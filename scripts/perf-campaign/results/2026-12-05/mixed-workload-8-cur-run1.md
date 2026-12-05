# Concurrent mixed workload

Workers: 8; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 8.639 | 16000 | 1852 |
| MongoDB | 7.342 | 16000 | 2179 |
| kryptondb / MongoDB throughput | n/a | n/a | 0.850× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 4.367 | 3.775 |
| insert | 4.252 | 3.597 |
| update | 4.232 | 3.611 |
| delete | 4.164 | 3.606 |
