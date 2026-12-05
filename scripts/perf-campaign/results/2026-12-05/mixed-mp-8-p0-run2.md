# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 1; workers in total: 8; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 2.604 | 16000 | 6143 |
| MongoDB | 2.707 | 16000 | 5910 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.039x |
