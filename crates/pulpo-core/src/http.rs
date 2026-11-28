//! HTTP engine: sends a request and measures the response.

use crate::cookies::SharedJar;
use crate::HttpMethod;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_REDIRECTS: usize = 10;
pub(crate) const USER_AGENT: &str = concat!("Pulpo/", env!("CARGO_PKG_VERSION"));

/// A header as edited in the UI. Disabled headers are kept but not sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub name: String,
    pub value: String,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

fn enabled_by_default() -> bool {
    true
}

impl Header {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Header {
            name: name.into(),
            value: value.into(),
            enabled: true,
        }
    }
}

/// How a request is sent. Every field is optional: unset fields come from the nearest
/// folder that sets them, then the workspace, then the defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    /// Default 30 000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Default true. False accepts invalid or self-signed server certificates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_ssl: Option<bool>,
    /// Default true (up to 10 redirects).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_redirects: Option<bool>,
    /// `system` (HTTP_PROXY and friends, the default), `none`, or a proxy URL
    /// (`http://`, `https://` or `socks5://`, credentials as `{{variables}}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
}

impl Settings {
    /// These settings over `parent`'s: fields set here win.
    pub fn over(&self, parent: &Settings) -> Settings {
        Settings {
            timeout_ms: self.timeout_ms.or(parent.timeout_ms),
            verify_ssl: self.verify_ssl.or(parent.verify_ssl),
            follow_redirects: self.follow_redirects.or(parent.follow_redirects),
            proxy: self.proxy.clone().or_else(|| parent.proxy.clone()),
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Settings::default()
    }
}

/// Which kind of form a request sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FormKind {
    /// `application/x-www-form-urlencoded`
    Urlencoded,
    /// `multipart/form-data`, with text and file fields.
    Multipart,
}

/// A form field. When `file` is true, `value` is a path relative to the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormField {
    pub name: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub file: bool,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

impl FormField {
    pub fn text(name: impl Into<String>, value: impl Into<String>) -> Self {
        FormField {
            name: name.into(),
            value: value.into(),
            file: false,
            enabled: true,
        }
    }

    pub fn file(name: impl Into<String>, path: impl Into<String>) -> Self {
        FormField {
            file: true,
            ..FormField::text(name, path)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Form {
    pub kind: FormKind,
    #[serde(default)]
    pub fields: Vec<FormField>,
}

/// A name and a value: a disabled query param or a path param.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Param {
    pub name: String,
    #[serde(default)]
    pub value: String,
}

impl Param {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Param {
            name: name.into(),
            value: value.into(),
        }
    }
}

/// Where an API key goes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApiKeyLocation {
    #[default]
    Header,
    Query,
}

/// How a request authenticates. In files and requests, `None` means "inherit from the folder".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Auth {
    /// No authentication; also stops inheritance from parent folders.
    None,
    Bearer {
        token: String,
    },
    Basic {
        username: String,
        #[serde(default)]
        password: String,
    },
    ApiKey {
        key: String,
        value: String,
        #[serde(default, rename = "in")]
        location: ApiKeyLocation,
    },
    /// The token is obtained (and cached) when the request runs; see [`crate::oauth`].
    #[serde(rename = "oauth2")]
    OAuth2(crate::oauth::OAuth2),
    /// Answers the server's challenge (a second request).
    Digest(crate::signing::DigestAuth),
    /// AWS Signature v4, computed over the request when it is sent.
    #[serde(rename = "awsV4")]
    AwsV4(crate::signing::AwsV4),
    Hawk(crate::signing::Hawk),
    /// NTLMv2 handshake on one connection (HTTP/1.1).
    Ntlm(crate::signing::Ntlm),
    /// A workspace plugin's auth (`plugins/<id>/main.js`), run over the request before it
    /// is sent; `config` values may hold `{{variables}}`.
    Plugin {
        name: String,
        #[serde(default)]
        config: std::collections::BTreeMap<String, String>,
    },
}

impl Auth {
    pub fn label(&self) -> &'static str {
        match self {
            Auth::None => "No auth",
            Auth::Bearer { .. } => "Bearer token",
            Auth::Basic { .. } => "Basic",
            Auth::ApiKey { .. } => "API key",
            Auth::OAuth2(_) => "OAuth 2.0",
            Auth::Digest(_) => "Digest",
            Auth::AwsV4(_) => "AWS Signature",
            Auth::Hawk(_) => "Hawk",
            Auth::Ntlm(_) => "NTLM",
            Auth::Plugin { .. } => "Plugin",
        }
    }
}

/// `application/x-www-form-urlencoded` encoding: like the query, but spaces are `+`.
pub(crate) fn encode_form(value: &str) -> String {
    encode_query(value).replace("%20", "+")
}

pub(crate) fn encode_query(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Adds the auth to a (resolved) request. A header written by hand wins over the auth.
pub fn apply_auth(url: &mut String, headers: &mut Vec<Header>, auth: &Auth) {
    let has = |headers: &Vec<Header>, name: &str| {
        headers
            .iter()
            .any(|h| h.enabled && h.name.eq_ignore_ascii_case(name))
    };
    match auth {
        // The runner swaps it for the token before sending; the others are computed by
        // `send_with` over the built request.
        Auth::None
        | Auth::OAuth2(_)
        | Auth::Digest(_)
        | Auth::AwsV4(_)
        | Auth::Hawk(_)
        | Auth::Ntlm(_)
        | Auth::Plugin { .. } => {}
        Auth::Bearer { token } => {
            if !has(headers, "authorization") {
                headers.push(Header::new("Authorization", format!("Bearer {token}")));
            }
        }
        Auth::Basic { username, password } => {
            if !has(headers, "authorization") {
                let encoded = crate::import::base64(format!("{username}:{password}").as_bytes());
                headers.push(Header::new("Authorization", format!("Basic {encoded}")));
            }
        }
        Auth::ApiKey {
            key,
            value,
            location,
        } => match location {
            ApiKeyLocation::Header => {
                if !has(headers, key) {
                    headers.push(Header::new(key.clone(), value.clone()));
                }
            }
            ApiKeyLocation::Query => {
                let (base, hash) = match url.find('#') {
                    Some(i) => (url[..i].to_string(), url[i..].to_string()),
                    None => (url.clone(), String::new()),
                };
                let sep = if base.contains('?') { '&' } else { '?' };
                *url = format!(
                    "{base}{sep}{}={}{hash}",
                    encode_query(key),
                    encode_query(value)
                );
            }
        },
    }
}

/// An HTTP request ready to be sent. Variables must already be resolved.
///
/// Enabled query params live in `url`; disabled ones are kept in `disabled_params` so the
/// URL stays clean. `:name` path segments are replaced by `path_params` when sending.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: String,
    #[serde(default)]
    pub headers: Vec<Header>,
    /// Raw body (JSON, XML, GraphQL, text). Ignored when `form` or `body_file` is set.
    #[serde(default)]
    pub body: Option<String>,
    /// A form body; wins over `body_file` and `body`.
    #[serde(default)]
    pub form: Option<Form>,
    /// A file sent as the whole body, relative to the workspace. Wins over `body`.
    #[serde(default)]
    pub body_file: Option<String>,
    /// Own settings; unset fields are inherited (resolved before sending).
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub disabled_params: Vec<Param>,
    #[serde(default)]
    pub path_params: Vec<Param>,
    /// `None` = inherit from the folder (resolved before sending).
    #[serde(default)]
    pub auth: Option<Auth>,
    /// Send and store cookies with the environment's jar.
    #[serde(default = "enabled_by_default")]
    pub cookies: bool,
    /// A GraphQL operation; sent as `{query, variables, operationName}` (wins over `body`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphql: Option<Graphql>,
    /// WebSocket requests (`ws://`, `wss://`): the saved messages, in order. gRPC
    /// client streaming sends them too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<crate::websocket::WsMessage>,
    /// gRPC requests (`grpc://`, `grpcs://`): the method and where its descriptors are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grpc: Option<crate::grpc::GrpcTarget>,
    /// SOAP requests: the WSDL and the operation (the envelope is the body).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soap: Option<crate::soap::SoapTarget>,
    /// Socket.IO requests: namespace, path and auth; the saved messages are events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socketio: Option<crate::socketio::SocketIoTarget>,
    /// MQTT requests: client id, credentials and subscriptions; saved messages are
    /// publications (name = topic).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mqtt: Option<crate::mqtt::MqttTarget>,
}

