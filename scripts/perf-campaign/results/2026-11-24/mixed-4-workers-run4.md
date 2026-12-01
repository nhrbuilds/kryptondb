# Concurrent mixed workload

Workers: 4; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| KryptonDB | 1.650 | 8000 | 4850 |
| MongoDB | 1.319 | 8000 | 6067 |
| KryptonDB / MongoDB throughput | n/a | n/a | 0.799× |

Mean client-observed command latency across workers:

| Operation | KryptonDB (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 0.862 | 0.697 |
| insert | 0.796 | 0.629 |
| update | 0.804 | 0.656 |
| delete | 0.807 | 0.643 |
