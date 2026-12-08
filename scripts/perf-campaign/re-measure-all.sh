#!/usr/bin/env bash
# Re-measure every record against the CURRENT binary, and check each one.
#
# Phase 9 of the release pass. The records under
# scripts/perf-campaign/results/2026-12-06/ each quote numbers measured on
# some earlier build; a record that is not re-measured after a change can
# drift away from the software it describes. This script runs every probe
# that takes an --out, then every checker, and reports the outcome of each.
#
# The probes need the three servers: mongod 8.3.9 on 27099, the MongoDB 9
# container (mongo:9.0.8) on 27100, and the KryptonDB release binary on
# 27199. The logs live under the repo's gitignored target/gate, never in
# /tmp.
#
#   scripts/perf-campaign/re-measure-all.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RESULTS="$REPO/scripts/perf-campaign/results/2026-12-06"
LOGDIR="$REPO/target/gate/re-measure"
PY="$REPO/target/bench-venv/bin/python"
mkdir -p "$LOGDIR"

cd "$REPO"

if [ ! -x "$PY" ]; then
    echo "MISSING the bench python: $PY"
    exit 1
fi

# The probes that write a raw output file: "<probe>:<raw file>".
PROBES=(
    "bucket_size:bucket-size-raw.txt"
    "bulkwrite:bulkwrite-raw.txt"
    "constraint_validation:constraint-validation-raw.txt"
    "date_formats:date-formats-raw.txt"
    "dupkey_update:dupkey-update-raw.txt"
    "geo_near:geo-near-raw.txt"
    "geo_near_legacy:geo-near-legacy-raw.txt"
    "geo_near_open:geo-near-open-raw.txt"
    "geo_strictness:geo-strictness-raw.txt"
    "geo_write:geo-write-raw.txt"
    "immutable_id:immutable-id-raw.json"
    "mongo9_surface:mongo9-surface-raw.txt"
    "noop_update:noop-update-raw.json"
    "operator_errors:operator-errors-raw.json"
    "path_rule:path-rule-raw.json"
    "query_stats:query-stats-raw.txt"
    "record_layout:record-layout-raw.json"
    "text_weights:text-weights-raw.txt"
)

# The probes that print to stdout, with the raw file each one owns.
STDOUT_PROBES=(
    "compat_surface:compat-surface-raw.txt"
    "strictness_matrix:strictness-matrix-raw.txt"
    "backlog_matrix:backlog-matrix-raw.txt"
    "expression_errors:expression-errors-raw.txt"
    "introspection_stages:introspection-stages-raw.txt"
    "missing_operators:missing-operators-raw.txt"
    "value_types:value-types-raw.txt"
    "timeseries_rows:timeseries-rows-raw.txt"
    "group_runtime:group-runtime-raw.txt"
    "catalog:catalog-raw.txt"
    "current_op:current-op-raw.txt"
    "idl_fields:idl-field-strictness-raw.txt"
    "array_filters:array-filters-raw.txt"
    "geo_geonear:geo-near-stage-raw.txt"
)

echo "=== the three servers"
for port in 27099 27100 27199; do
    if ss -ltnH 2>/dev/null | grep -q ":$port "; then
        echo "    $port is up"
    else
        echo "    $port IS NOT LISTENING"
    fi
done

# The probes leave their databases behind unless they drop them, and a
# leftover probe database changes what the catalog probes answer (mongod's
# listClusterCatalog carries EVERY database on the host, so the number of
# leftovers is part of the measurement). Drop them first, on all three
# servers, so the measurement is the same whatever ran before.
PROBE_DATABASES=(
    array_filters_probe bs_probe bulkwrite_probe
    compat compat_dispatch compat_features
    constraint_validation_probe dupkey_probe
    geo_geonear_probe geo_near_legacy_probe geo_near_open_probe
    geo_near_probe geo_strict_probe idl_probe immutable_id_probe
    mongo9_surface_probe noop_probe operator_errors_probe
    path_rule_probe probe_decimal_index_lane probe_descent probe_edge
    probe_minmax probe_nullish probe_sort probedateformats
    probeexprerr query_stats_probe record_layout_probe sm_backlog
    sm_matrix tw_probe undef_edges undef_probe undef_surface
)
echo "=== the leftover probe databases"
for port in 27099 27100 27199; do
    "$PY" - "$port" "${PROBE_DATABASES[@]}" <<'PYCLEAN' || echo "    $port: the cleanup failed"
import sys
from pymongo import MongoClient
port = int(sys.argv[1])
names = sys.argv[2:]
client = MongoClient("mongodb://127.0.0.1:%d/?directConnection=true" % port,
                     serverSelectionTimeoutMS=5000)
dropped = 0
for name in names:
    if name in client.list_database_names():
        client.drop_database(name)
        dropped += 1
print("    %d: dropped %d" % (port, dropped))
client.close()
PYCLEAN
done

failed=0
echo "=== the probes"
for pair in "${PROBES[@]}"; do
    name="${pair%%:*}"
    raw="${pair##*:}"
    out="$RESULTS/$raw"
    if ! "$PY" "scripts/perf-campaign/probe_$name.py" --out "$out" > "$LOGDIR/probe_$name.log" 2>&1; then
        echo "    PROBE FAILED  $name (see $LOGDIR/probe_$name.log)"
        failed=$((failed + 1))
        continue
    fi
    echo "    probed $name -> $raw"
done

for pair in "${STDOUT_PROBES[@]}"; do
    name="${pair%%:*}"
    raw="${pair##*:}"
    out="$RESULTS/$raw"
    extra=""
    if [ "$name" = "strictness_matrix" ]; then
        extra="--json-out $RESULTS/strictness-matrix.json"
    fi
    if ! "$PY" "scripts/perf-campaign/probe_$name.py" $extra > "$out" 2> "$LOGDIR/probe_$name.log"; then
        echo "    PROBE FAILED  $name (see $LOGDIR/probe_$name.log)"
        failed=$((failed + 1))
        continue
    fi
    echo "    probed $name -> $raw"
done

echo "=== the checkers"
CHECKERS=(
    array_filters backlog_matrix bucket_size bulkwrite catalog compat_surface
    constraint_validation current_op date_formats dupkey_update
    expression_errors geo_near geo_near_legacy geo_near_open geo_near_stage
    geo_strictness geo_write group_runtime idl_fields idl_strictness
    immutable_id introspection_stages missing_operators mongo9_surface
    noop_update operator_errors path_rule query_stats record_layout
    strictness_matrix text_weights timeseries_rows value_types
)
for name in "${CHECKERS[@]}"; do
    raw=""
    if [ "$name" = "idl_fields" ]; then
        # This checker reads the STRICTNESS matrix's own raw output; the
        # idl-fields probe's raw belongs to check_idl_strictness.
        raw="--raw $RESULTS/strictness-matrix-raw.txt"
    fi
    if "$PY" "scripts/perf-campaign/check_$name.py" $raw > "$LOGDIR/check_$name.log" 2>&1; then
        echo "    ok      $name"
    else
        echo "    FAILED  $name"
        sed -n '1,12p' "$LOGDIR/check_$name.log" | sed 's/^/             /'
        failed=$((failed + 1))
    fi
done

echo "=== outcome"
if [ "$failed" -eq 0 ]; then
    echo "    every probe ran and every checker passed"
else
    echo "    $failed failures"
fi
exit $((failed > 0))
