# Concurrent mixed workload

Workers: 4; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| KryptonDB | 1.592 | 8000 | 5026 |
| MongoDB | 1.281 | 8000 | 6244 |
| KryptonDB / MongoDB throughput | n/a | n/a | 0.805× |

Mean client-observed command latency across workers:

| Operation | KryptonDB (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 0.827 | 0.674 |
| insert | 0.785 | 0.619 |
| update | 0.796 | 0.625 |
| delete | 0.762 | 0.611 |