/// A GraphQL operation as it is edited: the query and its variables (JSON text).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Graphql {
    pub query: String,
    #[serde(default)]
    pub variables: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_name: Option<String>,
}

impl Graphql {
    /// The JSON body GraphQL servers expect. Variables that are not valid JSON are sent
    /// as they are written, so the server says what is wrong.
    pub fn payload(&self) -> String {
        let mut out = serde_json::Map::new();
        out.insert(
            "query".into(),
            serde_json::Value::String(self.query.clone()),
        );
        let variables = self.variables.trim();
        if !variables.is_empty() {
            let value = serde_json::from_str(variables)
                .unwrap_or_else(|_| serde_json::Value::String(variables.to_string()));
            out.insert("variables".into(), value);
        }
        if let Some(name) = self
            .operation_name
            .as_deref()
            .filter(|n| !n.trim().is_empty())
        {
            out.insert(
                "operationName".into(),
                serde_json::Value::String(name.to_string()),
            );
        }
        serde_json::Value::Object(out).to_string()
    }
}

impl HttpRequest {
    /// The raw body to send: the GraphQL operation as JSON (or the bare query when the
    /// request says `Content-Type: application/graphql`), else `body`.
    pub fn wire_body(&self) -> Option<String> {
        match &self.graphql {
            Some(g) => {
                let raw = self.headers.iter().any(|h| {
                    h.enabled
                        && h.name.eq_ignore_ascii_case("content-type")
                        && h.value.to_ascii_lowercase().contains("graphql")
                });
                Some(if raw { g.query.clone() } else { g.payload() })
            }
            None => self.body.clone(),
        }
    }

    /// A JSON body `{"query": "...", "variables": {...}}` (how Postman, Insomnia, Bruno,
    /// curl and HAR carry GraphQL) becomes a GraphQL operation. Returns whether it did.
    pub fn promote_graphql(&mut self) -> bool {
        if self.graphql.is_some() || self.form.is_some() {
            return self.graphql.is_some();
        }
        let Some(serde_json::Value::Object(map)) = self
            .body
            .as_deref()
            .and_then(|b| serde_json::from_str::<serde_json::Value>(b).ok())
        else {
            return false;
        };
        let Some(query) = map.get("query").and_then(|q| q.as_str()) else {
            return false;
        };
        let start = query.trim_start();
        let looks_like_graphql = ["query", "mutation", "subscription", "fragment", "{"]
            .iter()
            .any(|w| start.starts_with(w));
        if !looks_like_graphql
            || map
                .keys()
                .any(|k| !["query", "variables", "operationName"].contains(&k.as_str()))
        {
            return false;
        }
        let variables = match map.get("variables") {
            None | Some(serde_json::Value::Null) => String::new(),
            Some(serde_json::Value::Object(o)) if o.is_empty() => String::new(),
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(v) => serde_json::to_string_pretty(v).unwrap_or_default(),
        };
        self.graphql = Some(Graphql {
            query: query.to_string(),
            variables,
            operation_name: map
                .get("operationName")
                .and_then(|n| n.as_str())
                .map(str::to_string),
        });
        self.body = None;
        true
    }

    pub fn new(method: HttpMethod, url: impl Into<String>) -> Self {
        HttpRequest {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: None,
            form: None,
            body_file: None,
            settings: Settings::default(),
            disabled_params: Vec::new(),
            path_params: Vec::new(),
            auth: None,
            cookies: true,
            graphql: None,
            messages: Vec::new(),
            grpc: None,
            soap: None,
            socketio: None,
            mqtt: None,
        }
    }
}

/// What a send may use besides the request: the workspace (for uploads) and a cookie jar.
#[derive(Debug, Default, Clone)]
pub struct SendContext<'a> {
    pub root: Option<&'a Path>,
    pub cookies: Option<Arc<SharedJar>>,
    /// Client certificate (mTLS) as PEM: certificate chain and private key.
    pub client_pem: Option<Vec<u8>>,
}

/// Finds a file a request sends. Paths are relative to the workspace and may not leave
/// it, so a shared collection cannot read and upload other files of your machine.
pub fn workspace_file(root: Option<&Path>, relative: &str) -> Result<PathBuf, SendError> {
    let Some(root) = root else {
        return Err(SendError::File(format!(
            "{relative}: files can only be sent from a workspace"
        )));
    };
    let path = Path::new(relative.trim());
    if relative.trim().is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(SendError::File(format!(
            "{relative}: use a path inside the workspace, like files/photo.png"
        )));
    }
    let full = root.join(path);
    let real = full
        .canonicalize()
        .map_err(|e| SendError::File(format!("{relative}: {e}")))?;
    let real_root = root
        .canonicalize()
        .map_err(|e| SendError::File(format!("{}: {e}", root.display())))?;
    if !real.starts_with(&real_root) {
        return Err(SendError::File(format!(
            "{relative}: links out of the workspace are not followed"
        )));
    }
    if !real.is_file() {
        return Err(SendError::File(format!("{relative}: not a file")));
    }
    Ok(real)
}

/// The Content-Type of a raw body nobody set one for, guessed from its start (as Postman
/// sends the type chosen for the raw body). Mirrors `BodyKind::detect` without a header.
pub fn sniff_content_type(body: &str) -> &'static str {
    let start = body.trim_start();
    let head = start.get(..15).unwrap_or(start).to_ascii_lowercase();
    if start.starts_with('{') || start.starts_with('[') {
        "application/json"
    } else if head.starts_with("<!doctype html") || head.starts_with("<html") {
        "text/html"
    } else if start.starts_with('<') {
        "application/xml"
    } else {
        "text/plain"
    }
}

