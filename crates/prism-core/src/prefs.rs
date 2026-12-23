use serde::{Deserialize, Serialize};
use std::path::PathBuf;

fn default_is_light() -> bool {
    true
}

fn default_glass_alpha() -> f32 {
    0.86
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiPreferences {
    /// `true` = macOS Classic Light (default), `false` = macOS Classic Dark
    #[serde(default = "default_is_light")]
    pub is_light: bool,
    /// Range 0.42 ..= 0.98 (controls Liquid Glass frosting opacity)
    #[serde(default = "default_glass_alpha")]
    pub glass_alpha: f32,
    /// In Customer Mode, hide the AI Ops Assistant button by default unless opted in or configured.
    #[serde(default)]
    pub show_agent_in_customer_mode: bool,
    /// Manually selected view mode (`"simple"` or `"pro"`).
    /// `None` uses the mode default: Customer Mode -> `"simple"`, Operator Mode -> `"pro"`.
    #[serde(default)]
    pub preferred_view_mode: Option<String>,
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            is_light: true,
            glass_alpha: default_glass_alpha(),
            show_agent_in_customer_mode: false,
            preferred_view_mode: None,
        }
    }
}

impl UiPreferences {
    fn config_file_path() -> Option<PathBuf> {
        let base = dirs::config_dir().or_else(|| dirs::home_dir().map(|h| h.join(".config")))?;
        Some(base.join("prism-dock").join("ui_prefs.json"))
    }

    pub fn normalize(&mut self) {
        self.glass_alpha = self.glass_alpha.clamp(0.42, 0.98);
        self.preferred_view_mode = match self.preferred_view_mode.as_deref() {
            Some("simple") => Some("simple".to_string()),
            Some("pro") => Some("pro".to_string()),
            _ => None,
        };
    }

    pub fn load() -> Self {
        let Some(path) = Self::config_file_path() else {
            return Self::default();
        };
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<UiPreferences>(&s).ok())
            .map(|mut p| {
                p.normalize();
                p
            })
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::config_file_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut clamped = self.clone();
        clamped.normalize();
        if let Ok(json) = serde_json::to_string_pretty(&clamped) {
            let _ = std::fs::write(path, json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_json_without_preferred_view_mode_deserializes_cleanly() {
        let raw = r#"{"is_light":false,"glass_alpha":0.90,"show_agent_in_customer_mode":true}"#;
        let mut prefs: UiPreferences = serde_json::from_str(raw).unwrap();
        prefs.normalize();
        assert!(!prefs.is_light);
        assert!((prefs.glass_alpha - 0.90).abs() < 1e-6);
        assert!(prefs.show_agent_in_customer_mode);
        assert_eq!(prefs.preferred_view_mode, None);
    }

    #[test]
    fn normalize_sanitizes_view_mode_and_clamps_alpha() {
        let mut prefs = UiPreferences {
            is_light: true,
            glass_alpha: 1.5,
            show_agent_in_customer_mode: false,
            preferred_view_mode: Some("invalid".into()),
        };
        prefs.normalize();
        assert!((prefs.glass_alpha - 0.98).abs() < 1e-6);
        assert_eq!(prefs.preferred_view_mode, None);

        prefs.preferred_view_mode = Some("simple".into());
        prefs.normalize();
        assert_eq!(prefs.preferred_view_mode.as_deref(), Some("simple"));

        prefs.preferred_view_mode = Some("pro".into());
        prefs.normalize();
        assert_eq!(prefs.preferred_view_mode.as_deref(), Some("pro"));
    }
}
