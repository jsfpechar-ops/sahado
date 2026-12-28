#!/usr/bin/env bash
# Brief 06 / F14 benchmark: starts a private copy of the register on a free loopback
# port, measures idle RSS and checkout (POST /api/sale) p95 latency, prints results.
# Targets (weak VM 2 vCPU / 8 GB): idle RSS < 200 MB, checkout p95 < 500 ms.
# Isolation: everything lives in a temporary directory (binary, config, certs, database).
# EET points at a closed loopback port and auto-update/cloud are off, so the shop's
# config, database and external services are never touched.
# usage: ./deploy/bench.sh   (BENCH_N=<sales>, default 30; POS_BIN=<prebuilt binary> skips the build)
set -euo pipefail

cd "$(dirname "$0")/.."

N="${BENCH_N:-30}"
case "$N" in
    ''|*[!0-9]*) echo "RESULT=FAIL (BENCH_N must be a whole number)"; exit 1 ;;
esac
if [ "$N" -lt 1 ]; then
    echo "RESULT=FAIL (BENCH_N must be at least 1)"
    exit 1
fi

if [ -n "${POS_BIN:-}" ]; then
    SRC="$POS_BIN"
else
    cargo build --release -p pos
    SRC="${CARGO_TARGET_DIR:-target}/release/pos"
    if [ -f "$SRC.exe" ]; then SRC="$SRC.exe"; fi
fi
if [ ! -f "$SRC" ]; then
    echo "RESULT=FAIL (binary not found: $SRC)"
    exit 1
fi

WORK="$(mktemp -d)"
PID=""
STUB_PID=""
cleanup() {
    if [ -n "$PID" ]; then
        kill "$PID" 2>/dev/null || true
        wait "$PID" 2>/dev/null || true
    fi
    if [ -n "$STUB_PID" ]; then
        kill "$STUB_PID" 2>/dev/null || true
        wait "$STUB_PID" 2>/dev/null || true
    fi
    rm -rf "$WORK" 2>/dev/null || true
}
trap cleanup EXIT

# A port nobody listens on right now (curl exit 7 = connection refused).
free_port() {
    local p rc
    for _ in $(seq 1 100); do
        p=$(( 49152 + RANDOM % 16000 ))
        rc=0
        curl -s -o /dev/null --max-time 1 "http://127.0.0.1:$p/" || rc=$?
        if [ "$rc" -eq 7 ]; then
            echo "$p"
            return 0
        fi
    done
    return 1
}
PORT="$(free_port)"
EET_PORT="$(free_port)"
if [ "$PORT" = "$EET_PORT" ]; then
    echo "RESULT=FAIL (could not pick two free loopback ports)"
    exit 1
fi

# Answer immediately on EET_PORT so checkout timing measures the register rather than
# Windows' ~2 s TCP SYN retry on a closed loopback port.
if command -v node >/dev/null 2>&1; then
    node -e "const h=require('http');h.createServer((q,s)=>{q.resume();s.writeHead(503);s.end();}).listen($EET_PORT,'127.0.0.1');" &
    STUB_PID=$!
elif command -v python3 >/dev/null 2>&1; then
    python3 -c "import http.server;
class H(http.server.BaseHTTPRequestHandler):
 def do_POST(self): self.rfile.read(int(self.headers.get('Content-Length',0))); self.send_response(503); self.end_headers()
 def log_message(self,*a): pass
http.server.HTTPServer(('127.0.0.1',$EET_PORT),H).serve_forever()" &
    STUB_PID=$!
fi

EXE_NAME="$(basename "$SRC")"
cp "$SRC" "$WORK/$EXE_NAME"
cp -r pos-app/certs "$WORK/certs"
sed \
    -e "s|^port = .*|port = $PORT|" \
    -e "s|^playground_url = .*|playground_url = \"http://127.0.0.1:$EET_PORT/eet\"|" \
    -e "s|^production_url = .*|production_url = \"http://127.0.0.1:$EET_PORT/eet\"|" \
    -e "s|^auto_update = .*|auto_update = false|" \
    pos-app/config.toml > "$WORK/config.toml"
