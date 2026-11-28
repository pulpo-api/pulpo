//! Signing in to GitHub or GitLab with a code (OAuth 2.0 device flow), as `gh auth login`
//! does: Pulpo shows a short code, the person types it on the provider's page and
//! authorizes; no server of Pulpo's and no client secret. It needs Pulpo's OAuth app id
//! (`client_id`), which is public: registered once in the `pulpo-api` organization.

use crate::git_accounts::GitProvider;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Pulpo's OAuth apps. Empty until registered in `pulpo-api`; a build can set them with
/// `PULPO_GITHUB_CLIENT_ID` / `PULPO_GITLAB_CLIENT_ID`, and so can the environment.
const GITHUB_CLIENT_ID: Option<&str> = option_env!("PULPO_GITHUB_CLIENT_ID");
const GITLAB_CLIENT_ID: Option<&str> = option_env!("PULPO_GITLAB_CLIENT_ID");

pub fn client_id(provider: GitProvider) -> Option<String> {
    let (var, built) = match provider {
        GitProvider::Github => ("PULPO_GITHUB_CLIENT_ID", GITHUB_CLIENT_ID),
        GitProvider::Gitlab => ("PULPO_GITLAB_CLIENT_ID", GITLAB_CLIENT_ID),
        _ => return None,
    };
    std::env::var(var)
        .ok()
        .or_else(|| built.map(str::to_string))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Where the device flow lives on a host: `https://github.com`, `https://gitlab.com`.
fn endpoints(provider: GitProvider, base: &str) -> Result<(String, String, &'static str), String> {
    let base = base.trim_end_matches('/');
    match provider {
        GitProvider::Github => Ok((
            format!("{base}/login/device/code"),
            format!("{base}/login/oauth/access_token"),
            "repo read:user user:email",
        )),
        GitProvider::Gitlab => Ok((
            format!("{base}/oauth/authorize_device"),
            format!("{base}/oauth/token"),
            "api read_user",
        )),
        _ => Err("this provider has no sign-in with a code".into()),
    }
}

/// What the person sees: the code and where to type it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStart {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    /// The page with the code already filled in, when the provider gives it.
    #[serde(default)]
    pub verification_uri_complete: String,
    /// Seconds between checks.
    pub interval: u64,
    pub expires_in: u64,
}

/// An OAuth token pair, kept in the keychain as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub refresh_token: String,
    /// Unix seconds; 0 = does not expire (GitHub's).
    #[serde(default)]
    pub expires_at: u64,
}

