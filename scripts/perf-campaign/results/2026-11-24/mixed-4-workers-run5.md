# Concurrent mixed workload

Workers: 4; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| KryptonDB | 1.727 | 8000 | 4632 |
| MongoDB | 1.339 | 8000 | 5976 |
| KryptonDB / MongoDB throughput | n/a | n/a | 0.775× |

Mean client-observed command latency across workers:

| Operation | KryptonDB (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 0.874 | 0.710 |
| insert | 0.860 | 0.647 |
| update | 0.854 | 0.657 |
| delete | 0.833 | 0.649 |
