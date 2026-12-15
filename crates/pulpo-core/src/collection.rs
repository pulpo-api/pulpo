//! Collections stored as plain files in a workspace folder.
//!
//! Layout:
//! ```text
//! my-api/
//! ├── pulpo.yaml                      workspace file
//! └── 01-orders/                      a folder (optional _folder.yaml for its name)
//!     ├── 01-create-order.pulpo.yaml  a request
//!     └── 01-create-order.body.json   its body, next to it
//! ```
//! Pulpo always writes these files in one canonical form so diffs stay small.

use crate::http::{
    ApiKeyLocation, Auth, Form, FormField, FormKind, Header, HttpRequest, Param, Settings,
};
use crate::{HttpMethod, Protocol};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const WORKSPACE_FILE: &str = "pulpo.yaml";
pub const FOLDER_FILE: &str = "_folder.yaml";
pub const REQUEST_SUFFIX: &str = ".pulpo.yaml";
pub const FORMAT_VERSION: u32 = 1;
pub const REQUEST_SCHEMA_URL: &str =
    "https://raw.githubusercontent.com/pulpo-api/pulpo/main/schemas/request.v1.schema.json";

pub(crate) const SKIPPED_DIRS: [&str; 6] = [
    ".git",
    ".pulpo",
    "node_modules",
    "environments",
    "target",
    crate::flow::FLOWS_DIR,
];

/// How a request body is stored next to the request file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BodyKind {
    Json,
    Xml,
    Html,
    Javascript,
    Graphql,
    Text,
}

/// What `body:` says in a request file: a raw body kind (stored in a sidecar file),
/// a form (stored in `form:`) or a file of the workspace (`bodyFile:`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum BodyModeV1 {
    Json,
    Xml,
    Html,
    Javascript,
    Graphql,
    Text,
    Urlencoded,
    Multipart,
    File,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FormFieldV1 {
    name: String,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    file: Option<String>,
    #[serde(default = "yes")]
    enabled: bool,
}

fn yes() -> bool {
    true
}

/// The raw body kind to store in a sidecar, or None when the request has no raw body
/// (or sends a form or a file instead, which win over it).
fn raw_body_kind(request: &HttpRequest) -> Option<BodyKind> {
    if request.graphql.is_some() {
        return Some(BodyKind::Graphql);
    }
    if request.form.is_some() || request.body_file.as_deref().is_some_and(|f| !f.is_empty()) {
        return None;
    }
    let body = request.body.as_deref().filter(|b| !b.is_empty())?;
    Some(BodyKind::detect(&request.headers, body))
}

impl BodyKind {
    pub const ALL: [BodyKind; 6] = [
        BodyKind::Json,
        BodyKind::Xml,
        BodyKind::Html,
        BodyKind::Javascript,
        BodyKind::Graphql,
        BodyKind::Text,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            BodyKind::Json => "json",
            BodyKind::Xml => "xml",
            BodyKind::Html => "html",
            BodyKind::Javascript => "javascript",
            BodyKind::Graphql => "graphql",
            BodyKind::Text => "text",
        }
    }

    pub(crate) fn extension(self) -> &'static str {
        match self {
            BodyKind::Json => "json",
            BodyKind::Xml => "xml",
            BodyKind::Html => "html",
            BodyKind::Javascript => "js",
            BodyKind::Graphql => "graphql",
            BodyKind::Text => "txt",
        }
    }

    /// Guesses the kind from the request headers, falling back to the body itself.
    pub fn detect(headers: &[Header], body: &str) -> BodyKind {
        let content_type = headers
            .iter()
            .find(|h| h.enabled && h.name.eq_ignore_ascii_case("content-type"))
            .map(|h| h.value.to_ascii_lowercase())
            .unwrap_or_default();
        if content_type.contains("json") {
            BodyKind::Json
        } else if content_type.contains("html") {
            // Before xml: application/xhtml+xml is HTML.
            BodyKind::Html
        } else if content_type.contains("xml") {
            BodyKind::Xml
        } else if content_type.contains("javascript") || content_type.contains("ecmascript") {
            BodyKind::Javascript
        } else if content_type.contains("graphql") {
            BodyKind::Graphql
        } else if content_type.is_empty() {
            let trimmed = body.trim_start();
            let lower = trimmed.get(..15).unwrap_or(trimmed).to_ascii_lowercase();
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                BodyKind::Json
            } else if lower.starts_with("<!doctype html") || lower.starts_with("<html") {
                BodyKind::Html
            } else if trimmed.starts_with('<') {
                BodyKind::Xml
            } else {
                BodyKind::Text
            }
        } else {
            BodyKind::Text
        }
    }
}

/// A request as shown in the tree. `id` is its path relative to the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestEntry {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub request: HttpRequest,
    #[serde(default)]
    pub scripts: Scripts,
    /// Named sets of values a flow can run the request with (B11.4).
    #[serde(default)]
    pub datasets: Vec<Dataset>,
}

/// A named set of values for a request: a login of Francisco, of María…
/// `data` is JSON text; its fields go into the JSON body (the rest of the body stays)
/// and are `{{variables}}` of that step. Values may use the environment's variables.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dataset {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub data: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DatasetFileV1 {
    name: String,
    #[serde(default)]
    description: String,
    /// A map in the file, or JSON text when it is not valid JSON (`{{id}}` without quotes).
    #[serde(default)]
    data: serde_json::Value,
}

impl From<DatasetFileV1> for Dataset {
    fn from(file: DatasetFileV1) -> Self {
        let data = match file.data {
            serde_json::Value::Null => String::new(),
            serde_json::Value::String(text) => text,
            value => serde_json::to_string_pretty(&value).unwrap_or_default(),
        };
        Dataset {
            name: file.name,
            description: file.description,
            data,
        }
    }
}

/// Writes the `datasets:` block: valid JSON as a one-line map, anything else as text.
fn datasets_yaml(datasets: &[Dataset]) -> String {
    if datasets.is_empty() {
        return String::new();
    }
    let mut out = String::from("datasets:\n");
    for d in datasets {
        out.push_str(&format!("  - name: {}\n", quote(&d.name)));
        if !d.description.is_empty() {
            out.push_str(&format!("    description: {}\n", quote(&d.description)));
        }
        let data = match serde_json::from_str::<serde_json::Value>(&d.data) {
            Ok(value @ serde_json::Value::Object(_)) => value.to_string(),
            _ if d.data.trim().is_empty() => continue,
            _ => quote(&d.data),
        };
        out.push_str(&format!("    data: {data}\n"));
    }
    out
}

/// Pre-request and test scripts, stored next to the request (or folder) as
/// `<stem>.pre.js` and `<stem>.test.js`. Empty scripts mean "no file".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scripts {
    #[serde(default)]
    pub pre: String,
    #[serde(default)]
    pub test: String,
}

impl Scripts {
    pub fn is_empty(&self) -> bool {
        self.pre.trim().is_empty() && self.test.trim().is_empty()
    }
}

pub const FOLDER_SCRIPT_STEM: &str = "_folder";

/// A node of the collection tree.
// Requests are bigger than folders, but trees are small and only walked or serialized,
// so boxing them would add noise for no gain.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TreeNode {
    Folder {
        id: String,
        name: String,
        children: Vec<TreeNode>,
        /// Auth for the requests inside (`None` = inherit from the parent).
        #[serde(default)]
        auth: Option<Auth>,
        /// Settings for the requests inside (unset fields come from the parent).
        #[serde(default)]
        settings: Settings,
        /// Headers every request inside sends (unless it sets the same one).
        #[serde(default)]
        headers: Vec<Header>,
    },
    Request(RequestEntry),
}

/// A workspace loaded from disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub root: String,
    pub name: String,
    pub tree: Vec<TreeNode>,
    /// Auth for every request of the workspace, unless a folder or request says otherwise.
    #[serde(default)]
    pub auth: Option<Auth>,
    /// Settings for every request, unless a folder or request sets them.
    #[serde(default)]
    pub settings: Settings,
    /// Headers every request sends, unless a folder or the request sets the same one.
    #[serde(default)]
    pub headers: Vec<Header>,
    /// The AIs the team lets this collection use (`ai.allowed` of `pulpo.yaml`); empty: any.
    #[serde(default)]
    pub ai_allowed: Vec<String>,
    /// The AI app its team recommends (`ai.client`), shown first in the ✦ panel.
    #[serde(default)]
    pub ai_client: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "message", rename_all = "camelCase")]
pub enum CollectionError {
    NotAWorkspace(String),
    AlreadyAWorkspace(String),
    InvalidFile(String),
    InvalidPath(String),
    Io(String),
}

