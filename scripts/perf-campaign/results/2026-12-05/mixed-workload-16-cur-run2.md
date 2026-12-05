# Concurrent mixed workload

Workers: 16; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 11.661 | 32000 | 2744 |
| MongoDB | 13.621 | 32000 | 2349 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.168× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 5.867 | 6.943 |
| insert | 5.813 | 6.722 |
| update | 5.736 | 6.748 |
| delete | 5.715 | 6.686 |
