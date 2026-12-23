#!/usr/bin/env bash
# Brief 06 benchmark: starts the playground pos binary, measures idle RSS and
# checkout (POST /api/sale) p95 latency, prints machine-readable results.
# Targets (weak VM 2 vCPU / 8 GB): idle RSS < 200 MB, checkout p95 < 500 ms.
# usage: ./deploy/bench.sh   (expects cargo on PATH; run from repo root)
set -euo pipefail

cd "$(dirname "$0")/.."

cargo build --release -p pos

./target/release/pos >/tmp/pos_bench.log 2>&1 &
PID=$!
trap 'kill $PID 2>/dev/null || true' EXIT

# wait for the HTTP server to come up (max ~15 s)
UP=0
for _ in $(seq 1 30); do
    if curl -sf -o /dev/null http://127.0.0.1:8080/api/config; then UP=1; break; fi
    sleep 0.5
done
if [ "$UP" != "1" ]; then
    echo "RESULT=FAIL (server did not start; see /tmp/pos_bench.log)"
    exit 1
fi
sleep 2   # let boot settle before measuring idle RSS

RSS_KB=$(ps -o rss= -p "$PID" | tr -d ' ')
RSS_MB=$(( RSS_KB / 1024 ))

# 30 checkout sales of one 100 Kč item, measure each in ms
BODY='{"items":[{"position":1,"price_czk":"100"}],"payment_method":"cash"}'
TIMES_FILE=$(mktemp)
for _ in $(seq 1 30); do
    MS=$(curl -sf -o /dev/null -w '%{time_total}' -X POST \
        -H 'Content-Type: application/json' \
        -H 'X-Requested-With: pos-ui' \
        -d "$BODY" \
        http://127.0.0.1:8080/api/sale)
    # time_total is seconds (float) -> milliseconds, integer
    echo "$MS" | awk '{ printf "%d\n", $1 * 1000 }' >> "$TIMES_FILE"
done

# p95 = 95th percentile of the sorted ms values (ceil(0.95 * n)-th value)
P95_MS=$(sort -n "$TIMES_FILE" | awk 'NR == int(0.95 * 30 + 0.999) { print; exit }')
rm -f "$TIMES_FILE"

kill "$PID" 2>/dev/null || true
trap - EXIT

echo "RSS_MB=$RSS_MB"
echo "P95_MS=$P95_MS"
if [ "$RSS_MB" -lt 200 ] && [ "$P95_MS" -lt 500 ]; then
    echo "RESULT=PASS"
else
    echo "RESULT=FAIL"
    exit 1
fi
