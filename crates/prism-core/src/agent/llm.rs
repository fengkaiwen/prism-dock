//! Lightweight native OpenAI Chat Completions compatible client (replaces `rig-core` to eliminate
//! ~15MB of unused multi-provider SDKs and `aws-lc-rs`, while preserving retry, cause-chain
//! diagnostics, auto-direct CN host routing, and full function-calling support).

use crate::agent::config::AgentSettings;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::error::Error as StdError;
use std::sync::Arc;
use std::time::Duration;

const DEFAULT_RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];

/// Domestic CN & local model hosts that work reliably without going through a local VPN/Clash
/// proxy (and frequently time out or reset when routed through one).
const AUTO_DIRECT_HOSTS: &[&str] = &[
    "api.deepseek.com",
    "dashscope.aliyuncs.com",
    "api.moonshot.cn",
    "open.bigmodel.cn",
    "localhost",
    "127.0.0.1",
    "::1",
];

// ── Lightweight Completion & Message Types ────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolName(String);

impl ToolName {
    pub fn new(name: impl Into<String>) -> Result<Self, String> {
        let s = name.into();
        if s.trim().is_empty() {
            return Err("empty tool name".into());
        }
        Ok(Self(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: ToolName,
    pub description: String,
    pub parameters: Value,
}

impl ToolDefinition {
    pub fn new(name: ToolName, description: impl Into<String>, parameters: Value) -> Self {
        Self {
            name,
            description: description.into(),
            parameters,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolFunction {
    pub name: ToolName,
    pub arguments: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invalid_arguments: Option<String>,
}

impl ToolFunction {
    pub fn arguments_value(&self) -> Value {
        self.arguments.clone()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub function: ToolFunction,
}

impl ToolCall {
    pub fn result(&self, content: Vec<ToolResultContent>) -> ToolResult {
        ToolResult {
            id: self.id.clone(),
            content,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ToolResultContent {
    Text(String),
}

impl ToolResultContent {
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text(s.into())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResult {
    pub id: String,
    pub content: Vec<ToolResultContent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum UserContent {
    Text(String),
    ToolResult(ToolResult),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AssistantContent {
    Text(String),
    ToolCall(ToolCall),
}

impl AssistantContent {
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text(s.into())
    }

    pub fn tool_call(id: impl Into<String>, name: ToolName, arguments: Value) -> Self {
        Self::ToolCall(ToolCall {
            id: id.into(),
            function: ToolFunction {
                name,
                arguments,
                invalid_arguments: None,
            },
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Message {
    System(String),
    User { content: Vec<UserContent> },
    Assistant { content: Vec<AssistantContent> },
}

impl Message {
    pub fn user(text: impl Into<String>) -> Self {
        Self::User {
            content: vec![UserContent::Text(text.into())],
        }
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self::Assistant {
            content: vec![AssistantContent::Text(text.into())],
        }
    }

    pub fn tool_results(results: Vec<ToolResult>) -> Self {
        Self::User {
            content: results.into_iter().map(UserContent::ToolResult).collect(),
        }
    }
}

impl From<&str> for Message {
    fn from(s: &str) -> Self {
        Self::user(s)
    }
}

impl From<String> for Message {
    fn from(s: String) -> Self {
        Self::user(s)
    }
}

impl From<Arc<Message>> for Message {
    fn from(m: Arc<Message>) -> Self {
        (*m).clone()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Usage;

#[derive(Debug, Clone, Default)]
pub struct Origin;

impl Origin {
    pub fn new(_provider: &str, _route: &str, _model: &str) -> Self {
        Self
    }
}

#[derive(Debug, Clone)]
pub struct CompletionRequest {
    pub preamble: Option<String>,
    pub chat_history: Vec<Arc<Message>>,
    pub tools: Vec<Arc<ToolDefinition>>,
}

impl CompletionRequest {
    pub fn new(prompt: impl Into<Message>) -> Self {
        Self {
            preamble: None,
            chat_history: vec![Arc::new(prompt.into())],
            tools: Vec::new(),
        }
    }

    pub fn messages(mut self, prev: impl IntoIterator<Item = Arc<Message>>) -> Self {
        let mut combined: Vec<Arc<Message>> = prev.into_iter().collect();
        combined.extend(self.chat_history);
        self.chat_history = combined;
        self
    }

    pub fn preamble(mut self, sys: impl Into<String>) -> Self {
        let s = sys.into();
        self.preamble = Some(s.clone());
        if !matches!(self.chat_history.first().map(|m| m.as_ref()), Some(Message::System(_))) {
            self.chat_history.insert(0, Arc::new(Message::System(s)));
        }
        self
    }

    pub fn tools<T>(mut self, tools: impl IntoIterator<Item = T>) -> Self
    where
        T: Into<Arc<ToolDefinition>>,
    {
        self.tools = tools.into_iter().map(Into::into).collect();
        self
    }
}

#[derive(Debug, Clone)]
pub struct CompletionResponse {
    content: Vec<AssistantContent>,
}

impl CompletionResponse {
    pub fn new(
        content: Vec<AssistantContent>,
        _usage: Usage,
        _origin: Origin,
        _raw: Value,
    ) -> Self {
        Self { content }
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for c in &self.content {
            if let AssistantContent::Text(t) = c {
                if !out.is_empty() && !t.is_empty() {
                    out.push('\n');
                }
                out.push_str(t);
            }
        }
        out
    }

    pub fn tool_calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.content.iter().filter_map(|c| match c {
            AssistantContent::ToolCall(tc) => Some(tc),
            _ => None,
        })
    }

    pub fn message(&self) -> Option<Message> {
        if self.content.is_empty() {
            None
        } else {
            Some(Message::Assistant {
                content: self.content.clone(),
            })
        }
    }
}

// ── Proxy & Error Helpers ─────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProxyMode<'a> {
    Direct,
    System,
    Explicit(&'a str),
}

fn extract_url_host(url: &str) -> Option<&str> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let hostport = authority.rsplit('@').next()?;
    if let Some(v6) = hostport.strip_prefix('[') {
        v6.split(']').next().filter(|s| !s.is_empty())
    } else {
        hostport.split(':').next().filter(|s| !s.is_empty())
    }
}

pub(crate) fn resolve_proxy_mode<'a>(base_url: &str, proxy: &'a str) -> ProxyMode<'a> {
    let p = proxy.trim();
    if p.eq_ignore_ascii_case("direct") || p.eq_ignore_ascii_case("none") {
        return ProxyMode::Direct;
    }
    if !p.is_empty() {
        return ProxyMode::Explicit(p);
    }
    if let Some(host) = extract_url_host(base_url) {
        if AUTO_DIRECT_HOSTS
            .iter()
            .any(|h| host.eq_ignore_ascii_case(h))
        {
            return ProxyMode::Direct;
        }
    }
    ProxyMode::System
}

fn format_error_chain(err: &(dyn StdError + 'static)) -> String {
    let mut parts = vec![err.to_string()];
    let mut cur = err.source();
    while let Some(cause) = cur {
        let text = cause.to_string();
        if !text.is_empty() && !parts.iter().any(|p| p.contains(&text)) {
            parts.push(text);
        }
        cur = cause.source();
    }
    parts.join(" -> ")
}

// ── OpenAI Chat Completions Wire Encoding / Decoding ──────────────────────────

fn encode_messages(history: &[Arc<Message>]) -> Vec<Value> {
    let mut out = Vec::new();
    for msg in history {
        match msg.as_ref() {
            Message::System(s) => {
                out.push(json!({"role": "system", "content": s}));
            }
            Message::User { content } => {
                let mut text_parts = Vec::new();
                for c in content {
                    match c {
                        UserContent::Text(t) => text_parts.push(t.as_str()),
                        UserContent::ToolResult(tr) => {
                            let body = tr
                                .content
                                .iter()
                                .map(|tc| match tc {
                                    ToolResultContent::Text(s) => s.as_str(),
                                })
                                .collect::<Vec<_>>()
                                .join("\n");
                            out.push(json!({
                                "role": "tool",
                                "tool_call_id": tr.id,
                                "content": body
                            }));
                        }
                    }
                }
                if !text_parts.is_empty() {
                    out.push(json!({"role": "user", "content": text_parts.join("\n")}));
                }
            }
            Message::Assistant { content } => {
                let mut texts = Vec::new();
                let mut calls = Vec::new();
                for c in content {
                    match c {
                        AssistantContent::Text(t) => texts.push(t.as_str()),
                        AssistantContent::ToolCall(tc) => {
                            let args_str = serde_json::to_string(&tc.function.arguments)
                                .unwrap_or_else(|_| "{}".into());
                            calls.push(json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.function.name.as_str(),
                                    "arguments": args_str
                                }
                            }));
                        }
                    }
                }
                let mut obj = serde_json::Map::new();
                obj.insert("role".into(), json!("assistant"));
                if texts.is_empty() {
                    obj.insert("content".into(), Value::Null);
                } else {
                    obj.insert("content".into(), json!(texts.join("\n")));
                }
                if !calls.is_empty() {
                    obj.insert("tool_calls".into(), Value::Array(calls));
                }
                out.push(Value::Object(obj));
            }
        }
    }
    out
}

fn decode_response(body: &Value) -> Result<CompletionResponse, String> {
    let msg = body
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first())
        .and_then(|ch| ch.get("message"))
        .ok_or_else(|| "模型响应缺少 choices[0].message".to_string())?;

    let mut content = Vec::new();
    if let Some(txt) = msg.get("content").and_then(|v| v.as_str()) {
        if !txt.is_empty() {
            content.push(AssistantContent::Text(txt.to_string()));
        }
    }
    if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
        for (idx, tc) in tcs.iter().enumerate() {
            let id = tc
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("call_{idx}"));
            let func = match tc.get("function") {
                Some(f) => f,
                None => continue,
            };
            let name_str = func
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let Ok(name) = ToolName::new(name_str) else {
                continue;
            };
            let (arguments, invalid_arguments) = match func.get("arguments") {
                Some(Value::String(raw)) => match serde_json::from_str::<Value>(raw) {
                    Ok(v @ Value::Object(_)) => (v, None),
                    Ok(_) => (json!({}), Some(raw.clone())),
                    Err(_) if raw.trim().is_empty() => (json!({}), None),
                    Err(_) => (json!({}), Some(raw.clone())),
                },
                Some(v @ Value::Object(_)) => (v.clone(), None),
                None | Some(Value::Null) => (json!({}), None),
                Some(other) => (json!({}), Some(other.to_string())),
            };
            content.push(AssistantContent::ToolCall(ToolCall {
                id,
                function: ToolFunction {
                    name,
                    arguments,
                    invalid_arguments,
                },
            }));
        }
    }
    Ok(CompletionResponse { content })
}

// ── ChatModel Trait & OpenAI Compatible Implementation ────────────────────────

pub trait ChatModel: Send + Sync {
    fn complete(
        &self,
        req: CompletionRequest,
    ) -> BoxFuture<'static, Result<CompletionResponse, String>>;
}

pub type ModelFactory =
    Arc<dyn Fn(&AgentSettings, &str) -> Result<Arc<dyn ChatModel>, String> + Send + Sync>;

#[derive(Clone)]
pub struct OpenAiCompatModel {
    http: reqwest::Client,
    endpoint: String,
    api_key: String,
    model_name: String,
    retry_delays: Vec<Duration>,
}

impl ChatModel for OpenAiCompatModel {
    fn complete(
        &self,
        req: CompletionRequest,
    ) -> BoxFuture<'static, Result<CompletionResponse, String>> {
        let this = self.clone();
        Box::pin(async move {
            let mut payload = serde_json::Map::new();
            payload.insert("model".into(), json!(this.model_name));
            payload.insert(
                "messages".into(),
                Value::Array(encode_messages(&req.chat_history)),
            );
            if !req.tools.is_empty() {
                let tools_json: Vec<Value> = req
                    .tools
                    .iter()
                    .map(|t| {
                        json!({
                            "type": "function",
                            "function": {
                                "name": t.name.as_str(),
                                "description": t.description,
                                "parameters": t.parameters
                            }
                        })
                    })
                    .collect();
                payload.insert("tools".into(), Value::Array(tools_json));
            }
            let body_val = Value::Object(payload);

            let mut attempt = 0usize;
            loop {
                let mut builder = this.http.post(&this.endpoint).json(&body_val);
                if !this.api_key.is_empty() {
                    builder = builder.bearer_auth(&this.api_key);
                }
                match builder.send().await {
                    Ok(resp) => {
                        let status = resp.status();
                        let text = resp.text().await.unwrap_or_default();
                        if status.is_success() {
                            let parsed: Value = serde_json::from_str(&text)
                                .map_err(|e| format!("解析模型 JSON 响应失败: {e}"))?;
                            return decode_response(&parsed);
                        }
                        let retryable =
                            status.as_u16() == 429 || status.is_server_error();
                        let detail = serde_json::from_str::<Value>(&text)
                            .ok()
                            .and_then(|v| {
                                v.get("error")
                                    .and_then(|e| e.get("message"))
                                    .and_then(|m| m.as_str())
                                    .map(|s| s.to_string())
                            })
                            .unwrap_or_else(|| text.chars().take(300).collect());
                        let msg = format!("HTTP {} {}", status.as_u16(), detail);
                        if retryable && attempt < this.retry_delays.len() {
                            let delay = this.retry_delays[attempt];
                            attempt += 1;
                            tracing::warn!(
                                "模型调用返回瞬时错误，{}ms 后第 {} 次重试: {}",
                                delay.as_millis(),
                                attempt,
                                msg
                            );
                            tokio::time::sleep(delay).await;
                            continue;
                        }
                        return Err(format!("模型调用失败: {}", msg));
                    }
                    Err(err) => {
                        let msg = format_error_chain(&err);
                        if attempt < this.retry_delays.len() {
                            let delay = this.retry_delays[attempt];
                            attempt += 1;
                            tracing::warn!(
                                "模型网络调用异常，{}ms 后第 {} 次重试: {}",
                                delay.as_millis(),
                                attempt,
                                msg
                            );
                            tokio::time::sleep(delay).await;
                            continue;
                        }
                        return Err(format!("模型调用失败: {}", msg));
                    }
                }
            }
        })
    }
}

pub fn build_model(settings: &AgentSettings, api_key: &str) -> Result<OpenAiCompatModel, String> {
    build_model_with_delays(settings, api_key, DEFAULT_RETRY_DELAYS.to_vec())
}

fn build_model_with_delays(
    settings: &AgentSettings,
    api_key: &str,
    retry_delays: Vec<Duration>,
) -> Result<OpenAiCompatModel, String> {
    let base_url = settings.base_url.trim().trim_end_matches('/');
    if base_url.is_empty() || settings.model.trim().is_empty() {
        return Err("请先在设置中填写 Base URL 与模型名".to_string());
    }
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .connect_timeout(Duration::from_secs(30))
        .http1_only()
        .pool_max_idle_per_host(0);
    match resolve_proxy_mode(base_url, &settings.proxy) {
        ProxyMode::Direct => {
            builder = builder.no_proxy();
        }
        ProxyMode::Explicit(proxy) => {
            builder = builder
                .proxy(reqwest::Proxy::all(proxy).map_err(|e| format!("代理地址无效: {}", e))?);
        }
        ProxyMode::System => {}
    }
    let http = builder
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败: {}", e))?;
    let endpoint = if base_url.ends_with("/chat/completions") {
        base_url.to_string()
    } else {
        format!("{}/chat/completions", base_url)
    };
    Ok(OpenAiCompatModel {
        http,
        endpoint,
        api_key: api_key.to_string(),
        model_name: settings.model.trim().to_string(),
        retry_delays,
    })
}

pub fn default_factory() -> ModelFactory {
    Arc::new(|settings, key| Ok(Arc::new(build_model(settings, key)?) as Arc<dyn ChatModel>))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn rig_adapter_against_local_mock() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 65536];
            let mut req = Vec::new();
            loop {
                let n = sock.read(&mut buf).await.unwrap();
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req).to_string();
                if let Some(idx) = text.find("\r\n\r\n") {
                    let len = text
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if req.len() >= idx + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let body = r#"{"id":"c1","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"get_server_status","arguments":"{\"alias\":\"web\"}"}}]}}],"usage":{"prompt_tokens":5,"completion_tokens":5,"total_tokens":10}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&req).to_string()
        });

        let settings = AgentSettings {
            preset: "custom".into(),
            base_url: format!("http://{}/v1", addr),
            model: "m".into(),
            proxy: String::new(),
            plaintext_api_key: None,
        };
        let model = build_model(&settings, "sk-test").unwrap();
        let req = CompletionRequest::new("hi").tools(crate::agent::tools::tool_definitions());
        let resp = model.complete(req).await.unwrap();
        let calls: Vec<_> = resp.tool_calls().cloned().collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].function.name.as_str(), "get_server_status");
        assert_eq!(calls[0].function.arguments_value()["alias"], "web");

        let raw_req = server.await.unwrap();
        assert!(
            raw_req.starts_with("POST /v1/chat/completions"),
            "{}",
            &raw_req[..80.min(raw_req.len())]
        );
        assert!(raw_req
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-test"));
        assert!(raw_req.contains("\"tools\""));
    }

    #[test]
    fn proxy_mode_resolution() {
        assert_eq!(resolve_proxy_mode("https://api.deepseek.com/v1", ""), ProxyMode::Direct);
        assert_eq!(
            resolve_proxy_mode("https://dashscope.aliyuncs.com/compatible-mode/v1", ""),
            ProxyMode::Direct
        );
        assert_eq!(resolve_proxy_mode("https://api.moonshot.cn/v1", ""), ProxyMode::Direct);
        assert_eq!(resolve_proxy_mode("https://open.bigmodel.cn/api/paas/v4", ""), ProxyMode::Direct);
        assert_eq!(resolve_proxy_mode("http://127.0.0.1:11434/v1", ""), ProxyMode::Direct);
        assert_eq!(resolve_proxy_mode("http://[::1]:11434/v1", ""), ProxyMode::Direct);
        assert_eq!(resolve_proxy_mode("https://api.openai.com/v1", ""), ProxyMode::System);
        assert_eq!(
            resolve_proxy_mode("https://evil.example/api.deepseek.com/v1", ""),
            ProxyMode::System
        );
        assert_eq!(resolve_proxy_mode("https://api.openai.com/v1", "direct"), ProxyMode::Direct);
        assert_eq!(resolve_proxy_mode("https://api.openai.com/v1", "NONE"), ProxyMode::Direct);
        assert_eq!(
            resolve_proxy_mode("https://api.deepseek.com/v1", "http://127.0.0.1:7897"),
            ProxyMode::Explicit("http://127.0.0.1:7897")
        );
    }

    #[tokio::test]
    async fn retries_transient_drop_and_succeeds() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut hits = 0usize;
            for i in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                hits += 1;
                if i < 2 {
                    drop(sock);
                    continue;
                }
                let mut buf = vec![0u8; 8192];
                let _ = sock.read(&mut buf).await;
                let body = r#"{"id":"c2","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"恢复成功"}}],"usage":{"prompt_tokens":1,"completion_tokens":2,"total_tokens":3}}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
            hits
        });

        let settings = AgentSettings {
            preset: "custom".into(),
            base_url: format!("http://{}/v1", addr),
            model: "m".into(),
            proxy: "direct".into(),
            plaintext_api_key: None,
        };
        let model = build_model_with_delays(
            &settings,
            "sk-test",
            vec![Duration::from_millis(20), Duration::from_millis(20)],
        )
        .unwrap();
        let resp = model.complete(CompletionRequest::new("hi")).await.unwrap();
        assert_eq!(resp.text(), "恢复成功");
        assert_eq!(server.await.unwrap(), 3);
    }

    #[tokio::test]
    async fn does_not_retry_auth_failure_and_preserves_error_detail() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_srv = hits.clone();
        let _server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                hits_srv.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = vec![0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let body = r#"{"error":{"message":"bad api key","type":"invalid_request_error"}}"#;
                let resp = format!(
                    "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let settings = AgentSettings {
            preset: "custom".into(),
            base_url: format!("http://{}/v1", addr),
            model: "m".into(),
            proxy: "direct".into(),
            plaintext_api_key: None,
        };
        let model = build_model_with_delays(
            &settings,
            "sk-bad",
            vec![Duration::from_millis(20), Duration::from_millis(20)],
        )
        .unwrap();
        let err = model.complete(CompletionRequest::new("hi")).await.unwrap_err();
        assert!(err.contains("401") || err.contains("bad api key"), "{err}");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn transport_error_includes_underlying_cause() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                drop(sock);
            }
        });
        let settings = AgentSettings {
            preset: "custom".into(),
            base_url: format!("http://{}/v1", addr),
            model: "m".into(),
            proxy: "direct".into(),
            plaintext_api_key: None,
        };
        let model = build_model_with_delays(&settings, "sk-test", vec![]).unwrap();
        let err = model.complete(CompletionRequest::new("hi")).await.unwrap_err();
        assert!(err.contains("->"), "expected underlying cause chain, got: {err}");
    }
}
