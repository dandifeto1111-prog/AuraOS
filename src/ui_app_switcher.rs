//! AuraOS Minimalist Rust Win+Tab App Switcher
//! - Smooth spring-animated floating pill centered on screen (0ms Win32/D2D overhead when hidden).
//! - Instant 1-tap Win+Tab switches between the active app and the previous window (`index 1`).
//! - Supports Tab / Shift+Tab / Arrow keys / Mouse hover / Enter / Space / Delete (close) / Esc.

use crate::bloom_theme;
use crate::models::{RunningWindow, ShellSettings};
use crate::renderer::{DrawCtx, Rect, TextStyle};
use crate::theme::{self, VectorIcon};

pub const SWITCHER_CARD_W: f32 = 136.0;
pub const SWITCHER_CARD_H: f32 = 116.0;
pub const SWITCHER_CARD_GAP: f32 = 10.0;
pub const SWITCHER_PAD_X: f32 = 20.0;
pub const SWITCHER_H: f32 = 176.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitcherHitKind {
    Focus(isize),
    Close(isize),
}

#[derive(Debug, Clone)]
pub struct SwitcherHit {
    pub id: String,
    pub rect: Rect,
    pub kind: SwitcherHitKind,
}

#[inline]
pub fn card_slot_step() -> f32 {
    SWITCHER_CARD_W + SWITCHER_CARD_GAP
}

/// Computes centered switcher window bounds `(x, y, w, h)` for `count` open windows.
pub fn compute_switcher_bounds(count: usize, screen_w: i32, screen_h: i32) -> (i32, i32, i32, i32) {
    let max_w = (screen_w - 80).clamp(320, 1280);
    let shown = count.max(1) as f32;
    let content_w = shown * SWITCHER_CARD_W
        + (shown - 1.0).max(0.0) * SWITCHER_CARD_GAP
        + SWITCHER_PAD_X * 2.0;
    let min_w = if count == 0 { 320 } else { 280 };
    let w = (content_w.ceil() as i32).clamp(min_w, max_w);
    let h = SWITCHER_H as i32;
    let x = ((screen_w - w) / 2).max(16);
    let y = ((screen_h - h) / 2).max(40);
    (x, y, w, h)
}

/// Orders windows so the active foreground window sits at index `0` (thus first `Win+Tab` highlights `1`).
pub fn ordered_windows(open_windows: &[RunningWindow], active_hwnd: isize) -> Vec<RunningWindow> {
    let mut out: Vec<RunningWindow> = Vec::with_capacity(open_windows.len());
    if active_hwnd != 0 {
        if let Some(fg) = open_windows.iter().find(|w| w.hwnd == active_hwnd) {
            out.push(fg.clone());
        }
    } else if let Some(act) = open_windows.iter().find(|w| w.is_active) {
        out.push(act.clone());
    }
    let first_hwnd = out.first().map(|w| w.hwnd).unwrap_or(0);
    for w in open_windows {
        if w.hwnd != first_hwnd {
            out.push(w.clone());
        }
    }
    out
}

/// Circular wrap-around index stepping.
pub fn step_index(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    let cur = (current % len) as isize;
    let l = len as isize;
    (((cur + delta) % l) + l) as usize % len
}

/// Returns a crisp, user-friendly short app label from `process_name`.
fn short_app_name(win: &RunningWindow) -> String {
    let raw = win.process_name.trim();
    if raw.is_empty() {
        return "Aplicación".to_string();
    }
    let stem = raw
        .strip_suffix(".exe")
        .or_else(|| raw.strip_suffix(".EXE"))
        .unwrap_or(raw);
    let mut chars = stem.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "Aplicación".to_string(),
    }
}

