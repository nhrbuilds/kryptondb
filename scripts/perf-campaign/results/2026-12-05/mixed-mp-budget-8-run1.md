# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 1; workers in total: 8; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| current (HEAD 122c024) | 2.628 | 16000 | 6088 |
| Phase 0 (5343840) | 2.711 | 16000 | 5902 |
| current (HEAD 122c024) / Phase 0 (5343840) throughput | n/a | n/a | 1.031x |

Host: 8 cores, 31967 MB RAM (24743 MB available at start, 5056 MB swap in use); load 3.24/3.71/4.33. This run was pinned to cores [0, 1, 2, 3] (of 8), niced, and its own peak RSS was 38 MB.

Load at end of run: 3.94/3.84/4.37.
