# Brief 02 — /admin "mini-Grafana": ops health, error codes, log viewer

Depends on: brief 01.

## Goal

A non-technical user (or you, remotely) opens `/admin` and sees in one card
whether the machine is healthy — green/amber/red — plus recent error codes and
a filterable log. No Grafana, no external tool: just the existing admin page.

## Changes

All in `pos-app/src/web/static/admin.html` + three endpoints (01 already adds
`/api/admin/ops` and `/api/admin/ops/events`; add if missing).

### New card, placed at the TOP of the admin page (most important thing first)

`<div class="card" id="ops-card">` containing:

1. **Health banner**: big colored dot + text `Zdraví systému: OK / VAROVÁNÍ / CHYBA`
   (green/amber/red), from `/api/admin/ops` → `health`. Also show app version,
   mode (playground/production), uptime.
2. **Subsystem status grid**: one row per `ops_status` key (eet_signer,
   eet_pending/retry/waiting counts, last_backup, last_health, last_sales_push,
   last_update_check, last_mail) with level-colored text: `OK`, `VAROVÁNÍ (code)`,
   `CHYBA (code)` + relative time ("před 5 min").
3. **Error-code counts (24 h)**: small table `code × count` computed from
   `/api/admin/ops/events?limit=2000` client-side, only level=error, events
   with ts within last 24 h. Sorted desc.
4. **Log viewer**: `<pre>`/scrollable `<div>` (max-height ~300px, monospace)
   showing the last 200 events newest-first:
   `ts level [CODE] subsystem — message`. A `<select>` filter populated with the
   codes present + "vše". Auto-refreshes with the existing 10 s `refresh()`.

### Styling

Reuse `/style.css` classes; add a few small classes (`.ok`, `.warn`, `.err`,
`.ops-log`) to `style.css`. Keep it plain and readable — the users are
non-technical; color + short Czech words, not jargon.

### Banner on cashier page too

If `health != "ok"`, the existing top banner on `/` (currently playground-only)
should also show a short non-blocking warning with a link to `/admin`
("Systém potřebuje pozornost — Admin"). Never block checkout.

## Constraints

- Keep all assets embedded (`include_str!`) — single binary rule.
- Czech UI text only.
- The card must render fine with zero events (fresh install): show "OK — žádné události".
- Do not add JS libraries. Vanilla JS like the rest of admin.html.

## Tests / acceptance

- `cargo test -p pos` still green (no Rust logic changes required, but run it).
- Manual: with playground running, open `/admin`, verify the card shows health
  OK and the log lists boot events; then break cloud (bad worker_url) and
  confirm `CLOUD_HEALTH_FAIL` appears within ~30 s and health flips to CHYBA.