/// Renders the minimalist floating app switcher pill and returns interactive hit boxes.
#[allow(clippy::too_many_arguments)]
pub fn render_app_switcher(
    ctx: &mut DrawCtx,
    settings: &ShellSettings,
    items: &[RunningWindow],
    selected: usize,
    anim_t: f32,
    pill_x: f32,
    scroll_x: f32,
    hovered_id: Option<&str>,
    w: f32,
    h: f32,
) -> Vec<SwitcherHit> {
    let mut hits = Vec::new();
    let t = anim_t.clamp(0.0, 1.0);
    if t <= 0.01 {
        return hits;
    }

    let p = bloom_theme::resolve(settings);
    let scale = 0.94_f32 + 0.06_f32 * t;
    let alpha_scale = t;

    let pad_anim_x = (w * (1.0 - scale)) * 0.5;
    let pad_anim_y = (h * (1.0 - scale)) * 0.5;
    let shell_r = Rect::new(
        pad_anim_x + 2.0,
        pad_anim_y + 2.0,
        (w - pad_anim_x * 2.0 - 4.0).max(60.0),
        (h - pad_anim_y * 2.0 - 4.0).max(40.0),
    );

    let mut shell_bg = p.bg_expanded;
    shell_bg.a = (shell_bg.a.max(0.88) * alpha_scale).clamp(0.0_f32, 0.96_f32);
    let mut shell_border = p.border;
    shell_border.a = (shell_border.a.max(0.28) * alpha_scale).clamp(0.0_f32, 1.0_f32);

    ctx.fill_rrect(shell_r, 22.0, shell_bg);
    ctx.stroke_rrect(shell_r, 22.0, shell_border, 1.2);

    let mut subtle_text = p.text_muted;
    subtle_text.a *= alpha_scale;

    if items.is_empty() {
        let mut primary = p.text;
        primary.a *= alpha_scale;
        ctx.draw_vector_icon(VectorIcon::Maximize, w * 0.5, h * 0.42, 22.0, subtle_text);
        ctx.draw_text_center(
            "No hay ventanas abiertas",
            Rect::new(16.0, h * 0.54, w - 32.0, 22.0),
            TextStyle::Body12Med,
            primary,
        );
        ctx.draw_text_center(
            "Esc salir",
            Rect::new(16.0, h - 24.0, w - 32.0, 16.0),
            TextStyle::Small9Reg,
            subtle_text,
        );
        return hits;
    }

    let step = card_slot_step();
    let card_y = shell_r.y + 16.0;
    let viewport = Rect::new(shell_r.x + 8.0, shell_r.y + 8.0, shell_r.w - 16.0, shell_r.h - 32.0);
    ctx.push_clip(viewport);

    let base_x = shell_r.x + SWITCHER_PAD_X - scroll_x;

    // Animated selection pill gliding smoothly behind the selected app card
    let sel_x = base_x + pill_x;
    let sel_r = Rect::new(sel_x, card_y, SWITCHER_CARD_W, SWITCHER_CARD_H);
    let mut sel_bg = p.accent_soft;
    sel_bg.a = (sel_bg.a.max(0.22_f32) * alpha_scale).clamp(0.0_f32, 0.44_f32);
    let mut sel_border = p.accent;
    sel_border.a = (0.85_f32 * alpha_scale).clamp(0.0_f32, 1.0_f32);
    ctx.fill_rrect(sel_r, 15.0, sel_bg);
    ctx.stroke_rrect(sel_r, 15.0, sel_border, 1.5);

    for (idx, win) in items.iter().enumerate() {
        let x = base_x + idx as f32 * step;
        if x + SWITCHER_CARD_W < shell_r.x || x > shell_r.x + shell_r.w {
            continue;
        }
        let card_r = Rect::new(x, card_y, SWITCHER_CARD_W, SWITCHER_CARD_H);
        let is_selected = idx == selected;
        let card_id = format!("sw_card_{idx}");
        let close_id = format!("sw_close_{idx}");
        let is_hovered =
            hovered_id == Some(card_id.as_str()) || hovered_id == Some(close_id.as_str());

        if !is_selected {
            let mut idle_bg = if is_hovered { p.pill_hover } else { p.pill_bg };
            idle_bg.a = (if is_hovered { 0.65_f32 } else { 0.34_f32 }) * alpha_scale;
            ctx.fill_rrect(card_r, 14.0, idle_bg);
        }

        // App icon well
        let icon_well = Rect::new(x + (SWITCHER_CARD_W - 48.0) * 0.5, card_y + 14.0, 48.0, 48.0);
        let mut well_bg = p.group_bg;
        well_bg.a = (0.78_f32 * alpha_scale).clamp(0.0_f32, 0.90_f32);
        ctx.fill_rrect(icon_well, 12.0, well_bg);

        let icon_r = Rect::new(icon_well.x + 6.0, icon_well.y + 6.0, 36.0, 36.0);
        if win.exe_path.is_empty() || !ctx.draw_app_icon(&win.exe_path, icon_r) {
            ctx.draw_vector_icon(
                VectorIcon::AppGrid,
                icon_well.x + 24.0,
                icon_well.y + 24.0,
                20.0,
                p.accent,
            );
        }

        // Close ('×') button on selected/hovered card
        let close_r = Rect::new(card_r.x + card_r.w - 22.0, card_r.y + 6.0, 16.0, 16.0);
        if is_selected || is_hovered {
            let close_hov = hovered_id == Some(close_id.as_str());
            ctx.fill_rrect(
                close_r,
                8.0,
                if close_hov {
                    theme::CORAL
                } else {
                    theme::rgba(255, 255, 255, 0.14_f32 * alpha_scale)
                },
            );
            ctx.draw_vector_icon(
                VectorIcon::Close,
                close_r.x + 8.0,
                close_r.y + 8.0,
                8.0,
                if close_hov { theme::CRISP_WHITE } else { p.text_muted },
            );
            hits.push(SwitcherHit {
                id: close_id,
                rect: close_r.inset(-3.0, -3.0),
                kind: SwitcherHitKind::Close(win.hwnd),
            });
        }

        // App process short name + window title
        let app_name = short_app_name(win);
        let mut name_col = p.text;
        name_col.a *= alpha_scale;
        ctx.draw_text_center(
            &app_name,
            Rect::new(x + 8.0, card_y + 68.0, SWITCHER_CARD_W - 16.0, 18.0),
            TextStyle::Body11Med,
            name_col,
        );

        let title_txt = if win.title.trim().is_empty() {
            app_name
        } else {
            win.title.trim().to_string()
        };
        let mut title_col = p.text_muted;
        title_col.a *= alpha_scale;
        ctx.draw_text_center(
            &title_txt,
            Rect::new(x + 8.0, card_y + 86.0, SWITCHER_CARD_W - 16.0, 16.0),
            TextStyle::Small9Reg,
            title_col,
        );

        // Minimal status indicator dot (accent if active foreground, muted if minimized)
        if win.is_active || win.is_minimized {
            let mut dot_col = if win.is_active { p.accent } else { p.text_muted };
            dot_col.a *= alpha_scale;
            ctx.fill_circle(x + SWITCHER_CARD_W * 0.5, card_y + SWITCHER_CARD_H - 7.0, 2.2, dot_col);
        }

        hits.push(SwitcherHit {
            id: card_id,
            rect: card_r,
            kind: SwitcherHitKind::Focus(win.hwnd),
        });
    }

    ctx.pop_clip();

    // Subtle footer keyboard hints
    ctx.draw_text_center(
        "Tab / ← → cambiar  ·  Enter abrir  ·  Supr cerrar  ·  Esc salir",
        Rect::new(shell_r.x + 12.0, shell_r.y + shell_r.h - 22.0, shell_r.w - 24.0, 16.0),
        TextStyle::Small9Reg,
        subtle_text,
    );

    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_win(hwnd: isize, proc: &str, active: bool) -> RunningWindow {
        RunningWindow {
            hwnd,
            pid: hwnd as u32,
            title: format!("{proc} window"),
            process_name: format!("{proc}.exe"),
            exe_path: String::new(),
            is_active: active,
            is_minimized: false,
        }
    }

    #[test]
    fn ordered_windows_places_foreground_first_so_first_tab_picks_previous() {
        let wins = vec![
            mk_win(10, "chrome", false),
            mk_win(20, "code", true),
            mk_win(30, "discord", false),
        ];
        let ordered = ordered_windows(&wins, 20);
        assert_eq!(ordered.len(), 3);
        assert_eq!(ordered[0].hwnd, 20);
        assert_eq!(ordered[1].hwnd, 10);
        assert_eq!(ordered[2].hwnd, 30);
    }

    #[test]
    fn step_index_wraps_both_directions() {
        assert_eq!(step_index(0, 3, 1), 1);
        assert_eq!(step_index(2, 3, 1), 0);
        assert_eq!(step_index(0, 3, -1), 2);
        assert_eq!(step_index(1, 3, -1), 0);
        assert_eq!(step_index(0, 0, 1), 0);
    }

    #[test]
    fn compute_switcher_bounds_centers_and_clamps_to_screen() {
        let (x, y, w, h) = compute_switcher_bounds(3, 1920, 1080);
        assert_eq!(h, SWITCHER_H as i32);
        assert!(w >= 3 * SWITCHER_CARD_W as i32);
        assert_eq!(x, (1920 - w) / 2);
        assert_eq!(y, (1080 - h) / 2);

        let (_lx, _ly, lw, _lh) = compute_switcher_bounds(20, 1366, 768);
        assert_eq!(lw, 1280);
    }
}
