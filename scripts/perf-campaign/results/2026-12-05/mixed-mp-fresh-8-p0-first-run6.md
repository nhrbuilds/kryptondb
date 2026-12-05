# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 1; workers in total: 8; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| Phase 0 | 2.926 | 16000 | 5468 |
| current (HEAD) | 2.955 | 16000 | 5415 |
| Phase 0 / current (HEAD) throughput | n/a | n/a | 1.010x |

Host: 8 cores, 31967 MB RAM (22494 MB available at start, 9799 MB swap in use); load 4.36/4.79/4.68. This run was pinned to cores [0, 1, 2, 3] (of 8), niced, and its own peak RSS was 38 MB.

Load at end of run: 4.98/4.91/4.72.
