//! Workspace plugins: `plugins/<id>/plugin.yaml` + `main.js`, kept in git with the
//! collection. A plugin adds template functions (`{{$uuid7}}`) and auths (`type: plugin`)
//! written in JavaScript, and runs in the same sandbox as the scripts: no disk, no
//! network unless its manifest asks for `network`, and time and memory limits.
//!
//! ```js
//! pulpo.templateFunction("uuid7", () => pulpo.uuid());
//! pulpo.auth("signature", (req, config) => {
//!   req.headers["X-Signature"] = pulpo.crypto.hmac("sha256", config.secret, req.body, "base64");
//! });
//! ```

use crate::http::{Header, HttpRequest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const PLUGINS_DIR: &str = "plugins";
const MANIFEST: &str = "plugin.yaml";
const MAIN: &str = "main.js";
const TIME_LIMIT: Duration = Duration::from_secs(3);
const MEMORY_LIMIT: usize = 32 * 1024 * 1024;

/// What a plugin is and gives.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    /// The folder name under `plugins/`.
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    /// `network` lets it call other APIs (`pulpo.http`).
    pub permissions: Vec<String>,
    /// Template functions, used as `{{$name}}`.
    pub functions: Vec<String>,
    /// Auths, chosen as `auth: { type: plugin, name }`.
    pub auths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Deserialize)]
struct Manifest {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    permissions: Vec<String>,
}

struct Plugin {
    info: PluginInfo,
    source: String,
}

fn load_one(dir: &Path) -> Option<Plugin> {
    let id = dir.file_name()?.to_string_lossy().into_owned();
    let manifest = std::fs::read_to_string(dir.join(MANIFEST)).ok()?;
    let mut info = PluginInfo {
        id: id.clone(),
        name: id,
        ..Default::default()
    };
    let source = match serde_norway::from_str::<Manifest>(&manifest) {
        Err(e) => {
            info.error = Some(format!("{MANIFEST}: {e}"));
            String::new()
        }
        Ok(m) => {
            info.name = m.name;
            info.description = m.description;
            info.version = m.version;
            info.permissions = m.permissions;
            match std::fs::read_to_string(dir.join(MAIN)) {
                Ok(source) => source,
                Err(e) => {
                    info.error = Some(format!("{MAIN}: {e}"));
                    String::new()
                }
            }
        }
    };
    Some(Plugin { info, source })
}

fn load_all(root: &Path) -> Vec<Plugin> {
    let Ok(entries) = std::fs::read_dir(root.join(PLUGINS_DIR)) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.iter().filter_map(|d| load_one(d)).collect()
}

/// The plugins of a workspace, with what each one gives (or why it does not load).
pub fn list(root: &Path) -> Vec<PluginInfo> {
    load_all(root)
        .into_iter()
        .map(|mut p| {
            if p.info.error.is_none() {
                match run(&p, &json!({ "call": "describe" })) {
                    Ok(found) => {
                        let names = |key: &str| -> Vec<String> {
                            found[key]
                                .as_array()
                                .map(|l| {
                                    l.iter()
                                        .filter_map(|v| v.as_str().map(str::to_string))
                                        .collect()
                                })
                                .unwrap_or_default()
                        };
                        p.info.functions = names("functions");
                        p.info.auths = names("auths");
                    }
                    Err(e) => p.info.error = Some(e),
                }
            }
            p.info
        })
        .collect()
}

const HARNESS: &str = r#"
var __fns = {}, __auths = {};
var pulpo = {
  templateFunction: function (name, fn) { __fns[name] = fn; },
  auth: function (name, fn) { __auths[name] = fn; },
  uuid: function () { return __pulpo_uuid(); },
  base64: function (text) { return __pulpo_base64(String(text)); },
  crypto: {
    hash: function (algorithm, text, encoding) {
      return __pulpo_digest(String(algorithm), "", String(text), encoding || "hex");
    },
    hmac: function (algorithm, key, text, encoding) {
      return __pulpo_digest("hmac-" + algorithm, String(key), String(text), encoding || "hex");
    }
  },
  http: function (request) {
    var out = JSON.parse(__pulpo_http(JSON.stringify(request)));
    if (!out.ok) throw new Error(out.error);
    return out.response;
  }
};
"#;

