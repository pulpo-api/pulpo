//! Receiving push notifications without a phone (B5.8).
//!
//! Pulpo subscribes like a browser does and decrypts what arrives:
//! - **Web Push** through Mozilla's push service (its WebSocket protocol is public):
//!   the subscription (`endpoint`, `p256dh`, `auth`) goes to the backend under test, which
//!   sends to it as it would to Firefox or Chrome.
//! - Messages are encrypted as RFC 8291 says (`aes128gcm`), or with the older `aesgcm`
//!   draft that FCM still uses for web clients.
//!
//! The private key and the auth secret never leave the machine (the app keeps the
//! registration in the keychain).

use std::time::Duration;

use aes_gcm::aead::Aead;
use aes_gcm::{Aes128Gcm, KeyInit, Nonce};
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use hkdf::Hkdf;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use tokio_tungstenite::tungstenite::Message;

pub mod fcm;

/// Mozilla's push service, the one Firefox uses.
pub const MOZILLA_PUSH: &str = "wss://push.services.mozilla.com/";

/// The keys of a subscription: the receiver's P-256 key pair and the auth secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushKeys {
    /// 32 bytes, base64url.
    pub private_key: String,
    /// Uncompressed point (65 bytes), base64url: the subscription's `p256dh`.
    pub public_key: String,
    /// 16 bytes, base64url: the subscription's `auth`.
    pub auth: String,
}

impl PushKeys {
    pub fn generate() -> Self {
        let secret = SecretKey::random(&mut rand_core::OsRng);
        let mut auth = [0u8; 16];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut auth);
        Self::from_parts(&secret, &auth)
    }

    fn from_parts(secret: &SecretKey, auth: &[u8]) -> Self {
        PushKeys {
            private_key: b64(&secret.to_bytes()),
            public_key: b64(secret.public_key().to_encoded_point(false).as_bytes()),
            auth: b64(auth),
        }
    }

    fn secret(&self) -> Result<SecretKey, String> {
        SecretKey::from_slice(&unb64(&self.private_key)?)
            .map_err(|_| "the push key is damaged".to_string())
    }
}

/// A Web Push subscription held by Pulpo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebPushRegistration {
    /// The push service (`wss://…`).
    pub server: String,
    /// Who Pulpo is for the push service.
    pub uaid: String,
    pub channel_id: String,
    /// Where the backend sends.
    pub endpoint: String,
    pub keys: PushKeys,
    /// The application server key (VAPID) the subscription is tied to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vapid_key: Option<String>,
}

impl WebPushRegistration {
    /// What a browser's `subscription.toJSON()` gives, for the backend.
    pub fn subscription(&self) -> Value {
        json!({
            "endpoint": self.endpoint,
            "expirationTime": null,
            "keys": { "p256dh": self.keys.public_key, "auth": self.keys.auth },
        })
    }
}

/// A push that arrived, decrypted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushMessage {
    /// Milliseconds since 1970.
    pub received_at: u64,
    /// `webpush` or `fcm`.
    pub source: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// The `data` of the push (or the whole payload when it has none).
    #[serde(default)]
    pub data: Value,
    /// The decrypted payload as it came.
    pub text: String,
}

