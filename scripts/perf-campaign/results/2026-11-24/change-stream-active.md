# Inserts with an active change stream

Documents: 1000; batch size: 100.
Both consumers received every insert and both collections passed the count check.

| Server | Write time (s) | docs/s |
|---|---:|---:|
| KryptonDB | 0.010 | 104276 |
| MongoDB | 0.024 | 41638 |
| KryptonDB / MongoDB throughput | n/a | 2.504× |
