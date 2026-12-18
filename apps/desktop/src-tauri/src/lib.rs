use pulpo_core::certificates::{self, ClientCertificate};
use pulpo_core::codegen::{self, CodeOptions, Language};
use pulpo_core::collection::{self, CollectionError, FolderMeta, RequestEntry, Scripts, Workspace};
use pulpo_core::cookies::{self, Cookie, Jar};
use pulpo_core::data::{self, Row};
use pulpo_core::environment::{self, Environment};
use pulpo_core::flow;
use pulpo_core::http::{self, Auth, HttpRequest, HttpResponse, SendError, Settings};
use pulpo_core::import::{self, ImportSummary};
use pulpo_core::keychain::Keychain;
use pulpo_core::load::{self, LoadOptions, LoadProgress, LoadSummary};
use pulpo_core::oauth::{self, Discovery, OAuth2, TokenInfo};
use pulpo_core::organize;
use pulpo_core::report;
use pulpo_core::run::{self, RunOptions, RunReport};
use pulpo_core::variables::{self, Variables};
use pulpo_core::Protocol;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{Emitter, Manager};

mod updates;

/// Set to stop the running load test.
#[derive(Default)]
struct LoadStop(Arc<AtomicBool>);

#[derive(Serialize)]
struct CoreInfo {
    version: &'static str,
    protocols: Vec<&'static str>,
    /// For "Report a bug": the system and processor, nothing about the person.
    os: &'static str,
    arch: &'static str,
}

#[tauri::command]
fn core_info() -> CoreInfo {
    CoreInfo {
        version: pulpo_core::VERSION,
        protocols: Protocol::ALL.iter().map(|p| p.as_str()).collect(),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
    }
}

/// Resolves `{{variables}}` with the chosen environment (if any) and sends the request.
#[tauri::command]
async fn send_http(
    request: HttpRequest,
    root: Option<String>,
    environment_id: Option<String>,
) -> Result<HttpResponse, SendError> {
    let vars = match (root.as_deref(), environment_id) {
        (Some(root), Some(id)) => environment::variables_for(Path::new(&root), &id, &Keychain)
            .map_err(|e| SendError::Other(e.to_string()))?,
        _ => Variables::new(),
    };
    let resolved = variables::resolve_request(&request, &vars)
        .map_err(|missing| SendError::Unresolved(missing.join(", ")))?;
    http::send_in(&resolved, root.as_deref().map(Path::new)).await
}

/// Runs a request with its folder and own scripts. `entry` may contain unsaved edits.
/// The runner passes `options` (iteration, data row, retries, snapshots).
///
/// On a thread of its own: scripts run synchronously (up to their time limit, plus the
/// `pm.sendRequest` calls they wait for) and would otherwise hold one of the threads every
/// other command of the app shares.
#[tauri::command]
async fn run_request(
    root: String,
    entry: RequestEntry,
    environment_id: Option<String>,
    options: Option<RunOptions>,
) -> RunReport {
    let (id, name) = (entry.id.clone(), entry.name.clone());
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        Ok::<_, String>(runtime.block_on(run::run_entry_with(
            Path::new(&root),
            &entry,
            environment_id.as_deref(),
            &Keychain,
            &options.unwrap_or_default(),
        )))
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);
    outcome.unwrap_or_else(|e| RunReport {
        id,
        name,
        error: Some(SendError::Other(e)),
        ..Default::default()
    })
}

/// Rows of a CSV or JSON data file; a relative path is inside the workspace.
#[tauri::command]
async fn load_data(root: String, path: String) -> Result<Vec<Row>, String> {
    let path = PathBuf::from(&path);
    let path = if path.is_absolute() {
        path
    } else {
        Path::new(&root).join(path)
    };
    data::load_data(&path).map_err(|e| e.to_string())
}

/// A run's report as HTML (default), JUnit XML or Markdown.
#[tauri::command]
fn run_report(name: String, reports: Vec<RunReport>, format: String) -> String {
    match format.as_str() {
        "junit" => report::junit_xml(&name, &reports),
        "markdown" => report::markdown_summary(&name, &reports),
        _ => report::html_report(&name, &reports, &report::now()),
    }
}

/// Open WebSocket connections by id, with the variables to resolve typed messages.
#[derive(Default)]
struct Sockets(
    std::sync::Mutex<
        std::collections::HashMap<
            String,
            (
                pulpo_core::websocket::Live,
                pulpo_core::variables::Variables,
            ),
        >,
    >,
);

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SocketFrame {
    id: String,
    frame: pulpo_core::websocket::Frame,
}

/// Opens a WebSocket for a request; frames arrive as `ws-frame` events with this id.
#[tauri::command]
async fn ws_connect(
    app: tauri::AppHandle,
    sockets: tauri::State<'_, Sockets>,
    root: String,
    entry: RequestEntry,
    environment_id: Option<String>,
) -> Result<String, String> {
    let root = PathBuf::from(root);
    let (request, vars) = run::prepare(&root, &entry, environment_id.as_deref(), &Keychain).await?;
    let id = format!("{}-{}", entry.id, uuid_like());
    let frame_id = id.clone();
    let live = pulpo_core::websocket::open(&request, move |frame| {
        let _ = app.emit(
            "ws-frame",
            SocketFrame {
                id: frame_id.clone(),
                frame,
            },
        );
    })
    .await
    .map_err(|e| e.to_string())?;
    sockets
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .insert(id.clone(), (live, vars));
    Ok(id)
}

fn uuid_like() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos().to_string())
        .unwrap_or_default()
}