impl PushMessage {
    /// Reads title, body and data from a payload: `{notification: {title, body}, data}`
    /// (FCM), `{title, body, data}` (most web push servers) or anything else (text).
    pub fn from_payload(source: &str, text: String) -> Self {
        let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let field = |key: &str| -> String {
            value
                .pointer(&format!("/notification/{key}"))
                .or_else(|| value.get(key))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let data = match value.get("data") {
            Some(d) => d.clone(),
            None if value.is_null() => Value::String(text.clone()),
            None => value.clone(),
        };
        PushMessage {
            received_at: now_ms(),
            source: source.into(),
            title: field("title"),
            body: field("body"),
            data,
            text,
        }
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Base64url with or without padding (and standard base64, which some servers send).
pub(crate) fn unb64(text: &str) -> Result<Vec<u8>, String> {
    let clean: String = text.trim().replace('+', "-").replace('/', "_");
    URL_SAFE_NO_PAD
        .decode(clean.trim_end_matches('='))
        .or_else(|_| URL_SAFE.decode(&clean))
        .map_err(|_| format!("not base64: {}", text.chars().take(24).collect::<String>()))
}

fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    Hkdf::<Sha256>::new(Some(salt), ikm)
        .expand(info, &mut out)
        .expect("HKDF output this short always fits");
    out
}

fn ecdh(keys: &PushKeys, sender_public: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let secret = keys.secret()?;
    let sender = PublicKey::from_sec1_bytes(sender_public)
        .map_err(|_| "the sender's key is not a P-256 point".to_string())?;
    let shared = p256::ecdh::diffie_hellman(secret.to_nonzero_scalar(), sender.as_affine());
    Ok((shared.raw_secret_bytes().to_vec(), unb64(&keys.public_key)?))
}

fn record_nonce(base: &[u8], seq: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&base[..12]);
    for (i, b) in seq.to_be_bytes().iter().enumerate() {
        nonce[4 + i] ^= b;
    }
    nonce
}

fn open(cek: &[u8], nonce: &[u8; 12], record: &[u8]) -> Result<Vec<u8>, String> {
    Aes128Gcm::new_from_slice(cek)
        .map_err(|e| e.to_string())?
        .decrypt(Nonce::from_slice(nonce), record)
        .map_err(|_| "the push could not be decrypted (keys of another subscription?)".to_string())
}

/// Decrypts an `aes128gcm` body (RFC 8188 header + RFC 8291 keys).
pub fn decrypt_aes128gcm(keys: &PushKeys, body: &[u8]) -> Result<Vec<u8>, String> {
    if body.len() < 21 {
        return Err("the push is too short".into());
    }
    let salt = &body[..16];
    let rs = u32::from_be_bytes([body[16], body[17], body[18], body[19]]) as usize;
    let id_len = body[20] as usize;
    if rs < 18 || body.len() < 21 + id_len {
        return Err("the push header is not valid".into());
    }
    let sender = &body[21..21 + id_len];
    let (shared, receiver) = ecdh(keys, sender)?;
    let mut key_info = b"WebPush: info\0".to_vec();
    key_info.extend_from_slice(&receiver);
    key_info.extend_from_slice(sender);
    let ikm = hkdf(&unb64(&keys.auth)?, &shared, &key_info, 32);
    let cek = hkdf(salt, &ikm, b"Content-Encoding: aes128gcm\0", 16);
    let base = hkdf(salt, &ikm, b"Content-Encoding: nonce\0", 12);
    let mut out = Vec::new();
    let records: Vec<&[u8]> = body[21 + id_len..].chunks(rs).collect();
    for (seq, record) in records.iter().enumerate() {
        let mut plain = open(&cek, &record_nonce(&base, seq as u64), record)?;
        while plain.last() == Some(&0) {
            plain.pop();
        }
        match plain.pop() {
            Some(2) if seq + 1 == records.len() => {}
            Some(1) if seq + 1 < records.len() => {}
            _ => return Err("the push padding is not valid".into()),
        }
        out.extend_from_slice(&plain);
    }
    Ok(out)
}

/// Decrypts an `aesgcm` body (draft-ietf-webpush-encryption-04), with the `dh` and
/// `salt` of its `Crypto-Key` and `Encryption` headers.
pub fn decrypt_aesgcm(
    keys: &PushKeys,
    sender_public: &[u8],
    salt: &[u8],
    body: &[u8],
    rs: usize,
) -> Result<Vec<u8>, String> {
    let (shared, receiver) = ecdh(keys, sender_public)?;
    let ikm = hkdf(
        &unb64(&keys.auth)?,
        &shared,
        b"Content-Encoding: auth\0",
        32,
    );
    let mut context = b"P-256\0\0\x41".to_vec();
    context.extend_from_slice(&receiver);
    context.extend_from_slice(b"\0\x41");
    context.extend_from_slice(sender_public);
    let info = |label: &[u8]| [label, &context].concat();
    let cek = hkdf(salt, &ikm, &info(b"Content-Encoding: aesgcm\0"), 16);
    let base = hkdf(salt, &ikm, &info(b"Content-Encoding: nonce\0"), 12);
    let mut out = Vec::new();
    for (seq, record) in body.chunks(rs.max(2) + 16).enumerate() {
        let plain = open(&cek, &record_nonce(&base, seq as u64), record)?;
        if plain.len() < 2 {
            return Err("the push padding is not valid".into());
        }
        let pad = u16::from_be_bytes([plain[0], plain[1]]) as usize;
        if plain.len() < 2 + pad {
            return Err("the push padding is not valid".into());
        }
        out.extend_from_slice(&plain[2 + pad..]);
    }
    Ok(out)
}

/// `name=value` out of a header such as `Crypto-Key: dh=…;p256ecdsa=…`.
fn header_param(header: &str, name: &str) -> Option<String> {
    header
        .split([';', ','])
        .filter_map(|part| part.trim().split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim().trim_matches('"').to_string())
}

/// Decrypts a push given its content encoding and, for `aesgcm`, its headers.
pub fn decrypt(
    keys: &PushKeys,
    encoding: &str,
    crypto_key: &str,
    encryption: &str,
    body: &[u8],
) -> Result<Vec<u8>, String> {
    match encoding.trim().to_ascii_lowercase().as_str() {
        "aes128gcm" => decrypt_aes128gcm(keys, body),
        "aesgcm" | "aesgcm128" => {
            let dh = header_param(crypto_key, "dh").ok_or("the push has no Crypto-Key dh")?;
            let salt = header_param(encryption, "salt").ok_or("the push has no Encryption salt")?;
            let rs = header_param(encryption, "rs")
                .and_then(|r| r.parse().ok())
                .unwrap_or(4096);
            decrypt_aesgcm(keys, &unb64(&dh)?, &unb64(&salt)?, body, rs)
        }
        "" if body.is_empty() => Ok(Vec::new()),
        other => Err(format!("unknown push encoding: {other}")),
    }
}

/// Encrypts as a push server would (`aes128gcm`, one record): for tests and for
/// "send a test push" to Pulpo's own subscription.
pub fn encrypt_aes128gcm(p256dh: &str, auth: &str, plain: &[u8]) -> Result<Vec<u8>, String> {
    let receiver = unb64(p256dh)?;
    let receiver_key = PublicKey::from_sec1_bytes(&receiver)
        .map_err(|_| "p256dh is not a P-256 point".to_string())?;
    let sender = SecretKey::random(&mut rand_core::OsRng);
    let sender_public = sender
        .public_key()
        .to_encoded_point(false)
        .as_bytes()
        .to_vec();
    let shared = p256::ecdh::diffie_hellman(sender.to_nonzero_scalar(), receiver_key.as_affine());
    let mut salt = [0u8; 16];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut salt);
    let mut key_info = b"WebPush: info\0".to_vec();
    key_info.extend_from_slice(&receiver);
    key_info.extend_from_slice(&sender_public);
    let ikm = hkdf(&unb64(auth)?, shared.raw_secret_bytes(), &key_info, 32);
    let cek = hkdf(&salt, &ikm, b"Content-Encoding: aes128gcm\0", 16);
    let base = hkdf(&salt, &ikm, b"Content-Encoding: nonce\0", 12);
    let mut record = plain.to_vec();
    record.push(2);
    let sealed = Aes128Gcm::new_from_slice(&cek)
        .map_err(|e| e.to_string())?
        .encrypt(
            Nonce::from_slice(&record_nonce(&base, 0)),
            record.as_slice(),
        )
        .map_err(|_| "could not encrypt".to_string())?;
    let rs = (sealed.len() as u32).max(4096);
    let mut out = salt.to_vec();
    out.extend_from_slice(&rs.to_be_bytes());
    out.push(sender_public.len() as u8);
    out.extend_from_slice(&sender_public);
    out.extend_from_slice(&sealed);
    Ok(out)
}

