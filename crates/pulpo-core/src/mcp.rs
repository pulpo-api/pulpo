//! `pulpo mcp`: a Model Context Protocol server over stdio, so the developer's AI
//! (Claude Code, Cursor, Copilot…) can read, run and edit the collection of the repo.
//!
//! Secret values never reach the AI: they are replaced by `••••` in everything a tool
//! returns. Sending to an environment that looks like production needs
//! `confirmProduction: true`, which the AI should only pass after asking the person.

use crate::collection::{self, RequestEntry, Scripts, TreeNode};
use crate::environment::{self, SecretStore};
use crate::export::{self, ExportFormat};
use crate::http::{Header, HttpRequest};
use crate::run::{self, RunOptions, RunReport};
use crate::{diff, import, HttpMethod};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;

const PROTOCOL: &str = "2025-06-18";
/// Response bodies longer than this are cut: the AI gets the start and the size.
const MAX_BODY: usize = 20_000;

const INSTRUCTIONS: &str = "Pulpo keeps the API calls of this repository as files (a collection). \
Use list_requests to find a request, get_request to read it, run_request or run_folder to call the API \
and see the response and test results. create_request and update_request change the collection files; \
the person reviews them in git. Values are written as {{variable}} and come from environments; secret \
values are never shown. Do not set confirmProduction unless the person asked you to call production. \
When the Pulpo app is open, app_state, app_response and app_flow_run show what the person sees there \
(unsaved edits, the last response, the last flow run) and app_open shows them a request or flow.";

/// Where the server works: a workspace and the store holding its secrets.
pub struct Server<'a> {
    root: PathBuf,
    store: &'a dyn SecretStore,
    runtime: tokio::runtime::Runtime,
    /// What the app shows, when the chat inside the app passes it (no bridge needed).
    live: Option<Value>,
}

/// The tools, as MCP lists them; the chat inside the app offers the same ones.
pub fn tool_definitions() -> Value {
    tools()
}

