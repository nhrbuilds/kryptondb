# Concurrent mixed workload

Workers: 4; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| KryptonDB | 1.591 | 8000 | 5029 |
| MongoDB | 1.251 | 8000 | 6395 |
| KryptonDB / MongoDB throughput | n/a | n/a | 0.786× |

Mean client-observed command latency across workers:

| Operation | KryptonDB (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 0.822 | 0.661 |
| insert | 0.768 | 0.599 |
| update | 0.792 | 0.605 |
| delete | 0.767 | 0.603 |
