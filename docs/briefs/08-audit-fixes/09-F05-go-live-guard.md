# 09 · F05 (P1) — Real mode can be switched on with test data and a simulated printer

## Problem

The shipped test company, test certificate and simulated printer count as "setup complete". The setup wizard is skipped, and real mode can be switched on: receipts carry the test company and nothing prints, while the status says OK.

## Result

Real mode is refused until the real IČO/DIČ/EIČ, a real certificate and real hardware are set. The wizard asks for real mode last. Saving hardware turns the simulation off (after a restart).

## Before you start

- Brief 08 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/config.rs`
- `pos-app/src/eet/signer.rs`
- `pos-app/src/web/mod.rs`
- `pos-app/src/web/static/admin.html`
- `pos-app/src/web/static/hw-wizard.js`
- `pos-app/src/web/static/setup.html`

## Step 1 — make the 19 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F05
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F05 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 143 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

```bash
node --check pos-app/src/web/static/hw-wizard.js
```

Expected: no output.

## Step 3 — try it

Start the app. It runs in test mode without a certificate, so nothing is sent anywhere. Its database, settings and backups are in `target/debug/`:

```bash
cargo run -p pos
```

Open <http://127.0.0.1:8080> in Chrome or Edge.

1. Open `/setup` → step 1 is "Provozovatel" and real mode is step 6, the last one.
2. In step 6 choose "Ostrý provoz" and save → refused, with a list of what is missing.

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F05: Real mode can be switched on with test data and a simulated printer"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not add a way to skip the check, not even a hidden one.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `pos-app/src/config.rs`

FIND:

`````text
    Validate(String),
}

/// Bump when config.toml's shape changes; older binaries refuse newer configs.
pub const SUPPORTED_CONFIG_VERSION: u32 = 1;
`````

REPLACE WITH:

`````text
    Validate(String),
}

/// Official EET playground identities. They must never be used in production.
const TEST_ICO: &str = "00000019";
const TEST_EICS: [&str; 3] = ["CZ00000019", "CZ683555118", "CZ8551015704"];

/// Bump when config.toml's shape changes; older binaries refuse newer configs.
pub const SUPPORTED_CONFIG_VERSION: u32 = 1;
`````

#### Edit 2 — `pos-app/src/config.rs`

FIND:

`````text
        Ok(())
    }

    pub fn is_playground(&self) -> bool {
        self.server.mode.eq_ignore_ascii_case("playground")
    }
`````

REPLACE WITH:

`````text
        Ok(())
    }

    /// Shop identity still set to the test values shipped in config.toml?
    pub fn has_test_identity(&self) -> bool {
        self.shop.ico.trim() == TEST_ICO
            || TEST_EICS.iter().any(|t| {
                self.eet.eic.trim().eq_ignore_ascii_case(t) || self.shop.dic.trim().eq_ignore_ascii_case(t)
            })
    }

    pub fn is_playground(&self) -> bool {
        self.server.mode.eq_ignore_ascii_case("playground")
    }