/// A content type from the file extension, for uploads.
pub fn mime_for(path: &str) -> &'static str {
    let ext = path
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "json" => "application/json",
        "xml" => "application/xml",
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        _ => "application/octet-stream",
    }
}

fn read_file(root: Option<&Path>, relative: &str) -> Result<Vec<u8>, SendError> {
    let path = workspace_file(root, relative)?;
    std::fs::read(&path).map_err(|e| SendError::File(format!("{relative}: {e}")))
}

/// Where the path starts: after `scheme://host[:port]`, or at the start for relative URLs.
fn path_start(url: &str) -> usize {
    match url.find("://") {
        Some(i) => url[i + 3..]
            .find('/')
            .map(|p| i + 3 + p)
            .unwrap_or(url.len()),
        None => 0,
    }
}

/// Names of the `:name` segments in the URL path (not the port), in order.
pub fn path_param_names(url: &str) -> Vec<String> {
    let start = path_start(url);
    let path = &url[start..];
    let path = path.split(['?', '#']).next().unwrap_or("");
    path.split('/')
        .filter_map(|segment| segment.strip_prefix(':'))
        .map(|name| {
            name.chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect::<String>()
        })
        .filter(|name| !name.is_empty())
        .collect()
}

fn encode_segment(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Replaces `:name` path segments with their (URL-encoded) values. Unknown names stay.
pub fn apply_path_params(url: &str, params: &[Param]) -> String {
    if params.is_empty() {
        return url.to_string();
    }
    let start = path_start(url);
    let (head, rest) = url.split_at(start);
    let split = rest.find(['?', '#']).unwrap_or(rest.len());
    let (path, tail) = rest.split_at(split);
    let replaced: Vec<String> = path
        .split('/')
        .map(|segment| {
            let Some(name_and_more) = segment.strip_prefix(':') else {
                return segment.to_string();
            };
            let name: String = name_and_more
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            match params.iter().find(|p| p.name == name) {
                Some(p) if !name.is_empty() => format!(
                    "{}{}",
                    encode_segment(&p.value),
                    &name_and_more[name.len()..]
                ),
                _ => segment.to_string(),
            }
        })
        .collect();
    format!("{head}{}{tail}", replaced.join("/"))
}

/// What came back, with timing and size.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpResponse {
    pub status: u16,
    pub status_text: String,
    pub http_version: String,
    pub headers: Vec<Header>,
    /// The body as text (lossy for binary bodies).
    pub body: String,
    pub body_is_text: bool,
    /// The exact bytes, in base64, for binary bodies (images, PDF, zip...) up to
    /// [`MAX_BINARY_BYTES`]: what the app needs to preview and save them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_base64: Option<String>,
    pub size_bytes: usize,
    pub duration_ms: u64,
    /// The URL that answered, after redirects.
    #[serde(default)]
    pub url: String,
    /// Each redirect followed, in order.
    #[serde(default)]
    pub redirects: Vec<Redirect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timings: Option<Timings>,
    /// The request as it went out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<SentRequest>,
}

/// Where the time of a request went. DNS and connection add up over redirects.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Timings {
    pub dns_ms: u64,
    /// TCP and TLS together: the HTTP client opens both in one step.
    pub connect_ms: u64,
    /// From the request sent to the first byte of the answer (the server's time).
    pub wait_ms: u64,
    pub download_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Redirect {
    pub status: u16,
    /// The URL that answered with the redirect.
    pub url: String,
    pub location: String,
}

/// What actually went out: the headers the client adds included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<Header>,
    /// The body as text; forms and files are described (`name=@path (12 bytes)`).
    #[serde(default)]
    pub body: Option<String>,
}

/// Bodies longer than this are cut in the "sent" view.
const MAX_SENT_BODY: usize = 64 * 1024;

/// Binary bodies bigger than this are not kept for preview or saving.
pub const MAX_BINARY_BYTES: usize = 25 * 1024 * 1024;

/// Content types whose body is bytes, not text (even when they happen to be UTF-8).
pub fn is_binary_type(content_type: &str) -> bool {
    let ct = content_type.to_ascii_lowercase();
    ["image/", "audio/", "video/", "font/"]
        .iter()
        .any(|p| ct.starts_with(p))
        || [
            "application/pdf",
            "application/octet-stream",
            "application/zip",
            "application/gzip",
            "application/x-gzip",
            "application/msword",
            "application/vnd.openxmlformats",
            "application/vnd.ms-excel",
            "application/x-tar",
            "application/x-7z",
            "application/wasm",
        ]
        .iter()
        .any(|p| ct.starts_with(p))
}

/// Decodes standard base64 (with or without padding). `None` when it is not base64.
pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = text
        .bytes()
        .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
        .collect();
    if clean.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= value(*c)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// Why a request could not be completed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "message", rename_all = "camelCase")]
