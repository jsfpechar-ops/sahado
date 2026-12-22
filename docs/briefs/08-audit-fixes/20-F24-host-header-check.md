# 20 · F24 (P3) — A malicious web page could talk to the register

## Problem

The server accepts requests for any host name. A web page can point its own domain at 127.0.0.1 and then act as if it were the register page.

## Result

Only `localhost`, `pokladna.local` and plain IP addresses are accepted.

## Before you start

- Brief 19 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/web/mod.rs`

## Step 1 — make the 3 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F24
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F24 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 151 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

## Step 3 — try it

With `cargo run -p pos` running, the first command must print `403`, the second `200`:

```bash
curl -s -o /dev/null -w "%{http_code}\n" -H "Host: evil.example" http://127.0.0.1:8080/
```

```bash
curl -s -o /dev/null -w "%{http_code}\n" -H "Host: pokladna.local" http://127.0.0.1:8080/
```

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F24: A malicious web page could talk to the register"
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
        .with_state(state)
}

/// H-10: CSRF guard on every `POST`/`DELETE /api/*`. The cashier/admin UI is served from
/// this same origin and always sends `X-Requested-With: pos-ui`; a cross-site
/// form/fetch cannot set that header without a CORS preflight, which we never
`````

REPLACE WITH:

`````text
        .with_state(state)
}

/// Block DNS rebinding: a web page can point its own domain at 127.0.0.1 and then
/// talk to the register as "same origin". It cannot fake the Host header, so only
/// our own names and plain IP addresses are accepted.
fn is_local_host_name(host_header: &str) -> bool {
    let host = host_header.trim().to_ascii_lowercase();
    if host.starts_with('[') {
        return host.contains(']'); // [::1] or [::1]:8080
    }
    let name = host.split(':').next().unwrap_or("");
    name == "localhost" || name == "pokladna.local" || name.parse::<std::net::Ipv4Addr>().is_ok()
}

/// H-10: CSRF guard on every `POST`/`DELETE /api/*`. The cashier/admin UI is served from
/// this same origin and always sends `X-Requested-With: pos-ui`; a cross-site
/// form/fetch cannot set that header without a CORS preflight, which we never
`````

#### Edit 2 — `pos-app/src/web/mod.rs`

FIND:

`````text
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let mutating = matches!(
        *req.method(),
        axum::http::Method::POST | axum::http::Method::DELETE | axum::http::Method::PUT
`````

REPLACE WITH:

`````text
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !is_local_host_name(host) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error": "pokladnu otevírejte jen na adrese http://pokladna.local"})),
        )
            .into_response();
    }
    let mutating = matches!(
        *req.method(),
        axum::http::Method::POST | axum::http::Method::DELETE | axum::http::Method::PUT
`````

#### Edit 3 — `pos-app/src/web/mod.rs`

FIND:

`````text
mod tests {
    use super::{sanitize_alnum_opt, setup_completeness};

    #[test]
    fn sanitize_alnum_opt_whitespace_is_none() {
        assert_eq!(sanitize_alnum_opt(Some("  ".into()), "IČO"), Ok(None));
`````

REPLACE WITH:

`````text
mod tests {
    use super::{sanitize_alnum_opt, setup_completeness};

    #[test]
    fn only_local_names_and_ip_addresses_are_accepted_as_host() {
        for ok in ["localhost", "localhost:8080", "127.0.0.1:8080", "pokladna.local", "Pokladna.Local:80", "[::1]:80", "192.168.1.20"] {
            assert!(super::is_local_host_name(ok), "{ok}");
        }
        for bad in ["", "evil.example", "evil.example:80", "pokladna.local.evil.example", "127.0.0.1.evil.example"] {
            assert!(!super::is_local_host_name(bad), "{bad}");
        }
    }

    #[test]
    fn sanitize_alnum_opt_whitespace_is_none() {
        assert_eq!(sanitize_alnum_opt(Some("  ".into()), "IČO"), Ok(None));
`````