/// The workspace at `dir`, or the only one a few levels below it (a repo whose
/// collection lives in `api/`).
pub fn find_workspace(dir: &Path) -> Option<PathBuf> {
    if dir.join(collection::WORKSPACE_FILE).is_file() {
        return Some(dir.to_path_buf());
    }
    fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
        if depth == 0 || found.len() > 1 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if !path.is_dir()
                || name.starts_with('.')
                || matches!(name.as_str(), "node_modules" | "target" | "dist" | "build")
            {
                continue;
            }
            if path.join(collection::WORKSPACE_FILE).is_file() {
                found.push(path);
            } else {
                walk(&path, depth - 1, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, 3, &mut found);
    (found.len() == 1).then(|| found.remove(0))
}

fn text_result(text: String, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

fn tools() -> Value {
    let env = json!({ "type": "string", "description": "Environment name (see list_environments). Omit for none." });
    let confirm = json!({ "type": "boolean", "description": "Only after the person explicitly asked to call a production environment." });
    let headers = json!({
        "type": "array",
        "items": { "type": "object", "properties": { "name": { "type": "string" }, "value": { "type": "string" } }, "required": ["name", "value"] }
    });
    json!([
        {
            "name": "list_requests",
            "description": "List the requests of the collection (id, method, name, URL), optionally inside a folder or matching words.",
            "inputSchema": { "type": "object", "properties": {
                "folder": { "type": "string", "description": "Folder id, e.g. 02-orders. Omit for all." },
                "query": { "type": "string", "description": "Words that must appear in the name, URL or folder." }
            } }
        },
        {
            "name": "get_request",
            "description": "Read one request: method, URL, headers, body, auth and scripts, as stored in the collection.",
            "inputSchema": { "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"] }
        },
        {
            "name": "run_request",
            "description": "Send one request with its scripts and tests and return the response (status, headers, body) and test results.",
            "inputSchema": { "type": "object", "properties": {
                "id": { "type": "string" }, "environment": env, "confirmProduction": confirm
            }, "required": ["id"] }
        },
        {
            "name": "run_folder",
            "description": "Run every request of a folder (or the whole collection) in order, like a test suite, and return a summary.",
            "inputSchema": { "type": "object", "properties": {
                "folder": { "type": "string", "description": "Folder id. Omit for the whole collection." },
                "environment": env, "confirmProduction": confirm
            } }
        },
        {
            "name": "create_request",
            "description": "Add a request to the collection (a new file the person reviews in git). Use {{variables}} for hosts and secrets.",
            "inputSchema": { "type": "object", "properties": {
                "folder": { "type": "string", "description": "Folder id; omit for the top level." },
                "name": { "type": "string" },
                "method": { "type": "string", "enum": ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"] },
                "url": { "type": "string" },
                "headers": headers,
                "body": { "type": "string", "description": "Raw body, e.g. JSON." },
                "testScript": { "type": "string", "description": "Tests in Postman style: pm.test(...), pm.expect(...)." }
            }, "required": ["name", "method", "url"] }
        },
        {
            "name": "update_request",
            "description": "Change fields of an existing request; fields left out stay as they are. headers replaces the whole list.",
            "inputSchema": { "type": "object", "properties": {
                "id": { "type": "string" }, "name": { "type": "string" },
                "method": { "type": "string", "enum": ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"] },
                "url": { "type": "string" }, "headers": headers, "body": { "type": "string" },
                "preScript": { "type": "string" }, "testScript": { "type": "string" }
            }, "required": ["id"] }
        },
        {
            "name": "list_environments",
            "description": "List the environments and their variables. Secret values are hidden.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "import_collection",
            "description": "Import a curl command, a Postman/Insomnia/Bruno/Hoppscotch collection, an OpenAPI document, a HAR or a .http file (as text) into the collection.",
            "inputSchema": { "type": "object", "properties": {
                "text": { "type": "string" },
                "folder": { "type": "string", "description": "Folder id to import into; omit for the top level." }
            }, "required": ["text"] }
        },
        {
            "name": "export_collection",
            "description": "Export the collection or a folder as Postman v2.1, OpenAPI 3 or a .http file. Returns the text.",
            "inputSchema": { "type": "object", "properties": {
                "format": { "type": "string", "enum": ["postman", "openapi", "http"] },
                "folder": { "type": "string" }
            }, "required": ["format"] }
        },
        {
            "name": "list_flows",
            "description": "List the flows: features told as a sequence of existing requests (and other flows), with their steps.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "run_flow",
            "description": "Run a flow step by step, passing the values it saves; stops at the first failing step.",
            "inputSchema": { "type": "object", "properties": {
                "id": { "type": "string", "description": "Flow id (see list_flows)." },
                "data": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Step path → data set of its request for this run, e.g. { \"1\": \"maria\" }; \"\" sends the request as it is. list_flows shows each step's data sets." },
                "eachDataset": { "type": "string", "description": "A step path, e.g. \"1\": run the whole flow once per data set of that step, all at once (one test user per set), and get a line per set." },
                "environment": env, "confirmProduction": confirm
            }, "required": ["id"] }
        },
        {
            "name": "flow_from_har",
            "description": "Turn a HAR capture (what a browser or an app did) into a new folder of requests and a flow that runs them in order. Values a response gave and a later request sent back (tokens, ids) become {{variables}} that the earlier step saves; captured responses become examples.",
            "inputSchema": { "type": "object", "properties": {
                "path": { "type": "string", "description": "The .har file, relative to the workspace or absolute." },
                "text": { "type": "string", "description": "Or the HAR JSON itself." },
                "name": { "type": "string", "description": "Name of the flow and its folder." },
                "folder": { "type": "string", "description": "Folder id to put the new folder in; omit for the top level." }
            }, "required": ["name"] }
        },
        {
            "name": "save_flow",
            "description": "Create or replace a flow. Steps reference requests by id (never copy them) or other flows, or pause with wait. save keeps response values (JSONPath; several matches make a list) as {{variables}} for later steps; expect checks the status. Any step can have if (a condition like \"{{role}} == admin\", ==, !=, >, <, >=, <=, contains, or just \"{{var}}\") and forEach (a list variable or \"a, b\") with as (the item variable). retry repeats a request until a condition holds; {{$status}} is the last status.",
            "inputSchema": { "type": "object", "properties": {
                "id": { "type": "string", "description": "Existing flow id to replace; omit to create one from the name." },
                "name": { "type": "string" },
                "description": { "type": "string" },
                "steps": { "type": "array", "items": { "type": "object", "properties": {
                    "request": { "type": "string", "description": "Request id" },
                    "flow": { "type": "string", "description": "Or a flow id, to reuse it" },
                    "name": { "type": "string" },
                    "dataset": { "type": "string", "description": "Name of one of the request's data sets to send it with" },
                    "save": { "type": "object", "additionalProperties": { "type": "string" }, "description": "variable: JSONPath, e.g. { \"token\": \"$.data.token\" }" },
                    "expect": { "type": "object", "properties": { "status": { "type": "integer" } } },
                    "wait": { "type": "string", "description": "Or a pause: 500ms, 2s, 1m" },
                    "if": { "type": "string", "description": "Run only when this holds, e.g. {{role}} == admin" },
                    "forEach": { "type": "string", "description": "Repeat once per item: {{ids}} (a JSON list) or a, b, c" },
                    "as": { "type": "string", "description": "Variable for each item (item by default)" },
                    "retry": { "type": "object", "properties": {
                        "until": { "type": "string", "description": "e.g. {{state}} == DONE" },
                        "times": { "type": "integer" },
                        "every": { "type": "string", "description": "e.g. 2s" }
                    }, "required": ["until"] }
                } } }
            }, "required": ["name", "steps"] }
        },
        {
            "name": "chain_folder",
            "description": "Find which response feeds which request in a folder (orderId <- id of POST /orders, token <- access_token) from saved examples and the OpenAPI contract; run also calls the API in order (ask the person first). flowName saves the result as a flow.",
            "inputSchema": { "type": "object", "properties": {
                "folder": { "type": "string", "description": "Folder id; omit for the whole collection." },
                "environment": env, "confirmProduction": confirm,
                "run": { "type": "boolean" },
                "flowName": { "type": "string" }
            } }
        },
        {
            "name": "scan_contracts",
            "description": "Find the API contracts of the repository (OpenAPI, .proto, WSDL, GraphQL) and which collection folder each one feeds.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "sync_contract",
            "description": "Compare a folder with the OpenAPI document it comes from: new operations, gone ones, requests missing a required param, header or body. Optionally link the folder first (from) and apply: apply adds and completes requests without changing what people wrote; remove also deletes the gone ones (ask the person first).",
            "inputSchema": { "type": "object", "properties": {
                "folder": { "type": "string", "description": "Folder id; omit for every linked folder." },
                "from": { "type": "string", "description": "OpenAPI file (relative to the workspace) to link the folder to." },
                "apply": { "type": "boolean" },
                "remove": { "type": "boolean" }
            } }
        },
        {
            "name": "collection_diff",
            "description": "What changed in the collection between two git revisions (or a revision and the files on disk), request by request, as Markdown.",
            "inputSchema": { "type": "object", "properties": {
                "from": { "type": "string", "description": "Commit, branch or tag. Default HEAD." },
                "to": { "type": "string", "description": "Another revision. Omit for the files on disk." }
            } }
        },
        {
            "name": "app_state",
            "description": "What the person has open in the Pulpo app right now: environment, open tabs, the request on screen with its unsaved edits and resolved URL, the open flow, a summary of the last responses and of the last flow run. Use it when the person says \"this request\", \"what I just sent\" or \"what I see\". Needs the app open on this workspace with \"Let my AI see the app\" on.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "app_response",
            "description": "The last response the person got in the Pulpo app for the request on screen (or another open tab): status, time, headers, body, test results, script logs and errors.",
            "inputSchema": { "type": "object", "properties": {
                "id": { "type": "string", "description": "Request id of an open tab; omit for the one on screen." }
            } }
        },
        {
            "name": "app_flow_run",
            "description": "The last flow the person ran in the Pulpo app, step by step: state, status, saved values, test results and the full response of the failing step.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "app_open",
            "description": "Show a request or a flow in the Pulpo app window, to point the person at it.",
            "inputSchema": { "type": "object", "properties": {
                "request": { "type": "string", "description": "Request id" },
                "flow": { "type": "string", "description": "Flow id" }
            } }
        }
    ])
}

fn arg<'v>(args: &'v Value, name: &str) -> Option<&'v str> {
    args.get(name)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
}

fn headers_arg(args: &Value) -> Option<Vec<Header>> {
    args.get("headers").and_then(|h| h.as_array()).map(|list| {
        list.iter()
            .filter_map(|h| {
                let name = h.get("name")?.as_str()?.trim();
                (!name.is_empty()).then(|| {
                    Header::new(name, h.get("value").and_then(|v| v.as_str()).unwrap_or(""))
                })
            })
            .collect()
    })
}

/// Environment names that look like production.
fn looks_like_production(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            matches!(
                word,
                "prod" | "prd" | "production" | "produccion" | "live" | "pro"
            )
        })
}

fn cut(text: &str) -> String {
    if text.len() <= MAX_BODY {
        return text.to_string();
    }
    let mut end = MAX_BODY;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… ({} bytes in all, cut)", &text[..end], text.len())
}