`````

#### Edit 3 — `pos-app/src/eet/signer.rs`

FIND:

`````text
        Ok(Signer { key, cert_der })
    }

    /// Build the complete signed SOAP envelope for a Trzba payload.
    /// `body_id_hex` / `suffix` are the 32-hex-char ids used in wsu:Id attributes.
    pub fn sign_envelope(&self, data: &xml::ReceiptData, body_id_hex: &str, rand_hex: &str) -> String {
`````

REPLACE WITH:

`````text
        Ok(Signer { key, cert_der })
    }

    /// True for certificates issued by the EET *playground* CA.
    pub fn is_playground_cert(&self) -> bool {
        use x509_parser::prelude::{FromDer, X509Certificate};
        X509Certificate::from_der(&self.cert_der)
            .map(|(_, c)| c.issuer().to_string().to_ascii_lowercase().contains("playground"))
            .unwrap_or(false)
    }

    /// Build the complete signed SOAP envelope for a Trzba payload.
    /// `body_id_hex` / `suffix` are the 32-hex-char ids used in wsu:Id attributes.
    pub fn sign_envelope(&self, data: &xml::ReceiptData, body_id_hex: &str, rand_hex: &str) -> String {
`````

#### Edit 4 — `pos-app/src/eet/signer.rs`

FIND:

`````text
            .expect("playground p12 present");
        let signer = Signer::from_p12(&p12_bytes, "aaaa1111").expect("p12 loads");

        // extract body id + Trzba from the sample
        let body_id = sample
            .split("wsu:Id=\"id-")
`````

REPLACE WITH:

`````text
            .expect("playground p12 present");
        let signer = Signer::from_p12(&p12_bytes, "aaaa1111").expect("p12 loads");

        assert!(signer.is_playground_cert(), "test cert must be recognised as playground");

        // extract body id + Trzba from the sample
        let body_id = sample
            .split("wsu:Id=\"id-")
`````

#### Edit 5 — `pos-app/src/web/mod.rs`

FIND:

`````text
        || !cfg.cloud.worker_url.is_empty()
        || !cfg.cloud.device_key.is_empty()
        || !cfg.cloud.backup_passphrase.is_empty();
    let complete = shop_identity_ok && eet_cert_ok;
    json!({
        "complete": complete,
        "mode": cfg.server.mode,
        "shop_identity_ok": shop_identity_ok,
        "eet_cert_ok": eet_cert_ok,
`````

REPLACE WITH:

`````text
        || !cfg.cloud.worker_url.is_empty()
        || !cfg.cloud.device_key.is_empty()
        || !cfg.cloud.backup_passphrase.is_empty();
    // In production the shipped test identity or simulated hardware is NOT "done".
    let production_ok = cfg.is_playground() || (!cfg.has_test_identity() && !cfg.server.mock_hardware);
    let complete = shop_identity_ok && eet_cert_ok && production_ok;
    json!({
        "complete": complete,
        "production_ok": production_ok,
        "mode": cfg.server.mode,
        "shop_identity_ok": shop_identity_ok,
        "eet_cert_ok": eet_cert_ok,
`````

#### Edit 6 — `pos-app/src/web/mod.rs`

FIND:

`````text
    Json(setup_completeness(&s.cfg(), signer_loaded))
}

/// GET /setup — serve the wizard unless setup is already complete (then 302 /).
async fn setup_page(State(s): State<Arc<AppState>>) -> Response {
    let signer_loaded = s.signer.read().unwrap().is_some();
    let status = setup_completeness(&s.cfg(), signer_loaded);
    if status["complete"].as_bool().unwrap_or(false) {
        return Redirect::to("/").into_response();
    }
    Html(static_assets::SETUP_HTML).into_response()
`````

REPLACE WITH:

`````text
    Json(setup_completeness(&s.cfg(), signer_loaded))
}

/// What still has to be fixed before real selling may start (Czech, for the UI).
fn production_blockers(
    cfg: &crate::config::Config,
    signer: Option<&crate::eet::signer::Signer>,
    mock_hardware: bool,
) -> Vec<&'static str> {
    let mut missing = Vec::new();
    if crate::config::validate_shop_identity(&cfg.shop.ico, &cfg.shop.dic).is_err() || cfg.has_test_identity() {
        missing.push("vyplňte skutečné IČO, DIČ a EIČ (teď jsou tam testovací)");
    }
    match signer {
        None => missing.push("nahrajte EET certifikát"),
        Some(s) if s.is_playground_cert() => missing.push("nahrajte ostrý EET certifikát (teď je tam testovací)"),
        Some(_) => {}
    }
    if mock_hardware {
        missing.push("nastavte a uložte tiskárnu a zásuvku (teď se jen simulují)");
    }
    missing
}

/// GET /setup — serve the wizard until the register is live in production.
async fn setup_page(State(s): State<Arc<AppState>>) -> Response {
    let signer_loaded = s.signer.read().unwrap().is_some();
    let status = setup_completeness(&s.cfg(), signer_loaded);
    if status["complete"].as_bool().unwrap_or(false) && !s.cfg().is_playground() {
        return Redirect::to("/").into_response();
    }
    Html(static_assets::SETUP_HTML).into_response()
`````

#### Edit 7 — `pos-app/src/web/mod.rs`

FIND:

`````text
            return (StatusCode::BAD_REQUEST, Json(json!({"error": "mode musí být playground nebo production"}))).into_response();
        }
    }
    let mut patch = json!({"server": {}});
    if let Some(v) = req.mode { patch["server"]["mode"] = json!(v); }
    if let Some(v) = req.mock_hardware { patch["server"]["mock_hardware"] = json!(v); }
`````

REPLACE WITH:

`````text
            return (StatusCode::BAD_REQUEST, Json(json!({"error": "mode musí být playground nebo production"}))).into_response();
        }
    }
    if req.mode.as_deref() == Some("production") {
        let missing = {
            let cfg = s.cfg();
            let signer = s.signer.read().unwrap();
            let mock = req
                .mock_hardware
                .or_else(|| cfg.saved_server_flag("mock_hardware"))
                .unwrap_or(cfg.server.mock_hardware);
            production_blockers(&cfg, signer.as_ref(), mock)
        };
        if !missing.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!("Ostrý provoz zatím nelze zapnout: {}.", missing.join("; "))})),
            )
                .into_response();
        }
    }
    let mut patch = json!({"server": {}});
    if let Some(v) = req.mode { patch["server"]["mode"] = json!(v); }
    if let Some(v) = req.mock_hardware { patch["server"]["mock_hardware"] = json!(v); }
