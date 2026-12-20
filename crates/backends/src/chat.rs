//! Chat clients: OpenAI-compatible, Anthropic and Gemini behind one trait.

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::Serialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{netgate::{host_label, is_loopback, NetGate}, secrets::Secret, BackendError, Result};

/// Current Messages API version, see platform.claude.com/docs.
const ANTHROPIC_VERSION: &str = "2026-10-21";
const RETRIES: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Egress {
    Local,
    Remote { host: String, sends_images: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone)]
pub struct Msg {
    pub role: Role,
    pub text: String,
    pub jpegs: Vec<Vec<u8>>,
}

impl Msg {
    pub fn user(text: impl Into<String>) -> Self {
        Self { role: Role::User, text: text.into(), jpegs: vec![] }
    }
    pub fn assistant(text: impl Into<String>) -> Self {
        Self { role: Role::Assistant, text: text.into(), jpegs: vec![] }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ChatRequest {
    pub system: Option<String>,
    pub messages: Vec<Msg>,
    /// JSON Schema the reply must follow, where the provider supports it.
    pub schema: Option<Value>,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
    pub stop: Vec<String>,
}

/// One request and its reply, for the project's log. Headers are never part of
/// it, and any echo of the key in a body is masked.
#[derive(Debug, Clone, Serialize)]
pub struct Exchange {
    pub url: String,
    pub request: Value,
    pub status: u16,
    pub response: String,
}

pub type ExchangeLog = Arc<dyn Fn(Exchange) + Send + Sync>;

#[async_trait]
pub trait Chat: Send + Sync {
    fn egress(&self) -> Egress;
    async fn complete(&self, req: &ChatRequest) -> Result<String>;
}

/// What every client needs to send a request.
#[derive(Clone)]
pub struct Wire {
    pub gate: Arc<NetGate>,
    pub key: Option<Secret>,
    pub log: Option<ExchangeLog>,
    pub cancel: CancellationToken,
    pub timeout: Duration,
    /// Base delay for backoff; tests shorten it.
    pub backoff: Duration,
}

impl Wire {
    pub fn new(gate: Arc<NetGate>) -> Self {
        Self {
            gate,
            key: None,
            log: None,
            cancel: CancellationToken::new(),
            timeout: Duration::from_secs(600),
            backoff: Duration::from_secs(2),
        }
    }

    fn mask(&self, s: &str) -> String {
        match &self.key {
            Some(k) if k.expose().len() >= 6 => s.replace(k.expose(), "[redacted]"),
            _ => s.to_string(),
        }
    }

    async fn once(&self, url: &Url, headers: &[(&str, &str)], body: &Value) -> Result<(Value, Option<Duration>)> {
        let (status, retry_after, text) = tokio::select! {
            biased;
            _ = self.cancel.cancelled() => return Err(BackendError::Cancelled),
            r = self.gate.post_json(url, headers, body, self.timeout) => r?,
        };
        let text = self.mask(&text);
        if let Some(log) = &self.log {
            log(Exchange { url: url.to_string(), request: without_images(body), status, response: text.clone() });
        }
        let host = host_label(url);
        match status {
            200..=299 => serde_json::from_str(&text)
                .map(|v| (v, None))
                .map_err(|e| BackendError::BadReply(format!("{host} did not return JSON: {e}"))),
            401 | 403 => Err(BackendError::Auth(format!("{host} rejected the request ({status}): {}.", short(&text)))),
            _ => {
                let e = BackendError::Http { host, status, body: short(&text) };
                // Smuggle the server's wish out through a retryable error.
                if let Some(d) = retry_after.filter(|_| e.is_retryable()) {
                    return Ok((Value::Null, Some(d.min(Duration::from_secs(60)))));
                }
                Err(e)
            }
        }
    }

    async fn send(&self, url: &Url, headers: &[(&str, &str)], body: &Value) -> Result<Value> {
        let mut attempt = 0;
        loop {
            let wait = match self.once(url, headers, body).await {
                Ok((v, None)) => return Ok(v),
                Ok((_, Some(_))) if attempt >= RETRIES => {
                    return Err(BackendError::Http { host: host_label(url), status: 429, body: "still busy after retries".into() })
                }
                Ok((_, Some(d))) => d,
                Err(e) if e.is_retryable() && attempt < RETRIES => {
                    tracing::warn!("{e}; retrying");
                    self.backoff * 2u32.pow(attempt)
                }
                Err(e) => return Err(e),
            };
            attempt += 1;
            tokio::select! {
                _ = self.cancel.cancelled() => return Err(BackendError::Cancelled),
                _ = tokio::time::sleep(wait) => {}
            }
        }
    }
}

fn short(s: &str) -> String {
    let msg = serde_json::from_str::<Value>(s)
        .ok()
        .and_then(|v| v.pointer("/error/message").or(v.pointer("/message")).and_then(|m| m.as_str().map(String::from)));
    msg.unwrap_or_else(|| s.trim().to_string()).chars().take(300).collect()
}

/// Copies a request body, replacing base64 images with their size.
fn without_images(v: &Value) -> Value {
    match v {
        Value::String(s) if s.len() > 4000 && !s.contains(' ') => json!(format!("[image, {} base64 bytes]", s.len())),
        Value::Array(a) => a.iter().map(without_images).collect(),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), without_images(v))).collect()),
        v => v.clone(),
    }
}

