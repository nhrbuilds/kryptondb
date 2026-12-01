# Awaitable hello throughput validation

The candidate adds awaitable `hello` replies for current topology versions. This prevents PyMongo's streaming monitor from receiving an immediate unchanged response and sending another heartbeat in a tight loop.

## Mixed workload

Each trial used four workers, 500 iterations per worker, and 1,000 seed documents. Every iteration performed one indexed read, insert, update, and delete (8,000 commands per server). Server order rotated across the three builds.

| Series | Candidate median | MongoDB median | Saved KryptonDB median | Candidate/Mongo median ratio | Candidate wins |
|---|---:|---:|---:|---:|---:|
| 1 | 5,494 commands/s | 5,207 commands/s | 4,288 commands/s | 1.058× | 11/11 |
| 2 | 5,399 commands/s | 5,138 commands/s | 4,226 commands/s | 1.062× | 8/11 |
| Combined | 5,478 commands/s | 5,172 commands/s | 4,243 commands/s | 1.060× | 19/22 |

The candidate exceeded the saved pre-change build in all 22 trials; the median per-trial improvement was 1.291×. The two series had different host-load variation, and three trials favored MongoDB.

## Full parity campaign

The existing three-run, 64-row parity campaign finished with 63 wins and one close loss. The loss was `huge / dropDatabase` at roughly 1.05× the MongoDB time. The first run began under elevated host load (13.45), so this result is near the campaign's 1.05× cutoff and should be treated as noise-sensitive.

## Verification

- `cargo fmt --all -- --check` passed.
- `cargo test --all --no-fail-fast --locked` passed.
- The wire tests cover delayed awaitable replies, exhaust heartbeat chaining, another client's progress during the wait, stale topology counters, process changes, future-counter errors, and malformed requests.