`````

#### Edit 8 — `pos-app/src/web/mod.rs`

FIND:

`````text
    let hw_json = serde_json::to_value(&candidate).unwrap_or_else(|_| json!({}));
    {
        let mut cfg = s.config.write().unwrap();
        if let Err(e) = cfg.save_overrides(&json!({ "hardware": hw_json })) {
            return save_err_response(e);
        }
    }
`````

REPLACE WITH:

`````text
    let hw_json = serde_json::to_value(&candidate).unwrap_or_else(|_| json!({}));
    {
        let mut cfg = s.config.write().unwrap();
        // Saving real devices means real selling: switch the simulation off
        // (takes effect after the next restart).
        if let Err(e) = cfg.save_overrides(&json!({ "hardware": hw_json, "server": {"mock_hardware": false} })) {
            return save_err_response(e);
        }
    }
`````

#### Edit 9 — `pos-app/src/web/mod.rs`

FIND:

`````text
        "hardware": candidate,
        "mock_hardware": mock,
        "note": if mock {
            "Uloženo. Pro aktivaci reálného hardwaru při prodeji vypněte 'Mock hardware' a restartujte pos.exe."
        } else {
            "Hardware uložen a okamžitě aktivován bez restartu."
        }
`````

REPLACE WITH:

`````text
        "hardware": candidate,
        "mock_hardware": mock,
        "note": if mock {
            "Uloženo. Skutečná tiskárna a zásuvka se začnou používat po restartu pokladny."
        } else {
            "Hardware uložen a okamžitě aktivován bez restartu."
        }