pub enum SendError {
    InvalidUrl(String),
    InvalidHeader(String),
    Timeout(String),
    Connect(String),
    Unresolved(String),
    /// A file to upload is missing or outside the workspace.
    File(String),
    Other(String),
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SendError::InvalidUrl(m) => write!(f, "invalid URL: {m}"),
            SendError::InvalidHeader(m) => write!(f, "invalid header: {m}"),
            SendError::Timeout(m) => write!(f, "timed out: {m}"),
            SendError::Connect(m) => write!(f, "could not connect: {m}"),
            SendError::Unresolved(m) => write!(f, "unresolved variables: {m}"),
            SendError::File(m) => write!(f, "file: {m}"),
            SendError::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for SendError {}

impl From<reqwest::Error> for SendError {
    fn from(err: reqwest::Error) -> Self {
        let message = error_chain(&err);
        if err.is_timeout() {
            SendError::Timeout(message)
        } else if err.is_connect() {
            SendError::Connect(message)
        } else if err.is_builder() {
            SendError::InvalidUrl(message)
        } else {
            SendError::Other(message)
        }
    }
}

fn error_chain(err: &dyn std::error::Error) -> String {
    let mut message = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

fn to_reqwest_method(method: HttpMethod) -> reqwest::Method {
    match method {
        HttpMethod::Get => reqwest::Method::GET,
        HttpMethod::Post => reqwest::Method::POST,
        HttpMethod::Put => reqwest::Method::PUT,
        HttpMethod::Patch => reqwest::Method::PATCH,
        HttpMethod::Delete => reqwest::Method::DELETE,
        HttpMethod::Head => reqwest::Method::HEAD,
        HttpMethod::Options => reqwest::Method::OPTIONS,
    }
}

/// Sends the request and returns the response, whatever its status code.
/// Requests that upload files need [`send_in`].
pub async fn send(request: &HttpRequest) -> Result<HttpResponse, SendError> {
    send_in(request, None).await
}

/// Like [`send`], reading uploaded files from the workspace at `root`.
pub async fn send_in(
    request: &HttpRequest,
    root: Option<&Path>,
) -> Result<HttpResponse, SendError> {
    send_with(
        request,
        &SendContext {
            root,
            ..Default::default()
        },
    )
    .await
}

/// Sends with a workspace and a cookie jar. A `Cookie` header written by hand wins over
/// the jar; cookies set by responses (redirects included) go into it.
pub async fn send_with(
    request: &HttpRequest,
    context: &SendContext<'_>,
) -> Result<HttpResponse, SendError> {
    let root = context.root;
    let mut raw_url = apply_path_params(request.url.trim(), &request.path_params);
    let mut headers = request.headers.clone();
    if let Some(auth) = &request.auth {
        apply_auth(&mut raw_url, &mut headers, auth);
    }
    let url = reqwest::Url::parse(&raw_url)
        .map_err(|e| SendError::InvalidUrl(format!("{raw_url}: {e}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(SendError::InvalidUrl(format!(
            "unsupported scheme '{}', use http or https",
            url.scheme()
        )));
    }

    let settings = &request.settings;
    let timeout = Duration::from_millis(settings.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS));
    // A disabled header named like an automatic one stops it (User-Agent, Accept-Encoding,
    // Content-Type), as a disabled header stops an inherited one.
    let stopped = |name: &str| {
        request
            .headers
            .iter()
            .any(|h| !h.enabled && h.name.trim().eq_ignore_ascii_case(name))
    };
    let probe = Arc::new(crate::timing::Probe::default());
    let redirects: Arc<std::sync::Mutex<Vec<Redirect>>> = Arc::default();
    let policy = if settings.follow_redirects == Some(false) {
        reqwest::redirect::Policy::none()
    } else {
        let redirects = redirects.clone();
        reqwest::redirect::Policy::custom(move |attempt| {
            if let Ok(mut list) = redirects.lock() {
                list.push(Redirect {
                    status: attempt.status().as_u16(),
                    url: attempt
                        .previous()
                        .last()
                        .map(|u| u.to_string())
                        .unwrap_or_default(),
                    location: attempt.url().to_string(),
                });
            }
            if attempt.previous().len() > MAX_REDIRECTS {
                attempt.error(format!("more than {MAX_REDIRECTS} redirects"))
            } else {
                attempt.follow()
            }
        })
    };
    let mut client = reqwest::Client::builder()
        .timeout(timeout)
        .redirect(policy)
        .dns_resolver(Arc::new(crate::timing::TimedResolver(probe.clone())))
        .connector_layer(crate::timing::TimingLayer(probe.clone()));
    if !stopped("user-agent") {
        client = client.user_agent(USER_AGENT);
    }
    if stopped("accept-encoding") {
        client = client.no_gzip().no_brotli().no_deflate();
    }
    if settings.verify_ssl == Some(false) {
        client = client.danger_accept_invalid_certs(true);
    }
    match settings.proxy.as_deref().map(str::trim) {
        None | Some("") | Some("system") => {}
        Some("none") => client = client.no_proxy(),
        Some(url) => {
            let proxy = reqwest::Proxy::all(url)
                .map_err(|e| SendError::InvalidUrl(format!("proxy {url}: {e}")))?;
            client = client.proxy(proxy);
        }
    }
    if let Some(pem) = &context.client_pem {
        let identity = reqwest::Identity::from_pem(pem)
            .map_err(|e| SendError::File(format!("client certificate: {e}")))?;
        client = client.identity(identity);
    }
    let jar = context.cookies.clone().filter(|_| request.cookies);
    if let Some(jar) = &jar {
        client = client.cookie_provider(jar.clone());
    }
    // NTLM authenticates the connection, which HTTP/2 does not allow.
    if matches!(request.auth, Some(Auth::Ntlm(_))) {
        client = client.http1_only();
    }
    let client = client.build()?;
    let mut sent_body: Option<String> = None;

    let has_header = |name: &str| {
        headers
            .iter()
            .any(|h| h.enabled && h.name.trim().eq_ignore_ascii_case(name))
    };
    let multipart = matches!(&request.form, Some(f) if f.kind == FormKind::Multipart);
    let mut builder = client.request(to_reqwest_method(request.method), url);
    for header in headers.iter().filter(|h| {
        // The multipart boundary lives in Content-Type, so Pulpo always writes that one.
        h.enabled
            && !h.name.trim().is_empty()
            && !(multipart && h.name.trim().eq_ignore_ascii_case("content-type"))
    }) {
        let name = reqwest::header::HeaderName::from_bytes(header.name.trim().as_bytes())
            .map_err(|_| SendError::InvalidHeader(header.name.clone()))?;
        let value = reqwest::header::HeaderValue::from_str(&header.value)
            .map_err(|_| SendError::InvalidHeader(format!("{}: {}", header.name, header.value)))?;
        builder = builder.header(name, value);
    }
    if let Some(form) = &request.form {
        let fields = form
            .fields
            .iter()
            .filter(|f| f.enabled && !f.name.is_empty());
        match form.kind {
            FormKind::Urlencoded => {
                let pairs: Vec<String> = fields
                    .map(|f| format!("{}={}", encode_form(&f.name), encode_form(&f.value)))
                    .collect();
                if !has_header("content-type") && !stopped("content-type") {
                    builder = builder.header(
                        reqwest::header::CONTENT_TYPE,
                        "application/x-www-form-urlencoded",
                    );
                }
                sent_body = Some(pairs.join("&"));
                builder = builder.body(pairs.join("&"));
            }
            FormKind::Multipart => {
                let mut parts = reqwest::multipart::Form::new();
                let mut described = Vec::new();
                for field in fields {
                    if field.file {
                        let bytes = read_file(root, &field.value)?;
                        described.push(format!(
                            "{}=@{} ({} bytes)",
                            field.name,
                            field.value,
                            bytes.len()
                        ));
                        let file_name = Path::new(&field.value)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let part = reqwest::multipart::Part::bytes(bytes)
                            .file_name(file_name)
                            .mime_str(mime_for(&field.value))
                            .map_err(|e| SendError::Other(e.to_string()))?;
                        parts = parts.part(field.name.clone(), part);
                    } else {
                        described.push(format!("{}={}", field.name, field.value));
                        parts = parts.text(field.name.clone(), field.value.clone());
                    }
                }
                sent_body = Some(format!("multipart/form-data:\n{}", described.join("\n")));
                builder = builder.multipart(parts);
            }
        }
    } else if let Some(file) = request
        .body_file
        .as_deref()
        .filter(|f| !f.trim().is_empty())
    {
        let bytes = read_file(root, file)?;
        sent_body = Some(format!("@{file} ({} bytes)", bytes.len()));
        if !has_header("content-type") && !stopped("content-type") {
            builder = builder.header(reqwest::header::CONTENT_TYPE, mime_for(file));
        }
        builder = builder.body(bytes);
    } else if let Some(body) = &request.wire_body() {
        if !body.is_empty() && !has_header("content-type") && !stopped("content-type") {
            builder = builder.header(reqwest::header::CONTENT_TYPE, sniff_content_type(body));
        }
        if !body.is_empty() {
            sent_body = Some(if body.len() > MAX_SENT_BODY {
                let mut cut = MAX_SENT_BODY;
                while !body.is_char_boundary(cut) {
                    cut -= 1;
                }
                format!("{}… ({} bytes in all)", &body[..cut], body.len())
            } else {
                body.clone()
            });
        }
        builder = builder.body(body.clone());
    }

