# 19 · F19 (P2) — Backups and updates fail on a slow internet line

## Problem

A 30-second limit applies to the whole transfer. A 40 MB backup would need about 10 Mbit/s of upload speed.

## Result

Backup upload, backup download and update download get 15 minutes. All other requests keep 30 seconds.

## Know this first

Not solved here: backups over 50 MB are refused by the cloud. By measurement that is roughly 200 000 sales, and the app already warns from 40 MB.

## Before you start

- Brief 18 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/cloud.rs`
- `pos-app/src/main.rs`
- `pos-app/src/updater.rs`

## Step 1 — make the 4 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F19
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F19 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 150 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

## Step 3 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F19: Backups and updates fail on a slow internet line"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `pos-app/src/cloud.rs`

FIND:

`````text
        .http_client()
        .post(&url)
        .header("Content-Type", "application/octet-stream")
        .body(blob);
    for (k, v) in auth_headers(state) {
        req = req.header(k, v);
`````

REPLACE WITH:

`````text
        .http_client()
        .post(&url)
        .header("Content-Type", "application/octet-stream")
        .timeout(crate::BIG_TRANSFER_TIMEOUT)
        .body(blob);
    for (k, v) in auth_headers(state) {
        req = req.header(k, v);
`````

#### Edit 2 — `pos-app/src/cloud.rs`

FIND:

`````text
        )
    };
    let url = format!("{worker_url}/api/backup/latest?mode={mode}");
    let mut req = state.http_client().get(&url);
    for (k, v) in auth_headers(state) {
        req = req.header(k, v);
    }
`````

REPLACE WITH:

`````text
        )
    };
    let url = format!("{worker_url}/api/backup/latest?mode={mode}");
    let mut req = state
        .http_client()
        .get(&url)
        .timeout(crate::BIG_TRANSFER_TIMEOUT);
    for (k, v) in auth_headers(state) {
        req = req.header(k, v);
    }
`````

#### Edit 3 — `pos-app/src/main.rs`

FIND:

`````text
    http: reqwest::Client,
}

impl AppState {
    pub fn http_client(&self) -> reqwest::Client {
        self.http.clone()
`````

REPLACE WITH:

`````text
    http: reqwest::Client,
}

/// Limit for one big transfer (backup, update). The client-wide 30 s limit covers
/// the WHOLE request, so a 40 MB backup would need a 10 Mbit/s upload line.
pub const BIG_TRANSFER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15 * 60);

impl AppState {
    pub fn http_client(&self) -> reqwest::Client {
        self.http.clone()
`````

#### Edit 4 — `pos-app/src/updater.rs`

FIND:

`````text
    let req = state
        .http_client()
        .get(&release.asset_url)
        .header("User-Agent", "pos-app-updater");
    let resp = apply_github_auth(req)
        .send()
`````

REPLACE WITH:

`````text
    let req = state
        .http_client()
        .get(&release.asset_url)
        .timeout(crate::BIG_TRANSFER_TIMEOUT)
        .header("User-Agent", "pos-app-updater");
    let resp = apply_github_auth(req)
        .send()
`````
