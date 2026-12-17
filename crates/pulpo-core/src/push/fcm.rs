//! FCM for web clients: Pulpo registers in a team's Firebase as Chrome would, gets an
//! FCM token for the backend, and listens on Google's MCS connection.
//!
//! The steps (the same a browser takes, all public endpoints):
//! 1. GCM check-in (`android.clients.google.com/checkin`): a device id and its secret.
//! 2. GCM registration (`c2dm/register3`): a GCM token, the end of a push endpoint.
//! 3. Firebase installation (`firebaseinstallations.googleapis.com`): an auth token for
//!    the Firebase project.
//! 4. FCM registration (`fcmregistrations.googleapis.com`) with the web push keys: the
//!    FCM token the backend sends to.
//! 5. Listening: TLS to `mtalk.google.com:5228`, login, and `DataMessageStanza`s whose
//!    body is encrypted with `aesgcm` for our keys.
//!
//! Written after reading the MIT crate `fcm-push-listener` (not a dependency: it brings
//! OpenSSL and a protobuf compiler).

use std::sync::Arc;
use std::time::{Duration, Instant};

use prost::Message as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{b64, decrypt, now_ms, PushKeys, PushMessage};

/// The Firebase project of a team, as its web config gives it (it travels in git: none of
/// it is secret).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirebaseConfig {
    pub project_id: String,
    pub api_key: String,
    pub app_id: String,
    /// The public VAPID key of the project (Cloud Messaging → Web Push certificates).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vapid_key: Option<String>,
}

/// Pulpo registered as a device in a Firebase project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FcmRegistration {
    pub project_id: String,
    pub app_id: String,
    /// What the backend sends to (`{{pushToken}}`).
    pub token: String,
    pub android_id: u64,
    pub security_token: u64,
    pub keys: PushKeys,
}

