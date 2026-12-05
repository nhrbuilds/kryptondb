# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 2; workers in total: 16; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| Phase 0 | 5.044 | 32000 | 6344 |
| current (HEAD) | 5.283 | 32000 | 6057 |
| Phase 0 / current (HEAD) throughput | n/a | n/a | 1.047x |

Host: 8 cores, 31967 MB RAM (22424 MB available at start, 9799 MB swap in use); load 4.35/4.75/4.65. This run was pinned to cores [0, 1, 2, 3] (of 8), niced, and its own peak RSS was 38 MB.

Load at end of run: 5.68/5.03/4.74.
