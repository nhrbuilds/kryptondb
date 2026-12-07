# The time-series rows mongod enforces — mongod 8.3.9, mongod 9.0.8, KryptonDB 1.1.0

**What this measures.** Three rules of a time-series collection, measured
against both mongods (2026-12-08).

| | |
|---|---|
| Reference (mongod) | `db version v8.3.9`, 127.0.0.1:27099 |
| Reference (mongod 9) | the `mongo:9.0.8` container, 127.0.0.1:27100 |
| Reference (KryptonDB) | the release binary, 127.0.0.1:27199 |
| Probe | `scripts/perf-campaign/probe_timeseries_rows.py` |
| Raw output | `scripts/perf-campaign/results/2026-12-06/timeseries-rows-raw.txt` |
| Checker | `scripts/perf-campaign/check_timeseries_rows.py` (re-derives every number below) |

## The headline numbers

| | count |
|---|---|
| cases measured | **4** |
| KryptonDB answers exactly what mongod 9.0.8 answers | **3** |
| the cases that differ | **1** |

## The rules

1. **A time-series collection may not carry a validator.** mongod refuses it
   with the code **72** (*"<ns>: 'timeseries' is not allowed with
   'validator'") — the message names the *validator*, not the validation
   level. KryptonDB already refused it the same way; the backlog row that
   said it was accepted was **stale**.
2. **The options echo carries the EFFECTIVE bucket span.** A collection
   created with the `hours` granularity and no explicit span echoes
   `bucketMaxSpanSeconds: 2592000` — the granularity's default — not
   nothing.
3. **A time-series bucket namespace may not be created directly.** mongod
   9.0.8 refuses `create` on `system.buckets.<coll>` with the code **491**
   (*CommandNotSupportedOnLegacyTimeseriesBucketsNamespace*): *"Command
   create on namespace <ns> is not supported. Direct access to timeseries
   buckets namespaces is not allowed anymore. Please target the main
   timeseries namespace instead. Use the rawData API to directly read
   timeseries buckets data in raw format."*

   **The two mongods differ here**, and the release follows 9.0.8: mongod
   8.3.9 still ALLOWED `create` on a `system.buckets.<coll>` namespace when
   the create carried time-series options (it refused only the plain form,
   with the code 20, *"Creation of a timeseries bucket collection without
   timeseries options is not allowed"*). That difference is the feature's
   own version gate, and the raw output shows both answers.