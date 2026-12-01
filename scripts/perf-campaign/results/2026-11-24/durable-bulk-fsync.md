# Durable bulk writes

Documents: 50000; batch size: 1000; acknowledged with journal sync.
Both servers passed the final document-count check.

| Server | Write time (s) | docs/s |
|---|---:|---:|
| KryptonDB | 0.266 | 187768 |
| MongoDB | 0.324 | 154136 |
| KryptonDB / MongoDB throughput | n/a | 1.218× |
