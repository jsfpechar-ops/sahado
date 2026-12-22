# 05 · F06 (P1) — Damaged settings file silently switches the shop to test mode

## Problem

If `settings_overrides.json` is empty or broken (typical after a power cut), the error is ignored and the built-in test settings are used. The next save then erases all previous settings.

## Result

Settings are flushed to disk and stored twice. A broken first copy is replaced by the second one. If both are broken, selling is blocked with a clear message.

## Know this first

`.gitignore` is part of this brief on purpose: the second copy contains passwords and must never be committed.

## Before you start

- Brief 04 is finished and committed.
- `git status --short` prints nothing.

## Files

- `.gitignore`
- `pos-app/src/config.rs`
- `pos-app/src/main.rs`
- `pos-app/src/web/mod.rs`
- `pos-app/src/web/static/admin.html`
- `pos-app/src/web/static/app.js`

## Step 1 — make the 13 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F06
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F06 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 140 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

```bash
node --check pos-app/src/web/static/app.js
```

Expected: no output.

## Step 3 — try it

Start the app. It runs in test mode without a certificate, so nothing is sent anywhere. Its database, settings and backups are in `target/debug/`:

```bash
cargo run -p pos
```

Open <http://127.0.0.1:8080> in Chrome or Edge.

1. In `/admin` change the shop name and save. Two files must exist in `target/debug/`: `settings_overrides.json` and `settings_overrides.json.bak`.
2. Stop the app, empty the first file, start again → the shop name is still there.
3. Stop, empty **both** files, start → red banner "NEPRODÁVEJTE", a sale is refused.
4. Clean up: stop the app and delete both files.

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F06: Damaged settings file silently switches the shop to test mode"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `.gitignore`

FIND:

`````text
/target
pos-app/settings_overrides.json
settings_overrides.json
update_pending.json
pos-app/update_pending.json
*.db
`````

REPLACE WITH:

`````text
/target
pos-app/settings_overrides.json
settings_overrides.json*
update_pending.json
pos-app/update_pending.json
*.db
`````

#### Edit 2 — `pos-app/src/config.rs`

FIND:

`````text
    /// Skipped during deserialization so unit tests keep base_dir = ".".
    #[serde(skip, default = "default_base_dir")]
    pub base_dir: PathBuf,
}

fn default_base_dir() -> PathBuf {
`````

REPLACE WITH:

`````text
    /// Skipped during deserialization so unit tests keep base_dir = ".".
    #[serde(skip, default = "default_base_dir")]
    pub base_dir: PathBuf,
    /// Set when settings_overrides.json could not be read normally at boot.
    #[serde(skip)]
    pub settings_problem: Option<String>,
    /// True when BOTH copies of the saved settings are unreadable: selling is
    /// blocked, because the register would otherwise run with test defaults.
    #[serde(skip)]
    pub settings_lost: bool,
}

fn default_base_dir() -> PathBuf {
`````

#### Edit 3 — `pos-app/src/config.rs`

FIND:

`````text
    }

    pub fn apply_overrides_file(&mut self) {
        if let Ok(text) = std::fs::read_to_string(self.overrides_path()) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                apply_override_json(self, &v);
            }
        }
    }
`````

REPLACE WITH:

`````text
    }

    pub fn apply_overrides_file(&mut self) {
        let path = self.overrides_path();
        match read_saved_settings(&path) {
            SavedSettings::Missing => {}
            SavedSettings::Good(v) => apply_override_json(self, &v),
            SavedSettings::FromBackup(v) => {
                apply_override_json(self, &v);
                self.settings_problem = Some(format!(
                    "soubor nastavení {} byl poškozený — použita záložní kopie",
                    path.display()
                ));
            }
            SavedSettings::Damaged => {
                self.settings_lost = true;
                self.settings_problem = Some(format!(
                    "soubor nastavení {} i jeho záložní kopie jsou poškozené — prodej je zastaven",
                    path.display()
                ));
            }
        }
    }

    /// Value of a `server.*` boolean as SAVED on disk. It can differ from RAM,
    /// because mode/mock_hardware only take effect after a restart.
    pub fn saved_server_flag(&self, key: &str) -> Option<bool> {
        match read_saved_settings(&self.overrides_path()) {
            SavedSettings::Good(v) | SavedSettings::FromBackup(v) => v["server"][key].as_bool(),
            _ => None,
        }
    }
`````

