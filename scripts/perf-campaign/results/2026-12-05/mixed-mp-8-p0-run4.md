# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 1; workers in total: 8; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 2.644 | 16000 | 6050 |
| MongoDB | 2.954 | 16000 | 5417 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.117x |
