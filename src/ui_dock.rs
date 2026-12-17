//! AuraOS v4.5 macOS-Style Parabolic Magnification Dock + Live Preview Targets + Genie Coordinates
//! - True macOS parabolic magnification wave: hovered icon grows smoothly to 1.42x while
//!   neighboring icons ripple gently upward/outward with zero overlap!
//! - Tight-bounds capsule + minimal iPhone/Android Home-Indicator Notch ("Muesquita") when auto-hidden
//!   (`SW_HIDE` when tucked -> ZERO click-blocking transparent air!).
//! - Crisp embedded squircle icons for ALL 8 AuraOS binaries + native Windows apps!

use crate::models::{app_data_dir, CustomItemsStore};
use crate::renderer::{DrawCtx, Rect};
use crate::theme::{self, VectorIcon};
use crate::ui_state::{Action, AppState, HitRegion};
use crate::ui_topbar::TOPBAR_HEIGHT;

/// Includes +22px magnification headroom on the inner desktop edge ONLY while visible!
pub const DOCK_THICKNESS: f32 = 96.0;
pub const NOTCH_LONG_BOTTOM: i32 = 132;
pub const NOTCH_LONG_LEFT: i32 = 112;
pub const NOTCH_THICK: i32 = 14;

pub(crate) struct DockEntry {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) process_name: String,
    pub(crate) tooltip: String,
    pub(crate) icon_path: String,
    pub(crate) target: String,
    pub(crate) fallback: VectorIcon,
    pub(crate) is_running: bool,
    pub(crate) is_active: bool,
    pub(crate) is_minimized: bool,
    pub(crate) hwnd: isize,
    pub(crate) pid: u32,
    pub(crate) action: Action,
}

pub(crate) fn resolve_aura_exe(bin_name: &str) -> String {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    for d in [exe_dir, Some(app_data_dir())].into_iter().flatten() {
        let p = d.join(bin_name);
        if p.exists() {
            return p.to_string_lossy().to_string();
        }
    }
    String::new()
}

fn aura_fallback_icon(proc_name: &str) -> VectorIcon {
    match proc_name.to_lowercase().as_str() {
        "aurafiles" => VectorIcon::Folder,
        "aurasettings" => VectorIcon::Settings,
        "auraphotos" => VectorIcon::Image,
        "aurapdf" => VectorIcon::FileText,
        "aurashot" => VectorIcon::Maximize,
        "auraplayer" => VectorIcon::Play,
        "auraspotify" => VectorIcon::MusicNote,
        "auramusic" => VectorIcon::MusicNote,
        "auratube" => VectorIcon::Play,
        "auranotes" => VectorIcon::Code,
        "auratasks" => VectorIcon::Sparkle,
        "auralock" => VectorIcon::Lock,
        _ => VectorIcon::Code,
    }
}

pub(crate) fn build_middle_entries(state: &AppState) -> Vec<DockEntry> {
    let mut middle: Vec<DockEntry> = Vec::new();
    for w in &state.open_windows {
        if w.process_name.eq_ignore_ascii_case("AuraFiles") {
            continue;
        }
        let icon_path = if !w.exe_path.is_empty() {
            w.exe_path.clone()
        } else {
            resolve_aura_exe(&format!("{}.exe", w.process_name))
        };
        middle.push(DockEntry {
            id: format!("dock_win_{}", w.hwnd),
            title: w.title.clone(),
            process_name: w.process_name.clone(),
            tooltip: format!("{} ({})", w.title, w.process_name),
            icon_path: icon_path.clone(),
            target: icon_path,
            fallback: aura_fallback_icon(&w.process_name),
            is_running: true,
            is_active: w.is_active,
            is_minimized: w.is_minimized,
            hwnd: w.hwnd,
            pid: w.pid,
            action: Action::FocusWindow(w.hwnd),
        });
    }

    if state.custom_items.dock_pins_initialized {
        for (idx, pin) in state.custom_items.pinned_dock_apps.iter().enumerate() {
            let already = middle.iter().any(|m| {
                CustomItemsStore::dock_pin_matches(pin, &m.target, &m.process_name)
                    || CustomItemsStore::dock_pin_matches(pin, &m.icon_path, &m.title)
            });
            if already {
                continue;
            }
            let icon = if pin.icon_path.trim().is_empty() {
                pin.target.clone()
            } else {
                pin.icon_path.clone()
            };
            let fb = aura_fallback_icon(&pin.name);
            middle.push(DockEntry {
                id: format!("dock_pin_{}", idx),
                title: pin.name.clone(),
                process_name: pin.name.clone(),
                tooltip: format!("{} · Clic: abrir · Clic der.: personalizar", pin.name),
                icon_path: icon,
                target: pin.target.clone(),
                fallback: if fb == VectorIcon::Code { VectorIcon::Sparkle } else { fb },
                is_running: false,
                is_active: false,
                is_minimized: false,
                hwnd: 0,
                pid: 0,
                action: Action::LaunchTarget(pin.target.clone()),
            });
        }
    } else {
        let fav_keys = ["auraspotify", "auramusic", "auratube", "antigravity", "edge", "chrome", "discord", "spotify", "steam"];
        let mut added_pinned = 0usize;
        for app in &state.all_apps {
            if added_pinned >= 6 {
                break;
            }
            let low = app.name.to_lowercase();
            if !fav_keys.iter().any(|k| low.contains(k)) {
                continue;
            }
            let already = middle.iter().any(|m| {
                let mt = m.tooltip.to_lowercase();
                fav_keys.iter().any(|k| low.contains(k) && mt.contains(k))
            });
            if already {
                continue;
            }
            middle.push(DockEntry {
                id: format!("dock_pin_{}", added_pinned),
                title: app.name.clone(),
                process_name: app.name.clone(),
                tooltip: format!("{} · Clic: abrir · Clic der.: personalizar", app.name),
                icon_path: app.icon_path.clone(),
                target: app.target.clone(),
                fallback: VectorIcon::Sparkle,
                is_running: false,
                is_active: false,
                is_minimized: false,
                hwnd: 0,
                pid: 0,
                action: Action::LaunchTarget(app.target.clone()),
            });
            added_pinned += 1;
        }
    }
    middle
}

