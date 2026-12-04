# Concurrent mixed workload

Workers: 8; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 3.797 | 16000 | 4214 |
| MongoDB | 4.435 | 16000 | 3608 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.168× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 1.911 | 2.276 |
| insert | 1.898 | 2.154 |
| update | 1.878 | 2.221 |
| delete | 1.861 | 2.178 |
