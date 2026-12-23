//! Agent model settings (non-secret JSON) + API key storage (OS keyring with plaintext fallback).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const KEYRING_SERVICE: &str = "prism-dock";
pub const KEYRING_USER: &str = "agent-api-key";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub base_url: &'static str,
    pub model: &'static str,
}

pub const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset { id: "deepseek", label: "DeepSeek", base_url: "https://api.deepseek.com/v1", model: "deepseek-chat" },
    ProviderPreset { id: "qwen", label: "通义千问", base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1", model: "qwen-plus" },
    ProviderPreset { id: "moonshot", label: "Kimi", base_url: "https://api.moonshot.cn/v1", model: "kimi-k2-turbo-preview" },
    ProviderPreset { id: "zhipu", label: "智谱 GLM", base_url: "https://open.bigmodel.cn/api/paas/v4", model: "glm-4.6" },
    ProviderPreset { id: "openai", label: "OpenAI", base_url: "https://api.openai.com/v1", model: "gpt-4o-mini" },
    ProviderPreset { id: "ollama", label: "Ollama 本地", base_url: "http://127.0.0.1:11434/v1", model: "qwen2.5:7b" },
    ProviderPreset { id: "custom", label: "自定义", base_url: "", model: "" },
];

pub fn preset_by_id(id: &str) -> Option<&'static ProviderPreset> {
    PROVIDER_PRESETS.iter().find(|p| p.id == id)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSettings {
    #[serde(default)]
    pub preset: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    /// Optional explicit HTTP(S) proxy, e.g. `http://127.0.0.1:7897`. Empty = system proxy.
    #[serde(default)]
    pub proxy: String,
    /// Only used when the OS keyring is unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plaintext_api_key: Option<String>,
}

impl Default for AgentSettings {
    fn default() -> Self {
        let p = PROVIDER_PRESETS[0];
        Self {
            preset: p.id.to_string(),
            base_url: p.base_url.to_string(),
            model: p.model.to_string(),
            proxy: String::new(),
            plaintext_api_key: None,
        }
    }
}

pub fn config_dir() -> Option<PathBuf> {
    let base = dirs::config_dir().or_else(|| dirs::home_dir().map(|h| h.join(".config")))?;
    Some(base.join("prism-dock"))
}

impl AgentSettings {
    fn file_path() -> Option<PathBuf> {
        config_dir().map(|d| d.join("agent.json"))
    }

    pub fn from_json(s: &str) -> Self {
        serde_json::from_str(s).unwrap_or_default()
    }

    pub fn load() -> Self {
        Self::file_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|s| Self::from_json(&s))
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::file_path().ok_or("无法定位配置目录")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        write_private_file(&path, &json).map_err(|e| format!("写入 agent.json 失败: {}", e))
    }

}

/// Writes `content` to `path` with mode `0600` on Unix (important when `plaintext_api_key` fallback is used).
fn write_private_file(path: &std::path::Path, content: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(content.as_bytes())?;
        drop(f);
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(path)?;
            f.write_all(content.as_bytes())?;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, content)
    }
}

/// Keyring first, plaintext fallback.
/// Keyring access runs on a dedicated std thread so its blocking Linux D-Bus connect
/// never attempts a nested tokio `block_on` when called from an async runtime thread.
pub fn load_api_key(settings: &AgentSettings) -> Option<String> {
    let from_keyring = std::thread::spawn(|| {
        keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
            .and_then(|e| e.get_password())
            .ok()
            .filter(|k| !k.is_empty())
    })
    .join()
    .ok()
    .flatten();
    from_keyring.or_else(|| settings.plaintext_api_key.clone().filter(|k| !k.is_empty()))
}

/// Stores the key; returns `Ok(true)` when the OS keyring was used, `Ok(false)` for plaintext fallback.
/// An empty key clears both locations.
pub fn store_api_key(settings: &mut AgentSettings, key: &str) -> Result<bool, String> {
    let key = key.trim();
    if key.is_empty() {
        let _ = std::thread::spawn(|| {
            if let Ok(e) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER) {
                let _ = e.delete_credential();
            }
        })
        .join();
        settings.plaintext_api_key = None;
        return Ok(true);
    }
    let key_owned = key.to_string();
    let result = std::thread::spawn(move || {
        keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
            .and_then(|e| e.set_password(&key_owned))
            .map_err(|e| e.to_string())
    })
    .join();
    match result {
        Ok(Ok(())) => {
            settings.plaintext_api_key = None;
            Ok(true)
        }
        Ok(Err(err)) => {
            tracing::warn!("系统凭据库不可用，API Key 改为明文保存: {}", err);
            settings.plaintext_api_key = Some(key.to_string());
            Ok(false)
        }
        Err(_) => {
            tracing::warn!("系统凭据库线程异常退出，API Key 改为明文保存");
            settings.plaintext_api_key = Some(key.to_string());
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_json() {
        let s = AgentSettings {
            preset: "qwen".into(),
            base_url: "https://x/v1".into(),
            model: "m".into(),
            proxy: "http://127.0.0.1:7897".into(),
            plaintext_api_key: None,
        };
        let json = serde_json::to_string(&s).unwrap();
        assert!(!json.contains("plaintext_api_key"));
        assert_eq!(AgentSettings::from_json(&json), s);
        assert_eq!(AgentSettings::from_json("not json"), AgentSettings::default());
        assert_eq!(AgentSettings::from_json("{}").preset, "");
    }

    #[test]
    fn presets_have_valid_urls() {
        for p in PROVIDER_PRESETS {
            if p.id == "custom" {
                continue;
            }
            assert!(p.base_url.starts_with("http"), "{}", p.id);
            assert!(!p.base_url.ends_with('/'), "{}", p.id);
            assert!(!p.model.is_empty(), "{}", p.id);
        }
        assert!(preset_by_id("deepseek").is_some());
    }

    #[cfg(unix)]
    #[test]
    fn write_private_file_uses_mode_600() {
        use std::os::unix::fs::PermissionsExt;
        let p = std::env::temp_dir().join(format!(
            "prism-dock-agent-cfg-{}-{}.json",
            std::process::id(),
            rand::random::<u64>()
        ));
        write_private_file(&p, r#"{"plaintext_api_key":"secret"}"#).unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        let _ = std::fs::remove_file(&p);
        assert_eq!(mode, 0o600);
    }
}
