# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 1; workers in total: 8; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| current (HEAD 122c024) | 2.497 | 16000 | 6408 |
| Phase 0 (5343840) | 2.544 | 16000 | 6288 |
| current (HEAD 122c024) / Phase 0 (5343840) throughput | n/a | n/a | 1.019x |

Host: 8 cores, 31967 MB RAM (24891 MB available at start, 5056 MB swap in use); load 3.46/3.74/4.32. This run was pinned to cores [0, 1, 2, 3] (of 8), niced, and its own peak RSS was 38 MB.

Load at end of run: 4.06/3.86/4.36.
