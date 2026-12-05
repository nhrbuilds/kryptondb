# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 1; workers in total: 8; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| Phase 0 | 3.115 | 16000 | 5136 |
| current (HEAD) | 2.884 | 16000 | 5549 |
| Phase 0 / current (HEAD) throughput | n/a | n/a | 0.926x |

Host: 8 cores, 31967 MB RAM (22407 MB available at start, 9800 MB swap in use); load 4.48/4.66/4.57. This run was pinned to cores [0, 1, 2, 3] (of 8), niced, and its own peak RSS was 38 MB.

Load at end of run: 5.63/4.91/4.65.
