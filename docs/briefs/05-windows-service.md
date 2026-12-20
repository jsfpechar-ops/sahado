# Brief 05 — Windows Service mode + install scripts

Depends on: brief 01 (logging goes through ops where sensible). Follow literally.

## Goal

On the shop PC the app runs as a Windows Service: starts at boot, restarts if
it crashes. No new crates (pure Rust rule) — use `sc.exe` from PowerShell.

## Files

- `pos-app/src/main.rs` — parse `--service` flag; when present, log to file.
- NEW `deploy/install.ps1`, NEW `deploy/uninstall.ps1`, NEW `deploy/README.md`.

## Exact behavior

### Argument parsing in `main()` (before anything else)

```rust
let service_mode = std::env::args().any(|a| a == "--service");
```

### Logging

- Default (console): keep the current `tracing_subscriber::fmt()` to stdout.
- `--service`: initialize tracing with a **file writer** at
  `<log_dir>/pos.log` where `log_dir = cfg.paths.log_dir` under data_dir —
  BUT config loads after logging init today. Simplest correct order: read the
  log dir cheaply first via `Config::load_with_overrides()` (already the
  first step), then init tracing with a file appender into
  `{data_dir}/{log_dir}/pos.log`. Create dirs first.
- Rotation WITHOUT new crates: hand-roll a tiny size-capped writer —
  implement `std::io::Write` for a struct `RotatingWriter { path, max_bytes: 2MB, keep: 5 }`
  in a new small module `src/logfile.rs`; on write, if current file exceeds
  max_bytes, rename pos.log → pos.1.log (shifting .1→.2 etc., deleting beyond
  .5) and reopen pos.log. Unit-test rotation with a temp dir and small
  max_bytes.
- tracing setup: `tracing_subscriber::fmt().with_writer(move || file_writer.clone())`
  — if lifetime issues arise, use `tracing_subscriber::fmt::writer::MakeWriter`;
  do NOT pull in `tracing-appender` (new crate). If `MakeWriter` fights you,
  acceptable fallback: in service mode, stdout is redirected by the service to
  `pos.log` via `sc.exe` — but rotation then can't happen; prefer the
  hand-rolled writer. Keep it simple and tested.
- Also keep `RUST_LOG`/EnvFilter behavior unchanged.

### Service install (`deploy/install.ps1`)

Run as Administrator from `C:\POS`:

```powershell
$exe = "C:\POS\pos.exe"
sc.exe create POS binPath= "\"$exe\" --service" start= auto obj= "NT AUTHORITY\LocalService"
sc.exe failure POS actions= "restart/60000/restart/60000/restart/60000" reset= 86400
sc.exe start POS
sc.exe query POS
```

- `deploy/uninstall.ps1`: `sc.exe stop POS`, `sc.exe delete POS`.
- `deploy/README.md`: 5-line Czech+English instructions for the handoff:
  copy folder → run install.ps1 as admin → open http://127.0.0.1:8080.
- Service runs with working directory `C:\POS` (sc.exe sets this from
  binPath location — verify; if not, add `sc.exe config POS ... ` note or a
  wrapper). The app resolves config/db relative to the EXE dir (see
  `Config::load` exe_dir fallback), so it works.

## Do NOT

- No new dependencies (no `windows-service` crate). sc.exe only.
- Do not change console (non-service) behavior — dev on macOS must be
  unchanged: `cargo run -p pos` still logs to stdout.
- Do not touch sales/EET code.

## Tests

- `logfile.rs` rotation unit test (temp dir, max_bytes=100, write 250 bytes,
  assert pos.log ≤ 100 bytes and pos.1.log exists; write more, assert
  pos.2.log appears and only `keep` files remain).
- `cargo test -p pos` green.
- Cross-build still compiles: `cargo xwin build --release --target x86_64-pc-windows-msvc`.

## Acceptance

- `cargo run -p pos -- --service` on macOS writes `logs/pos.log` with rotation
  working (run briefly, check file exists and rotates with tiny max via env
  override for the test, e.g. `POS_LOG_MAX_BYTES`).
- install.ps1/uninstall.ps1 are syntactically valid PowerShell (check with
  `pwsh -NoProfile -Command { .\deploy\install.ps1 }` dry-run is NOT possible
  without admin — at minimum parse-check with
  `pwsh -NoProfile -File` on a stub, or `powershell -Command "Get-Command -Syntax"`;
  document that real install happens on the shop PC).
