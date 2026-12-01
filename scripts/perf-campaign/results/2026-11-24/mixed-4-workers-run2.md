# Concurrent mixed workload

Workers: 4; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| KryptonDB | 1.618 | 8000 | 4946 |
| MongoDB | 1.308 | 8000 | 6115 |
| KryptonDB / MongoDB throughput | n/a | n/a | 0.809× |

Mean client-observed command latency across workers:

| Operation | KryptonDB (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 0.839 | 0.699 |
| insert | 0.792 | 0.614 |
| update | 0.802 | 0.658 |
| delete | 0.790 | 0.631 |
