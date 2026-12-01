#!/usr/bin/env bash
# Exercise two isolated disposable branches from one seeded template.
# Requires: kryptondb, mongosh, and a running kryptondb server with KRYPTONDB_TEMPLATE loaded.
set -euo pipefail

KRYPTONDB_BIN="${KRYPTONDB_BIN:-kryptondb}"
KRYPTONDB_URI="${KRYPTONDB_URI:-mongodb://127.0.0.1:27017}"
KRYPTONDB_TEMPLATE="${KRYPTONDB_TEMPLATE:-app}"
suffix="${KRYPTONDB_BRANCH_SUFFIX:-${GITHUB_RUN_ID:-local-$$}}"
suffix="$(printf '%s' "$suffix" | tr -c 'A-Za-z0-9_-' '_')"
branch_a="kryptondb_ci_${suffix}_a"
branch_b="kryptondb_ci_${suffix}_b"
created=()

cleanup() {
  local status=$?
  trap - EXIT
  for db in "${created[@]}"; do
    "$KRYPTONDB_BIN" drop "$db" --uri "$KRYPTONDB_URI" >/dev/null || true
  done
  exit "$status"
}
trap cleanup EXIT

branch_a_uri="$("$KRYPTONDB_BIN" branch "$KRYPTONDB_TEMPLATE" "$branch_a" --ttl 30m --uri "$KRYPTONDB_URI")"
created+=("$branch_a")
branch_b_uri="$("$KRYPTONDB_BIN" branch "$KRYPTONDB_TEMPLATE" "$branch_b" --ttl 30m --uri "$KRYPTONDB_URI")"
created+=("$branch_b")

document_id="kryptondb-isolation-${suffix}"
mongosh "$branch_a_uri" --quiet --eval \
  "db.items.insertOne({_id: '$document_id', marker: 'branch-a'})" >/dev/null &
worker_a=$!
mongosh "$branch_b_uri" --quiet --eval \
  "if (db.items.findOne({_id: '$document_id'}) !== null) quit(1); db.items.insertOne({_id: '$document_id', marker: 'branch-b'})" \
  >/dev/null &
worker_b=$!
worker_status=0
wait "$worker_a" || worker_status=$?
wait "$worker_b" || worker_status=$?
if [ "$worker_status" -ne 0 ]; then
  exit "$worker_status"
fi
mongosh "$branch_a_uri" --quiet --eval \
  "if (db.items.findOne({_id: '$document_id'}).marker !== 'branch-a') quit(1)" \
  >/dev/null

printf 'Both branches retained independent writes; cleanup will drop them.\n'
