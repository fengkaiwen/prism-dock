//! Dual-mode architecture (Customer Mode vs Operator Mode), Vendor Profile (compile-time
//! embedded or runtime binding code `PRISM-BIND-V1:...`), and Operator Customer Registry.

use crate::agent::config::config_dir;
use crate::ssh_config::user_home_dir;
use base64::Engine as _;
use chrono::Local;
use russh::keys::ssh_key::{Algorithm, HashAlg, LineEnding, PrivateKey, PublicKey};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

include!(concat!(env!("OUT_DIR"), "/embedded_vendor.rs"));

const BINDING_PREFIX: &str = "PRISM-BIND-V1:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AppMode {
    #[default]
    Customer,
    Operator,
}

impl AppMode {
    pub fn label_cn(self) -> &'static str {
        match self {
            AppMode::Customer => "客户模式",
            AppMode::Operator => "运维模式",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CustomerAccessMode {
    #[default]
    Direct,
    JumpHost,
    Relay,
}

impl CustomerAccessMode {
    pub fn label_cn(self) -> &'static str {
        match self {
            CustomerAccessMode::Direct => "公网直连",
            CustomerAccessMode::JumpHost => "跳板机",
            CustomerAccessMode::Relay => "内网中转",
        }
    }
}

/// Service-provider configuration shared with customers (either embedded at compile time or
/// delivered via a binding code).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VendorProfile {
    /// Short stable identifier (`[a-zA-Z0-9_-]{2,32}`), used to tag `authorized_keys`.
    pub vendor_id: String,
    pub vendor_name: String,
    pub contact_info: String,
    /// Operator's OpenSSH public key installed on customer servers when remote assist is enabled.
    pub support_public_key: String,
    /// Relay server settings reserved for P3 reverse-tunnel access (e.g. `47.122.105.145`).
    pub relay_host: String,
    pub relay_port: u16,
    pub relay_user: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_private_key_pem: Option<String>,
    /// Webhooks receiving customer one-click help requests.
    pub help_wecom_webhook: String,
    pub help_dingtalk_webhook: String,
    pub help_dingtalk_secret: String,
    pub help_feishu_webhook: String,
    pub help_feishu_secret: String,
}

impl Default for VendorProfile {
    fn default() -> Self {
        Self {
            vendor_id: "default-ops".to_string(),
            vendor_name: "棱镜运维服务".to_string(),
            contact_info: String::new(),
            support_public_key: String::new(),
            relay_host: String::new(),
            relay_port: 22,
            relay_user: "prism-relay".to_string(),
            relay_private_key_pem: None,
            help_wecom_webhook: String::new(),
            help_dingtalk_webhook: String::new(),
            help_dingtalk_secret: String::new(),
            help_feishu_webhook: String::new(),
            help_feishu_secret: String::new(),
        }
    }
}

impl VendorProfile {
    pub fn marker(&self) -> String {
        format!("prismdock-vendor:{}", self.vendor_id.trim())
    }

