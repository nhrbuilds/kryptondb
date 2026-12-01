# Concurrent mixed workload

Workers: 4; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| KryptonDB | 1.585 | 8000 | 5048 |
| MongoDB | 1.262 | 8000 | 6339 |
| KryptonDB / MongoDB throughput | n/a | n/a | 0.796× |

Mean client-observed command latency across workers:

| Operation | KryptonDB (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 0.815 | 0.668 |
| insert | 0.758 | 0.623 |
| update | 0.783 | 0.620 |
| delete | 0.767 | 0.602 |