impl fmt::Display for CollectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CollectionError::NotAWorkspace(m) => {
                write!(f, "not a Pulpo workspace (no {WORKSPACE_FILE}): {m}")
            }
            CollectionError::AlreadyAWorkspace(m) => write!(f, "already a Pulpo workspace: {m}"),
            CollectionError::InvalidFile(m) => write!(f, "invalid file: {m}"),
            CollectionError::InvalidPath(m) => write!(f, "invalid path: {m}"),
            CollectionError::Io(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for CollectionError {}

pub(crate) fn io_error(path: &Path, err: std::io::Error) -> CollectionError {
    CollectionError::Io(format!("{}: {err}", path.display()))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceFileV1 {
    version: u32,
    name: String,
    #[serde(default)]
    headers: Vec<Header>,
    #[serde(default)]
    auth: Option<Auth>,
    #[serde(default)]
    settings: Settings,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    ai: Option<AiPolicy>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderFileV1 {
    version: u32,
    name: String,
    #[serde(default)]
    headers: Vec<Header>,
    #[serde(default)]
    auth: Option<Auth>,
    #[serde(default)]
    settings: Settings,
    #[serde(default)]
    source: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RequestFileV1 {
    version: u32,
    name: String,
    protocol: Protocol,
    #[serde(default)]
    method: Option<HttpMethod>,
    url: String,
    #[serde(default)]
    headers: Vec<Header>,
    #[serde(default)]
    body: Option<BodyModeV1>,
    #[serde(default)]
    form: Vec<FormFieldV1>,
    #[serde(default)]
    body_file: Option<String>,
    #[serde(default)]
    settings: Settings,
    /// Before settings existed the timeout was top-level; still read, written in settings.
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default = "yes")]
    cookies: bool,
    #[serde(default)]
    path_params: Vec<Param>,
    #[serde(default)]
    disabled_params: Vec<Param>,
    #[serde(default)]
    auth: Option<Auth>,
    /// GraphQL: which operation of the query to run.
    #[serde(default)]
    operation_name: Option<String>,
    /// WebSocket: saved messages.
    #[serde(default)]
    messages: Vec<crate::websocket::WsMessage>,
    /// gRPC: method and `.proto` files.
    #[serde(default)]
    grpc: Option<crate::grpc::GrpcTarget>,
    /// SOAP: WSDL and operation.
    #[serde(default)]
    soap: Option<crate::soap::SoapTarget>,
    /// Socket.IO: namespace, path and auth.
    #[serde(default)]
    socketio: Option<crate::socketio::SocketIoTarget>,
    /// MQTT: client id, credentials, subscriptions.
    #[serde(default)]
    mqtt: Option<crate::mqtt::MqttTarget>,
    /// Named sets of values for flows.
    #[serde(default)]
    datasets: Vec<DatasetFileV1>,
}

/// GraphQL variables of a request live next to it, as JSON.
pub const VARIABLES_SUFFIX: &str = ".variables.json";

pub(crate) fn variables_path(request_file: &Path) -> PathBuf {
    request_file.with_file_name(format!("{}{VARIABLES_SUFFIX}", stem_of(request_file)))
}

pub(crate) fn check_version(version: u32, path: &Path) -> Result<(), CollectionError> {
    if version == FORMAT_VERSION {
        Ok(())
    } else {
        Err(CollectionError::InvalidFile(format!(
            "{}: unsupported version {version}, this Pulpo reads version {FORMAT_VERSION}",
            path.display()
        )))
    }
}

pub(crate) fn parse_yaml<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, CollectionError> {
    let text = fs::read_to_string(path).map_err(|e| io_error(path, e))?;
    serde_norway::from_str(&text)
        .map_err(|e| CollectionError::InvalidFile(format!("{}: {e}", path.display())))
}

// ---------------------------------------------------------------- canonical writer

/// Quotes a string as a YAML double-quoted scalar.
pub(crate) fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Writes an `auth:` block (nothing when `auth` is None = inherit).
fn auth_yaml(auth: Option<&Auth>) -> String {
    let Some(auth) = auth else {
        return String::new();
    };
    let mut out = String::from("auth:\n");
    match auth {
        Auth::None => out.push_str("  type: \"none\"\n"),
        Auth::Bearer { token } => {
            out.push_str("  type: \"bearer\"\n");
            out.push_str(&format!("  token: {}\n", quote(token)));
        }
        Auth::Basic { username, password } => {
            out.push_str("  type: \"basic\"\n");
            out.push_str(&format!("  username: {}\n", quote(username)));
            out.push_str(&format!("  password: {}\n", quote(password)));
        }
        Auth::ApiKey {
            key,
            value,
            location,
        } => {
            out.push_str("  type: \"apiKey\"\n");
            out.push_str(&format!("  key: {}\n", quote(key)));
            out.push_str(&format!("  value: {}\n", quote(value)));
            let place = match location {
                ApiKeyLocation::Header => "header",
                ApiKeyLocation::Query => "query",
            };
            out.push_str(&format!("  in: {}\n", quote(place)));
        }
        Auth::Digest(config) => {
            out.push_str("  type: \"digest\"\n");
            out.push_str(&format!("  username: {}\n", quote(&config.username)));
            out.push_str(&format!("  password: {}\n", quote(&config.password)));
        }
        Auth::AwsV4(config) => {
            out.push_str("  type: \"awsV4\"\n");
            out.push_str(&format!("  accessKey: {}\n", quote(&config.access_key)));
            out.push_str(&format!("  secretKey: {}\n", quote(&config.secret_key)));
            if !config.session_token.is_empty() {
                out.push_str(&format!(
                    "  sessionToken: {}\n",
                    quote(&config.session_token)
                ));
            }
            out.push_str(&format!("  region: {}\n", quote(&config.region)));
            out.push_str(&format!("  service: {}\n", quote(&config.service)));
        }
        Auth::Hawk(config) => {
            out.push_str("  type: \"hawk\"\n");
            out.push_str(&format!("  id: {}\n", quote(&config.id)));
            out.push_str(&format!("  key: {}\n", quote(&config.key)));
            out.push_str(&format!(
                "  algorithm: {}\n",
                quote(config.algorithm.as_str())
            ));
            if !config.ext.is_empty() {
                out.push_str(&format!("  ext: {}\n", quote(&config.ext)));
            }
            if config.payload {
                out.push_str("  payload: true\n");
            }
        }
        Auth::Plugin { name, config } => {
            out.push_str("  type: \"plugin\"\n");
            out.push_str(&format!("  name: {}\n", quote(name)));
            if !config.is_empty() {
                out.push_str("  config:\n");
                for (key, value) in config {
                    out.push_str(&format!("    {}: {}\n", quote(key), quote(value)));
                }
            }
        }
        Auth::Ntlm(config) => {
            out.push_str("  type: \"ntlm\"\n");
            out.push_str(&format!("  username: {}\n", quote(&config.username)));
            out.push_str(&format!("  password: {}\n", quote(&config.password)));
            if !config.domain.is_empty() {
                out.push_str(&format!("  domain: {}\n", quote(&config.domain)));
            }
            if !config.workstation.is_empty() {
                out.push_str(&format!("  workstation: {}\n", quote(&config.workstation)));
            }
        }
        Auth::OAuth2(config) => {
            use crate::oauth::{ClientAuth, Grant};
            out.push_str("  type: \"oauth2\"\n");
            out.push_str(&format!("  grant: {}\n", quote(config.grant.as_str())));
            let mut field = |name: &str, value: &str, keep: bool| {
                if keep {
                    out.push_str(&format!("  {name}: {}\n", quote(value)));
                }
            };
            let code = config.grant == Grant::AuthorizationCode;
            let password = config.grant == Grant::Password;
            field(
                "authUrl",
                &config.auth_url,
                code || !config.auth_url.is_empty(),
            );
            field("tokenUrl", &config.token_url, true);
            field("clientId", &config.client_id, true);
            field(
                "clientSecret",
                &config.client_secret,
                !config.client_secret.is_empty(),
            );
            field("scope", &config.scope, !config.scope.is_empty());
            field(
                "username",
                &config.username,
                password || !config.username.is_empty(),
            );
            field(
                "password",
                &config.password,
                password || !config.password.is_empty(),
            );
            field(
                "redirectUri",
                &config.redirect_uri,
                !config.redirect_uri.is_empty(),
            );
            field(
                "revokeUrl",
                &config.revoke_url,
                !config.revoke_url.is_empty(),
            );
            if !config.pkce {
                out.push_str("  pkce: false\n");
            }
            if config.client_auth == ClientAuth::Body {
                out.push_str("  clientAuth: \"body\"\n");
            }
            if config.header_prefix != crate::oauth::bearer() {
                out.push_str(&format!(
                    "  headerPrefix: {}\n",
                    quote(&config.header_prefix)
                ));
            }
        }
    }
    out
}

/// Writes a `settings:` block (nothing when no setting is set).
fn settings_yaml(settings: &Settings) -> String {
    if settings.is_empty() {
        return String::new();
    }
    let mut out = String::from("settings:\n");
    if let Some(timeout) = settings.timeout_ms {
        out.push_str(&format!("  timeoutMs: {timeout}\n"));
    }
    if let Some(verify) = settings.verify_ssl {
        out.push_str(&format!("  verifySsl: {verify}\n"));
    }
    if let Some(follow) = settings.follow_redirects {
        out.push_str(&format!("  followRedirects: {follow}\n"));
    }
    if let Some(proxy) = &settings.proxy {
        out.push_str(&format!("  proxy: {}\n", quote(proxy)));
    }
    out
}

/// Writes a `headers:` list (nothing when there are none).
fn headers_yaml(headers: &[Header]) -> String {
    if headers.is_empty() {
        return String::new();
    }
    let mut out = String::from("headers:\n");
    for header in headers {
        out.push_str(&format!("  - name: {}\n", quote(&header.name)));
        out.push_str(&format!("    value: {}\n", quote(&header.value)));
        if !header.enabled {
            out.push_str("    enabled: false\n");
        }
    }
    out
}

/// `pulpo.yaml` and `_folder.yaml` share one canonical form.
fn meta_yaml(meta: &FolderMeta) -> String {
    let source = meta
        .source
        .as_ref()
        .map(|s| format!("source: {}\n", quote(s)))
        .unwrap_or_default();
    let ai = meta
        .ai
        .as_ref()
        .map(|p| {
            let list: Vec<String> = p.allowed.iter().map(|a| quote(a)).collect();
            let client = p
                .client
                .as_ref()
                .map(|c| format!("  client: {}\n", quote(c)))
                .unwrap_or_default();
            format!("ai:\n  allowed: [{}]\n{client}", list.join(", "))
        })
        .unwrap_or_default();
    format!(
        "version: {FORMAT_VERSION}\nname: {}\n{source}{ai}{}{}{}",
        quote(&meta.name),
        headers_yaml(&meta.headers),
        auth_yaml(meta.auth.as_ref()),
        settings_yaml(&meta.settings)
    )
}

fn named(name: &str) -> FolderMeta {
    FolderMeta {
        name: name.to_string(),
        ..Default::default()
    }
}

fn request_yaml(entry: &RequestEntry, body: Option<BodyKind>) -> String {
    let mut out = format!("# yaml-language-server: $schema={REQUEST_SCHEMA_URL}\n");
    out.push_str(&format!("version: {FORMAT_VERSION}\n"));
    out.push_str(&format!("name: {}\n", quote(&entry.name)));
    let protocol = protocol_of(entry);
    out.push_str(&format!("protocol: {}\n", quote(protocol.as_str())));
    if matches!(
        protocol,
        Protocol::Http | Protocol::Graphql | Protocol::Sse | Protocol::Soap
    ) {
        out.push_str(&format!(
            "method: {}\n",
            quote(&entry.request.method.to_string())
        ));
    }
    out.push_str(&format!("url: {}\n", quote(&entry.request.url)));
    for (key, params) in [
        ("pathParams", &entry.request.path_params),
        ("disabledParams", &entry.request.disabled_params),
    ] {
        if !params.is_empty() {
            out.push_str(&format!("{key}:\n"));
            for param in params {
                out.push_str(&format!("  - name: {}\n", quote(&param.name)));
                out.push_str(&format!("    value: {}\n", quote(&param.value)));
            }
        }
    }
    out.push_str(&headers_yaml(&entry.request.headers));
    out.push_str(&auth_yaml(entry.request.auth.as_ref()));
    if let Some(form) = &entry.request.form {
        let mode = match form.kind {
            FormKind::Urlencoded => "urlencoded",
            FormKind::Multipart => "multipart",
        };
        out.push_str(&format!("body: {}\n", quote(mode)));
        if !form.fields.is_empty() {
            out.push_str("form:\n");
            for field in &form.fields {
                out.push_str(&format!("  - name: {}\n", quote(&field.name)));
                let key = if field.file { "file" } else { "value" };
                out.push_str(&format!("    {key}: {}\n", quote(&field.value)));
                if !field.enabled {
                    out.push_str("    enabled: false\n");
                }
            }
        }
    } else if let Some(file) = entry.request.body_file.as_deref().filter(|f| !f.is_empty()) {
        out.push_str("body: \"file\"\n");
        out.push_str(&format!("bodyFile: {}\n", quote(file)));
    } else if let Some(kind) = body {
        out.push_str(&format!("body: {}\n", quote(kind.as_str())));
        if let Some(name) = entry
            .request
            .graphql
            .as_ref()
            .and_then(|g| g.operation_name.as_deref())
            .filter(|n| !n.is_empty())
        {
            out.push_str(&format!("operationName: {}\n", quote(name)));
        }
    }
    if let Some(t) = &entry.request.mqtt {
        out.push_str("mqtt:\n");
        if !t.client_id.is_empty() {
            out.push_str(&format!("  clientId: {}\n", quote(&t.client_id)));
        }
        if !t.username.is_empty() {
            out.push_str(&format!("  username: {}\n", quote(&t.username)));
        }
        if !t.password.is_empty() {
            out.push_str(&format!("  password: {}\n", quote(&t.password)));
        }
        if !t.subscribe.is_empty() {
            out.push_str("  subscribe:\n");
            for s in &t.subscribe {
                out.push_str(&format!("    - {}\n", quote(s)));
            }
        }
        out.push_str(&format!("  qos: {}\n", t.qos));
        if t.retain {
            out.push_str("  retain: true\n");
        }
    }
    if let Some(t) = &entry.request.socketio {
        out.push_str("socketio:\n");
        out.push_str(&format!("  namespace: {}\n", quote(&t.namespace)));
        if t.path != "/socket.io" {
            out.push_str(&format!("  path: {}\n", quote(&t.path)));
        }
        if !t.auth.is_empty() {
            out.push_str(&format!("  auth: {}\n", quote(&t.auth)));
        }
    }
    if let Some(s) = &entry.request.soap {
        out.push_str("soap:\n");
        out.push_str(&format!("  wsdl: {}\n", quote(&s.wsdl)));
        out.push_str(&format!("  operation: {}\n", quote(&s.operation)));
    }
    if let Some(g) = &entry.request.grpc {
        out.push_str("grpc:\n");
        out.push_str(&format!("  method: {}\n", quote(&g.method)));
        if !g.proto_files.is_empty() {
            out.push_str("  protoFiles:\n");
            for f in &g.proto_files {
                out.push_str(&format!("    - {}\n", quote(f)));
            }
        }
    }
    if !entry.request.messages.is_empty() {
        out.push_str("messages:\n");
        for m in &entry.request.messages {
            out.push_str(&format!("  - name: {}\n", quote(&m.name)));
            out.push_str(&format!("    body: {}\n", block_or_quoted(&m.body, 6)));
        }
    }
    out.push_str(&settings_yaml(&entry.request.settings));
    if !entry.request.cookies {
        out.push_str("cookies: false\n");
    }
    out.push_str(&datasets_yaml(&entry.datasets));
    out
}

/// The protocol a request is saved with: `ws://`/`wss://` URLs are WebSocket, an
/// operation makes it GraphQL, and back to HTTP when neither holds.
pub(crate) fn protocol_of(entry: &RequestEntry) -> Protocol {
    if crate::grpc::is_grpc_url(&entry.request.url) {
        return Protocol::Grpc;
    }
    if entry.request.mqtt.is_some() || crate::mqtt::is_mqtt_url(&entry.request.url) {
        return Protocol::Mqtt;
    }
    if entry.request.socketio.is_some() {
        return Protocol::Socketio;
    }
    if entry.request.soap.is_some() {
        return Protocol::Soap;
    }
    let ws = crate::websocket::is_websocket_url(&entry.request.url);
    let stream = crate::sse::is_event_stream(&entry.request);
    let graphql = entry.request.graphql.is_some();
    match entry.protocol {
        Protocol::Http | Protocol::Graphql | Protocol::Websocket | Protocol::Sse if ws => {
            Protocol::Websocket
        }
        Protocol::Http | Protocol::Graphql | Protocol::Websocket | Protocol::Sse if stream => {
            Protocol::Sse
        }
        Protocol::Http | Protocol::Websocket | Protocol::Sse if graphql => Protocol::Graphql,
        Protocol::Graphql if !graphql => Protocol::Http,
        Protocol::Websocket
        | Protocol::Sse
        | Protocol::Grpc
        | Protocol::Soap
        | Protocol::Socketio
        | Protocol::Mqtt => Protocol::Http,
        p => p,
    }
}

/// Multi-line text as a YAML literal block (it diffs line by line); one line, or text a
/// block cannot hold exactly, as a quoted string.
fn block_or_quoted(text: &str, indent: usize) -> String {
    let body = text.strip_suffix('\n').unwrap_or(text);
    let safe = text.contains('\n')
        && !body.is_empty()
        && !body.starts_with([' ', '\t'])
        && !body.ends_with('\n')
        && !body.contains('\r')
        && !text.ends_with("\n\n");
    if !safe {
        return quote(text);
    }
    let chomp = if text.ends_with('\n') { "" } else { "-" };
    let pad = " ".repeat(indent);
    let lines: Vec<String> = body
        .split('\n')
        .map(|l| {
            if l.is_empty() {
                String::new()
            } else {
                format!("{pad}{l}")
            }
        })
        .collect();
    format!("|{chomp}\n{}", lines.join("\n"))
}

// ---------------------------------------------------------------- paths

/// Joins a workspace-relative path, refusing anything that would leave the workspace.
pub(crate) fn resolve(root: &Path, relative: &str) -> Result<PathBuf, CollectionError> {
    let rel = Path::new(relative);
    if relative.is_empty() {
        return Ok(root.to_path_buf());
    }
    if rel.is_absolute() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(CollectionError::InvalidPath(relative.to_string()));
    }
    Ok(root.join(rel))
}

pub(crate) fn relative_id(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

pub(crate) fn stem_of(request_file: &Path) -> String {
    let name = request_file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    name.strip_suffix(REQUEST_SUFFIX)
        .unwrap_or(&name)
        .to_string()
}

pub(crate) fn script_path(stem_file: &Path, stem: &str, phase: &str) -> PathBuf {
    stem_file.with_file_name(format!("{stem}.{phase}.js"))
}

fn read_script(path: &Path) -> Result<String, CollectionError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(io_error(path, e)),
    }
}

