# Concurrent mixed workload

Workers: 4; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| KryptonDB | 1.672 | 8000 | 4785 |
| MongoDB | 1.449 | 8000 | 5522 |
| KryptonDB / MongoDB throughput | n/a | n/a | 0.867× |

Mean client-observed command latency across workers:

| Operation | KryptonDB (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 0.865 | 0.782 |
| insert | 0.793 | 0.687 |
| update | 0.824 | 0.723 |
| delete | 0.829 | 0.686 |