#### Edit 4 — `pos-app/src/config.rs`

FIND:

`````text
    /// old mode until restart, so live state can never split-brain (C-2).
    pub fn save_overrides(&mut self, patch: &serde_json::Value) -> Result<(), ConfigError> {
        let p = self.overrides_path();
        let mut cur: serde_json::Value = std::fs::read_to_string(&p)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        let mut patch = patch.clone();
        strip_empty_secrets(&mut patch);
        merge_json(&mut cur, &patch);
`````

REPLACE WITH:

`````text
    /// old mode until restart, so live state can never split-brain (C-2).
    pub fn save_overrides(&mut self, patch: &serde_json::Value) -> Result<(), ConfigError> {
        let p = self.overrides_path();
        let mut cur: serde_json::Value = match read_saved_settings(&p) {
            SavedSettings::Good(v) | SavedSettings::FromBackup(v) => v,
            SavedSettings::Missing => serde_json::json!({}),
            SavedSettings::Damaged => {
                // Keep the damaged file for support before starting over.
                let _ = std::fs::copy(&p, p.with_extension("json.damaged"));
                serde_json::json!({})
            }
        };
        let mut patch = patch.clone();
        strip_empty_secrets(&mut patch);
        merge_json(&mut cur, &patch);
`````

#### Edit 5 — `pos-app/src/config.rs`

FIND:

`````text
        let mut candidate = self.clone();
        apply_override_json(&mut candidate, &cur);
        candidate.validate()?;
        // Atomic write: tmp file + rename, falling back to a direct write.
        let text = serde_json::to_string_pretty(&cur).unwrap_or_default();
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, &text).is_ok() && std::fs::rename(&tmp, &p).is_ok() {
            // written atomically
        } else {
            let _ = std::fs::remove_file(&tmp);
            std::fs::write(&p, &text)?;
        }
        // Apply to RAM, but preserve mode/hardware: those only take effect
        // after restart (the open DB and EET endpoint must not split-brain).
        let prev_mode = self.server.mode.clone();
`````

REPLACE WITH:

`````text
        let mut candidate = self.clone();
        apply_override_json(&mut candidate, &cur);
        candidate.validate()?;
        // Power-cut safe write: flush to disk BEFORE the rename, then keep an
        // identical second copy that boot falls back to.
        let text = serde_json::to_string_pretty(&cur).unwrap_or_default();
        write_file_durably(&p, text.as_bytes())?;
        write_file_durably(&settings_backup_path(&p), text.as_bytes())?;
        // Apply to RAM, but preserve mode/hardware: those only take effect
        // after restart (the open DB and EET endpoint must not split-brain).
        let prev_mode = self.server.mode.clone();
`````

#### Edit 6 — `pos-app/src/config.rs`

FIND:

`````text
    }
}

fn merge_json(base: &mut serde_json::Value, patch: &serde_json::Value) {
    if let (Some(b), Some(p)) = (base.as_object_mut(), patch.as_object()) {
        for (k, v) in p {
`````

REPLACE WITH:

`````text
    }
}

enum SavedSettings {
    Missing,
    Good(serde_json::Value),
    FromBackup(serde_json::Value),
    Damaged,
}

fn settings_backup_path(p: &std::path::Path) -> PathBuf {
    p.with_extension("json.bak")
}

fn read_saved_settings(p: &std::path::Path) -> SavedSettings {
    let parse = |path: &std::path::Path| -> Option<serde_json::Value> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}'))
            .ok()
            .filter(|v| v.is_object())
    };
    let bak = settings_backup_path(p);
    if let Some(v) = parse(p) {
        return SavedSettings::Good(v);
    }
    if let Some(v) = parse(&bak) {
        return SavedSettings::FromBackup(v);
    }
    if p.exists() || bak.exists() {
        SavedSettings::Damaged
    } else {
        SavedSettings::Missing
    }
}

/// Write `<file>.tmp`, flush it to the physical disk, then rename over `path`.
fn write_file_durably(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

fn merge_json(base: &mut serde_json::Value, patch: &serde_json::Value) {
    if let (Some(b), Some(p)) = (base.as_object_mut(), patch.as_object()) {
        for (k, v) in p {
`````

