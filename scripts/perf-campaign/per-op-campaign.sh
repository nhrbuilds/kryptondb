#!/usr/bin/env bash
# The per-operation campaign: three passes of the full matrix, against one
# freshly started release binary and the reference mongod.
#
# The server is started here, and only here. A port that something else
# already listens on is a hard error rather than something to measure: a
# campaign that quietly used a stray process from an earlier session would
# record that process's numbers as this tree's. The identity of what was
# measured -- the binary's digest and size, the pid that owned the port, and
# when it started -- is written beside the run files, so the record can be
# checked against the thing that produced it.
#
#   scripts/perf-campaign/per-op-campaign.sh [runs]
#
# The reference mongod 9.0.9 must already be listening on 27099.
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RESULTS="$REPO/scripts/perf-campaign/results/2026-12-13"
WORK="$REPO/target/gate/perop"
PY="$REPO/target/bench-venv/bin/python"
BIN="$REPO/target/release/kryptondb"
RUNS="${1:-3}"
PORT=27199
MONGO_PORT=27099
mkdir -p "$WORK" "$RESULTS"

for path in "$PY" "$BIN"; do
    if [ ! -x "$path" ]; then
        echo "MISSING $path (build the release binary first)" >&2
        exit 1
    fi
done

# Nothing may already own the port. A stale server here is how a campaign
# ends up describing the wrong binary.
if "$PY" - "$PORT" "$MONGO_PORT" <<'EOF'
import socket, sys
for port in (int(sys.argv[1]), int(sys.argv[2])):
    s = socket.socket()
    s.settimeout(0.5)
    in_use = s.connect_ex(("127.0.0.1", port)) == 0
    s.close()
    if port == int(sys.argv[1]) and in_use:
        print("port %d is already in use: stop whatever is listening there "
              "before measuring" % port, file=sys.stderr)
        raise SystemExit(1)
    if port == int(sys.argv[2]) and not in_use:
        print("mongod is not listening on %d: start the reference server first" % port,
              file=sys.stderr)
        raise SystemExit(1)
EOF
then :; else exit 1; fi

cd "$WORK" || exit 1
rm -rf "$WORK/.kryptondb"
"$BIN" run --port "$PORT" --bind 127.0.0.1 --no-socket > "$WORK/server.log" 2>&1 &
KDB=$!
PID_FILE="$WORK/server.pid"
echo "$KDB" > "$PID_FILE"
trap 'kill "$KDB" 2>/dev/null; wait "$KDB" 2>/dev/null' EXIT

"$PY" - "$PORT" "$KDB" <<'EOF' || exit 1
import socket, sys, time
port, pid = int(sys.argv[1]), int(sys.argv[2])
deadline = time.time() + 60
while time.time() < deadline:
    s = socket.socket()
    s.settimeout(0.5)
    ready = s.connect_ex(("127.0.0.1", port)) == 0
    s.close()
    if ready:
        break
    time.sleep(0.2)
else:
    raise SystemExit("the server never started listening on %d" % port)
print("kryptondb ready (pid %d)" % pid)
EOF

# The pid that owns the port must be the one this script started.
OWNER="$(ss -ltnp 2>/dev/null | awk -v p=":$PORT" '$4 ~ p {print}' \
    | grep -o 'pid=[0-9]*' | head -1 | cut -d= -f2)"
if [ -n "$OWNER" ] && [ "$OWNER" != "$KDB" ]; then
    echo "port $PORT is served by pid $OWNER, not the server this script started ($KDB)" >&2
    exit 1
fi

DIGEST="$(sha256sum "$BIN" 2>/dev/null | cut -d' ' -f1)"
SIZE="$(stat -c %s "$BIN")"
{
    echo "# what these runs measured"
    echo "kryptondb_bin=$BIN"
    echo "kryptondb_sha256=$DIGEST"
    echo "kryptondb_bytes=$SIZE"
    echo "kryptondb_pid=$KDB"
    echo "kryptondb_port=$PORT"
    echo "mongod_port=$MONGO_PORT"
    echo "started_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "runs=$RUNS"
} > "$RESULTS/server-identity.txt"
cat "$RESULTS/server-identity.txt"

for i in $(seq 1 "$RUNS"); do
    echo "=== run $i start load $(cut -d' ' -f1 /proc/loadavg) ==="
    "$REPO/target/release/examples/bench_parity" \
        --kryptondb "mongodb://127.0.0.1:$PORT" \
        --mongo "mongodb://127.0.0.1:$MONGO_PORT" \
        --scales 1000,50000,500000 \
        --out "$RESULTS/per-op-run$i.md" > "$WORK/run$i.log" 2>&1
    code=$?
    echo "=== run $i exit $code, load $(cut -d' ' -f1 /proc/loadavg) ==="
    if [ $code -ne 0 ]; then tail -5 "$WORK/run$i.log"; exit $code; fi
done

if grep -q "failed to bind" "$WORK/server.log"; then
    echo "the server reported a bind failure: the numbers are not this binary's" >&2
    exit 1
fi
echo "campaign done"
