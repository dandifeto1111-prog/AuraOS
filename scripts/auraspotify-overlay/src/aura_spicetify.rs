//! Native Spicetify Theme Studio for AuraSpotify (Spotifast).
//! - Real Spicetify `color.ini` parser (`text`, `subtext`, `main`, `sidebar`, `player`, `card`,
//!   `shadow`, `selected-row`, `button`, `button-active`, `tab-active`, `notification`, `misc`).
//! - 10 built-in presets inspired by Spicetify Marketplace + live color editor + `.ini` import.
//! - Persisted atomically in `%LOCALAPPDATA%\AuraShell\spotifast_spicetify_theme.json`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use egui::{Color32, CornerRadius, Margin, Stroke};
use serde::{Deserialize, Serialize};

use crate::theme::{self, Icon, Palette};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HexColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl HexColor {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub fn from_c32(c: Color32) -> Self {
        Self {
            r: c.r(),
            g: c.g(),
            b: c.b(),
        }
    }

    pub fn c32(self) -> Color32 {
        Color32::from_rgb(self.r, self.g, self.b)
    }

    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn parse_hex(raw: &str) -> Option<Self> {
        let s = raw.trim().trim_start_matches('#');
        if s.len() < 6 {
            return None;
        }
        let hex6 = &s[..6];
        let r = u8::from_str_radix(&hex6[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex6[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex6[4..6], 16).ok()?;
        Some(Self { r, g, b })
    }

    pub fn is_dark(self) -> bool {
        let luma = 0.2126 * f32::from(self.r) + 0.7152 * f32::from(self.g) + 0.0722 * f32::from(self.b);
        luma < 140.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpicetifyColors {
    pub main: HexColor,
    pub sidebar: HexColor,
    pub card: HexColor,
    pub player: HexColor,
    pub accent: HexColor,
    pub button_active: HexColor,
    pub text: HexColor,
    pub secondary: HexColor,
    pub outline: HexColor,
    pub danger: HexColor,
    pub dark: bool,
}

impl Default for SpicetifyColors {
    fn default() -> Self {
        PRESETS[1].colors.clone() // Aura Obsidian Glass
    }
}

impl SpicetifyColors {
    pub fn to_palette(&self) -> Palette {
        let base = if self.dark { Palette::dark() } else { Palette::light() };
        let on_accent = if self.accent.is_dark() {
            Color32::WHITE
        } else {
            Color32::from_rgb(0x0A, 0x10, 0x14)
        };
        let card = self.card.c32();
        let main = self.main.c32();
        let hover = card.lerp_to_gamma(self.text.c32(), if self.dark { 0.09 } else { 0.06 });
        let active = card.lerp_to_gamma(self.text.c32(), if self.dark { 0.16 } else { 0.12 });
        let dim = self.secondary.c32().lerp_to_gamma(main, 0.35);
        Palette {
            dark: self.dark,
            window: main,
            panel: self.sidebar.c32(),
            surface: card,
            surface_hover: hover,
            surface_active: active,
            outline: self.outline.c32(),
            text: self.text.c32(),
            secondary: self.secondary.c32(),
            dim,
            accent: self.accent.c32(),
            accent_hover: self.button_active.c32(),
            on_accent,
            danger: self.danger.c32(),
            warning: base.warning,
            overlay: self.player.c32(),
            shadow: base.shadow,
            tint: Color32::TRANSPARENT,
        }
    }
}

#[derive(Clone)]
pub struct PresetDef {
    pub id: &'static str,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub colors: SpicetifyColors,
}

pub const PRESETS: &[PresetDef] = &[
    PresetDef {
        id: "default",
        name: "Spotifast Default",
        subtitle: "Apariencia nativa estándar",
        colors: SpicetifyColors {
            main: HexColor::new(0x0f, 0x11, 0x14),
            sidebar: HexColor::new(0x15, 0x18, 0x1c),
            card: HexColor::new(0x1d, 0x21, 0x27),
            player: HexColor::new(0x22, 0x27, 0x2e),
            accent: HexColor::new(0x1e, 0xd7, 0x60),
            button_active: HexColor::new(0x3c, 0xe8, 0x7a),
            text: HexColor::new(0xf2, 0xf4, 0xf6),
            secondary: HexColor::new(0xa9, 0xb1, 0xbc),
            outline: HexColor::new(0x2a, 0x30, 0x38),
            danger: HexColor::new(0xf5, 0x71, 0x7f),
            dark: true,
        },
    },
    PresetDef {
        id: "aura-obsidian",
        name: "Aura Obsidian Glass",
        subtitle: "Obsidiana profunda + Violeta eléctrico AuraOS",
        colors: SpicetifyColors {
            main: HexColor::new(0x0A, 0x0B, 0x10),
            sidebar: HexColor::new(0x10, 0x12, 0x1A),
            card: HexColor::new(0x17, 0x1A, 0x26),
            player: HexColor::new(0x13, 0x16, 0x22),
            accent: HexColor::new(0x8B, 0x5C, 0xF6),
            button_active: HexColor::new(0xA7, 0x8B, 0xFA),
            text: HexColor::new(0xF4, 0xF5, 0xFA),
            secondary: HexColor::new(0xA2, 0xA9, 0xC0),
            outline: HexColor::new(0x2B, 0x30, 0x45),
            danger: HexColor::new(0xF8, 0x71, 0x71),
            dark: true,
        },
    },
    PresetDef {
        id: "catppuccin-mocha",
        name: "Catppuccin Mocha",
        subtitle: "Pastel oscuro cálido + Lavanda",
        colors: SpicetifyColors {
            main: HexColor::new(0x1E, 0x1E, 0x2E),
            sidebar: HexColor::new(0x18, 0x18, 0x25),
            card: HexColor::new(0x31, 0x32, 0x44),
            player: HexColor::new(0x1E, 0x1E, 0x2E),
            accent: HexColor::new(0xCB, 0xA6, 0xF7),
            button_active: HexColor::new(0xB4, 0xBE, 0xFE),
            text: HexColor::new(0xCD, 0xD6, 0xF4),
            secondary: HexColor::new(0xA6, 0xAD, 0xC8),
            outline: HexColor::new(0x45, 0x47, 0x5A),
            danger: HexColor::new(0xF3, 0x8B, 0xA8),
            dark: true,
        },
    },
    PresetDef {
        id: "dribbblish-dark",
        name: "Dribbblish Dark",
        subtitle: "Minimalismo clásico de Spicetify + Verde Neón",
        colors: SpicetifyColors {
            main: HexColor::new(0x12, 0x12, 0x12),
            sidebar: HexColor::new(0x00, 0x00, 0x00),
            card: HexColor::new(0x1E, 0x1E, 0x1E),
            player: HexColor::new(0x18, 0x18, 0x18),
            accent: HexColor::new(0x1E, 0xD7, 0x60),
            button_active: HexColor::new(0x1D, 0xB9, 0x54),
            text: HexColor::new(0xFF, 0xFF, 0xFF),
            secondary: HexColor::new(0xB3, 0xB3, 0xB3),
            outline: HexColor::new(0x2E, 0x2E, 0x2E),
            danger: HexColor::new(0xE9, 0x45, 0x60),
            dark: true,
        },
    },
    PresetDef {
        id: "comfy",
        name: "Comfy",
        subtitle: "Azul medianoche suave + Cielo eléctrico",
        colors: SpicetifyColors {
            main: HexColor::new(0x10, 0x15, 0x1E),
            sidebar: HexColor::new(0x0B, 0x0F, 0x17),
            card: HexColor::new(0x18, 0x20, 0x2E),
            player: HexColor::new(0x12, 0x18, 0x24),
            accent: HexColor::new(0x60, 0xA5, 0xFA),
            button_active: HexColor::new(0x93, 0xC5, 0xFD),
            text: HexColor::new(0xEB, 0xF0, 0xF8),
            secondary: HexColor::new(0x94, 0xA3, 0xB8),
            outline: HexColor::new(0x26, 0x32, 0x44),
            danger: HexColor::new(0xFB, 0x71, 0x85),
            dark: true,
        },
    },
    PresetDef {
        id: "nord",
        name: "Nord",
        subtitle: "Ártico frío + Escarcha celeste",
        colors: SpicetifyColors {
            main: HexColor::new(0x2E, 0x34, 0x40),
            sidebar: HexColor::new(0x27, 0x2C, 0x36),
            card: HexColor::new(0x3B, 0x42, 0x52),
            player: HexColor::new(0x2E, 0x34, 0x40),
            accent: HexColor::new(0x88, 0xC0, 0xD0),
            button_active: HexColor::new(0x8F, 0xBC, 0xBB),
            text: HexColor::new(0xEC, 0xEF, 0xF4),
            secondary: HexColor::new(0xD8, 0xDE, 0xE9),
            outline: HexColor::new(0x4C, 0x56, 0x6A),
            danger: HexColor::new(0xBF, 0x61, 0x6A),
            dark: true,
        },
    },
    PresetDef {
        id: "tokyo-night",
        name: "Tokyo Night",
        subtitle: "Neón nocturno de Tokio + Azul índigo",
        colors: SpicetifyColors {
            main: HexColor::new(0x1A, 0x1B, 0x26),
            sidebar: HexColor::new(0x16, 0x16, 0x1E),
            card: HexColor::new(0x24, 0x28, 0x3B),
            player: HexColor::new(0x1F, 0x23, 0x35),
            accent: HexColor::new(0x7A, 0xA2, 0xF7),
            button_active: HexColor::new(0xBB, 0x9A, 0xF7),
            text: HexColor::new(0xC0, 0xCA, 0xF5),
            secondary: HexColor::new(0x9A, 0xA5, 0xCE),
            outline: HexColor::new(0x3B, 0x42, 0x61),
            danger: HexColor::new(0xF7, 0x76, 0x8E),
            dark: true,
        },
    },
    PresetDef {
        id: "rose-pine",
        name: "Rosé Pine",
        subtitle: "Satinado pino oscuro + Rosa coral",
        colors: SpicetifyColors {
            main: HexColor::new(0x19, 0x17, 0x24),
            sidebar: HexColor::new(0x1F, 0x1D, 0x2E),
            card: HexColor::new(0x26, 0x23, 0x3A),
            player: HexColor::new(0x1F, 0x1D, 0x2E),
            accent: HexColor::new(0xEB, 0xBC, 0xBA),
            button_active: HexColor::new(0xEA, 0x9A, 0x97),
            text: HexColor::new(0xE0, 0xDE, 0xF4),
            secondary: HexColor::new(0x90, 0x8C, 0xAA),
            outline: HexColor::new(0x40, 0x3D, 0x52),
            danger: HexColor::new(0xEB, 0x6F, 0x92),
            dark: true,
        },
    },
    PresetDef {
        id: "gruvbox-dark",
        name: "Gruvbox Dark",
        subtitle: "Retro cálido terroso + Ámbar dorado",
        colors: SpicetifyColors {
            main: HexColor::new(0x28, 0x28, 0x28),
            sidebar: HexColor::new(0x1D, 0x20, 0x21),
            card: HexColor::new(0x3C, 0x38, 0x36),
            player: HexColor::new(0x32, 0x30, 0x2F),
            accent: HexColor::new(0xFA, 0xBD, 0x2F),
            button_active: HexColor::new(0xFE, 0x80, 0x19),
            text: HexColor::new(0xEB, 0xDB, 0xB2),
            secondary: HexColor::new(0xBD, 0xAE, 0x93),
            outline: HexColor::new(0x50, 0x49, 0x45),
            danger: HexColor::new(0xFB, 0x49, 0x34),
            dark: true,
        },
    },
    PresetDef {
        id: "starry-night",
        name: "StarryNight",
        subtitle: "Noche estrellada cósmica + Magenta brillante",
        colors: SpicetifyColors {
            main: HexColor::new(0x0B, 0x10, 0x21),
            sidebar: HexColor::new(0x08, 0x0C, 0x19),
            card: HexColor::new(0x15, 0x1D, 0x38),
            player: HexColor::new(0x0F, 0x16, 0x2B),
            accent: HexColor::new(0xEC, 0x48, 0x99),
            button_active: HexColor::new(0xF4, 0x72, 0xB6),
            text: HexColor::new(0xF1, 0xF5, 0xF9),
            secondary: HexColor::new(0x94, 0xA3, 0xB8),
            outline: HexColor::new(0x27, 0x35, 0x5E),
            danger: HexColor::new(0xFB, 0x71, 0x85),
            dark: true,
        },
    },
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SpicetifyConfig {
    pub enabled: bool,
    pub preset_id: String,
    pub custom_name: Option<String>,
    pub colors: SpicetifyColors,
}

impl Default for SpicetifyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            preset_id: "default".into(),
            custom_name: None,
            colors: PRESETS[1].colors.clone(),
        }
    }
}

fn config_path() -> Option<PathBuf> {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return Some(PathBuf::from(local).join("AuraShell").join("spotifast_spicetify_theme.json"));
    }
    directories_fallback()
}

fn directories_fallback() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config").join("aurashell").join("spotifast_spicetify_theme.json"))
}

