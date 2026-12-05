# Concurrent mixed workload, multiple client processes

Client processes: 16; threads per process: 1; workers in total: 16; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| current (HEAD 122c024) | 5.353 | 32000 | 5978 |
| Phase 0 (5343840) | 5.156 | 32000 | 6206 |
| current (HEAD 122c024) / Phase 0 (5343840) throughput | n/a | n/a | 0.963x |

Host: 8 cores, 31967 MB RAM (25042 MB available at start, 5056 MB swap in use); load 3.29/3.75/4.23. This run was pinned to cores [0, 1, 2, 3] (of 8), niced, and its own peak RSS was 38 MB.

Load at end of run: 5.70/4.25/4.39.