`````

#### Edit 10 — `pos-app/src/web/mod.rs`

FIND:

`````text
        toml::from_str(include_str!("../../config.toml")).expect("embedded config.toml must parse")
    }

    #[test]
    fn setup_status_empty_config_is_incomplete() {
        let mut cfg = dev_cfg();
`````

REPLACE WITH:

`````text
        toml::from_str(include_str!("../../config.toml")).expect("embedded config.toml must parse")
    }

    #[test]
    fn production_needs_real_identity_certificate_and_hardware() {
        let mut cfg = dev_cfg();
        let p12 = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12").unwrap();
        let test_signer = crate::eet::signer::Signer::from_p12(&p12, "aaaa1111").unwrap();
        // Everything shipped by default is blocked: identity + cert + simulation.
        assert_eq!(super::production_blockers(&cfg, Some(&test_signer), true).len(), 3);
        cfg.shop.ico = "12345678".into();
        cfg.shop.dic = "CZ12345678".into();
        cfg.eet.eic = "CZ12345678".into();
        assert_eq!(super::production_blockers(&cfg, Some(&test_signer), false).len(), 1);
        assert_eq!(super::production_blockers(&cfg, None, false).len(), 1);

        // Already in production with test values -> never reported as complete.
        let mut prod = dev_cfg();
        prod.server.mode = "production".into();
        assert_eq!(setup_completeness(&prod, true)["complete"], false);
    }

    #[test]
    fn setup_status_empty_config_is_incomplete() {
        let mut cfg = dev_cfg();
`````

#### Edit 11 — `pos-app/src/web/mod.rs`

FIND:

`````text
    fn setup_status_production_requires_accountant_email() {
        let mut cfg = dev_cfg();
        cfg.server.mode = "production".into();
        cfg.mail.enabled = true;
        cfg.mail.smtp_user = "pos@seznam.cz".into();
        cfg.mail.smtp_password = "x".into();
`````

REPLACE WITH:

`````text
    fn setup_status_production_requires_accountant_email() {
        let mut cfg = dev_cfg();
        cfg.server.mode = "production".into();
        cfg.server.mock_hardware = false;
        cfg.shop.ico = "12345678".into();
        cfg.shop.dic = "CZ12345678".into();
        cfg.eet.eic = "CZ12345678".into();
        cfg.mail.enabled = true;
        cfg.mail.smtp_user = "pos@seznam.cz".into();
        cfg.mail.smtp_password = "x".into();
`````

#### Edit 12 — `pos-app/src/web/static/admin.html`

FIND:

`````text
    <h2>Provozní režim</h2>
    <label>Režim</label>
    <select id="m-mode"><option value="playground">Playground (test)</option><option value="production">Produkce (ostrý EET)</option></select>
    <label><input type="checkbox" id="m-mock"> Mock hardware (bez tiskárny)</label>
    <label><input type="checkbox" id="m-printer"> Automaticky tisknout účtenku po prodeji (jinak jen na požádání F9)</label>
    <button id="btn-mode" class="primary">Uložit režim</button>
    <div id="mode-result"></div>
`````

REPLACE WITH:

`````text
    <h2>Provozní režim</h2>
    <label>Režim</label>
    <select id="m-mode"><option value="playground">Playground (test)</option><option value="production">Produkce (ostrý EET)</option></select>
    <label><input type="checkbox" id="m-mock"> Simulovat tiskárnu a zásuvku (jen pro zkoušení)</label>
    <label><input type="checkbox" id="m-printer"> Automaticky tisknout účtenku po prodeji (jinak jen na požádání F9)</label>
    <button id="btn-mode" class="primary">Uložit režim</button>
    <div id="mode-result"></div>
`````

#### Edit 13 — `pos-app/src/web/static/hw-wizard.js`

FIND:

`````text
      <span id="hw-scan-summary" class="muted">Klikněte pro vyhledání USB tiskáren a COM portů…</span>
    </div>
    <div id="hw-mock-note" class="muted hidden" style="margin:6px 0">
      Pozn.: Testy níže posílají data přímo na reálné připojené zařízení. Pro použití při prodeji nezapomeňte vypnout „Mock hardware“ a restartovat pos.exe.
    </div>

    <div class="hw-section">
`````

REPLACE WITH:

`````text
      <span id="hw-scan-summary" class="muted">Klikněte pro vyhledání USB tiskáren a COM portů…</span>
    </div>
    <div id="hw-mock-note" class="muted hidden" style="margin:6px 0">
      Teď se tiskárna a zásuvka při prodeji jen simulují. Vyberte je níže, uložte a restartujte pokladnu.
    </div>

    <div class="hw-section">
`````

#### Edit 14 — `pos-app/src/web/static/setup.html`

FIND:

`````text
  </div>

  <div class="card">
    <h2>1. Režim provozu</h2>
    <label>Režim</label>
    <select id="m-mode"><option value="playground">Playground (test)</option><option value="production">Produkce (ostrý EET)</option></select>
    <button id="btn-mode" class="primary">Uložit režim</button>
    <div id="mode-result"></div>
    <p class="muted">Režim se projeví až po restartu pos.exe (jiná databáze/endpoint).</p>
  </div>

  <div class="card">
    <h2>2. Provozovatel (subjekt)</h2>
    <p class="muted">IČO musí mít 8 číslic, DIČ formát CZ + 8–10 číslic.</p>
    <label>Název firmy</label><input id="sh-name">
    <label>Adresa provozovny</label><input id="sh-addr">
`````

REPLACE WITH:

`````text
  </div>

  <div class="card">
    <h2>1. Provozovatel (subjekt)</h2>
    <p class="muted">IČO musí mít 8 číslic, DIČ formát CZ + 8–10 číslic.</p>
    <label>Název firmy</label><input id="sh-name">
    <label>Adresa provozovny</label><input id="sh-addr">
`````

#### Edit 15 — `pos-app/src/web/static/setup.html`

FIND:

`````text
  </div>

  <div class="card">
    <h2>3. EET certifikát</h2>
    <label>EIČ (eic_popl)</label><input id="s-eic">
    <label>Evidenční jednotka (id_jednotky)</label><input id="s-jednotka">
    <label>Pokladní zařízení (id_pokl)</label><input id="s-zarizeni">
`````

REPLACE WITH:

`````text
  </div>

  <div class="card">
    <h2>2. EET certifikát</h2>
    <label>EIČ (eic_popl)</label><input id="s-eic">
    <label>Evidenční jednotka (id_jednotky)</label><input id="s-jednotka">
    <label>Pokladní zařízení (id_pokl)</label><input id="s-zarizeni">
`````

#### Edit 16 — `pos-app/src/web/static/setup.html`

FIND:

`````text
  </div>

  <div class="card">
    <h2>4. E-mail účetní (Seznam.cz) — volitelné</h2>
    <p class="muted">SMTP: smtp.seznam.cz:465 (SSL). Heslo = <b>heslo pro aplikace</b> z ucet.seznam.cz, ne hlavní heslo. V playground režimu se odesílá jen na testovacího příjemce.</p>
    <label><input type="checkbox" id="mail-enabled"> Zapnout odesílání reportů</label>
    <label>E-mail odesílatele (@seznam.cz)</label><input id="mail-user">
`````

REPLACE WITH:

`````text
  </div>

  <div class="card">
    <h2>3. E-mail účetní (Seznam.cz) — volitelné</h2>
    <p class="muted">SMTP: smtp.seznam.cz:465 (SSL). Heslo = <b>heslo pro aplikace</b> z ucet.seznam.cz, ne hlavní heslo. V playground režimu se odesílá jen na testovacího příjemce.</p>
    <label><input type="checkbox" id="mail-enabled"> Zapnout odesílání reportů</label>
    <label>E-mail odesílatele (@seznam.cz)</label><input id="mail-user">
`````

#### Edit 17 — `pos-app/src/web/static/setup.html`

FIND:

`````text
  </div>

  <div class="card">
    <h2>5. Cloud (šifrované zálohy) — volitelné</h2>
    <p class="muted">Zálohy jsou šifrované AES-256-GCM heslem níže — cloud ukládá jen šifrovaný text.</p>
    <label><input type="checkbox" id="c-enabled"> Zapnout cloud</label>
    <label>Worker URL</label><input id="c-url" placeholder="https://pos-helper.…workers.dev">
`````

REPLACE WITH:

`````text
  </div>

  <div class="card">
    <h2>4. Cloud (šifrované zálohy) — volitelné</h2>
    <p class="muted">Zálohy jsou šifrované AES-256-GCM heslem níže — cloud ukládá jen šifrovaný text.</p>
    <label><input type="checkbox" id="c-enabled"> Zapnout cloud</label>
    <label>Worker URL</label><input id="c-url" placeholder="https://pos-helper.…workers.dev">
`````

#### Edit 18 — `pos-app/src/web/static/setup.html`

FIND:

`````text
  </div>

  <div class="card">
    <h2>6. Hardware pokladny — tiskárna, zásuvka, displej, čtečka (volitelné)</h2>
    <p class="muted">Připojte tiskárnu, pokladní zásuvku, zákaznický displej nebo laserovou čtečku přes USB a klikněte na „Najít připojený hardware“.</p>
    <div id="hw-wizard-root">načítám…</div>
  </div>

  <div class="card">
    <h2>Dokončení</h2>
    <button id="btn-finish" class="primary">Dokončit nastavení</button>
`````

REPLACE WITH:

`````text
  </div>

  <div class="card">
    <h2>5. Hardware pokladny — tiskárna, zásuvka, displej, čtečka</h2>
    <p class="muted">Připojte tiskárnu, pokladní zásuvku, zákaznický displej nebo laserovou čtečku přes USB a klikněte na „Najít připojený hardware“.</p>
    <div id="hw-wizard-root">načítám…</div>
  </div>

  <div class="card">
    <h2>6. Ostrý provoz — až nakonec</h2>
    <p class="muted">Ostrý provoz zapněte, až budou předchozí kroky hotové. Pokladna sama řekne, co ještě chybí.</p>
    <label>Režim</label>
    <select id="m-mode"><option value="playground">Zkušební (nic se neodesílá)</option><option value="production">Ostrý provoz</option></select>
    <button id="btn-mode" class="primary">Uložit režim</button>
    <div id="mode-result"></div>
  </div>

  <div class="card">
    <h2>Dokončení</h2>
    <button id="btn-finish" class="primary">Dokončit nastavení</button>
`````

#### Edit 19 — `pos-app/src/web/static/setup.html`

FIND:

`````text
const CHECK_ITEMS = [
  ["shop_identity_ok", "Provozovatel (IČO/DIČ platné)"],
  ["eet_cert_ok", "EET certifikát + heslo"],
  ["mail_ok", "E-mail účetní (volitelné — lze nastavit kdykoliv později)"],
  ["cloud_ok", "Cloud zálohy (volitelné — lze nastavit kdykoliv později)"],
];
`````

REPLACE WITH:

`````text
const CHECK_ITEMS = [
  ["shop_identity_ok", "Provozovatel (IČO/DIČ platné)"],
  ["eet_cert_ok", "EET certifikát + heslo"],
  ["production_ok", "V ostrém provozu: skutečné údaje a připojená tiskárna"],
  ["mail_ok", "E-mail účetní (volitelné — lze nastavit kdykoliv později)"],
  ["cloud_ok", "Cloud zálohy (volitelné — lze nastavit kdykoliv později)"],
];
`````
