#!/usr/bin/env bash
# One-command Cloudflare setup & deploy for cloud-helper (pos-helper).
#
# Run ONCE on YOUR laptop under YOUR Cloudflare account. One single Worker
# handles all shops (zizkov-01, shop-02, ...) on the $0 free tier — shopkeepers
# never create a Cloudflare account or run any commands.
#
# Re-running updates the schema & Worker code WITHOUT rotating existing
# DEVICE_KEY / DASHBOARD_KEY (pass `--rotate-secrets` only if you intentionally
# want to replace keys on every shop).

set -euo pipefail
cd "$(dirname "$0")"

ROTATE_SECRETS=0
if [[ "${1:-}" == "--rotate-secrets" ]]; then
  ROTATE_SECRETS=1
fi

command -v node >/dev/null 2>&1 || { echo "Error: node is required (install Node.js 18+)." >&2; exit 1; }
command -v npm  >/dev/null 2>&1 || { echo "Error: npm is required." >&2; exit 1; }

if [[ ! -x node_modules/.bin/wrangler ]]; then
  echo "==> Installing wrangler..."
  npm install --no-fund --no-audit
fi

WRANGLER="./node_modules/.bin/wrangler"

echo "==> Checking Cloudflare login..."
if ! WHO="$("$WRANGLER" whoami 2>&1)" || grep -qi "not authenticated" <<<"$WHO"; then
  echo "    Opening browser for one-time Cloudflare login..."
  "$WRANGLER" login
fi

echo "==> Ensuring D1 database 'pos-helper-db' exists..."
DB_ID="$("$WRANGLER" d1 list --json 2>/dev/null | node -e '
  const raw = require("fs").readFileSync(0, "utf8");
  try {
    const arr = JSON.parse(raw);
    const hit = arr.find((d) => d.name === "pos-helper-db");
    if (hit && hit.uuid) process.stdout.write(hit.uuid);
  } catch (_) {}
')"

if [[ -z "$DB_ID" ]]; then
  "$WRANGLER" d1 create pos-helper-db
  DB_ID="$("$WRANGLER" d1 list --json | node -e '
    const arr = JSON.parse(require("fs").readFileSync(0, "utf8"));
    const hit = arr.find((d) => d.name === "pos-helper-db");
    if (!hit || !hit.uuid) process.exit(1);
    process.stdout.write(hit.uuid);
  ')"
fi
echo "    database_id = $DB_ID"

echo "==> Updating database_id in wrangler.toml..."
node -e '
  const fs = require("fs");
  const id = process.argv[1];
  const src = fs.readFileSync("wrangler.toml", "utf8");
  const out = src.replace(/database_id\s*=\s*"[^"]*"/, `database_id = "${id}"`);
  if (!out.includes(`database_id = "${id}"`)) {
    console.error("Could not update database_id in wrangler.toml");
    process.exit(1);
  }
  fs.writeFileSync("wrangler.toml", out, "utf8");
' "$DB_ID"

echo "==> Applying D1 schema (schema.sql, idempotent)..."
"$WRANGLER" d1 execute pos-helper-db --remote --yes --file=schema.sql

run_migration() {
  local file="$1"
  echo "==> Applying migration $file..."
  local out
  if ! out="$("$WRANGLER" d1 execute pos-helper-db --remote --yes --file="$file" 2>&1)"; then
    if echo "$out" | grep -qiE "duplicate column|already exists"; then
      echo "    already applied; continuing."
    else
      echo "$out" >&2
      echo "Error: migration $file failed!" >&2
      exit 1
    fi
  fi
}

run_migration "migrations/0002_chunked_backups.sql"
run_migration "migrations/0003_alerts_notified_and_mail_quota.sql"