    let mut built = builder.build()?;
    // A header written by hand wins over the auth.
    let signed = request
        .auth
        .as_ref()
        .filter(|_| !has_header("authorization"));
    let now = crate::oauth::now();
    let challenged = match signed {
        Some(Auth::AwsV4(config)) => {
            crate::signing::sign_aws(&mut built, config, now).map_err(SendError::Other)?;
            None
        }
        Some(Auth::Hawk(config)) => {
            crate::signing::sign_hawk(&mut built, config, now).map_err(SendError::Other)?;
            None
        }
        Some(auth @ (Auth::Digest(_) | Auth::Ntlm(_))) => {
            let retry = built.try_clone().ok_or_else(|| {
                SendError::Other(format!(
                    "{} cannot send a multipart body twice; use a raw body or a file",
                    auth.label()
                ))
            })?;
            if matches!(auth, Auth::Ntlm(_)) {
                built.headers_mut().insert(
                    reqwest::header::AUTHORIZATION,
                    reqwest::header::HeaderValue::from_str(&format!(
                        "NTLM {}",
                        crate::signing::ntlm_negotiate()
                    ))
                    .map_err(|e| SendError::Other(e.to_string()))?,
                );
            }
            Some((auth, retry))
        }
        _ => None,
    };
    let mut sent = describe_sent(&built, sent_body.clone(), &stopped, jar.as_deref());

    let started = Instant::now();
    let mut response = client.execute(built).await?;
    if let Some((auth, mut retry)) = challenged {
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            let offered: Vec<String> = response
                .headers()
                .get_all(reqwest::header::WWW_AUTHENTICATE)
                .iter()
                .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
                .collect();
            let answer = match auth {
                Auth::Digest(config) => {
                    crate::signing::find_challenge(&offered, "Digest").map(|challenge| {
                        let uri = match retry.url().query() {
                            Some(q) => format!("{}?{q}", retry.url().path()),
                            None => retry.url().path().to_string(),
                        };
                        let body = retry.body().and_then(|b| b.as_bytes()).map(<[u8]>::to_vec);
                        let cnonce = uuid::Uuid::new_v4().simple().to_string();
                        crate::signing::digest_header(
                            config,
                            challenge,
                            retry.method().as_str(),
                            &uri,
                            body.as_deref(),
                            &cnonce[..16],
                            1,
                        )
                    })
                }
                Auth::Ntlm(config) => crate::signing::find_challenge(&offered, "NTLM")
                    .filter(|challenge| !challenge.is_empty())
                    .map(|challenge| crate::signing::ntlm_authenticate(config, challenge, now)),
                _ => None,
            };
            if let Some(answer) = answer {
                let answer = answer.map_err(SendError::Other)?;
                // Read the first answer so that the connection can be used again.
                response.bytes().await?;
                retry.headers_mut().insert(
                    reqwest::header::AUTHORIZATION,
                    reqwest::header::HeaderValue::from_str(&answer)
                        .map_err(|e| SendError::Other(e.to_string()))?,
                );
                sent = describe_sent(&retry, sent_body, &stopped, jar.as_deref());
                response = client.execute(retry).await?;
            }
        }
    }
    let first_byte_ms = started.elapsed().as_millis() as u64;
    let final_url = response.url().to_string();
    let status = response.status();
    let http_version = format!("{:?}", response.version());
    let headers: Vec<Header> = response
        .headers()
        .iter()
        .map(|(name, value)| Header::new(name.as_str(), String::from_utf8_lossy(value.as_bytes())))
        .collect();
    let bytes = response.bytes().await?;
    let duration_ms = started.elapsed().as_millis() as u64;
    let (dns_ms, connect_ms) = (probe.dns_ms(), probe.connect_ms());
    let timings = Timings {
        dns_ms,
        connect_ms,
        wait_ms: first_byte_ms.saturating_sub(dns_ms + connect_ms),
        download_ms: duration_ms.saturating_sub(first_byte_ms),
    };
    let redirects = redirects.lock().map(|r| r.clone()).unwrap_or_default();

    let content_type = headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("content-type"))
        .map(|h| h.value.clone())
        .unwrap_or_default();
    let (body, body_is_text) = match std::str::from_utf8(&bytes) {
        Ok(text) => (text.to_string(), true),
        Err(_) => (String::from_utf8_lossy(&bytes).into_owned(), false),
    };
    let body_base64 = ((!body_is_text || is_binary_type(&content_type))
        && bytes.len() <= MAX_BINARY_BYTES)
        .then(|| crate::import::base64(&bytes));

    Ok(HttpResponse {
        status: status.as_u16(),
        status_text: status.canonical_reason().unwrap_or("").to_string(),
        http_version,
        headers,
        body,
        body_is_text,
        body_base64,
        size_bytes: bytes.len(),
        duration_ms,
        url: final_url,
        redirects,
        timings: Some(timings),
        sent: Some(sent),
    })
}