/// Computes the exact macOS parabolic magnification scale for a tile centered at `center_axis`
/// given the live cursor coordinate `mouse_axis` along the Dock.
pub fn compute_magnify_scale(center_axis: f32, mouse_axis: Option<f32>, low_spec: bool) -> f32 {
    let Some(m) = mouse_axis else {
        return 1.0;
    };
    let max_boost = if low_spec { 0.16 } else { 0.42 };
    let radius = if low_spec { 72.0 } else { 126.0 };
    let dist = (center_axis - m).abs();
    if dist >= radius {
        return 1.0;
    }
    let u = (dist / radius) * std::f32::consts::FRAC_PI_2;
    let c = u.cos();
    1.0 + max_boost * (c * c)
}

/// Computes the EXACT tight pixel bounding box for `hwnd_dock` so transparent pixels NEVER steal clicks!
pub fn dock_tight_geometry(state: &AppState, sw: i32, sh: i32, is_left: bool) -> (i32, i32, i32, i32) {
    let top_h = TOPBAR_HEIGHT as i32;
    let mid_count = build_middle_entries(state).len();
    let total_items = 2 + mid_count; // AuraFiles + middle + 9-dot Launchpad
    let item_step = 50.0f32;
    let pad = 28.0f32; // extra end-margin for parabolic magnification pop

    if is_left {
        let max_len = (sh - top_h - 18).max(220) as f32;
        let cap_len = (total_items as f32 * item_step + 44.0).clamp(196.0, max_len);
        let win_h = (cap_len + pad).round().min(max_len) as i32;
        let win_w = DOCK_THICKNESS as i32;
        let y = top_h + ((sh - top_h - win_h) / 2).max(4);
        (0, y, win_w, win_h)
    } else {
        let max_len = (sw - 36).min(1220).max(240) as f32;
        let cap_len = (total_items as f32 * item_step + 44.0).clamp(216.0, max_len);
        let win_w = (cap_len + pad).round().min(max_len) as i32;
        let win_h = DOCK_THICKNESS as i32;
        let x = (sw - win_w) / 2;
        (x, sh - win_h, win_w, win_h)
    }
}

fn fallback_screen_dims() -> (i32, i32) {
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        (if sw >= 320 { sw } else { 1920 }, if sh >= 240 { sh } else { 1080 })
    }
}

/// Returns the screen pixel center (x, y) of a specific window's icon inside the Dock (for macOS Genie Effect!)
pub fn dock_icon_screen_center(
    state: &AppState,
    dock_geo: (i32, i32, i32, i32),
    is_left: bool,
    target_hwnd: isize,
) -> (f32, f32) {
    let (dx, dy, dw, dh) = if dock_geo.2 >= 40 && dock_geo.3 >= 40 {
        dock_geo
    } else {
        let (sw, sh) = fallback_screen_dims();
        dock_tight_geometry(state, sw, sh, is_left)
    };
    let cap_x = if is_left { 8.0 } else { 14.0 };
    let cap_y = if is_left { 14.0 } else { dh as f32 - 68.0 };

    let lo_x = dx as f32 + 16.0;
    let hi_x = (dx + dw) as f32 - 16.0;
    let lo_y = dy as f32 + 16.0;
    let hi_y = (dy + dh) as f32 - 16.0;
    let clamp_pt = |px: f32, py: f32| {
        (
            px.clamp(lo_x.min(hi_x), lo_x.max(hi_x)),
            py.clamp(lo_y.min(hi_y), lo_y.max(hi_y)),
        )
    };

    if target_hwnd != 0
        && state
            .open_windows
            .iter()
            .any(|w| w.hwnd == target_hwnd && w.process_name.eq_ignore_ascii_case("AuraFiles"))
    {
        return clamp_pt(dx as f32 + cap_x + 31.0, dy as f32 + cap_y + 31.0);
    }

    if target_hwnd != 0 {
        let middle = build_middle_entries(state);
        if let Some(idx) = middle.iter().position(|e| e.hwnd == target_hwnd) {
            let pos = idx as f32 * 50.0 - state.dock_scroll;
            if is_left {
                return clamp_pt(dx as f32 + cap_x + 31.0, dy as f32 + cap_y + 68.0 + pos + 21.0);
            } else {
                return clamp_pt(dx as f32 + cap_x + 68.0 + pos + 21.0, dy as f32 + cap_y + 31.0);
            }
        }
    }

    clamp_pt(dx as f32 + dw as f32 * 0.5, dy as f32 + dh as f32 * 0.5)
}

