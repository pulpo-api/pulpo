//! A flow from a HAR capture: what the browser (or an app behind a proxy) did, in order,
//! becomes requests of a new folder and a flow that runs them. Values a response gave and
//! a later request sent back (a token, an order id) become `{{variables}}` that the step
//! which produced them `save`s, so the flow works again with fresh data.

use crate::collection::{self, RequestEntry, Scripts};
use crate::examples::{self, Example};
use crate::flow::{self, Expect, Flow, Step};
use crate::http::{Header, HttpRequest};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// What [`flow_from_har`] made.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarFlow {
    pub flow: Flow,
    /// The new folder with the requests.
    pub folder_id: String,
    pub requests: usize,
    /// "{{orderId}} ← $.id of 3. POST /orders", one per chained value.
    pub links: Vec<String>,
    pub warnings: Vec<String>,
}

/// A captured call: (label, request, (status, content type, body) of its response).
type Recorded = (String, HttpRequest, Option<(u16, String, String)>);

/// A value a response gave, that later requests may send back.
struct Produced {
    value: String,
    step: usize,
    path: String,
    var: String,
}

fn text(value: Option<&Value>) -> String {
    value
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}

/// `orders` → `order`, `categories` → `category`.
fn singular(word: &str) -> String {
    if let Some(stem) = word.strip_suffix("ies") {
        format!("{stem}y")
    } else if word.ends_with("ss") {
        word.to_string()
    } else {
        word.strip_suffix('s').unwrap_or(word).to_string()
    }
}

/// `access_token` → `accessToken`, `order-id` → `orderId`.
fn camel(name: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in name.chars() {
        if c == '_' || c == '-' || c == ' ' || c == '.' {
            upper = !out.is_empty();
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else if out.is_empty() {
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn is_generic_id(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "id" | "_id" | "uuid" | "guid"
    )
}

/// The last path segment that is a word, not an id: `/api/v1/orders/77` → `orders`.
fn resource_of(url: &str) -> Option<String> {
    let path = reqwest::Url::parse(url).ok()?.path().to_string();
    path.split('/')
        .rev()
        .find(|s| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphabetic() || c == '-' || c == '_')
                && !matches!(*s, "api" | "v1" | "v2" | "v3")
        })
        .map(|s| camel(&singular(s)))
}

/// Whether a response value is worth chaining: ids, tokens, codes; not `true`, `2` or `"ok"`.
fn worth(key: &str, value: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let id_like = lower.ends_with("id") || lower.contains("token") || lower.contains("code");
    let numeric = value.chars().all(|c| c.is_ascii_digit());
    if numeric {
        value.len() >= 2 && (id_like || value.len() >= 5)
    } else {
        value.len() >= 8 || (id_like && value.len() >= 3)
    }
}

fn json_path(parent: &str, key: &str) -> String {
    let simple = key
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if simple {
        format!("{parent}.{key}")
    } else {
        format!("{parent}['{}']", key.replace('\'', "\\'"))
    }
}

/// Leaf values of a JSON response: (path, key, parent key, value as text).
fn leaves(
    value: &Value,
    path: &str,
    key: &str,
    parent: &str,
    out: &mut Vec<(String, String, String, String)>,
) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                leaves(v, &json_path(path, k), k, key, out);
            }
        }
        Value::Array(items) => {
            // The first items are enough: later ones rarely feed the next request.
            for (i, v) in items.iter().take(3).enumerate() {
                leaves(v, &format!("{path}[{i}]"), key, parent, out);
            }
        }
        Value::String(s) => out.push((path.into(), key.into(), parent.into(), s.clone())),
        Value::Number(n) => out.push((path.into(), key.into(), parent.into(), n.to_string())),
        _ => {}
    }
}

/// Replaces `value` by `{{var}}` where it stands alone (not inside a longer word or number).
fn replace_bounded(text: &str, value: &str, var: &str) -> Option<String> {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let mut out = String::with_capacity(text.len());
    let mut found = false;
    let mut rest = text;
    while let Some(at) = rest.find(value) {
        let before = rest[..at].chars().next_back();
        let after = rest[at + value.len()..].chars().next();
        out.push_str(&rest[..at]);
        if before.is_some_and(word) || after.is_some_and(word) {
            out.push_str(value);
        } else {
            out.push_str(&format!("{{{{{var}}}}}"));
            found = true;
        }
        rest = &rest[at + value.len()..];
    }
    out.push_str(rest);
    found.then_some(out)
}