fn write_script(path: &Path, source: &str) -> Result<(), CollectionError> {
    if source.trim().is_empty() {
        if path.exists() {
            fs::remove_file(path).map_err(|e| io_error(path, e))?;
        }
        Ok(())
    } else {
        fs::write(path, source).map_err(|e| io_error(path, e))
    }
}

fn read_scripts(file: &Path, stem: &str) -> Result<Scripts, CollectionError> {
    Ok(Scripts {
        pre: read_script(&script_path(file, stem, "pre"))?,
        test: read_script(&script_path(file, stem, "test"))?,
    })
}

fn write_scripts(file: &Path, stem: &str, scripts: &Scripts) -> Result<(), CollectionError> {
    write_script(&script_path(file, stem, "pre"), &scripts.pre)?;
    write_script(&script_path(file, stem, "test"), &scripts.test)
}

/// Scripts of a folder (`""` = workspace root), from `_folder.pre.js` and `_folder.test.js`.
pub fn folder_scripts(root: &Path, folder_id: &str) -> Result<Scripts, CollectionError> {
    let dir = resolve(root, folder_id)?;
    read_scripts(&dir.join(FOLDER_FILE), FOLDER_SCRIPT_STEM)
}

/// Writes the scripts of a folder (`""` = workspace root). Empty scripts remove the files.
pub fn save_folder_scripts(
    root: &Path,
    folder_id: &str,
    scripts: &Scripts,
) -> Result<(), CollectionError> {
    let dir = resolve(root, folder_id)?;
    if !dir.is_dir() {
        return Err(CollectionError::InvalidPath(folder_id.to_string()));
    }
    write_scripts(&dir.join(FOLDER_FILE), FOLDER_SCRIPT_STEM, scripts)
}

