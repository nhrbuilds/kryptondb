# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 2; workers in total: 16; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| Phase 0 | 5.011 | 32000 | 6386 |
| current (HEAD) | 4.975 | 32000 | 6432 |
| Phase 0 / current (HEAD) throughput | n/a | n/a | 0.993x |

Host: 8 cores, 31967 MB RAM (22510 MB available at start, 9799 MB swap in use); load 4.40/4.78/4.69. This run was pinned to cores [0, 1, 2, 3] (of 8), niced, and its own peak RSS was 38 MB.

Load at end of run: 5.64/5.04/4.77.