    pub fn validate(&self) -> Result<(), String> {
        let vid = self.vendor_id.trim();
        if vid.len() < 2
            || vid.len() > 32
            || !vid
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err("服务商 ID 需为 2~32 位字母、数字、横线或下划线".into());
        }
        if self.vendor_name.trim().is_empty() {
            return Err("服务商名称不能为空".into());
        }
        if self.vendor_name.chars().any(|c| c.is_control())
            || self.contact_info.chars().any(|c| c.is_control())
        {
            return Err("服务商名称或联系方式不能包含换行/控制字符".into());
        }
        self.parse_public_key()?;
        Ok(())
    }

    pub fn parse_public_key(&self) -> Result<PublicKey, String> {
        let trimmed = self.support_public_key.trim();
        if trimmed.is_empty() {
            return Err("缺少服务商远程协助公钥".into());
        }
        if trimmed.contains('\n') || trimmed.contains('\r') {
            return Err("服务商公钥必须为单行 OpenSSH 公钥".into());
        }
        PublicKey::from_openssh(trimmed)
            .map_err(|e| format!("服务商公钥格式无效（需为 OpenSSH 公钥）: {}", e))
    }

    pub fn public_key_fingerprint(&self) -> Result<String, String> {
        let pk = self.parse_public_key()?;
        Ok(pk.fingerprint(HashAlg::Sha256).to_string())
    }

    /// Re-encodes the public key with a clean, deterministic comment `prismdock-vendor:<id>` so
    /// revocation is exact and untrusted comments can never inject options into `authorized_keys`.
    pub fn normalized_authorized_key_line(&self) -> Result<String, String> {
        self.validate()?;
        let mut pk = self.parse_public_key()?;
        pk.set_comment(self.marker());
        pk.to_openssh()
            .map_err(|e| format!("编码服务商公钥失败: {}", e))
    }
}

/// Payload encoded inside a customer binding code (`PRISM-BIND-V1:...`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingPayload {
    pub customer_id: String,
    pub customer_name: String,
    pub profile: VendorProfile,
}

impl BindingPayload {
    pub fn encode_binding_code(&self) -> Result<String, String> {
        self.profile.validate()?;
        if !is_safe_customer_id(&self.customer_id) {
            return Err("客户 ID 需为 2~36 位字母、数字、横线或下划线".into());
        }
        let json = serde_json::to_string(self).map_err(|e| e.to_string())?;
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json.as_bytes());
        Ok(format!("{}{}", BINDING_PREFIX, b64))
    }

    pub fn decode_binding_code(raw: &str) -> Result<Self, String> {
        let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
        let encoded = compact
            .strip_prefix(BINDING_PREFIX)
            .ok_or_else(|| format!("绑定码格式不正确（应以 {} 开头）", BINDING_PREFIX))?;
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(encoded.as_bytes())
            .map_err(|_| "绑定码内容损坏，无法解码（请确认完整复制）".to_string())?;
        let payload: BindingPayload = serde_json::from_slice(&bytes)
            .map_err(|e| format!("绑定码数据结构无效: {}", e))?;
        payload.profile.validate()?;
        if !is_safe_customer_id(&payload.customer_id) {
            return Err("绑定码中的客户 ID 非法".into());
        }
        Ok(payload)
    }
}

pub fn is_safe_customer_id(id: &str) -> bool {
    let s = id.trim();
    s.len() >= 2
        && s.len() <= 36
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Runtime binding persisted on a customer's machine (`~/.config/prism-dock/vendor_binding.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerBinding {
    pub customer_id: String,
    pub customer_name: String,
    pub profile: VendorProfile,
    pub bound_at: String,
    #[serde(default = "default_true")]
    pub assist_enabled_default: bool,
    /// True when loaded from compile-time embedded profile (custom customer installer).
    #[serde(default)]
    pub from_embedded: bool,
}

fn default_true() -> bool {
    true
}

impl CustomerBinding {
    fn file_path() -> Option<PathBuf> {
        config_dir().map(|d| d.join("vendor_binding.json"))
    }

    pub fn from_payload(p: BindingPayload) -> Self {
        Self {
            customer_id: p.customer_id,
            customer_name: p.customer_name,
            profile: p.profile,
            bound_at: Local::now().format("%Y-%m-%d %H:%M").to_string(),
            assist_enabled_default: true,
            from_embedded: false,
        }
    }

