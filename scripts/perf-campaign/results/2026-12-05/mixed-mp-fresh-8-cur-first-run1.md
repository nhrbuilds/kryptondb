# Concurrent mixed workload, multiple client processes

Client processes: 8; threads per process: 1; workers in total: 8; iterations per worker: 500; seed documents: 1000.

Each worker performs one indexed read, one insert, one update and one delete.
Both servers passed the post-run count and sample-document checks.

| Server | Elapsed (s) | Commands | Commands/s |
|---|---:|---:|---:|
| current (HEAD) | 3.393 | 16000 | 4715 |
| Phase 0 | 2.984 | 16000 | 5362 |
| current (HEAD) / Phase 0 throughput | n/a | n/a | 0.879x |

Host: 8 cores, 31967 MB RAM (22464 MB available at start, 9800 MB swap in use); load 4.30/4.55/4.52. This run was pinned to cores [0, 1, 2, 3] (of 8), niced, and its own peak RSS was 38 MB.

Load at end of run: 4.59/4.60/4.54.