/// Resolves a Dock hit ID to its live running window `(hwnd, title)` for Live DWM Preview!
pub fn dock_preview_target_for_hit(state: &AppState, hit_id: &str) -> Option<(isize, String)> {
    if hit_id == "dock_files" {
        return state
            .open_windows
            .iter()
            .find(|w| w.process_name.eq_ignore_ascii_case("AuraFiles"))
            .map(|w| (w.hwnd, w.title.clone()));
    }
    if let Some(raw) = hit_id.strip_prefix("dock_win_") {
        if let Ok(hw) = raw.parse::<isize>() {
            if let Some(w) = state.open_windows.iter().find(|w| w.hwnd == hw) {
                return Some((w.hwnd, w.title.clone()));
            }
        }
    }
    None
}

/// Exact compact geometry for the sleek iPhone/Android Home-Indicator Notch ("Muesquita")
pub fn notch_geometry(sw: i32, sh: i32, is_left: bool) -> (i32, i32, i32, i32) {
    if is_left {
        let nh = NOTCH_LONG_LEFT;
        let nw = NOTCH_THICK;
        let y = TOPBAR_HEIGHT as i32 + ((sh - TOPBAR_HEIGHT as i32 - nh) / 2);
        (0, y, nw, nh)
    } else {
        let nw = NOTCH_LONG_BOTTOM;
        let nh = NOTCH_THICK;
        ((sw - nw) / 2, sh - nh, nw, nh)
    }
}

/// Renders the minimal iPhone/Android Home-Indicator pill ("Muesquita") at the edge of the screen!
pub fn render_dock_notch(ctx: &mut DrawCtx<'_>, w: f32, h: f32, is_left: bool, hovered: bool) {
    let p = theme::pal();
    let halo_col = if hovered {
        theme::with_alpha(p.accent, 0.36)
    } else {
        theme::with_alpha(p.canvas, 0.62)
    };
    let bar_col = if hovered {
        p.accent_light
    } else {
        theme::rgba(245, 245, 252, 0.62)
    };

    if is_left {
        let halo = Rect::new(1.0, 8.0, 9.0, (h - 16.0).max(40.0));
        ctx.fill_card(halo, 4.5, halo_col, theme::rgba(255, 255, 255, 0.12));
        let pill = Rect::new(3.0, 14.0, 4.5, (h - 28.0).max(28.0));
        ctx.fill_rrect(pill, 2.25, bar_col);
    } else {
        let halo = Rect::new(8.0, h - 10.0, (w - 16.0).max(48.0), 9.0);
        ctx.fill_card(halo, 4.5, halo_col, theme::rgba(255, 255, 255, 0.12));
        let pill = Rect::new(14.0, h - 7.5, (w - 28.0).max(36.0), 4.5);
        ctx.fill_rrect(pill, 2.25, bar_col);
    }
}

pub(crate) fn compute_classic_dock_middle_axes(
    state: &AppState,
    win_w: f32,
    win_h: f32,
    is_left: bool,
) -> Vec<f32> {
    let middle = build_middle_entries(state);
    let item_step = 50.0f32;
    let (cap_x, cap_y, cap_w, cap_h) = if is_left {
        (8.0, 14.0, 62.0, (win_h - 28.0).max(168.0))
    } else {
        (14.0, win_h - 68.0, (win_w - 28.0).max(188.0), 62.0)
    };
    let mid_span = if is_left {
        (cap_h - 130.0).max(46.0)
    } else {
        (cap_w - 130.0).max(46.0)
    };
    let max_scroll = ((middle.len() as f32 * item_step) - mid_span).max(0.0);
    let scroll = state.dock_scroll.clamp(0.0, max_scroll);
    let origin = if is_left { cap_y } else { cap_x };
    (0..middle.len())
        .map(|idx| origin + 68.0 + (idx as f32 * item_step - scroll) + 21.0)
        .collect()
}

