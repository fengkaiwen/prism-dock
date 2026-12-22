use serde::{Deserialize, Serialize};
use std::path::PathBuf;

fn default_is_light() -> bool {
    true
}

fn default_glass_alpha() -> f32 {
    0.86
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            is_light: true,
            glass_alpha: default_glass_alpha(),
            show_agent_in_customer_mode: false,
        }
    }
}

impl UiPreferences {
    fn config_file_path() -> Option<PathBuf> {
        let base = dirs::config_dir().or_else(|| dirs::home_dir().map(|h| h.join(".config")))?;
        Some(base.join("prism-dock").join("ui_prefs.json"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::config_file_path() else {
            return Self::default();
        };
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<UiPreferences>(&s).ok())
            .map(|mut p| {
                p.glass_alpha = p.glass_alpha.clamp(0.42, 0.98);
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
        clamped.glass_alpha = clamped.glass_alpha.clamp(0.42, 0.98);
        if let Ok(json) = serde_json::to_string_pretty(&clamped) {
            let _ = std::fs::write(path, json);
        }
    }
}
