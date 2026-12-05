# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 1; workers in total: 8; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 2.713 | 16000 | 5897 |
| MongoDB | 2.872 | 16000 | 5571 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.058x |
