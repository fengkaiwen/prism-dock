//! Model access through the open-source `rig-core` provider layer (OpenAI Chat Completions
//! compatible endpoint with a user-supplied base URL / key / optional proxy).

use crate::agent::config::AgentSettings;
use futures::future::BoxFuture;
use rig_core::completion::{CompletionRequest, CompletionResponse};
use rig_core::providers::openai::{OpenAIConfig, Route};
use rig_core::{Model, ProviderError};
use rig_reqwest::{reqwest, ReqwestClient};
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

/// Unwrap `ProviderError` (especially `Http`, whose `Display` hides reqwest's underlying
/// cause like connection reset / TLS / proxy error) into a single readable diagnostic line.
pub(crate) fn format_provider_error(err: &ProviderError) -> String {
    let mut parts = vec![err.to_string()];
    let mut cur: Option<&(dyn StdError + 'static)> = match err {
        ProviderError::Http(e) => Some(e.as_ref()),
        other => other.source(),
    };
    while let Some(cause) = cur {
        let text = cause.to_string();
        if !text.is_empty() && !parts.iter().any(|p| p.contains(&text)) {
            parts.push(text);
        }
        cur = cause.source();
    }
    parts.join(" -> ")
}

pub trait ChatModel: Send + Sync {
    fn complete(&self, req: CompletionRequest) -> BoxFuture<'static, Result<CompletionResponse, String>>;
}

pub type ModelFactory =
    Arc<dyn Fn(&AgentSettings, &str) -> Result<Arc<dyn ChatModel>, String> + Send + Sync>;

pub struct RigChatModel {
    model: Model<rig_core::providers::openai::wire::OpenAiWire>,
    retry_delays: Vec<Duration>,
}

impl ChatModel for RigChatModel {
    fn complete(&self, req: CompletionRequest) -> BoxFuture<'static, Result<CompletionResponse, String>> {
        let model = self.model.clone();
        let retry_delays = self.retry_delays.clone();
        Box::pin(async move {
            let mut attempt = 0usize;
            loop {
                match model.call(req.clone()).await {
                    Ok(resp) => return Ok(resp),
                    Err(err) => {
                        if err.is_retryable() && attempt < retry_delays.len() {
                            let delay = retry_delays[attempt];
                            attempt += 1;
                            tracing::warn!(
                                "模型调用出现瞬时错误，{}ms 后第 {} 次重试: {}",
                                delay.as_millis(),
                                attempt,
                                format_provider_error(&err)
                            );
                            tokio::time::sleep(delay).await;
                            continue;
                        }
                        return Err(format!("模型调用失败: {}", format_provider_error(&err)));
                    }
                }
            }
        })
    }
}

pub fn build_model(settings: &AgentSettings, api_key: &str) -> Result<RigChatModel, String> {
    build_model_with_delays(settings, api_key, DEFAULT_RETRY_DELAYS.to_vec())
}

fn build_model_with_delays(
    settings: &AgentSettings,
    api_key: &str,
    retry_delays: Vec<Duration>,
) -> Result<RigChatModel, String> {
    let base_url = settings.base_url.trim().trim_end_matches('/');
    if base_url.is_empty() || settings.model.trim().is_empty() {
        return Err("请先在设置中填写 Base URL 与模型名".to_string());
    }
    // Use fresh HTTP/1.1 connections (`pool_max_idle_per_host(0)`) so idle keep-alive sockets
    // dropped by local proxies / NAT never poison the next user turn.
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
    let http = builder.build().map_err(|e| format!("初始化 HTTP 客户端失败: {}", e))?;
    let client = OpenAIConfig::new(api_key.to_string())
        .with_route(Route::Chat)
        .with_base_url(base_url.to_string())
        .connect(ReqwestClient::from(http));
    Ok(RigChatModel {
        model: client.completion(settings.model.trim().to_string()),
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
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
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
        assert!(raw_req.starts_with("POST /v1/chat/completions"), "{}", &raw_req[..80.min(raw_req.len())]);
        assert!(raw_req.to_ascii_lowercase().contains("authorization: bearer sk-test"));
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
                    // Simulate proxy / peer abruptly closing before sending a response.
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
