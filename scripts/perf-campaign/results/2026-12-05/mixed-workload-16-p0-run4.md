# Concurrent mixed workload

Workers: 16; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 11.900 | 32000 | 2689 |
| MongoDB | 15.262 | 32000 | 2097 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.283× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 5.969 | 7.788 |
| insert | 5.902 | 7.445 |
| update | 5.913 | 7.591 |
| delete | 5.859 | 7.455 |
