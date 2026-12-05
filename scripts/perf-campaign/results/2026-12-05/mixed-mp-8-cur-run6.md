# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 1; workers in total: 8; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| kryptondb | 2.806 | 16000 | 5701 |
| MongoDB | 2.798 | 16000 | 5718 |
| kryptondb / MongoDB throughput | n/a | n/a | 0.997x |