/// What `pulpo.yaml` or a `_folder.yaml` says: the name and what the requests inside
/// inherit (headers, auth, settings).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderMeta {
    pub name: String,
    /// Only in `pulpo.yaml`: which AIs the team lets the collection use (shared in git).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiPolicy>,
    #[serde(default)]
    pub headers: Vec<Header>,
    #[serde(default)]
    pub auth: Option<Auth>,
    #[serde(default)]
    pub settings: Settings,
    /// The contract this folder is generated from (an OpenAPI file), relative to the
    /// workspace; `pulpo sync` compares the two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// The AIs a collection may be sent to, written by the team in `pulpo.yaml`:
/// `ai: { allowed: [local, anthropic] }`. Values are the app's AI presets (`ollama`,
/// `lmstudio`, `anthropic`, `openai`, `gemini`, `mistral`, `deepseek`, `groq`,
/// `openrouter`, `custom`) and `local` for the models on the person's computer.
/// Empty or absent: any.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AiPolicy {
    #[serde(default)]
    pub allowed: Vec<String>,
    /// The AI app the team works with for this collection (`claude`, `codex`, `vscode`,
    /// `cursor`, `gemini`…): the ✦ panel shows it first. For subscriptions without an API
    /// key (Claude Pro/Max, Gemini), the way in is that app with `pulpo mcp`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
}

/// Reads a folder's meta (`""` = the workspace). A folder without `_folder.yaml` is named
/// after its directory.
pub(crate) fn read_meta(root: &Path, folder_id: &str) -> Result<FolderMeta, CollectionError> {
    if folder_id.is_empty() {
        let file = root.join(WORKSPACE_FILE);
        let parsed: WorkspaceFileV1 = parse_yaml(&file)?;
        return Ok(FolderMeta {
            name: parsed.name,
            ai: parsed.ai,
            headers: parsed.headers,
            auth: parsed.auth,
            settings: parsed.settings,
            source: parsed.source,
        });
    }
    let dir = resolve(root, folder_id)?;
    if !dir.is_dir() {
        return Err(CollectionError::InvalidPath(folder_id.to_string()));
    }
    let file = dir.join(FOLDER_FILE);
    if !file.is_file() {
        return Ok(FolderMeta {
            name: dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            ..Default::default()
        });
    }
    let parsed: FolderFileV1 = parse_yaml(&file)?;
    Ok(FolderMeta {
        name: parsed.name,
        ai: None,
        headers: parsed.headers,
        auth: parsed.auth,
        settings: parsed.settings,
        source: parsed.source,
    })
}

pub(crate) fn write_meta(
    root: &Path,
    folder_id: &str,
    meta: &FolderMeta,
) -> Result<(), CollectionError> {
    let file = if folder_id.is_empty() {
        root.join(WORKSPACE_FILE)
    } else {
        resolve(root, folder_id)?.join(FOLDER_FILE)
    };
    fs::write(&file, meta_yaml(meta)).map_err(|e| io_error(&file, e))
}

/// Links a folder (`""` = the workspace) to the contract it is generated from.
pub fn set_folder_source(
    root: &Path,
    folder_id: &str,
    source: Option<&str>,
) -> Result<(), CollectionError> {
    let mut meta = read_meta(root, folder_id)?;
    meta.source = source.map(str::to_string);
    write_meta(root, folder_id, &meta)
}

/// What a folder (`""` = the workspace) sets for the requests inside.
pub fn folder_meta(root: &Path, folder_id: &str) -> Result<FolderMeta, CollectionError> {
    read_meta(root, folder_id)
}

/// Saves headers, auth and settings of a folder (`""` = the workspace). The name is kept:
/// renaming also renames the directory (see `organize::rename`).
pub fn save_folder_meta(
    root: &Path,
    folder_id: &str,
    meta: &FolderMeta,
) -> Result<(), CollectionError> {
    let current = read_meta(root, folder_id)?;
    write_meta(
        root,
        folder_id,
        &FolderMeta {
            name: current.name,
            source: current.source,
            ai: current.ai,
            ..meta.clone()
        },
    )
}

/// The headers a request really sends: the workspace's, then each folder's going down
/// (a deeper one replaces a header with the same name), then its own. A header of the
/// request with the same name wins, and a disabled one stops the inherited header.
pub fn effective_headers(
    root: &Path,
    entry: &RequestEntry,
) -> Result<Vec<Header>, CollectionError> {
    let same = |a: &Header, b: &Header| a.name.trim().eq_ignore_ascii_case(b.name.trim());
    let mut inherited: Vec<Header> = Vec::new();
    for folder in ancestor_folders(&entry.id) {
        for header in read_meta(root, &folder)?.headers {
            inherited.retain(|h| !same(h, &header));
            if header.enabled && !header.name.trim().is_empty() {
                inherited.push(header);
            }
        }
    }
    inherited.retain(|h| !entry.request.headers.iter().any(|own| same(own, h)));
    inherited.extend(entry.request.headers.iter().cloned());
    Ok(inherited)
}

/// Auth set on a folder (`""` = the workspace, from `pulpo.yaml`). `None` = not set.
pub fn folder_auth(root: &Path, folder_id: &str) -> Result<Option<Auth>, CollectionError> {
    Ok(read_meta(root, folder_id)?.auth)
}

/// Sets (or clears, with `None`) the auth of a folder (`""` = the workspace).
pub fn save_folder_auth(
    root: &Path,
    folder_id: &str,
    auth: Option<&Auth>,
) -> Result<(), CollectionError> {
    let mut meta = read_meta(root, folder_id)?;
    meta.auth = auth.cloned();
    write_meta(root, folder_id, &meta)
}

/// Settings of a folder (`""` = the workspace); empty when it sets none.
pub fn folder_settings(root: &Path, folder_id: &str) -> Result<Settings, CollectionError> {
    Ok(read_meta(root, folder_id)?.settings)
}

/// Replaces the settings of a folder (`""` = the workspace).
pub fn save_folder_settings(
    root: &Path,
    folder_id: &str,
    settings: &Settings,
) -> Result<(), CollectionError> {
    let mut meta = read_meta(root, folder_id)?;
    meta.settings = settings.clone();
    write_meta(root, folder_id, &meta)
}

/// The settings a request really uses: its own, then each folder's going up, then the
/// workspace's. Fields nobody sets stay `None` (the engine defaults apply).
pub fn effective_settings(root: &Path, entry: &RequestEntry) -> Result<Settings, CollectionError> {
    let mut settings = entry.request.settings.clone();
    for folder in ancestor_folders(&entry.id).into_iter().rev() {
        settings = settings.over(&folder_settings(root, &folder)?);
    }
    Ok(settings)
}

/// The auth a request really uses: its own, or the nearest folder's going up to the
/// workspace. Returns the auth and where it comes from (request id, folder id or "").
pub fn effective_auth(
    root: &Path,
    entry: &RequestEntry,
) -> Result<(Auth, String), CollectionError> {
    if let Some(auth) = &entry.request.auth {
        return Ok((auth.clone(), entry.id.clone()));
    }
    for folder in ancestor_folders(&entry.id).into_iter().rev() {
        if let Some(auth) = folder_auth(root, &folder)? {
            return Ok((auth, folder));
        }
    }
    Ok((Auth::None, String::new()))
}

/// The folders a request lives in, from the workspace root down: `["", "a", "a/b"]`.
pub fn ancestor_folders(request_id: &str) -> Vec<String> {
    let mut folders = vec![String::new()];
    let parts: Vec<&str> = request_id.split('/').collect();
    for i in 1..parts.len() {
        folders.push(parts[..i].join("/"));
    }
    folders
}

pub(crate) fn body_path(request_file: &Path, kind: BodyKind) -> PathBuf {
    request_file.with_file_name(format!(
        "{}.body.{}",
        stem_of(request_file),
        kind.extension()
    ))
}

/// Lowercase ASCII slug for file names: "Create order!" -> "create-order".
pub fn slugify(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-').to_string();
    if slug.is_empty() {
        "untitled".to_string()
    } else {
        slug
    }
}

/// Splits `07-create-order...` into (Some(7), "create-order...").
pub(crate) fn split_order(name: &str) -> (Option<u32>, &str) {
    let digits = name.chars().take_while(|c| c.is_ascii_digit()).count();
    match (
        name[..digits].parse::<u32>(),
        name[digits..].strip_prefix('-'),
    ) {
        (Ok(n), Some(rest)) => (Some(n), rest),
        _ => (None, name),
    }
}

/// Sort key for folder entries: by the `NN-` number (so 100 comes after 11), then by name;
/// entries without a number go last.
pub(crate) fn order_key(name: &str) -> (u32, String) {
    let (order, _) = split_order(name);
    (order.unwrap_or(u32::MAX), name.to_string())
}