    pub fn load_effective() -> Option<Self> {
        if let Some(p) = Self::file_path() {
            if let Ok(raw) = fs::read_to_string(&p) {
                if let Ok(mut b) = serde_json::from_str::<CustomerBinding>(&raw) {
                    b.from_embedded = false;
                    return Some(b);
                }
            }
        }
        if let Some(embedded) = EMBEDDED_VENDOR_PROFILE_JSON {
            if let Ok(profile) = serde_json::from_str::<VendorProfile>(embedded) {
                if profile.validate().is_ok() {
                    return Some(CustomerBinding {
                        customer_id: "embedded-customer".into(),
                        customer_name: "定制客户版".into(),
                        profile,
                        bound_at: "内置".into(),
                        assist_enabled_default: true,
                        from_embedded: true,
                    });
                }
            }
        }
        None
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::file_path().ok_or("无法定位配置目录")?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        write_private_file(&path, &json).map_err(|e| format!("保存服务商绑定失败: {}", e))
    }

    pub fn clear() -> Result<(), String> {
        if let Some(path) = Self::file_path() {
            if path.exists() {
                fs::remove_file(&path).map_err(|e| format!("解除绑定失败: {}", e))?;
            }
        }
        Ok(())
    }
}

/// Operator configuration stored ONLY on the vendor's machine (`~/.config/prism-dock/operator.json`).
/// Presence of this file activates Operator Mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OperatorProfile {
    pub profile: VendorProfile,
    pub support_private_key_path: String,
    /// In Operator Mode, unselected servers default to 60s lightweight health polling so a single
    /// desktop scales comfortably to 100–200 customer servers.
    pub low_freq_polling_enabled: bool,
}

impl Default for OperatorProfile {
    fn default() -> Self {
        Self {
            profile: VendorProfile::default(),
            support_private_key_path: String::new(),
            low_freq_polling_enabled: true,
        }
    }
}

impl OperatorProfile {
    pub fn file_path() -> Option<PathBuf> {
        config_dir().map(|d| d.join("operator.json"))
    }

    pub fn load() -> Option<Self> {
        let path = Self::file_path()?;
        let raw = fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::file_path().ok_or("无法定位配置目录")?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        write_private_file(&path, &json).map_err(|e| format!("保存运维配置失败: {}", e))
    }

    pub fn remove() -> Result<(), String> {
        if let Some(path) = Self::file_path() {
            if path.exists() {
                fs::remove_file(&path).map_err(|e| format!("退出运维模式失败: {}", e))?;
            }
        }
        Ok(())
    }
}

/// Detects the current application mode from local config (`operator.json` present -> Operator).
#[allow(dead_code)]
pub fn detect_app_mode() -> AppMode {
    if OperatorProfile::load().is_some() {
        AppMode::Operator
    } else {
        AppMode::Customer
    }
}

/// Generates a dedicated Ed25519 keypair for the operator's remote-assistance identity under
/// `~/.ssh/id_ed25519_prismdock_vendor_<vendor_id>` (mode 0600).
pub fn generate_operator_support_keypair(vendor_id: &str) -> Result<(PathBuf, String), String> {
    let safe: String = vendor_id
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if safe.len() < 2 {
        return Err("服务商 ID 至少需要 2 个字母或数字".into());
    }
    let ssh_dir = user_home_dir().join(".ssh");
    fs::create_dir_all(&ssh_dir).map_err(|e| format!("创建 ~/.ssh 失败: {}", e))?;
    set_unix_mode(&ssh_dir, 0o700);

    let priv_path = ssh_dir.join(format!("id_ed25519_prismdock_vendor_{}", safe));
    let pub_path = PathBuf::from(format!("{}.pub", priv_path.display()));

    if priv_path.exists() && pub_path.exists() {
        let pub_line = fs::read_to_string(&pub_path)
            .map_err(|e| format!("读取现有服务商公钥失败: {}", e))?;
        return Ok((priv_path, pub_line.trim().to_string()));
    }

    let mut private_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
        .map_err(|e| format!("生成 Ed25519 密钥失败: {}", e))?;
    let comment = format!("prismdock-vendor:{}", safe);
    private_key.set_comment(comment.as_str());
    private_key
        .write_openssh_file(&priv_path, LineEnding::LF)
        .map_err(|e| format!("写入服务商私钥失败: {}", e))?;
    set_unix_mode(&priv_path, 0o600);

    let mut pub_key = private_key.public_key().clone();
    pub_key.set_comment(comment.as_str());
    let pub_line = pub_key
        .to_openssh()
        .map_err(|e| format!("编码公钥失败: {}", e))?;
    fs::write(&pub_path, format!("{}\n", pub_line))
        .map_err(|e| format!("写入服务商公钥失败: {}", e))?;
    set_unix_mode(&pub_path, 0o644);

    Ok((priv_path, pub_line))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomerRecord {
    pub id: String,
    pub name: String,
    pub contact: String,
    pub server_aliases: Vec<String>,
    pub access_mode: CustomerAccessMode,
    pub notes: String,
}

impl Default for CustomerRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            contact: String::new(),
            server_aliases: Vec::new(),
            access_mode: CustomerAccessMode::Direct,
            notes: String::new(),
        }
    }
}

