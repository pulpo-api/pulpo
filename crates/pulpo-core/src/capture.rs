//! Capturing traffic: Pulpo stands between an app and its API. The app points its base URL
//! to `http://localhost:<port>`, Pulpo forwards every call to the real API and keeps what
//! went through, so it can become requests and a flow (through the HAR path).
//!
//! No certificates: the app talks plain HTTP to Pulpo on this machine, and Pulpo talks to
//! the API as any client. With `cors`, a front end on another local port works against a
//! remote API (Pulpo answers preflights and adds the CORS headers). With `lan`, a phone on
//! the same network can use it too (off by default: it opens the port to the network).

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

/// Bodies longer than this are cut in what is kept (the app still gets them whole).
const MAX_KEPT_BODY: usize = 200_000;

/// Headers left out of what is kept: browsers and proxies add them on their own.
pub fn noisy_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("sec-")
        || lower.starts_with("x-forwarded-")
        || matches!(
            lower.as_str(),
            "host"
                | "connection"
                | "content-length"
                | "accept-encoding"
                | "accept-language"
                | "user-agent"
                | "referer"
                | "origin"
                | "cookie"
                | "priority"
                | "dnt"
                | "pragma"
                | "cache-control"
                | "upgrade-insecure-requests"
                | "via"
                | "forwarded"
                | "te"
                | "keep-alive"
        )
}

/// Hop-by-hop headers, never forwarded.
fn hop_by_hop(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "connection"
            | "keep-alive"
            | "proxy-connection"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "host"
            | "content-length"
    )
}

/// One call that went through.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Captured {
    pub id: u64,
    /// ISO 8601, UTC.
    pub at: String,
    pub method: String,
    /// The real URL it went to.
    pub url: String,
    /// Request headers worth keeping (no browser noise).
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// 0 when the API could not be reached.
    pub status: u16,
    pub response_headers: Vec<(String, String)>,
    pub response_body: String,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `2026-11-28T10:30:00.123Z`.
pub fn iso_now() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60,
        now.subsec_millis()
    )
}

fn kept(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text);
    if text.len() <= MAX_KEPT_BODY {
        return text.into_owned();
    }
    let mut end = MAX_KEPT_BODY;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// A running capture; dropping it (or [`Capture::stop`]) stops it.
pub struct Capture {
    pub address: std::net::SocketAddr,
    stop: Option<oneshot::Sender<()>>,
}

impl Capture {
    pub fn stop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What a capture listens for and where it forwards.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureOptions {
    /// The real API, e.g. `https://dev-bs.medy.cl`.
    pub target: String,
    /// 0 = any free port.
    pub port: u16,
    #[serde(default = "yes")]
    pub cors: bool,
    #[serde(default)]
    pub lan: bool,
}

fn yes() -> bool {
    true
}

fn cors_headers(
    builder: hyper::http::response::Builder,
    origin: &str,
) -> hyper::http::response::Builder {
    builder
        .header(
            "access-control-allow-origin",
            if origin.is_empty() { "*" } else { origin },
        )
        .header("access-control-allow-credentials", "true")
        .header(
            "access-control-allow-methods",
            "GET, POST, PUT, PATCH, DELETE, OPTIONS, HEAD",
        )
        .header(
            "access-control-allow-headers",
            "*, authorization, content-type",
        )
        .header("access-control-expose-headers", "*")
        .header("vary", "Origin")
}

/// Starts forwarding `http://127.0.0.1:<port>/…` to `target/…`; each call goes to `on_call`.
pub async fn start(
    options: &CaptureOptions,
    on_call: impl Fn(Captured) + Send + Sync + 'static,
) -> Result<Capture, String> {
    let target = options.target.trim().trim_end_matches('/').to_string();
    let parsed = reqwest::Url::parse(&target).map_err(|e| format!("target {target}: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "target {target}: use an http:// or https:// address"
        ));
    }
    let host = if options.lan { "0.0.0.0" } else { "127.0.0.1" };
    let listener = TcpListener::bind((host, options.port))
        .await
        .map_err(|e| format!("port {}: {e}", options.port))?;
    let address = listener.local_addr().map_err(|e| e.to_string())?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;
    let shared = Arc::new((target, client, options.cors, AtomicU64::new(0), on_call));
    let (tx, mut rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                _ = &mut rx => break,
                a = listener.accept() => a,
            };
            let Ok((stream, _)) = accepted else { continue };
            let shared = shared.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let shared = shared.clone();
                    async move {
                        let (target, client, cors, counter, on_call) = &*shared;
                        Ok::<_, Infallible>(
                            forward(req, target, client, *cors, counter, on_call).await,
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    Ok(Capture {
        address,
        stop: Some(tx),
    })
}

async fn forward(
    req: Request<Incoming>,
    target: &str,
    client: &reqwest::Client,
    cors: bool,
    counter: &AtomicU64,
    on_call: &(impl Fn(Captured) + Send + Sync),
) -> Response<Full<Bytes>> {
    let origin = req
        .headers()
        .get("origin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let method = req.method().as_str().to_string();
    // A browser's preflight is answered here: the API never sees it, nor is it kept.
    if cors && method == "OPTIONS" && req.headers().contains_key("access-control-request-method") {
        return cors_headers(Response::builder().status(204), &origin)
            .body(Full::new(Bytes::new()))
            .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())));
    }
    let path = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/")
        .to_string();
    let url = format!("{target}{path}");
    let headers: Vec<(String, String)> = req
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    let body = req
        .into_body()
        .collect()
        .await
        .map(|b| b.to_bytes())
        .unwrap_or_default();