for expect in "port = $PORT" "playground_url = \"http://127.0.0.1:$EET_PORT/eet\"" "auto_update = false"; do
    if ! grep -qxF "$expect" "$WORK/config.toml"; then
        echo "RESULT=FAIL (test config is missing: $expect)"
        exit 1
    fi
done

"$WORK/$EXE_NAME" > "$WORK/pos.log" 2>&1 &
PID=$!

UP=0
for _ in $(seq 1 60); do
    if ! kill -0 "$PID" 2>/dev/null; then break; fi
    CODE=$(curl -s -o /dev/null -w '%{http_code}' --max-redirs 0 "http://127.0.0.1:$PORT/api/ready" || true)
    if [ "$CODE" = "200" ]; then UP=1; break; fi
    sleep 0.5
done
if [ "$UP" != "1" ]; then
    echo "RESULT=FAIL (server did not start on 127.0.0.1:$PORT)"
    tail -n 20 "$WORK/pos.log" >&2 || true
    exit 1
fi
sleep 2   # let boot settle before measuring idle RSS

read_rss_kb() {
    local pid="$1"
    local kb=""
    kb=$(ps -o rss= -p "$pid" 2>/dev/null | tr -d '[:space:]') || true
    if [ -n "$kb" ]; then
        echo "$kb"
        return 0
    fi
    if [ -r "/proc/$pid/winpid" ] && command -v powershell.exe >/dev/null 2>&1; then
        local winpid
        winpid="$(tr -d '[:space:]' < "/proc/$pid/winpid")"
        powershell.exe -NoProfile -NonInteractive -Command \
            "[int]((Get-Process -Id $winpid -ErrorAction Stop).WorkingSet64 / 1024)" 2>/dev/null | tr -d '\r[:space:]'
        return 0
    fi
    return 1
}

RSS_KB="$(read_rss_kb "$PID" || true)"
case "$RSS_KB" in
    ''|*[!0-9]*) echo "RESULT=FAIL (could not read memory use of pid $PID)"; exit 1 ;;
esac
RSS_MB=$(( RSS_KB / 1024 ))

TIMES="$WORK/times.txt"
: > "$TIMES"
OK=0
for i in $(seq 1 "$N"); do
    BODY="{\"items\":[{\"position\":1,\"price_czk\":\"100\"}],\"payment_method\":\"cash\",\"checkout_id\":\"bench-$$-$i\"}"
    LINE=$(curl -sS --max-redirs 0 -o "$WORK/sale.json" -w '%{http_code} %{time_total}' \
        -X POST -H 'Content-Type: application/json' -H 'X-Requested-With: pos-ui' \
        -d "$BODY" "http://127.0.0.1:$PORT/api/sale") \
        || { echo "RESULT=FAIL (sale request did not complete)"; exit 1; }
    read -r HTTP_CODE SECS <<< "$LINE"
    if [ "$HTTP_CODE" != "200" ]; then
        echo "RESULT=FAIL (sale answered HTTP $HTTP_CODE, expected 200)"
        exit 1
    fi
    SALE="$(cat "$WORK/sale.json")"
    RECEIPT_NO=""
    if [[ $SALE =~ \"receipt_no\"[[:space:]]*:[[:space:]]*([0-9]+) ]]; then
        RECEIPT_NO="${BASH_REMATCH[1]}"
    fi
    if [[ ! $SALE =~ \"ok\"[[:space:]]*:[[:space:]]*true ]] || [ -z "$RECEIPT_NO" ] || [ "$RECEIPT_NO" -lt 1 ]; then
        echo "RESULT=FAIL (sale response has no receipt: $SALE)"
        exit 1
    fi
    # time_total is seconds (float) -> milliseconds, integer
    echo "$SECS" | awk '{ printf "%d\n", $1 * 1000 }' >> "$TIMES"
    OK=$((OK + 1))
done

# p95 = ceil(0.95 * n)-th smallest value
P95_MS=$(sort -n "$TIMES" | awk -v n="$N" 'NR == int(0.95 * n + 0.999) { print; exit }')

echo "SALES_OK=$OK"
echo "RSS_MB=$RSS_MB"
echo "P95_MS=$P95_MS"
if [ "$RSS_MB" -lt 200 ] && [ "$P95_MS" -lt 500 ]; then
    echo "RESULT=PASS"
else
    echo "RESULT=FAIL"
    exit 1
fi