pub fn render_dock(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    win_w: f32,
    win_h: f32,
    is_left: bool,
    hits: &mut Vec<HitRegion>,
) {
    hits.clear();

    let reveal = state.dock_reveal.value.clamp(0.0, 1.0);
    if reveal <= 0.01 {
        return;
    }

    let middle = build_middle_entries(state);
    let files_win = state
        .open_windows
        .iter()
        .find(|w| w.process_name.eq_ignore_ascii_case("AuraFiles"));

    let item_step = 50.0f32;
    let low_spec = state.settings.performance_mode;
    let (cap_x, cap_y, cap_w, cap_h, slide_dx, slide_dy) = if is_left {
        (8.0, 14.0, 62.0, (win_h - 28.0).max(168.0), (1.0 - reveal) * -96.0, 0.0)
    } else {
        (14.0, win_h - 68.0, (win_w - 28.0).max(188.0), 62.0, 0.0, (1.0 - reveal) * 96.0)
    };

    ctx.set_transform_scale_origin(1.0, 0.0, 0.0, slide_dx, slide_dy);
    let _layer = ctx.push_opacity_layer(Rect::new(0.0, 0.0, win_w, win_h), reveal);

    // Material You Obsidian Dock Capsule
    let p = theme::pal();
    let capsule = Rect::new(cap_x, cap_y, cap_w, cap_h);
    ctx.fill_card(capsule, 20.0, theme::with_alpha(p.surface, 0.96), p.border_strong);

    // 1. TOP/LEFT PINNED: AuraFiles HD
    let f_rect = Rect::new(cap_x + 10.0, cap_y + 10.0, 42.0, 42.0);
    let f_axis = if is_left { f_rect.y + 21.0 } else { f_rect.x + 21.0 };
    let f_scale = compute_magnify_scale(f_axis, state.dock_mouse_axis, low_spec);
    let f_action = if let Some(fw) = files_win {
        Action::FocusWindow(fw.hwnd)
    } else {
        Action::LaunchAuraFiles(None)
    };
    let files_exe = resolve_aura_exe("AuraFiles.exe");
    draw_dock_tile(
        ctx,
        state,
        "dock_files",
        f_rect,
        &files_exe,
        VectorIcon::Folder,
        files_win.is_some(),
        files_win.map(|w| w.is_active).unwrap_or(false),
        is_left,
        f_scale,
    );
    let files_right = if let Some(fw) = files_win {
        Action::OpenDockContextMenu {
            title: fw.title.clone(),
            process_name: "AuraFiles".into(),
            hwnd: fw.hwnd,
            pid: fw.pid,
            exe_path: if fw.exe_path.is_empty() { files_exe.clone() } else { fw.exe_path.clone() },
            target: files_exe.clone(),
            is_running: true,
            is_minimized: fw.is_minimized,
        }
    } else {
        Action::OpenDockContextMenu {
            title: "AuraFiles".into(),
            process_name: "AuraFiles".into(),
            hwnd: 0,
            pid: 0,
            exe_path: files_exe.clone(),
            target: files_exe.clone(),
            is_running: false,
            is_minimized: false,
        }
    };
    hits.push(HitRegion {
        id: "dock_files".into(),
        rect: f_rect.inset(-4.0, -4.0),
        action: f_action,
        right_action: Some(files_right),
        tooltip: Some("AuraFiles · Clic abrir · Clic derecho menú".into()),
        slider: None,
    });

    // Divider 1
    if is_left {
        ctx.draw_line(cap_x + 17.0, cap_y + 59.0, cap_x + cap_w - 17.0, cap_y + 59.0, theme::BORDER, 1.0);
    } else {
        ctx.draw_line(cap_x + 59.0, cap_y + 17.0, cap_x + 59.0, cap_y + cap_h - 17.0, theme::BORDER, 1.0);
    }

    // 2. MIDDLE SCROLLABLE VIEWPORT (ALL open apps + pinned with macOS Parabolic Magnification Wave!)
    let mid_rect = if is_left {
        Rect::new(cap_x - 4.0, cap_y + 65.0, win_w - cap_x + 4.0, (cap_h - 130.0).max(46.0))
    } else {
        Rect::new(cap_x + 65.0, 0.0, (cap_w - 130.0).max(46.0), win_h)
    };
    ctx.push_clip(mid_rect);

    let max_scroll = ((middle.len() as f32 * item_step)
        - if is_left { mid_rect.h } else { mid_rect.w })
    .max(0.0);
    let scroll = state.dock_scroll.clamp(0.0, max_scroll);

    // Draw non-hovered items first, then draw the most-magnified hovered tile on top for crisp overlap!
    let mut deferred_top: Option<(usize, Rect, f32)> = None;

    for (idx, item) in middle.iter().enumerate() {
        let base_pos = idx as f32 * item_step - scroll;
        let raw_axis = if is_left {
            cap_y + 68.0 + base_pos + 21.0
        } else {
            cap_x + 68.0 + base_pos + 21.0
        };
        let mag_scale = compute_magnify_scale(raw_axis, state.dock_mouse_axis, low_spec);
        let spring_scale = state
            .dock_item_scales
            .get(idx)
            .map(|s| s.value)
            .unwrap_or(mag_scale);

        // Gentle neighbor displacement away from cursor so magnified icons breathe naturally!
        let nudge = if let Some(m) = state.dock_mouse_axis {
            let delta = raw_axis - m;
            let dist = delta.abs();
            if dist > 4.0 && dist < 130.0 && !low_spec {
                let push = (1.0 - dist / 130.0).powi(2) * 7.5;
                if delta > 0.0 { push } else { -push }
            } else {
                0.0
            }
        } else {
            0.0
        };

        let r = if is_left {
            Rect::new(cap_x + 10.0, cap_y + 68.0 + base_pos + nudge, 42.0, 42.0)
        } else {
            Rect::new(cap_x + 68.0 + base_pos + nudge, cap_y + 10.0, 42.0, 42.0)
        };
        let visible = if is_left {
            r.y + r.h >= cap_y + 56.0 && r.y <= cap_y + cap_h - 56.0
        } else {
            r.x + r.w >= cap_x + 56.0 && r.x <= cap_x + cap_w - 56.0
        };
        if !visible {
            continue;
        }

        hits.push(HitRegion {
            id: item.id.clone(),
            rect: r.inset(-3.0, -3.0),
            action: item.action.clone(),
            right_action: Some(Action::OpenDockContextMenu {
                title: item.title.clone(),
                process_name: item.process_name.clone(),
                hwnd: item.hwnd,
                pid: item.pid,
                exe_path: item.icon_path.clone(),
                target: item.target.clone(),
                is_running: item.is_running,
                is_minimized: item.is_minimized,
            }),
            tooltip: Some(item.tooltip.clone()),
            slider: None,
        });

        if state.hovered_id.as_deref() == Some(item.id.as_str()) {
            deferred_top = Some((idx, r, spring_scale));
        } else {
            draw_dock_tile(
                ctx,
                state,
                &item.id,
                r,
                &item.icon_path,
                item.fallback,
                item.is_running,
                item.is_active,
                is_left,
                spring_scale,
            );
        }
    }

    if let Some((idx, r, scale)) = deferred_top {
        let item = &middle[idx];
        draw_dock_tile(
            ctx,
            state,
            &item.id,
            r,
            &item.icon_path,
            item.fallback,
            item.is_running,
            item.is_active,
            is_left,
            scale,
        );
    }

    ctx.pop_clip();

    // Divider 2
    if is_left {
        ctx.draw_line(cap_x + 17.0, cap_y + cap_h - 59.0, cap_x + cap_w - 17.0, cap_y + cap_h - 59.0, theme::BORDER, 1.0);
    } else {
        ctx.draw_line(cap_x + cap_w - 59.0, cap_y + 17.0, cap_x + cap_w - 59.0, cap_y + cap_h - 17.0, theme::BORDER, 1.0);
    }

    // 3. BOTTOM/RIGHT PINNED: 9-Dot macOS Launchpad App Drawer Trigger!
    let lp_rect = if is_left {
        Rect::new(cap_x + 10.0, cap_y + cap_h - 52.0, 42.0, 42.0)
    } else {
        Rect::new(cap_x + cap_w - 52.0, cap_y + 10.0, 42.0, 42.0)
    };
    let lp_axis = if is_left { lp_rect.y + 21.0 } else { lp_rect.x + 21.0 };
    let lp_scale = compute_magnify_scale(lp_axis, state.dock_mouse_axis, low_spec);
    draw_dock_tile(
        ctx,
        state,
        "dock_launchpad",
        lp_rect,
        "",
        VectorIcon::AppGrid,
        false,
        state.launchpad_open,
        is_left,
        lp_scale,
    );
    hits.push(HitRegion {
        id: "dock_launchpad".into(),
        rect: lp_rect.inset(-4.0, -4.0),
        action: Action::ToggleLaunchpad,
        right_action: Some(Action::PickCustomDockApp),
        tooltip: Some("Todas las apps (Tecla Win) · Clic der.: añadir app al Dock".into()),
        slider: None,
    });

    ctx.pop_layer();
    ctx.reset_transform();
}