#### Edit 7 — `pos-app/src/config.rs`

FIND:

`````text
        assert_eq!(cfg.log_dir(), PathBuf::from("/opt/pos/data/logs"));
    }

    #[test]
    fn save_overrides_rejects_invalid_and_writes_nothing() {
        let dir = temp_data_dir("invalid");
`````

REPLACE WITH:

`````text
        assert_eq!(cfg.log_dir(), PathBuf::from("/opt/pos/data/logs"));
    }

    #[test]
    fn damaged_settings_fall_back_to_backup_then_block_selling() {
        let dir = std::env::temp_dir().join(format!("pos_cfg_damaged_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fresh = || {
            let mut c: Config = toml::from_str(include_str!("../config.toml")).unwrap();
            c.base_dir = dir.clone();
            c
        };
        let mut cfg = fresh();
        cfg.save_overrides(&serde_json::json!({"server": {"mode": "production"}})).unwrap();
        let main = cfg.overrides_path();
        let bak = super::settings_backup_path(&main);
        assert!(main.exists() && bak.exists());

        // Main file emptied by a power cut -> the backup copy is used.
        std::fs::write(&main, b"").unwrap();
        let mut c = fresh();
        c.apply_overrides_file();
        assert_eq!(c.server.mode, "production");
        assert!(c.settings_problem.is_some());
        assert!(!c.settings_lost);

        // Saving again repairs the main file and loses nothing.
        c.save_overrides(&serde_json::json!({"shop": {"name": "Nova"}})).unwrap();
        let mut c = fresh();
        c.apply_overrides_file();
        assert_eq!((c.server.mode.as_str(), c.shop.name.as_str()), ("production", "Nova"));
        assert!(c.settings_problem.is_none());

        // Both copies zero-filled -> selling is blocked, no silent test mode.
        std::fs::write(&main, [0u8; 64]).unwrap();
        std::fs::write(&bak, [0u8; 64]).unwrap();
        let mut c = fresh();
        c.apply_overrides_file();
        assert!(c.settings_lost);

        // No files at all = a normal first start.
        std::fs::remove_file(&main).unwrap();
        std::fs::remove_file(&bak).unwrap();
        let mut c = fresh();
        c.apply_overrides_file();
        assert!(!c.settings_lost && c.settings_problem.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_overrides_rejects_invalid_and_writes_nothing() {
        let dir = temp_data_dir("invalid");
`````

#### Edit 8 — `pos-app/src/main.rs`

FIND:

`````text
    // Boot timestamp in ops_status: /admin derives "uptime" from this row's
    // updated_at, so /api/admin/ops response shape stays unchanged (brief 02).
    ops::set_status(&state, "boot", "ok", None, "pos.exe start");

    // record cert expiry into eet_config for the admin page / alerts
    {
`````

REPLACE WITH:

`````text
    // Boot timestamp in ops_status: /admin derives "uptime" from this row's
    // updated_at, so /api/admin/ops response shape stays unchanged (brief 02).
    ops::set_status(&state, "boot", "ok", None, "pos.exe start");
    let settings_problem = state.cfg().settings_problem.clone();
    match settings_problem {
        Some(msg) => {
            let level = if state.cfg().settings_lost { "error" } else { "warn" };
            tracing::error!("{msg}");
            ops::record(&state, level, "SETTINGS_DAMAGED", "config", &msg);
            ops::set_status(&state, "settings", level, Some("SETTINGS_DAMAGED"), &msg);
        }
        None => ops::set_status(&state, "settings", "ok", None, "nastavení načteno"),
    }

    // record cert expiry into eet_config for the admin page / alerts
    {
`````

#### Edit 9 — `pos-app/src/web/mod.rs`

FIND:

