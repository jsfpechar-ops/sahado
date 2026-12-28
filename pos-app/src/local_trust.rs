//! Local trust boundary shared by the cashier router and the emergency page.
//!
//! The register has no login, so these two checks are what keeps other websites
//! out: a page on another origin cannot make the browser send a local Host name,
//! and it cannot set `X-Requested-With` on a state-changing request without a CORS
//! preflight, which is never granted.

use axum::{
    extract::Request,
    http::{header, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;
use std::net::{Ipv4Addr, Ipv6Addr};

pub const UI_HEADER: &str = "x-requested-with";
pub const UI_HEADER_VALUE: &str = "pos-ui";

/// Block DNS rebinding: a web page can point its own domain at 127.0.0.1 and then
/// talk to the register as "same origin". It cannot fake the Host header, so only
/// our own local names and loopback IP addresses (with optional valid port) are accepted.
pub fn is_local_host_name(host_header: &str) -> bool {
    let host = host_header.trim().to_ascii_lowercase();
    if let Some(rest) = host.strip_prefix('[') {
        let Some((ip_str, after)) = rest.split_once(']') else {
            return false;
        };
        let port_ok = after.is_empty()
            || after.strip_prefix(':').is_some_and(|p| p.parse::<u16>().is_ok());
        return port_ok && ip_str.parse::<Ipv6Addr>().is_ok_and(|ip| ip.is_loopback());
    }
    let (name, port_ok) = match host.split_once(':') {
        Some((n, p)) => (n, p.parse::<u16>().is_ok()),
        None => (host.as_str(), true),
    };
    port_ok
        && (name == "localhost"
            || name == "pokladna.local"
            || name.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback()))
}

/// Applies to every route of both routers: foreign Host headers are refused, and
/// every mutating request must carry the UI header.
pub async fn guard(req: Request, next: Next) -> Response {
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
    let mutating = matches!(*req.method(), Method::POST | Method::PUT | Method::DELETE | Method::PATCH);
    if mutating {
        let ok = req
            .headers()
            .get(UI_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.eq_ignore_ascii_case(UI_HEADER_VALUE))
            .unwrap_or(false);
        if !ok {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"error": "chybí hlavička X-Requested-With: pos-ui"})),
            )
                .into_response();
        }
    }
    let mut resp = next.run(req).await;
    // P2-9: block clickjacking by forbidding framing on every route.
    let headers = resp.headers_mut();
    headers
        .entry(header::HeaderName::from_static("content-security-policy"))
        .or_insert_with(|| header::HeaderValue::from_static("frame-ancestors 'none'"));
    headers
        .entry(header::HeaderName::from_static("x-frame-options"))
        .or_insert_with(|| header::HeaderValue::from_static("DENY"));

    // P3: translate Axum's raw English JsonRejection plain-text errors into Czech JSON.
    let status = resp.status();
    if matches!(status, StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY) {
        let is_plain = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.starts_with("text/plain"));
        if is_plain {
            let (parts, body) = resp.into_parts();
            return match axum::body::to_bytes(body, 16 * 1024).await {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes);
                    if text.starts_with("Failed to deserialize")
                        || text.starts_with("Failed to parse")
                        || text.starts_with("EOF while parsing")
                        || text.starts_with("Expected request with `Content-Type: application/json`")
                    {
                        let mut out = (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": "Neplatný formát požadavku."})),
                        )
                            .into_response();
                        out.headers_mut().insert(
                            header::HeaderName::from_static("content-security-policy"),
                            header::HeaderValue::from_static("frame-ancestors 'none'"),
                        );
                        out.headers_mut().insert(
                            header::HeaderName::from_static("x-frame-options"),
                            header::HeaderValue::from_static("DENY"),
                        );
                        out
                    } else {
                        Response::from_parts(parts, axum::body::Body::from(bytes))
                    }
                }
                Err(_) => Response::from_parts(parts, axum::body::Body::empty()),
            };
        }
    }
    resp
}

#[cfg(test)]
pub(crate) mod test_support {
    use axum::Router;
    use std::net::SocketAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    pub async fn serve(app: Router) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        addr
    }

    /// Raw HTTP/1.1 request, so the test controls the Host header exactly.
    pub async fn status(addr: SocketAddr, method: &str, path: &str, host: &str, extra_headers: &str) -> u16 {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: 0\r\n{extra_headers}\r\n"
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.unwrap();
        let text = String::from_utf8_lossy(&buf);
        text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0)
    }

    /// The contract both routers must honour. `probe_post` must be a POST path
    /// that is harmless to call: with the header it may answer any non-403 code.
    pub async fn assert_local_trust(app: Router, probe_post: &str) {
        let addr = serve(app).await;
        let local = format!("127.0.0.1:{}", addr.port());
        let ui = "X-Requested-With: pos-ui\r\n";

        assert_eq!(status(addr, "GET", "/", &local, "").await, 200, "local GET /");
        assert_eq!(status(addr, "GET", "/", "evil.example:8080", "").await, 403, "foreign Host GET");
        assert_eq!(status(addr, "GET", "/", "pokladna.local", "").await, 200, "pokladna.local GET");
        assert_eq!(status(addr, "GET", "/", "[evil]", "").await, 403, "malformed Host");
        assert_eq!(status(addr, "POST", probe_post, "evil.example:8080", ui).await, 403, "foreign Host POST");
        assert_eq!(status(addr, "POST", probe_post, &local, "").await, 403, "POST without header");
        assert_eq!(status(addr, "POST", probe_post, &local, "X-Requested-With: curl\r\n").await, 403, "POST with wrong header");
        assert_ne!(status(addr, "POST", probe_post, &local, ui).await, 403, "POST with pos-ui header");
    }
}

#[cfg(test)]
mod tests {
    use super::is_local_host_name;

    #[test]
    fn only_local_names_and_ip_addresses_are_accepted_as_host() {
        for ok in ["localhost", "localhost:8080", "127.0.0.1:8080", "127.0.0.1", "pokladna.local", "Pokladna.Local:80", "[::1]", "[::1]:80"] {
            assert!(is_local_host_name(ok), "{ok}");
        }
        for bad in [
            "", "evil.example", "evil.example:80", "pokladna.local.evil.example",
            "127.0.0.1.evil.example", "[evil]", "[evil]:80", "[::1]evil.example",
            "localhost:notaport", "192.168.1.20", "[fe80::1]:8080",
        ] {
            assert!(!is_local_host_name(bad), "{bad}");
        }
    }
}