impl Tokens {
    /// Whether it should be renewed before use (one minute of margin).
    pub fn expiring(&self) -> bool {
        self.expires_at != 0 && now() + 60 >= self.expires_at && !self.refresh_token.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Poll {
    /// Not authorized yet: ask again after `interval` seconds.
    Pending,
    /// Too fast: wait five seconds more each time.
    SlowDown,
    Done(Tokens),
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(crate::http::USER_AGENT)
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())
}

async fn post(url: &str, form: &[(&str, &str)]) -> Result<(u16, Value), String> {
    let response = client()?
        .post(url)
        .header("accept", "application/json")
        .form(form)
        .send()
        .await
        .map_err(|e| format!("could not reach {url}: {e}"))?;
    let status = response.status().as_u16();
    let text = response.text().await.map_err(|e| e.to_string())?;
    let body = serde_json::from_str(&text)
        .map_err(|_| format!("unexpected answer from {url} ({status})"))?;
    Ok((status, body))
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn tokens_from(v: &Value) -> Tokens {
    let expires_in = v.get("expires_in").and_then(Value::as_u64).unwrap_or(0);
    Tokens {
        access_token: text(v, "access_token"),
        refresh_token: text(v, "refresh_token"),
        expires_at: if expires_in == 0 {
            0
        } else {
            now() + expires_in
        },
    }
}

/// Asks the provider for a code. `base` is `https://github.com` or the company's server.
pub async fn start(
    provider: GitProvider,
    base: &str,
    client_id: &str,
) -> Result<DeviceStart, String> {
    let (device_url, _, scope) = endpoints(provider, base)?;
    let (status, body) = post(&device_url, &[("client_id", client_id), ("scope", scope)]).await?;
    if status >= 400 || body.get("error").is_some() {
        let why = [text(&body, "error_description"), text(&body, "error")]
            .into_iter()
            .find(|t| !t.is_empty())
            .unwrap_or_else(|| status.to_string());
        return Err(format!("the provider did not give a code: {why}"));
    }
    Ok(DeviceStart {
        device_code: text(&body, "device_code"),
        user_code: text(&body, "user_code"),
        verification_uri: text(&body, "verification_uri"),
        verification_uri_complete: text(&body, "verification_uri_complete"),
        interval: body
            .get("interval")
            .and_then(Value::as_u64)
            .unwrap_or(5)
            .max(1),
        expires_in: body
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(900),
    })
}

/// Checks once whether the person authorized the code.
pub async fn poll(
    provider: GitProvider,
    base: &str,
    client_id: &str,
    device_code: &str,
) -> Result<Poll, String> {
    let (_, token_url, _) = endpoints(provider, base)?;
    let (_, body) = post(
        &token_url,
        &[
            ("client_id", client_id),
            ("device_code", device_code),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ],
    )
    .await?;
    match text(&body, "error").as_str() {
        "" if !text(&body, "access_token").is_empty() => Ok(Poll::Done(tokens_from(&body))),
        "authorization_pending" => Ok(Poll::Pending),
        "slow_down" => Ok(Poll::SlowDown),
        "expired_token" => Err("the code expired: start again".into()),
        "access_denied" => Err("the sign-in was cancelled on the provider's page".into()),
        other => Err(format!(
            "the provider refused the sign-in: {}",
            if other.is_empty() { "no token" } else { other }
        )),
    }
}

/// Renews an expiring token (GitLab's last two hours).
pub async fn refresh(
    provider: GitProvider,
    base: &str,
    client_id: &str,
    tokens: &Tokens,
) -> Result<Tokens, String> {
    let (_, token_url, _) = endpoints(provider, base)?;
    let (status, body) = post(
        &token_url,
        &[
            ("client_id", client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", &tokens.refresh_token),
        ],
    )
    .await?;
    if status >= 400 || text(&body, "access_token").is_empty() {
        return Err("the sign-in expired: connect the account again".into());
    }
    let mut renewed = tokens_from(&body);
    if renewed.refresh_token.is_empty() {
        renewed.refresh_token = tokens.refresh_token.clone();
    }
    Ok(renewed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Incoming;
    use hyper::{Request, Response};
    use serde_json::json;
    use std::convert::Infallible;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    /// A provider that gives a code, says "pending" `pending` times, then a token.
    async fn fake_provider(pending: usize, expires_in: u64) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let polls = Arc::new(AtomicUsize::new(0));
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (log, polls) = (log.clone(), polls.clone());
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                        let (log, polls) = (log.clone(), polls.clone());
                        async move {
                            let path = req.uri().path().to_string();
                            let body = String::from_utf8(
                                req.into_body().collect().await.unwrap().to_bytes().to_vec(),
                            )
                            .unwrap();
                            log.lock().unwrap().push(format!("{path} {body}"));
                            let (status, answer) = if path.ends_with("/device/code")
                                || path.ends_with("/authorize_device")
                            {
                                (
                                    200,
                                    json!({ "device_code": "dev-1", "user_code": "ABCD-1234", "verification_uri": "https://example.com/device", "interval": 5, "expires_in": 900 }),
                                )
                            } else if body.contains("refresh_token") {
                                (
                                    200,
                                    json!({ "access_token": "access-2", "expires_in": 7200 }),
                                )
                            } else if polls.fetch_add(1, Ordering::SeqCst) < pending {
                                (400, json!({ "error": "authorization_pending" }))
                            } else {
                                (
                                    200,
                                    json!({ "access_token": "access-1", "refresh_token": "refresh-1", "expires_in": expires_in }),
                                )
                            };
                            let mut response =
                                Response::new(Full::new(Bytes::from(answer.to_string())));
                            *response.status_mut() = hyper::StatusCode::from_u16(status).unwrap();
                            Ok::<_, Infallible>(response)
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        (base, seen)
    }

    #[tokio::test]
    async fn github_gives_a_code_then_a_token_once_authorized() {
        let (base, seen) = fake_provider(1, 0).await;
        let code = start(GitProvider::Github, &base, "app-id").await.unwrap();
        assert_eq!((code.user_code.as_str(), code.interval), ("ABCD-1234", 5));
        assert_eq!(
            poll(GitProvider::Github, &base, "app-id", &code.device_code)
                .await
                .unwrap(),
            Poll::Pending
        );
        let Poll::Done(tokens) = poll(GitProvider::Github, &base, "app-id", "dev-1")
            .await
            .unwrap()
        else {
            panic!("expected a token");
        };
        assert_eq!(tokens.access_token, "access-1");
        assert_eq!(tokens.expires_at, 0, "GitHub's do not expire");
        let asked = seen.lock().unwrap().clone();
        assert!(
            asked[0].starts_with("/login/device/code client_id=app-id&scope=repo"),
            "{asked:?}"
        );
        assert!(
            asked[1].contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code")
        );
    }

    #[tokio::test]
    async fn gitlab_tokens_are_renewed_before_they_expire() {
        let (base, seen) = fake_provider(0, 30).await;
        start(GitProvider::Gitlab, &base, "gl-app").await.unwrap();
        let Poll::Done(tokens) = poll(GitProvider::Gitlab, &base, "gl-app", "dev-1")
            .await
            .unwrap()
        else {
            panic!("expected a token");
        };
        assert!(tokens.expiring(), "30 s left: renew it");
        let renewed = refresh(GitProvider::Gitlab, &base, "gl-app", &tokens)
            .await
            .unwrap();
        assert_eq!(renewed.access_token, "access-2");
        assert_eq!(
            renewed.refresh_token, "refresh-1",
            "kept when not sent again"
        );
        assert!(!renewed.expiring());
        assert!(seen.lock().unwrap()[0].starts_with("/oauth/authorize_device"));
    }

    #[test]
    fn only_github_and_gitlab_and_only_with_an_app_id() {
        assert!(client_id(GitProvider::Bitbucket).is_none());
        assert!(endpoints(GitProvider::Gitea, "https://x").is_err());
        let tokens: Tokens = serde_json::from_str(r#"{"accessToken":"a"}"#).unwrap();
        assert!(!tokens.expiring());
    }
}
