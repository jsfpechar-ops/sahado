# Executor briefs — agentic ops + diagnostics + weak-hardware profile

Hand these to an executor agent one at a time, in order. Each brief is
self-contained: it names the files to touch, the acceptance tests, and the
hard rules. Design rationale lives in `docs/AGENTIC_OPS.md` — read it first.

**Executor note:** these briefs are written for a weaker model. Follow them
literally — do not improvise, redesign, or "improve" beyond what is written.
If something is unclear or contradicts the code, STOP and report the conflict
instead of guessing. Every brief has a "Do NOT" list; violating it is a bug.

## Global hard rules (apply to EVERY brief — violations are regressions)

1. **Checkout never touches the cloud.** Sales/VAT/printing/EET signing run
   locally; cloud traffic only in background tasks.
2. **Single portable binary.** All web assets stay embedded via
   `include_str!`. The app keeps running fully offline.
3. **Pure Rust only** — the Windows build is `cargo xwin build --release
   --target x86_64-pc-windows-msvc` and must keep working with NO native C
   deps (no OpenSSL, no new system libraries). Prefer no new crates at all;
   if a crate is unavoidable it must be pure-Rust and small.
4. **Users never edit `config.toml`.** Runtime settings go through `/admin`
   forms → `settings_overrides.json` (precedence: TOML < env < overrides).
5. **UI text is Czech**, matching the existing admin/cashier pages.
6. **`cloud.auto_update` stays `false`.** The binary is never swapped mid-day;
   updates apply only in the maintenance window (brief 03) or on explicit
   `/admin` action + restart. sha256 verify before any swap; `.exe.old`
   rollback stays one click.
7. **The app automates operations, never legally/financially binding
   decisions** (no auto-refund, no auto-void, no VAT/identity changes
   without a human in `/admin`).
8. **Weak-hardware target:** the shop PC is ~8 GB RAM, weak/slow Intel. Keep
   idle RSS low, poll intervals relaxed, DB page cache bounded. See brief 06.
9. **Verify before done:** `cargo test -p pos` green (add tests for new
   behavior), `cargo run -p pos` serves 127.0.0.1:8080, and the Windows
   cross-build still compiles.

## Briefs

| # | Brief | Depends on |
|---|-------|-----------|
| 01 | [01-diagnostics-error-codes.md](01-diagnostics-error-codes.md) — error-code taxonomy, `ops_events`/`ops_status` store, `ops::record()` helper wired into all background loops | — |
| 02 | [02-admin-ops-dashboard.md](02-admin-ops-dashboard.md) — mini-Grafana card in `/admin`: health, error-code counts, filterable log | 01 |
| 03 | [03-ops-loop-maintenance-window.md](03-ops-loop-maintenance-window.md) — consolidated ops loop, boot self-checks, update download+apply only 03:00–05:00 | 01 |
| 04 | [04-bootstrap-wizard.md](04-bootstrap-wizard.md) — `/setup` first-run wizard for the four one-time secrets | 01 |
| 05 | [05-windows-service.md](05-windows-service.md) — `pos.exe --service` file logging + `install.ps1`/`uninstall.ps1` | 01 |
| 06 | [06-weak-hardware-profile.md](06-weak-hardware-profile.md) — low-spec runtime profile + benchmark script | 01 |
| 07 | [07-cto-bugfix-hardening.md](07-cto-bugfix-hardening.md) — Master CTO post-audit remediation (51 verified bugs in 4 Waves) + [07-executor-prompts.md](07-executor-prompts.md) | 01–06 |
| 08 | [08-audit-fixes/](08-audit-fixes/README.md) — one brief per finding of the December 2026 audit (25 briefs, strict order) | 01–07 |

## Definition of done for the whole pack

- All six briefs implemented, `cargo test -p pos` green including new tests.
- `cargo xwin build --release --target x86_64-pc-windows-msvc` compiles.
- Playground drill: test sale returns POK; backup→restore round-trips;
  rollback restores `.exe.old`; `/admin` ops card shows green health.
- Idle RSS and checkout latency meet the targets in brief 06.
