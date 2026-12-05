# The 1,000-branch density measure and the memory-limit behaviours

Binary: /home/nhrdev/bench-tmp/kryptondb-item1. Branches: 1,000. Documents per template: 10,000.

Every phase runs against a server this script started, so no phase inherits another phase's data.

## A. Density: 1,000 branches over a 10k-document template

- Seeded documents per branch: 10,000
- Fork latency, one client at a time: p50 **193.5 us**, p99 **788.3 us**, max 1605.4 us
- The fan-out itself, 16 clients at a time: p50 3920.6 us, p99 19850.6 us (the client's queueing, not the fork)
- RSS: 12.5 MB at start, 30.1 MB with the template, 30.6 MB with 1,000 branches, 32.6 MB after dropping them
- RSS the branches added: **0.5 MB** for 1,000 branches (467 bytes each)
- Server estimate (runtimeStatus): {"ok": 1.0, "residentBytes": 1910000, "runtimeBytes": 1911910000, "runtimeOwnBytes": 1910000}
- A branch still holds its 10,000 documents

## B. A branch is writable under a small --mem-limit-db

- Server started with --mem-limit-db 1048576 (1 MiB); the template holds 100 documents, the branch was minted and the insert SUCCEEDED: **yes**
- Server estimate after the write: {"ok": 1.0, "residentBytes": 19138, "runtimeBytes": 38238, "runtimeOwnBytes": 19138}

## C. Work that fits does not fire OutOfMemory under --mem-limit-runtime

- Server started with --mem-limit-runtime 268435456 (256 MiB); the template holds 10,000 documents, the branch was minted and the insert SUCCEEDED: **yes**
- Server estimate after the write: {"ok": 1.0, "residentBytes": 1910038, "runtimeBytes": 3820038, "runtimeOwnBytes": 1910038}

## Summary

- Fork stays O(1): p99 **788.3 us** per fork, one client at a time, over a 10,000-document template
- A branch is writable under a small --mem-limit-db: **yes**
- Work that fits does not fire OutOfMemory under --mem-limit-runtime: **yes**