#[allow(clippy::too_many_arguments)]
fn draw_dock_tile(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    id: &str,
    r: Rect,
    icon_path: &str,
    fallback: VectorIcon,
    is_running: bool,
    is_active: bool,
    is_left: bool,
    spring_scale: f32,
) {
    let hov = state.hovered_id.as_deref() == Some(id);
    let pressed = state.pressed_id.as_deref() == Some(id);
    let scale = if pressed {
        0.95
    } else {
        spring_scale.clamp(0.95, 1.46)
    };

    // Pop outward toward desktop center as the icon magnifies (classic macOS Dock bounce!)
    let pop = (scale - 1.0).max(0.0) * 18.0;
    let cx = r.x + r.w * 0.5 + if is_left { pop } else { 0.0 };
    let cy = r.y + r.h * 0.5 - if !is_left { pop } else { 0.0 };
    let sw = r.w * scale;
    let sh = r.h * scale;
    let sr = Rect::new(cx - sw * 0.5, cy - sh * 0.5, sw, sh);

    let p = theme::pal();
    let bg = if is_active {
        theme::CRISP_WHITE
    } else if hov {
        p.accent
    } else {
        p.elevated
    };
    let border = if is_active {
        p.accent
    } else if hov {
        p.accent_light
    } else {
        p.border
    };

    ctx.fill_card(sr, 13.0 * scale.min(1.2), bg, border);

    let ic_sz = 28.0 * scale;
    let ic_rect = Rect::new(cx - ic_sz * 0.5, cy - ic_sz * 0.5, ic_sz, ic_sz);
    if icon_path.is_empty() || !ctx.draw_app_icon(icon_path, ic_rect) {
        let ic_col = if is_active { theme::DARK_INK } else { p.text_primary };
        ctx.draw_vector_icon(fallback, cx, cy, 18.0 * scale, ic_col);
    }

    if is_running {
        let dot_col = if is_active { p.accent } else { p.text_secondary };
        if is_left {
            let dh = if is_active { 14.0 } else { 6.0 };
            ctx.fill_rrect(Rect::new(r.x - 6.0, r.y + r.h * 0.5 - dh * 0.5, 3.5, dh), 1.8, dot_col);
        } else {
            let dw = if is_active { 14.0 } else { 6.0 };
            ctx.fill_rrect(Rect::new(r.x + r.w * 0.5 - dw * 0.5, r.y + r.h + 3.0, dw, 3.5), 1.8, dot_col);
        }
    }
}