`````text
        "printer_enabled": cfg.server.printer_enabled,
        "scanner_mode": cfg.hardware.scanner_mode,
        "drawer_mode": cfg.hardware.drawer_mode,
        "shop": { "name": cfg.shop.name, "ico": cfg.shop.ico, "dic": cfg.shop.dic },
    }))
}
`````

REPLACE WITH:

`````text
        "printer_enabled": cfg.server.printer_enabled,
        "scanner_mode": cfg.hardware.scanner_mode,
        "drawer_mode": cfg.hardware.drawer_mode,
        "settings_lost": cfg.settings_lost,
        "shop": { "name": cfg.shop.name, "ico": cfg.shop.ico, "dic": cfg.shop.dic },
    }))
}
`````

#### Edit 10 — `pos-app/src/web/mod.rs`

FIND:

`````text
    vat_rate: Option<i64>,
}

async fn api_sale(State(s): State<Arc<AppState>>, Json(req): Json<SaleRequest>) -> Response {
    if req.payment_method != "cash" && req.payment_method != "card" {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "bad payment_method"}))).into_response();
    }
`````

REPLACE WITH:

`````text
    vat_rate: Option<i64>,
}

/// Refuse to sell while the saved settings are unreadable (see config.rs
/// `settings_lost`) — otherwise real sales would land in the test database.
fn settings_lost_response(s: &AppState) -> Option<Response> {
    if !s.cfg().settings_lost {
        return None;
    }
    Some(
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "Nastavení pokladny je poškozené. Neprodávejte a zavolejte podporu."})),
        )
            .into_response(),
    )
}

async fn api_sale(State(s): State<Arc<AppState>>, Json(req): Json<SaleRequest>) -> Response {
    if let Some(resp) = settings_lost_response(&s) {
        return resp;
    }
    if req.payment_method != "cash" && req.payment_method != "card" {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "bad payment_method"}))).into_response();
    }
`````

#### Edit 11 — `pos-app/src/web/mod.rs`

FIND:

`````text
}

async fn api_storno(State(s): State<Arc<AppState>>, Json(req): Json<StornoRequest>) -> Response {
    let original = {
        let db = s.db.lock().unwrap();
        match db::get_sale(&db, req.receipt_no) {
`````

REPLACE WITH:

`````text
}

async fn api_storno(State(s): State<Arc<AppState>>, Json(req): Json<StornoRequest>) -> Response {
    if let Some(resp) = settings_lost_response(&s) {
        return resp;
    }
    let original = {
        let db = s.db.lock().unwrap();
        match db::get_sale(&db, req.receipt_no) {
`````

#### Edit 12 — `pos-app/src/web/static/admin.html`

FIND:

`````text
/* --- brief 02: ops card (health, statuses, 24h error counts, log viewer) --- */
const OPS_KEY_LABELS = {
  boot: "Start aplikace",
  db: "Databáze (SQLite)",
  disk: "Volné místo na disku",
  ram: "Volná paměť (RAM)",
`````

REPLACE WITH:

`````text
/* --- brief 02: ops card (health, statuses, 24h error counts, log viewer) --- */
const OPS_KEY_LABELS = {
  boot: "Start aplikace",
  settings: "Uložené nastavení",
  db: "Databáze (SQLite)",
  disk: "Volné místo na disku",
  ram: "Volná paměť (RAM)",
`````

#### Edit 13 — `pos-app/src/web/static/app.js`

FIND:

`````text
  state.config = await (await fetch("/api/config")).json();
  $("shop-name").textContent = state.config.shop.name;
  if (state.config.playground) $("banner").classList.remove("hidden");
  renderPrinterToggle();
  if (state.config.scanner_mode === "serial") startSerialScannerLoop();
}
`````

REPLACE WITH:

`````text
  state.config = await (await fetch("/api/config")).json();
  $("shop-name").textContent = state.config.shop.name;
  if (state.config.playground) $("banner").classList.remove("hidden");
  if (state.config.settings_lost) {
    $("banner").textContent = "NEPRODÁVEJTE — nastavení pokladny je poškozené. Zavolejte podporu.";
    $("banner").classList.remove("hidden");
  }
  renderPrinterToggle();
  if (state.config.scanner_mode === "serial") startSerialScannerLoop();
}
`````
