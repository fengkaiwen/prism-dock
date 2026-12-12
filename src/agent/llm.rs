//! Model access through the open-source `rig-core` provider layer (OpenAI Chat Completions
//! compatible endpoint with a user-supplied base URL / key / optional proxy).

use crate::agent::config::AgentSettings;
use futures::future::BoxFuture;
use rig_core::completion::{CompletionRequest, CompletionResponse};
use rig_core::providers::openai::{OpenAIConfig, Route};
use rig_core::Model;
use rig_reqwest::{reqwest, ReqwestClient};
use std::sync::Arc;
use std::time::Duration;

pub trait ChatModel: Send + Sync {
    fn complete(&self, req: CompletionRequest) -> BoxFuture<'static, Result<CompletionResponse, String>>;
}

pub type ModelFactory =
    Arc<dyn Fn(&AgentSettings, &str) -> Result<Arc<dyn ChatModel>, String> + Send + Sync>;

pub struct RigChatModel {
    model: Model<rig_core::providers::openai::wire::OpenAiWire>,
}

impl ChatModel for RigChatModel {
    fn complete(&self, req: CompletionRequest) -> BoxFuture<'static, Result<CompletionResponse, String>> {
        let fut = self.model.call(req);
        Box::pin(async move { fut.await.map_err(|e| format!("模型调用失败: {}", e)) })
    }
}

pub fn build_model(settings: &AgentSettings, api_key: &str) -> Result<RigChatModel, String> {
    let base_url = settings.base_url.trim().trim_end_matches('/');
    if base_url.is_empty() || settings.model.trim().is_empty() {
        return Err("请先在设置中填写 Base URL 与模型名".to_string());
    }
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .connect_timeout(Duration::from_secs(15));
    let proxy = settings.proxy.trim();
    if !proxy.is_empty() {
        builder = builder.proxy(reqwest::Proxy::all(proxy).map_err(|e| format!("代理地址无效: {}", e))?);
    }
    let http = builder.build().map_err(|e| format!("初始化 HTTP 客户端失败: {}", e))?;
    let client = OpenAIConfig::new(api_key.to_string())
        .with_route(Route::Chat)
        .with_base_url(base_url.to_string())
        .connect(ReqwestClient::from(http));
    Ok(RigChatModel {
        model: client.completion(settings.model.trim().to_string()),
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
}
