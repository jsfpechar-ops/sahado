# 13 · F13 (P2) — Typo in the certificate password stops EET

## Problem

The password is saved without being tried, and the page says "Uloženo". From then on no receipt can be signed.

## Result

The password is tried on the installed certificate first. If it does not fit, nothing is saved.

## Before you start

- Brief 12 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/web/mod.rs`

## Step 1 — make the 1 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F13
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F13 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 148 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

## Step 3 — try it

Install the test certificate first (stop the app before copying). With it, test sales made earlier are sent to the EET **test** server, which exists for this purpose.

```bash
mkdir -p target/debug/certs && cp pos-app/certs/CA_EET-Playground-CZ00000019.p12 target/debug/certs/
```

Start the app. Its database, settings and backups are in `target/debug/`:

```bash
cargo run -p pos
```

Open <http://127.0.0.1:8080> in Chrome or Edge.

In `/admin` → EET nastavení type a wrong certificate password and save. In DevTools → Network the request `settings` must return status 400. Reload the page: the EET certificate is still OK. Then stop the app and delete `target/debug/certs/`.

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F13: Typo in the certificate password stops EET"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `pos-app/src/web/mod.rs`

FIND:

`````text
        "pokladni_zarizeni": pz,
    });
    if let Some(pw) = req.cert_password.as_deref().filter(|p| !p.is_empty()) {
        eet_patch["cert_password"] = json!(pw);
    }
    // Persist to the overrides file FIRST (validated atomically inside
`````

REPLACE WITH:

`````text
        "pokladni_zarizeni": pz,
    });
    if let Some(pw) = req.cert_password.as_deref().filter(|p| !p.is_empty()) {
        // Try the password on the installed certificate BEFORE saving it. A typo
        // must never replace a working password and stop EET signing.
        let cert_path = {
            let cfg = s.cfg();
            cfg.resolve_path(&cfg.eet.cert_path)
        };
        if let Ok(bytes) = std::fs::read(&cert_path) {
            if let Err(e) = crate::eet::signer::Signer::from_p12(&bytes, pw) {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error": format!("Heslo k certifikátu nesedí, nic nebylo uloženo ({e}).")})),
                )
                    .into_response();
            }
        }
        eet_patch["cert_password"] = json!(pw);
    }
    // Persist to the overrides file FIRST (validated atomically inside
`````
