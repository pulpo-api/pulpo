//! The chat inside the app, with the user's own AI: any provider that speaks the
//! OpenAI-compatible chat API (OpenAI, Gemini, Mistral, DeepSeek, OpenRouter, Groq…
//! and local models with Ollama or LM Studio) or Anthropic's Messages API. Pulpo pays
//! for nothing: the user brings the key (kept in the OS keychain) or a local model.
//!
//! The AI works with the same tools as `pulpo mcp`; the app runs the loop, asks the
//! person before anything that changes files or calls an API, and masks secrets.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

/// Which wire format the provider speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    /// `POST {base}/chat/completions`, the format most providers and local models share.
    Openai,
    /// `POST {base}/v1/messages`.
    Anthropic,
    /// Ollama's own `POST {base}/api/chat`: unlike its OpenAI-compatible endpoint, it takes
    /// a context size, and the tools alone need more than its default.
    Ollama,
}

/// Context Pulpo asks Ollama for: the tools take about 3,500 tokens before any chat.
const OLLAMA_CONTEXT: u32 = 16_384;

/// The AI the person chose: where it is and which model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub kind: ProviderKind,
    pub base_url: String,
    pub model: String,
    /// The named connection whose key this is; without one, the key is shared by every
    /// connection to the same address (how keys were kept before connections).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
}

impl Provider {
    /// Where its key lives in the keychain (one per provider address).
    pub fn key_name(&self) -> String {
        if let Some(id) = self.key_id.as_deref().filter(|id| !id.trim().is_empty()) {
            return format!("ai-key:conn:{}", id.trim());
        }
        let kind = match self.kind {
            ProviderKind::Openai => "openai",
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::Ollama => "ollama",
        };
        format!(
            "ai-key:{kind}:{}",
            self.base_url.trim().trim_end_matches('/')
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// One message of the conversation, the same for every provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    /// `user`, `assistant` or `tool`.
    pub role: String,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// For `tool`: the call it answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
    /// The provider's own form of an assistant turn (Anthropic content blocks), sent
    /// back unchanged on the next request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<Value>,
}

/// What the AI is told about Pulpo; the app adds what is on screen.
pub const SYSTEM: &str = "You are the assistant inside Pulpo, an API client whose collections are \
files in the person's repository. Help them understand responses and errors, write tests \
(pm.test / pm.expect, Postman style) and create or fix requests and flows. Use the tools: \
app_state, app_response and app_flow_run show what the person sees in the app (the request on \
screen, unsaved edits, the last responses, the last flow run): use them when they say \"this \
request\", \"this error\" or \"the flow I just ran\". list_requests and get_request read the \
collection. Tools that change files or call an API ask the person first; if they decline, do not \
insist. Write hosts, tokens and passwords as {{variables}}; secret values are hidden from you as \
••••. Never set confirmProduction unless the person asked to call production. Answer in the \
person's language, briefly, and say what you changed.";

/// Anthropic models that take the server-side fallback on a refusal.
const WITH_FALLBACKS: [&str; 5] = [
    "claude-fable-5-2",
    "claude-fable-5-1",
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-sonnet-5-5",
];

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|e| e.to_string())
}

/// The provider's error, short enough to show.
async fn failure(response: reqwest::Response) -> String {
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.get("error"))
                .and_then(|e| e.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| text.chars().take(400).collect());
    format!("the AI answered {status}: {detail}")
}

