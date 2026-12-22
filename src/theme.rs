use iced::{Color, Shadow, Vector};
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
    /// Range 0.42 ..= 0.98 (controls Liquid Glass frosting opacity over Wayland transparent window)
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
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }

    pub fn toggle_light_dark(&mut self) {
        self.is_light = !self.is_light;
        self.save();
    }
}

/// Complete resolved semantic color tokens for macOS Classic (Light & Dark) with Liquid Glass translucency.
#[derive(Debug, Clone, Copy)]
pub struct GlassPalette {
    pub is_light: bool,
    pub window_base: Color,
    pub sidebar_bg: Color,
    pub titlebar_bg: Color,
    pub card_bg: Color,
    pub card_hover_bg: Color,
    pub card_active_bg: Color,
    pub subtle_row_bg: Color,
    pub popover_bg: Color,
    pub modal_scrim: Color,
    pub input_bg: Color,
    pub code_bg: Color,
    pub border: Color,
    pub border_specular: Color,
    pub grid_line: Color,
    pub fg: Color,
    pub fg_secondary: Color,
    pub fg_muted: Color,
    pub primary: Color,
    pub primary_fg: Color,
    pub success: Color,
    pub warning: Color,
    pub destructive: Color,
    pub data_1: Color,
    pub data_2: Color,
    pub data_3: Color,
    pub data_4: Color,
    pub data_5: Color,
    pub shadow_color: Color,
}

impl GlassPalette {
    pub fn resolve(prefs: &UiPreferences) -> Self {
        let a = prefs.glass_alpha.clamp(0.42, 0.98);
        let is_light = prefs.is_light;

        // Authentic GPUI Kit `macOS Classic Light` & `macOS Classic Dark` semantic tokens
        let (
            bg_hex,
            fg_hex,
            card_hex,
            pop_hex,
            pri_hex,
            pri_fg_hex,
            sec_hex,
            muted_fg_hex,
            border_hex,
            side_hex,
            code_hex,
            ok_hex,
            warn_hex,
            err_hex,
            d1_hex,
            d2_hex,
            d3_hex,
            d4_hex,
            d5_hex,
        ) = if is_light {
            (
                0xF2F3F7, 0x111827, 0xFFFFFF, 0xFFFFFF, 0x0060DE, 0xFFFFFF, 0xE5E7EB, 0x525866,
                0xCBD5E1, 0xF5F6FA, 0xF8FAFC, 0x16A34A, 0xCA8A04, 0xDC2626, 0x0284C7, 0x0060DE,
                0x16A34A, 0xD97706, 0x9333EA,
            )
        } else {
            (
                0x131313, 0xF0F0F2, 0x1C1C1E, 0x1C1C1E, 0x0A84FF, 0xFFFFFF, 0x2C2C2E, 0x9D9DA3,
                0x38383A, 0x18181A, 0x101012, 0x30D158, 0xFFD60A, 0xFF453A, 0x32ADE6, 0x0A84FF,
                0x30D158, 0xFF9F0A, 0xBF5AF2,
            )
        };

        let primary = hex_rgb(pri_hex);
        let primary_fg = hex_rgb(pri_fg_hex);

        let win_alpha = (a * 0.72).clamp(0.30, 0.92);
        let side_alpha = (a * 0.86).clamp(0.45, 0.95);
        let card_alpha = (a * 0.84).clamp(0.46, 0.95);
        let hover_alpha = (card_alpha + 0.08).min(0.97);
        let pop_alpha = (a + 0.16).clamp(0.88, 0.98);

        let fg = hex_rgb(fg_hex);
        let muted = hex_rgb(muted_fg_hex);
        let fg_secondary = blend_rgb(fg, muted, 0.45);

        let raw_border = hex_rgb(border_hex);
        let border = with_alpha(raw_border, if is_light { 0.72 } else { 0.65 });
        let border_specular = if is_light {
            Color::from_rgba(1.0, 1.0, 1.0, 0.85)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.14)
        };

        let grid_line = if is_light {
            Color::from_rgba(0.06, 0.09, 0.16, 0.045)
        } else {
            Color::from_rgba(0.85, 0.92, 1.0, 0.04)
        };

        let shadow_color = if is_light {
            Color::from_rgba(0.06, 0.09, 0.16, 0.08)
        } else {
            Color::from_rgba(0.0, 0.0, 0.0, 0.30)
        };

        Self {
            is_light,
            window_base: with_alpha(hex_rgb(bg_hex), win_alpha),
            sidebar_bg: with_alpha(hex_rgb(side_hex), side_alpha),
            titlebar_bg: with_alpha(hex_rgb(card_hex), side_alpha),
            card_bg: with_alpha(hex_rgb(card_hex), card_alpha),
            card_hover_bg: with_alpha(hex_rgb(sec_hex), hover_alpha),
            card_active_bg: with_alpha(blend_rgb(hex_rgb(card_hex), primary, 0.14), hover_alpha),
            subtle_row_bg: with_alpha(
                hex_rgb(sec_hex),
                if is_light {
                    (a * 0.42).clamp(0.22, 0.55)
                } else {
                    (a * 0.48).clamp(0.24, 0.60)
                },
            ),
            popover_bg: with_alpha(hex_rgb(pop_hex), pop_alpha),
            modal_scrim: if is_light {
                Color::from_rgba(0.06, 0.09, 0.16, 0.32)
            } else {
                Color::from_rgba(0.02, 0.03, 0.06, 0.58)
            },
            input_bg: with_alpha(
                hex_rgb(bg_hex),
                if is_light {
                    0.82
                } else {
                    (a * 0.78).clamp(0.45, 0.90)
                },
            ),
            code_bg: with_alpha(hex_rgb(code_hex), (a + 0.12).clamp(0.75, 0.96)),
            border,
            border_specular,
            grid_line,
            fg,
            fg_secondary,
            fg_muted: muted,
            primary,
            primary_fg,
            success: hex_rgb(ok_hex),
            warning: hex_rgb(warn_hex),
            destructive: hex_rgb(err_hex),
            data_1: hex_rgb(d1_hex),
            data_2: hex_rgb(d2_hex),
            data_3: hex_rgb(d3_hex),
            data_4: hex_rgb(d4_hex),
            data_5: hex_rgb(d5_hex),
            shadow_color,
        }
    }

    pub fn card_shadow(&self) -> Shadow {
        Shadow {
            color: self.shadow_color,
            offset: Vector::new(0.0, 6.0),
            blur_radius: 18.0,
        }
    }

    pub fn modal_shadow(&self) -> Shadow {
        Shadow {
            color: with_alpha(self.shadow_color, if self.is_light { 0.18 } else { 0.55 }),
            offset: Vector::new(0.0, 14.0),
            blur_radius: 36.0,
        }
    }
}

pub const fn hex_rgb(hex: u32) -> Color {
    let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
    let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
    let b = (hex & 0xFF) as f32 / 255.0;
    Color::from_rgb(r, g, b)
}

pub const fn with_alpha(mut c: Color, a: f32) -> Color {
    c.a = a;
    c
}

pub fn blend_rgb(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color::from_rgba(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
        a.a + (b.a - a.a) * t,
    )
}