/// Everything a request sends, to tell what the client already knew.
fn sent_text(request: &HttpRequest) -> String {
    let mut out = request.url.clone();
    for h in &request.headers {
        out.push('\n');
        out.push_str(&h.value);
    }
    if let Some(body) = &request.body {
        out.push('\n');
        out.push_str(body);
    }
    out
}

/// Reads a HAR and writes its API calls, in order, into a new folder `name` under
/// `parent_folder`, with their responses as examples, plus a flow `name` that runs them.
pub fn flow_from_har(
    root: &Path,
    har: &str,
    name: &str,
    parent_folder: &str,
) -> Result<HarFlow, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("the flow needs a name".into());
    }
    let value: Value = serde_json::from_str(har.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("not a HAR file: {e}"))?;
    let mut entries: Vec<&Value> = value
        .pointer("/log/entries")
        .and_then(|e| e.as_array())
        .ok_or("not a HAR file: no log.entries")?
        .iter()
        .collect();
    entries.sort_by_key(|e| text(e.get("startedDateTime")));

    let mut warnings = Vec::new();
    let mut cookies = false;
    let mut steps: Vec<Recorded> = Vec::new();
    let mut skipped = 0;
    for entry in entries {
        // API calls only: not pages, scripts, images, nor CORS preflights.
        if let Some(kind) = entry.get("_resourceType").and_then(|k| k.as_str()) {
            if !matches!(kind, "xhr" | "fetch") {
                skipped += 1;
                continue;
            }
        }
        if text(entry.pointer("/request/method")).eq_ignore_ascii_case("OPTIONS") {
            skipped += 1;
            continue;
        }
        let Some((at, request, _host)) =
            crate::import::har_entry(entry, &mut warnings, &mut cookies)
        else {
            continue;
        };
        let response = entry.get("response").map(|r| {
            let status = r.get("status").and_then(|s| s.as_u64()).unwrap_or(0) as u16;
            let content = r.get("content");
            let mime = text(content.and_then(|c| c.get("mimeType")));
            let body = if text(content.and_then(|c| c.get("encoding"))) == "base64" {
                String::new()
            } else {
                text(content.and_then(|c| c.get("text")))
            };
            (status, mime, body)
        });
        steps.push((format!("{}. {at}", steps.len() + 1), request, response));
    }
    if skipped > 0 {
        warnings.push(format!(
            "left out {skipped} entries that are not API calls (pages, assets, preflights)"
        ));
    }
    if cookies {
        warnings.push(
            "Cookie headers were left out: Pulpo's cookie jar sends them after the login step"
                .into(),
        );
    }
    if steps.is_empty() {
        return Err("the HAR has no API calls (fetch/XHR)".into());
    }

    // Chain: values a response gave that a later request sends back.
    let mut produced: Vec<Produced> = Vec::new();
    let mut saves: Vec<BTreeMap<String, String>> = vec![BTreeMap::new(); steps.len()];
    let mut links = Vec::new();
    let mut sent_so_far = String::new();
    let labels: Vec<String> = steps.iter().map(|s| s.0.clone()).collect();
    for (i, step) in steps.iter_mut().enumerate() {
        // Longest values first, so a token is not cut by an id inside it.
        produced.sort_by_key(|p| std::cmp::Reverse(p.value.len()));
        let request = &mut step.1;
        let original = sent_text(request);
        for p in &produced {
            let mut used = false;
            if let Some(url) = replace_bounded(&request.url, &p.value, &p.var) {
                request.url = url;
                used = true;
            }
            for h in request.headers.iter_mut() {
                if let Some(v) = replace_bounded(&h.value, &p.value, &p.var) {
                    h.value = v;
                    used = true;
                }
            }
            if let Some(body) = request
                .body
                .as_ref()
                .and_then(|b| replace_bounded(b, &p.value, &p.var))
            {
                request.body = Some(body);
                used = true;
            }
            if used && !saves[p.step].contains_key(&p.var) {
                saves[p.step].insert(p.var.clone(), p.path.clone());
                links.push(format!(
                    "{{{{{}}}}} ← {} of {}",
                    p.var, p.path, labels[p.step]
                ));
            }
        }
        sent_so_far.push_str(&original);
        sent_so_far.push('\n');
        // What this response gives (and the client did not already send).
        let Some((_, _, body)) = &step.2 else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<Value>(body) else {
            continue;
        };
        let mut found = Vec::new();
        leaves(&json, "$", "", "", &mut found);
        let resource = resource_of(&step.1.url);
        for (path, key, parent, value) in found {
            if !worth(&key, &value)
                || sent_so_far.contains(&value)
                || produced.iter().any(|p| p.value == value)
            {
                continue;
            }
            let mut var = if is_generic_id(&key) {
                let owner = if parent.is_empty() || parent.chars().all(|c| c.is_ascii_digit()) {
                    resource.clone().unwrap_or_else(|| "item".into())
                } else {
                    camel(&singular(&parent))
                };
                format!("{owner}Id")
            } else {
                camel(&key)
            };
            if var.is_empty() {
                continue;
            }
            // Same name, other value (two different ids): number them.
            if produced.iter().any(|p| p.var == var) {
                let mut n = 2;
                while produced.iter().any(|p| p.var == format!("{var}{n}")) {
                    n += 1;
                }
                var = format!("{var}{n}");
            }
            produced.push(Produced {
                value,
                step: i,
                path,
                var,
            });
        }
    }

    // Write the folder, the requests with their responses as examples, and the flow.
    let folder_id =
        collection::create_folder(root, parent_folder, name).map_err(|e| e.to_string())?;
    let mut flow_steps = Vec::new();
    for (i, (_, request, response)) in steps.iter().enumerate() {
        // Named after the chained URL: `3. GET /api/orders/{{orderId}}`, not the captured id.
        let path = request
            .url
            .split_once("://")
            .map_or(request.url.as_str(), |(_, rest)| rest);
        let path = path.find('/').map_or("/", |at| &path[at..]);
        let path = path.split('?').next().unwrap_or(path);
        let label = &format!("{}. {} {path}", i + 1, request.method);
        let created =
            collection::create_request(root, &folder_id, label).map_err(|e| e.to_string())?;
        collection::save_request(
            root,
            &RequestEntry {
                datasets: Vec::new(),
                id: created.id.clone(),
                name: label.clone(),
                protocol: crate::Protocol::Http,
                request: request.clone(),
                scripts: Scripts::default(),
            },
        )
        .map_err(|e| e.to_string())?;
        let mut step = Step::request(&created.id);
        if let Some((status, mime, body)) = response {
            if *status > 0 {
                let headers = if mime.is_empty() {
                    Vec::new()
                } else {
                    vec![Header::new("Content-Type", mime.clone())]
                };
                examples::save_example(
                    root,
                    &created.id,
                    &Example {
                        id: String::new(),
                        name: format!("{status} (captured)"),
                        status: *status,
                        headers,
                        body: body.clone(),
                    },
                )
                .map_err(|e| e.to_string())?;
            }
            if let Step::Request { save, expect, .. } = &mut step {
                *save = saves[i].clone();
                if *status > 0 {
                    *expect = Some(Expect {
                        status: Some(*status),
                    });
                }
            }
        }
        flow_steps.push(step);
    }
    let flow = flow::save_flow(
        root,
        &Flow {
            id: String::new(),
            version: 1,
            name: name.to_string(),
            description: format!("Recorded from a HAR capture ({} requests)", steps.len()),
            steps: flow_steps,
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(HarFlow {
        flow,
        folder_id,
        requests: steps.len(),
        links,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::{init_workspace, load_request};

    #[allow(clippy::too_many_arguments)]
    fn entry(
        at: &str,
        kind: &str,
        method: &str,
        url: &str,
        headers: Value,
        body: Option<&str>,
        status: u16,
        response: &str,
    ) -> Value {
        let mut e = serde_json::json!({
            "startedDateTime": at, "_resourceType": kind,
            "request": { "method": method, "url": url, "headers": headers },
            "response": { "status": status, "content": { "mimeType": "application/json", "text": response } }
        });
        if let Some(body) = body {
            e["request"]["postData"] =
                serde_json::json!({ "mimeType": "application/json", "text": body });
        }
        e
    }

    #[test]
    fn chains_the_values_a_capture_passed_along() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "Shop").unwrap();
        let json = serde_json::json!([]);
        let har = serde_json::json!({ "log": { "entries": [
            entry("2026-11-27T10:00:03Z", "fetch", "GET", "https://shop.example/api/users/4711",
                  serde_json::json!([{ "name": "Authorization", "value": "Bearer tok-abcdef123456" }]), None, 200,
                  r#"{"id": 4711, "email": "ana@example.com"}"#),
            entry("2026-11-27T10:00:01Z", "fetch", "POST", "https://shop.example/api/login",
                  serde_json::json!([{ "name": "Content-Type", "value": "application/json" }]),
                  Some(r#"{"email": "ana@example.com", "password": "x"}"#), 200,
                  r#"{"access_token": "tok-abcdef123456", "user": {"id": 4711, "email": "ana@example.com"}, "ok": true}"#),
            entry("2026-11-27T10:00:02Z", "image", "GET", "https://shop.example/logo.png", json.clone(), None, 200, ""),
            entry("2026-11-27T10:00:04Z", "fetch", "OPTIONS", "https://shop.example/api/orders", json.clone(), None, 204, ""),
            entry("2026-11-27T10:00:05Z", "fetch", "POST", "https://shop.example/api/orders",
                  serde_json::json!([{ "name": "Authorization", "value": "Bearer tok-abcdef123456" }, { "name": "Content-Type", "value": "application/json" }]),
                  Some(r#"{"userId": 4711, "qty": 2}"#), 201, r#"{"id": "ord-99812", "qty": 2}"#),
            entry("2026-11-27T10:00:06Z", "xhr", "GET", "https://shop.example/api/orders/ord-99812?expand=items",
                  json.clone(), None, 200, r#"{"id": "ord-99812"}"#),
        ] } });
        let made = flow_from_har(root, &har.to_string(), "Buy something", "").unwrap();
        assert_eq!(made.requests, 4, "{:?}", made.warnings);
        assert!(made.warnings.iter().any(|w| w.contains("left out 2")));

        let Step::Request {
            request,
            save,
            expect,
            ..
        } = &made.flow.steps[0]
        else {
            panic!()
        };
        assert!(
            request.ends_with("01-1-post-api-login.pulpo.yaml") || request.contains("login"),
            "{request}"
        );
        assert_eq!(
            save.get("accessToken").map(String::as_str),
            Some("$.access_token")
        );
        assert_eq!(save.get("userId").map(String::as_str), Some("$.user.id"));
        assert!(
            !save.contains_key("email"),
            "the client sent it first: not chained"
        );
        assert_eq!(expect.as_ref().unwrap().status, Some(200));

        let req = |i: usize| {
            let Step::Request { request, .. } = &made.flow.steps[i] else {
                panic!()
            };
            load_request(root, request).unwrap()
        };
        let me = req(1);
        assert_eq!(me.request.url, "https://shop.example/api/users/{{userId}}");
        assert_eq!(me.request.headers[0].value, "Bearer {{accessToken}}");
        let order = req(2);
        assert_eq!(
            order.request.body.as_deref(),
            Some(r#"{"userId": {{userId}}, "qty": 2}"#)
        );
        let Step::Request { save, expect, .. } = &made.flow.steps[2] else {
            panic!()
        };
        assert_eq!(save.get("orderId").map(String::as_str), Some("$.id"));
        assert_eq!(expect.as_ref().unwrap().status, Some(201));
        assert_eq!(
            req(3).request.url,
            "https://shop.example/api/orders/{{orderId}}?expand=items"
        );
        assert!(
            made.links
                .iter()
                .any(|l| l.starts_with("{{orderId}} ← $.id of 3. POST /api/orders")),
            "{:?}",
            made.links
        );

        // The captured responses are examples (the mock and chaining use them).
        let examples = crate::examples::list_examples(root, &req(2).id).unwrap();
        assert_eq!(examples[0].status, 201);
        assert!(flow::plan(root, &made.flow.id)
            .unwrap()
            .iter()
            .all(|n| n.problem.is_none()));
    }

    #[test]
    fn names_values_after_what_they_are() {
        assert_eq!(camel("access_token"), "accessToken");
        assert_eq!(singular("categories"), "category");
        assert_eq!(
            resource_of("https://x/api/v1/orders/77").as_deref(),
            Some("order")
        );
        assert!(!worth("ok", "true") && !worth("qty", "2") && worth("id", "77"));
        assert_eq!(
            replace_bounded("/a/4711/b/47110", "4711", "id").as_deref(),
            Some("/a/{{id}}/b/47110")
        );
    }
}
