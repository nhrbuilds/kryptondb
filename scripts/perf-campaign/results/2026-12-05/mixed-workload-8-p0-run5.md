# Concurrent mixed workload

Workers: 8; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 6.110 | 16000 | 2619 |
| MongoDB | 6.174 | 16000 | 2592 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.011× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 3.095 | 3.158 |
| insert | 3.026 | 2.998 |
| update | 3.014 | 3.048 |
| delete | 3.021 | 3.055 |
