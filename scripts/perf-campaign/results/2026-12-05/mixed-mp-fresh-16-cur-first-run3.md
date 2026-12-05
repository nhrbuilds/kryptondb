# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 2; workers in total: 16; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| current (HEAD) | 5.082 | 32000 | 6296 |
| Phase 0 | 4.969 | 32000 | 6440 |
| current (HEAD) / Phase 0 throughput | n/a | n/a | 0.978x |

Host: 8 cores, 31967 MB RAM (22475 MB available at start, 9799 MB swap in use); load 4.45/4.74/4.62. This run was pinned to cores [0, 1, 2, 3] (of 8), niced, and its own peak RSS was 38 MB.

Load at end of run: 5.92/5.05/4.72.
