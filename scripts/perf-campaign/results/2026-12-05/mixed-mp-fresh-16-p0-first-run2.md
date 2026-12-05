# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 2; workers in total: 16; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| Phase 0 | 5.289 | 32000 | 6050 |
| current (HEAD) | 4.906 | 32000 | 6523 |
| Phase 0 / current (HEAD) throughput | n/a | n/a | 0.928x |

Host: 8 cores, 31967 MB RAM (22442 MB available at start, 9800 MB swap in use); load 4.49/4.71/4.60. This run was pinned to cores [0, 1, 2, 3] (of 8), niced, and its own peak RSS was 38 MB.

Load at end of run: 5.72/4.97/4.68.