fn next_order(dir: &Path) -> Result<u32, CollectionError> {
    let mut max = 0;
    for entry in fs::read_dir(dir).map_err(|e| io_error(dir, e))? {
        let entry = entry.map_err(|e| io_error(dir, e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let digits: String = name.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<u32>() {
            max = max.max(n);
        }
    }
    Ok(max + 1)
}

// ---------------------------------------------------------------- loading

/// Creates `pulpo.yaml` in an existing folder.
pub fn init_workspace(root: &Path, name: &str) -> Result<(), CollectionError> {
    let file = root.join(WORKSPACE_FILE);
    if file.exists() {
        return Err(CollectionError::AlreadyAWorkspace(
            root.display().to_string(),
        ));
    }
    fs::create_dir_all(root).map_err(|e| io_error(root, e))?;
    fs::write(&file, meta_yaml(&named(name))).map_err(|e| io_error(&file, e))
}

/// Reads the whole workspace tree.
pub fn load_workspace(root: &Path) -> Result<Workspace, CollectionError> {
    let file = root.join(WORKSPACE_FILE);
    if !file.is_file() {
        return Err(CollectionError::NotAWorkspace(root.display().to_string()));
    }
    let workspace: WorkspaceFileV1 = parse_yaml(&file)?;
    check_version(workspace.version, &file)?;
    Ok(Workspace {
        root: root.display().to_string(),
        name: workspace.name,
        tree: load_dir(root, root)?,
        auth: workspace.auth,
        settings: workspace.settings,
        headers: workspace.headers,
        ai_client: workspace.ai.as_ref().and_then(|p| p.client.clone()),
        ai_allowed: workspace.ai.map(|p| p.allowed).unwrap_or_default(),
    })
}

fn load_dir(root: &Path, dir: &Path) -> Result<Vec<TreeNode>, CollectionError> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| io_error(dir, e))?
        .collect::<Result<_, _>>()
        .map_err(|e| io_error(dir, e))?;
    entries.sort_by_key(|e| order_key(&e.file_name().to_string_lossy()));

    // The listing says which files exist: no opening of scripts that are not there (each
    // failed open costs on Windows, where the antivirus looks at it too).
    let names: HashSet<String> = entries
        .iter()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    // Requests are read in parallel, folders in order; then all go back in place.
    enum Slot {
        Ready(Box<TreeNode>),
        Request(PathBuf),
    }
    let mut slots = Vec::new();
    for entry in entries {
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        // The listing already knows the type (no extra call per entry on Windows).
        let is_dir = entry
            .file_type()
            .map(|t| t.is_dir())
            .unwrap_or_else(|_| path.is_dir());
        if is_dir {
            if file_name.starts_with('.')
                || SKIPPED_DIRS.contains(&file_name.as_str())
                || file_name.ends_with(crate::examples::EXAMPLES_SUFFIX)
            {
                continue;
            }
            let folder_file = path.join(FOLDER_FILE);
            let children = load_dir(root, &path)?;
            // A directory with no `_folder.yaml` and no requests is not part of the
            // collection (an `api/` with the contracts, `docs/`…).
            let has_folder_file = folder_file.is_file();
            if !has_folder_file && children.is_empty() {
                continue;
            }
            let (name, auth, settings, headers) = if has_folder_file {
                let folder: FolderFileV1 = parse_yaml(&folder_file)?;
                check_version(folder.version, &folder_file)?;
                (folder.name, folder.auth, folder.settings, folder.headers)
            } else {
                (file_name.clone(), None, Settings::default(), Vec::new())
            };
            slots.push(Slot::Ready(Box::new(TreeNode::Folder {
                id: relative_id(root, &path),
                name,
                children,
                auth,
                settings,
                headers,
            })));
        } else if file_name.ends_with(REQUEST_SUFFIX) {
            slots.push(Slot::Request(path));
        }
    }
    let paths: Vec<&PathBuf> = slots
        .iter()
        .filter_map(|s| match s {
            Slot::Request(p) => Some(p),
            Slot::Ready(_) => None,
        })
        .collect();
    let mut loaded = load_requests(root, &paths, &names).into_iter();
    let mut nodes = Vec::with_capacity(slots.len());
    for slot in slots {
        nodes.push(match slot {
            Slot::Ready(node) => *node,
            Slot::Request(_) => TreeNode::Request(loaded.next().expect("one per request")?),
        });
    }
    Ok(nodes)
}

/// The requests of one folder, read on a few threads when there are many; in order.
fn load_requests(
    root: &Path,
    paths: &[&PathBuf],
    names: &HashSet<String>,
) -> Vec<Result<RequestEntry, CollectionError>> {
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(8);
    if paths.len() < 16 || threads < 2 {
        return paths
            .iter()
            .map(|p| load_request_in(root, p, Some(names)))
            .collect();
    }
    let chunk = paths.len().div_ceil(threads);
    std::thread::scope(|scope| {
        let workers: Vec<_> = paths
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|p| load_request_in(root, p, Some(names)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap_or_default())
            .collect()
    })
}

fn load_request_file(root: &Path, path: &Path) -> Result<RequestEntry, CollectionError> {
    load_request_in(root, path, None)
}

/// Reads a request; `names` (the files of its folder, when known) skips scripts that are
/// not there instead of trying to open them.
fn load_request_in(
    root: &Path,
    path: &Path,
    names: Option<&HashSet<String>>,
) -> Result<RequestEntry, CollectionError> {
    let file: RequestFileV1 = parse_yaml(path)?;
    check_version(file.version, path)?;
    let method = match (file.protocol, file.method) {
        (Protocol::Http, Some(method)) => method,
        (Protocol::Http, None) => {
            return Err(CollectionError::InvalidFile(format!(
                "{}: http requests need a method",
                path.display()
            )))
        }
        (Protocol::Graphql, method) => method.unwrap_or(HttpMethod::Post),
        (Protocol::Sse, method) => method.unwrap_or(HttpMethod::Get),
        (Protocol::Soap, method) => method.unwrap_or(HttpMethod::Post),
        (_, _) => HttpMethod::Get,
    };
    let invalid = |why: &str| CollectionError::InvalidFile(format!("{}: {why}", path.display()));
    let raw_kind = match file.body {
        Some(BodyModeV1::Json) => Some(BodyKind::Json),
        Some(BodyModeV1::Xml) => Some(BodyKind::Xml),
        Some(BodyModeV1::Html) => Some(BodyKind::Html),
        Some(BodyModeV1::Javascript) => Some(BodyKind::Javascript),
        Some(BodyModeV1::Graphql) => Some(BodyKind::Graphql),
        Some(BodyModeV1::Text) => Some(BodyKind::Text),
        _ => None,
    };
    let body = match raw_kind {
        Some(kind) => {
            let sidecar = body_path(path, kind);
            Some(fs::read_to_string(&sidecar).map_err(|e| io_error(&sidecar, e))?)
        }
        None => None,
    };
    // `body: graphql` is an operation: the query, its variables and the operation name.
    let (body, graphql) = match (raw_kind, body) {
        (Some(BodyKind::Graphql), Some(query)) => {
            let variables = fs::read_to_string(variables_path(path)).unwrap_or_default();
            (
                None,
                Some(crate::http::Graphql {
                    query,
                    variables,
                    operation_name: file.operation_name.clone(),
                }),
            )
        }
        (_, body) => (body, None),
    };
    let form_kind = match file.body {
        Some(BodyModeV1::Urlencoded) => Some(FormKind::Urlencoded),
        Some(BodyModeV1::Multipart) => Some(FormKind::Multipart),
        _ => None,
    };
    if form_kind.is_none() && !file.form.is_empty() {
        return Err(invalid("form needs body: \"urlencoded\" or \"multipart\""));
    }
    let form = match form_kind {
        Some(kind) => {
            let mut fields = Vec::new();
            for field in file.form {
                let (value, is_file) = match (field.value, field.file) {
                    (Some(value), None) => (value, false),
                    (None, Some(file)) if kind == FormKind::Multipart => (file, true),
                    (None, Some(_)) => return Err(invalid("file fields need body: \"multipart\"")),
                    (None, None) => (String::new(), false),
                    (Some(_), Some(_)) => {
                        return Err(invalid(&format!(
                            "form field '{}' has both value and file",
                            field.name
                        )))
                    }
                };
                fields.push(FormField {
                    name: field.name,
                    value,
                    file: is_file,
                    enabled: field.enabled,
                });
            }
            Some(Form { kind, fields })
        }
        None => None,
    };
    let body_file = match (file.body, file.body_file) {
        (Some(BodyModeV1::File), Some(f)) => Some(f),
        (Some(BodyModeV1::File), None) => return Err(invalid("body: \"file\" needs bodyFile")),
        (_, Some(_)) => return Err(invalid("bodyFile needs body: \"file\"")),
        (_, None) => None,
    };
    Ok(RequestEntry {
        id: relative_id(root, path),
        name: file.name,
        protocol: file.protocol,
        request: HttpRequest {
            method,
            url: file.url,
            headers: file.headers,
            body,
            form,
            body_file,
            settings: Settings {
                timeout_ms: file.settings.timeout_ms.or(file.timeout_ms),
                ..file.settings
            },
            cookies: file.cookies,
            disabled_params: file.disabled_params,
            path_params: file.path_params,
            auth: file.auth,
            graphql,
            messages: file.messages,
            grpc: file.grpc,
            soap: file.soap,
            socketio: file.socketio,
            mqtt: file.mqtt,
        },
        scripts: match names {
            None => read_scripts(path, &stem_of(path))?,
            Some(names) => {
                let stem = stem_of(path);
                let read = |phase: &str| -> Result<String, CollectionError> {
                    let script = script_path(path, &stem, phase);
                    let known = script
                        .file_name()
                        .is_some_and(|n| names.contains(n.to_string_lossy().as_ref()));
                    if known {
                        read_script(&script)
                    } else {
                        Ok(String::new())
                    }
                };
                Scripts {
                    pre: read("pre")?,
                    test: read("test")?,
                }
            }
        },
        datasets: file.datasets.into_iter().map(Dataset::from).collect(),
    })
}

/// Reads one request by its id.
pub fn load_request(root: &Path, id: &str) -> Result<RequestEntry, CollectionError> {
    let path = request_path(root, id)?;
    load_request_file(root, &path)
}

pub(crate) fn request_path(root: &Path, id: &str) -> Result<PathBuf, CollectionError> {
    if !id.ends_with(REQUEST_SUFFIX) {
        return Err(CollectionError::InvalidPath(id.to_string()));
    }
    resolve(root, id)
}

// ---------------------------------------------------------------- writing

