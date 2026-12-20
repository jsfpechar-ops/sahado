# Brief 04 — First-run bootstrap wizard `/setup`

Depends on: brief 01. Read `docs/AGENTIC_OPS.md` ("four one-time secrets").
Follow literally.

## Goal

A brand-new shop PC shows a single `/setup` page on first open. The user (with
you, once) fills in the **four one-time secrets** and shop identity; the app
writes them to `settings_overrides.json` and from then on runs unattended.
No config.toml editing, no command line.

The four secrets: (1) EET `.p12` + password, (2) SMTP credentials, (3) backup
passphrase, (4) shop identity (název, adresa, IČO, DIČ, provozovatel, číslo
provozovny). Mode (playground/production) is also chosen here.

## Files

- NEW `pos-app/src/web/static/setup.html` — embedded like the others.
- `pos-app/src/web/mod.rs` — add routes + handlers + redirect logic.
- `pos-app/src/web/static/index.html` — optional: if setup incomplete, the
  cashier page shows a full-screen notice linking to `/setup` (checkout still
  works in playground; in production without cert the EET outbox waits —
  that is fine, but the notice must be visible). Keep it minimal.

## Exact behavior

### `GET /api/setup/status`

Returns which pieces are configured, WITHOUT leaking secrets:

```json
{
  "complete": false,
  "mode": "playground",
  "shop_identity_ok": true,        // IČO+DIČ valid per validate_shop_identity
  "eet_cert_ok": false,            // signer loaded OR cert file present+password set
  "mail_ok": false,                // mail.enabled && smtp_user && password && recipient
  "cloud_ok": false,               // cloud.enabled && worker_url && device_key && backup_passphrase
  "cloud_ever_configured": false   // cloud section has any values at all
}
```

`complete` = shop_identity_ok && eet_cert_ok && (mail_ok || cloud not
required) — pragmatically: `shop_identity_ok && eet_cert_ok && mail_ok` in
production; in playground mail_ok may use test_recipient_email. Compute it
sensibly; document the rule in a comment.

### `GET /setup`

- If `complete == true` → redirect to `/` (302).
- Else serve `setup.html` (a single-page form, Czech, plain styling reusing
  `/style.css`; NO JS libraries; a tiny inline `<script>` like admin.html).

### Form fields (one page, sections in order)

1. Režim: select playground/production (default = current mode).
2. Provozovatel: název, adresa, IČO, DIČ, provozovatel (jméno), číslo
   provozovny → POSTs to existing `/api/admin/shop` (reuse!). Validate via
   existing `validate_shop_identity` (already used there).
3. EET certifikát: file input `.p12` + heslo → POST multipart to existing
   `/api/admin/cert` (reuse!). Also EIČ/jednotka/zařízení fields → existing
   `/api/admin/settings`.
4. E-mail účetní: enabled checkbox, smtp_user, heslo pro aplikace,
   accountant_email, test_recipient_email, report_period select → existing
   `/api/admin/mailset`. Button "Otestovat odeslání" → `/api/admin/mail/test`.
5. Cloud: enabled, worker_url, device_id, device_key, backup_passphrase →
   existing `/api/admin/cloudset`.
6. Big button **"Dokončit nastavení"**: calls `GET /api/setup/status`; if
   complete → location.href = "/"; else shows which sections are still
   missing (red text) and stays.

Reuse the existing POST endpoints — do NOT create parallel ones. The wizard is
a thin page over them. After each section save, re-fetch `/api/setup/status` and
update a checklist at the top of the page (✓/✗ per section).

### Middleware-style redirect

In `web::router`, wrap the cashier routes: if `GET /` and setup incomplete and
mode == production → still serve `/` (checkout must work) but the page shows
the notice (see index.html note above). `/setup` and all `/api/*` are always
reachable. Simplest implementation: no axum middleware; just the conditional
in the `index()` handler returning a small HTML notice page with a link, OR
serve index normally — choose the notice page only in production mode when
incomplete; playground always serves the cashier (dev convenience).

## Do NOT

- Do not store secrets anywhere except `settings_overrides.json` (existing
  mechanism) and env vars. Never log secrets. `/api/setup/status` must never
  return password/passphrase values — only `*_ok` booleans.
- Do not change the existing admin endpoints' behavior.
- Do not add JS frameworks. Do not add new crates.
- Czech text only.

## Tests

- `api_setup_status` logic: factor the "which secrets are set" computation
  into a pure function `setup_completeness(cfg: &Config, signer_loaded: bool) -> Value`
  in `web/mod.rs` (or `ops.rs`) and unit-test: empty config → complete=false;
  playground with test_recipient + valid identity + cert password set →
  expected flags true.
- `cargo test -p pos` green.

## Acceptance

- Fresh data dir (delete settings_overrides.json in a scratch copy): open
  `/setup` in playground → wizard shows; fill shop + cert password; press
  Dokončit → redirected to `/`; `settings_overrides.json` exists; `/admin`
  loads.
- `curl localhost:8080/api/setup/status` never contains a secret value.
