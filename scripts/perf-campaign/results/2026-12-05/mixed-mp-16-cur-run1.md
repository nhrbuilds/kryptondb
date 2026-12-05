# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 2; workers in total: 16; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 4.808 | 32000 | 6655 |
| MongoDB | 5.207 | 32000 | 6146 |
| kryptondb / MongoDB throughput | n/a | n/a | 1.083x |
