# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 2; workers in total: 16; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 4.388 | 32000 | 7292 |
| MongoDB | 4.830 | 32000 | 6625 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.101x |