    let mut call = Captured {
        id: counter.fetch_add(1, Ordering::SeqCst) + 1,
        at: iso_now(),
        method: method.clone(),
        url: url.clone(),
        headers: headers
            .iter()
            .filter(|(k, _)| !noisy_header(k))
            .cloned()
            .collect(),
        body: kept(&body),
        ..Default::default()
    };
    let started = Instant::now();
    let mut outgoing = client.request(
        reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET),
        &url,
    );
    for (k, v) in &headers {
        // The API's own host; origin and referer would point at Pulpo's port.
        if !hop_by_hop(k)
            && !(cors && matches!(k.to_ascii_lowercase().as_str(), "origin" | "referer"))
        {
            outgoing = outgoing.header(k, v);
        }
    }
    let result = outgoing.body(body.to_vec()).send().await;
    call.duration_ms = started.elapsed().as_millis() as u64;
    let response = match result {
        Ok(answer) => {
            let status = answer.status().as_u16();
            let answer_headers: Vec<(String, String)> = answer
                .headers()
                .iter()
                .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
                .collect();
            let bytes = answer.bytes().await.unwrap_or_default();
            call.duration_ms = started.elapsed().as_millis() as u64;
            call.status = status;
            call.response_headers = answer_headers.clone();
            call.response_body = kept(&bytes);
            let mut builder = Response::builder().status(status);
            for (k, v) in &answer_headers {
                let lower = k.to_ascii_lowercase();
                // reqwest already decoded the body; CORS is Pulpo's when it opens it.
                if hop_by_hop(k)
                    || lower == "content-encoding"
                    || (cors && lower.starts_with("access-control-"))
                {
                    continue;
                }
                builder = builder.header(k, v);
            }
            if cors {
                builder = cors_headers(builder, &origin);
            }
            builder
                .body(Full::new(bytes))
                .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
        }
        Err(e) => {
            let message = format!("Pulpo could not reach {target}: {e}");
            call.error = Some(message.clone());
            let mut builder = Response::builder()
                .status(502)
                .header("content-type", "text/plain");
            if cors {
                builder = cors_headers(builder, &origin);
            }
            builder
                .body(Full::new(Bytes::from(message)))
                .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
        }
    };
    on_call(call);
    response
}

