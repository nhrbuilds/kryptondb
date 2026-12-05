# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 2; workers in total: 16; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 4.707 | 32000 | 6799 |
| MongoDB | 5.293 | 32000 | 6046 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.124x |