fn join(base: &str, path: &str) -> Result<Url> {
    let base = base.trim().trim_end_matches('/');
    // People paste both `http://host` and `http://host/v1`.
    let base = if path.starts_with("/v1/") { base.strip_suffix("/v1").unwrap_or(base) } else { base };
    Url::parse(&format!("{base}{path}")).map_err(|e| BackendError::Other(format!("`{base}` is not a valid address: {e}")))
}

fn egress_for(url: &Url, sends_images: bool) -> Egress {
    if is_loopback(url) { Egress::Local } else { Egress::Remote { host: host_label(url), sends_images } }
}

// ---------------------------------------------------------------- OpenAI style

pub struct OpenAiCompat {
    wire: Wire,
    url: Url,
    model: String,
    sends_images: bool,
}

impl OpenAiCompat {
    pub fn new(wire: Wire, base_url: &str, model: &str, sends_images: bool) -> Result<Self> {
        Ok(Self { wire, url: join(base_url, "/v1/chat/completions")?, model: model.into(), sends_images })
    }
}

#[async_trait]
impl Chat for OpenAiCompat {
    fn egress(&self) -> Egress {
        egress_for(&self.url, self.sends_images)
    }

    async fn complete(&self, req: &ChatRequest) -> Result<String> {
        let mut msgs = Vec::new();
        if let Some(s) = &req.system {
            msgs.push(json!({"role": "system", "content": s}));
        }
        for m in &req.messages {
            let role = if m.role == Role::User { "user" } else { "assistant" };
            let mut content = json!(m.text);
            if !m.jpegs.is_empty() {
                let url = |j| json!({"url": format!("data:image/jpeg;base64,{}", B64.encode(j))});
                let mut parts: Vec<Value> =
                    m.jpegs.iter().map(|j| json!({"type": "image_url", "image_url": url(j)})).collect();
                parts.push(json!({"type": "text", "text": m.text}));
                content = json!(parts);
            }
            msgs.push(json!({"role": role, "content": content}));
        }
        let mut body = json!({"model": self.model, "messages": msgs, "stream": false});
        let o = body.as_object_mut().unwrap();
        if let Some(t) = req.temperature {
            o.insert("temperature".into(), json!(t));
        }
        if !req.stop.is_empty() {
            o.insert("stop".into(), json!(req.stop));
        }
        if is_loopback(&self.url) {
            // Hosted APIs disagree on this field's name; local servers need it
            // so that a looping model stops.
            o.insert("max_tokens".into(), json!(req.max_tokens));
            o.insert("cache_prompt".into(), json!(true));
        }
        if let Some(s) = &req.schema {
            o.insert(
                "response_format".into(),
                json!({"type": "json_schema", "json_schema": {"name": "translations", "strict": true, "schema": s}}),
            );
        }
        let auth = self.wire.key.as_ref().map(|k| format!("Bearer {}", k.expose()));
        let headers: Vec<(&str, &str)> = auth.iter().map(|a| ("authorization", a.as_str())).collect();
        let v = loop {
            match self.wire.send(&self.url, &headers, &body).await {
                // Not every compatible server takes every field: drop the one it names.
                Err(BackendError::Http { status: 400 | 404 | 422, body: msg, host }) => {
                    let o = body.as_object_mut().unwrap();
                    let field = ["temperature", "response_format", "cache_prompt", "stop"]
                        .into_iter()
                        .find(|f| o.contains_key(*f) && (msg.contains(f) || (*f == "response_format" && msg.contains("schema"))));
                    match field {
                        Some(f) => o.remove(f),
                        None => return Err(BackendError::Http { status: 400, body: msg, host }),
                    };
                }
                r => break r?,
            }
        };
        let c = &v["choices"][0];
        if let Some(r) = c["message"]["refusal"].as_str() {
            return Err(BackendError::Refused(r.into()));
        }
        if c["finish_reason"] == "length" {
            return Err(BackendError::BadReply("the reply was cut off at the length limit".into()));
        }
        c["message"]["content"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| BackendError::BadReply("the reply has no text".into()))
    }
}

// ------------------------------------------------------------------- Anthropic

pub struct Anthropic {
    wire: Wire,
    url: Url,
    model: String,
    sends_images: bool,
}

impl Anthropic {
    pub fn new(wire: Wire, base_url: Option<&str>, model: &str, sends_images: bool) -> Result<Self> {
        let url = join(base_url.unwrap_or("https://api.anthropic.com"), "/v1/messages")?;
        Ok(Self { wire, url, model: model.into(), sends_images })
    }
}