// ------------------------------------------------------------------ keychain and variables

/// The keychain slot of a collection's Web Push subscription.
pub fn webpush_slot(root: &std::path::Path) -> String {
    crate::environment::secret_key(root, "_push", "webpush")
}

/// The keychain slot of an environment's FCM registration (each environment points to
/// its own Firebase project).
pub fn fcm_slot(root: &std::path::Path, environment_id: &str) -> String {
    crate::environment::secret_key(root, environment_id, "_push.fcm")
}

pub fn load_webpush(
    root: &std::path::Path,
    store: &dyn crate::environment::SecretStore,
) -> Option<WebPushRegistration> {
    let text = store.get(&webpush_slot(root)).ok()??;
    serde_json::from_str(&text).ok()
}

pub fn load_fcm(
    root: &std::path::Path,
    environment_id: &str,
    store: &dyn crate::environment::SecretStore,
) -> Option<fcm::FcmRegistration> {
    let text = store.get(&fcm_slot(root, environment_id)).ok()??;
    serde_json::from_str(&text).ok()
}

/// `{{pushToken}}` (FCM), `{{pushSubscription}}` and `{{pushEndpoint}}` (Web Push):
/// Pulpo's own registrations, for requests that hand them to the backend.
pub fn push_variables(
    root: &std::path::Path,
    environment_id: Option<&str>,
    store: &dyn crate::environment::SecretStore,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(fcm) = environment_id.and_then(|id| load_fcm(root, id, store)) {
        out.push(("pushToken".to_string(), fcm.token));
    }
    if let Some(web) = load_webpush(root, store) {
        out.push((
            "pushSubscription".to_string(),
            web.subscription().to_string(),
        ));
        out.push(("pushEndpoint".to_string(), web.endpoint));
    }
    out
}