/// Runs a plugin's `main.js`, then one call: `describe`, a function or an auth.
fn run(plugin: &Plugin, call: &Value) -> Result<Value, String> {
    let label = &plugin.info.id;
    let runtime = rquickjs::Runtime::new().map_err(|e| format!("{label}: {e}"))?;
    runtime.set_memory_limit(MEMORY_LIMIT);
    let started = Instant::now();
    runtime.set_interrupt_handler(Some(Box::new(move || started.elapsed() > TIME_LIMIT)));
    let context = rquickjs::Context::full(&runtime).map_err(|e| format!("{label}: {e}"))?;
    let network = plugin.info.permissions.iter().any(|p| p == "network");
    let program = format!(
        "{HARNESS}\nvar __call = {};\n(function () {{\n{}\n}})();\n{DISPATCH}",
        call, plugin.source
    );
    context.with(|ctx| {
        let globals = ctx.globals();
        let err = |e: rquickjs::Error| format!("{label}: {e}");
        globals
            .set("__pulpo_uuid", rquickjs::Function::new(ctx.clone(), || uuid::Uuid::new_v4().to_string()).map_err(err)?)
            .map_err(err)?;
        globals
            .set(
                "__pulpo_base64",
                rquickjs::Function::new(ctx.clone(), |text: String| crate::import::base64(text.as_bytes())).map_err(err)?,
            )
            .map_err(err)?;
        let digest = rquickjs::Function::new(ctx.clone(), |algorithm: String, key: String, text: String, encoding: String| -> String {
            let hex = |s: &str| s.bytes().map(|b| format!("{b:02x}")).collect::<String>();
            match crate::script::crypto::digest(&algorithm, &hex(&key), &hex(&text)) {
                Ok(out) if encoding == "base64" => {
                    let bytes: Vec<u8> = (0..out.len())
                        .step_by(2)
                        .filter_map(|i| u8::from_str_radix(&out[i..i + 2], 16).ok())
                        .collect();
                    crate::import::base64(&bytes)
                }
                Ok(out) => out,
                Err(e) => format!("error: {e}"),
            }
        })
        .map_err(err)?;
        globals.set("__pulpo_digest", digest).map_err(err)?;
        let http = rquickjs::Function::new(ctx.clone(), move |request: String| -> String {
            if !network {
                return json!({ "ok": false, "error": "this plugin has no network permission (permissions: [network] in plugin.yaml)" }).to_string();
            }
            let answer: Value = serde_json::from_str(&crate::script::send_blocking(request, None)).unwrap_or(Value::Null);
            if answer["ok"] == true {
                json!({ "ok": true, "response": answer["response"] }).to_string()
            } else {
                answer.to_string()
            }
        })
        .map_err(err)?;
        globals.set("__pulpo_http", http).map_err(err)?;
        let out = ctx.eval::<String, _>(program.as_str()).map_err(|e| {
            if started.elapsed() > TIME_LIMIT {
                format!("{label}: stopped after {} s (infinite loop?)", TIME_LIMIT.as_secs())
            } else {
                match ctx.catch().as_exception() {
                    Some(ex) => format!("{label}: {}", ex.message().unwrap_or_default()),
                    None => format!("{label}: {e}"),
                }
            }
        })?;
        serde_json::from_str(&out).map_err(|e| format!("{label}: bad result: {e}"))
    })
}

const DISPATCH: &str = r#"
(function () {
  if (__call.call === "describe") {
    return JSON.stringify({ functions: Object.keys(__fns), auths: Object.keys(__auths) });
  }
  if (__call.call === "function") {
    var fn = __fns[__call.name];
    if (!fn) throw new Error("no template function " + __call.name);
    var value = fn(__call.context);
    return JSON.stringify({ value: value === undefined || value === null ? "" : String(value) });
  }
  var auth = __auths[__call.name];
  if (!auth) throw new Error("no auth " + __call.name);
  var request = __call.request;
  var changed = auth(request, __call.config || {});
  return JSON.stringify({ request: changed || request });
})();
"#;