pub const DOCK_MENU_W: f32 = 264.0;

struct DockMenuItem {
    id: &'static str,
    label: String,
    icon: VectorIcon,
    action: Action,
    is_danger: bool,
    separator_before: bool,
}

fn resolve_menu_pin_identity(state: &AppState, menu: &crate::ui_state::DockContextMenu) -> (String, String, String) {
    let raw_target = if !menu.target.trim().is_empty() {
        menu.target.trim().to_string()
    } else {
        menu.exe_path.trim().to_string()
    };
    let icon_path = if !menu.exe_path.trim().is_empty() {
        menu.exe_path.trim().to_string()
    } else {
        raw_target.clone()
    };
    let raw_stem = crate::models::normalize_dock_stem(&raw_target);
    let proc_stem = crate::models::normalize_dock_stem(&menu.process_name);
    let friendly_name = state
        .all_apps
        .iter()
        .find(|a| {
            (!raw_target.is_empty() && a.target.eq_ignore_ascii_case(&raw_target))
                || (!raw_stem.is_empty() && crate::models::normalize_dock_stem(&a.target) == raw_stem)
                || (!proc_stem.is_empty() && crate::models::normalize_dock_stem(&a.target) == proc_stem)
        })
        .map(|a| a.name.clone())
        .unwrap_or_else(|| {
            if !menu.is_running && !menu.title.trim().is_empty() {
                menu.title.trim().to_string()
            } else if !menu.process_name.trim().is_empty() {
                menu.process_name.trim().to_string()
            } else {
                menu.title.trim().to_string()
            }
        });
    (friendly_name, raw_target, icon_path)
}