// ------------------------------------------------------------------ the inbox

/// Every push that arrived while Pulpo runs, for flows that wait for one. Listeners put
/// what they receive here; a flow step takes the first one after its starting point.
struct Inbox {
    next: u64,
    items: std::collections::VecDeque<(u64, String, PushMessage)>,
    /// Collection roots someone listens for, and how many listeners each has.
    listening: std::collections::HashMap<String, usize>,
}

const INBOX_KEEP: usize = 500;

fn inbox() -> &'static std::sync::Mutex<Inbox> {
    static INBOX: std::sync::OnceLock<std::sync::Mutex<Inbox>> = std::sync::OnceLock::new();
    INBOX.get_or_init(|| {
        std::sync::Mutex::new(Inbox {
            next: 1,
            items: Default::default(),
            listening: Default::default(),
        })
    })
}

fn arrived() -> &'static tokio::sync::Notify {
    static ARRIVED: std::sync::OnceLock<tokio::sync::Notify> = std::sync::OnceLock::new();
    ARRIVED.get_or_init(tokio::sync::Notify::new)
}

fn root_key(root: &std::path::Path) -> String {
    root.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

/// Puts a push in the inbox of a collection.
pub fn deliver(root: &std::path::Path, message: PushMessage) {
    if let Ok(mut inbox) = inbox().lock() {
        let seq = inbox.next;
        inbox.next += 1;
        inbox.items.push_back((seq, root_key(root), message));
        while inbox.items.len() > INBOX_KEEP {
            inbox.items.pop_front();
        }
    }
    arrived().notify_waiters();
}

/// Where the inbox stands now: a flow waits only for pushes after this.
pub fn inbox_mark() -> u64 {
    inbox().lock().map(|i| i.next - 1).unwrap_or(0)
}

/// Says that someone listens for a collection while the guard lives.
pub struct ListenGuard(String);

pub fn listening(root: &std::path::Path) -> ListenGuard {
    let key = root_key(root);
    if let Ok(mut inbox) = inbox().lock() {
        *inbox.listening.entry(key.clone()).or_default() += 1;
    }
    ListenGuard(key)
}

impl Drop for ListenGuard {
    fn drop(&mut self) {
        if let Ok(mut inbox) = inbox().lock() {
            if let Some(n) = inbox.listening.get_mut(&self.0) {
                *n -= 1;
                if *n == 0 {
                    inbox.listening.remove(&self.0);
                }
            }
        }
    }
}

pub fn is_listening(root: &std::path::Path) -> bool {
    inbox()
        .lock()
        .map(|i| i.listening.contains_key(&root_key(root)))
        .unwrap_or(false)
}

/// The first push of the collection after `after` whose payload contains `contains`
/// (when given), waiting up to `timeout` for it.
pub async fn wait_for(
    root: &std::path::Path,
    after: u64,
    contains: Option<&str>,
    timeout: Duration,
) -> Result<(u64, PushMessage), String> {
    let key = root_key(root);
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let notified = arrived().notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if let Ok(inbox) = inbox().lock() {
            let found = inbox.items.iter().find(|(seq, r, m)| {
                *seq > after && *r == key && contains.is_none_or(|c| m.text.contains(c))
            });
            if let Some((seq, _, message)) = found {
                return Ok((*seq, message.clone()));
            }
        }
        if tokio::time::timeout_at(deadline, notified).await.is_err() {
            return Err(match contains {
                Some(c) => format!(
                    "no push containing \"{c}\" arrived in {} s",
                    timeout.as_secs()
                ),
                None => format!("no push arrived in {} s", timeout.as_secs()),
            });
        }
    }
}