/// Writes a request (and its body file) in canonical form. Stale body files are removed.
pub fn save_request(root: &Path, entry: &RequestEntry) -> Result<(), CollectionError> {
    let path = request_path(root, &entry.id)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| io_error(parent, e))?;
    }
    let kind = raw_body_kind(&entry.request);
    let body = match &entry.request.graphql {
        Some(g) => Some(g.query.as_str()),
        None => entry.request.body.as_deref(),
    };
    let variables = variables_path(&path);
    match entry
        .request
        .graphql
        .as_ref()
        .map(|g| g.variables.as_str())
        .filter(|v| !v.trim().is_empty())
    {
        Some(text) => fs::write(&variables, text).map_err(|e| io_error(&variables, e))?,
        None if variables.exists() => {
            fs::remove_file(&variables).map_err(|e| io_error(&variables, e))?
        }
        None => {}
    }

    for other in BodyKind::ALL {
        let sidecar = body_path(&path, other);
        if Some(other) != kind && sidecar.exists() {
            fs::remove_file(&sidecar).map_err(|e| io_error(&sidecar, e))?;
        }
    }
    if let (Some(kind), Some(body)) = (kind, body) {
        let sidecar = body_path(&path, kind);
        fs::write(&sidecar, body).map_err(|e| io_error(&sidecar, e))?;
    }
    write_scripts(&path, &stem_of(&path), &entry.scripts)?;
    fs::write(&path, request_yaml(entry, kind)).map_err(|e| io_error(&path, e))
}

/// Creates a new request at the end of a folder and returns it.
pub fn create_request(
    root: &Path,
    folder_id: &str,
    name: &str,
) -> Result<RequestEntry, CollectionError> {
    let dir = resolve(root, folder_id)?;
    if !dir.is_dir() {
        return Err(CollectionError::InvalidPath(folder_id.to_string()));
    }
    let file = dir.join(format!(
        "{:02}-{}{REQUEST_SUFFIX}",
        next_order(&dir)?,
        slugify(name)
    ));
    let entry = RequestEntry {
        datasets: Vec::new(),
        id: relative_id(root, &file),
        name: name.to_string(),
        protocol: Protocol::Http,
        request: HttpRequest::new(HttpMethod::Get, "https://"),
        scripts: Scripts::default(),
    };
    save_request(root, &entry)?;
    Ok(entry)
}

/// Creates a new folder at the end of its parent and returns its id.
pub fn create_folder(root: &Path, parent_id: &str, name: &str) -> Result<String, CollectionError> {
    let parent = resolve(root, parent_id)?;
    if !parent.is_dir() {
        return Err(CollectionError::InvalidPath(parent_id.to_string()));
    }
    let dir = parent.join(format!("{:02}-{}", next_order(&parent)?, slugify(name)));
    fs::create_dir_all(&dir).map_err(|e| io_error(&dir, e))?;
    let file = dir.join(FOLDER_FILE);
    fs::write(&file, meta_yaml(&named(name))).map_err(|e| io_error(&file, e))?;
    Ok(relative_id(root, &dir))
}

/// Deletes a request and its body and script files.
pub fn delete_request(root: &Path, id: &str) -> Result<(), CollectionError> {
    let path = request_path(root, id)?;
    for kind in BodyKind::ALL {
        let sidecar = body_path(&path, kind);
        if sidecar.exists() {
            fs::remove_file(&sidecar).map_err(|e| io_error(&sidecar, e))?;
        }
    }
    let variables = variables_path(&path);
    if variables.exists() {
        fs::remove_file(&variables).map_err(|e| io_error(&variables, e))?;
    }
    write_scripts(&path, &stem_of(&path), &Scripts::default())?;
    let examples = crate::examples::examples_dir(&path);
    if examples.is_dir() {
        fs::remove_dir_all(&examples).map_err(|e| io_error(&examples, e))?;
    }
    let snapshots = crate::snapshot::snapshot_file(&path);
    if snapshots.is_file() {
        fs::remove_file(&snapshots).map_err(|e| io_error(&snapshots, e))?;
    }
    fs::remove_file(&path).map_err(|e| io_error(&path, e))
}

/// Rewrites every file in canonical form. With `check`, only reports what would change.
pub fn format_workspace(root: &Path, check: bool) -> Result<Vec<String>, CollectionError> {
    let workspace = load_workspace(root)?;
    let mut changed = Vec::new();

    let ws_file = root.join(WORKSPACE_FILE);
    rewrite(
        &ws_file,
        &meta_yaml(&read_meta(root, "")?),
        check,
        root,
        &mut changed,
    )?;
    format_nodes(root, &workspace.tree, check, &mut changed)?;
    changed.extend(crate::environment::format_environments(root, check)?);
    Ok(changed)
}

fn format_nodes(
    root: &Path,
    nodes: &[TreeNode],
    check: bool,
    changed: &mut Vec<String>,
) -> Result<(), CollectionError> {
    for node in nodes {
        match node {
            TreeNode::Folder {
                id,
                name,
                children,
                auth,
                settings,
                headers,
            } => {
                let file = resolve(root, id)?.join(FOLDER_FILE);
                if file.is_file() {
                    let _ = (name, auth, settings, headers);
                    rewrite(
                        &file,
                        &meta_yaml(&read_meta(root, id)?),
                        check,
                        root,
                        changed,
                    )?;
                }
                format_nodes(root, children, check, changed)?;
            }
            TreeNode::Request(entry) => {
                let path = request_path(root, &entry.id)?;
                let kind = raw_body_kind(&entry.request);
                let on_disk_kind = BodyKind::ALL
                    .into_iter()
                    .find(|k| body_path(&path, *k).exists());
                if kind != on_disk_kind {
                    changed.push(relative_id(root, &path));
                    if !check {
                        save_request(root, entry)?;
                    }
                    continue;
                }
                rewrite(&path, &request_yaml(entry, kind), check, root, changed)?;
                for file in crate::examples::format_examples(root, &entry.id, check)? {
                    changed.push(relative_id(root, &file));
                }
            }
        }
    }
    Ok(())
}

fn rewrite(
    path: &Path,
    canonical: &str,
    check: bool,
    root: &Path,
    changed: &mut Vec<String>,
) -> Result<(), CollectionError> {
    let current = fs::read_to_string(path).map_err(|e| io_error(path, e))?;
    if current != canonical {
        changed.push(relative_id(root, path));
        if !check {
            fs::write(path, canonical).map_err(|e| io_error(path, e))?;
        }
    }
    Ok(())
}