fn load_config() -> SpicetifyConfig {
    let Some(path) = config_path() else {
        return SpicetifyConfig::default();
    };
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<SpicetifyConfig>(&s).ok())
        .unwrap_or_default()
}

fn save_config(cfg: &SpicetifyConfig) {
    let Some(path) = config_path() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string_pretty(cfg) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

static STUDIO: OnceLock<Mutex<SpicetifyConfig>> = OnceLock::new();

fn studio() -> &'static Mutex<SpicetifyConfig> {
    STUDIO.get_or_init(|| Mutex::new(load_config()))
}

pub fn active_palette() -> Option<Palette> {
    if cfg!(test) {
        return None;
    }
    let guard = studio().lock().ok()?;
    if !guard.enabled || guard.preset_id == "default" {
        return None;
    }
    Some(guard.colors.to_palette())
}

/// Parses a Spicetify `color.ini` file into `SpicetifyColors` (uses the first populated section).
pub fn parse_color_ini(content: &str) -> Result<(String, SpicetifyColors), String> {
    let mut sections: BTreeMap<String, BTreeMap<String, HexColor>> = BTreeMap::new();
    let mut current_sec = "Custom".to_string();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && line.len() >= 2 {
            let name = line[1..line.len() - 1].trim();
            if !name.is_empty() {
                current_sec = name.to_string();
            }
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val_token = v.split(';').next().unwrap_or("").trim();
        let val_token = val_token.split_whitespace().next().unwrap_or("");
        if let Some(color) = HexColor::parse_hex(val_token) {
            sections.entry(current_sec.clone()).or_default().insert(key, color);
        }
    }

    let (sec_name, map) = sections
        .into_iter()
        .find(|(_, m)| !m.is_empty())
        .ok_or_else(|| "No se encontraron colores hex válidos en el archivo color.ini".to_string())?;

    let mut out = SpicetifyColors::default();
    if let Some(&c) = map.get("main") {
        out.main = c;
    }
    if let Some(&c) = map.get("sidebar") {
        out.sidebar = c;
    } else {
        out.sidebar = out.main;
    }
    if let Some(&c) = map.get("card") {
        out.card = c;
    } else if let Some(&c) = map.get("selected-row") {
        out.card = c;
    }
    if let Some(&c) = map.get("player") {
        out.player = c;
    } else {
        out.player = out.sidebar;
    }
    if let Some(&c) = map.get("button") {
        out.accent = c;
    } else if let Some(&c) = map.get("tab-active") {
        out.accent = c;
    }
    if let Some(&c) = map.get("button-active") {
        out.button_active = c;
    } else {
        out.button_active = out.accent;
    }
    if let Some(&c) = map.get("text") {
        out.text = c;
    }
    if let Some(&c) = map.get("subtext") {
        out.secondary = c;
    } else if let Some(&c) = map.get("misc") {
        out.secondary = c;
    }
    if let Some(&c) = map.get("misc").or_else(|| map.get("tab-active")) {
        out.outline = c;
    }
    if let Some(&c) = map.get("notification-error") {
        out.danger = c;
    }
    out.dark = out.main.is_dark();
    Ok((sec_name, out))
}