/// Persisted customer directory (`~/.config/prism-dock/customers.json`), used in Operator Mode.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerRegistry {
    #[serde(default)]
    pub customers: Vec<CustomerRecord>,
}

impl CustomerRegistry {
    fn file_path() -> Option<PathBuf> {
        config_dir().map(|d| d.join("customers.json"))
    }

    pub fn load() -> Self {
        Self::file_path()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::file_path().ok_or("无法定位配置目录")?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        write_private_file(&path, &json).map_err(|e| format!("保存客户档案失败: {}", e))
    }

    pub fn upsert(&mut self, mut rec: CustomerRecord) -> Result<(), String> {
        rec.id = rec.id.trim().to_string();
        rec.name = rec.name.trim().to_string();
        if !is_safe_customer_id(&rec.id) {
            return Err("客户 ID 需为 2~36 位字母、数字、横线或下划线".into());
        }
        if rec.name.is_empty() {
            return Err("客户名称不能为空".into());
        }
        // Keep server_alias ownership unique across customers
        for existing in &mut self.customers {
            if existing.id != rec.id {
                existing
                    .server_aliases
                    .retain(|a| !rec.server_aliases.contains(a));
            }
        }
        if let Some(slot) = self.customers.iter_mut().find(|c| c.id == rec.id) {
            *slot = rec;
        } else {
            self.customers.push(rec);
        }
        Ok(())
    }

    pub fn remove(&mut self, customer_id: &str) {
        self.customers.retain(|c| c.id != customer_id);
    }

    pub fn assign_server(&mut self, customer_id: Option<&str>, alias: &str) {
        for c in &mut self.customers {
            c.server_aliases.retain(|a| a != alias);
        }
        if let Some(cid) = customer_id {
            if let Some(c) = self.customers.iter_mut().find(|c| c.id == cid) {
                if !c.server_aliases.iter().any(|a| a == alias) {
                    c.server_aliases.push(alias.to_string());
                }
            }
        }
    }

    #[allow(dead_code)]
    pub fn customer_for_alias(&self, alias: &str) -> Option<&CustomerRecord> {
        self.customers
            .iter()
            .find(|c| c.server_aliases.iter().any(|a| a == alias))
    }
}

/// Snapshot of runtime mode & vendor state delivered from backend to UI.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorRuntimeState {
    pub mode: AppMode,
    pub operator: Option<OperatorProfile>,
    pub customer_binding: Option<CustomerBinding>,
    pub customers: CustomerRegistry,
}

impl VendorRuntimeState {
    pub fn load_from_disk() -> Self {
        let operator = OperatorProfile::load();
        let mode = if operator.is_some() {
            AppMode::Operator
        } else {
            AppMode::Customer
        };
        let customer_binding = CustomerBinding::load_effective();
        let customers = CustomerRegistry::load();
        Self {
            mode,
            operator,
            customer_binding,
            customers,
        }
    }