/// Listens with the collection's registrations (Web Push, and FCM of the environment)
/// until the returned switch is dropped or set: for a flow run outside the app.
/// `None` when the collection has no registration.
pub fn listen_for_run(
    root: &std::path::Path,
    environment_id: Option<&str>,
    store: &dyn crate::environment::SecretStore,
) -> Option<tokio::sync::watch::Sender<bool>> {
    let web = load_webpush(root, store);
    let fcm = environment_id.and_then(|id| load_fcm(root, id, store));
    if web.is_none() && fcm.is_none() {
        return None;
    }
    let (stop_tx, stop) = tokio::sync::watch::channel(false);
    if let Some(web) = web {
        let (root, stop) = (root.to_path_buf(), stop.clone());
        tokio::spawn(async move {
            let _guard = listening(&root);
            let target = root.clone();
            let _ = webpush_listen(&web, move |m| deliver(&target, m), stop).await;
        });
    }
    if let Some(fcm) = fcm {
        let root = root.to_path_buf();
        tokio::spawn(async move {
            let _guard = listening(&root);
            let target = root.clone();
            let _ =
                fcm::fcm_listen(&fcm, &mut Vec::new(), move |m| deliver(&target, m), stop).await;
        });
    }
    Some(stop_tx)
}

/// Encrypts as FCM does for web clients (`aesgcm`, one record): returns the body, the
/// sender's public key (`Crypto-Key: dh=`) and the salt (`Encryption: salt=`).
#[cfg(test)]
pub(crate) fn encrypt_aesgcm(
    p256dh: &str,
    auth: &str,
    plain: &[u8],
) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let receiver = unb64(p256dh).unwrap();
    let receiver_key = PublicKey::from_sec1_bytes(&receiver).unwrap();
    let sender = SecretKey::random(&mut rand_core::OsRng);
    let sender_public = sender
        .public_key()
        .to_encoded_point(false)
        .as_bytes()
        .to_vec();
    let shared = p256::ecdh::diffie_hellman(sender.to_nonzero_scalar(), receiver_key.as_affine());
    let salt = vec![9u8; 16];
    let ikm = hkdf(
        &unb64(auth).unwrap(),
        shared.raw_secret_bytes(),
        b"Content-Encoding: auth\0",
        32,
    );
    let mut context = b"P-256\0\0\x41".to_vec();
    context.extend_from_slice(&receiver);
    context.extend_from_slice(b"\0\x41");
    context.extend_from_slice(&sender_public);
    let cek = hkdf(
        &salt,
        &ikm,
        &[b"Content-Encoding: aesgcm\0".as_slice(), &context].concat(),
        16,
    );
    let base = hkdf(
        &salt,
        &ikm,
        &[b"Content-Encoding: nonce\0".as_slice(), &context].concat(),
        12,
    );
    let record = [&[0u8, 0][..], plain].concat();
    let sealed = Aes128Gcm::new_from_slice(&cek)
        .unwrap()
        .encrypt(
            Nonce::from_slice(&record_nonce(&base, 0)),
            record.as_slice(),
        )
        .unwrap();
    (sealed, sender_public, salt)
}

// ------------------------------------------------------------------ Web Push service

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const WAIT: Duration = Duration::from_secs(20);

async fn connect(server: &str) -> Result<Socket, String> {
    let (socket, _) = tokio::time::timeout(WAIT, tokio_tungstenite::connect_async(server))
        .await
        .map_err(|_| format!("{server} did not answer"))?
        .map_err(|e| format!("could not reach {server}: {e}"))?;
    Ok(socket)
}

async fn send_json(socket: &mut Socket, value: Value) -> Result<(), String> {
    socket
        .send(Message::text(value.to_string()))
        .await
        .map_err(|e| e.to_string())
}

