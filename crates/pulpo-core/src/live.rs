//! The live bridge: the open app shares what is on screen (the open request with its
//! unsaved edits, the environment, the last response, the last flow run) with
//! `pulpo mcp`, so the developer's AI, whichever it is, sees what the person is doing.
//!
//! It is off until the person turns it on in the app. It listens on `127.0.0.1` only,
//! on a free port, and every call needs the token written to `.pulpo/live.json` of the
//! workspace (ignored by git, removed when the bridge stops). Calls from a web page
//! (with an `Origin` header) are refused. Secret values are masked by `pulpo mcp`
//! before anything reaches the AI.

use crate::local::ensure_local_dir;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

/// The file in `.pulpo/` that tells `pulpo mcp` where the bridge listens.
pub const LIVE_FILE: &str = "live.json";

/// Calls larger than this are refused (actions are tiny).
const MAX_ACTION: usize = 64 * 1024;

/// Where a running bridge listens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discovery {
    pub port: u16,
    pub token: String,
    pub pid: u32,
}

type Shared = Arc<Mutex<Map<String, Value>>>;

/// A running bridge; dropping it (or [`Live::stop`]) stops it and removes its file.
pub struct Live {
    pub address: std::net::SocketAddr,
    token: String,
    file: PathBuf,
    state: Shared,
    stop: Option<oneshot::Sender<()>>,
}

impl Live {
    /// Replaces one part of what the bridge shows (`app`, `lastFlowRun`…).
    pub fn set(&self, key: &str, value: Value) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.insert(key.to_string(), value);
    }

    pub fn stop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
            // Only our own file: another window may have started a bridge since.
            if read_discovery_file(&self.file).is_some_and(|d| d.token == self.token) {
                let _ = std::fs::remove_file(&self.file);
            }
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop();
    }
}

fn discovery_path(root: &Path) -> PathBuf {
    root.join(crate::local::LOCAL_DIR).join(LIVE_FILE)
}

fn read_discovery_file(file: &Path) -> Option<Discovery> {
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

/// The bridge of the app open on `root`, if it wrote one.
pub fn discovery(root: &Path) -> Option<Discovery> {
    read_discovery_file(&discovery_path(root))
}

fn reply(status: StatusCode, body: Value) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

async fn handle(
    req: Request<Incoming>,
    token: &str,
    state: &Shared,
    on_action: &(dyn Fn(Value) -> Result<(), String> + Send + Sync),
) -> Response<Full<Bytes>> {
    if req.headers().contains_key("origin") {
        return reply(
            StatusCode::FORBIDDEN,
            json!({ "error": "not for web pages" }),
        );
    }
    let authorized = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|t| t == token);
    if !authorized {
        return reply(StatusCode::UNAUTHORIZED, json!({ "error": "bad token" }));
    }
    let (method, path) = (
        req.method().as_str().to_string(),
        req.uri().path().to_string(),
    );
    match (method.as_str(), path.as_str()) {
        ("GET", "/state") => {
            let state = state.lock().unwrap_or_else(|e| e.into_inner()).clone();
            reply(StatusCode::OK, Value::Object(state))
        }
        ("POST", "/action") => {
            let Ok(body) = req.into_body().collect().await else {
                return reply(StatusCode::BAD_REQUEST, json!({ "error": "no body" }));
            };
            let body = body.to_bytes();
            if body.len() > MAX_ACTION {
                return reply(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    json!({ "error": "too large" }),
                );
            }
            let Ok(action) = serde_json::from_slice::<Value>(&body) else {
                return reply(StatusCode::BAD_REQUEST, json!({ "error": "not JSON" }));
            };
            match on_action(action) {
                Ok(()) => reply(StatusCode::OK, json!({ "ok": true })),
                Err(e) => reply(StatusCode::BAD_REQUEST, json!({ "error": e })),
            }
        }
        _ => reply(StatusCode::NOT_FOUND, json!({ "error": "unknown call" })),
    }
}