fn find<'a>(plugins: &'a [Plugin], what: &str, name: &str) -> Result<&'a Plugin, String> {
    let has = |p: &&Plugin| {
        // A plugin's names are only known by running it: describe each one once.
        run(p, &json!({ "call": "describe" }))
            .ok()
            .and_then(|d| d[what].as_array().cloned())
            .is_some_and(|l| l.iter().any(|v| v == name))
    };
    plugins
        .iter()
        .filter(|p| p.info.error.is_none())
        .find(has)
        .ok_or_else(|| {
            let kind = if what == "auths" {
                "auth"
            } else {
                "template function"
            };
            format!("no plugin gives the {kind} {name} (see the plugins/ folder)")
        })
}

/// Values for the `{{$name}}` placeholders of `texts` that plugins give (built-in
/// dynamic variables and names already in `vars` are left alone), as `$name` → value.
pub fn template_values(
    root: &Path,
    texts: &[&str],
    vars: &HashMap<String, String>,
) -> Result<HashMap<String, String>, String> {
    let mut wanted: Vec<String> = Vec::new();
    for text in texts {
        let mut rest = *text;
        while let Some(start) = rest.find("{{$") {
            let after = &rest[start + 3..];
            let Some(end) = after.find("}}") else { break };
            let name = after[..end].trim();
            let key = format!("${name}");
            if !name.is_empty()
                && !crate::variables::DYNAMIC.contains(&key.as_str())
                && !vars.contains_key(&key)
                && !wanted.contains(&key)
            {
                wanted.push(key);
            }
            rest = &after[end + 2..];
        }
    }
    if wanted.is_empty() {
        return Ok(HashMap::new());
    }
    let plugins = load_all(root);
    let mut out = HashMap::new();
    for key in wanted {
        let name = &key[1..];
        let Ok(plugin) = find(&plugins, "functions", name) else {
            // Not a plugin's: it stays as written and shows up as missing.
            continue;
        };
        let answer = run(
            plugin,
            &json!({ "call": "function", "name": name, "context": { "variables": vars } }),
        )?;
        out.insert(
            key,
            answer["value"].as_str().unwrap_or_default().to_string(),
        );
    }
    Ok(out)
}