fn build_dock_menu_items(state: &AppState, menu: &crate::ui_state::DockContextMenu) -> Vec<DockMenuItem> {
    let mut items: Vec<DockMenuItem> = Vec::new();
    let hdr_title = if menu.process_name.is_empty() {
        menu.title.as_str()
    } else {
        menu.process_name.as_str()
    };
    let parent_dir = std::path::Path::new(&menu.exe_path)
        .parent()
        .map(|d| d.to_string_lossy().to_string())
        .filter(|s| !s.is_empty());

    let is_builtin_files = menu.process_name.eq_ignore_ascii_case("AuraFiles");
    let (pin_name, pin_target, pin_icon) = resolve_menu_pin_identity(state, menu);
    let pin_idx = state
        .custom_items
        .find_dock_pin_index(&pin_target, &menu.process_name)
        .or_else(|| state.custom_items.find_dock_pin_index(&pin_target, &pin_name));

    if menu.is_running {
        let focus_lbl = if menu.is_minimized {
            "Restaurar ventana".to_string()
        } else {
            "Enfocar ventana".to_string()
        };
        items.push(DockMenuItem { id: "dm_focus", label: focus_lbl, icon: VectorIcon::Maximize, action: Action::FocusWindow(menu.hwnd), is_danger: false, separator_before: false });
        items.push(DockMenuItem { id: "dm_min", label: "Minimizar".into(), icon: VectorIcon::Close, action: Action::MinimizeWindow(menu.hwnd), is_danger: false, separator_before: false });
        if !menu.target.is_empty() {
            items.push(DockMenuItem { id: "dm_new", label: "Nueva instancia".into(), icon: VectorIcon::Plus, action: Action::LaunchTarget(menu.target.clone()), is_danger: false, separator_before: false });
        }
        if let Some(dir) = parent_dir {
            items.push(DockMenuItem { id: "dm_loc", label: "Abrir ubicación en AuraFiles".into(), icon: VectorIcon::Folder, action: Action::LaunchAuraFiles(Some(dir)), is_danger: false, separator_before: false });
        }

        let mut need_sep = true;
        if !is_builtin_files && !pin_target.is_empty() {
            if pin_idx.is_some() {
                items.push(DockMenuItem {
                    id: "dm_unpin",
                    label: "Quitar del Dock".into(),
                    icon: VectorIcon::Trash,
                    action: Action::UnpinDockApp { target: pin_target.clone(), name: pin_name.clone() },
                    is_danger: false,
                    separator_before: need_sep,
                });
            } else {
                items.push(DockMenuItem {
                    id: "dm_pin",
                    label: "Fijar en el Dock".into(),
                    icon: VectorIcon::Plus,
                    action: Action::PinDockApp { name: pin_name.clone(), target: pin_target.clone(), icon_path: pin_icon.clone() },
                    is_danger: false,
                    separator_before: need_sep,
                });
            }
            need_sep = false;
        }
        items.push(DockMenuItem {
            id: "dm_add_custom",
            label: "Añadir app personalizada...".into(),
            icon: VectorIcon::Sparkle,
            action: Action::PickCustomDockApp,
            is_danger: false,
            separator_before: need_sep,
        });

        items.push(DockMenuItem { id: "dm_tasks", label: "Abrir en AuraTasks".into(), icon: VectorIcon::Settings, action: Action::LaunchAuraTasks, is_danger: false, separator_before: true });
        items.push(DockMenuItem { id: "dm_close", label: "Cerrar ventana".into(), icon: VectorIcon::Close, action: Action::CloseWindowGraceful(menu.hwnd), is_danger: false, separator_before: true });
        items.push(DockMenuItem {
            id: "dm_kill",
            label: "Finalizar tarea (Forzar cierre)".into(),
            icon: VectorIcon::Power,
            action: Action::ForceKillWindowPid(menu.pid, hdr_title.to_string()),
            is_danger: true,
            separator_before: false,
        });
    } else {
        items.push(DockMenuItem { id: "dm_open", label: "Abrir aplicación".into(), icon: VectorIcon::Play, action: Action::LaunchTarget(menu.target.clone()), is_danger: false, separator_before: false });
        items.push(DockMenuItem { id: "dm_admin", label: "Ejecutar como Administrador".into(), icon: VectorIcon::Lock, action: Action::RunTargetAsAdmin(menu.target.clone()), is_danger: false, separator_before: false });
        if let Some(dir) = parent_dir {
            items.push(DockMenuItem { id: "dm_loc", label: "Abrir ubicación en AuraFiles".into(), icon: VectorIcon::Folder, action: Action::LaunchAuraFiles(Some(dir)), is_danger: false, separator_before: false });
        }

        let mut need_sep = true;
        if let Some(idx) = pin_idx {
            if idx > 0 {
                items.push(DockMenuItem {
                    id: "dm_move_prev",
                    label: "Mover antes".into(),
                    icon: VectorIcon::ChevronLeft,
                    action: Action::MoveDockPin { target: pin_target.clone(), name: pin_name.clone(), delta: -1 },
                    is_danger: false,
                    separator_before: need_sep,
                });
                need_sep = false;
            }
            if idx + 1 < state.custom_items.pinned_dock_apps.len() {
                items.push(DockMenuItem {
                    id: "dm_move_next",
                    label: "Mover después".into(),
                    icon: VectorIcon::ChevronRight,
                    action: Action::MoveDockPin { target: pin_target.clone(), name: pin_name.clone(), delta: 1 },
                    is_danger: false,
                    separator_before: need_sep,
                });
                need_sep = false;
            }
            items.push(DockMenuItem {
                id: "dm_unpin",
                label: "Quitar del Dock".into(),
                icon: VectorIcon::Trash,
                action: Action::UnpinDockApp { target: pin_target, name: pin_name },
                is_danger: false,
                separator_before: need_sep,
            });
            need_sep = false;
        }
        items.push(DockMenuItem {
            id: "dm_add_custom",
            label: "Añadir app personalizada...".into(),
            icon: VectorIcon::Plus,
            action: Action::PickCustomDockApp,
            is_danger: false,
            separator_before: need_sep,
        });
        items.push(DockMenuItem {
            id: "dm_reset_pins",
            label: "Restaurar accesos predeterminados".into(),
            icon: VectorIcon::Refresh,
            action: Action::ResetDefaultDockPins,
            is_danger: false,
            separator_before: false,
        });
    }
    items
}

