# Concurrent mixed workload

Workers: 16; iterations per worker: 500; seed documents: 1000.
Each iteration performs one indexed read, one insert, one update, and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 11.716 | 32000 | 2731 |
| MongoDB | 13.914 | 32000 | 2300 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.188× |

Mean client-observed command latency across workers:

| Operation | kryptondb (ms) | MongoDB (ms) |
|---|---:|---:|
| read | 5.840 | 7.041 |
| insert | 5.840 | 6.823 |
| update | 5.819 | 6.891 |
| delete | 5.770 | 6.881 |
