#!/usr/bin/env bash
# Exercise two isolated disposable branches from one seeded template.
# Requires: mgx, mongosh, and a running mgx server with MGX_TEMPLATE loaded.
set -euo pipefail

MGX_BIN="${MGX_BIN:-mgx}"
MGX_URI="${MGX_URI:-mongodb://127.0.0.1:27017}"
MGX_TEMPLATE="${MGX_TEMPLATE:-app}"
suffix="${MGX_BRANCH_SUFFIX:-${GITHUB_RUN_ID:-local-$$}}"
suffix="$(printf '%s' "$suffix" | tr -c 'A-Za-z0-9_-' '_')"
branch_a="mgx_ci_${suffix}_a"
branch_b="mgx_ci_${suffix}_b"
created=()

cleanup() {
  local status=$?
  trap - EXIT
  for db in "${created[@]}"; do
    "$MGX_BIN" drop "$db" --uri "$MGX_URI" >/dev/null || true
  done
  exit "$status"
}
trap cleanup EXIT

branch_a_uri="$("$MGX_BIN" branch "$MGX_TEMPLATE" "$branch_a" --ttl 30m --uri "$MGX_URI")"
created+=("$branch_a")
branch_b_uri="$("$MGX_BIN" branch "$MGX_TEMPLATE" "$branch_b" --ttl 30m --uri "$MGX_URI")"
created+=("$branch_b")

document_id="mgx-isolation-${suffix}"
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