mod proto {
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ChromeBuildProto {
        #[prost(int32, optional, tag = "1")]
        pub platform: Option<i32>,
        #[prost(string, optional, tag = "2")]
        pub chrome_version: Option<String>,
        #[prost(int32, optional, tag = "3")]
        pub channel: Option<i32>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct AndroidCheckinProto {
        #[prost(int32, optional, tag = "12")]
        pub r#type: Option<i32>,
        #[prost(message, optional, tag = "13")]
        pub chrome_build: Option<ChromeBuildProto>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct AndroidCheckinRequest {
        #[prost(int64, optional, tag = "2")]
        pub id: Option<i64>,
        #[prost(message, required, tag = "4")]
        pub checkin: AndroidCheckinProto,
        #[prost(fixed64, optional, tag = "13")]
        pub security_token: Option<u64>,
        #[prost(int32, optional, tag = "14")]
        pub version: Option<i32>,
        #[prost(int32, optional, tag = "22")]
        pub user_serial_number: Option<i32>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct AndroidCheckinResponse {
        #[prost(bool, optional, tag = "1")]
        pub stats_ok: Option<bool>,
        #[prost(fixed64, optional, tag = "7")]
        pub android_id: Option<u64>,
        #[prost(fixed64, optional, tag = "8")]
        pub security_token: Option<u64>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Setting {
        #[prost(string, required, tag = "1")]
        pub name: String,
        #[prost(string, required, tag = "2")]
        pub value: String,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct LoginRequest {
        #[prost(string, required, tag = "1")]
        pub id: String,
        #[prost(string, required, tag = "2")]
        pub domain: String,
        #[prost(string, required, tag = "3")]
        pub user: String,
        #[prost(string, required, tag = "4")]
        pub resource: String,
        #[prost(string, required, tag = "5")]
        pub auth_token: String,
        #[prost(string, optional, tag = "6")]
        pub device_id: Option<String>,
        #[prost(message, repeated, tag = "8")]
        pub setting: Vec<Setting>,
        #[prost(string, repeated, tag = "10")]
        pub received_persistent_id: Vec<String>,
        #[prost(bool, optional, tag = "12")]
        pub adaptive_heartbeat: Option<bool>,
        #[prost(bool, optional, tag = "14")]
        pub use_rmq2: Option<bool>,
        #[prost(int32, optional, tag = "16")]
        pub auth_service: Option<i32>,
        #[prost(int32, optional, tag = "17")]
        pub network_type: Option<i32>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ErrorInfo {
        #[prost(int32, required, tag = "1")]
        pub code: i32,
        #[prost(string, optional, tag = "2")]
        pub message: Option<String>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct LoginResponse {
        #[prost(string, required, tag = "1")]
        pub id: String,
        #[prost(message, optional, tag = "3")]
        pub error: Option<ErrorInfo>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct AppData {
        #[prost(string, required, tag = "1")]
        pub key: String,
        #[prost(string, required, tag = "2")]
        pub value: String,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct DataMessageStanza {
        #[prost(string, optional, tag = "2")]
        pub id: Option<String>,
        #[prost(string, required, tag = "3")]
        pub from: String,
        #[prost(string, required, tag = "5")]
        pub category: String,
        #[prost(message, repeated, tag = "7")]
        pub app_data: Vec<AppData>,
        #[prost(string, optional, tag = "9")]
        pub persistent_id: Option<String>,
        #[prost(bytes = "vec", optional, tag = "21")]
        pub raw_data: Option<Vec<u8>>,
    }
}

const CHECKIN_URL: &str = "https://android.clients.google.com/checkin";
const REGISTER_URL: &str = "https://android.clients.google.com/c2dm/register3";
const INSTALLATIONS_URL: &str = "https://firebaseinstallations.googleapis.com/v1";
const REGISTRATIONS_URL: &str = "https://fcmregistrations.googleapis.com/v1";
const MCS_HOST: &str = "mtalk.google.com";
const MCS_PORT: u16 = 5228;
/// Chrome's own key for web push registrations in GCM.
const SERVER_KEY: &str =
    "BDOU99-h67HcA6JeFXHbSNMu7e2yNNu3RzoMj8TM4W88jITfq7ZmPvIM1Iv-4_l2LxQcYwhqby2xGpWwzjfAnG4";
const CHROME_VERSION: &str = "63.0.3234.0";

const MCS_VERSION: u8 = 41;
const TAG_HEARTBEAT_PING: u8 = 0;
const TAG_HEARTBEAT_ACK: u8 = 1;
const TAG_LOGIN_REQUEST: u8 = 2;
const TAG_LOGIN_RESPONSE: u8 = 3;
const TAG_CLOSE: u8 = 4;
const TAG_DATA_MESSAGE: u8 = 8;

const WAIT: Duration = Duration::from_secs(20);
/// Pulpo pings this often; with no answer for twice as long the connection is dead.
const PING_EVERY: Duration = Duration::from_secs(600);

/// A Google API error as one line: its `error.message` when it gives one.
fn google_error(what: &str, status: u16, text: &str) -> String {
    let detail = serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| text.chars().take(200).collect());
    format!("{what} answered {status}: {detail}")
}

async fn post(request: reqwest::RequestBuilder, what: &str) -> Result<(u16, bytes::Bytes), String> {
    let response = request
        .timeout(WAIT)
        .send()
        .await
        .map_err(|e| format!("could not reach {what}: {e}"))?;
    let status = response.status().as_u16();
    let body = response
        .bytes()
        .await
        .map_err(|e| format!("{what} did not answer: {e}"))?;
    if !(200..300).contains(&status) {
        return Err(google_error(what, status, &String::from_utf8_lossy(&body)));
    }
    Ok((status, body))
}

/// Step 1: a device id and its secret (new, or refreshed when given).
async fn checkin(http: &reqwest::Client, device: Option<(u64, u64)>) -> Result<(u64, u64), String> {
    let request = proto::AndroidCheckinRequest {
        id: device.map(|(id, _)| id as i64),
        security_token: device.map(|(_, token)| token),
        version: Some(3),
        user_serial_number: Some(0),
        checkin: proto::AndroidCheckinProto {
            r#type: Some(3),
            chrome_build: Some(proto::ChromeBuildProto {
                platform: Some(2),
                chrome_version: Some(CHROME_VERSION.into()),
                channel: Some(1),
            }),
        },
    };
    let (_, body) = post(
        http.post(CHECKIN_URL)
            .header("Content-Type", "application/x-protobuf")
            .body(request.encode_to_vec()),
        "the GCM check-in",
    )
    .await?;
    let response = proto::AndroidCheckinResponse::decode(body)
        .map_err(|e| format!("the GCM check-in answered something unreadable: {e}"))?;
    match (response.android_id, response.security_token) {
        (Some(id), Some(token)) if id != 0 => Ok((id, token)),
        _ => Err("the GCM check-in gave no device id".into()),
    }
}

/// Step 2: the GCM token.
async fn gcm_register(
    http: &reqwest::Client,
    (android_id, security_token): (u64, u64),
) -> Result<String, String> {
    let app = format!("wp:receiver.push.com#{}", uuid::Uuid::new_v4());
    let device = android_id.to_string();
    let (_, body) = post(
        http.post(REGISTER_URL)
            .header(
                "Authorization",
                format!("AidLogin {android_id}:{security_token}"),
            )
            .form(&[
                ("app", "org.chromium.linux"),
                ("X-subtype", app.as_str()),
                ("device", device.as_str()),
                ("sender", SERVER_KEY),
            ]),
        "the GCM registration",
    )
    .await?;
    let text = String::from_utf8_lossy(&body);
    match text.trim().split_once('=') {
        Some(("token", token)) if !token.is_empty() => Ok(token.to_string()),
        Some(("Error", why)) => Err(format!("the GCM registration refused: {why}")),
        _ => Err(format!("the GCM registration answered: {text}")),
    }
}

/// A Firebase installation id: 17 random bytes, the first one `0111xxxx`.
fn new_fid() -> String {
    let mut fid = [0u8; 17];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut fid);
    fid[0] = 0b0111_0000 | (fid[0] & 0x0f);
    b64(&fid)
}

/// Step 3: the auth token of a new Firebase installation.
async fn installation_token(
    http: &reqwest::Client,
    config: &FirebaseConfig,
) -> Result<String, String> {
    let body = json!({ "appId": config.app_id, "authVersion": "FIS_v2", "fid": new_fid(), "sdkVersion": "w:0.6.4" });
    let heartbeat = b64(br#"{"heartbeats":[],"version":2}"#);
    let (_, answer) = post(
        http.post(format!(
            "{INSTALLATIONS_URL}/projects/{}/installations",
            config.project_id
        ))
        .header("Content-Type", "application/json")
        .header("x-goog-api-key", &config.api_key)
        .header("x-firebase-client", heartbeat)
        .body(body.to_string()),
        "Firebase installations",
    )
    .await?;
    let value: Value = serde_json::from_slice(&answer).unwrap_or(Value::Null);
    value
        .pointer("/authToken/token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "Firebase installations gave no auth token".into())
}

/// Step 4: the FCM token for our keys.
async fn fcm_token(
    http: &reqwest::Client,
    config: &FirebaseConfig,
    installation: &str,
    gcm_token: &str,
    keys: &PushKeys,
) -> Result<String, String> {
    let mut web = json!({
        "endpoint": format!("https://fcm.googleapis.com/fcm/send/{gcm_token}"),
        "auth": keys.auth,
        "p256dh": keys.public_key,
    });
    if let Some(vapid) = config.vapid_key.as_deref().filter(|v| !v.trim().is_empty()) {
        web["applicationPubKey"] = json!(vapid.trim());
    }
    let (_, answer) = post(
        http.post(format!(
            "{REGISTRATIONS_URL}/projects/{}/registrations",
            config.project_id
        ))
        .header("Content-Type", "application/json")
        .header("x-goog-api-key", &config.api_key)
        .header("x-goog-firebase-installations-auth", installation)
        .body(json!({ "web": web }).to_string()),
        "FCM registrations",
    )
    .await?;
    let value: Value = serde_json::from_slice(&answer).unwrap_or(Value::Null);
    value
        .get("token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "FCM registrations gave no token".into())
}

/// Registers Pulpo as a device in the Firebase project: steps 1 to 4.
pub async fn fcm_register(config: &FirebaseConfig) -> Result<FcmRegistration, String> {
    for (name, value) in [
        ("projectId", &config.project_id),
        ("apiKey", &config.api_key),
        ("appId", &config.app_id),
    ] {
        if value.trim().is_empty() {
            return Err(format!("the Firebase config has no {name}"));
        }
    }
    let http = reqwest::Client::new();
    let device = checkin(&http, None).await?;
    let gcm_token = gcm_register(&http, device).await?;
    let installation = installation_token(&http, config).await?;
    let keys = PushKeys::generate();
    let token = fcm_token(&http, config, &installation, &gcm_token, &keys).await?;
    Ok(FcmRegistration {
        project_id: config.project_id.clone(),
        app_id: config.app_id.clone(),
        token,
        android_id: device.0,
        security_token: device.1,
        keys,
    })
}

// ------------------------------------------------------------------ MCS (step 5)

fn frame(tag: u8, message: &impl prost::Message) -> Vec<u8> {
    let mut out = vec![tag];
    message
        .encode_length_delimited(&mut out)
        .expect("a Vec grows");
    out
}

/// One `tag | varint length | body` off the front of `buffer`, when it is all there.
fn take_frame(buffer: &mut Vec<u8>) -> Result<Option<(u8, Vec<u8>)>, String> {
    let Some(&tag) = buffer.first() else {
        return Ok(None);
    };
    let mut size = 0usize;
    let mut at = 1;
    loop {
        let Some(&byte) = buffer.get(at) else {
            return Ok(None);
        };
        size |= ((byte & 0x7f) as usize) << (7 * (at - 1));
        at += 1;
        if byte & 0x80 == 0 {
            break;
        }
        if at > 5 {
            return Err("FCM sent a damaged message".into());
        }
    }
    if buffer.len() < at + size {
        return Ok(None);
    }
    let body = buffer[at..at + size].to_vec();
    buffer.drain(..at + size);
    Ok(Some((tag, body)))
}

fn login_request(registration: &FcmRegistration, received: &[String]) -> proto::LoginRequest {
    let android_id = registration.android_id.to_string();
    proto::LoginRequest {
        id: format!("chrome-{CHROME_VERSION}"),
        domain: "mcs.android.com".into(),
        user: android_id.clone(),
        resource: android_id,
        auth_token: registration.security_token.to_string(),
        device_id: Some(format!("android-{:x}", registration.android_id)),
        setting: vec![proto::Setting {
            name: "new_vc".into(),
            value: "1".into(),
        }],
        received_persistent_id: received.to_vec(),
        adaptive_heartbeat: Some(false),
        use_rmq2: Some(true),
        auth_service: Some(2),
        network_type: Some(1),
    }
}

/// Title, body and data of a data message: decrypted when it carries `raw_data`, or
/// its plain app data when it does not.
fn data_message(keys: &PushKeys, stanza: &proto::DataMessageStanza) -> PushMessage {
    let field = |name: &str| {
        stanza
            .app_data
            .iter()
            .find(|d| d.key.eq_ignore_ascii_case(name))
            .map(|d| d.value.as_str())
            .unwrap_or_default()
    };
    let text = match &stanza.raw_data {
        Some(raw) => decrypt(
            keys,
            "aesgcm",
            field("crypto-key"),
            field("encryption"),
            raw,
        )
        .map(|plain| String::from_utf8_lossy(&plain).into_owned()),
        None => {
            let data: Map<String, Value> = stanza
                .app_data
                .iter()
                .filter(|d| !d.key.starts_with("google.") && d.key != "from")
                .map(|d| (d.key.clone(), Value::String(d.value.clone())))
                .collect();
            Ok(json!({ "data": data }).to_string())
        }
    };
    match text {
        Ok(text) => PushMessage::from_payload("fcm", text),
        Err(e) => PushMessage {
            received_at: now_ms(),
            source: "fcm".into(),
            title: String::new(),
            body: String::new(),
            data: Value::Null,
            text: format!("⚠ {e}"),
        },
    }
}

/// Logs in on an open MCS connection and delivers each data message until `stop`.
/// `received` holds the ids of messages not yet confirmed to Google: they go in the
/// next login, so a reconnection does not deliver them twice.
async fn mcs_session<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    registration: &FcmRegistration,
    received: &mut Vec<String>,
    on_message: &mut (impl FnMut(PushMessage) + Send),
    stop: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let lost = |e: std::io::Error| format!("the FCM connection broke: {e}");
    let mut login = vec![MCS_VERSION];
    login.extend(frame(
        TAG_LOGIN_REQUEST,
        &login_request(registration, received),
    ));
    stream.write_all(&login).await.map_err(lost)?;
    let mut buffer = Vec::with_capacity(4096);
    let mut version_read = false;
    let mut last_read = Instant::now();
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    loop {
        while let Some((tag, body)) = if version_read {
            take_frame(&mut buffer)?
        } else {
            None
        } {
            match tag {
                TAG_HEARTBEAT_PING => {
                    stream
                        .write_all(&frame(TAG_HEARTBEAT_ACK, &()))
                        .await
                        .map_err(lost)?;
                }
                TAG_LOGIN_RESPONSE => {
                    let response = proto::LoginResponse::decode(body.as_slice()).map_err(|e| {
                        format!("FCM answered the login with something unreadable: {e}")
                    })?;
                    if let Some(error) = response.error {
                        return Err(format!(
                            "FCM refused the login ({}{})",
                            error.code,
                            error.message.map(|m| format!(": {m}")).unwrap_or_default()
                        ));
                    }
                    received.clear();
                }
                TAG_CLOSE => return Err("FCM closed the connection".into()),
                TAG_DATA_MESSAGE => {
                    let stanza = proto::DataMessageStanza::decode(body.as_slice())
                        .map_err(|e| format!("FCM sent an unreadable message: {e}"))?;
                    if let Some(id) = &stanza.persistent_id {
                        received.push(id.clone());
                    }
                    on_message(data_message(&registration.keys, &stanza));
                }
                _ => {}
            }
        }
        tokio::select! {
            _ = stop.changed() => return Ok(()),
            _ = ping.tick() => {
                if last_read.elapsed() > PING_EVERY * 2 {
                    return Err("FCM stopped answering".into());
                }
                stream.write_all(&frame(TAG_HEARTBEAT_PING, &())).await.map_err(lost)?;
            }
            read = stream.read_buf(&mut buffer) => {
                if read.map_err(lost)? == 0 {
                    return Err("FCM closed the connection".into());
                }
                last_read = Instant::now();
                if !version_read && !buffer.is_empty() {
                    buffer.remove(0);
                    version_read = true;
                }
            }
        }
    }
}

/// Listens for pushes to an FCM registration until `stop` (step 5). Errors when the
/// connection is lost: the caller waits and calls again with the same `received`.
pub async fn fcm_listen(
    registration: &FcmRegistration,
    received: &mut Vec<String>,
    mut on_message: impl FnMut(PushMessage) + Send,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let http = reqwest::Client::new();
    let (android_id, security_token) = checkin(
        &http,
        Some((registration.android_id, registration.security_token)),
    )
    .await?;
    let registration = FcmRegistration {
        android_id,
        security_token,
        ..registration.clone()
    };
    let tcp = tokio::time::timeout(WAIT, tokio::net::TcpStream::connect((MCS_HOST, MCS_PORT)))
        .await
        .map_err(|_| format!("no connection to {MCS_HOST} in 20 s"))?
        .map_err(|e| format!("could not reach {MCS_HOST}: {e}"))?;
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| e.to_string())?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(MCS_HOST).map_err(|e| e.to_string())?;
    let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .map_err(|e| format!("could not reach {MCS_HOST}: {e}"))?;
    mcs_session(tls, &registration, received, &mut on_message, &mut stop).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::push::encrypt_aesgcm;

    fn registration() -> FcmRegistration {
        FcmRegistration {
            project_id: "demo".into(),
            app_id: "1:2:web:3".into(),
            token: "tok".into(),
            android_id: 4_000_000_000_000_000_001,
            security_token: 77,
            keys: PushKeys::generate(),
        }
    }

    #[test]
    fn frames_are_read_only_when_whole() {
        let body = vec![5u8; 300];
        let mut wire = vec![TAG_DATA_MESSAGE, 0xac, 0x02];
        wire.extend_from_slice(&body);
        let mut buffer = wire[..2].to_vec();
        assert_eq!(take_frame(&mut buffer).unwrap(), None);
        buffer = wire[..200].to_vec();
        assert_eq!(take_frame(&mut buffer).unwrap(), None);
        buffer = [wire.clone(), vec![TAG_HEARTBEAT_PING, 0]].concat();
        assert_eq!(
            take_frame(&mut buffer).unwrap(),
            Some((TAG_DATA_MESSAGE, body))
        );
        assert_eq!(
            take_frame(&mut buffer).unwrap(),
            Some((TAG_HEARTBEAT_PING, vec![]))
        );
        assert!(buffer.is_empty());
    }

    #[test]
    fn a_data_message_without_raw_data_gives_its_app_data() {
        let stanza = proto::DataMessageStanza {
            app_data: vec![
                proto::AppData {
                    key: "order".into(),
                    value: "42".into(),
                },
                proto::AppData {
                    key: "google.message_id".into(),
                    value: "x".into(),
                },
            ],
            ..Default::default()
        };
        let message = data_message(&PushKeys::generate(), &stanza);
        assert_eq!(message.data, json!({ "order": "42" }));
    }

    #[test]
    fn a_firebase_error_shows_its_message() {
        let text =
            r#"{"error":{"code":403,"message":"API key not valid.","status":"PERMISSION_DENIED"}}"#;
        assert_eq!(
            google_error("FCM registrations", 403, text),
            "FCM registrations answered 403: API key not valid."
        );
    }

    /// A fake MCS server: checks the login, pings, sends an encrypted push and a
    /// plain one, and expects the heartbeat answer.
    #[tokio::test]
    async fn listens_on_mcs_and_decrypts_what_fcm_sends() {
        let registration = registration();
        let (client, mut server) = tokio::io::duplex(1 << 16);
        let keys = registration.keys.clone();
        let fake = tokio::spawn(async move {
            let mut buffer = Vec::new();
            let mut byte = [0u8; 1];
            server.read_exact(&mut byte).await.unwrap();
            assert_eq!(byte[0], MCS_VERSION);
            let login = loop {
                if let Some(frame) = take_frame(&mut buffer).unwrap() {
                    break frame;
                }
                server.read_buf(&mut buffer).await.unwrap();
            };
            assert_eq!(login.0, TAG_LOGIN_REQUEST);
            let login = proto::LoginRequest::decode(login.1.as_slice()).unwrap();
            assert_eq!(login.user, "4000000000000000001");
            assert_eq!(login.auth_token, "77");
            assert_eq!(login.received_persistent_id, vec!["0:old".to_string()]);
            let mut out = vec![MCS_VERSION];
            out.extend(frame(
                TAG_LOGIN_RESPONSE,
                &proto::LoginResponse {
                    id: "ok".into(),
                    error: None,
                },
            ));
            out.extend(frame(TAG_HEARTBEAT_PING, &()));
            let payload = br#"{"notification":{"title":"Pedido listo","body":"El 42"},"data":{"order":"42"}}"#;
            let (sealed, dh, salt) = encrypt_aesgcm(&keys.public_key, &keys.auth, payload);
            out.extend(frame(
                TAG_DATA_MESSAGE,
                &proto::DataMessageStanza {
                    persistent_id: Some("0:new".into()),
                    app_data: vec![
                        proto::AppData {
                            key: "crypto-key".into(),
                            value: format!("dh={}", b64(&dh)),
                        },
                        proto::AppData {
                            key: "encryption".into(),
                            value: format!("salt={}", b64(&salt)),
                        },
                    ],
                    raw_data: Some(sealed),
                    ..Default::default()
                },
            ));
            server.write_all(&out).await.unwrap();
            let ack = loop {
                if let Some(frame) = take_frame(&mut buffer).unwrap() {
                    break frame;
                }
                server.read_buf(&mut buffer).await.unwrap();
            };
            assert_eq!(ack, (TAG_HEARTBEAT_ACK, vec![]));
            server
        });
        let (stop_tx, mut stop) = tokio::sync::watch::channel(false);
        let mut received = vec!["0:old".to_string()];
        let mut got = Vec::new();
        let mut on_message = |m: PushMessage| {
            got.push(m);
            let _ = stop_tx.send(true);
        };
        tokio::time::timeout(
            Duration::from_secs(5),
            mcs_session(
                client,
                &registration,
                &mut received,
                &mut on_message,
                &mut stop,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        let _server = fake.await.unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].title, "Pedido listo");
        assert_eq!(got[0].body, "El 42");
        assert_eq!(got[0].data, json!({ "order": "42" }));
        assert_eq!(received, vec!["0:new".to_string()]);
    }

    /// Against Google: check-in, GCM token and an MCS login that is not refused (steps
    /// 3 and 4 need a Firebase project). `cargo test -p pulpo-core google_ -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn google_checks_pulpo_in_and_mcs_accepts_the_login() {
        let http = reqwest::Client::new();
        let device = checkin(&http, None).await.unwrap();
        let gcm = gcm_register(&http, device).await.unwrap();
        assert!(gcm.len() > 20, "{gcm}");
        let registration = FcmRegistration {
            android_id: device.0,
            security_token: device.1,
            ..registration()
        };
        let (stop_tx, stop) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(8)).await;
            let _ = stop_tx.send(true);
        });
        let mut received = vec!["0:never".to_string()];
        fcm_listen(&registration, &mut received, |_| {}, stop)
            .await
            .unwrap();
        assert!(received.is_empty(), "no login answer from MCS");
    }

    #[tokio::test]
    async fn a_refused_login_says_why() {
        let (client, mut server) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            let mut out = vec![MCS_VERSION];
            out.extend(frame(
                TAG_LOGIN_RESPONSE,
                &proto::LoginResponse {
                    id: "x".into(),
                    error: Some(proto::ErrorInfo {
                        code: 401,
                        message: Some("bad token".into()),
                    }),
                },
            ));
            server.write_all(&out).await.unwrap();
            tokio::time::sleep(Duration::from_secs(2)).await;
        });
        let (_stop_tx, mut stop) = tokio::sync::watch::channel(false);
        let error = mcs_session(
            client,
            &registration(),
            &mut Vec::new(),
            &mut |_| {},
            &mut stop,
        )
        .await
        .unwrap_err();
        assert_eq!(error, "FCM refused the login (401: bad token)");
    }
}
