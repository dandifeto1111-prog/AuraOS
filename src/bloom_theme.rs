//! Native Direct2D port of little-systems/bloom's theme engine (`src/theme.ts` + `EdgeSurface.css`).
//! Supports Adaptive (live Material You / Wallpaper seed), Dark, Light, and Custom Hex+HSL themes
//! with configurable opacity, saturation, brightness, and specular Edge Shine rim tokens.

use crate::models::ShellSettings;
use crate::theme::{self, hsl_to_color, parse_hex_rgb, rgb, rgb_to_hsl, rgba, with_alpha};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

#[derive(Debug, Clone, Copy)]
pub struct BloomPalette {
    pub bg: D2D1_COLOR_F,
    pub bg_expanded: D2D1_COLOR_F,
    pub surface_solid: D2D1_COLOR_F,
    pub group_bg: D2D1_COLOR_F,
    pub pill_bg: D2D1_COLOR_F,
    pub pill_hover: D2D1_COLOR_F,
    pub text: D2D1_COLOR_F,
    pub text_muted: D2D1_COLOR_F,
    pub border: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    pub accent_soft: D2D1_COLOR_F,
    pub edge_line: D2D1_COLOR_F,
    pub edge_side_light: D2D1_COLOR_F,
    pub edge_highlight: D2D1_COLOR_F,
    pub is_light: bool,
}

#[inline]
fn finite_clamp(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() { v.clamp(lo, hi) } else { fallback }
}

#[inline]
fn lerp_color(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32, alpha: f32) -> D2D1_COLOR_F {
    let k = finite_clamp(t, 0.0, 1.0, 0.0);
    D2D1_COLOR_F {
        r: a.r + (b.r - a.r) * k,
        g: a.g + (b.g - a.g) * k,
        b: a.b + (b.b - a.b) * k,
        a: finite_clamp(alpha, 0.0, 1.0, 1.0),
    }
}

pub fn resolve(settings: &ShellSettings) -> BloomPalette {
    let op = finite_clamp(settings.bloom_theme_opacity, 0.25, 1.0, 0.86);
    let op_exp = finite_clamp(op + 0.12, 0.35, 1.0, 0.96);
    let sat = finite_clamp(settings.bloom_theme_saturation, 0.0, 1.0, 0.50);
    let bri = finite_clamp(settings.bloom_theme_brightness, 0.05, 0.92, 0.14);
    let mode = settings.bloom_theme_mode.trim().to_ascii_lowercase();

    let aura_pal = theme::pal();

    let (surface_solid, accent, is_light) = match mode.as_str() {
        "light" => (
            rgb(248, 248, 252),
            rgb(0, 122, 255),
            true,
        ),
        "custom" => {
            let custom_rgb = parse_hex_rgb(&settings.bloom_theme_color).unwrap_or((124, 92, 255));
            let (h, _, _) = rgb_to_hsl(custom_rgb.0, custom_rgb.1, custom_rgb.2);
            let solid = hsl_to_color(h, sat, bri, 1.0);
            let acc = rgb(custom_rgb.0, custom_rgb.1, custom_rgb.2);
            (solid, acc, bri > 0.55)
        }
        "adaptive" => {
            let seed = aura_pal.seed_rgb;
            let (h, s_raw, _) = rgb_to_hsl(seed.0, seed.1, seed.2);
            let eff_sat = if s_raw < 0.08 { 0.04 } else { sat };
            let solid = hsl_to_color(h, eff_sat, bri, 1.0);
            (solid, aura_pal.accent_light, bri > 0.55)
        }
        _ => (
            rgb(10, 10, 14),
            aura_pal.accent_light,
            false,
        ),
    };

    let bg = with_alpha(surface_solid, op);
    let bg_expanded = if is_light && mode == "light" {
        rgba(245, 245, 249, op_exp)
    } else {
        with_alpha(surface_solid, op_exp)
    };

    let (group_bg, pill_bg, pill_hover, text, text_muted, border) = if is_light {
        (
            rgba(0, 0, 0, 0.055),
            rgba(0, 0, 0, 0.075),
            rgba(0, 0, 0, 0.13),
            rgb(28, 28, 30),
            rgba(28, 28, 30, 0.65),
            rgba(0, 0, 0, 0.14),
        )
    } else {
        (
            rgba(255, 255, 255, 0.06),
            rgba(255, 255, 255, 0.085),
            rgba(255, 255, 255, 0.145),
            rgb(250, 251, 254),
            rgba(255, 255, 255, 0.64),
            rgba(255, 255, 255, 0.13),
        )
    };

    // Specular edge-shine contour stops ported from EdgeSurface.css:
    //   --surface-line (18% edge), --surface-side-light (+5% light), --surface-highlight (+14% light)
    let (rim_target, rim_alpha_base) = if is_light {
        (rgb(0, 0, 0), 0.24)
    } else {
        (rgb(255, 255, 255), 0.42)
    };
    let line_col = lerp_color(surface_solid, accent, 0.16, rim_alpha_base * 0.72);
    let side_col = lerp_color(line_col, rim_target, 0.22, rim_alpha_base * 0.85);
    let hi_col = lerp_color(line_col, rim_target, 0.48, rim_alpha_base);

    let accent_soft = with_alpha(accent, if is_light { 0.18 } else { 0.22 });

    BloomPalette {
        bg,
        bg_expanded,
        surface_solid,
        group_bg,
        pill_bg,
        pill_hover,
        text,
        text_muted,
        border,
        accent,
        accent_soft,
        edge_line: line_col,
        edge_side_light: side_col,
        edge_highlight: hi_col,
        is_light,
    }
}
