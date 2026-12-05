# Concurrent mixed workload

Workers: 8; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 5.596 | 16000 | 2859 |
| MongoDB | 6.174 | 16000 | 2592 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.103× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 2.834 | 3.170 |
| insert | 2.765 | 3.035 |
| update | 2.792 | 3.057 |
| delete | 2.750 | 3.020 |