/// The request as it goes on the wire: its headers plus the ones the client adds when
/// sending (User-Agent, Accept, Accept-Encoding, Cookie, Host, Content-Length).
fn describe_sent(
    request: &reqwest::Request,
    body: Option<String>,
    stopped: &dyn Fn(&str) -> bool,
    jar: Option<&SharedJar>,
) -> SentRequest {
    let mut headers: Vec<Header> = request
        .headers()
        .iter()
        .map(|(n, v)| Header::new(n.as_str(), String::from_utf8_lossy(v.as_bytes())))
        .collect();
    let has = |headers: &Vec<Header>, name: &str| {
        headers.iter().any(|h| h.name.eq_ignore_ascii_case(name))
    };
    if !has(&headers, "user-agent") && !stopped("user-agent") {
        headers.push(Header::new("user-agent", USER_AGENT));
    }
    if !has(&headers, "accept") {
        headers.push(Header::new("accept", "*/*"));
    }
    if !has(&headers, "accept-encoding") && !stopped("accept-encoding") {
        headers.push(Header::new("accept-encoding", "gzip, deflate, br"));
    }
    if let (Some(jar), false) = (jar, has(&headers, "cookie")) {
        if let Some(cookie) = reqwest::cookie::CookieStore::cookies(jar, request.url()) {
            headers.push(Header::new(
                "cookie",
                String::from_utf8_lossy(cookie.as_bytes()),
            ));
        }
    }
    let url = request.url();
    let host = match (url.host_str(), url.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_string(),
        _ => String::new(),
    };
    headers.push(Header::new("host", host));
    if let Some(len) = request.body().and_then(|b| b.as_bytes()).map(|b| b.len()) {
        headers.push(Header::new("content-length", len.to_string()));
    }
    SentRequest {
        method: request.method().to_string(),
        url: url.to_string(),
        headers,
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_each_kind_of_auth() {
        let mut url = "https://api.test/x?a=1#top".to_string();
        let mut headers = vec![];
        apply_auth(&mut url, &mut headers, &Auth::Bearer { token: "t".into() });
        assert_eq!(headers, vec![Header::new("Authorization", "Bearer t")]);

        let mut headers = vec![];
        apply_auth(
            &mut url,
            &mut headers,
            &Auth::Basic {
                username: "ana".into(),
                password: "pw".into(),
            },
        );
        assert_eq!(headers[0].value, "Basic YW5hOnB3");

        let mut headers = vec![Header::new("authorization", "Bearer by-hand")];
        apply_auth(&mut url, &mut headers, &Auth::Bearer { token: "t".into() });
        assert_eq!(headers.len(), 1, "a header written by hand wins");

        let mut headers = vec![];
        apply_auth(
            &mut url,
            &mut headers,
            &Auth::ApiKey {
                key: "X-Key".into(),
                value: "k".into(),
                location: ApiKeyLocation::Header,
            },
        );
        assert_eq!(headers, vec![Header::new("X-Key", "k")]);

        apply_auth(
            &mut url,
            &mut headers,
            &Auth::ApiKey {
                key: "api key".into(),
                value: "a&b".into(),
                location: ApiKeyLocation::Query,
            },
        );
        assert_eq!(url, "https://api.test/x?a=1&api%20key=a%26b#top");
    }

    #[test]
    fn finds_path_params_but_not_ports() {
        assert_eq!(
            path_param_names("http://localhost:8080/orders/:orderId/items/:item_id?x=:no"),
            ["orderId", "item_id"]
        );
        assert_eq!(path_param_names("{{base}}/users/:id"), ["id"]);
        assert!(path_param_names("https://api.test/plain").is_empty());
    }

    #[test]
    fn replaces_path_params_and_encodes_values() {
        let params = [Param::new("orderId", "a b/c"), Param::new("unused", "x")];
        assert_eq!(
            apply_path_params(
                "https://api.test:8443/orders/:orderId/lines?x=:orderId",
                &params
            ),
            "https://api.test:8443/orders/a%20b%2Fc/lines?x=:orderId"
        );
        assert_eq!(
            apply_path_params("https://api.test/:missing", &params),
            "https://api.test/:missing"
        );
        assert_eq!(
            apply_path_params("https://api.test/:orderId.json", &params),
            "https://api.test/a%20b%2Fc.json"
        );
    }
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Answers one request with a JSON echo of the method, a header and the body.
    async fn echo_server(status_line: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await.unwrap();
                buffer.extend_from_slice(&chunk[..read]);
                let text = String::from_utf8_lossy(&buffer);
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if buffer.len() >= end + 4 + length || read == 0 {
                        break;
                    }
                }
                if read == 0 {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&buffer).to_string();
            let (head, body) = text.split_once("\r\n\r\n").unwrap();
            let method = head.split_whitespace().next().unwrap();
            let tenant = head
                .lines()
                .find_map(|l| l.strip_prefix("x-tenant-id: "))
                .unwrap_or("");
            let payload = format!(r#"{{"method":"{method}","tenant":"{tenant}","body":{body:?}}}"#);
            let reply = format!(
                "{status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
                payload.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        });
        format!("http://{address}")
    }

    /// Answers one request with the raw request (head and body) as its body.
    async fn raw_echo() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await.unwrap();
                buffer.extend_from_slice(&chunk[..read]);
                let text = String::from_utf8_lossy(&buffer).to_string();
                let done = match text.find("\r\n\r\n") {
                    Some(end) => {
                        let length = text[..end]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        buffer.len() >= end + 4 + length
                    }
                    None => false,
                };
                if done || read == 0 {
                    break;
                }
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                buffer.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
            socket.write_all(&buffer).await.unwrap();
        });
        format!("http://{address}")
    }

    #[tokio::test]
    async fn sends_urlencoded_forms() {
        let url = raw_echo().await;
        let mut request = HttpRequest::new(HttpMethod::Post, url);
        request.body = Some("ignored".into());
        request.form = Some(Form {
            kind: FormKind::Urlencoded,
            fields: vec![
                FormField::text("q", "a b&c"),
                FormField {
                    enabled: false,
                    ..FormField::text("off", "1")
                },
                FormField::text("n", "ñ"),
            ],
        });
        let echoed = send(&request).await.unwrap().body;
        assert!(echoed.contains("content-type: application/x-www-form-urlencoded"));
        assert!(echoed.ends_with("\r\n\r\nq=a+b%26c&n=%C3%B1"), "{echoed}");
    }

    #[tokio::test]
    async fn sends_multipart_forms_and_files_from_the_workspace() {
        let ws = tempfile::tempdir().unwrap();
        std::fs::create_dir(ws.path().join("files")).unwrap();
        std::fs::write(ws.path().join("files/hola.txt"), "hola pulpo").unwrap();

        let url = raw_echo().await;
        let mut request = HttpRequest::new(HttpMethod::Post, url);
        request
            .headers
            .push(Header::new("Content-Type", "multipart/form-data"));
        request.form = Some(Form {
            kind: FormKind::Multipart,
            fields: vec![
                FormField::text("title", "Hello"),
                FormField::file("doc", "files/hola.txt"),
            ],
        });
        let echoed = send_in(&request, Some(ws.path())).await.unwrap().body;
        assert!(
            echoed.contains("content-type: multipart/form-data; boundary="),
            "{echoed}"
        );
        assert_eq!(
            echoed.matches("content-type: multipart").count(),
            1,
            "the hand-written one is dropped"
        );
        assert!(echoed.contains("name=\"title\"\r\n\r\nHello"));
        assert!(echoed.contains(
            "name=\"doc\"; filename=\"hola.txt\"\r\nContent-Type: text/plain\r\n\r\nhola pulpo"
        ));

        let error = send(&request).await.unwrap_err();
        assert!(
            matches!(error, SendError::File(_)),
            "no workspace, no files"
        );
    }

    /// Answers one request with a fixed raw response.
    async fn reply_once(reply: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 4096];
            let _ = socket.read(&mut buffer).await.unwrap();
            socket.write_all(reply.as_bytes()).await.unwrap();
        });
        format!("http://{address}")
    }

    #[tokio::test]
    async fn can_stop_following_redirects() {
        let url = reply_once(
            "HTTP/1.1 302 Found
location: http://127.0.0.1:9/never
content-length: 0
connection: close

",
        )
        .await;
        let mut request = HttpRequest::new(HttpMethod::Get, url);
        request.settings.follow_redirects = Some(false);
        let response = send(&request).await.unwrap();
        assert_eq!(response.status, 302);
        assert!(response.headers.iter().any(|h| h.name == "location"));
    }

    #[tokio::test]
    async fn sends_through_a_proxy() {
        let proxy = raw_echo().await;
        let mut request = HttpRequest::new(HttpMethod::Get, "http://api.example.invalid/orders");
        request.settings.proxy = Some(proxy);
        let echoed = send(&request).await.unwrap().body;
        assert!(
            echoed.starts_with("GET http://api.example.invalid/orders HTTP/1.1"),
            "the proxy gets the absolute URL: {echoed}"
        );

        request.settings.proxy = Some("not a url".into());
        assert!(matches!(
            send(&request).await.unwrap_err(),
            SendError::InvalidUrl(_)
        ));
    }

    #[test]
    fn settings_inherit_field_by_field() {
        let folder = Settings {
            timeout_ms: Some(1000),
            verify_ssl: Some(false),
            proxy: Some("none".into()),
            ..Default::default()
        };
        let own = Settings {
            timeout_ms: Some(50),
            follow_redirects: Some(false),
            ..Default::default()
        };
        assert_eq!(
            own.over(&folder),
            Settings {
                timeout_ms: Some(50),
                verify_ssl: Some(false),
                follow_redirects: Some(false),
                proxy: Some("none".into()),
            }
        );
        assert!(Settings::default().is_empty());
    }

    #[tokio::test]
    async fn sends_a_file_as_the_body() {
        let ws = tempfile::tempdir().unwrap();
        std::fs::write(ws.path().join("data.json"), "{\"a\":1}").unwrap();
        let url = raw_echo().await;
        let mut request = HttpRequest::new(HttpMethod::Put, url);
        request.body_file = Some("data.json".into());
        let echoed = send_in(&request, Some(ws.path())).await.unwrap().body;
        assert!(echoed.contains("content-type: application/json"));
        assert!(echoed.ends_with("{\"a\":1}"));
    }

    #[tokio::test]
    async fn sends_the_detected_type_of_a_raw_body_and_stops_automatic_headers() {
        let url = raw_echo().await;
        let mut request = HttpRequest::new(HttpMethod::Post, url);
        request.body = Some("  {\"a\": 1}".into());
        let echoed = send(&request).await.unwrap().body.to_ascii_lowercase();
        assert!(
            echoed.contains("content-type: application/json"),
            "{echoed}"
        );
        assert!(echoed.contains("user-agent: pulpo/"));
        assert!(echoed.contains("accept-encoding: gzip"));

        let url = raw_echo().await;
        let mut request = HttpRequest::new(HttpMethod::Post, url);
        request.body = Some("hola".into());
        for name in ["User-Agent", "Accept-Encoding", "content-type"] {
            request.headers.push(Header {
                enabled: false,
                ..Header::new(name, "")
            });
        }
        let echoed = send(&request).await.unwrap().body.to_ascii_lowercase();
        for gone in ["user-agent:", "accept-encoding:", "content-type:"] {
            assert!(
                !echoed.contains(gone),
                "{gone} should be stopped:\n{echoed}"
            );
        }
        assert_eq!(sniff_content_type("<!DOCTYPE html><p>"), "text/html");
        assert_eq!(sniff_content_type("<a/>"), "application/xml");
        assert_eq!(sniff_content_type("hola"), "text/plain");
    }

    #[tokio::test]
    async fn keeps_the_bytes_of_binary_bodies() {
        let png: &'static [u8] = b"\x89PNG\r\n\x1a\n\x00\xff";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 1024];
            let _ = socket.read(&mut buffer).await.unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                png.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(png).await.unwrap();
        });
        let response = send(&HttpRequest::new(
            HttpMethod::Get,
            format!("http://{address}"),
        ))
        .await
        .unwrap();
        assert!(!response.body_is_text);
        assert_eq!(
            decode_base64(response.body_base64.as_deref().unwrap()).unwrap(),
            png
        );

        let text = send(&HttpRequest::new(HttpMethod::Get, raw_echo().await))
            .await
            .unwrap();
        assert_eq!(text.body_base64, None, "text bodies are not doubled");
    }

    /// `/a` redirects to `/b`, which answers 200.
    async fn redirect_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buffer = [0u8; 4096];
                let read = socket.read(&mut buffer).await.unwrap();
                let text = String::from_utf8_lossy(&buffer[..read]).to_string();
                let reply = if text.starts_with("POST /a") || text.starts_with("GET /a") {
                    "HTTP/1.1 302 Found\r\nlocation: /b\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
                };
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        format!("http://{address}")
    }

    /// Answers the first request with a 401 challenge and the next one, on the same
    /// connection, with 200 and the `Authorization` it got.
    async fn challenge_server(challenge: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 8192];
            for round in 0..2 {
                let read = socket.read(&mut buffer).await.unwrap();
                let text = String::from_utf8_lossy(&buffer[..read]).to_string();
                let auth = text
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .starts_with("authorization:")
                            .then(|| l[14..].trim().to_string())
                    })
                    .unwrap_or_default();
                let reply = if round == 0 {
                    format!(
                        "HTTP/1.1 401 Unauthorized\r\nwww-authenticate: {challenge}\r\n\
                         content-length: 4\r\n\r\nnope"
                    )
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{auth}",
                        auth.len()
                    )
                };
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        format!("http://{address}")
    }

    #[tokio::test]
    async fn answers_a_digest_challenge() {
        let base =
            challenge_server(r#"Digest realm="r", nonce="n1", qop="auth", opaque="o""#).await;
        let mut request = HttpRequest::new(HttpMethod::Get, format!("{base}/x?a=1"));
        request.auth = Some(Auth::Digest(crate::signing::DigestAuth {
            username: "ana".into(),
            password: "pw".into(),
        }));
        let response = send(&request).await.unwrap();
        assert_eq!(response.status, 200);
        assert!(
            response
                .body
                .starts_with(r#"Digest username="ana", realm="r", nonce="n1", uri="/x?a=1""#),
            "{}",
            response.body
        );
        assert!(response.body.contains(r#"opaque="o""#));
        let sent = response.sent.unwrap();
        assert!(sent.headers.iter().any(|h| h.value.starts_with("Digest ")));
    }

    #[tokio::test]
    async fn completes_the_ntlm_handshake_on_one_connection() {
        // A minimal challenge: no target name, no target info.
        let base =
            challenge_server("NTLM TlRMTVNTUAACAAAAAAAAAAAAAAAFgoIACQkJCQkJCQkAAAAAAAAAAA==").await;
        let mut request = HttpRequest::new(HttpMethod::Post, format!("{base}/x"));
        request.body = Some("hi".into());
        request.auth = Some(Auth::Ntlm(crate::signing::Ntlm {
            username: "ana".into(),
            password: "pw".into(),
            domain: "CORP".into(),
            workstation: String::new(),
        }));
        let response = send(&request).await.unwrap();
        assert_eq!(response.status, 200);
        let message = decode_base64(response.body.trim_start_matches("NTLM ")).unwrap();
        assert_eq!(&message[..9], b"NTLMSSP\0\x03");
    }

    #[tokio::test]
    async fn a_hand_written_authorization_header_wins_over_signing() {
        let base = challenge_server("Basic").await;
        let mut request = HttpRequest::new(HttpMethod::Get, format!("{base}/x"));
        request
            .headers
            .push(Header::new("Authorization", "Bearer mine"));
        request.auth = Some(Auth::AwsV4(crate::signing::AwsV4 {
            access_key: "AK".into(),
            secret_key: "SK".into(),
            region: "eu-west-1".into(),
            service: "execute-api".into(),
            ..Default::default()
        }));
        let response = send(&request).await.unwrap();
        assert_eq!(response.status, 401);
        let sent = response.sent.unwrap();
        let auth: Vec<_> = sent
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case("authorization"))
            .collect();
        assert_eq!(auth.len(), 1);
        assert_eq!(auth[0].value, "Bearer mine");
    }

    #[tokio::test]
    async fn reports_redirects_timings_and_what_was_sent() {
        let base = redirect_server().await;
        let mut request = HttpRequest::new(HttpMethod::Post, format!("{base}/a"));
        request.headers.push(Header::new("X-Tenant", "t1"));
        request.body = Some("{\"a\": 1}".into());
        let response = send(&request).await.unwrap();

        assert_eq!(response.status, 200);
        assert_eq!(response.url, format!("{base}/b"));
        assert_eq!(
            response.redirects,
            [Redirect {
                status: 302,
                url: format!("{base}/a"),
                location: format!("{base}/b"),
            }]
        );
        let t = response.timings.unwrap();
        assert_eq!(t.dns_ms, 0, "an IP address needs no DNS");
        assert!(t.connect_ms + t.wait_ms + t.download_ms <= response.duration_ms + 1);

        let sent = response.sent.unwrap();
        assert_eq!(
            (sent.method.as_str(), sent.url.as_str()),
            ("POST", format!("{base}/a").as_str())
        );
        assert_eq!(sent.body.as_deref(), Some("{\"a\": 1}"));
        let header = |name: &str| {
            sent.headers
                .iter()
                .find(|h| h.name == name)
                .map(|h| h.value.clone())
        };
        assert_eq!(header("x-tenant").as_deref(), Some("t1"));
        assert_eq!(header("content-type").as_deref(), Some("application/json"));
        assert_eq!(header("content-length").as_deref(), Some("8"));
        assert_eq!(header("accept").as_deref(), Some("*/*"));
        assert!(header("user-agent").unwrap().starts_with("Pulpo/"));
        assert!(header("host").unwrap().starts_with("127.0.0.1:"));
    }

    #[test]
    fn decodes_base64() {
        for bytes in [
            &b""[..],
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"\x00\xff\x10 pulpo",
        ] {
            assert_eq!(decode_base64(&crate::import::base64(bytes)).unwrap(), bytes);
        }
        assert_eq!(decode_base64("aG9sYQ").unwrap(), b"hola", "without padding");
        assert_eq!(decode_base64("a"), None);
        assert_eq!(decode_base64("ab$c"), None);
        assert!(is_binary_type("image/svg+xml") && is_binary_type("application/PDF"));
        assert!(!is_binary_type("application/json"));
    }

    #[test]
    fn workspace_files_cannot_leave_the_workspace() {
        let parent = tempfile::tempdir().unwrap();
        let ws = parent.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        std::fs::write(parent.path().join("secret.txt"), "x").unwrap();
        std::fs::write(ws.join("ok.txt"), "x").unwrap();

        assert!(workspace_file(Some(&ws), "ok.txt").is_ok());
        assert!(workspace_file(Some(&ws), "./ok.txt").is_ok());
        for bad in ["../secret.txt", "", "missing.txt"] {
            assert!(workspace_file(Some(&ws), bad).is_err(), "{bad}");
        }
        let absolute = parent.path().join("secret.txt");
        assert!(workspace_file(Some(&ws), &absolute.to_string_lossy()).is_err());
        assert!(workspace_file(None, "ok.txt").is_err());
    }

    #[tokio::test]
    async fn sends_method_headers_and_body() {
        let url = echo_server("HTTP/1.1 201 Created").await;
        let mut request = HttpRequest::new(HttpMethod::Post, format!("{url}/orders"));
        request.headers.push(Header::new("X-Tenant-ID", "test"));
        request.headers.push(Header {
            name: "X-Ignored".into(),
            value: "nope".into(),
            enabled: false,
        });
        request.body = Some("hola".into());

        let response = send(&request).await.unwrap();

        assert_eq!(response.status, 201);
        assert_eq!(response.status_text, "Created");
        assert!(response.body_is_text);
        assert_eq!(
            response.body,
            r#"{"method":"POST","tenant":"test","body":"hola"}"#
        );
        assert_eq!(response.size_bytes, response.body.len());
        assert!(response
            .headers
            .iter()
            .any(|h| h.name == "content-type" && h.value == "application/json"));
    }

    #[tokio::test]
    async fn returns_error_statuses_as_responses() {
        let url = echo_server("HTTP/1.1 404 Not Found").await;
        let response = send(&HttpRequest::new(HttpMethod::Get, url)).await.unwrap();
        assert_eq!(response.status, 404);
    }

    #[tokio::test]
    async fn rejects_invalid_urls() {
        let error = send(&HttpRequest::new(HttpMethod::Get, "not a url"))
            .await
            .unwrap_err();
        assert!(matches!(error, SendError::InvalidUrl(_)));
    }

    #[tokio::test]
    async fn rejects_unsupported_schemes() {
        let error = send(&HttpRequest::new(HttpMethod::Get, "ftp://example.com"))
            .await
            .unwrap_err();
        assert!(matches!(error, SendError::InvalidUrl(_)));
    }

    #[tokio::test]
    async fn reports_connection_failures() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let error = send(&HttpRequest::new(
            HttpMethod::Get,
            format!("http://{address}"),
        ))
        .await
        .unwrap_err();
        assert!(matches!(error, SendError::Connect(_)), "{error:?}");
    }

    #[test]
    fn serializes_requests_in_camel_case() {
        let mut request = HttpRequest::new(HttpMethod::Get, "http://localhost");
        request.settings.timeout_ms = Some(500);
        let json = serde_json::to_string(&request).unwrap();
        assert!(json.contains(r#""method":"GET""#));
        assert!(json.contains(r#""settings":{"timeoutMs":500}"#));
    }
}