/// The next JSON message of a type, answering the service's pings on the way.
async fn expect(socket: &mut Socket, kind: &str) -> Result<Value, String> {
    let wait = async {
        while let Some(frame) = socket.next().await {
            match frame.map_err(|e| e.to_string())? {
                Message::Text(text) => {
                    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                    if value.get("messageType").and_then(Value::as_str) == Some(kind) {
                        return Ok(value);
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        Err("the push service closed the connection".to_string())
    };
    tokio::time::timeout(WAIT, wait)
        .await
        .map_err(|_| format!("the push service did not answer ({kind})"))?
}

fn status_ok(value: &Value, what: &str) -> Result<(), String> {
    match value.get("status").and_then(Value::as_u64) {
        Some(200) | None => Ok(()),
        Some(code) => Err(format!("the push service refused the {what} ({code})")),
    }
}

/// Subscribes to a Web Push service; `vapid_key` ties the subscription to that
/// application server key (the backend's public VAPID key), as browsers do.
pub async fn webpush_register(
    server: &str,
    vapid_key: Option<&str>,
) -> Result<WebPushRegistration, String> {
    let mut socket = connect(server).await?;
    send_json(
        &mut socket,
        json!({ "messageType": "hello", "use_webpush": true, "uaid": "" }),
    )
    .await?;
    let hello = expect(&mut socket, "hello").await?;
    status_ok(&hello, "connection")?;
    let uaid = hello
        .get("uaid")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let channel_id = uuid::Uuid::new_v4().to_string();
    let vapid_key = vapid_key
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_string);
    let mut register = json!({ "messageType": "register", "channelID": channel_id });
    if let Some(key) = &vapid_key {
        register["key"] = Value::String(b64(&unb64(key)?));
    }
    send_json(&mut socket, register).await?;
    let answer = expect(&mut socket, "register").await?;
    status_ok(&answer, "subscription")?;
    let endpoint = answer
        .get("pushEndpoint")
        .and_then(Value::as_str)
        .ok_or("the push service gave no endpoint")?
        .to_string();
    let _ = socket.close(None).await;
    Ok(WebPushRegistration {
        server: server.into(),
        uaid,
        channel_id,
        endpoint,
        keys: PushKeys::generate(),
        vapid_key,
    })
}

/// Listens until `stop` fires, handing each decrypted push to `on_message`. Pushes that
/// arrived while Pulpo was away come first. A push that cannot be decrypted is still
/// handed over, with the error as its text.
pub async fn webpush_listen(
    registration: &WebPushRegistration,
    mut on_message: impl FnMut(PushMessage) + Send,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let mut socket = connect(&registration.server).await?;
    send_json(
        &mut socket,
        json!({ "messageType": "hello", "use_webpush": true, "uaid": registration.uaid, "channelIDs": [registration.channel_id] }),
    )
    .await?;
    let hello = expect(&mut socket, "hello").await?;
    status_ok(&hello, "connection")?;
    if hello.get("uaid").and_then(Value::as_str) != Some(registration.uaid.as_str()) {
        let _ = socket.close(None).await;
        return Err("the push service forgot this subscription: create a new one".into());
    }
    let mut ping = tokio::time::interval(Duration::from_secs(240));
    ping.tick().await;
    loop {
        tokio::select! {
            _ = stop.changed() => {
                let _ = socket.close(None).await;
                return Ok(());
            }
            _ = ping.tick() => send_json(&mut socket, json!({})).await?,
            frame = socket.next() => {
                let Some(frame) = frame else { return Err("the push service closed the connection".into()) };
                let text = match frame.map_err(|e| e.to_string())? {
                    Message::Text(text) => text.to_string(),
                    Message::Close(_) => return Err("the push service closed the connection".into()),
                    _ => continue,
                };
                let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                if value.get("messageType").and_then(Value::as_str) != Some("notification") {
                    continue;
                }
                let channel = value.get("channelID").and_then(Value::as_str).unwrap_or_default();
                let version = value.get("version").cloned().unwrap_or(Value::Null);
                send_json(&mut socket, json!({ "messageType": "ack", "updates": [{ "channelID": channel, "version": version, "code": 100 }] })).await?;
                on_message(notification(registration, &value));
            }
        }
    }
}

fn notification(registration: &WebPushRegistration, value: &Value) -> PushMessage {
    let header = |name: &str| {
        value
            .pointer(&format!("/headers/{name}"))
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let data = value
        .get("data")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let result = unb64(data).and_then(|body| {
        decrypt(
            &registration.keys,
            header("encoding"),
            header("crypto_key"),
            header("encryption"),
            &body,
        )
    });
    match result {
        Ok(plain) => {
            PushMessage::from_payload("webpush", String::from_utf8_lossy(&plain).into_owned())
        }
        Err(e) => PushMessage {
            received_at: now_ms(),
            source: "webpush".into(),
            title: String::new(),
            body: String::new(),
            data: Value::Null,
            text: format!("⚠ {e}"),
        },
    }
}

/// Sends a push to a subscription as a backend would (no VAPID): to check that Pulpo's
/// own subscription receives.
pub async fn send_test(
    endpoint: &str,
    p256dh: &str,
    auth: &str,
    payload: &str,
) -> Result<u16, String> {
    let body = encrypt_aes128gcm(p256dh, auth, payload.as_bytes())?;
    let response = reqwest::Client::new()
        .post(endpoint)
        .header("TTL", "60")
        .header("Content-Encoding", "aes128gcm")
        .header("Content-Type", "application/octet-stream")
        .body(body)
        .send()
        .await
        .map_err(|e| format!("could not reach {endpoint}: {e}"))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let text = response.text().await.unwrap_or_default();
        return Err(format!(
            "the push service answered {status}: {}",
            text.chars().take(200).collect::<String>()
        ));
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 8291, appendix A.
    fn rfc_keys() -> PushKeys {
        let secret =
            SecretKey::from_slice(&unb64("q1dXpw3UpT5VOmu_cf_v6ih07Aems3njxI-JWgLcM94").unwrap())
                .unwrap();
        PushKeys::from_parts(&secret, &unb64("BTBZMqHH6r4Tts7J_aSIgg").unwrap())
    }

    #[test]
    fn decrypts_the_example_of_rfc_8291() {
        let keys = rfc_keys();
        assert_eq!(
            keys.public_key,
            "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"
        );
        let body = unb64(
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN",
        )
        .unwrap();
        let plain = decrypt(&keys, "aes128gcm", "", "", &body).unwrap();
        assert_eq!(
            String::from_utf8(plain).unwrap(),
            "When I grow up, I want to be a watermelon"
        );
    }

    #[test]
    fn what_is_encrypted_for_a_subscription_comes_back_and_other_keys_cannot_read_it() {
        let keys = PushKeys::generate();
        let body = encrypt_aes128gcm(
            &keys.public_key,
            &keys.auth,
            br#"{"title":"Hola","body":"Tu pedido","data":{"id":7}}"#,
        )
        .unwrap();
        let plain = decrypt_aes128gcm(&keys, &body).unwrap();
        let message = PushMessage::from_payload("webpush", String::from_utf8(plain).unwrap());
        assert_eq!(
            (message.title.as_str(), message.body.as_str()),
            ("Hola", "Tu pedido")
        );
        assert_eq!(message.data, json!({ "id": 7 }));
        assert!(decrypt_aes128gcm(&PushKeys::generate(), &body).is_err());
    }

    /// aesgcm, built here by hand as FCM sends it (two-byte padding length first).
    #[test]
    fn decrypts_the_older_aesgcm_that_fcm_sends() {
        let keys = PushKeys::generate();
        let sender = SecretKey::random(&mut rand_core::OsRng);
        let sender_public = sender
            .public_key()
            .to_encoded_point(false)
            .as_bytes()
            .to_vec();
        let receiver = unb64(&keys.public_key).unwrap();
        let shared = p256::ecdh::diffie_hellman(
            sender.to_nonzero_scalar(),
            keys.secret().unwrap().public_key().as_affine(),
        );
        let salt = [7u8; 16];
        let ikm = hkdf(
            &unb64(&keys.auth).unwrap(),
            shared.raw_secret_bytes(),
            b"Content-Encoding: auth\0",
            32,
        );
        let mut context = b"P-256\0\0\x41".to_vec();
        context.extend_from_slice(&receiver);
        context.extend_from_slice(b"\0\x41");
        context.extend_from_slice(&sender_public);
        let cek = hkdf(
            &salt,
            &ikm,
            &[b"Content-Encoding: aesgcm\0".as_slice(), &context].concat(),
            16,
        );
        let base = hkdf(
            &salt,
            &ikm,
            &[b"Content-Encoding: nonce\0".as_slice(), &context].concat(),
            12,
        );
        let mut plain = vec![0, 3, 0, 0, 0];
        plain.extend_from_slice(br#"{"notification":{"title":"FCM"},"data":{"k":"v"}}"#);
        let sealed = Aes128Gcm::new_from_slice(&cek)
            .unwrap()
            .encrypt(Nonce::from_slice(&record_nonce(&base, 0)), plain.as_slice())
            .unwrap();
        let text = decrypt(
            &keys,
            "aesgcm",
            &format!("dh={};p256ecdsa=x", b64(&sender_public)),
            &format!("salt={}", b64(&salt)),
            &sealed,
        )
        .unwrap();
        let message = PushMessage::from_payload("fcm", String::from_utf8(text).unwrap());
        assert_eq!(message.title, "FCM");
        assert_eq!(message.data, json!({ "k": "v" }));
    }

    #[test]
    fn a_payload_that_is_not_json_is_kept_as_text() {
        let message = PushMessage::from_payload("webpush", "hola".into());
        assert_eq!(message.data, json!("hola"));
        assert_eq!(message.title, "");
    }

    /// A push service that speaks Mozilla's protocol, on a local port.
    async fn fake_service() -> (String, tokio::sync::mpsc::UnboundedSender<Value>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("ws://{}", listener.local_addr().unwrap());
        let (push, mut pushes) = tokio::sync::mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            let mut pushes = Some(&mut pushes);
            while let Ok((stream, _)) = listener.accept().await {
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                // Pushes go out once a listening client has said hello, as the real service does.
                let mut ready = false;
                loop {
                    let incoming = if let Some(p) = pushes.as_mut().filter(|_| ready) {
                        tokio::select! {
                            frame = socket.next() => Err(frame),
                            out = p.recv() => Ok(out),
                        }
                    } else {
                        Err(socket.next().await)
                    };
                    match incoming {
                        Ok(Some(n)) => socket.send(Message::text(n.to_string())).await.unwrap(),
                        Ok(None) => pushes = None,
                        Err(Some(Ok(Message::Text(t)))) => {
                            let v: Value = serde_json::from_str(&t).unwrap();
                            let answer = match v["messageType"].as_str() {
                                Some("hello") => {
                                    ready = v.get("channelIDs").is_some();
                                    json!({ "messageType": "hello", "status": 200, "uaid": "ua-1" })
                                }
                                Some("register") => json!({
                                    "messageType": "register", "status": 200, "channelID": v["channelID"],
                                    "pushEndpoint": format!("https://push.example/wpush/{}", v["key"].as_str().unwrap_or("open")),
                                }),
                                _ => continue,
                            };
                            socket
                                .send(Message::text(answer.to_string()))
                                .await
                                .unwrap();
                        }
                        Err(_) => break,
                    }
                }
            }
        });
        (address, push)
    }

    #[tokio::test]
    async fn subscribes_and_receives_decrypted_pushes_until_stopped() {
        let (server, push) = fake_service().await;
        let registration = webpush_register(&server, Some("BAAA")).await.unwrap();
        assert_eq!(registration.uaid, "ua-1");
        assert_eq!(registration.endpoint, "https://push.example/wpush/BAAA");
        assert_eq!(
            registration.subscription()["keys"]["auth"],
            registration.keys.auth
        );

        let body = encrypt_aes128gcm(
            &registration.keys.public_key,
            &registration.keys.auth,
            br#"{"title":"Pedido listo"}"#,
        )
        .unwrap();
        push.send(json!({
            "messageType": "notification", "channelID": registration.channel_id, "version": "v1",
            "data": b64(&body), "headers": { "encoding": "aes128gcm" },
        }))
        .unwrap();
        let (stop_tx, stop) = tokio::sync::watch::channel(false);
        let (got_tx, mut got) = tokio::sync::mpsc::unbounded_channel();
        let reg = registration.clone();
        let listening = tokio::spawn(async move {
            webpush_listen(
                &reg,
                move |m| {
                    let _ = got_tx.send(m);
                },
                stop,
            )
            .await
        });
        let message = tokio::time::timeout(Duration::from_secs(5), got.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(message.title, "Pedido listo");
        assert_eq!(message.source, "webpush");
        stop_tx.send(true).unwrap();
        assert!(tokio::time::timeout(Duration::from_secs(5), listening)
            .await
            .unwrap()
            .unwrap()
            .is_ok());
    }

    /// Against Mozilla's real service: `cargo test -p pulpo-core push -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn mozilla_delivers_a_push_to_pulpo() {
        let registration = webpush_register(MOZILLA_PUSH, None).await.unwrap();
        let (stop_tx, stop) = tokio::sync::watch::channel(false);
        let (got_tx, mut got) = tokio::sync::mpsc::unbounded_channel();
        let reg = registration.clone();
        let listening = tokio::spawn(async move {
            webpush_listen(
                &reg,
                move |m| {
                    let _ = got_tx.send(m);
                },
                stop,
            )
            .await
        });
        tokio::time::sleep(Duration::from_secs(2)).await;
        let status = send_test(
            &registration.endpoint,
            &registration.keys.public_key,
            &registration.keys.auth,
            r#"{"title":"Hola desde Pulpo","data":{"n":1}}"#,
        )
        .await
        .unwrap();
        let message = tokio::time::timeout(Duration::from_secs(30), got.recv())
            .await
            .unwrap()
            .unwrap();
        println!("endpoint {} → {status}; {message:?}", registration.endpoint);
        assert_eq!(message.title, "Hola desde Pulpo");
        stop_tx.send(true).unwrap();
        let _ = listening.await;
    }
}