/// Runs a plugin auth over a resolved request: it may change the URL, headers and body.
pub fn apply_auth(
    root: &Path,
    request: &mut HttpRequest,
    name: &str,
    config: &BTreeMap<String, String>,
) -> Result<(), String> {
    let plugins = load_all(root);
    let plugin = find(&plugins, "auths", name)?;
    let headers: serde_json::Map<String, Value> = request
        .headers
        .iter()
        .filter(|h| h.enabled)
        .map(|h| (h.name.clone(), Value::String(h.value.clone())))
        .collect();
    let input = json!({
        "call": "auth", "name": name, "config": config,
        "request": {
            "method": request.method.to_string(),
            "url": request.url,
            "headers": headers,
            "body": request.body.clone().unwrap_or_default(),
        }
    });
    let answer = run(plugin, &input)?;
    let changed = &answer["request"];
    if let Some(url) = changed["url"].as_str() {
        request.url = url.to_string();
    }
    if let Some(body) = changed["body"].as_str() {
        if request.body.is_some() || !body.is_empty() {
            request.body = Some(body.to_string());
        }
    }
    if let Some(map) = changed["headers"].as_object() {
        // Headers the plugin removed go; new or changed ones replace by name.
        request
            .headers
            .retain(|h| !h.enabled || map.keys().any(|k| k.eq_ignore_ascii_case(&h.name)));
        for (name, value) in map {
            let value = match value {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            match request
                .headers
                .iter_mut()
                .find(|h| h.enabled && h.name.eq_ignore_ascii_case(name))
            {
                Some(h) => h.value = value,
                None => request.headers.push(Header::new(name, value)),
            }
        }
    }
    Ok(())
}

/// Creates `plugins/<id>/` with a small example to start from.
pub fn create(root: &Path, name: &str) -> Result<String, String> {
    let id = crate::collection::slugify(name);
    if id.is_empty() {
        return Err("the plugin needs a name".into());
    }
    let dir = root.join(PLUGINS_DIR).join(&id);
    if dir.exists() {
        return Err(format!("plugins/{id} already exists"));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let manifest = format!(
        "name: {}\ndescription: \"What it adds\"\nversion: \"0.1.0\"\n# permissions: [network]   # only if it calls other APIs\n",
        crate::collection::quote(name)
    );
    let main = r#"// Template function: use it as {{$requestId}} in a URL, header or body.
pulpo.templateFunction("requestId", function (context) {
  return pulpo.uuid();
});

// Auth: choose "Plugin" in a request's Auth tab and pick this name.
// `config` holds the values you set there (they may use {{variables}}).
pulpo.auth("signature", function (req, config) {
  var stamp = String(Math.floor(Date.now() / 1000));
  var signature = pulpo.crypto.hmac("sha256", config.secret || "", req.method + "\n" + req.url + "\n" + stamp + "\n" + req.body, "base64");
  req.headers["X-Timestamp"] = stamp;
  req.headers["X-Signature"] = signature;
});
"#;
    std::fs::write(dir.join(MANIFEST), manifest).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(MAIN), main).map_err(|e| e.to_string())?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HttpMethod;

    fn plugin(root: &Path, id: &str, manifest: &str, main: &str) {
        let dir = root.join(PLUGINS_DIR).join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(MANIFEST), manifest).unwrap();
        std::fs::write(dir.join(MAIN), main).unwrap();
    }

    #[test]
    fn lists_runs_functions_and_signs_requests() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(list(root).is_empty());
        plugin(
            root,
            "sign",
            "name: Firma\npermissions: []\n",
            r#"
            pulpo.templateFunction("upper", function (ctx) { return String(ctx.variables.who).toUpperCase(); });
            pulpo.auth("hmac", function (req, config) {
              req.headers["X-Sig"] = pulpo.crypto.hmac("sha256", config.secret, req.body);
              req.headers["X-B64"] = pulpo.crypto.hash("sha256", "abc", "base64");
              delete req.headers["X-Drop"];
              req.url = req.url + "?signed=1";
            });"#,
        );
        plugin(root, "broken", "name: Rota\n", "this is not javascript (");
        plugin(
            root,
            "loop",
            "name: Bucle\n",
            "pulpo.templateFunction('slow', function () { while (true) {} });",
        );
        plugin(root, "net", "name: Red\n", "pulpo.templateFunction('fetchit', function () { return pulpo.http({ method: 'GET', url: 'http://127.0.0.1:9/' }).status; });");

        let found = list(root);
        let sign = found.iter().find(|p| p.id == "sign").unwrap();
        assert_eq!(sign.name, "Firma");
        assert_eq!(sign.functions, ["upper"]);
        assert_eq!(sign.auths, ["hmac"]);
        assert!(found
            .iter()
            .find(|p| p.id == "broken")
            .unwrap()
            .error
            .is_some());

        let vars: HashMap<String, String> = [("who".to_string(), "ana".to_string())].into();
        let values = template_values(
            root,
            &["{{base}}/x/{{$upper}}", "{{$guid}} {{$nobody}}"],
            &vars,
        )
        .unwrap();
        assert_eq!(values.get("$upper").map(String::as_str), Some("ANA"));
        assert!(!values.contains_key("$guid") && !values.contains_key("$nobody"));

        let slow = template_values(root, &["{{$slow}}"], &vars).unwrap_err();
        assert!(slow.contains("stopped after"), "{slow}");
        let net = template_values(root, &["{{$fetchit}}"], &vars).unwrap_err();
        assert!(net.contains("no network permission"), "{net}");

        let mut request = HttpRequest::new(HttpMethod::Post, "https://api.example.com/orders");
        request.body = Some("{\"a\":1}".into());
        request.headers.push(Header::new("X-Drop", "1"));
        request
            .headers
            .push(Header::new("Content-Type", "application/json"));
        let config: BTreeMap<String, String> = [("secret".to_string(), "key".to_string())].into();
        apply_auth(root, &mut request, "hmac", &config).unwrap();
        let header = |n: &str| {
            request
                .headers
                .iter()
                .find(|h| h.name == n)
                .map(|h| h.value.clone())
        };
        assert_eq!(
            header("X-Sig").as_deref(),
            Some(
                crate::script::crypto::digest("hmac-sha256", "6b6579", "7b2261223a317d")
                    .unwrap()
                    .as_str()
            )
        );
        assert_eq!(
            header("X-B64").as_deref(),
            Some("ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=")
        );
        assert!(header("X-Drop").is_none() && header("Content-Type").is_some());
        assert_eq!(request.url, "https://api.example.com/orders?signed=1");
        assert!(apply_auth(root, &mut request, "nope", &config)
            .unwrap_err()
            .contains("no plugin gives the auth nope"));
    }

    /// Answers with the request line and its headers, lowercased.
    async fn echo() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = vec![0u8; 16384];
                let n = socket.read(&mut buffer).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buffer[..n]).to_lowercase();
                let reply = json!({ "head": head.split("\r\n\r\n").next().unwrap_or_default() })
                    .to_string();
                let answer = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            }
        });
        format!("http://{address}")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_send_uses_the_plugins_function_and_auth() {
        use crate::collection::{init_workspace, RequestEntry, Scripts};
        use crate::run::{run_entry_with, RunOptions};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "Shop").unwrap();
        plugin(
            root,
            "sign",
            "name: Firma\n",
            r#"
            pulpo.templateFunction("who", function () { return "ana"; });
            pulpo.auth("sign", function (req, config) { req.headers["X-Signed"] = "by-" + config.secret; });"#,
        );
        let mut request = HttpRequest::new(HttpMethod::Get, "{{base}}/users/{{$who}}");
        request.auth = Some(crate::http::Auth::Plugin {
            name: "sign".into(),
            config: [("secret".to_string(), "{{secret}}".to_string())].into(),
        });
        let entry = RequestEntry {
            id: "01-me.pulpo.yaml".into(),
            name: "Me".into(),
            protocol: crate::Protocol::Http,
            request,
            scripts: Scripts::default(),
            datasets: Vec::new(),
        };
        let options = RunOptions {
            data: [
                ("base".to_string(), echo().await),
                ("secret".to_string(), "s3".to_string()),
            ]
            .into(),
            ..Default::default()
        };
        let report = run_entry_with(
            root,
            &entry,
            None,
            &crate::environment::MemoryStore::default(),
            &options,
        )
        .await;
        assert!(report.error.is_none(), "{:?}", report.error);
        let head = serde_json::from_str::<Value>(&report.response.unwrap().body).unwrap()["head"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(head.starts_with("get /users/ana "), "{head}");
        assert!(head.contains("x-signed: by-s3"), "{head}");
        assert!(report
            .logs
            .iter()
            .any(|l| l.contains("Plugin auth sign applied")));

        // The auth survives the request file.
        crate::collection::save_request(root, &entry).unwrap();
        let text = std::fs::read_to_string(root.join("01-me.pulpo.yaml")).unwrap();
        assert!(
            text.contains("type: \"plugin\"") && text.contains("\"secret\": \"{{secret}}\""),
            "{text}"
        );
        let loaded = crate::collection::load_request(root, "01-me.pulpo.yaml").unwrap();
        assert_eq!(loaded.request.auth, entry.request.auth);
    }

    #[test]
    fn creates_a_plugin_to_start_from() {
        let dir = tempfile::tempdir().unwrap();
        let id = create(dir.path(), "Mi firma").unwrap();
        assert_eq!(id, "mi-firma");
        let found = list(dir.path());
        assert_eq!(found[0].functions, ["requestId"]);
        assert_eq!(found[0].auths, ["signature"]);
        assert!(create(dir.path(), "Mi firma").is_err());
    }
}
