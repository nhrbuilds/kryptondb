# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 1; workers in total: 8; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| current (HEAD) | 2.995 | 16000 | 5342 |
| Phase 0 | 2.825 | 16000 | 5663 |
| current (HEAD) / Phase 0 throughput | n/a | n/a | 0.943x |

Host: 8 cores, 31967 MB RAM (22539 MB available at start, 9799 MB swap in use); load 4.45/4.79/4.67. This run was pinned to cores [0, 1, 2, 3] (of 8), niced, and its own peak RSS was 38 MB.

Load at end of run: 4.98/4.89/4.70.
