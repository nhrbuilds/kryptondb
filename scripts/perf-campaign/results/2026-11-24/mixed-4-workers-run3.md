# Concurrent mixed workload

Workers: 4; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| KryptonDB | 1.857 | 8000 | 4308 |
| MongoDB | 1.387 | 8000 | 5766 |
| KryptonDB / MongoDB throughput | n/a | n/a | 0.747× |

Mean client-observed command latency across workers:

| Operation | KryptonDB (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 0.960 | 0.744 |
| insert | 0.902 | 0.654 |
| update | 0.929 | 0.682 |
| delete | 0.898 | 0.673 |