fn openai_body(
    provider: &Provider,
    system: &str,
    messages: &[ChatMessage],
    tools: &Value,
) -> Value {
    let mut wire = vec![json!({ "role": "system", "content": system })];
    for m in messages {
        wire.push(match m.role.as_str() {
            "assistant" => {
                let mut msg = json!({ "role": "assistant", "content": m.content });
                if !m.tool_calls.is_empty() {
                    msg["tool_calls"] = m
                        .tool_calls
                        .iter()
                        .map(|c| {
                            json!({ "id": c.id, "type": "function",
                                    "function": { "name": c.name, "arguments": c.arguments.to_string() } })
                        })
                        .collect();
                }
                msg
            }
            "tool" => json!({
                "role": "tool",
                "tool_call_id": m.tool_call_id.clone().unwrap_or_default(),
                "content": m.content,
            }),
            _ => json!({ "role": "user", "content": m.content }),
        });
    }
    let tools: Vec<Value> = tools
        .as_array()
        .map(|list| {
            list.iter()
                .map(|t| {
                    json!({ "type": "function", "function": {
                        "name": t["name"], "description": t["description"], "parameters": t["inputSchema"] } })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({ "model": provider.model, "messages": wire, "tools": tools })
}

fn openai_reply(body: &Value) -> Result<ChatMessage, String> {
    let message = body
        .pointer("/choices/0/message")
        .ok_or("the AI sent no message")?;
    let tool_calls = message
        .get("tool_calls")
        .and_then(|c| c.as_array())
        .map(|list| {
            list.iter()
                .enumerate()
                .map(|(i, c)| {
                    let arguments = c.pointer("/function/arguments");
                    ToolCall {
                        id: c
                            .get("id")
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("call_{i}")),
                        name: c
                            .pointer("/function/name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        // Usually a JSON string; some local servers send the object.
                        arguments: match arguments {
                            Some(Value::String(s)) => {
                                serde_json::from_str(s).unwrap_or_else(|_| json!({}))
                            }
                            Some(v @ Value::Object(_)) => v.clone(),
                            _ => json!({}),
                        },
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let mut content = message
        .get("content")
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    if body
        .pointer("/choices/0/finish_reason")
        .and_then(|r| r.as_str())
        == Some("length")
    {
        content.push_str(if content.trim().is_empty() {
            "(The model ran out of room before answering: its context window is too small for Pulpo's tools. With Ollama, choose the Ollama preset, which asks for a bigger one.)"
        } else {
            "\n\n(The answer was cut: it reached the model's length limit.)"
        });
    }
    Ok(ChatMessage {
        role: "assistant".into(),
        content,
        tool_calls,
        ..Default::default()
    })
}

fn anthropic_body(
    provider: &Provider,
    system: &str,
    messages: &[ChatMessage],
    tools: &Value,
) -> Value {
    let mut wire: Vec<Value> = Vec::new();
    // Consecutive user-side turns (tool results, then a new question) go in one message.
    let push_user = |wire: &mut Vec<Value>, blocks: Vec<Value>| {
        if let Some(last) = wire.last_mut() {
            if last["role"] == "user" {
                if let Some(list) = last["content"].as_array_mut() {
                    list.extend(blocks);
                    return;
                }
            }
        }
        wire.push(json!({ "role": "user", "content": blocks }));
    };
    for m in messages {
        match m.role.as_str() {
            "assistant" => {
                let content = m.raw.clone().unwrap_or_else(|| {
                    let mut blocks = Vec::new();
                    if !m.content.is_empty() {
                        blocks.push(json!({ "type": "text", "text": m.content }));
                    }
                    for c in &m.tool_calls {
                        blocks.push(json!({ "type": "tool_use", "id": c.id, "name": c.name, "input": c.arguments }));
                    }
                    Value::Array(blocks)
                });
                wire.push(json!({ "role": "assistant", "content": content }));
            }
            "tool" => push_user(
                &mut wire,
                vec![json!({
                    "type": "tool_result",
                    "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
                    "content": m.content,
                    "is_error": m.is_error,
                })],
            ),
            _ => push_user(
                &mut wire,
                vec![json!({ "type": "text", "text": m.content })],
            ),
        }
    }
    let tools: Vec<Value> = tools
        .as_array()
        .map(|list| {
            list.iter()
                .map(|t| json!({ "name": t["name"], "description": t["description"], "input_schema": t["inputSchema"] }))
                .collect()
        })
        .unwrap_or_default();
    let mut body = json!({
        "model": provider.model,
        "max_tokens": 16000,
        "system": system,
        "messages": wire,
        "tools": tools,
    });
    if WITH_FALLBACKS.contains(&provider.model.as_str()) {
        body["fallbacks"] = json!("default");
    }
    body
}

fn anthropic_reply(body: &Value) -> Result<ChatMessage, String> {
    let blocks = body
        .get("content")
        .and_then(|c| c.as_array())
        .ok_or("the AI sent no content")?;
    let mut text = Vec::new();
    let mut tool_calls = Vec::new();
    for block in blocks {
        match block.get("type").and_then(|t| t.as_str()) {
            Some("text") => text.push(block["text"].as_str().unwrap_or("").to_string()),
            Some("tool_use") => tool_calls.push(ToolCall {
                id: block["id"].as_str().unwrap_or("").to_string(),
                name: block["name"].as_str().unwrap_or("").to_string(),
                arguments: block.get("input").cloned().unwrap_or_else(|| json!({})),
            }),
            _ => {}
        }
    }
    let mut content = text.join("\n\n");
    match body.get("stop_reason").and_then(|s| s.as_str()) {
        Some("refusal") => {
            let why = body
                .pointer("/stop_details/explanation")
                .and_then(|e| e.as_str())
                .unwrap_or("");
            content.push_str(&format!("\n\n(The model declined to answer. {why})"));
        }
        Some("max_tokens") => {
            content.push_str("\n\n(The answer was cut: it reached the length limit.)")
        }
        _ => {}
    }
    Ok(ChatMessage {
        role: "assistant".into(),
        content: content.trim().to_string(),
        tool_calls,
        raw: Some(Value::Array(blocks.clone())),
        ..Default::default()
    })
}

fn ollama_body(
    provider: &Provider,
    system: &str,
    messages: &[ChatMessage],
    tools: &Value,
) -> Value {
    let mut wire = vec![json!({ "role": "system", "content": system })];
    // Ollama's tool results name the tool, not a call id.
    let mut names = std::collections::HashMap::new();
    for m in messages {
        wire.push(match m.role.as_str() {
            "assistant" => {
                let mut msg = json!({ "role": "assistant", "content": m.content });
                if !m.tool_calls.is_empty() {
                    for c in &m.tool_calls {
                        names.insert(c.id.clone(), c.name.clone());
                    }
                    msg["tool_calls"] = m
                        .tool_calls
                        .iter()
                        .map(|c| json!({ "function": { "name": c.name, "arguments": c.arguments } }))
                        .collect();
                }
                msg
            }
            "tool" => {
                let id = m.tool_call_id.clone().unwrap_or_default();
                json!({ "role": "tool", "content": m.content, "tool_name": names.get(&id).cloned().unwrap_or_default() })
            }
            _ => json!({ "role": "user", "content": m.content }),
        });
    }
    let tools: Vec<Value> = tools
        .as_array()
        .map(|list| {
            list.iter()
                .map(|t| {
                    json!({ "type": "function", "function": {
                        "name": t["name"], "description": t["description"], "parameters": t["inputSchema"] } })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({
        "model": provider.model,
        "messages": wire,
        "tools": tools,
        "stream": false,
        "options": { "num_ctx": OLLAMA_CONTEXT },
    })
}

fn ollama_reply(body: &Value) -> Result<ChatMessage, String> {
    let message = body.get("message").ok_or("Ollama sent no message")?;
    let tool_calls = message
        .get("tool_calls")
        .and_then(|c| c.as_array())
        .map(|list| {
            list.iter()
                .enumerate()
                .map(|(i, c)| ToolCall {
                    id: c
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("call_{i}")),
                    name: c
                        .pointer("/function/name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    arguments: match c.pointer("/function/arguments") {
                        Some(Value::String(s)) => {
                            serde_json::from_str(s).unwrap_or_else(|_| json!({}))
                        }
                        Some(v @ Value::Object(_)) => v.clone(),
                        _ => json!({}),
                    },
                })
                .collect()
        })
        .unwrap_or_default();
    let mut content = message
        .get("content")
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if body.get("done_reason").and_then(|r| r.as_str()) == Some("length") {
        content.push_str("\n\n(The answer was cut: the model reached its length limit.)");
    }
    Ok(ChatMessage {
        role: "assistant".into(),
        content,
        tool_calls,
        ..Default::default()
    })
}

/// One turn of the AI: its answer, which may ask for tool calls.
pub async fn complete(
    provider: &Provider,
    key: Option<&str>,
    system: &str,
    messages: &[ChatMessage],
    tools: &Value,
) -> Result<ChatMessage, String> {
    if provider.model.trim().is_empty() {
        return Err("choose a model first".into());
    }
    let base = provider.base_url.trim().trim_end_matches('/');
    let client = client()?;
    let key = key.map(str::trim).filter(|k| !k.is_empty());
    match provider.kind {
        ProviderKind::Ollama => {
            // An address copied from the OpenAI-compatible setup (`…/v1`) works too.
            let base = base.trim_end_matches("/v1");
            let mut request = client
                .post(format!("{base}/api/chat"))
                .header("content-type", "application/json")
                .body(ollama_body(provider, system, messages, tools).to_string());
            if let Some(key) = key {
                request = request.bearer_auth(key);
            }
            let response = request.send().await.map_err(|e| {
                format!("could not reach Ollama at {base}: {e}. Is it running (ollama serve)?")
            })?;
            if !response.status().is_success() {
                return Err(failure(response).await);
            }
            let body: Value =
                serde_json::from_str(&response.text().await.map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            ollama_reply(&body)
        }
        ProviderKind::Openai => {
            let mut request = client
                .post(format!("{base}/chat/completions"))
                .header("content-type", "application/json")
                .body(openai_body(provider, system, messages, tools).to_string());
            if let Some(key) = key {
                request = request.bearer_auth(key);
            }
            let response = request
                .send()
                .await
                .map_err(|e| format!("could not reach the AI at {base}: {e}"))?;
            if !response.status().is_success() {
                return Err(failure(response).await);
            }
            let body: Value =
                serde_json::from_str(&response.text().await.map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            openai_reply(&body)
        }
        ProviderKind::Anthropic => {
            let key = key.ok_or("add your Anthropic API key first")?;
            let mut request = client
                .post(format!("{base}/v1/messages"))
                .header("content-type", "application/json")
                .header("x-api-key", key)
                .header("anthropic-version", "2026-10-21");
            if WITH_FALLBACKS.contains(&provider.model.as_str()) {
                request = request.header("anthropic-beta", "server-side-fallback-2026-07-01");
            }
            let response = request
                .body(anthropic_body(provider, system, messages, tools).to_string())
                .send()
                .await
                .map_err(|e| format!("could not reach the AI at {base}: {e}"))?;
            if !response.status().is_success() {
                return Err(failure(response).await);
            }
            let body: Value =
                serde_json::from_str(&response.text().await.map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            anthropic_reply(&body)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Incoming;
    use hyper::{Request, Response};
    use std::convert::Infallible;
    use std::sync::{Arc, Mutex};

    /// A fake AI: answers with the canned bodies in order and keeps what it was sent.
    async fn fake_ai(answers: Vec<Value>) -> (String, Arc<Mutex<Vec<(String, Value, String)>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (log, answers) = (seen.clone(), Arc::new(Mutex::new(answers)));
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let (log, answers) = (log.clone(), answers.clone());
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                        let (log, answers) = (log.clone(), answers.clone());
                        async move {
                            let path = req.uri().path().to_string();
                            let key = req
                                .headers()
                                .get("x-api-key")
                                .or_else(|| req.headers().get("authorization"))
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_string();
                            let body = req.into_body().collect().await.unwrap().to_bytes();
                            let body: Value = serde_json::from_slice(&body).unwrap();
                            log.lock().unwrap().push((path, body, key));
                            let next = answers.lock().unwrap().remove(0);
                            Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(
                                next.to_string(),
                            ))))
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        (url, seen)
    }

    fn tools() -> Value {
        json!([{ "name": "get_request", "description": "Read one request",
                 "inputSchema": { "type": "object", "properties": { "id": { "type": "string" } } } }])
    }

    #[tokio::test]
    async fn speaks_the_openai_compatible_format_with_tools() {
        let (url, seen) = fake_ai(vec![
            json!({ "choices": [{ "message": { "role": "assistant", "content": null, "tool_calls": [
                { "id": "c1", "type": "function", "function": { "name": "get_request", "arguments": "{\"id\":\"01-a\"}" } }
            ] }, "finish_reason": "tool_calls" }] }),
            json!({ "choices": [{ "message": { "role": "assistant", "content": "It sends GET /a." }, "finish_reason": "stop" }] }),
        ])
        .await;
        let provider = Provider {
            kind: ProviderKind::Openai,
            base_url: format!("{url}/v1/"),
            model: "llama3".into(),
            key_id: None,
        };
        let mut history = vec![ChatMessage {
            role: "user".into(),
            content: "what does 01-a do?".into(),
            ..Default::default()
        }];

        let first = complete(&provider, None, "sys", &history, &tools())
            .await
            .unwrap();
        assert_eq!(first.tool_calls[0].name, "get_request");
        assert_eq!(first.tool_calls[0].arguments["id"], "01-a");
        history.push(first);
        history.push(ChatMessage {
            role: "tool".into(),
            content: "GET /a".into(),
            tool_call_id: Some("c1".into()),
            ..Default::default()
        });
        let second = complete(&provider, Some("sk-1"), "sys", &history, &tools())
            .await
            .unwrap();
        assert_eq!(second.content, "It sends GET /a.");

        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].0, "/v1/chat/completions");
        assert_eq!(seen[0].1["messages"][0]["role"], "system");
        assert_eq!(seen[0].1["tools"][0]["function"]["name"], "get_request");
        assert_eq!(seen[0].2, "", "no key, no header (local models)");
        let sent = &seen[1].1["messages"];
        assert_eq!(
            sent[2]["tool_calls"][0]["function"]["arguments"],
            "{\"id\":\"01-a\"}"
        );
        assert_eq!(sent[3]["role"], "tool");
        assert_eq!(sent[3]["tool_call_id"], "c1");
        assert_eq!(seen[1].2, "Bearer sk-1");
    }

    #[tokio::test]
    async fn speaks_the_anthropic_format_and_sends_its_turns_back_unchanged() {
        let (url, seen) = fake_ai(vec![
            json!({ "stop_reason": "tool_use", "content": [
                { "type": "thinking", "thinking": "", "signature": "sig" },
                { "type": "text", "text": "Let me look." },
                { "type": "tool_use", "id": "t1", "name": "get_request", "input": { "id": "01-a" } }
            ] }),
            json!({ "stop_reason": "end_turn", "content": [{ "type": "text", "text": "Done." }] }),
        ])
        .await;
        let provider = Provider {
            kind: ProviderKind::Anthropic,
            base_url: url,
            model: "claude-opus-5-5".into(),
            key_id: None,
        };
        let none = complete(&provider, None, "sys", &[], &tools())
            .await
            .unwrap_err();
        assert!(none.contains("API key"));

        let mut history = vec![ChatMessage {
            role: "user".into(),
            content: "hi".into(),
            ..Default::default()
        }];
        let first = complete(&provider, Some("k-1"), "sys", &history, &tools())
            .await
            .unwrap();
        assert_eq!(first.content, "Let me look.");
        assert_eq!(first.tool_calls[0].id, "t1");
        history.push(first);
        history.push(ChatMessage {
            role: "tool".into(),
            content: "nope".into(),
            tool_call_id: Some("t1".into()),
            is_error: true,
            ..Default::default()
        });
        history.push(ChatMessage {
            role: "user".into(),
            content: "and now?".into(),
            ..Default::default()
        });
        complete(&provider, Some("k-1"), "sys", &history, &tools())
            .await
            .unwrap();

        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].0, "/v1/messages");
        assert_eq!(seen[0].2, "k-1");
        assert_eq!(seen[0].1["system"], "sys");
        assert_eq!(seen[0].1["fallbacks"], "default");
        assert_eq!(seen[0].1["tools"][0]["input_schema"]["type"], "object");
        let sent = seen[1].1["messages"].as_array().unwrap();
        assert_eq!(
            sent.len(),
            3,
            "the tool result and the new question share one user turn"
        );
        assert_eq!(sent[1]["content"][0]["type"], "thinking", "kept as it came");
        assert_eq!(sent[2]["content"][0]["type"], "tool_result");
        assert_eq!(sent[2]["content"][0]["is_error"], true);
        assert_eq!(sent[2]["content"][1]["text"], "and now?");
    }

    #[tokio::test]
    async fn speaks_ollamas_own_format_with_a_bigger_context() {
        let (url, seen) = fake_ai(vec![
            json!({ "message": { "role": "assistant", "content": "", "tool_calls": [
                { "function": { "name": "get_request", "arguments": { "id": "01-a" } } }
            ] }, "done": true, "done_reason": "stop" }),
            json!({ "message": { "role": "assistant", "content": "It logs in.", "thinking": "..." }, "done": true, "done_reason": "stop" }),
        ])
        .await;
        // The address of the OpenAI-compatible setup works too.
        let provider = Provider {
            kind: ProviderKind::Ollama,
            base_url: format!("{url}/v1"),
            model: "qwen3.5:4b".into(),
            key_id: None,
        };
        let mut history = vec![ChatMessage {
            role: "user".into(),
            content: "what does 01-a do?".into(),
            ..Default::default()
        }];
        let first = complete(&provider, None, "sys", &history, &tools())
            .await
            .unwrap();
        assert_eq!(first.tool_calls[0].name, "get_request");
        assert_eq!(first.tool_calls[0].arguments["id"], "01-a");
        let id = first.tool_calls[0].id.clone();
        history.push(first);
        history.push(ChatMessage {
            role: "tool".into(),
            content: "POST /login".into(),
            tool_call_id: Some(id),
            ..Default::default()
        });
        let second = complete(&provider, None, "sys", &history, &tools())
            .await
            .unwrap();
        assert_eq!(second.content, "It logs in.");

        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].0, "/api/chat");
        assert_eq!(seen[0].1["options"]["num_ctx"], OLLAMA_CONTEXT);
        assert_eq!(seen[0].1["stream"], false);
        let sent = &seen[1].1["messages"];
        assert_eq!(
            sent[2]["tool_calls"][0]["function"]["arguments"]["id"], "01-a",
            "arguments as an object"
        );
        assert_eq!(sent[3]["role"], "tool");
        assert_eq!(sent[3]["tool_name"], "get_request");
    }

    #[test]
    fn keys_are_per_provider_address() {
        let p = Provider {
            kind: ProviderKind::Openai,
            base_url: "https://api.mistral.ai/v1/".into(),
            model: "m".into(),
            key_id: None,
        };
        assert_eq!(p.key_name(), "ai-key:openai:https://api.mistral.ai/v1");
    }
}
