# Concurrent mixed workload

Workers: 4; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| KryptonDB | 1.590 | 8000 | 5031 |
| MongoDB | 1.286 | 8000 | 6222 |
| KryptonDB / MongoDB throughput | n/a | n/a | 0.809× |

Mean client-observed command latency across workers:

| Operation | KryptonDB (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 0.837 | 0.684 |
| insert | 0.771 | 0.608 |
| update | 0.767 | 0.633 |
| delete | 0.774 | 0.631 |