/// Sends a text message on an open WebSocket; `{{variables}}` are filled in.
#[tauri::command]
fn ws_send(sockets: tauri::State<'_, Sockets>, id: String, text: String) -> Result<(), String> {
    let map = sockets.0.lock().map_err(|e| e.to_string())?;
    let (live, vars) = map.get(&id).ok_or("the connection is closed")?;
    let mut missing = std::collections::BTreeSet::new();
    let resolved = pulpo_core::variables::resolve_text(&text, vars, &mut missing);
    if !missing.is_empty() {
        return Err(format!(
            "unresolved variables: {}",
            missing.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    if live.send(resolved) {
        Ok(())
    } else {
        Err("the connection is closed".into())
    }
}

/// Closes a WebSocket (a `Closed` frame follows).
#[tauri::command]
fn ws_close(sockets: tauri::State<'_, Sockets>, id: String) -> Result<(), String> {
    if let Some((live, _)) = sockets.0.lock().map_err(|e| e.to_string())?.remove(&id) {
        live.close();
    }
    Ok(())
}

/// The SOAP operations of a WSDL (a workspace file or a URL), with sample envelopes.
#[tauri::command]
async fn soap_operations(
    root: String,
    wsdl: String,
) -> Result<Vec<pulpo_core::soap::SoapOperation>, String> {
    let text = pulpo_core::soap::load(Path::new(&root), &wsdl).await?;
    pulpo_core::soap::operations(&text)
}

/// The methods of a gRPC request's server (reflection) or `.proto` files.
#[tauri::command]
async fn grpc_schema(
    root: String,
    entry: RequestEntry,
    environment_id: Option<String>,
) -> Result<pulpo_core::grpc::GrpcSchema, String> {
    let root = PathBuf::from(root);
    let (request, _) = run::prepare(&root, &entry, environment_id.as_deref(), &Keychain).await?;
    pulpo_core::grpc::schema(&root, &request).await
}

/// `Pulpo mcp [-w DIR]`: serves the collection to the user's AI over stdio; the exit code.
pub fn serve_mcp(args: &[String]) -> i32 {
    let dir = match args {
        [] => None,
        [flag, dir] if flag == "-w" || flag == "--workspace" => Some(PathBuf::from(dir)),
        _ => {
            eprintln!("usage: Pulpo mcp [-w DIR]");
            return 2;
        }
    };
    let here = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let root = dir
        .or_else(|| pulpo_core::mcp::find_workspace(&here))
        .unwrap_or(here);
    let server = match pulpo_core::mcp::Server::new(root, &Keychain) {
        Ok(server) => server,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let stdin = std::io::stdin();
    match server.serve(stdin.lock(), std::io::stdout()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// How an MCP client starts this app as the server of a workspace.
#[derive(Serialize)]
struct McpCommand {
    command: String,
    args: Vec<String>,
}

#[tauri::command]
fn mcp_command(root: String) -> Result<McpCommand, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(McpCommand {
        command: exe.to_string_lossy().into_owned(),
        args: vec!["mcp".into(), "-w".into(), root],
    })
}

/// The last flow run in this window: (workspace, run), for the chat.
#[derive(Default)]
struct LastFlowRun(std::sync::Mutex<Option<(String, serde_json::Value)>>);

/// Whether the key of an AI provider is in the keychain (its value never leaves Rust).
#[tauri::command]
fn chat_key_status(provider: pulpo_core::chat::Provider) -> Result<bool, String> {
    use pulpo_core::environment::SecretStore;
    Ok(Keychain.get(&provider.key_name())?.is_some())
}

/// Keeps the key of an AI provider in the keychain ("" removes it).
#[tauri::command]
fn chat_set_key(provider: pulpo_core::chat::Provider, key: String) -> Result<(), String> {
    use pulpo_core::environment::SecretStore;
    let name = provider.key_name();
    if key.trim().is_empty() {
        Keychain.delete(&name)
    } else {
        Keychain.set(&name, key.trim())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SecretsElsewhere {
    from: String,
    /// `environment/variable` of each secret it has (never the values).
    names: Vec<String>,
}

/// The first of `candidates` (folders opened before) holding secrets this collection
/// lacks: after a move or a copy, the keychain still has them under the old folder.
#[tauri::command]
async fn secrets_elsewhere(
    root: String,
    candidates: Vec<String>,
) -> Result<Option<SecretsElsewhere>, String> {
    blocking(move || {
        for from in candidates {
            let path = Path::new(&from);
            if !path.join(pulpo_core::collection::WORKSPACE_FILE).is_file() {
                continue;
            }
            let names = environment::copy_secrets(&Keychain, path, Path::new(&root), false)?;
            if !names.is_empty() {
                return Ok(Some(SecretsElsewhere { from, names }));
            }
        }
        Ok(None)
    })
    .await
}

/// Copies those secrets inside the keychain; returns their names.
#[tauri::command]
async fn secrets_copy(root: String, from: String) -> Result<Vec<String>, String> {
    blocking(move || environment::copy_secrets(&Keychain, Path::new(&from), Path::new(&root), true))
        .await
}

/// The person's AI connections ("Claude · Company A", "Ollama · personal"…), in their
/// config folder; keys stay in the keychain.
#[tauri::command]
fn chat_connections(
    app: tauri::AppHandle,
) -> Result<Vec<pulpo_core::ai_connections::AiConnection>, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    Ok(pulpo_core::ai_connections::load(&dir))
}

#[tauri::command]
fn chat_save_connections(
    app: tauri::AppHandle,
    connections: Vec<pulpo_core::ai_connections::AiConnection>,
) -> Result<(), String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    pulpo_core::ai_connections::save(&dir, &connections)
}

/// The AI connection this collection uses (`.pulpo/ai.json`, never in git).
#[tauri::command]
fn chat_workspace_connection(root: String) -> Option<String> {
    pulpo_core::ai_connections::for_workspace(std::path::Path::new(&root))
}

#[tauri::command]
fn chat_set_workspace_connection(root: String, id: Option<String>) -> Result<(), String> {
    pulpo_core::ai_connections::set_for_workspace(std::path::Path::new(&root), id.as_deref())
}

/// One turn of the user's AI, with the collection tools and what is on screen (`context`).
#[tauri::command]
async fn chat_complete(
    provider: pulpo_core::chat::Provider,
    context: String,
    messages: Vec<pulpo_core::chat::ChatMessage>,
) -> Result<pulpo_core::chat::ChatMessage, String> {
    use pulpo_core::environment::SecretStore;
    let key = Keychain.get(&provider.key_name())?;
    let system = if context.trim().is_empty() {
        pulpo_core::chat::SYSTEM.to_string()
    } else {
        format!("{}\n\n{context}", pulpo_core::chat::SYSTEM)
    };
    pulpo_core::chat::complete(
        &provider,
        key.as_deref(),
        &system,
        &messages,
        &pulpo_core::mcp::tool_definitions(),
    )
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolOutcome {
    text: String,
    is_error: bool,
}

/// Runs a tool the AI asked for (the app asked the person first when it changes
/// something); secrets come back masked.
#[tauri::command]
async fn chat_tool(
    last: tauri::State<'_, LastFlowRun>,
    root: String,
    name: String,
    arguments: serde_json::Value,
    app_state: serde_json::Value,
) -> Result<ToolOutcome, String> {
    let mut live = serde_json::json!({ "app": app_state });
    if let Some((run_root, run)) = last.0.lock().map_err(|e| e.to_string())?.clone() {
        if run_root == root {
            live["lastFlowRun"] = run;
        }
    }
    tauri::async_runtime::spawn_blocking(move || {
        let server =
            pulpo_core::mcp::Server::new(PathBuf::from(root), &Keychain)?.with_live_state(live);
        Ok(match server.call_tool(&name, &arguments) {
            Ok(text) => ToolOutcome {
                text,
                is_error: false,
            },
            Err(text) => ToolOutcome {
                text,
                is_error: true,
            },
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The live bridge for the user's AI, if turned on: (workspace, bridge).
#[derive(Default)]
struct LiveBridge(std::sync::Mutex<Option<(String, pulpo_core::live::Live)>>);

/// Turns on the live bridge for a workspace (moving it from another one); what the AI
/// asks the window to do arrives as `live-action`.
#[tauri::command]
async fn live_start(
    app: tauri::AppHandle,
    lives: tauri::State<'_, LiveBridge>,
    root: String,
) -> Result<(), String> {
    if let Some((_, mut old)) = lives.0.lock().map_err(|e| e.to_string())?.take() {
        old.stop();
    }
    let live = pulpo_core::live::start(Path::new(&root), move |action| {
        let kind = action.get("action").and_then(|a| a.as_str()).unwrap_or("");
        let id = action.get("id").and_then(|a| a.as_str()).unwrap_or("");
        if !matches!(kind, "open_request" | "open_flow") || id.is_empty() {
            return Err(format!("unknown action {kind}"));
        }
        app.emit("live-action", &action)
            .map_err(|e| e.to_string())?;
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
        Ok(())
    })
    .await?;
    *lives.0.lock().map_err(|e| e.to_string())? = Some((root, live));
    Ok(())
}

/// Turns the live bridge off.
#[tauri::command]
fn live_stop(lives: tauri::State<'_, LiveBridge>) -> Result<(), String> {
    if let Some((_, mut live)) = lives.0.lock().map_err(|e| e.to_string())?.take() {
        live.stop();
    }
    Ok(())
}

/// What the window shows now, for the bridge (ignored while it is off).
#[tauri::command]
fn live_update(
    lives: tauri::State<'_, LiveBridge>,
    root: String,
    state: serde_json::Value,
) -> Result<(), String> {
    if let Some((open, live)) = lives.0.lock().map_err(|e| e.to_string())?.as_ref() {
        if *open == root {
            live.set("app", state);
        }
    }
    Ok(())
}

/// The running mock server, if any: (address, folder, server).
#[derive(Default)]
struct Mocks(std::sync::Mutex<Option<(String, String, pulpo_core::mock::Mock)>>);

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct MockState {
    url: String,
    folder: String,
}

/// The routes a folder would serve (`""` = the whole workspace).
#[tauri::command]
fn mock_routes(root: String, folder: String) -> Result<Vec<pulpo_core::mock::Route>, String> {
    pulpo_core::mock::routes(Path::new(&root), &folder)
}

/// Starts the mock server (stopping one already running); calls arrive as `mock-hit`.
#[tauri::command]
async fn mock_start(
    app: tauri::AppHandle,
    mocks: tauri::State<'_, Mocks>,
    root: String,
    folder: String,
    port: u16,
) -> Result<MockState, String> {
    if let Some((_, _, mut old)) = mocks.0.lock().map_err(|e| e.to_string())?.take() {
        old.stop();
    }
    let mock = pulpo_core::mock::start(Path::new(&root), &folder, port, move |hit| {
        let _ = app.emit("mock-hit", hit);
    })
    .await?;
    let url = format!("http://{}", mock.address);
    *mocks.0.lock().map_err(|e| e.to_string())? = Some((url.clone(), folder.clone(), mock));
    Ok(MockState { url, folder })
}

/// Stops the mock server.
#[tauri::command]
fn mock_stop(mocks: tauri::State<'_, Mocks>) -> Result<(), String> {
    if let Some((_, _, mut mock)) = mocks.0.lock().map_err(|e| e.to_string())?.take() {
        mock.stop();
    }
    Ok(())
}

/// The running mock server, if any.
#[tauri::command]
fn mock_status(mocks: tauri::State<'_, Mocks>) -> Result<Option<MockState>, String> {
    Ok(mocks
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .as_ref()
        .map(|(url, folder, _)| MockState {
            url: url.clone(),
            folder: folder.clone(),
        }))
}

/// Live MQTT sessions by id.
#[derive(Default)]
struct Brokers(
    std::sync::Mutex<
        std::collections::HashMap<
            String,
            (pulpo_core::mqtt::Live, pulpo_core::variables::Variables),
        >,
    >,
);

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct BrokerMessage {
    id: String,
    message: pulpo_core::mqtt::MqttMessage,
}

/// Connects to an MQTT broker and subscribes; messages arrive as `mqtt-message`.
#[tauri::command]
async fn mqtt_connect(
    app: tauri::AppHandle,
    brokers: tauri::State<'_, Brokers>,
    root: String,
    entry: RequestEntry,
    environment_id: Option<String>,
) -> Result<String, String> {
    let root = PathBuf::from(root);
    let (request, vars) = run::prepare(&root, &entry, environment_id.as_deref(), &Keychain).await?;
    let target = request.mqtt.clone().unwrap_or_default();
    let id = format!("{}-{}", entry.id, uuid_like());
    let message_id = id.clone();
    let live = pulpo_core::mqtt::open(&request, &target, move |message| {
        let _ = app.emit(
            "mqtt-message",
            BrokerMessage {
                id: message_id.clone(),
                message,
            },
        );
    })
    .await
    .map_err(|e| e.to_string())?;
    brokers
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .insert(id.clone(), (live, vars));
    Ok(id)
}

/// Publishes on a live MQTT session; `{{variables}}` in the topic and payload are filled in.
#[tauri::command]
fn mqtt_publish(
    brokers: tauri::State<'_, Brokers>,
    id: String,
    topic: String,
    payload: String,
    qos: u8,
    retain: bool,
) -> Result<(), String> {
    let map = brokers.0.lock().map_err(|e| e.to_string())?;
    let (live, vars) = map.get(&id).ok_or("the connection is closed")?;
    let mut missing = std::collections::BTreeSet::new();
    let topic = pulpo_core::variables::resolve_text(&topic, vars, &mut missing);
    let payload = pulpo_core::variables::resolve_text(&payload, vars, &mut missing);
    if !missing.is_empty() {
        return Err(format!(
            "unresolved variables: {}",
            missing.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    if live.publish(topic, payload, qos, retain) {
        Ok(())
    } else {
        Err("the connection is closed".into())
    }
}

/// Disconnects a live MQTT session.
#[tauri::command]
fn mqtt_close(brokers: tauri::State<'_, Brokers>, id: String) -> Result<(), String> {
    if let Some((live, _)) = brokers.0.lock().map_err(|e| e.to_string())?.remove(&id) {
        live.close();
    }
    Ok(())
}

/// Live event streams (SSE) by id.
#[derive(Default)]
struct Streams(std::sync::Mutex<std::collections::HashMap<String, pulpo_core::sse::Live>>);

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct StreamEvent {
    id: String,
    event: pulpo_core::sse::Event,
}

/// Listens to a request's event stream; events arrive as `sse-event` with this id.
#[tauri::command]
async fn sse_listen(
    app: tauri::AppHandle,
    streams: tauri::State<'_, Streams>,
    root: String,
    entry: RequestEntry,
    environment_id: Option<String>,
) -> Result<String, String> {
    let root = PathBuf::from(root);
    let (request, _) = run::prepare(&root, &entry, environment_id.as_deref(), &Keychain).await?;
    let id = format!("{}-{}", entry.id, uuid_like());
    let event_id = id.clone();
    let live = pulpo_core::sse::open(&request, move |event| {
        let _ = app.emit(
            "sse-event",
            StreamEvent {
                id: event_id.clone(),
                event,
            },
        );
    })
    .await
    .map_err(|e| e.to_string())?;
    streams
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .insert(id.clone(), live);
    Ok(id)
}

/// Stops listening (a `Stopped` line follows).
#[tauri::command]
fn sse_stop(streams: tauri::State<'_, Streams>, id: String) -> Result<(), String> {
    if let Some(mut live) = streams.0.lock().map_err(|e| e.to_string())?.remove(&id) {
        live.stop();
    }
    Ok(())
}

/// Runs a load test, emitting `load-progress` about once a second.
#[tauri::command]
async fn load_test(
    app: tauri::AppHandle,
    stop: tauri::State<'_, LoadStop>,
    root: String,
    entries: Vec<RequestEntry>,
    environment_id: Option<String>,
    options: LoadOptions,
) -> Result<LoadSummary, String> {
    stop.0.store(false, Ordering::Relaxed);
    let flag = stop.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let root = PathBuf::from(root);
        let session = run::Session::open(&root, environment_id.as_deref(), &Keychain, false)?;
        load::run_load(
            &root,
            &entries,
            &session,
            &options,
            flag,
            &|p: LoadProgress| {
                let _ = app.emit("load-progress", p);
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn stop_load_test(stop: tauri::State<'_, LoadStop>) {
    stop.0.store(true, Ordering::Relaxed);
}

#[tauri::command]
async fn folder_scripts(root: String, folder_id: String) -> Result<Scripts, CollectionError> {
    collection::folder_scripts(Path::new(&root), &folder_id)
}

#[tauri::command]
async fn list_examples(
    root: String,
    request_id: String,
) -> Result<Vec<pulpo_core::examples::Example>, CollectionError> {
    pulpo_core::examples::list_examples(Path::new(&root), &request_id)
}

#[tauri::command]
async fn save_example(
    root: String,
    request_id: String,
    example: pulpo_core::examples::Example,
) -> Result<pulpo_core::examples::Example, CollectionError> {
    pulpo_core::examples::save_example(Path::new(&root), &request_id, &example)
}

#[tauri::command]
async fn delete_example(
    root: String,
    request_id: String,
    id: String,
) -> Result<(), CollectionError> {
    pulpo_core::examples::delete_example(Path::new(&root), &request_id, &id)
}

/// Runs a JSONPath or jq query over a response body, for the response filter.
#[tauri::command]
async fn query_json(
    body: String,
    language: pulpo_core::query::QueryLanguage,
    expression: String,
) -> Result<Vec<serde_json::Value>, String> {
    pulpo_core::query::query(&body, language, &expression)
}

/// Writes a response body to a file the user picked: text as is, binary from base64.
#[tauri::command]
async fn save_response(
    path: String,
    text: Option<String>,
    base64: Option<String>,
) -> Result<(), String> {
    let bytes = match (base64, text) {
        (Some(b64), _) => http::decode_base64(&b64).ok_or("the body is not valid base64")?,
        (None, Some(text)) => text.into_bytes(),
        (None, None) => Vec::new(),
    };
    std::fs::write(&path, bytes).map_err(|e| format!("{path}: {e}"))
}

/// What a folder (`""` = the workspace) sets for the requests inside.
#[tauri::command]
async fn folder_meta(root: String, folder_id: String) -> Result<FolderMeta, CollectionError> {
    collection::folder_meta(Path::new(&root), &folder_id)
}

/// Saves headers, auth and settings of a folder (the name is kept).
#[tauri::command]
async fn save_folder_meta(
    root: String,
    folder_id: String,
    meta: FolderMeta,
) -> Result<(), CollectionError> {
    collection::save_folder_meta(Path::new(&root), &folder_id, &meta)
}

/// Renames a request or folder ("" = the workspace); returns the new id.
#[tauri::command]
async fn rename_node(
    root: String,
    id: String,
    name: String,
) -> Result<organize::Organized, CollectionError> {
    organize::rename(Path::new(&root), &id, &name)
}

/// Moves a request or folder into `target` at `index`; returns the new id.
#[tauri::command]
async fn move_node(
    root: String,
    id: String,
    target: String,
    index: usize,
) -> Result<organize::Organized, CollectionError> {
    organize::move_node(Path::new(&root), &id, &target, index)
}

/// Copies a request or folder right after it; returns the id of the copy.
#[tauri::command]
async fn duplicate_node(root: String, id: String) -> Result<organize::Organized, CollectionError> {
    organize::duplicate(Path::new(&root), &id)
}

#[tauri::command]
async fn delete_folder(root: String, id: String) -> Result<(), CollectionError> {
    organize::delete_folder(Path::new(&root), &id)
}

/// Client certificates (mTLS) of this machine, from `.pulpo/certificates.json`.
#[tauri::command]
async fn list_certificates(root: String) -> Vec<ClientCertificate> {
    certificates::load_certificates(Path::new(&root))
}

#[tauri::command]
async fn save_certificates(
    root: String,
    certificates: Vec<ClientCertificate>,
) -> Result<(), CollectionError> {
    certificates::save_certificates(Path::new(&root), &certificates)
}

/// Replaces the settings of a folder (`""` = the workspace).
#[tauri::command]
async fn save_folder_settings(
    root: String,
    folder_id: String,
    settings: Settings,
) -> Result<(), CollectionError> {
    collection::save_folder_settings(Path::new(&root), &folder_id, &settings)
}

/// The cookie jar of an environment (None = no environment), from `.pulpo/cookies.json`.
#[tauri::command]
async fn list_cookies(root: String, environment_id: Option<String>) -> Vec<Cookie> {
    cookies::load_jar(Path::new(&root), environment_id.as_deref()).cookies
}

/// Replaces the cookie jar of an environment (edits, deletes, "clear all").
#[tauri::command]
async fn save_cookies(
    root: String,
    environment_id: Option<String>,
    cookies: Vec<Cookie>,
) -> Result<(), CollectionError> {
    cookies::save_jar(
        Path::new(&root),
        environment_id.as_deref(),
        &Jar { cookies },
    )
}

#[tauri::command]
async fn save_folder_auth(
    root: String,
    folder_id: String,
    auth: Option<Auth>,
) -> Result<(), CollectionError> {
    collection::save_folder_auth(Path::new(&root), &folder_id, auth.as_ref())
}

#[tauri::command]
async fn save_folder_scripts(
    root: String,
    folder_id: String,
    scripts: Scripts,
) -> Result<(), CollectionError> {
    collection::save_folder_scripts(Path::new(&root), &folder_id, &scripts)
}

/// The request as code in another language. `entry` may contain unsaved edits; folders
/// give it their auth, headers and settings. Secrets only with `include_secrets`.
#[tauri::command]
async fn generate_code(
    root: String,
    entry: RequestEntry,
    environment_id: Option<String>,
    language: Language,
    options: CodeOptions,
) -> Result<String, CollectionError> {
    codegen::for_entry(
        Path::new(&root),
        &entry,
        environment_id.as_deref(),
        &Keychain,
        language,
        options,
    )
}

/// Values set by scripts for an environment (`.pulpo/local.json`); they win over it.
#[tauri::command]
async fn local_values(
    root: String,
    environment_id: Option<String>,
) -> std::collections::HashMap<String, String> {
    pulpo_core::local::load_local(Path::new(&root), environment_id.as_deref())
}

#[tauri::command]
async fn clear_local_values(
    root: String,
    environment_id: Option<String>,
) -> Result<(), CollectionError> {
    pulpo_core::local::clear_local(Path::new(&root), environment_id.as_deref())
}

#[tauri::command]
async fn list_environments(root: String) -> Result<Vec<Environment>, CollectionError> {
    environment::list_environments(Path::new(&root), &Keychain)
}

#[tauri::command]
async fn save_environment(root: String, env: Environment) -> Result<(), CollectionError> {
    environment::save_environment(Path::new(&root), &env, &Keychain)
}

#[tauri::command]
async fn create_environment(root: String, name: String) -> Result<Environment, CollectionError> {
    environment::create_environment(Path::new(&root), &name, &Keychain)
}

#[tauri::command]
async fn delete_environment(root: String, id: String) -> Result<(), CollectionError> {
    environment::delete_environment(Path::new(&root), &id, &Keychain)
}

/// Opens another Pulpo window on a collection, and on one of its requests (B9.3).
#[tauri::command]
async fn open_window(
    app: tauri::AppHandle,
    root: String,
    request: Option<String>,
    title: String,
) -> Result<(), String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(2);
    let encode = |text: &str| -> String {
        text.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    let mut query = format!("ws={}", encode(&root));
    if let Some(id) = request.filter(|r| !r.is_empty()) {
        query.push_str(&format!("&req={}", encode(&id)));
    }
    let label = format!("window-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let url = tauri::WebviewUrl::App(format!("index.html?{query}").into());
    tauri::WebviewWindowBuilder::new(&app, label, url)
        .title(if title.trim().is_empty() {
            "Pulpo".to_string()
        } else {
            format!("{} · Pulpo", title.trim())
        })
        .inner_size(1280.0, 800.0)
        .min_inner_size(900.0, 600.0)
        .build()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn open_workspace(root: String) -> Result<Workspace, CollectionError> {
    collection::load_workspace(Path::new(&root))
}

#[tauri::command]
async fn init_workspace(root: String, name: String) -> Result<Workspace, CollectionError> {
    collection::init_workspace(Path::new(&root), &name)?;
    collection::load_workspace(Path::new(&root))
}

#[tauri::command]
async fn save_request(root: String, entry: RequestEntry) -> Result<(), CollectionError> {
    collection::save_request(Path::new(&root), &entry)
}

#[tauri::command]
async fn create_request(
    root: String,
    folder_id: String,
    name: String,
) -> Result<RequestEntry, CollectionError> {
    collection::create_request(Path::new(&root), &folder_id, &name)
}

#[tauri::command]
async fn create_folder(
    root: String,
    parent_id: String,
    name: String,
) -> Result<String, CollectionError> {
    collection::create_folder(Path::new(&root), &parent_id, &name)
}

#[tauri::command]
async fn delete_request(root: String, id: String) -> Result<(), CollectionError> {
    collection::delete_request(Path::new(&root), &id)
}

/// Imports a Postman collection or environment, an OpenAPI document or a curl command.
/// Exactly one of `path` (a file) or `text` (pasted content) must be given.
#[tauri::command]
async fn import_into(
    root: String,
    folder_id: String,
    path: Option<String>,
    text: Option<String>,
) -> Result<ImportSummary, String> {
    let plan = match (&path, text) {
        (Some(path), None) => import::parse_file(Path::new(path)),
        (None, Some(text)) => import::parse(&text),
        _ => return Err("give either a file or pasted text".into()),
    }
    .map_err(|e| e.to_string())?;
    let summary =
        import::apply(Path::new(&root), &folder_id, &plan, &Keychain).map_err(|e| e.to_string())?;
    if let Some(path) = path {
        pulpo_core::sync::remember(
            Path::new(&root),
            &summary.folder_id,
            plan.format,
            Path::new(&path),
        );
    }
    Ok(summary)
}

/// Finds the chain of a folder and saves it as a flow; returns the flow's id and what
/// was found.
#[tauri::command]
async fn chain_to_flow(
    root: String,
    folder_id: String,
    environment_id: Option<String>,
    run: bool,
    name: String,
) -> Result<(String, String), String> {
    blocking(move || {
        let root = PathBuf::from(root);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let chain = runtime.block_on(pulpo_core::chain::chain(
            &root,
            &folder_id,
            environment_id.as_deref().filter(|e| !e.is_empty()),
            &Keychain,
            run,
        ))?;
        let flow = flow::save_flow(&root, &pulpo_core::chain::to_flow(&chain, &name))
            .map_err(|e| e.to_string())?;
        Ok((flow.id, pulpo_core::chain::to_text(&chain)))
    })
    .await
}

/// The company licence on this computer (B12.1): `None` is personal use.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LicenseState {
    license: Option<pulpo_core::license::License>,
    /// The saved key is no longer valid.
    problem: Option<String>,
}

fn license_dir() -> Result<PathBuf, String> {
    pulpo_core::git_accounts::app_config_dir()
        .ok_or_else(|| "cannot find the app's config folder".into())
}

#[tauri::command]
async fn license_state() -> Result<LicenseState, String> {
    let dir = license_dir()?;
    Ok(match pulpo_core::license::load(&dir) {
        None => LicenseState {
            license: None,
            problem: None,
        },
        Some(Ok(l)) => LicenseState {
            license: Some(l),
            problem: None,
        },
        Some(Err(e)) => LicenseState {
            license: None,
            problem: Some(e),
        },
    })
}

#[tauri::command]
async fn license_add(key: String) -> Result<pulpo_core::license::License, String> {
    pulpo_core::license::save(&license_dir()?, &key)
}

#[tauri::command]
async fn license_remove() -> Result<(), String> {
    pulpo_core::license::remove(&license_dir()?)
}

/// Opens a Pulpo or GitHub page in the browser (About dialog).
#[tauri::command]
async fn open_link(url: String) -> Result<(), String> {
    const ALLOWED: [&str; 2] = ["https://github.com/", "https://pulpo-api.github.io/"];
    if !ALLOWED.iter().any(|prefix| url.starts_with(prefix)) {
        return Err(format!("{url} is not a Pulpo page"));
    }
    pulpo_core::oauth::open_browser(&url)
}

/// API contracts in the workspace's repository.
#[tauri::command]
async fn scan_contracts(root: String) -> Result<Vec<pulpo_core::sync::Contract>, String> {
    blocking(move || pulpo_core::sync::scan(Path::new(&root)).map_err(|e| e.to_string())).await
}

/// Problems and operations of an OpenAPI document being edited.
#[tauri::command]
async fn openapi_check(text: String) -> Result<pulpo_core::openapi_check::Check, String> {
    blocking(move || Ok(pulpo_core::openapi_check::check(&text))).await
}

/// An existing contract file (relative to the workspace, as `scan` lists it).
fn contract_file(root: &str, contract: &str) -> Result<PathBuf, String> {
    let file = Path::new(root).join(contract);
    let editable = matches!(
        file.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("yaml" | "yml" | "json")
    );
    if !editable || !file.is_file() {
        return Err(format!(
            "{contract} is not an OpenAPI file of this repository"
        ));
    }
    Ok(file)
}

#[tauri::command]
async fn contract_read(root: String, contract: String) -> Result<String, String> {
    let file = contract_file(&root, &contract)?;
    std::fs::read_to_string(&file).map_err(|e| format!("{contract}: {e}"))
}

#[tauri::command]
async fn contract_save(root: String, contract: String, text: String) -> Result<(), String> {
    let file = contract_file(&root, &contract)?;
    std::fs::write(&file, text).map_err(|e| format!("{contract}: {e}"))
}

/// Drift of every folder linked to a contract (errors are reported per folder).
#[tauri::command]
async fn sync_status(root: String) -> Result<Vec<Result<pulpo_core::sync::Drift, String>>, String> {
    blocking(move || {
        let root = PathBuf::from(root);
        let linked = pulpo_core::sync::sources(&root).map_err(|e| e.to_string())?;
        Ok(linked
            .into_iter()
            .map(|(id, _)| pulpo_core::sync::drift(&root, &id, None))
            .collect())
    })
    .await
}

/// Links a folder ("" = the workspace) to a contract file (relative to the workspace).
#[tauri::command]
async fn sync_link(
    root: String,
    folder_id: String,
    contract: String,
) -> Result<pulpo_core::sync::Drift, String> {
    blocking(move || {
        let root = PathBuf::from(root);
        let file = root.join(&contract);
        pulpo_core::sync::link(&root, &folder_id, &file)
    })
    .await
}

/// Imports a contract into a new folder linked to it.
#[tauri::command]
async fn sync_import(root: String, contract: String) -> Result<ImportSummary, String> {
    blocking(move || {
        let root = PathBuf::from(root);
        let file = root.join(&contract);
        let plan = import::parse_file(&file).map_err(|e| e.to_string())?;
        let summary = import::apply(&root, "", &plan, &Keychain).map_err(|e| e.to_string())?;
        pulpo_core::sync::remember(&root, &summary.folder_id, plan.format, &file);
        Ok(summary)
    })
    .await
}

#[tauri::command]
async fn sync_apply(
    root: String,
    folder_id: String,
    selection: pulpo_core::sync::Selection,
) -> Result<pulpo_core::sync::Applied, String> {
    blocking(move || pulpo_core::sync::apply(Path::new(&root), &folder_id, &selection)).await
}

/// Gets a new OAuth 2.0 token (browser login for the authorization code grant) and caches it.
#[tauri::command]
async fn oauth_login(
    root: String,
    environment_id: Option<String>,
    config: OAuth2,
    settings: Option<Settings>,
) -> Result<TokenInfo, String> {
    run::oauth_login(
        Path::new(&root),
        environment_id.as_deref(),
        &Keychain,
        &config,
        &settings.unwrap_or_default(),
        &oauth::open_browser,
    )
    .await
}

#[tauri::command]
async fn oauth_status(
    root: String,
    environment_id: Option<String>,
    config: OAuth2,
) -> Result<Option<TokenInfo>, String> {
    run::oauth_status(
        Path::new(&root),
        environment_id.as_deref(),
        &Keychain,
        &config,
    )
}

#[tauri::command]
async fn oauth_forget(
    root: String,
    environment_id: Option<String>,
    config: OAuth2,
) -> Result<(), String> {
    run::oauth_forget(
        Path::new(&root),
        environment_id.as_deref(),
        &Keychain,
        &config,
    )
}

/// Reads an OpenID Connect discovery document to fill the OAuth 2.0 URLs.
#[tauri::command]
async fn oauth_discover(issuer: String) -> Result<Discovery, String> {
    oauth::discover(&issuer, &Settings::default()).await
}

// ------------------------------------------------------------------------------ flows

#[tauri::command]
async fn list_flows(root: String) -> Result<Vec<flow::Flow>, String> {
    flow::list_flows(Path::new(&root)).map_err(|e| e.to_string())
}

#[tauri::command]
async fn flow_plan(root: String, id: String) -> Result<Vec<flow::PlanNode>, String> {
    flow::plan(Path::new(&root), &id).map_err(|e| e.to_string())
}

/// The flow's file as text, for the YAML view.
#[tauri::command]
async fn flow_yaml(root: String, id: String) -> Result<String, String> {
    flow::load_flow(Path::new(&root), &id)
        .map(|f| flow::to_yaml(&f))
        .map_err(|e| e.to_string())
}

/// Saves the YAML view (written back in canonical form).
#[tauri::command]
async fn save_flow_yaml(root: String, id: String, yaml: String) -> Result<flow::Flow, String> {
    let mut parsed: flow::Flow =
        serde_norway::from_str(&yaml).map_err(|e| format!("invalid flow: {e}"))?;
    parsed.id = id;
    flow::save_flow(Path::new(&root), &parsed).map_err(|e| e.to_string())
}

#[tauri::command]
async fn create_flow(root: String, name: String) -> Result<flow::Flow, String> {
    let new = flow::Flow {
        id: String::new(),
        version: 1,
        name,
        description: String::new(),
        steps: Vec::new(),
    };
    flow::save_flow(Path::new(&root), &new).map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_flow(root: String, id: String) -> Result<(), String> {
    flow::delete_flow(Path::new(&root), &id).map_err(|e| e.to_string())
}

/// The schema of a GraphQL endpoint: the cached one, or (with `refresh`) asked again.
#[tauri::command]
async fn graphql_schema(
    root: String,
    entry: RequestEntry,
    environment_id: Option<String>,
    refresh: bool,
) -> Result<Option<pulpo_core::graphql::Schema>, String> {
    let root = Path::new(&root);
    if !refresh {
        return Ok(pulpo_core::graphql::cached_schema(root, &entry));
    }
    pulpo_core::graphql::fetch_schema(root, &entry, environment_id.as_deref(), &Keychain)
        .await
        .map(Some)
}

/// Moves a step of a flow to another position (drag and drop in the diagram).
#[tauri::command]
async fn move_flow_step(
    root: String,
    flow_id: String,
    from: usize,
    to: usize,
) -> Result<flow::Flow, String> {
    let root = Path::new(&root);
    let mut f = flow::load_flow(root, &flow_id).map_err(|e| e.to_string())?;
    if from >= f.steps.len() || to >= f.steps.len() {
        return Err(format!("the flow has {} steps", f.steps.len()));
    }
    let step = f.steps.remove(from);
    f.steps.insert(to, step);
    flow::save_flow(root, &f).map_err(|e| e.to_string())
}

/// Chooses the data set a request step of a flow is sent with (`None` = as the request is).
#[tauri::command]
async fn set_flow_step_dataset(
    root: String,
    flow_id: String,
    index: usize,
    dataset: Option<String>,
) -> Result<flow::Flow, String> {
    let root = Path::new(&root);
    let mut f = flow::load_flow(root, &flow_id).map_err(|e| e.to_string())?;
    match f.steps.get_mut(index) {
        Some(flow::Step::Request {
            dataset: chosen, ..
        }) => {
            *chosen = dataset.filter(|d| !d.is_empty());
        }
        _ => return Err(format!("step {} is not a request", index + 1)),
    }
    flow::save_flow(root, &f).map_err(|e| e.to_string())
}

/// Adds a request at the end of a flow.
#[tauri::command]
async fn add_flow_step(
    root: String,
    flow_id: String,
    request_id: String,
) -> Result<flow::Flow, String> {
    let root = Path::new(&root);
    let mut f = flow::load_flow(root, &flow_id).map_err(|e| e.to_string())?;
    f.steps.push(flow::Step::request(&request_id));
    flow::save_flow(root, &f).map_err(|e| e.to_string())
}

/// Request id → names of the flows that use it.
#[tauri::command]
async fn flow_usage(
    root: String,
) -> Result<std::collections::HashMap<String, Vec<String>>, String> {
    flow::usage(Path::new(&root)).map_err(|e| e.to_string())
}

/// Runs a flow; each step is also sent as a `flow-step` event while it runs.
#[tauri::command]
async fn run_flow(
    app: tauri::AppHandle,
    root: String,
    id: String,
    environment_id: Option<String>,
    datasets: Option<std::collections::HashMap<String, String>>,
) -> Result<flow::FlowReport, String> {
    let (flow_root, flow_id) = (root.clone(), id.clone());
    let bridge = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let mut emit = |event: &flow::StepEvent| {
            let _ = app.emit("flow-step", event);
        };
        // Step path → data set for this run ("" = the request as it is).
        let choices = datasets.unwrap_or_default();
        runtime.block_on(flow::run_flow_with(
            Path::new(&root),
            &id,
            environment_id.as_deref(),
            &Keychain,
            &choices,
            &mut emit,
        ))
    })
    .await
    .map_err(|e| e.to_string())?;
    // The user's AI (the chat, and the live bridge when on) sees the last run.
    let last = match &result {
        Ok(report) => serde_json::json!({ "flowId": flow_id, "report": report }),
        Err(e) => serde_json::json!({ "flowId": flow_id, "error": e }),
    };
    if let Ok(mut kept) = bridge.state::<LastFlowRun>().0.lock() {
        *kept = Some((flow_root.clone(), last.clone()));
    }
    if let Ok(guard) = bridge.state::<LiveBridge>().0.lock() {
        if let Some((open, live)) = guard.as_ref() {
            if *open == flow_root {
                live.set("lastFlowRun", last);
            }
        }
    }
    result
}

/// Runs a flow once per data set of a step, all at once (one user per set).
#[tauri::command]
async fn run_flow_each(
    root: String,
    id: String,
    environment_id: Option<String>,
    datasets: Option<std::collections::HashMap<String, String>>,
    step: String,
) -> Result<Vec<flow::EachRun>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        runtime.block_on(flow::run_flow_each(
            Path::new(&root),
            &id,
            environment_id.as_deref(),
            &Keychain,
            &datasets.unwrap_or_default(),
            &step,
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// A flow from a HAR file: a new folder with its API calls and a flow chaining them.
#[tauri::command]
fn flow_from_har(
    root: String,
    path: String,
    name: Option<String>,
    folder: Option<String>,
) -> Result<pulpo_core::har_flow::HarFlow, String> {
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| {
        Path::new(&path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "From HAR".into())
    });
    pulpo_core::har_flow::flow_from_har(
        Path::new(&root),
        &text,
        &name,
        folder.as_deref().unwrap_or(""),
    )
}

/// Adds a send to the workspace's history (`.pulpo/history.jsonl`).
#[tauri::command]
fn history_add(root: String, entry: pulpo_core::history::HistoryEntry) -> Result<(), String> {
    pulpo_core::history::append(Path::new(&root), &entry).map_err(|e| e.to_string())
}

/// The history, newest first, filtered by words.
#[tauri::command]
fn history_list(
    root: String,
    query: String,
    limit: usize,
) -> Vec<pulpo_core::history::HistoryEntry> {
    pulpo_core::history::list(Path::new(&root), &query, limit)
}

#[tauri::command]
fn history_clear(root: String) -> Result<(), String> {
    pulpo_core::history::clear(Path::new(&root)).map_err(|e| e.to_string())
}

// ---- push notifications (B5.8): the Web Push subscription of each collection and the
// FCM registration of each environment live in the keychain; their listeners run in the
// background (also with the panel closed), reconnect by themselves and put each push in
// the core's inbox, where flows wait for them.
use pulpo_core::environment::SecretStore as _;
use pulpo_core::push::fcm::{FcmRegistration, FirebaseConfig};
use pulpo_core::push::{self, PushMessage, WebPushRegistration};

#[derive(Default)]
struct Pushes {
    /// `root|webpush` or `root|fcm|environment` → the stop switch of its listener.
    listeners:
        std::sync::Mutex<std::collections::HashMap<String, tokio::sync::watch::Sender<bool>>>,
    /// Collection root → what arrived since Pulpo started, newest last.
    messages: std::sync::Mutex<std::collections::HashMap<String, Vec<PushMessage>>>,
}

const PUSH_KEEP: usize = 200;

fn webpush_of(root: &str) -> Option<WebPushRegistration> {
    push::load_webpush(Path::new(root), &Keychain)
}

fn fcm_of(root: &str, environment_id: Option<&str>) -> Option<FcmRegistration> {
    push::load_fcm(Path::new(root), environment_id?, &Keychain)
}

/// The Firebase web config of an environment: a `firebaseConfig` variable holding the
/// JSON the Firebase console gives, and/or `firebaseProjectId`, `firebaseApiKey`,
/// `firebaseAppId` and `firebaseVapidKey`.
fn firebase_config(root: &str, environment_id: &str) -> Result<FirebaseConfig, String> {
    let vars = environment::variables_for(Path::new(root), environment_id, &Keychain)
        .map_err(|e| e.to_string())?;
    let whole: serde_json::Value = vars
        .get("firebaseConfig")
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(serde_json::Value::Null);
    let pick = |name: &str, key: &str| {
        vars.get(name)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .or_else(|| whole.get(key).and_then(|v| v.as_str()).map(str::to_string))
            .unwrap_or_default()
    };
    let config = FirebaseConfig {
        project_id: pick("firebaseProjectId", "projectId"),
        api_key: pick("firebaseApiKey", "apiKey"),
        app_id: pick("firebaseAppId", "appId"),
        vapid_key: Some(pick("firebaseVapidKey", "vapidKey")).filter(|v| !v.is_empty()),
    };
    let missing: Vec<&str> = [
        ("firebaseProjectId", &config.project_id),
        ("firebaseApiKey", &config.api_key),
        ("firebaseAppId", &config.app_id),
    ]
    .iter()
    .filter(|(_, v)| v.is_empty())
    .map(|(n, _)| *n)
    .collect();
    if !missing.is_empty() {
        return Err(format!(
            "the environment has no Firebase config: add a firebaseConfig variable (the JSON of the Firebase console) or {}",
            missing.join(", ")
        ));
    }
    Ok(config)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FcmState {
    token: String,
    project_id: String,
    listening: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PushState {
    /// The browser-like subscription for the backend: `{endpoint, keys: {p256dh, auth}}`.
    subscription: Option<serde_json::Value>,
    vapid_key: Option<String>,
    listening: bool,
    /// The FCM registration of the chosen environment.
    fcm: Option<FcmState>,
    /// The Firebase project the environment points to, or why it does not.
    firebase_project: Option<String>,
    firebase_problem: Option<String>,
    messages: Vec<PushMessage>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PushEvent {
    root: String,
    /// `webpush` or `fcm`.
    source: String,
    message: Option<PushMessage>,
    /// Set when the listener lost the service (it retries) or stopped for good.
    problem: Option<String>,
    listening: bool,
}

fn listener_key(root: &str, fcm_environment: Option<&str>) -> String {
    match fcm_environment {
        Some(env) => format!("{root}|fcm|{env}"),
        None => format!("{root}|webpush"),
    }
}

fn push_state(
    root: &str,
    environment_id: Option<&str>,
    pushes: &Pushes,
) -> Result<PushState, String> {
    let web = webpush_of(root);
    let fcm = fcm_of(root, environment_id);
    let listeners = pushes.listeners.lock().map_err(|e| e.to_string())?;
    let (firebase_project, firebase_problem) = match environment_id {
        Some(env) => match firebase_config(root, env) {
            Ok(config) => (Some(config.project_id), None),
            Err(e) => (None, Some(e)),
        },
        None => (
            None,
            Some("choose an environment: each one points to its Firebase project".to_string()),
        ),
    };
    Ok(PushState {
        subscription: web.as_ref().map(WebPushRegistration::subscription),
        vapid_key: web.and_then(|r| r.vapid_key),
        listening: listeners.contains_key(&listener_key(root, None)),
        fcm: fcm.map(|f| FcmState {
            listening: listeners.contains_key(&listener_key(root, environment_id)),
            token: f.token,
            project_id: f.project_id,
        }),
        firebase_project,
        firebase_problem,
        messages: pushes
            .messages
            .lock()
            .map_err(|e| e.to_string())?
            .get(root)
            .cloned()
            .unwrap_or_default(),
    })
}

enum Receiver {
    Web(WebPushRegistration),
    Fcm(FcmRegistration),
}

fn start_listening(
    app: &tauri::AppHandle,
    root: &str,
    key: String,
    receiver: Receiver,
) -> Result<(), String> {
    let pushes = app.state::<Pushes>();
    let mut listeners = pushes.listeners.lock().map_err(|e| e.to_string())?;
    if listeners.contains_key(&key) {
        return Ok(());
    }
    let (stop_tx, stop) = tokio::sync::watch::channel(false);
    listeners.insert(key.clone(), stop_tx);
    let (app, root) = (app.clone(), root.to_string());
    let source = match receiver {
        Receiver::Web(_) => "webpush",
        Receiver::Fcm(_) => "fcm",
    };
    tauri::async_runtime::spawn(async move {
        let _guard = push::listening(Path::new(&root));
        let emit = |message: Option<PushMessage>, problem: Option<String>, listening: bool| {
            let _ = app.emit(
                "push",
                PushEvent {
                    root: root.clone(),
                    source: source.into(),
                    message,
                    problem,
                    listening,
                },
            );
        };
        let mut received = Vec::new();
        loop {
            let (app2, root2) = (app.clone(), root.clone());
            let on_message = move |message: PushMessage| {
                push::deliver(Path::new(&root2), message.clone());
                if let Ok(mut all) = app2.state::<Pushes>().messages.lock() {
                    let list = all.entry(root2.clone()).or_default();
                    list.push(message.clone());
                    let extra = list.len().saturating_sub(PUSH_KEEP);
                    list.drain(..extra);
                }
                let _ = app2.emit(
                    "push",
                    PushEvent {
                        root: root2.clone(),
                        source: message.source.clone(),
                        message: Some(message),
                        problem: None,
                        listening: true,
                    },
                );
            };
            let result = match &receiver {
                Receiver::Web(web) => push::webpush_listen(web, on_message, stop.clone()).await,
                Receiver::Fcm(fcm) => {
                    push::fcm::fcm_listen(fcm, &mut received, on_message, stop.clone()).await
                }
            };
            if *stop.borrow() {
                break;
            }
            match result {
                Ok(()) => break,
                Err(e) if e.contains("forgot this subscription") => {
                    emit(None, Some(e), false);
                    break;
                }
                Err(e) => emit(None, Some(format!("{e}. Trying again in 10 s…")), true),
            }
            let mut wait = stop.clone();
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => {}
                _ = wait.changed() => break,
            }
        }
        if let Ok(mut listeners) = app.state::<Pushes>().listeners.lock() {
            listeners.remove(&key);
        }
        emit(None, None, false);
    });
    Ok(())
}

fn stop_listening(key: &str, pushes: &Pushes) -> Result<(), String> {
    if let Some(stop) = pushes
        .listeners
        .lock()
        .map_err(|e| e.to_string())?
        .remove(key)
    {
        let _ = stop.send(true);
    }
    Ok(())
}

#[tauri::command]
fn push_state_of(
    root: String,
    environment_id: Option<String>,
    pushes: tauri::State<'_, Pushes>,
) -> Result<PushState, String> {
    push_state(&root, environment_id.as_deref(), &pushes)
}

/// Subscribes the collection to Web Push (replacing an earlier subscription) and listens.
#[tauri::command]
async fn push_subscribe(
    app: tauri::AppHandle,
    root: String,
    environment_id: Option<String>,
    vapid_key: Option<String>,
) -> Result<PushState, String> {
    let registration = push::webpush_register(push::MOZILLA_PUSH, vapid_key.as_deref()).await?;
    let key = listener_key(&root, None);
    stop_listening(&key, &app.state::<Pushes>())?;
    let text = serde_json::to_string(&registration).map_err(|e| e.to_string())?;
    Keychain.set(&push::webpush_slot(Path::new(&root)), &text)?;
    // The listener of the old subscription may still be closing.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    start_listening(&app, &root, key, Receiver::Web(registration))?;
    push_state(&root, environment_id.as_deref(), &app.state::<Pushes>())
}

/// Registers Pulpo in the Firebase project of the environment (replacing an earlier
/// registration) and listens.
#[tauri::command]
async fn push_fcm_register(
    app: tauri::AppHandle,
    root: String,
    environment_id: String,
) -> Result<PushState, String> {
    let config = firebase_config(&root, &environment_id)?;
    let registration = push::fcm::fcm_register(&config).await?;
    let key = listener_key(&root, Some(&environment_id));
    stop_listening(&key, &app.state::<Pushes>())?;
    let text = serde_json::to_string(&registration).map_err(|e| e.to_string())?;
    Keychain.set(&push::fcm_slot(Path::new(&root), &environment_id), &text)?;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    start_listening(&app, &root, key, Receiver::Fcm(registration))?;
    push_state(&root, Some(&environment_id), &app.state::<Pushes>())
}

/// Starts the listeners the collection (and its environment) has registrations for.
#[tauri::command]
fn push_listen(
    app: tauri::AppHandle,
    root: String,
    environment_id: Option<String>,
) -> Result<bool, String> {
    let mut any = false;
    if let Some(web) = webpush_of(&root) {
        start_listening(&app, &root, listener_key(&root, None), Receiver::Web(web))?;
        any = true;
    }
    if let Some(fcm) = fcm_of(&root, environment_id.as_deref()) {
        start_listening(
            &app,
            &root,
            listener_key(&root, environment_id.as_deref()),
            Receiver::Fcm(fcm),
        )?;
        any = true;
    }
    Ok(any)
}

/// Forgets the Web Push subscription, or the FCM registration of `fcm_environment`.
#[tauri::command]
fn push_forget(
    root: String,
    fcm_environment: Option<String>,
    pushes: tauri::State<'_, Pushes>,
) -> Result<(), String> {
    stop_listening(&listener_key(&root, fcm_environment.as_deref()), &pushes)?;
    match &fcm_environment {
        Some(env) => Keychain.delete(&push::fcm_slot(Path::new(&root), env))?,
        None => Keychain.delete(&push::webpush_slot(Path::new(&root)))?,
    }
    Ok(())
}

#[tauri::command]
fn push_clear(root: String, pushes: tauri::State<'_, Pushes>) -> Result<(), String> {
    pushes
        .messages
        .lock()
        .map_err(|e| e.to_string())?
        .remove(&root);
    Ok(())
}

/// Sends a push to the collection's own Web Push subscription, as a backend would.
#[tauri::command]
async fn push_send_test(root: String, payload: String) -> Result<u16, String> {
    let registration = webpush_of(&root).ok_or("this collection has no push subscription yet")?;
    push::send_test(
        &registration.endpoint,
        &registration.keys.public_key,
        &registration.keys.auth,
        &payload,
    )
    .await
}

/// The running capture proxy, if any.
#[derive(Default)]
struct Captures(std::sync::Mutex<Option<pulpo_core::capture::Capture>>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CaptureState {
    /// What the app should point to: this machine, and the network address with `lan`.
    urls: Vec<String>,
}

/// This machine's address on the local network (no packet is sent).
fn lan_ip() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// Starts the capture proxy (stopping one already running); calls arrive as `capture-call`.
#[tauri::command]
async fn capture_start(
    app: tauri::AppHandle,
    captures: tauri::State<'_, Captures>,
    options: pulpo_core::capture::CaptureOptions,
) -> Result<CaptureState, String> {
    if let Some(mut old) = captures.0.lock().map_err(|e| e.to_string())?.take() {
        old.stop();
    }
    let lan = options.lan;
    let capture = pulpo_core::capture::start(&options, move |call| {
        let _ = app.emit("capture-call", call);
    })
    .await?;
    let port = capture.address.port();
    let mut urls = vec![format!("http://localhost:{port}")];
    if lan {
        if let Some(ip) = lan_ip() {
            urls.push(format!("http://{ip}:{port}"));
        }
    }
    *captures.0.lock().map_err(|e| e.to_string())? = Some(capture);
    Ok(CaptureState { urls })
}

#[tauri::command]
fn capture_stop(captures: tauri::State<'_, Captures>) -> Result<(), String> {
    if let Some(mut capture) = captures.0.lock().map_err(|e| e.to_string())?.take() {
        capture.stop();
    }
    Ok(())
}

/// Saves captured calls as a folder of requests and a flow (as a HAR would be).
#[tauri::command]
fn capture_save(
    root: String,
    calls: Vec<pulpo_core::capture::Captured>,
    name: String,
) -> Result<pulpo_core::har_flow::HarFlow, String> {
    let har = pulpo_core::capture::to_har(&calls).to_string();
    pulpo_core::har_flow::flow_from_har(Path::new(&root), &har, &name, "")
}

/// The workspace's plugins and what each one gives (or why it does not load).
#[tauri::command]
async fn plugins_list(root: String) -> Result<Vec<pulpo_core::plugins::PluginInfo>, String> {
    blocking(move || Ok(pulpo_core::plugins::list(Path::new(&root)))).await
}

/// A new plugin from an example, in `plugins/<id>/`; its id.
#[tauri::command]
fn plugin_create(root: String, name: String) -> Result<String, String> {
    pulpo_core::plugins::create(Path::new(&root), &name)
}

/// The pulpo:// link to a request.
#[tauri::command]
async fn request_link(root: String, request_id: String) -> Result<String, String> {
    pulpo_core::link::make(Path::new(&root), &request_id)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LinkTarget {
    link: pulpo_core::link::Link,
    /// The first of the given workspaces the link points to.
    root: Option<String>,
}

/// Reads a pulpo:// link and finds its workspace among `roots` (the recent ones).
#[tauri::command]
async fn resolve_link(link: String, roots: Vec<String>) -> Result<LinkTarget, String> {
    blocking(move || {
        let link = pulpo_core::link::parse(&link)?;
        let root = pulpo_core::link::find(&roots, &link).map(str::to_string);
        Ok(LinkTarget { link, root })
    })
    .await
}

/// pulpo:// links the app was started with (clicked while it was closed).
#[derive(Default)]
struct StartupLinks(std::sync::Mutex<Vec<String>>);

#[tauri::command]
fn startup_links(state: tauri::State<'_, StartupLinks>) -> Vec<String> {
    state
        .0
        .lock()
        .map(|mut links| std::mem::take(&mut *links))
        .unwrap_or_default()
}

fn links_in<I: IntoIterator<Item = String>>(items: I) -> Vec<String> {
    items
        .into_iter()
        .filter(|a| a.starts_with(pulpo_core::link::SCHEME))
        .collect()
}

/// What the git panel shows: status, branches and the collection's changes since HEAD.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GitPanel {
    status: pulpo_core::git::Status,
    branches: Vec<String>,
    /// `None` before the first commit.
    changes: Option<pulpo_core::diff::CollectionDiff>,
    /// Where it pushes, as `owner/repo` (and the full address).
    remote: Option<String>,
    remote_url: Option<String>,
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn git_panel(root: String) -> Result<GitPanel, String> {
    blocking(move || {
        let root = PathBuf::from(root);
        let status = pulpo_core::git::status(&root)?;
        if !status.repo {
            return Ok(GitPanel {
                status,
                branches: Vec::new(),
                changes: None,
                remote: None,
                remote_url: None,
            });
        }
        let remote_url = pulpo_core::git::remote_url(&root);
        Ok(GitPanel {
            branches: pulpo_core::git::branches(&root).unwrap_or_default(),
            changes: pulpo_core::diff::diff_refs(&root, "HEAD", None).ok(),
            status,
            remote: remote_url
                .as_deref()
                .and_then(git_accounts::parse_remote)
                .map(|r| r.path),
            remote_url,
        })
    })
    .await
}

#[tauri::command]
async fn git_commit(
    app: tauri::AppHandle,
    root: String,
    message: String,
) -> Result<String, String> {
    let auth = git_auth_for(&app, Path::new(&root)).await?;
    blocking(move || pulpo_core::git::commit_as(Path::new(&root), &message, auth.as_ref())).await
}

#[tauri::command]
async fn git_switch(root: String, branch: String, create: bool) -> Result<(), String> {
    blocking(move || pulpo_core::git::switch(Path::new(&root), &branch, create)).await
}

#[tauri::command]
async fn git_pull(app: tauri::AppHandle, root: String) -> Result<String, String> {
    let auth = git_auth_for(&app, Path::new(&root)).await?;
    blocking(move || pulpo_core::git::pull_as(Path::new(&root), auth.as_ref())).await
}

#[tauri::command]
async fn git_push(app: tauri::AppHandle, root: String) -> Result<String, String> {
    let auth = git_auth_for(&app, Path::new(&root)).await?;
    blocking(move || pulpo_core::git::push_as(Path::new(&root), auth.as_ref())).await
}

// ---------------------------------------------------------------- git accounts (B6.6)

use pulpo_core::git_accounts::{self, GitAccount, GitAuth};

fn config_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path().app_config_dir().map_err(|e| e.to_string())
}

/// The account and a token for its API. `interactive`: the person asked for this, so
/// the Credential Manager may show its sign-in again if it needs to.
async fn git_account(
    app: &tauri::AppHandle,
    id: &str,
    interactive: bool,
) -> Result<(GitAccount, String), String> {
    use pulpo_core::environment::SecretStore;
    let account = git_accounts::load(&config_dir(app)?)
        .into_iter()
        .find(|a| a.id == id)
        .ok_or("that git account no longer exists: choose another one")?;
    if account.source == git_accounts::TokenSource::CredentialManager {
        let (_, token) =
            pulpo_core::git_credential::fill(&account.host, Some(account.git_user()), interactive)
                .map_err(|_| {
                    format!(
                        "Git Credential Manager no longer has {}: connect it again",
                        account.label()
                    )
                })?;
        return Ok((account, token));
    }
    if account.source == git_accounts::TokenSource::OAuth {
        let stored = Keychain.get(&account.token_key())?.ok_or_else(|| {
            format!(
                "the sign-in of {} is not in the keychain: connect it again",
                account.label()
            )
        })?;
        let mut tokens: pulpo_core::git_device::Tokens =
            serde_json::from_str(&stored).map_err(|e| e.to_string())?;
        if tokens.expiring() {
            let client_id = pulpo_core::git_device::client_id(account.provider)
                .ok_or("Pulpo has no OAuth app for this provider")?;
            tokens = pulpo_core::git_device::refresh(
                account.provider,
                &format!("https://{}", account.host),
                &client_id,
                &tokens,
            )
            .await?;
            Keychain.set(
                &account.token_key(),
                &serde_json::to_string(&tokens).map_err(|e| e.to_string())?,
            )?;
        }
        return Ok((account, tokens.access_token));
    }
    let token = Keychain.get(&account.token_key())?.ok_or_else(|| {
        format!(
            "the token of {} is not in the keychain: add the account again",
            account.label()
        )
    })?;
    Ok((account, token))
}

/// The account of this collection for git, if it has one (else git's own credentials).
async fn git_auth_for(app: &tauri::AppHandle, root: &Path) -> Result<Option<GitAuth>, String> {
    match git_accounts::for_workspace(root) {
        None => Ok(None),
        Some(id) => {
            let (account, token) = git_account(app, &id, true).await?;
            Ok(Some(GitAuth::new(&account, token)))
        }
    }
}

#[tauri::command]
fn git_accounts(app: tauri::AppHandle) -> Result<Vec<GitAccount>, String> {
    Ok(git_accounts::load(&config_dir(&app)?))
}

/// Checks the token with the provider, keeps it in the keychain and adds the account
/// (or renews the token of the same account).
#[tauri::command]
async fn git_account_add(
    app: tauri::AppHandle,
    provider: git_accounts::GitProvider,
    host: String,
    token: String,
    email: Option<String>,
    git_username: Option<String>,
) -> Result<GitAccount, String> {
    use pulpo_core::environment::SecretStore;
    let draft = GitAccount {
        id: git_accounts::new_id(),
        provider,
        host: if host.trim().is_empty() {
            git_accounts::default_host(provider).to_string()
        } else {
            host
        },
        login: String::new(),
        name: String::new(),
        email: email.unwrap_or_default(),
        git_username: git_username.unwrap_or_default(),
        source: git_accounts::TokenSource::Keychain,
    };
    let mut account = git_accounts::identify(draft, token.trim()).await?;
    let dir = config_dir(&app)?;
    let mut list = git_accounts::load(&dir);
    if let Some(same) = list.iter().find(|a| {
        a.provider == account.provider && a.host == account.host && a.login == account.login
    }) {
        account.id = same.id.clone();
        // What the person set for commits stays when the account is connected again.
        account.name = same.name.clone();
        account.email = same.email.clone();
    }
    Keychain.set(&account.token_key(), token.trim())?;
    list.retain(|a| a.id != account.id);
    list.push(account.clone());
    git_accounts::save(&dir, &list)?;
    Ok(account)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CredentialManagerInfo {
    version: String,
    /// GitHub accounts it already keeps (github.com).
    github_accounts: Vec<String>,
}

/// Whether Git Credential Manager is installed, and the GitHub accounts it keeps.
#[tauri::command]
async fn git_credential_manager() -> Result<Option<CredentialManagerInfo>, String> {
    blocking(|| {
        Ok(
            pulpo_core::git_credential::manager_version().map(|version| CredentialManagerInfo {
                version,
                github_accounts: pulpo_core::git_credential::github_accounts("github.com"),
            }),
        )
    })
    .await
}

/// Adds an account through Git Credential Manager: one it already keeps, or a new one
/// signed in with the browser (GitHub: its `github login`; others: its own sign-in).
#[tauri::command]
async fn git_account_connect(
    app: tauri::AppHandle,
    provider: git_accounts::GitProvider,
    host: String,
    username: Option<String>,
) -> Result<GitAccount, String> {
    use pulpo_core::environment::SecretStore;
    use pulpo_core::git_credential as gcm;
    let host = {
        let h = git_accounts::clean_host(&host);
        if h.is_empty() {
            git_accounts::default_host(provider).to_string()
        } else {
            h
        }
    };
    let wanted = username
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty());
    let (git_user, token) = {
        let host = host.clone();
        blocking(move || {
            if provider == git_accounts::GitProvider::Github {
                let before = gcm::github_accounts(&host);
                let known = wanted.as_ref().is_some_and(|u| before.contains(u));
                if !known {
                    gcm::github_login(&host, wanted.as_deref())?;
                }
                let after = gcm::github_accounts(&host);
                let user = wanted
                    .clone()
                    .or_else(|| after.iter().find(|a| !before.contains(a)).cloned())
                    .or_else(|| (after.len() == 1).then(|| after[0].clone()))
                    .ok_or("the sign-in did not add a new account: if it was one you already had, pick it from the list")?;
                gcm::fill(&host, Some(&user), true)
            } else {
                gcm::fill(&host, wanted.as_deref(), true)
            }
        })
        .await?
    };
    let draft = GitAccount {
        id: git_accounts::new_id(),
        provider,
        host: host.clone(),
        login: String::new(),
        name: String::new(),
        email: String::new(),
        git_username: git_user.clone(),
        source: git_accounts::TokenSource::CredentialManager,
    };
    let mut account = git_accounts::identify(draft, &token).await?;
    // Only now the Credential Manager keeps a credential it was asked for.
    {
        let (host, user, token) = (host.clone(), git_user.clone(), token.clone());
        blocking(move || gcm::approve(&host, &user, &token)).await?;
    }
    let dir = config_dir(&app)?;
    let mut list = git_accounts::load(&dir);
    if let Some(same) = list.iter().find(|a| {
        a.provider == account.provider && a.host == account.host && a.login == account.login
    }) {
        account.id = same.id.clone();
        // What the person set for commits stays when the account is connected again.
        account.name = same.name.clone();
        account.email = same.email.clone();
        // It was pasted before: the Credential Manager keeps it from now on.
        Keychain.delete(&git_accounts::token_key(&same.id))?;
    }
    list.retain(|a| a.id != account.id);
    list.push(account.clone());
    git_accounts::save(&dir, &list)?;
    Ok(account)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceAvailable {
    github: bool,
    gitlab: bool,
}

/// Which providers can sign in with a code (Pulpo has an OAuth app for them).
#[tauri::command]
fn git_device_available() -> DeviceAvailable {
    DeviceAvailable {
        github: pulpo_core::git_device::client_id(git_accounts::GitProvider::Github).is_some(),
        gitlab: pulpo_core::git_device::client_id(git_accounts::GitProvider::Gitlab).is_some(),
    }
}

fn device_base(provider: git_accounts::GitProvider, host: &str) -> (String, String) {
    let h = git_accounts::clean_host(host);
    let h = if h.is_empty() {
        git_accounts::default_host(provider).to_string()
    } else {
        h
    };
    (format!("https://{h}"), h)
}

#[tauri::command]
async fn git_device_start(
    provider: git_accounts::GitProvider,
    host: String,
) -> Result<pulpo_core::git_device::DeviceStart, String> {
    let client_id = pulpo_core::git_device::client_id(provider)
        .ok_or("Pulpo has no OAuth app for this provider yet")?;
    let (base, _) = device_base(provider, &host);
    pulpo_core::git_device::start(provider, &base, &client_id).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DevicePoll {
    /// `pending`, `slowDown` or `done`.
    state: &'static str,
    account: Option<GitAccount>,
}

/// Checks once whether the code was authorized; when it was, adds the account.
#[tauri::command]
async fn git_device_poll(
    app: tauri::AppHandle,
    provider: git_accounts::GitProvider,
    host: String,
    device_code: String,
) -> Result<DevicePoll, String> {
    use pulpo_core::environment::SecretStore;
    use pulpo_core::git_device::Poll;
    let client_id = pulpo_core::git_device::client_id(provider)
        .ok_or("Pulpo has no OAuth app for this provider yet")?;
    let (base, host) = device_base(provider, &host);
    let tokens =
        match pulpo_core::git_device::poll(provider, &base, &client_id, &device_code).await? {
            Poll::Pending => {
                return Ok(DevicePoll {
                    state: "pending",
                    account: None,
                })
            }
            Poll::SlowDown => {
                return Ok(DevicePoll {
                    state: "slowDown",
                    account: None,
                })
            }
            Poll::Done(tokens) => tokens,
        };
    let draft = GitAccount {
        id: git_accounts::new_id(),
        provider,
        host,
        login: String::new(),
        name: String::new(),
        email: String::new(),
        git_username: if provider == git_accounts::GitProvider::Gitlab {
            "oauth2".into()
        } else {
            String::new()
        },
        source: git_accounts::TokenSource::OAuth,
    };
    let mut account = git_accounts::identify(draft, &tokens.access_token).await?;
    let dir = config_dir(&app)?;
    let mut list = git_accounts::load(&dir);
    if let Some(same) = list.iter().find(|a| {
        a.provider == account.provider && a.host == account.host && a.login == account.login
    }) {
        account.id = same.id.clone();
        // What the person set for commits stays when the account is connected again.
        account.name = same.name.clone();
        account.email = same.email.clone();
    }
    Keychain.set(
        &account.token_key(),
        &serde_json::to_string(&tokens).map_err(|e| e.to_string())?,
    )?;
    list.retain(|a| a.id != account.id);
    list.push(account.clone());
    git_accounts::save(&dir, &list)?;
    Ok(DevicePoll {
        state: "done",
        account: Some(account),
    })
}

/// Changes the name and e-mail an account commits with.
#[tauri::command]
fn git_account_identity(
    app: tauri::AppHandle,
    id: String,
    name: String,
    email: String,
) -> Result<GitAccount, String> {
    let dir = config_dir(&app)?;
    let mut list = git_accounts::load(&dir);
    let account = git_accounts::set_identity(&mut list, &id, &name, &email)?;
    git_accounts::save(&dir, &list)?;
    Ok(account)
}

/// Where an account can create a repository: itself and its organizations.
#[tauri::command]
async fn git_account_owners(app: tauri::AppHandle, id: String) -> Result<Vec<String>, String> {
    let (account, token) = git_account(&app, &id, true).await?;
    git_accounts::owners(&account, &token).await
}

#[tauri::command]
async fn git_create_repo(
    app: tauri::AppHandle,
    id: String,
    owner: String,
    name: String,
    private: bool,
) -> Result<git_accounts::SharedRepo, String> {
    let (account, token) = git_account(&app, &id, true).await?;
    git_accounts::create_repo(&account, &token, &owner, &name, private).await
}

/// Puts the collection under git, links it to `url` and pushes a first commit, with the
/// account (which also becomes the collection's) or with git's own credentials.
#[tauri::command]
async fn git_connect(
    app: tauri::AppHandle,
    root: String,
    url: String,
    account: Option<String>,
    message: String,
) -> Result<String, String> {
    let auth = match account.as_deref().filter(|a| !a.is_empty()) {
        Some(id) => {
            let (acc, token) = git_account(&app, id, true).await?;
            git_accounts::set_for_workspace(Path::new(&root), Some(id))?;
            Some(GitAuth::new(&acc, token))
        }
        None => None,
    };
    blocking(move || pulpo_core::git::connect_as(Path::new(&root), &url, &message, auth.as_ref()))
        .await
}

#[tauri::command]
fn git_account_remove(app: tauri::AppHandle, id: String) -> Result<(), String> {
    use pulpo_core::environment::SecretStore;
    let dir = config_dir(&app)?;
    let mut list = git_accounts::load(&dir);
    list.retain(|a| a.id != id);
    Keychain.delete(&git_accounts::token_key(&id))?;
    git_accounts::save(&dir, &list)
}

#[tauri::command]
fn git_workspace_account(root: String) -> Option<String> {
    git_accounts::for_workspace(Path::new(&root))
}

#[tauri::command]
fn git_set_workspace_account(root: String, id: Option<String>) -> Result<(), String> {
    git_accounts::set_for_workspace(Path::new(&root), id.as_deref())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountSuggestion {
    id: String,
    can_push: Option<bool>,
    remote: String,
}

/// The account that fits this repository's remote: same host (or an SSH alias of it),
/// preferring the one the provider says can push.
#[tauri::command]
async fn git_account_suggest(
    app: tauri::AppHandle,
    root: String,
) -> Result<Option<AccountSuggestion>, String> {
    let Some(url) = pulpo_core::git::remote_url(Path::new(&root)) else {
        return Ok(None);
    };
    let Some(remote) = git_accounts::parse_remote(&url) else {
        return Ok(None);
    };
    let candidates: Vec<GitAccount> = git_accounts::load(&config_dir(&app)?)
        .into_iter()
        .filter(|a| remote.matches(a))
        .collect();
    let mut best: Option<AccountSuggestion> = None;
    for account in candidates {
        let token = match git_account(&app, &account.id, false).await {
            Ok((_, token)) => token,
            Err(_) => String::new(),
        };
        let can_push = if token.is_empty() {
            None
        } else {
            git_accounts::can_push(&account, &token, &remote)
                .await
                .unwrap_or(None)
        };
        let better = match &best {
            None => true,
            Some(b) => can_push == Some(true) && b.can_push != Some(true),
        };
        if better {
            best = Some(AccountSuggestion {
                id: account.id.clone(),
                can_push,
                remote: remote.path.clone(),
            });
        }
    }
    Ok(best)
}

#[tauri::command]
async fn git_shared(app: tauri::AppHandle, id: String) -> Result<git_accounts::Shared, String> {
    let (account, token) = git_account(&app, &id, true).await?;
    git_accounts::shared(&account, &token).await
}

#[tauri::command]
async fn git_accept_invitation(
    app: tauri::AppHandle,
    id: String,
    invitation: u64,
) -> Result<(), String> {
    let (account, token) = git_account(&app, &id, true).await?;
    git_accounts::accept_invitation(&account, &token, invitation).await
}

/// Clones with the account into `parent/name` and leaves the account set on every Pulpo
/// collection inside; returns the first collection (or the clone's folder).
#[tauri::command]
async fn git_clone(
    app: tauri::AppHandle,
    id: String,
    url: String,
    parent: String,
    name: String,
) -> Result<String, String> {
    let (account, token) = git_account(&app, &id, true).await?;
    let auth = GitAuth::new(&account, token);
    blocking(move || {
        let folder = pulpo_core::git::clone_as(Path::new(&parent), &name, &url, Some(&auth))?;
        let mut collections = Vec::new();
        find_collections(&folder, 0, &mut collections);
        for c in &collections {
            git_accounts::set_for_workspace(c, Some(&id))?;
        }
        if collections.is_empty() {
            git_accounts::set_for_workspace(&folder, Some(&id))?;
        }
        Ok(collections
            .first()
            .unwrap_or(&folder)
            .to_string_lossy()
            .to_string())
    })
    .await
}

/// Folders with a `pulpo.yaml`, up to four levels down.
fn find_collections(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if dir.join(pulpo_core::collection::WORKSPACE_FILE).is_file() {
        out.push(dir.to_path_buf());
        return;
    }
    if depth >= 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| !n.starts_with('.') && n != "node_modules" && n != "target")
        })
        .collect();
    dirs.sort();
    for d in dirs {
        find_collections(&d, depth + 1, out);
    }
}

/// Exports a folder ("" = the workspace) as Postman, OpenAPI or a .http file.
#[tauri::command]
async fn export_collection(
    root: String,
    folder_id: String,
    format: pulpo_core::export::ExportFormat,
) -> Result<pulpo_core::export::Exported, String> {
    pulpo_core::export::export(Path::new(&root), &folder_id, format).map_err(|e| e.to_string())
}

/// Exports an environment as a Postman environment (secret values left empty).
#[tauri::command]
async fn export_environment(
    root: String,
    environment_id: String,
) -> Result<pulpo_core::export::Exported, String> {
    pulpo_core::export::export_environment(Path::new(&root), &environment_id, &Keychain)
        .map_err(|e| e.to_string())
}

/// Writes an export where the user chose in the save dialog.
#[tauri::command]
async fn write_text_file(path: String, text: String) -> Result<(), String> {
    std::fs::write(&path, text).map_err(|e| format!("{path}: {e}"))
}

/// Every cached OAuth 2.0 token of an environment and the requests that use it.
#[tauri::command]
async fn oauth_tokens(
    root: String,
    environment_id: Option<String>,
) -> Result<Vec<run::ActiveToken>, String> {
    run::oauth_tokens(Path::new(&root), environment_id.as_deref(), &Keychain)
}

#[tauri::command]
async fn oauth_renew(
    root: String,
    environment_id: Option<String>,
    key: String,
) -> Result<TokenInfo, String> {
    run::oauth_renew(
        Path::new(&root),
        environment_id.as_deref(),
        &Keychain,
        &key,
        &oauth::open_browser,
    )
    .await
}

/// Revokes a token at the identity provider (when it can) and forgets it.
#[tauri::command]
async fn oauth_revoke(
    root: String,
    environment_id: Option<String>,
    key: String,
) -> Result<Option<String>, String> {
    run::oauth_revoke(Path::new(&root), environment_id.as_deref(), &Keychain, &key).await
}

#[tauri::command]
async fn oauth_forget_key(
    root: String,
    environment_id: Option<String>,
    key: String,
) -> Result<(), String> {
    run::oauth_forget_key(Path::new(&root), environment_id.as_deref(), &Keychain, &key)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    // Must be the first plugin: a second launch hands its pulpo:// link to this window.
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
        let links = links_in(argv);
        if !links.is_empty() {
            let _ = app.emit("pulpo-link", links);
        }
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
    }));
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(LoadStop::default())
        .manage(Sockets::default())
        .manage(Streams::default())
        .manage(Brokers::default())
        .manage(Mocks::default())
        .manage(LiveBridge::default())
        .manage(LastFlowRun::default())
        .manage(Captures::default())
        .manage(Pushes::default())
        .manage(updates::PendingUpdate::default())
        .manage(StartupLinks(std::sync::Mutex::new(links_in(
            std::env::args().skip(1),
        ))))
        .setup(|app| {
            use tauri_plugin_deep_link::DeepLinkExt;
            // Installers register the scheme; this covers portable builds and `tauri dev`.
            #[cfg(any(windows, target_os = "linux"))]
            let _ = app.deep_link().register_all();
            if let Ok(Some(urls)) = app.deep_link().get_current() {
                if let Ok(mut links) = app.state::<StartupLinks>().0.lock() {
                    for url in links_in(urls.iter().map(|u| u.to_string())) {
                        if !links.contains(&url) {
                            links.push(url);
                        }
                    }
                }
            }
            let handle = app.handle().clone();
            // macOS sends links to the running app this way.
            app.deep_link().on_open_url(move |event| {
                let links = links_in(event.urls().iter().map(|u| u.to_string()));
                if !links.is_empty() {
                    let _ = handle.emit("pulpo-link", links);
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            open_window,
            core_info,
            updates::update_check,
            updates::update_install,
            license_state,
            license_add,
            license_remove,
            send_http,
            open_workspace,
            init_workspace,
            save_request,
            create_request,
            create_folder,
            delete_request,
            list_environments,
            save_environment,
            create_environment,
            delete_environment,
            import_into,
            run_request,
            folder_scripts,
            save_folder_scripts,
            save_folder_auth,
            list_cookies,
            save_cookies,
            save_response,
            query_json,
            list_examples,
            load_data,
            run_report,
            load_test,
            stop_load_test,
            save_example,
            delete_example,
            folder_meta,
            save_folder_meta,
            rename_node,
            move_node,
            duplicate_node,
            delete_folder,
            list_certificates,
            save_certificates,
            save_folder_settings,
            local_values,
            generate_code,
            clear_local_values,
            oauth_login,
            oauth_status,
            oauth_forget,
            oauth_discover,
            oauth_tokens,
            oauth_renew,
            oauth_revoke,
            oauth_forget_key,
            export_collection,
            export_environment,
            write_text_file,
            git_panel,
            git_commit,
            git_switch,
            git_pull,
            git_push,
            request_link,
            resolve_link,
            startup_links,
            list_flows,
            flow_plan,
            flow_yaml,
            save_flow_yaml,
            create_flow,
            delete_flow,
            add_flow_step,
            move_flow_step,
            set_flow_step_dataset,
            graphql_schema,
            ws_connect,
            ws_send,
            ws_close,
            sse_listen,
            sse_stop,
            grpc_schema,
            soap_operations,
            mqtt_connect,
            mock_routes,
            mock_start,
            mock_stop,
            mock_status,
            live_start,
            live_stop,
            live_update,
            mcp_command,
            chat_key_status,
            chat_set_key,
            chat_connections,
            secrets_elsewhere,
            secrets_copy,
            git_accounts,
            git_account_add,
            git_account_remove,
            git_account_owners,
            git_create_repo,
            git_connect,
            git_account_identity,
            git_credential_manager,
            git_account_connect,
            git_device_available,
            git_device_start,
            git_device_poll,
            git_workspace_account,
            git_set_workspace_account,
            git_account_suggest,
            git_shared,
            git_accept_invitation,
            git_clone,
            chat_save_connections,
            chat_workspace_connection,
            chat_set_workspace_connection,
            chat_complete,
            chat_tool,
            mqtt_publish,
            mqtt_close,
            flow_usage,
            run_flow,
            run_flow_each,
            flow_from_har,
            history_add,
            history_list,
            history_clear,
            capture_start,
            push_state_of,
            push_subscribe,
            push_fcm_register,
            push_listen,
            push_forget,
            push_clear,
            push_send_test,
            capture_stop,
            capture_save,
            plugins_list,
            plugin_create,
            scan_contracts,
            open_link,
            openapi_check,
            contract_read,
            contract_save,
            chain_to_flow,
            sync_status,
            sync_link,
            sync_import,
            sync_apply
        ])
        .run(tauri::generate_context!())
        .expect("error while running Pulpo");
}
