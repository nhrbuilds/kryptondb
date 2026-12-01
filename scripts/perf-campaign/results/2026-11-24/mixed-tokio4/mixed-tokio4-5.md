# Concurrent mixed workload

Workers: 4; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| KryptonDB | 1.636 | 8000 | 4890 |
| MongoDB | 1.280 | 8000 | 6251 |
| KryptonDB / MongoDB throughput | n/a | n/a | 0.782× |

Mean client-observed command latency across workers:

| Operation | KryptonDB (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 0.857 | 0.679 |
| insert | 0.808 | 0.608 |
| update | 0.797 | 0.633 |
| delete | 0.784 | 0.617 |