pub fn draw_studio_panel(ui: &mut egui::Ui, palette: &Palette) -> bool {
    let Ok(mut cfg) = studio().lock() else {
        return false;
    };
    let mut dirty = false;

    ui.add_space(10.0);
    theme::text(ui, "Spicetify Theme Studio", theme::bold(18.0), palette.text);
    ui.add_space(4.0);
    theme::text(
        ui,
        "Personaliza AuraSpotify con 10 presets de Spicetify o importa cualquier archivo color.ini.",
        theme::regular(12.5),
        palette.secondary,
    );
    ui.add_space(8.0);

    egui::Frame::new()
        .fill(palette.surface.gamma_multiply(if palette.dark { 0.7 } else { 1.0 }))
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 2))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.checkbox(&mut cfg.enabled, "Activar motor de temas Spicetify").changed() {
                    if cfg.enabled && cfg.preset_id == "default" {
                        cfg.preset_id = PRESETS[1].id.to_string();
                        cfg.colors = PRESETS[1].colors.clone();
                    }
                    dirty = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::soft_button(ui, palette, Some(Icon::Plus), "Importar color.ini", false).clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .add_filter("Spicetify color.ini", &["ini", "txt"])
                            .pick_file()
                        && let Ok(text) = std::fs::read_to_string(&path)
                        && let Ok((sec, cols)) = parse_color_ini(&text)
                    {
                        cfg.enabled = true;
                        cfg.preset_id = "custom".into();
                        cfg.custom_name = Some(sec);
                        cfg.colors = cols;
                        dirty = true;
                    }
                    if cfg.enabled && theme::soft_button(ui, palette, None, "Restaurar Default", false).clicked() {
                        cfg.enabled = false;
                        cfg.preset_id = "default".into();
                        cfg.custom_name = None;
                        dirty = true;
                    }
                });
            });

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                for preset in PRESETS {
                    let active = if preset.id == "default" {
                        !cfg.enabled || cfg.preset_id == "default"
                    } else {
                        cfg.enabled && cfg.preset_id == preset.id
                    };
                    if theme::soft_button(ui, palette, None, preset.name, active).clicked() {
                        if preset.id == "default" {
                            cfg.enabled = false;
                            cfg.preset_id = "default".into();
                        } else {
                            cfg.enabled = true;
                            cfg.preset_id = preset.id.into();
                            cfg.colors = preset.colors.clone();
                        }
                        cfg.custom_name = None;
                        dirty = true;
                    }
                }
            });

            if cfg.enabled {
                ui.add_space(10.0);
                let active_label = cfg
                    .custom_name
                    .as_deref()
                    .or_else(|| PRESETS.iter().find(|p| p.id == cfg.preset_id).map(|p| p.name))
                    .unwrap_or("Personalizado");
                theme::text(
                    ui,
                    format!("Ajuste en vivo ({active_label})"),
                    theme::semibold(13.0),
                    palette.secondary,
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(12.0, 6.0);
                    let mut custom_changed = false;
                    let mut edit_slot = |label: &str, col: &mut HexColor| {
                        let mut srgb = [col.r, col.g, col.b];
                        ui.horizontal(|ui| {
                            if ui.color_edit_button_srgb(&mut srgb).changed() {
                                *col = HexColor::new(srgb[0], srgb[1], srgb[2]);
                                custom_changed = true;
                            }
                            ui.label(label);
                        });
                    };
                    edit_slot("Fondo (main)", &mut cfg.colors.main);
                    edit_slot("Panel (sidebar)", &mut cfg.colors.sidebar);
                    edit_slot("Tarjetas (card)", &mut cfg.colors.card);
                    edit_slot("Acento (button)", &mut cfg.colors.accent);
                    edit_slot("Texto (text)", &mut cfg.colors.text);
                    edit_slot("Borde (outline)", &mut cfg.colors.outline);
                    if custom_changed {
                        cfg.preset_id = "custom".into();
                        dirty = true;
                    }
                });
            }
        });

    if dirty {
        cfg.colors.dark = cfg.colors.main.is_dark();
        save_config(&cfg);
    }
    dirty
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_ini_parses_standard_spicetify_sections() {
        let ini = "
; Catppuccin snippet
[mocha]
text               = CDD6F4
subtext            = A6ADC8
main               = 1E1E2E
sidebar            = #181825
player             = 11111B
card               = 313244
button             = CBA6F7 ; mauve accent
button-active      = B4BEFE
misc               = 45475A
notification-error = F38BA8
";
        let (section, colors) = parse_color_ini(ini).expect("valid ini");
        assert_eq!(section, "mocha");
        assert_eq!(colors.main, HexColor::new(0x1E, 0x1E, 0x2E));
        assert_eq!(colors.sidebar, HexColor::new(0x18, 0x18, 0x25));
        assert_eq!(colors.accent, HexColor::new(0xCB, 0xA6, 0xF7));
        assert_eq!(colors.text, HexColor::new(0xCD, 0xD6, 0xF4));
        assert!(colors.dark);
    }

    #[test]
    fn presets_cover_all_ten_themes_and_compute_palette() {
        assert_eq!(PRESETS.len(), 10);
        for p in PRESETS {
            let pal = p.colors.to_palette();
            assert_eq!(pal.accent, p.colors.accent.c32());
            assert_eq!(pal.window, p.colors.main.c32());
        }
    }
}
