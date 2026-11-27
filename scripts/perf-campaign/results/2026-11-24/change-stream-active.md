# Inserts with an active change stream

Documents: 1000; batch size: 100.
Both consumers received every insert and both collections passed the count check.

| Server | Write time (s) | docs/s |
|---|---:|---:|
| mgx | 0.010 | 104276 |
| MongoDB | 0.024 | 41638 |
| mgx / MongoDB throughput | — | 2.504× |
