# The time-series rows mongod enforces — mongod 9.0.9, KryptonDB 1.0.0

**What this measures.** Three rules of a time-series collection, measured
against mongod 9.0.9 (2026-12-08).

| | |
|---|---|
| Reference (mongod) | `db version v9.0.9` (the `mongo:9.0.9` container), 127.0.0.1:27099 |
| Reference (KryptonDB) | the KryptonDB 1.0.0 release binary, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_timeseries_rows.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-12/timeseries-rows-raw.txt` |
| Checker | `scripts/perf-campaign/check_timeseries_rows.py` (re-derives every number below) |

## The headline numbers

| | count |
|---|---|
| cases measured | **4** |
| KryptonDB answers exactly what mongod answers | **4** |
| the cases that differ | **0** |

## The rules

1. **A time-series collection may not carry a validator.** mongod refuses it
   with the code **72** (*"<ns>: 'timeseries' is not allowed with
   'validator'") — the message names the *validator*, not the validation
   level. KryptonDB refuses it the same way.
2. **The options echo carries the EFFECTIVE bucket span.** A collection
   created with the `hours` granularity and no explicit span echoes
   `bucketMaxSpanSeconds: 2592000` — the granularity's default — not
   nothing.
3. **A time-series bucket namespace may not be created directly.** mongod
   9.0.9 refuses `create` on `system.buckets.<coll>` with the code **491**
   (*CommandNotSupportedOnLegacyTimeseriesBucketsNamespace*): *"Command
   create on namespace <ns> is not supported. Direct access to timeseries
   buckets namespaces is not allowed anymore. Please target the main
   timeseries namespace instead. Use the rawData API to directly read
   timeseries buckets data in raw format."* It refuses the time-series form
   and the plain form with those same words, and KryptonDB answers both the
   same way — the raw output holds both cases.