for BUCKET in $(grep -Eo '^bucket_name = "[^"]+"' wrangler.toml | cut -d'"' -f2); do
  echo "==> Ensuring R2 bucket '$BUCKET' exists..."
  if ! R2_OUT="$("$WRANGLER" r2 bucket create "$BUCKET" 2>&1)"; then
    if echo "$R2_OUT" | grep -qi "already exists"; then
      echo "    R2 bucket '$BUCKET' already exists."
    else
      echo "$R2_OUT" >&2
      echo "" >&2
      echo "Tip: if R2 is not enabled on your Cloudflare account yet, open" >&2
      echo "https://dash.cloudflare.com -> R2 Object Storage -> enable free tier once," >&2
      echo "then re-run ./setup.sh" >&2
      exit 1
    fi
  fi
done

DEVICE_KEY=""
DASHBOARD_KEY=""
EXISTING_SECRETS="$("$WRANGLER" secret list --format json 2>/dev/null || echo '[]')"
HAS_DEVICE_KEY=0
if echo "$EXISTING_SECRETS" | grep -q '"DEVICE_KEY"'; then
  HAS_DEVICE_KEY=1
fi
if [[ "$HAS_DEVICE_KEY" -eq 0 || "$ROTATE_SECRETS" -eq 1 ]]; then
  echo "==> Generating & uploading DEVICE_KEY and DASHBOARD_KEY..."
  DEVICE_KEY="$(node -e 'process.stdout.write(require("crypto").randomBytes(24).toString("base64url"))')"
  DASHBOARD_KEY="$(node -e 'process.stdout.write(require("crypto").randomBytes(18).toString("base64url"))')"
  printf '%s' "$DEVICE_KEY"    | "$WRANGLER" secret put DEVICE_KEY
  printf '%s' "$DASHBOARD_KEY" | "$WRANGLER" secret put DASHBOARD_KEY
else
  echo "==> Keeping existing DEVICE_KEY / DASHBOARD_KEY (pass --rotate-secrets to replace)."
fi

echo "==> Deploying pos-helper Worker..."
if ! DEPLOY_OUT="$("$WRANGLER" deploy 2>&1)"; then
  echo "$DEPLOY_OUT" >&2
  echo "" >&2
  echo "Tip: on a new account, open https://dash.cloudflare.com -> Workers & Pages once," >&2
  echo "then run this script again." >&2
  exit 1
fi
echo "$DEPLOY_OUT"

WORKER_URL="$(echo "$DEPLOY_OUT" | grep -Eo 'https://[A-Za-z0-9._-]+\.workers\.dev' | head -n 1 || true)"

echo ""
echo "========================================================================"
echo "  pos-helper deployed!"
echo "========================================================================"
echo "  Paste ONE pairing line into /admin -> Zálohy (or /setup) on each shop PC:"
echo ""
RESOLVED_URL="${WORKER_URL:-https://pos-helper.<your-subdomain>.workers.dev}"
echo "    Worker URL        : $RESOLVED_URL"
for N in 01 02 03 04 05; do
  if [[ -n "$DEVICE_KEY" ]]; then
    SHOP_KEY="$(MASTER_KEY="$DEVICE_KEY" node device-key.mjs "shop-$N")"
    echo "      shop-$N  :  ${RESOLVED_URL}|shop-$N|${SHOP_KEY}"
  else
    echo "      shop-$N  :  (unchanged)"
  fi
done
echo ""
echo "  Your remote logs & backup dashboard:"
echo "    URL               : ${WORKER_URL:-https://pos-helper.<your-subdomain>.workers.dev}"
echo "    Username          : admin (any username works)"
if [[ -n "$DASHBOARD_KEY" ]]; then
  echo "    Password          : $DASHBOARD_KEY"
  echo ""
  echo "    MASTER KEY        : $DEVICE_KEY   (never paste this into a shop PC)"
  echo ""
  echo "  SAVE THE MASTER KEY (DEVICE_KEY) AND DASHBOARD_KEY IN YOUR PASSWORD MANAGER NOW!"
  echo "  (They will not be shown again; re-run with ./setup.sh --keep-secrets"
  echo "   for future Worker updates without rotating keys.)"
fi
echo "========================================================================"