/// Captured calls as a HAR document, for `flow_from_har` or any HAR tool.
pub fn to_har(calls: &[Captured]) -> Value {
    let entries: Vec<Value> = calls
        .iter()
        .map(|c| {
            let header_list = |list: &[(String, String)]| -> Vec<Value> {
                list.iter().map(|(k, v)| json!({ "name": k, "value": v })).collect()
            };
            let mime = |list: &[(String, String)]| {
                list.iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default()
            };
            let mut request = json!({
                "method": c.method, "url": c.url, "httpVersion": "HTTP/1.1",
                "headers": header_list(&c.headers), "queryString": [], "cookies": [],
                "headersSize": -1, "bodySize": c.body.len(),
            });
            if !c.body.is_empty() {
                request["postData"] = json!({ "mimeType": mime(&c.headers), "text": c.body });
            }
            json!({
                "startedDateTime": c.at,
                "time": c.duration_ms,
                "request": request,
                "response": {
                    "status": c.status, "statusText": "", "httpVersion": "HTTP/1.1",
                    "headers": header_list(&c.response_headers), "cookies": [],
                    "content": { "size": c.response_body.len(), "mimeType": mime(&c.response_headers), "text": c.response_body },
                    "redirectURL": "", "headersSize": -1, "bodySize": c.response_body.len(),
                },
                "cache": {}, "timings": { "send": 0, "wait": c.duration_ms, "receive": 0 },
            })
        })
        .collect();
    json!({ "log": { "version": "1.2", "creator": { "name": "Pulpo", "version": crate::VERSION }, "entries": entries } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A small API: echoes the request and sets a CORS header of its own.
    async fn api() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(|req: Request<Incoming>| async move {
                        let method = req.method().to_string();
                        let path = req.uri().to_string();
                        let auth = req
                            .headers()
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        let host = req
                            .headers()
                            .get("host")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        let body = req.into_body().collect().await.unwrap().to_bytes();
                        let answer = json!({ "method": method, "path": path, "auth": auth, "host": host,
                                             "body": String::from_utf8_lossy(&body), "token": "tok-123456789" });
                        Ok::<_, Infallible>(
                            Response::builder()
                                .status(if path.contains("missing") { 404 } else { 200 })
                                .header("content-type", "application/json")
                                .header("access-control-allow-origin", "https://only.example")
                                .body(Full::new(Bytes::from(answer.to_string())))
                                .unwrap(),
                        )
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        url
    }

    #[tokio::test]
    async fn forwards_keeps_and_opens_cors() {
        let target = api().await;
        let seen = Arc::new(Mutex::new(Vec::<Captured>::new()));
        let log = seen.clone();
        let mut capture = start(
            &CaptureOptions {
                target: target.clone(),
                port: 0,
                cors: true,
                lan: false,
            },
            move |c| log.lock().unwrap().push(c),
        )
        .await
        .unwrap();
        let base = format!("http://{}", capture.address);
        let client = reqwest::Client::new();

        // A preflight is answered by Pulpo, not forwarded nor kept.
        let pre = client
            .request(reqwest::Method::OPTIONS, format!("{base}/api/login"))
            .header("Origin", "http://localhost:5173")
            .header("Access-Control-Request-Method", "POST")
            .send()
            .await
            .unwrap();
        assert_eq!(pre.status(), 204);
        assert_eq!(
            pre.headers()["access-control-allow-origin"],
            "http://localhost:5173"
        );

        let answer = client
            .post(format!("{base}/api/login?x=1"))
            .header("Origin", "http://localhost:5173")
            .header("User-Agent", "Mozilla/5.0")
            .header("Authorization", "Bearer abc")
            .header("Content-Type", "application/json")
            .body(r#"{"user":"ana"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), 200);
        assert_eq!(
            answer.headers()["access-control-allow-origin"],
            "http://localhost:5173",
            "Pulpo's CORS, not the API's"
        );
        let echoed: Value = serde_json::from_str(&answer.text().await.unwrap()).unwrap();
        assert_eq!(echoed["path"], "/api/login?x=1");
        assert_eq!(echoed["auth"], "Bearer abc");
        assert_eq!(echoed["body"], r#"{"user":"ana"}"#);
        assert!(
            target.ends_with(echoed["host"].as_str().unwrap()),
            "the API sees its own host"
        );

        let missing = client.get(format!("{base}/missing")).send().await.unwrap();
        assert_eq!(missing.status(), 404, "statuses pass through");

        let calls = seen.lock().unwrap().clone();
        assert_eq!(calls.len(), 2);
        let login = &calls[0];
        assert_eq!(login.method, "POST");
        assert_eq!(login.url, format!("{target}/api/login?x=1"));
        assert!(login
            .headers
            .iter()
            .any(|(k, v)| k == "authorization" && v == "Bearer abc"));
        assert!(
            !login
                .headers
                .iter()
                .any(|(k, _)| k == "user-agent" || k == "origin"),
            "{:?}",
            login.headers
        );
        assert!(login.response_body.contains("tok-123456789"));
        assert!(
            login.at.ends_with('Z') && login.at.len() == 24,
            "{}",
            login.at
        );

        // Into a HAR, and from there into requests and a flow.
        let har = to_har(&calls);
        assert_eq!(
            har["log"]["entries"][0]["request"]["postData"]["text"],
            r#"{"user":"ana"}"#
        );
        let dir = tempfile::tempdir().unwrap();
        crate::collection::init_workspace(dir.path(), "Shop").unwrap();
        let made =
            crate::har_flow::flow_from_har(dir.path(), &har.to_string(), "Captured", "").unwrap();
        assert_eq!(made.requests, 2);

        capture.stop();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            reqwest::Client::new()
                .get(format!("{base}/api"))
                .send()
                .await
                .is_err(),
            "stopped"
        );
    }

    #[tokio::test]
    async fn says_when_the_api_is_not_there() {
        let seen = Arc::new(Mutex::new(Vec::<Captured>::new()));
        let log = seen.clone();
        let capture = start(
            &CaptureOptions {
                target: "http://127.0.0.1:9".into(),
                port: 0,
                cors: false,
                lan: false,
            },
            move |c| log.lock().unwrap().push(c),
        )
        .await
        .unwrap();
        let answer = reqwest::get(format!("http://{}/x", capture.address))
            .await
            .unwrap();
        assert_eq!(answer.status(), 502);
        assert!(seen.lock().unwrap()[0]
            .error
            .as_deref()
            .unwrap()
            .contains("could not reach"));
        assert!(start(
            &CaptureOptions {
                target: "ftp://x".into(),
                port: 0,
                cors: true,
                lan: false
            },
            |_| {}
        )
        .await
        .is_err());
    }
}