impl<'a> Server<'a> {
    pub fn new(root: PathBuf, store: &'a dyn SecretStore) -> Result<Server<'a>, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Server {
            root,
            store,
            runtime,
            live: None,
        })
    }

    /// Answers the `app_*` tools from this state instead of the live bridge.
    pub fn with_live_state(mut self, state: Value) -> Self {
        self.live = Some(state);
        self
    }

    /// Runs one tool, as `tools/call` would: the text for the AI, or an error.
    pub fn call_tool(&self, name: &str, args: &Value) -> Result<String, String> {
        self.call(name, args)
    }

    /// Reads JSON-RPC messages, one per line, and writes the answers.
    pub fn serve(&self, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let reply = match serde_json::from_str::<Value>(&line) {
                Ok(message) => self.handle(&message),
                Err(e) => Some(json!({
                    "jsonrpc": "2.0", "id": null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") }
                })),
            };
            if let Some(reply) = reply {
                writeln!(output, "{reply}")?;
                output.flush()?;
            }
        }
        Ok(())
    }

    /// One JSON-RPC message; `None` for notifications.
    pub fn handle(&self, message: &Value) -> Option<Value> {
        let id = message.get("id").cloned()?;
        let method = message.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or(PROTOCOL),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "pulpo", "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCTIONS,
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => {
                let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                Ok(match self.call(name, &args) {
                    Ok(text) => text_result(text, false),
                    Err(e) => text_result(e, true),
                })
            }
            other => {
                Err(json!({ "code": -32601, "message": format!("method not found: {other}") }))
            }
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
        })
    }

    fn call(&self, name: &str, args: &Value) -> Result<String, String> {
        if !self.root.join(collection::WORKSPACE_FILE).is_file() {
            return Err(format!(
                "{} is not a Pulpo workspace (no {}); start `pulpo mcp -w <folder>` or run `pulpo init` there",
                self.root.display(),
                collection::WORKSPACE_FILE
            ));
        }
        match name {
            "list_requests" => self.list_requests(arg(args, "folder"), arg(args, "query")),
            "get_request" => self.get_request(arg(args, "id").ok_or("id is required")?),
            "run_request" => {
                let id = arg(args, "id").ok_or("id is required")?;
                let env = self.environment(args)?;
                let entry = collection::load_request(&self.root, id).map_err(|e| e.to_string())?;
                let report = self.runtime.block_on(run::run_entry_with(
                    &self.root,
                    &entry,
                    env.as_ref().map(|(id, _)| id.as_str()),
                    self.store,
                    &RunOptions::default(),
                ));
                Ok(self.mask(&env, &describe_run(&report)))
            }
            "run_folder" => self.run_folder(arg(args, "folder").unwrap_or(""), args),
            "create_request" => self.create_request(args),
            "update_request" => self.update_request(args),
            "list_environments" => self.list_environments(),
            "import_collection" => {
                let text = arg(args, "text").ok_or("text is required")?;
                let plan = import::parse(text).map_err(|e| e.to_string())?;
                let summary = import::apply(
                    &self.root,
                    arg(args, "folder").unwrap_or(""),
                    &plan,
                    self.store,
                )
                .map_err(|e| e.to_string())?;
                let mut out = format!(
                    "Imported {}: {} requests, {} folders into `{}`.",
                    plan.format.label(),
                    summary.requests,
                    summary.folders,
                    if summary.folder_id.is_empty() {
                        "the top level"
                    } else {
                        &summary.folder_id
                    }
                );
                for w in summary.warnings.iter().take(20) {
                    out.push_str(&format!("\n- warning: {w}"));
                }
                Ok(out)
            }
            "export_collection" => {
                let format = arg(args, "format")
                    .and_then(ExportFormat::parse)
                    .ok_or("format must be postman, openapi or http")?;
                let exported =
                    export::export(&self.root, arg(args, "folder").unwrap_or(""), format)
                        .map_err(|e| e.to_string())?;
                Ok(cut(&exported.text))
            }
            "list_flows" => {
                let flows = crate::flow::list_flows(&self.root).map_err(|e| e.to_string())?;
                if flows.is_empty() {
                    return Ok("No flows yet. Create one with save_flow.".into());
                }
                let mut out = String::new();
                for f in flows {
                    out.push_str(&format!("## {} (id: {})\n", f.name, f.id));
                    if !f.description.is_empty() {
                        out.push_str(&format!("{}\n", f.description));
                    }
                    for node in crate::flow::plan(&self.root, &f.id).map_err(|e| e.to_string())? {
                        out.push_str(&format!(
                            "{}{} {} {}{}\n",
                            "  ".repeat(node.depth),
                            node.path,
                            if node.kind == "flow" {
                                "flow".to_string()
                            } else {
                                node.method.clone()
                            },
                            node.name,
                            match (&node.dataset, node.datasets.is_empty()) {
                                (Some(set), _) => format!(" [data: {set}]"),
                                (None, false) => format!(
                                    " [data sets: {}]",
                                    node.datasets
                                        .iter()
                                        .map(|(n, d)| if d.is_empty() {
                                            n.clone()
                                        } else {
                                            format!("{n} ({d})")
                                        })
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                ),
                                (None, true) => String::new(),
                            } + &node.problem.map(|p| format!(" ✗ {p}")).unwrap_or_default()
                        ));
                    }
                }
                Ok(out)
            }
            "flow_from_har" => {
                let name = arg(args, "name").ok_or("name is required")?;
                let text = match (arg(args, "text"), arg(args, "path")) {
                    (Some(text), _) => text.to_string(),
                    (None, Some(path)) => {
                        let path = self.root.join(path);
                        std::fs::read_to_string(&path)
                            .map_err(|e| format!("{}: {e}", path.display()))?
                    }
                    _ => return Err("pass path (a .har file) or text".into()),
                };
                let made = crate::har_flow::flow_from_har(
                    &self.root,
                    &text,
                    name,
                    arg(args, "folder").unwrap_or(""),
                )?;
                let mut out = format!(
                    "Flow {} ({}) with {} requests in folder {}.\n",
                    made.flow.name, made.flow.id, made.requests, made.folder_id
                );
                for link in made.links.iter().chain(&made.warnings) {
                    out.push_str(&format!("- {link}\n"));
                }
                // Captured headers may carry live tokens: hide any secret the environments know.
                let envs =
                    environment::list_environments(&self.root, self.store).unwrap_or_default();
                let secrets = envs.iter().flat_map(|e| self.secrets_of(&e.id)).collect();
                Ok(mask_with(secrets, &out))
            }
            "run_flow" => {
                let id = arg(args, "id").ok_or("id is required")?;
                let env = self.environment(args)?;
                let choices: std::collections::HashMap<String, String> = args
                    .get("data")
                    .and_then(|d| d.as_object())
                    .map(|d| {
                        d.iter()
                            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(step) = arg(args, "eachDataset") {
                    let runs = self.runtime.block_on(crate::flow::run_flow_each(
                        &self.root,
                        id,
                        env.as_ref().map(|(id, _)| id.as_str()),
                        self.store,
                        &choices,
                        step,
                    ))?;
                    let mut out = String::new();
                    for run in &runs {
                        let failing = run.report.as_ref().and_then(|r| {
                            r.steps.iter().find(|s| s.state == "failed").map(|s| {
                                let status = s
                                    .report
                                    .as_ref()
                                    .and_then(|r| r.response.as_ref())
                                    .map(|r| format!(" ({})", r.status))
                                    .unwrap_or_default();
                                format!(
                                    " — fails at step {}{status}{}",
                                    s.path,
                                    s.note
                                        .as_deref()
                                        .map(|n| format!(": {n}"))
                                        .unwrap_or_default()
                                )
                            })
                        });
                        out.push_str(&format!(
                            "- {} {}: {} ms{}{}\n",
                            if run.passed() { "passed" } else { "FAILED" },
                            run.dataset,
                            run.duration_ms,
                            failing.unwrap_or_default(),
                            run.error
                                .as_deref()
                                .map(|e| format!(" — {e}"))
                                .unwrap_or_default()
                        ));
                    }
                    let passed = runs.iter().filter(|r| r.passed()).count();
                    out.push_str(&format!("{passed}/{} data sets passed. Run one set alone (data) to see its responses.", runs.len()));
                    return Ok(self.mask(&env, &out));
                }
                let report = self.runtime.block_on(crate::flow::run_flow_with(
                    &self.root,
                    id,
                    env.as_ref().map(|(id, _)| id.as_str()),
                    self.store,
                    &choices,
                    &mut |_| {},
                ))?;
                let mut out = format!(
                    "Flow {}: {}\n",
                    report.flow,
                    if report.passed { "passed" } else { "failed" }
                );
                for step in &report.steps {
                    match &step.report {
                        None => out.push_str(&format!("- {} skipped\n", step.path)),
                        Some(r) => {
                            out.push_str(&format!(
                                "\n### {} {}\n",
                                if r.passed() { "✓" } else { "✗" },
                                r.name
                            ));
                            out.push_str(&describe_run(r));
                            for (var, value) in &step.saved {
                                out.push_str(&format!("saved {var} = {value}\n"));
                            }
                        }
                    }
                }
                Ok(self.mask(&env, &out))
            }
            "save_flow" => {
                let steps: Vec<crate::flow::Step> =
                    serde_json::from_value(args.get("steps").cloned().unwrap_or(json!([])))
                        .map_err(|e| format!("steps: {e}"))?;
                let flow = crate::flow::Flow {
                    id: arg(args, "id").unwrap_or("").to_string(),
                    version: 1,
                    name: arg(args, "name").ok_or("name is required")?.to_string(),
                    description: arg(args, "description").unwrap_or("").to_string(),
                    steps,
                };
                let saved = crate::flow::save_flow(&self.root, &flow).map_err(|e| e.to_string())?;
                let problems: Vec<String> = crate::flow::plan(&self.root, &saved.id)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .filter_map(|n| n.problem.map(|p| format!("step {}: {p}", n.path)))
                    .collect();
                let mut out = format!(
                    "Saved flow {} (id: {}, file flows/{}.flow.yaml).",
                    saved.name, saved.id, saved.id
                );
                for p in problems {
                    out.push_str(&format!("\n✗ {p}"));
                }
                Ok(out)
            }
            "chain_folder" => {
                let run_requests = args.get("run").and_then(|r| r.as_bool()).unwrap_or(false);
                let env = if run_requests {
                    self.environment(args)?
                } else {
                    arg(args, "environment").and_then(|n| {
                        environment::list_environments(&self.root, self.store)
                            .ok()?
                            .into_iter()
                            .find(|e| e.name.eq_ignore_ascii_case(n))
                            .map(|e| (e.id, e.name))
                    })
                };
                let chain = self.runtime.block_on(crate::chain::chain(
                    &self.root,
                    arg(args, "folder").unwrap_or(""),
                    env.as_ref().map(|(id, _)| id.as_str()),
                    self.store,
                    run_requests,
                ))?;
                let mut out = crate::chain::to_text(&chain);
                if let Some(name) = arg(args, "flowName") {
                    let flow =
                        crate::flow::save_flow(&self.root, &crate::chain::to_flow(&chain, name))
                            .map_err(|e| e.to_string())?;
                    out.push_str(&format!(
                        "Saved the flow {} (id: {}).\n",
                        flow.name, flow.id
                    ));
                }
                Ok(self.mask(&env, &out))
            }
            "scan_contracts" => {
                let found = crate::sync::scan(&self.root).map_err(|e| e.to_string())?;
                if found.is_empty() {
                    return Ok("No API contracts found in the repository.".into());
                }
                Ok(found
                    .iter()
                    .map(|c| {
                        format!(
                            "- {} `{}` ({}, {} operations){}",
                            c.kind,
                            c.path,
                            c.title,
                            c.operations,
                            match (&c.folder, c.supported) {
                                (Some(f), _) => format!(" → folder {f}"),
                                (None, true) => " → not imported yet (import_collection or sync_contract with from)".into(),
                                (None, false) => format!(" → {}", c.note.clone().unwrap_or_default()),
                            }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
            "sync_contract" => {
                let folders: Vec<String> = match (arg(args, "folder"), arg(args, "from")) {
                    (Some(folder), Some(from)) => {
                        crate::sync::link(&self.root, folder, &self.root.join(from))?;
                        vec![folder.to_string()]
                    }
                    (None, Some(_)) => return Err("from needs a folder to link".into()),
                    (Some(folder), None) => vec![folder.to_string()],
                    (None, None) => crate::sync::sources(&self.root)
                        .map_err(|e| e.to_string())?
                        .into_iter()
                        .map(|(id, _)| id)
                        .collect(),
                };
                if folders.is_empty() {
                    return Ok("No folder is linked to a contract. Use from to link one.".into());
                }
                let apply = args.get("apply").and_then(|a| a.as_bool()).unwrap_or(false);
                let remove = args
                    .get("remove")
                    .and_then(|a| a.as_bool())
                    .unwrap_or(false);
                let mut out = String::new();
                for id in folders {
                    let d = crate::sync::drift(&self.root, &id, None)?;
                    out.push_str(&crate::sync::to_text(&d));
                    if apply && !d.is_empty() {
                        let mut selection = crate::sync::Selection::safe(&d);
                        if remove {
                            selection.remove = d.removed.iter().map(|i| i.target.clone()).collect();
                        }
                        let done = crate::sync::apply(&self.root, &id, &selection)?;
                        out.push_str(&format!(
                            "Applied: {} added, {} completed, {} removed.\n",
                            done.added.len(),
                            done.updated.len(),
                            done.removed.len()
                        ));
                    }
                }
                Ok(out)
            }
            "collection_diff" => {
                let diff = diff::diff_refs(
                    &self.root,
                    arg(args, "from").unwrap_or("HEAD"),
                    arg(args, "to"),
                )?;
                Ok(diff::to_markdown(&diff))
            }
            "app_state" => {
                let state = self.live_state()?;
                let mut app = state.get("app").cloned().ok_or(NO_APP_STATE)?;
                if let Some(results) = app.get_mut("results").and_then(|r| r.as_object_mut()) {
                    for result in results.values_mut() {
                        shorten_result(result, false, "see app_response");
                    }
                }
                if let Some(run) = state.get("lastFlowRun") {
                    app["lastFlowRun"] = json!({
                        "flowId": run.get("flowId"),
                        "passed": run.pointer("/report/passed"),
                        "error": run.get("error"),
                        "detail": "see app_flow_run",
                    });
                }
                Ok(self.mask_all(&pretty(&app)))
            }
            "app_response" => {
                let state = self.live_state()?;
                let app = state.get("app").ok_or(NO_APP_STATE)?;
                let id = arg(args, "id")
                    .map(str::to_string)
                    .or_else(|| {
                        app.pointer("/active/id")
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                    })
                    .ok_or("there is no request on screen in the app")?;
                let mut result = app
                    .get("results")
                    .and_then(|r| r.get(&id))
                    .cloned()
                    .ok_or_else(|| {
                        format!("{id} has no response in the app yet: it was not sent since the app opened, or its tab is closed")
                    })?;
                shorten_result(&mut result, true, "");
                Ok(self.mask_all(&pretty(&json!({ "id": id, "result": result }))))
            }
            "app_flow_run" => {
                let state = self.live_state()?;
                let mut run = state
                    .get("lastFlowRun")
                    .cloned()
                    .ok_or("no flow has run in the app since the bridge was turned on")?;
                if let Some(steps) = run
                    .pointer_mut("/report/steps")
                    .and_then(|s| s.as_array_mut())
                {
                    for step in steps {
                        let failed = step.get("state").and_then(|s| s.as_str()) == Some("failed");
                        if let Some(report) = step.get_mut("report") {
                            shorten_result(
                                report,
                                failed,
                                "passed: only the failing step keeps its body; run_flow shows them all",
                            );
                        }
                    }
                }
                Ok(self.mask_all(&pretty(&run)))
            }
            "app_open" => {
                // The window ignores unknown ids: check them here, so the AI hears why.
                let action = match (arg(args, "request"), arg(args, "flow")) {
                    (Some(id), _) => {
                        collection::load_request(&self.root, id).map_err(|_| {
                            format!("no request {id} in the collection (see list_requests)")
                        })?;
                        json!({ "action": "open_request", "id": id })
                    }
                    (None, Some(id)) => {
                        let flows =
                            crate::flow::list_flows(&self.root).map_err(|e| e.to_string())?;
                        if !flows.iter().any(|f| f.id == id) {
                            return Err(format!(
                                "no flow {id}; the flows are: {}",
                                flows
                                    .iter()
                                    .map(|f| f.id.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ));
                        }
                        json!({ "action": "open_flow", "id": id })
                    }
                    _ => return Err("pass request or flow".into()),
                };
                self.runtime
                    .block_on(crate::live::send_action(&self.root, action))?;
                Ok("Shown in the Pulpo app.".into())
            }
            other => Err(format!("unknown tool {other}")),
        }
    }

    /// The environment of a call (id and name) after the production check.
    fn environment(&self, args: &Value) -> Result<Option<(String, String)>, String> {
        let Some(name) = arg(args, "environment") else {
            return Ok(None);
        };
        let envs =
            environment::list_environments(&self.root, self.store).map_err(|e| e.to_string())?;
        let env = envs
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name) || e.id == name)
            .ok_or_else(|| {
                format!(
                    "no environment {name}; there are: {}",
                    envs.iter()
                        .map(|e| e.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
        let confirmed = args
            .get("confirmProduction")
            .and_then(|c| c.as_bool())
            .unwrap_or(false);
        if looks_like_production(&env.name) && !confirmed {
            return Err(format!(
                "{} looks like a production environment. Ask the person first; call again with confirmProduction: true only if they say yes.",
                env.name
            ));
        }
        Ok(Some((env.id.clone(), env.name.clone())))
    }

    /// What the app open on this workspace shares through the live bridge.
    fn live_state(&self) -> Result<Value, String> {
        if let Some(state) = &self.live {
            return Ok(state.clone());
        }
        self.runtime.block_on(crate::live::fetch_state(&self.root))
    }

    /// The secret values of one environment.
    fn secrets_of(&self, id: &str) -> Vec<String> {
        let Ok(loaded) = environment::load_environment(&self.root, id, self.store, true) else {
            return Vec::new();
        };
        loaded
            .variables
            .iter()
            .filter(|v| v.secret)
            .filter_map(|v| {
                std::env::var(environment::secret_override_name(&v.name))
                    .ok()
                    .or(v.has_value.then(|| v.value.clone()))
            })
            .filter(|v| v.len() >= 3)
            .collect()
    }

    /// Hides the secret values of every environment: what the app shows may come from any.
    fn mask_all(&self, text: &str) -> String {
        let envs = environment::list_environments(&self.root, self.store).unwrap_or_default();
        let secrets = envs.iter().flat_map(|e| self.secrets_of(&e.id)).collect();
        mask_with(secrets, text)
    }

    /// Hides the secret values of the environment in text going to the AI.
    fn mask(&self, env: &Option<(String, String)>, text: &str) -> String {
        let Some((id, _)) = env else {
            return text.to_string();
        };
        mask_with(self.secrets_of(id), text)
    }
}

/// Replaces each secret (and its Base64 form) by `••••`.
fn mask_with(mut secrets: Vec<String>, text: &str) -> String {
    // Longest first, so a secret inside another is not half hidden.
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut out = text.to_string();
    for secret in secrets {
        out = out.replace(&secret, "••••");
        let encoded = crate::import::base64(secret.as_bytes());
        if encoded.len() >= 4 {
            out = out.replace(&encoded, "••••");
        }
    }
    out
}

const NO_APP_STATE: &str =
    "the Pulpo app has not shared its screen yet: ask the person to open a request in it";

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// A response for the AI: the body cut to size (`full`) or left out, saying where to see it.
fn shorten_result(result: &mut Value, full: bool, hint: &str) {
    let Some(response) = result.get_mut("response").and_then(|r| r.as_object_mut()) else {
        return;
    };
    response.remove("bodyBase64");
    let body = response
        .get("body")
        .and_then(|b| b.as_str())
        .unwrap_or("")
        .to_string();
    if full {
        response.insert("body".into(), Value::String(cut(&body)));
    } else {
        response.remove("headers");
        response.insert(
            "body".into(),
            Value::String(format!("({} bytes, {hint})", body.len())),
        );
    }
}

impl<'a> Server<'a> {
    fn list_requests(&self, folder: Option<&str>, query: Option<&str>) -> Result<String, String> {
        let workspace = collection::load_workspace(&self.root).map_err(|e| e.to_string())?;
        let words: Vec<String> = query
            .unwrap_or("")
            .to_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let mut out = format!("Collection \"{}\"\n", workspace.name);
        let mut count = 0;
        fn walk(
            nodes: &[TreeNode],
            path: &str,
            words: &[String],
            out: &mut String,
            count: &mut usize,
        ) {
            for node in nodes {
                match node {
                    TreeNode::Folder { name, children, .. } => {
                        let inner = if path.is_empty() {
                            name.clone()
                        } else {
                            format!("{path} / {name}")
                        };
                        walk(children, &inner, words, out, count);
                    }
                    TreeNode::Request(entry) => {
                        let haystack =
                            format!("{path} {} {}", entry.name, entry.request.url).to_lowercase();
                        if words.iter().all(|w| haystack.contains(w)) {
                            *count += 1;
                            out.push_str(&format!(
                                "- {} {} — {}{} — id: {}\n",
                                entry.request.method,
                                entry.request.url,
                                if path.is_empty() {
                                    String::new()
                                } else {
                                    format!("{path} / ")
                                },
                                entry.name,
                                entry.id
                            ));
                        }
                    }
                }
            }
        }
        let nodes = match folder {
            None => workspace.tree.clone(),
            Some(folder) => {
                let found = run::requests_under(&workspace.tree, folder);
                if found.is_empty() {
                    return Err(format!("no requests in folder {folder}"));
                }
                found.into_iter().map(TreeNode::Request).collect()
            }
        };
        walk(&nodes, "", &words, &mut out, &mut count);
        if count == 0 {
            out.push_str("(no requests match)\n");
        }
        Ok(out)
    }

    fn get_request(&self, id: &str) -> Result<String, String> {
        let entry = collection::load_request(&self.root, id).map_err(|e| e.to_string())?;
        let (auth, from) =
            collection::effective_auth(&self.root, &entry).map_err(|e| e.to_string())?;
        let mut value = serde_json::to_value(&entry).map_err(|e| e.to_string())?;
        value["effectiveAuth"] = json!({
            "type": auth.label(),
            "from": if from.is_empty() { "nowhere (no auth)".to_string() } else { from },
        });
        serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
    }

    fn run_folder(&self, folder: &str, args: &Value) -> Result<String, String> {
        let env = self.environment(args)?;
        let workspace = collection::load_workspace(&self.root).map_err(|e| e.to_string())?;
        let requests = run::requests_under(&workspace.tree, folder);
        if requests.is_empty() {
            return Err(format!("nothing to run at '{folder}'"));
        }
        let mut session = run::Session::open(
            &self.root,
            env.as_ref().map(|(id, _)| id.as_str()),
            self.store,
            true,
        )?;
        let mut reports = Vec::new();
        for entry in &requests {
            let mut report = self.runtime.block_on(run::run_in(
                &self.root,
                entry,
                &mut session,
                &RunOptions::default(),
            ));
            report
                .logs
                .extend(session.save_tokens(&self.root, self.store));
            reports.push(report);
        }
        let passed = reports.iter().filter(|r| r.passed()).count();
        let mut out = format!(
            "{} requests: {passed} passed, {} failed{}\n",
            reports.len(),
            reports.len() - passed,
            env.as_ref()
                .map(|(_, n)| format!(" (environment {n})"))
                .unwrap_or_default()
        );
        for r in &reports {
            let status = match (&r.response, &r.error) {
                (Some(resp), _) => format!("{} {}", resp.status, resp.status_text),
                (None, Some(e)) => format!("error: {e}"),
                _ => String::new(),
            };
            out.push_str(&format!(
                "{} {} — {} — id: {}\n",
                if r.passed() { "✓" } else { "✗" },
                r.name,
                status,
                r.id
            ));
            for t in r.tests.iter().filter(|t| !t.passed) {
                out.push_str(&format!(
                    "    ✗ {}: {}\n",
                    t.name,
                    t.error.as_deref().unwrap_or("failed")
                ));
            }
            for e in &r.script_errors {
                out.push_str(&format!("    script error: {e}\n"));
            }
        }
        Ok(self.mask(&env, &out))
    }

    fn create_request(&self, args: &Value) -> Result<String, String> {
        let name = arg(args, "name").ok_or("name is required")?;
        let method = HttpMethod::from_str(arg(args, "method").unwrap_or("GET"))
            .map_err(|e| e.to_string())?;
        let url = arg(args, "url").ok_or("url is required")?;
        let created =
            collection::create_request(&self.root, arg(args, "folder").unwrap_or(""), name)
                .map_err(|e| e.to_string())?;
        let mut request = HttpRequest::new(method, url);
        request.headers = headers_arg(args).unwrap_or_default();
        request.body = arg(args, "body").map(str::to_string);
        let entry = RequestEntry {
            request,
            scripts: Scripts {
                pre: String::new(),
                test: arg(args, "testScript").unwrap_or("").to_string(),
            },
            ..created
        };
        collection::save_request(&self.root, &entry).map_err(|e| e.to_string())?;
        Ok(format!("Created {} (id: {}).", entry.name, entry.id))
    }

    fn update_request(&self, args: &Value) -> Result<String, String> {
        let id = arg(args, "id").ok_or("id is required")?;
        let mut entry = collection::load_request(&self.root, id).map_err(|e| e.to_string())?;
        let mut changed = Vec::new();
        if let Some(method) = arg(args, "method") {
            entry.request.method = HttpMethod::from_str(method).map_err(|e| e.to_string())?;
            changed.push("method");
        }
        if let Some(url) = arg(args, "url") {
            entry.request.url = url.to_string();
            changed.push("URL");
        }
        if let Some(headers) = headers_arg(args) {
            entry.request.headers = headers;
            changed.push("headers");
        }
        if let Some(body) = args.get("body").and_then(|b| b.as_str()) {
            entry.request.body = (!body.is_empty()).then(|| body.to_string());
            changed.push("body");
        }
        if let Some(pre) = args.get("preScript").and_then(|s| s.as_str()) {
            entry.scripts.pre = pre.to_string();
            changed.push("pre-request script");
        }
        if let Some(test) = args.get("testScript").and_then(|s| s.as_str()) {
            entry.scripts.test = test.to_string();
            changed.push("test script");
        }
        if let Some(name) = arg(args, "name") {
            entry.name = name.to_string();
            changed.push("name");
        }
        if changed.is_empty() {
            return Err("nothing to change".into());
        }
        collection::save_request(&self.root, &entry).map_err(|e| e.to_string())?;
        Ok(format!("Updated {} ({}).", entry.name, changed.join(", ")))
    }

    fn list_environments(&self) -> Result<String, String> {
        let envs =
            environment::list_environments(&self.root, self.store).map_err(|e| e.to_string())?;
        if envs.is_empty() {
            return Ok(
                "No environments. Requests use {{variables}} that an environment would fill."
                    .into(),
            );
        }
        let mut out = String::new();
        for env in envs {
            out.push_str(&format!(
                "## {}{}\n",
                env.name,
                if looks_like_production(&env.name) {
                    " (production: needs confirmProduction)"
                } else {
                    ""
                }
            ));
            for v in env.variables {
                let value = if v.secret {
                    if v.has_value {
                        "•••• (secret)".to_string()
                    } else {
                        "(secret, not set)".to_string()
                    }
                } else {
                    v.value
                };
                out.push_str(&format!("- {}: {value}\n", v.name));
            }
        }
        Ok(out)
    }
}

/// A run, for the AI: status, headers, body and tests.
fn describe_run(report: &RunReport) -> String {
    let mut out = format!("{} — id: {}\n", report.name, report.id);
    if let Some(sent) = report.response.as_ref().and_then(|r| r.sent.as_ref()) {
        out.push_str(&format!("\nSent: {} {}\n", sent.method, sent.url));
        for h in &sent.headers {
            out.push_str(&format!("{}: {}\n", h.name, h.value));
        }
        if let Some(body) = &sent.body {
            out.push_str(&format!("\n{}\n", cut(body)));
        }
    }
    match (&report.response, &report.error) {
        (Some(r), _) => {
            out.push_str(&format!(
                "\nResponse: {} {} · {} ms · {} bytes\n",
                r.status, r.status_text, r.duration_ms, r.size_bytes
            ));
            for h in &r.headers {
                out.push_str(&format!("{}: {}\n", h.name, h.value));
            }
            if r.body_is_text {
                out.push_str(&format!("\n{}\n", cut(&r.body)));
            } else {
                out.push_str("\n(binary body)\n");
            }
        }
        (None, Some(e)) => out.push_str(&format!("\nError: {e}\n")),
        _ => {}
    }
    if !report.tests.is_empty() {
        out.push_str("\nTests:\n");
        for t in &report.tests {
            out.push_str(&format!(
                "{} {}{}\n",
                if t.passed { "✓" } else { "✗" },
                t.name,
                t.error
                    .as_ref()
                    .map(|e| format!(": {e}"))
                    .unwrap_or_default()
            ));
        }
    }
    for e in &report.script_errors {
        out.push_str(&format!("Script error: {e}\n"));
    }
    for l in &report.logs {
        out.push_str(&format!("log: {l}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::init_workspace;
    use crate::environment::{Environment, MemoryStore, Variable};
    use std::io::Cursor;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn call(server: &Server, name: &str, args: Value) -> (String, bool) {
        let reply = server
            .handle(&json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                             "params": { "name": name, "arguments": args } }))
            .unwrap();
        let result = &reply["result"];
        (
            result["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            result["isError"].as_bool().unwrap_or(false),
        )
    }

    /// Echoes the Authorization header back.
    fn echo_server() -> String {
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = std_listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                std_listener.set_nonblocking(true).unwrap();
                let listener = TcpListener::from_std(std_listener).unwrap();
                loop {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut buffer = vec![0u8; 8192];
                    let read = socket.read(&mut buffer).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&buffer[..read]).to_string();
                    let auth = text
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().starts_with("authorization:").then(|| l[14..].trim().to_string()))
                        .unwrap_or_default();
                    let body = format!("{{\"youSent\":\"{auth}\"}}");
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                }
            });
        });
        format!("http://{address}")
    }

    #[test]
    fn sees_the_open_app_through_the_live_bridge() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "Shop").unwrap();
        let store = MemoryStore::default();
        let created = environment::create_environment(root, "Stg", &store).unwrap();
        environment::save_environment(
            root,
            &Environment {
                id: created.id,
                name: "Stg".into(),
                variables: vec![Variable {
                    name: "apiKey".into(),
                    value: "k3y-of-stg".into(),
                    secret: true,
                    has_value: true,
                }],
            },
            &store,
        )
        .unwrap();
        let server = Server::new(root.to_path_buf(), &store).unwrap();
        let (text, failed) = call(&server, "app_state", json!({}));
        assert!(failed && text.contains("not open"), "{text}");

        let bridge = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let opened = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let seen = opened.clone();
        let live = bridge
            .block_on(crate::live::start(root, move |a| {
                seen.lock().unwrap().push(a);
                Ok(())
            }))
            .unwrap();
        let body = format!(
            "{{\"key\":\"k3y-of-stg\",\"pad\":\"{}\"}}",
            "x".repeat(30_000)
        );
        live.set(
            "app",
            json!({
                "environment": "Stg",
                "active": { "id": "01-me.pulpo.yaml", "name": "Me", "unsaved": true },
                "results": { "01-me.pulpo.yaml": {
                    "response": { "status": 200, "headers": [{ "name": "X-Key", "value": "k3y-of-stg" }], "body": body },
                    "tests": [{ "name": "ok", "passed": true }]
                } }
            }),
        );
        live.set(
            "lastFlowRun",
            json!({ "flowId": "login", "report": { "flow": "Login", "passed": false, "steps": [
                { "path": "0", "state": "passed", "report": { "response": { "status": 200, "body": "fine" } } },
                { "path": "1", "state": "failed", "report": { "response": { "status": 401, "body": "{\"error\":\"bad key k3y-of-stg\"}" } } }
            ] } }),
        );

        let (text, failed) = call(&server, "app_state", json!({}));
        assert!(!failed, "{text}");
        assert!(text.contains("\"unsaved\": true") && text.contains("see app_response"));
        assert!(
            !text.contains("k3y-of-stg") && !text.contains("xxxx"),
            "{text}"
        );
        assert!(text.contains("\"passed\": false"));

        let (text, failed) = call(&server, "app_response", json!({}));
        assert!(!failed, "{text}");
        assert!(text.contains("••••") && !text.contains("k3y-of-stg"));
        assert!(text.contains("cut"), "the long body is cut");

        let (text, _) = call(&server, "app_flow_run", json!({}));
        assert!(
            text.contains("bad key ••••") && !text.contains("fine"),
            "{text}"
        );

        let (text, failed) = call(&server, "app_open", json!({ "flow": "login" }));
        assert!(failed && text.contains("no flow login"), "{text}");
        collection::save_request(
            root,
            &RequestEntry {
                datasets: Vec::new(),
                id: "01-me.pulpo.yaml".into(),
                name: "Me".into(),
                protocol: crate::Protocol::Http,
                request: HttpRequest::new(HttpMethod::Get, "https://example.com/me"),
                scripts: Scripts::default(),
            },
        )
        .unwrap();
        let (text, failed) = call(
            &server,
            "app_open",
            json!({ "request": "01-me.pulpo.yaml" }),
        );
        assert!(!failed, "{text}");
        assert_eq!(opened.lock().unwrap()[0]["action"], "open_request");
        assert!(
            opened.lock().unwrap().len() == 1,
            "unknown ids never reach the app"
        );
        drop(live);
    }

    #[test]
    fn speaks_mcp_and_works_on_the_collection() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "Shop").unwrap();
        let store = MemoryStore::default();
        let base = echo_server();
        for (name, secret) in [("Local", "s3cr3t-token"), ("Prod", "prod-token")] {
            let created = environment::create_environment(root, name, &store).unwrap();
            environment::save_environment(
                root,
                &Environment {
                    id: created.id,
                    name: name.into(),
                    variables: vec![
                        Variable {
                            name: "base".into(),
                            value: base.clone(),
                            secret: false,
                            has_value: false,
                        },
                        Variable {
                            name: "token".into(),
                            value: secret.into(),
                            secret: true,
                            has_value: true,
                        },
                    ],
                },
                &store,
            )
            .unwrap();
        }
        let server = Server::new(root.to_path_buf(), &store).unwrap();

        // The protocol: initialize, a notification (no answer) and the tool list.
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "\n",
        );
        let mut out = Vec::new();
        server.serve(Cursor::new(input), &mut out).unwrap();
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["result"]["serverInfo"]["name"], "pulpo");
        assert_eq!(lines[1]["result"]["tools"].as_array().unwrap().len(), 21);

        // Create, list, read and run a request.
        let (text, error) = call(
            &server,
            "create_request",
            json!({
                "name": "Who am I", "method": "GET", "url": "{{base}}/me",
                "headers": [{ "name": "Authorization", "value": "Bearer {{token}}" }],
                "testScript": "pm.test('ok', () => pm.response.to.have.status(200));"
            }),
        );
        assert!(!error, "{text}");
        let id = text
            .split("id: ")
            .nth(1)
            .unwrap()
            .trim_end_matches(").")
            .to_string();
        let (list, _) = call(&server, "list_requests", json!({ "query": "who" }));
        assert!(list.contains("GET {{base}}/me — Who am I"), "{list}");
        let (read, _) = call(&server, "get_request", json!({ "id": id }));
        assert!(read.contains("Bearer {{token}}"), "{read}");

        let (run, error) = call(
            &server,
            "run_request",
            json!({ "id": id, "environment": "local" }),
        );
        assert!(!error, "{run}");
        assert!(run.contains("Response: 200 OK"), "{run}");
        assert!(run.contains("✓ ok"), "{run}");
        assert!(!run.contains("s3cr3t-token"), "the secret leaked: {run}");
        assert!(run.contains("Bearer ••••"), "{run}");

        // Production needs the person's yes.
        let (refused, error) = call(
            &server,
            "run_request",
            json!({ "id": id, "environment": "Prod" }),
        );
        assert!(error && refused.contains("production"), "{refused}");
        let (allowed, error) = call(
            &server,
            "run_request",
            json!({ "id": id, "environment": "Prod", "confirmProduction": true }),
        );
        assert!(!error && !allowed.contains("prod-token"), "{allowed}");

        let (envs, _) = call(&server, "list_environments", json!({}));
        assert!(
            envs.contains("- token: •••• (secret)") && !envs.contains("s3cr3t"),
            "{envs}"
        );
        assert!(envs.contains("## Prod (production"), "{envs}");

        let (updated, error) = call(
            &server,
            "update_request",
            json!({ "id": id, "url": "{{base}}/me?x=1" }),
        );
        assert!(!error && updated.contains("URL"), "{updated}");
        let (suite, _) = call(&server, "run_folder", json!({ "environment": "Local" }));
        assert!(suite.starts_with("1 requests: 1 passed"), "{suite}");

        let (imported, error) = call(
            &server,
            "import_collection",
            json!({ "text": "curl https://example.com/health" }),
        );
        assert!(!error && imported.contains("1 requests"), "{imported}");
        let (exported, _) = call(&server, "export_collection", json!({ "format": "http" }));
        assert!(exported.contains("### Who am I"), "{exported}");
        // A flow made by the AI, run with the secrets still hidden.
        let (saved, error) = call(
            &server,
            "save_flow",
            json!({
                "name": "Check me", "steps": [{ "request": id, "expect": { "status": 200 } }]
            }),
        );
        assert!(!error && saved.contains("id: check-me"), "{saved}");
        let (flows, _) = call(&server, "list_flows", json!({}));
        assert!(flows.contains("## Check me (id: check-me)"), "{flows}");
        let (ran, error) = call(
            &server,
            "run_flow",
            json!({ "id": "check-me", "environment": "Local" }),
        );
        assert!(!error && ran.starts_with("Flow Check me: passed"), "{ran}");
        assert!(!ran.contains("s3cr3t-token"), "{ran}");
        let (unknown, error) = call(&server, "nope", json!({}));
        assert!(error && unknown.contains("unknown tool"));
    }

    #[test]
    fn recognises_production_names_and_finds_the_workspace() {
        for name in ["Prod", "MEDY Prd", "production-eu", "Live"] {
            assert!(looks_like_production(name), "{name}");
        }
        for name in ["Local", "Dev", "Staging", "product-catalog"] {
            assert!(!looks_like_production(name), "{name}");
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("api")).unwrap();
        init_workspace(&dir.path().join("api"), "Shop").unwrap();
        assert_eq!(find_workspace(dir.path()), Some(dir.path().join("api")));
    }
}
