# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 1; workers in total: 8; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| current (HEAD) | 3.157 | 16000 | 5069 |
| Phase 0 | 2.864 | 16000 | 5587 |
| current (HEAD) / Phase 0 throughput | n/a | n/a | 0.907x |

Host: 8 cores, 31967 MB RAM (22453 MB available at start, 9799 MB swap in use); load 4.41/4.74/4.62. This run was pinned to cores [0, 1, 2, 3] (of 8), niced, and its own peak RSS was 38 MB.

Load at end of run: 5.10/4.88/4.67.