/// A workspace file by its path, else by its file name anywhere in the workspace
/// (contracts imported from elsewhere remember only their name).
pub(crate) fn find_in_workspace(root: &Path, location: &str) -> Option<PathBuf> {
    if let Ok(p) = crate::collection::resolve(root, location) {
        if p.is_file() {
            return Some(p);
        }
    }
    let name = Path::new(location).file_name()?.to_os_string();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            let file = e.file_name();
            if p.is_dir() {
                if !file.to_string_lossy().starts_with('.')
                    && file != "node_modules"
                    && file != "target"
                {
                    stack.push(p);
                }
            } else if file == name {
                return Some(p);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        init_workspace(dir.path(), "Demo").unwrap();
        dir
    }

    #[test]
    fn loads_a_big_folder_in_order_with_its_scripts() {
        let ws = workspace();
        let folder = create_folder(ws.path(), "", "Many").unwrap();
        let mut ids = Vec::new();
        for i in 0..40 {
            let mut entry = create_request(ws.path(), &folder, &format!("Request {i:02}")).unwrap();
            if i % 3 == 0 {
                entry.scripts.test = format!("pm.test('r{i}', () => {{}});");
            }
            if i % 7 == 0 {
                entry.scripts.pre = format!("// pre {i}");
            }
            save_request(ws.path(), &entry).unwrap();
            ids.push(entry.id);
        }
        let loaded = load_workspace(ws.path()).unwrap();
        let TreeNode::Folder { children, .. } = &loaded.tree[0] else {
            panic!()
        };
        assert_eq!(children.len(), 40);
        for (i, node) in children.iter().enumerate() {
            let TreeNode::Request(entry) = node else {
                panic!()
            };
            assert_eq!(entry.id, ids[i], "same order as the files");
            assert_eq!(entry.scripts.test.is_empty(), i % 3 != 0, "{}", entry.id);
            assert_eq!(entry.scripts.pre.is_empty(), i % 7 != 0, "{}", entry.id);
        }
        // Read alone, a request still finds its scripts.
        let one = load_request(ws.path(), &ids[21]).unwrap();
        assert!(one.scripts.test.contains("r21") && one.scripts.pre.contains("pre 21"));
    }

    fn sample(id: &str) -> RequestEntry {
        RequestEntry {
            datasets: Vec::new(),
            id: id.to_string(),
            name: "Create \"order\": no".to_string(),
            protocol: Protocol::Http,
            request: HttpRequest {
                method: HttpMethod::Post,
                url: "{{orders}}/api/v1/checkouts?x=010".to_string(),
                headers: vec![
                    Header::new("Content-Type", "application/json"),
                    Header {
                        name: "X-Debug".into(),
                        value: "yes\tplease".into(),
                        enabled: false,
                    },
                ],
                body: Some("{\n  \"a\": 1\n}\n".to_string()),
                form: None,
                body_file: None,
                settings: Settings {
                    timeout_ms: Some(5000),
                    verify_ssl: Some(false),
                    ..Default::default()
                },
                cookies: false,
                graphql: None,
                messages: Vec::new(),
                grpc: None,
                soap: None,
                socketio: None,
                mqtt: None,
                disabled_params: vec![Param::new("debug", "true")],
                path_params: vec![Param::new("tenant", "{{tenantId}}")],
                auth: Some(Auth::Bearer {
                    token: "{{token}}".into(),
                }),
            },
            scripts: Scripts::default(),
        }
    }

    #[test]
    fn stores_request_and_folder_scripts_next_to_their_files() {
        let ws = workspace();
        let folder = create_folder(ws.path(), "", "Orders").unwrap();
        let mut entry = sample(&format!("{folder}/01-create.pulpo.yaml"));
        entry.scripts = Scripts {
            pre: "pm.variables.set('a', 1);\n".into(),
            test: "pm.test('ok', () => {});\n".into(),
        };
        save_request(ws.path(), &entry).unwrap();
        assert!(ws.path().join(&folder).join("01-create.pre.js").is_file());
        assert_eq!(
            load_request(ws.path(), &entry.id).unwrap().scripts,
            entry.scripts
        );

        entry.scripts.pre.clear();
        save_request(ws.path(), &entry).unwrap();
        assert!(!ws.path().join(&folder).join("01-create.pre.js").exists());

        let scripts = Scripts {
            pre: "console.log(1);".into(),
            test: String::new(),
        };
        save_folder_scripts(ws.path(), &folder, &scripts).unwrap();
        save_folder_scripts(ws.path(), "", &scripts).unwrap();
        assert_eq!(folder_scripts(ws.path(), &folder).unwrap(), scripts);
        assert!(ws.path().join("_folder.pre.js").is_file());
        assert_eq!(
            ancestor_folders(&entry.id),
            vec![String::new(), folder.clone()]
        );
        assert!(
            format_workspace(ws.path(), true).unwrap().is_empty(),
            "scripts are not reformatted"
        );

        delete_request(ws.path(), &entry.id).unwrap();
        assert!(!ws.path().join(&folder).join("01-create.test.js").exists());
    }

    #[test]
    fn round_trips_a_request_with_tricky_values() {
        let ws = workspace();
        let folder = create_folder(ws.path(), "", "Órdenes y pagos").unwrap();
        assert_eq!(folder, "01-ordenes-y-pagos");
        let entry = sample(&format!("{folder}/01-create-order.pulpo.yaml"));
        save_request(ws.path(), &entry).unwrap();

        assert_eq!(load_request(ws.path(), &entry.id).unwrap(), entry);
        assert!(ws
            .path()
            .join(&folder)
            .join("01-create-order.body.json")
            .is_file());

        let loaded = load_workspace(ws.path()).unwrap();
        assert_eq!(loaded.name, "Demo");
        match &loaded.tree[0] {
            TreeNode::Folder { name, children, .. } => {
                assert_eq!(name, "Órdenes y pagos");
                assert_eq!(children, &vec![TreeNode::Request(entry)]);
            }
            other => panic!("expected a folder, got {other:?}"),
        }
    }

    #[test]
    fn writes_canonical_yaml() {
        let ws = workspace();
        let entry = sample("01-create-order.pulpo.yaml");
        save_request(ws.path(), &entry).unwrap();
        let text = fs::read_to_string(ws.path().join("01-create-order.pulpo.yaml")).unwrap();
        assert_eq!(
            text,
            format!(
                "# yaml-language-server: $schema={REQUEST_SCHEMA_URL}\n\
                 version: 1\n\
                 name: \"Create \\\"order\\\": no\"\n\
                 protocol: \"http\"\n\
                 method: \"POST\"\n\
                 url: \"{{{{orders}}}}/api/v1/checkouts?x=010\"\n\
                 pathParams:\n  - name: \"tenant\"\n    value: \"{{{{tenantId}}}}\"\n\
                 disabledParams:\n  - name: \"debug\"\n    value: \"true\"\n\
                 headers:\n  - name: \"Content-Type\"\n    value: \"application/json\"\n\
                 \x20 - name: \"X-Debug\"\n    value: \"yes\\tplease\"\n    enabled: false\n\
                 auth:\n  type: \"bearer\"\n  token: \"{{{{token}}}}\"\n\
                 body: \"json\"\n\
                 settings:\n  timeoutMs: 5000\n  verifySsl: false\n\
                 cookies: false\n"
            )
        );
    }

    #[test]
    fn stores_forms_and_body_files_in_the_request_file() {
        let ws = workspace();
        let mut entry = create_request(ws.path(), "", "Upload").unwrap();
        entry.request.body = Some("{\"a\": 1}".into());
        save_request(ws.path(), &entry).unwrap();
        assert!(ws.path().join("01-upload.body.json").exists());

        entry.request.form = Some(Form {
            kind: FormKind::Multipart,
            fields: vec![
                FormField::text("title", "{{title}}"),
                FormField {
                    enabled: false,
                    ..FormField::file("doc", "files/a.pdf")
                },
            ],
        });
        save_request(ws.path(), &entry).unwrap();
        assert!(
            !ws.path().join("01-upload.body.json").exists(),
            "a form replaces the raw body"
        );
        let text = fs::read_to_string(ws.path().join("01-upload.pulpo.yaml")).unwrap();
        assert!(text.ends_with(
            "body: \"multipart\"\nform:\n  - name: \"title\"\n    value: \"{{title}}\"\n  - name: \"doc\"\n    file: \"files/a.pdf\"\n    enabled: false\n"
        ), "{text}");
        let loaded = load_request(ws.path(), &entry.id).unwrap();
        assert_eq!(loaded.request.form, entry.request.form);
        assert_eq!(loaded.request.body, None);
        assert!(format_workspace(ws.path(), true).unwrap().is_empty());

        entry.request.form = None;
        entry.request.body_file = Some("files/data.bin".into());
        save_request(ws.path(), &entry).unwrap();
        let loaded = load_request(ws.path(), &entry.id).unwrap();
        assert_eq!(loaded.request.body_file.as_deref(), Some("files/data.bin"));
        assert!(fs::read_to_string(ws.path().join("01-upload.pulpo.yaml"))
            .unwrap()
            .ends_with("body: \"file\"\nbodyFile: \"files/data.bin\"\n"));

        let file = ws.path().join("01-upload.pulpo.yaml");
        for (bad, why) in [
            (
                "body: \"urlencoded\"\nform:\n  - name: \"a\"\n    file: \"x\"\n",
                "file fields",
            ),
            ("form:\n  - name: \"a\"\n    value: \"1\"\n", "form needs"),
            ("body: \"file\"\n", "needs bodyFile"),
        ] {
            fs::write(&file, format!("version: 1\nname: \"x\"\nprotocol: \"http\"\nmethod: \"POST\"\nurl: \"u\"\n{bad}")).unwrap();
            let error = load_request(ws.path(), &entry.id).unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        }
    }

    #[test]
    fn stores_each_raw_kind_with_its_extension() {
        let ws = workspace();
        let mut entry = create_request(ws.path(), "", "Page").unwrap();
        entry.request.body = Some("<h1>Hola</h1>".into());
        for (content_type, extension) in [
            ("text/html", "html"),
            ("application/javascript", "js"),
            ("application/graphql", "graphql"),
            ("text/plain", "txt"),
        ] {
            entry.request.headers = vec![Header::new("Content-Type", content_type)];
            save_request(ws.path(), &entry).unwrap();
            let files: Vec<_> = fs::read_dir(ws.path())
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|n| n.contains(".body."))
                .collect();
            assert_eq!(
                files,
                [format!("01-page.body.{extension}")],
                "only one body file"
            );
            // A `.graphql` body reads back as an operation; it still goes out as is.
            assert_eq!(
                load_request(ws.path(), &entry.id)
                    .unwrap()
                    .request
                    .wire_body(),
                entry.request.body
            );
        }
        assert!(format_workspace(ws.path(), true).unwrap().is_empty());
    }

    #[test]
    fn removes_the_body_file_when_the_body_is_cleared() {
        let ws = workspace();
        let mut entry = sample("01-create-order.pulpo.yaml");
        save_request(ws.path(), &entry).unwrap();
        entry.request.body = None;
        save_request(ws.path(), &entry).unwrap();
        assert!(!ws.path().join("01-create-order.body.json").exists());
        assert_eq!(
            load_request(ws.path(), &entry.id).unwrap().request.body,
            None
        );
    }

    #[test]
    fn inherits_settings_and_keeps_the_rest_of_the_folder_file() {
        let ws = workspace();
        let api = create_folder(ws.path(), "", "API").unwrap();
        let entry = create_request(ws.path(), &api, "Health").unwrap();
        save_folder_auth(
            ws.path(),
            &api,
            Some(&Auth::Bearer {
                token: "{{t}}".into(),
            }),
        )
        .unwrap();

        save_folder_settings(
            ws.path(),
            "",
            &Settings {
                timeout_ms: Some(9000),
                proxy: Some("http://proxy.corp:3128".into()),
                ..Default::default()
            },
        )
        .unwrap();
        save_folder_settings(
            ws.path(),
            &api,
            &Settings {
                verify_ssl: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            folder_auth(ws.path(), &api).unwrap(),
            Some(Auth::Bearer {
                token: "{{t}}".into()
            }),
            "saving settings keeps the auth"
        );
        assert_eq!(
            effective_settings(ws.path(), &entry).unwrap(),
            Settings {
                timeout_ms: Some(9000),
                verify_ssl: Some(false),
                follow_redirects: None,
                proxy: Some("http://proxy.corp:3128".into()),
            }
        );
        let text = fs::read_to_string(ws.path().join(&api).join(FOLDER_FILE)).unwrap();
        assert!(
            text.ends_with(
                "settings:
  verifySsl: false
"
            ),
            "{text}"
        );
        assert!(format_workspace(ws.path(), true).unwrap().is_empty());
        let tree = load_workspace(ws.path()).unwrap();
        assert_eq!(tree.settings.timeout_ms, Some(9000));
        match &tree.tree[0] {
            TreeNode::Folder { settings, .. } => assert_eq!(settings.verify_ssl, Some(false)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_ai_policy_of_a_collection_is_read_and_survives_saving_its_settings() {
        let ws = workspace();
        let file = ws.path().join(WORKSPACE_FILE);
        let text = fs::read_to_string(&file).unwrap();
        fs::write(
            &file,
            format!("{text}ai:\n  allowed: [local, anthropic]\n  client: claude\n"),
        )
        .unwrap();
        assert_eq!(
            load_workspace(ws.path()).unwrap().ai_client.as_deref(),
            Some("claude")
        );
        assert_eq!(
            load_workspace(ws.path()).unwrap().ai_allowed,
            ["local", "anthropic"]
        );
        save_folder_meta(
            ws.path(),
            "",
            &FolderMeta {
                headers: vec![Header::new("Accept", "application/json")],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            load_workspace(ws.path()).unwrap().ai_allowed,
            ["local", "anthropic"],
            "kept"
        );
        assert!(
            fs::read_to_string(&file)
                .unwrap()
                .contains("allowed: [\"local\", \"anthropic\"]")
                || fs::read_to_string(&file)
                    .unwrap()
                    .contains("allowed: [local, anthropic]")
        );
        assert_eq!(
            load_workspace(ws.path()).unwrap().ai_client.as_deref(),
            Some("claude"),
            "kept"
        );
    }

    #[test]
    fn inherits_headers_and_lets_requests_override_or_stop_them() {
        let ws = workspace();
        let api = create_folder(ws.path(), "", "API").unwrap();
        let mut entry = create_request(ws.path(), &api, "Health").unwrap();
        save_folder_meta(
            ws.path(),
            "",
            &FolderMeta {
                headers: vec![
                    Header::new("X-Tenant", "{{tenant}}"),
                    Header::new("Accept", "application/json"),
                    Header::new("X-Trace", "1"),
                ],
                ..Default::default()
            },
        )
        .unwrap();
        save_folder_meta(
            ws.path(),
            &api,
            &FolderMeta {
                name: "ignored: renaming goes through organize".into(),
                headers: vec![Header::new("x-tenant", "api")],
                auth: Some(Auth::None),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(folder_meta(ws.path(), &api).unwrap().name, "API");
        assert_eq!(folder_meta(ws.path(), &api).unwrap().auth, Some(Auth::None));

        entry.request.headers = vec![
            Header::new("Accept", "text/plain"),
            Header {
                enabled: false,
                ..Header::new("X-Trace", "")
            },
        ];
        let sent = effective_headers(ws.path(), &entry).unwrap();
        assert_eq!(
            sent,
            vec![
                Header::new("x-tenant", "api"),
                Header::new("Accept", "text/plain"),
                Header {
                    enabled: false,
                    ..Header::new("X-Trace", "")
                },
            ],
            "the folder replaces the workspace's X-Tenant; the request's Accept wins; a disabled X-Trace stops it"
        );
        let text = fs::read_to_string(ws.path().join(WORKSPACE_FILE)).unwrap();
        assert!(
            text.starts_with("version: 1\nname: \"Demo\"\nheaders:\n  - name: \"X-Tenant\""),
            "{text}"
        );
        assert!(format_workspace(ws.path(), true).unwrap().is_empty());
        assert_eq!(load_workspace(ws.path()).unwrap().headers.len(), 3);
    }

    #[test]
    fn reads_the_old_top_level_timeout() {
        let ws = workspace();
        fs::write(
            ws.path().join("01-old.pulpo.yaml"),
            "version: 1
name: \"Old\"
protocol: \"http\"
method: \"GET\"
url: \"u\"
timeoutMs: 700
",
        )
        .unwrap();
        let entry = load_request(ws.path(), "01-old.pulpo.yaml").unwrap();
        assert_eq!(entry.request.settings.timeout_ms, Some(700));
        assert_eq!(
            format_workspace(ws.path(), false).unwrap(),
            vec!["01-old.pulpo.yaml"]
        );
        let text = fs::read_to_string(ws.path().join("01-old.pulpo.yaml")).unwrap();
        assert!(
            text.ends_with(
                "settings:
  timeoutMs: 700
"
            ),
            "{text}"
        );
    }

    #[test]
    fn inherits_auth_from_the_nearest_folder() {
        let ws = workspace();
        let orders = create_folder(ws.path(), "", "Orders").unwrap();
        let public = create_folder(ws.path(), &orders, "Public").unwrap();
        let mut entry = create_request(ws.path(), &public, "Health").unwrap();

        assert_eq!(
            effective_auth(ws.path(), &entry).unwrap(),
            (Auth::None, String::new())
        );

        let bearer = Auth::Bearer {
            token: "{{token}}".into(),
        };
        save_folder_auth(ws.path(), "", Some(&bearer)).unwrap();
        assert_eq!(
            effective_auth(ws.path(), &entry).unwrap(),
            (bearer.clone(), String::new())
        );

        let key = Auth::ApiKey {
            key: "X-Key".into(),
            value: "{{key}}".into(),
            location: ApiKeyLocation::Header,
        };
        save_folder_auth(ws.path(), &orders, Some(&key)).unwrap();
        assert_eq!(
            effective_auth(ws.path(), &entry).unwrap(),
            (key, orders.clone())
        );

        save_folder_auth(ws.path(), &public, Some(&Auth::None)).unwrap();
        assert_eq!(
            effective_auth(ws.path(), &entry).unwrap(),
            (Auth::None, public.clone()),
            "none stops inheritance"
        );

        entry.request.auth = Some(Auth::Basic {
            username: "u".into(),
            password: "{{pw}}".into(),
        });
        save_request(ws.path(), &entry).unwrap();
        let loaded = load_request(ws.path(), &entry.id).unwrap();
        assert_eq!(effective_auth(ws.path(), &loaded).unwrap().1, entry.id);

        let tree = load_workspace(ws.path()).unwrap();
        assert_eq!(tree.auth, Some(bearer));
        assert!(format_workspace(ws.path(), true).unwrap().is_empty());
        assert_eq!(folder_auth(ws.path(), &public).unwrap(), Some(Auth::None));
        save_folder_auth(ws.path(), &public, None).unwrap();
        assert_eq!(folder_auth(ws.path(), &public).unwrap(), None);
        assert_eq!(load_workspace(ws.path()).unwrap().name, "Demo");
    }

    #[test]
    fn numbers_new_requests_after_existing_ones() {
        let ws = workspace();
        let first = create_request(ws.path(), "", "List posts").unwrap();
        let second = create_request(ws.path(), "", "Create post!").unwrap();
        assert_eq!(first.id, "01-list-posts.pulpo.yaml");
        assert_eq!(second.id, "02-create-post.pulpo.yaml");
        delete_request(ws.path(), &first.id).unwrap();
        assert!(!ws.path().join(&first.id).exists());
    }

    #[test]
    fn refuses_paths_outside_the_workspace() {
        let ws = workspace();
        let mut entry = sample("../escape.pulpo.yaml");
        assert!(matches!(
            save_request(ws.path(), &entry),
            Err(CollectionError::InvalidPath(_))
        ));
        entry.id = "/etc/escape.pulpo.yaml".into();
        assert!(matches!(
            save_request(ws.path(), &entry),
            Err(CollectionError::InvalidPath(_))
        ));
        assert!(matches!(
            create_folder(ws.path(), "..", "x"),
            Err(CollectionError::InvalidPath(_))
        ));
    }

    #[test]
    fn formats_hand_edited_files() {
        let ws = workspace();
        fs::write(
            ws.path().join("01-ping.pulpo.yaml"),
            "version: 1\nname: Ping\nprotocol: http\nmethod: GET\nurl: https://example.com\n",
        )
        .unwrap();

        assert_eq!(
            format_workspace(ws.path(), true).unwrap(),
            vec!["01-ping.pulpo.yaml"]
        );
        assert_eq!(
            format_workspace(ws.path(), false).unwrap(),
            vec!["01-ping.pulpo.yaml"]
        );
        assert!(format_workspace(ws.path(), true).unwrap().is_empty());
        let entry = load_request(ws.path(), "01-ping.pulpo.yaml").unwrap();
        assert_eq!(entry.name, "Ping");
        assert_eq!(entry.request.url, "https://example.com");
    }

    #[test]
    fn rejects_unknown_fields_and_versions() {
        let ws = workspace();
        fs::write(
            ws.path().join("01-a.pulpo.yaml"),
            "version: 1\nname: A\nprotocol: http\nmethod: GET\nurl: x\nmetod: POST\n",
        )
        .unwrap();
        assert!(matches!(
            load_workspace(ws.path()),
            Err(CollectionError::InvalidFile(_))
        ));
        fs::write(
            ws.path().join("01-a.pulpo.yaml"),
            "version: 2\nname: A\nprotocol: http\nmethod: GET\nurl: x\n",
        )
        .unwrap();
        assert!(matches!(
            load_workspace(ws.path()),
            Err(CollectionError::InvalidFile(_))
        ));
    }

    #[test]
    fn requires_a_workspace_file() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            load_workspace(dir.path()),
            Err(CollectionError::NotAWorkspace(_))
        ));
        init_workspace(dir.path(), "x").unwrap();
        assert!(matches!(
            init_workspace(dir.path(), "x"),
            Err(CollectionError::AlreadyAWorkspace(_))
        ));
    }

    #[test]
    fn detects_body_kinds() {
        assert_eq!(
            BodyKind::detect(&[Header::new("content-type", "application/xml")], "x"),
            BodyKind::Xml
        );
        assert_eq!(BodyKind::detect(&[], "  [1, 2]"), BodyKind::Json);
        assert_eq!(BodyKind::detect(&[], "hello"), BodyKind::Text);
        let ct = |v: &str| [Header::new("Content-Type", v)];
        assert_eq!(
            BodyKind::detect(&ct("text/html; charset=utf-8"), "x"),
            BodyKind::Html
        );
        assert_eq!(
            BodyKind::detect(&ct("application/xhtml+xml"), "x"),
            BodyKind::Html
        );
        assert_eq!(
            BodyKind::detect(&ct("application/javascript"), "x"),
            BodyKind::Javascript
        );
        assert_eq!(
            BodyKind::detect(&ct("text/plain"), "{}"),
            BodyKind::Text,
            "the header wins"
        );
        assert_eq!(BodyKind::detect(&[], "<!DOCTYPE html><p>"), BodyKind::Html);
        assert_eq!(slugify("¡Crear pedido nº 2!"), "crear-pedido-n-2");
        assert_eq!(slugify("***"), "untitled");
    }

    #[test]
    fn loads_the_bundled_example() {
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/jsonplaceholder");
        let ws = load_workspace(&example).unwrap();
        assert_eq!(ws.name, "JSONPlaceholder");
        assert!(!ws.tree.is_empty());
        assert!(
            format_workspace(&example, true).unwrap().is_empty(),
            "example is not canonical"
        );
    }
}
