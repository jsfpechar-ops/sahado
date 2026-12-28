> Backups no longer use a passphrase; the passages about it below are historical.

# Agentic ops — "set up once, then it just works"

Design doc for making the POS appliance self-sustaining for non-technical users.
Status: **agreed direction, not yet implemented** (except where marked *already built*).

## Prime directive

The app automates **operations**, never decisions that are legally or financially
binding. It may retry, back up, update and report on its own. It must never
auto-refund, auto-void EET receipts, or change VAT rates / shop identity without
a human in `/admin`.

## Simplicity budget (the constraint that wins every argument)

- **Single binary, no external agent.** Everything runs as tokio tasks inside
  `pos.exe`. No Python sidecar, no watchdog process, no extra installer.
- **No new dependencies** unless they remove more code than they add.
- **One config surface:** `/admin` forms → `settings_overrides.json`. Users and
  admins never edit `config.toml` by hand.
- **Maintenance target: at most one deliberate touch per year** (see Yearly
  checklist below). If a feature needs more than that, it doesn't ship.

## What cannot be automated — the four one-time secrets

No agent can invent these; they are legal/cryptographic credentials owned by the
provozovatel. Entered once in the bootstrap wizard, stored in
`settings_overrides.json` / env vars, never in `config.toml` committed to git.

1. EET certificate (`.p12`) + password — issued by Finanční správa.
2. SMTP credentials for the accountant e-mail (Seznam "heslo pro aplikace").
3. Backup passphrase — the zero-knowledge key for encrypted offsite backups.
4. Shop identity (název, IČO, DIČ, provozovna, adresa).

## What the app does by itself

### Already built (verified in code)

- `src/main.rs:192-194` — three background loops spawned at boot:
  - `eet::worker::run_outbox_worker` — EET outbox retry (sales signed locally,
    sent with backoff; checkout never blocks on the cloud).
  - `mailer::run_mail_scheduler` — monthly/quarterly accountant reports; periods
    with no sales are skipped, never mailed.
  - `cloud::run_cloud_loop` — scheduled encrypted backups (AES-256-GCM,
    Argon2id key from passphrase), health ping, sales summary push.
- `src/updater.rs` — release check, download, **sha256 verify before swap**,
  old binary kept as `pos.exe.old`, one-click rollback. `auto_update` stays
  `false`; updates are applied on explicit action or maintenance window.
- Boot self-check of configured VAT rates against golden values (rejects sales
  with unlisted rates).

### New work (this doc's scope)

1. **Bootstrap wizard** (`/setup`, shown only when `settings_overrides.json`
   is missing/incomplete): mode → EET cert upload + password → SMTP → backup
   passphrase → shop identity. Five minutes, one sitting. On completion the
   wizard writes overrides and the app is fully provisioned.
2. **Consolidated ops loop** (`src/ops.rs`): fold the three existing loops into
   one scheduler with a single status table (`ops_status` in SQLite, surfaced as
   a banner in `/admin`). Boot self-check extended: EET cert expiry warning,
   free disk space, DB integrity check. Failures surface as admin banners, not
   crashes.
3. **Windows Service mode** (`pos.exe --service`): service wrapper so the OS
   restarts the process if it dies. SQLite WAL recovery is already automatic.
   Install script: one `.ps1` run as admin, part of the handoff folder.
4. **Maintenance-window updates**: ops loop checks for releases, downloads and
   verifies them in the background, applies only between 03:00–05:00 local
   (never on a restart during the day). `/admin` shows "update ready, applies tonight".
   Mid-day behavior unchanged: never swap the binary while trading.
5. **Remote visibility for the operator (you)**: cloud sidecar dashboard —
   health pings, last backup, EET outbox depth, update status. The shop PC
   remains the source of truth for checkout; the cloud sees only summaries and
   ciphertext.

### Coding rule (all briefs)

- Never hold the `state.db` mutex across an `.await`: every `s.db.lock()`
  block is a short synchronous section, so background loops can never block
  checkout.

## Verifiability (how we know it works)

- Each ops-loop concern gets a unit/integration test alongside the existing 28
  (`cargo test -p pos`): outbox retry backoff, report skipping, backup
  encrypt/decrypt round-trip, updater sha256 rejection, maintenance-window
  gating (inject a clock).
- Playground drill before every shop deployment: test sale must return POK,
  backup → wipe → restore must round-trip, rollback must restore `.exe.old`.
- The `/admin` banner is the single "is it healthy?" surface — if it's green,
  nothing needs a human.

## Yearly checklist (the only expected maintenance)

1. **Rollback drill** on the dev machine: apply update → roll back → confirm.
2. **EET certificate** — renews itself about 3 weeks before it expires
   (`src/eet/renewal.rs`). Check in `/admin` that "Automatická obnova certifikátu
   EET" is OK. Only if the register warns 14 days before the end: upload a new
   `.p12` in `/admin` by hand.
3. **Review ops status + logs** once, confirm backups are landing in R2.

Anything requiring attention more often than this is a design failure, not a
maintenance task.

## Explicitly out of scope

- Auto-refund / auto-void of EET receipts.
- Changing VAT rates or shop identity without a human in `/admin`.
- Mid-day binary swaps (`auto_update` stays `false`).
- Any agent behavior that improvises beyond the ops list above.