#[async_trait]
impl Chat for Anthropic {
    fn egress(&self) -> Egress {
        egress_for(&self.url, self.sends_images)
    }

    async fn complete(&self, req: &ChatRequest) -> Result<String> {
        let msgs: Vec<Value> = req
            .messages
            .iter()
            .map(|m| {
                let mut c = Vec::new();
                for j in &m.jpegs {
                    c.push(json!({"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": B64.encode(j)}}));
                }
                c.push(json!({"type": "text", "text": m.text}));
                json!({"role": if m.role == Role::User { "user" } else { "assistant" }, "content": c})
            })
            .collect();
        // Current Claude models reject `temperature`, so it is not sent. The
        // limit covers thinking as well as the reply.
        let mut body = json!({"model": self.model, "max_tokens": req.max_tokens.max(16_000), "messages": msgs});
        let o = body.as_object_mut().unwrap();
        if let Some(s) = &req.system {
            o.insert("system".into(), json!(s));
        }
        if let Some(s) = &req.schema {
            o.insert("output_config".into(), json!({"format": {"type": "json_schema", "schema": s}}));
        }
        let key = self.wire.key.as_ref().ok_or_else(|| BackendError::Auth("No Anthropic API key is set.".into()))?;
        let headers = [("x-api-key", key.expose()), ("anthropic-version", ANTHROPIC_VERSION)];
        let v = self.wire.send(&self.url, &headers, &body).await?;
        match v["stop_reason"].as_str() {
            Some("refusal") => return Err(BackendError::Refused("the provider's safety system stopped the reply".into())),
            Some("max_tokens") => return Err(BackendError::BadReply("the reply was cut off at the length limit".into())),
            _ => {}
        }
        let text: String = v["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect();
        if text.is_empty() { Err(BackendError::BadReply("the reply has no text".into())) } else { Ok(text) }
    }
}

// ---------------------------------------------------------------------- Gemini

pub struct Gemini {
    wire: Wire,
    url: Url,
    sends_images: bool,
}

impl Gemini {
    pub fn new(wire: Wire, base_url: Option<&str>, model: &str, sends_images: bool) -> Result<Self> {
        if model.is_empty() || !model.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
            return Err(BackendError::Other(format!("`{model}` is not a valid Gemini model name")));
        }
        let url = join(
            base_url.unwrap_or("https://generativelanguage.googleapis.com"),
            &format!("/v1beta/models/{model}:generateContent"),
        )?;
        Ok(Self { wire, url, sends_images })
    }
}

#[async_trait]
impl Chat for Gemini {
    fn egress(&self) -> Egress {
        egress_for(&self.url, self.sends_images)
    }

    async fn complete(&self, req: &ChatRequest) -> Result<String> {
        let contents: Vec<Value> = req
            .messages
            .iter()
            .map(|m| {
                let mut p = Vec::new();
                for j in &m.jpegs {
                    p.push(json!({"inline_data": {"mime_type": "image/jpeg", "data": B64.encode(j)}}));
                }
                p.push(json!({"text": m.text}));
                json!({"role": if m.role == Role::User { "user" } else { "model" }, "parts": p})
            })
            .collect();
        let mut cfg = json!({"maxOutputTokens": req.max_tokens.max(16_000)});
        if let Some(t) = req.temperature {
            cfg["temperature"] = json!(t);
        }
        if let Some(s) = &req.schema {
            cfg["responseMimeType"] = json!("application/json");
            cfg["responseJsonSchema"] = s.clone();
        }
        let mut body = json!({"contents": contents, "generationConfig": cfg});
        if let Some(s) = &req.system {
            body["system_instruction"] = json!({"parts": [{"text": s}]});
        }
        let key = self.wire.key.as_ref().ok_or_else(|| BackendError::Auth("No Gemini API key is set.".into()))?;
        let v = self.wire.send(&self.url, &[("x-goog-api-key", key.expose())], &body).await?;
        if let Some(r) = v["promptFeedback"]["blockReason"].as_str() {
            return Err(BackendError::Refused(r.into()));
        }
        let c = &v["candidates"][0];
        match c["finishReason"].as_str() {
            Some("SAFETY" | "PROHIBITED_CONTENT" | "RECITATION" | "BLOCKLIST") => {
                return Err(BackendError::Refused(c["finishReason"].as_str().unwrap().into()))
            }
            Some("MAX_TOKENS") => return Err(BackendError::BadReply("the reply was cut off at the length limit".into())),
            _ => {}
        }
        let text: String = c["content"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["thought"] != true)
            .filter_map(|p| p["text"].as_str())
            .collect();
        if text.is_empty() { Err(BackendError::BadReply("the reply has no text".into())) } else { Ok(text) }
    }
}
