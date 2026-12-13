# Workflow bench: per-row medians

Derived from `workflow-raw.jsonl` by `workflow_bench.py summarize`.

## Startup

| row | kryptondb | mongod 9.0.9 | median | min | max |
|---|---:|---:|---:|---:|---:|
| cold (empty-storage) | 606 ms | 2260 ms | 3.77× | 3.73× | 3.89× |
| warm | 0.479 ms | 344 ms | 680.61× | 657.72× | 983.15× |

## The opt-in durable mode

| row | kryptondb | baseline | median | min | max |

|---|---:|---:|---:|---:|---:|
| cold start (--data-dir, empty store) | 669 ms | 606 ms (cold start, the default in-memory mode) | 0.91× | 0.80× | 0.94× |
| cold start (--data-dir, the fixture already in the store) | 135 ms | 789 ms (mongod 9.0.9, dbpath holding the fixture) | 5.84× | 5.43× | 6.45× |

## Cold start, by phase (median over both orders and all runs)

| variant | backend | total | port to first read | first read to template | template to copy | copy to first query |
|---|---|---:|---:|---:|---:|---:|
| empty-storage | kryptondb | 599 ms | 517 ms | 72.3 ms | 0.315 ms | 0.515 ms |
| empty-storage | mongod | 2315 ms | 156 ms | 1765 ms | 361 ms | 0.585 ms |
| preseeded-dbpath | mongod | 784 ms | 392 ms | 0.000 ms | 382 ms | 0.445 ms |
| durable-empty | kryptondb | 680 ms | 576 ms | 106 ms | 0.925 ms | 0.460 ms |
| persisted-template | kryptondb | 135 ms | 131 ms | 2.33 ms | 1.25 ms | 0.510 ms |

## Suite

| workers | kryptondb wall | kdb per-worker | kdb setup | kdb teardown | mongod wall | mongod per-worker | mongod setup | mongod teardown | median | min | max |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 157 ms | 137 ms | 0.2% | 0.2% | 514 ms | 513 ms | 69% | 0.2% | 3.21× | 3.21× | 4.20× |
| 10 | 351 ms | 279 ms | 0.4% | 0.9% | 1490 ms | 1404 ms | 81% | 0.1% | 4.13× | 3.98× | 4.33× |
| 50 | 1566 ms | 1326 ms | 0.8% | 1.4% | 7124 ms | 6676 ms | 86% | 0.0% | 4.55× | 4.45× | 4.81× |

## Where the suite's query time goes (one query, median per query)

| shape | kryptondb | mongod 9.0.9 | median | min | max |
|---|---:|---:|---:|---:|---:|
| user by _id | 0.148 ms | 0.147 ms | 1.04× | 0.99× | 1.26× |
| orders by user_id, limit 5 | 0.172 ms | 0.266 ms | 1.55× | 1.22× | 1.55× |
| orders by user_id, sort created_at -1, limit 5 | 0.211 ms | 0.358 ms | 1.55× | 1.36× | 1.70× |
| orders created_at range, sort -1, limit 20 | 0.446 ms | 0.525 ms | 1.22× | 1.18× | 1.24× |
| orders $match + $group | 13.6 ms | 21.1 ms | 1.55× | 1.44× | 1.67× |
| session by token | 0.135 ms | 0.159 ms | 1.11× | 1.01× | 1.18× |
| users by plan + active, sort -1, limit 10 | 0.246 ms | 0.312 ms | 1.17× | 0.96× | 1.27× |