/// Starts the bridge for the workspace at `root`; actions (`{"action": "open_request",
/// "id": …}`) go to `on_action`.
pub async fn start(
    root: &Path,
    on_action: impl Fn(Value) -> Result<(), String> + Send + Sync + 'static,
) -> Result<Live, String> {
    let dir = ensure_local_dir(root).map_err(|e| e.to_string())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| e.to_string())?;
    let address = listener.local_addr().map_err(|e| e.to_string())?;
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let file = dir.join(LIVE_FILE);
    let found = Discovery {
        port: address.port(),
        token: token.clone(),
        pid: std::process::id(),
    };
    std::fs::write(
        &file,
        serde_json::to_string_pretty(&found).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("{}: {e}", file.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
    }
    let state: Shared = Arc::new(Mutex::new(Map::new()));
    let on_action: Arc<dyn Fn(Value) -> Result<(), String> + Send + Sync> = Arc::new(on_action);
    let (tx, mut rx) = oneshot::channel::<()>();
    let (shared, secret) = (state.clone(), token.clone());
    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                _ = &mut rx => break,
                a = listener.accept() => a,
            };
            let Ok((stream, _)) = accepted else { continue };
            let (state, token, on_action) = (shared.clone(), secret.clone(), on_action.clone());
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let (state, token, on_action) =
                        (state.clone(), token.clone(), on_action.clone());
                    async move {
                        Ok::<_, Infallible>(handle(req, &token, &state, on_action.as_ref()).await)
                    }
                });
                let io = hyper_util::rt::TokioIo::new(stream);
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(io, service)
                    .await;
            });
        }
    });
    Ok(Live {
        address,
        token,
        file,
        state,
        stop: Some(tx),
    })
}

const NOT_OPEN: &str = "The Pulpo app is not open on this workspace, or \"Let my AI see the app\" is off. Ask the person to open the workspace in Pulpo and turn it on (the ✦ button of the sidebar, \"Your AI\").";

async fn call(root: &Path, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    let found = discovery(root).ok_or(NOT_OPEN)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())?;
    let url = format!("http://127.0.0.1:{}{path}", found.port);
    let mut request = if method == "POST" {
        client
            .post(&url)
            .header("content-type", "application/json")
            .body(body.unwrap_or(Value::Null).to_string())
    } else {
        client.get(&url)
    };
    request = request.bearer_auth(&found.token);
    let response = request.send().await.map_err(|_| NOT_OPEN.to_string())?;
    let status = response.status();
    let text = response.text().await.map_err(|e| e.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if status.is_success() {
        Ok(value)
    } else if status == reqwest::StatusCode::UNAUTHORIZED {
        Err(NOT_OPEN.to_string())
    } else {
        Err(value
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("the app refused the call")
            .to_string())
    }
}

/// What the app open on `root` shows now.
pub async fn fetch_state(root: &Path) -> Result<Value, String> {
    call(root, "GET", "/state", None).await
}

/// Asks the app open on `root` to do something (open a request or a flow).
pub async fn send_action(root: &Path, action: Value) -> Result<(), String> {
    call(root, "POST", "/action", Some(action))
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn shares_the_state_and_takes_actions_with_the_token_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(fetch_state(root).await.unwrap_err().contains("not open"));

        let actions = Arc::new(Mutex::new(Vec::<Value>::new()));
        let seen = actions.clone();
        let mut live = start(root, move |a| {
            if a.get("action").and_then(|v| v.as_str()) == Some("open_request") {
                seen.lock().unwrap().push(a);
                Ok(())
            } else {
                Err("unknown action".into())
            }
        })
        .await
        .unwrap();
        live.set("app", json!({ "environment": "Dev" }));

        let found = discovery(root).unwrap();
        assert_eq!(found.port, live.address.port());
        assert!(root.join(".pulpo/.gitignore").is_file());

        let state = fetch_state(root).await.unwrap();
        assert_eq!(state["app"]["environment"], "Dev");
        send_action(
            root,
            json!({ "action": "open_request", "id": "01-a.pulpo.yaml" }),
        )
        .await
        .unwrap();
        assert_eq!(actions.lock().unwrap().len(), 1);
        assert_eq!(
            send_action(root, json!({ "action": "rm" }))
                .await
                .unwrap_err(),
            "unknown action"
        );

        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{}/state", found.port);
        let no_token = client.get(&url).send().await.unwrap();
        assert_eq!(no_token.status(), 401);
        let from_a_page = client
            .get(&url)
            .bearer_auth(&found.token)
            .header("Origin", "https://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(from_a_page.status(), 403);

        live.stop();
        assert!(discovery(root).is_none());
        assert!(fetch_state(root).await.is_err());
    }
}