    /// Active vendor profile for remote-assist checks/toggles (customer's bound vendor, or
    /// operator's own profile when testing in operator mode).
    pub fn active_vendor_profile(&self) -> Option<&VendorProfile> {
        match self.mode {
            AppMode::Customer => self.customer_binding.as_ref().map(|b| &b.profile),
            AppMode::Operator => self
                .operator
                .as_ref()
                .map(|o| &o.profile)
                .filter(|p| p.validate().is_ok()),
        }
    }
}

fn write_private_file(path: &Path, content: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        let mut f = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(content.as_bytes())?;
        drop(f);
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        if fs::rename(&tmp, path).is_err() {
            let _ = fs::remove_file(&tmp);
            let mut f = fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(path)?;
            f.write_all(content.as_bytes())?;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, content)
    }
}

fn set_unix_mode(_path: &Path, _mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(_path, fs::Permissions::from_mode(_mode));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pubkey() -> String {
        PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
            .unwrap()
            .public_key()
            .to_openssh()
            .unwrap()
    }

    #[test]
    fn binding_code_roundtrip_and_marker_normalization() {
        let pk = sample_pubkey();
        let profile = VendorProfile {
            vendor_id: "feng-ops".into(),
            vendor_name: "小风运维".into(),
            contact_info: "微信: feng_ops".into(),
            support_public_key: format!("{} arbitrary-comment", pk),
            relay_host: "47.122.105.145".into(),
            relay_port: 22,
            relay_user: "prism-relay".into(),
            ..Default::default()
        };
        assert!(profile.public_key_fingerprint().unwrap().starts_with("SHA256:"));
        let normalized = profile.normalized_authorized_key_line().unwrap();
        assert!(normalized.ends_with(" prismdock-vendor:feng-ops"));
        assert!(!normalized.contains("arbitrary-comment"));

        let payload = BindingPayload {
            customer_id: "cust-star01".into(),
            customer_name: "星辰餐饮".into(),
            profile: profile.clone(),
        };
        let code = payload.encode_binding_code().unwrap();
        assert!(code.starts_with("PRISM-BIND-V1:"));

        // Line breaks or spaces pasted from WeChat still decode cleanly
        let wrapped = format!("  {}\n  ", code);
        let decoded = BindingPayload::decode_binding_code(&wrapped).unwrap();
        assert_eq!(decoded, payload);

        // Tampered code fails cleanly
        assert!(BindingPayload::decode_binding_code("PRISM-BIND-V1:!!!bad").is_err());
        assert!(BindingPayload::decode_binding_code("wrong-prefix").is_err());
    }

    #[test]
    fn vendor_profile_rejects_bad_ids_and_multiline_keys() {
        let mut p = VendorProfile::default();
        p.vendor_id = "bad id!".into();
        p.support_public_key = sample_pubkey();
        assert!(p.validate().is_err());

        p.vendor_id = "good-id".into();
        p.support_public_key = format!("{}\ncommand=\"evil\"", sample_pubkey());
        assert!(p.validate().is_err());
    }

    #[test]
    fn customer_registry_assignment_is_exclusive() {
        let mut reg = CustomerRegistry::default();
        reg.upsert(CustomerRecord {
            id: "c1".into(),
            name: "客户甲".into(),
            server_aliases: vec!["srv-a".into()],
            ..Default::default()
        })
        .unwrap();
        reg.upsert(CustomerRecord {
            id: "c2".into(),
            name: "客户乙".into(),
            server_aliases: vec!["srv-a".into(), "srv-b".into()],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(reg.customer_for_alias("srv-a").unwrap().id, "c2");
        assert!(reg.customers[0].server_aliases.is_empty());

        reg.assign_server(Some("c1"), "srv-b");
        assert_eq!(reg.customer_for_alias("srv-b").unwrap().id, "c1");
        reg.assign_server(None, "srv-b");
        assert!(reg.customer_for_alias("srv-b").is_none());
    }
}
