# Brief 06 — Weak-hardware profile (8 GB RAM, slow/weak Intel shop PC)

Depends on: brief 01. The shop PC is ~8 GB RAM with a weak, slow Intel CPU.
Goal: the app stays snappy at checkout and idle RSS stays low. Follow literally.

## Targets (acceptance)

Measured on a weak VM (2 vCPU / 8 GB) running playground:

- Idle RSS < **200 MB** (measure: `ps -o rss= -p <pid>` / Task Manager).
- Checkout (`POST /api/sale`) p95 latency < **500 ms**.
- Binary size stays ~< 15 MB.
- `cargo test -p pos` green.

## Changes

### 1. Release profile — `pos-app/Cargo.toml`

Add to `[profile.release]`:

```toml
strip = true        # strip symbols — smaller binary, same speed
panic = "abort"     # smaller binary; panics abort — acceptable: service restarts (brief 05)
```

Keep `opt-level = 2`, `lto = true`, `codegen-units = 1` as-is.
Do NOT add `debug = true`.

### 2. Low-spec runtime switch

Add env var `POS_LOWSPEC=1` (document in config.toml comments). When set:

- Tokio runtime: build manually instead of `#[tokio::main]`:
  ```rust
  let lowspec = std::env::var("POS_LOWSPEC").is_ok();
  let rt = tokio::runtime::Builder::new_multi_thread()
      .worker_threads(if lowspec { 2 } else { num_cpus-ish default })
      .enable_all()
      .build().unwrap();
  rt.block_on(async_main(lowspec));
  ```
  Refactor current `main()` body into `async fn async_main(lowspec: bool)`.
  (tokio "full" features already include rt-multi-thread.)
- SQLite pragmas in `db::open`, when lowspec:
  `PRAGMA cache_size = -8000;` (≈8 MB page cache cap), keep
  `synchronous=FULL` (crash safety wins; measure first — if checkout p95
  target fails BECAUSE of FULL on slow disk, switch lowspec to
  `synchronous=NORMAL` and note it in the brief review), and
  `PRAGMA wal_autocheckpoint = 256;` (smaller WAL checkpoints, less I/O spikiness).
- Poll intervals become configurable and default-relaxed under lowspec:
  - eet outbox worker: 5 s → 30 s (`eet/worker.rs`)
  - cloud loop tick: 30 s → 120 s (`cloud.rs`)
  - ops loop: brief 03's `check_interval_secs` (default 60) → 300 under lowspec
  - mail scheduler: hourly already — leave.
  Implement as a tiny helper `fn lowspec() -> bool` in `ops.rs` (or `config.rs`)
  reading the env var once via `std::sync::OnceLock`.
- reqwest client (`build_http_client` in main.rs): under lowspec add
  `.pool_max_idle_per_host(2)` and `.pool_idle_timeout(Some(10s))` — fewer
  idle sockets, less RAM.
- tracing: level stays `info`; in service mode the rotating file writer
  (brief 05) already avoids unbounded log growth.

### 3. Avoid holding the DB mutex across `.await`

Audit `web/mod.rs`: every `s.db.lock()` block must be a short synchronous
section — the existing code already follows this; keep it that way in all new
code (briefs 01–05). State this as a rule in `docs/AGENTIC_OPS.md` if not
present.

### 4. Benchmark script — NEW `deploy/bench.sh` (bash, macOS/Linux)

```bash
#!/usr/bin/env bash
# starts playground pos, measures idle RSS and checkout p95, prints PASS/FAIL vs targets
# usage: ./deploy/bench.sh   (expects cargo on PATH)
set -euo pipefail
cargo build --release -p pos
./target/release/pos & PID=$!
sleep 3
RSS_KB=$(ps -o rss= -p $PID)
# 30 sales of one 100 Kč item, measure ms each
... curl loop POST /api/sale with JSON body {"items":[{"position":1,"price_czk":"100"}],"payment_method":"cash"}
# compute p95 with sort -n | awk
kill $PID
# print RSS_MB and P95_MS, PASS if RSS<200MB and p95<500ms
```

Make it print machine-readable lines: `RSS_MB=..`, `P95_MS=..`, `RESULT=PASS|FAIL`.

## Do NOT

- Do not add heavy crates (no jemalloc, no mimalloc — not portable to xwin).
- Do not reduce `synchronous` below NORMAL anywhere.
- Do not cache whole DB in memory; backups already stream via rusqlite Backup API.
- Do not change VAT/EET/sale logic.
- Do not break the Windows cross-build (`cargo xwin ...` must still compile).

## Tests / acceptance

- `cargo test -p pos` green.
- `POS_LOWSPEC=1 cargo run -p pos` boots, serves, sale works.
- `./deploy/bench.sh` prints `RESULT=PASS` on this dev machine (dev machine is
  faster, so targets should pass easily; the real check is the weak VM).
- `cargo xwin build --release --target x86_64-pc-windows-msvc` compiles with
  `strip = true` + `panic = "abort"`.