pub fn dock_menu_height(state: &AppState) -> f32 {
    let Some(m) = &state.dock_menu else { return 160.0 };
    let items = build_dock_menu_items(state, m);
    let sep_count = items.iter().filter(|it| it.separator_before).count();
    44.0 + items.len() as f32 * 31.0 + sep_count as f32 * 7.0 + 10.0
}

/// Renders the native AuraOS Dock/Taskbar Right-Click Context Menu including
/// Dock pin/unpin/reorder customization and "Finalizar tarea (Forzar cierre)"!
pub fn render_dock_context_menu(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    w: f32,
    h: f32,
    hits: &mut Vec<HitRegion>,
) {
    hits.clear();
    let Some(menu) = &state.dock_menu else { return };
    let p = theme::pal();
    let card = Rect::new(4.0, 4.0, (w - 8.0).max(120.0), (h - 8.0).max(80.0));
    ctx.fill_card(card, 16.0, theme::with_alpha(p.surface, 0.98), p.border_strong);

    // Header: App name + PID badge
    let mut y = 12.0;
    let hdr_title = if menu.process_name.is_empty() {
        menu.title.as_str()
    } else {
        menu.process_name.as_str()
    };
    ctx.draw_text(
        hdr_title,
        Rect::new(16.0, y, w - 92.0, 18.0),
        crate::renderer::TextStyle::Body12Semi,
        p.text_primary,
    );
    if menu.is_running && menu.pid > 0 {
        let pid_r = Rect::new(w - 76.0, y, 60.0, 18.0);
        ctx.fill_rrect(pid_r, 6.0, p.elevated);
        ctx.draw_text_center(
            &format!("PID {}", menu.pid),
            pid_r,
            crate::renderer::TextStyle::Small9Reg,
            p.accent_light,
        );
    }
    y += 24.0;
    ctx.draw_line(14.0, y, w - 14.0, y, p.border, 1.0);
    y += 6.0;

    let items = build_dock_menu_items(state, menu);

    for item in items {
        if item.separator_before {
            ctx.draw_line(14.0, y + 2.0, w - 14.0, y + 2.0, p.border, 1.0);
            y += 7.0;
        }
        let rr = Rect::new(10.0, y, w - 20.0, 29.0);
        let hov = state.hovered_id.as_deref() == Some(item.id);
        let bg = if item.is_danger {
            if hov { theme::CORAL } else { theme::CORAL_BG }
        } else if hov {
            p.elevated_hover
        } else {
            theme::rgba(0, 0, 0, 0.0)
        };
        ctx.fill_rrect(rr, 9.0, bg);
        let fg = if item.is_danger {
            if hov { theme::CRISP_WHITE } else { theme::CORAL }
        } else {
            p.text_primary
        };
        ctx.draw_vector_icon(item.icon, rr.x + 15.0, rr.y + 14.5, 11.5, if item.is_danger { fg } else if hov { p.accent_light } else { p.text_secondary });
        ctx.draw_text(
            &item.label,
            Rect::new(rr.x + 30.0, rr.y, rr.w - 36.0, 29.0),
            if item.is_danger { crate::renderer::TextStyle::Body11Med } else { crate::renderer::TextStyle::Body11Reg },
            fg,
        );
        hits.push(HitRegion {
            id: item.id.into(),
            rect: rr,
            action: item.action,
            right_action: None,
            tooltip: None,
            slider: None,
        });
        y += 31.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::RunningWindow;

    #[test]
    fn dock_icon_center_never_degenerate_even_with_zero_geo() {
        let mut state = AppState::new(1920, 1080);
        state.open_windows = vec![
            RunningWindow {
                hwnd: 111,
                pid: 11,
                title: "Archivos".into(),
                process_name: "AuraFiles".into(),
                exe_path: String::new(),
                is_active: false,
                is_minimized: false,
            },
            RunningWindow {
                hwnd: 222,
                pid: 22,
                title: "Editor".into(),
                process_name: "code".into(),
                exe_path: String::new(),
                is_active: true,
                is_minimized: false,
            },
        ];

        for is_left in [true, false] {
            for hwnd in [0, 111, 222, 9999] {
                let (gx, gy) = dock_icon_screen_center(&state, (0, 0, 0, 0), is_left, hwnd);
                assert!(gx.is_finite() && gy.is_finite());
                assert!(gx > 0.0 && gy > 0.0, "degenerate ({}, {}) for is_left={} hwnd={}", gx, gy, is_left, hwnd);
                if is_left {
                    assert!(gx < 120.0 && gy > 40.0);
                } else {
                    assert!(gx > 100.0 && gy > 200.0);
                }
            }
        }
    }
}
