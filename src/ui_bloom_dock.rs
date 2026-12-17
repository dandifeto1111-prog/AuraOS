//! Native Direct2D port of Bloom Dock (`src/Dock.tsx` + `Dock.css` + `dock_extras.rs`)
//! combined with AuraOS's macOS Parabolic Magnification Wave, 60 FPS DWM Live Previews,
//! 120 FPS Genie Minimize coordinates, and Right-Click "Finalizar tarea (Forzar cierre)".

use crate::bloom_theme::{self, BloomPalette};
use crate::renderer::{BloomEdge, DrawCtx, Rect, TextStyle};
use crate::theme::{self, VectorIcon};
use crate::ui_dock::{build_middle_entries, compute_magnify_scale, resolve_aura_exe, DockEntry};
use crate::ui_state::{Action, AppState, HitRegion};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

const TILE_SZ: f32 = 42.0;
const TILE_STEP: f32 = 50.0;
const EXTRA_SZ: f32 = 34.0;
const EXTRA_STEP: f32 = 40.0;
pub const HEADROOM_TOP: f32 = 24.0;

fn scale_hits(hits: &mut [HitRegion], scale: f32, dx: f32, dy: f32) {
    for h in hits.iter_mut() {
        h.rect = Rect::new(
            h.rect.x * scale + dx,
            h.rect.y * scale + dy,
            h.rect.w * scale,
            h.rect.h * scale,
        );
    }
}

struct DockExtrasLayout {
    show_left: bool,
    show_right: bool,
    drives: Vec<String>,
    folders: [(&'static str, &'static str); 2],
    count: usize,
}

fn extras_layout(state: &AppState) -> DockExtrasLayout {
    let pos = state.settings.bloom_dock_extras.trim().to_ascii_lowercase();
    let show_left = pos == "left";
    let show_right = pos == "right";
    let drives: Vec<String> = state.drives.iter().take(2).map(|d| d.letter.clone()).collect();
    let folders = [("downloads", "Descargas"), ("documents", "Documentos")];
    let count = if show_left || show_right {
        drives.len() + folders.len() + 1 // + Recycle Bin
    } else {
        0
    };
    DockExtrasLayout {
        show_left,
        show_right,
        drives,
        folders,
        count,
    }
}

pub fn bloom_dock_geometry(
    state: &AppState,
    sw: i32,
    sh: i32,
    adaptive_t: f32,
) -> (i32, i32, i32, i32) {
    let scale = state.settings.bloom_scale.clamp(0.80, 1.30);
    let middle = build_middle_entries(state);
    let extras = extras_layout(state);

    let max_logical_w = ((sw as f32 / scale) - 20.0).max(260.0);
    let has_running = middle.iter().any(|e| e.is_running);
    let has_pinned = middle.iter().any(|e| !e.is_running);
    let sep_w = if state.settings.bloom_dock_separator && has_running && has_pinned {
        12.0
    } else {
        0.0
    };
    let task_view_w = if state.settings.bloom_dock_task_view { TILE_STEP } else { 0.0 };
    let extras_w = if extras.count > 0 {
        14.0 + extras.count as f32 * EXTRA_STEP
    } else {
        0.0
    };

    // Start + AuraFiles + middle + Launchpad
    let base_tiles = 3 + middle.len();
    let raw_content_w = base_tiles as f32 * TILE_STEP + task_view_w + sep_w + extras_w + 22.0;
    let max_w = max_logical_w.max(230.0);
    let floating_w = raw_content_w.clamp(230.0, max_w);

    let use_adaptive = state.settings.bloom_dock_adaptive
        && state.settings.bloom_dock_mode.eq_ignore_ascii_case("Fixed");
    let eff_t = if use_adaptive { adaptive_t.clamp(0.0, 1.0) } else { 0.0 };
    let full_w = (sw as f32 / scale).max(floating_w);
    let logical_w = floating_w + (full_w - floating_w) * eff_t;
    let logical_h = HEADROOM_TOP + 62.0 + 10.0;

    let win_w = (logical_w * scale).ceil().min(sw as f32) as i32;
    let win_h = (logical_h * scale).ceil() as i32;
    let x = ((sw - win_w) / 2).max(0);
    let y = (sh - win_h).max(0);
    (x, y, win_w.max(2), win_h.max(2))
}

fn fallback_screen_dims() -> (i32, i32) {
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        (if sw >= 320 { sw } else { 1920 }, if sh >= 240 { sh } else { 1080 })
    }
}

pub fn bloom_dock_icon_screen_center(
    state: &AppState,
    dock_geo: (i32, i32, i32, i32),
    target_hwnd: isize,
) -> (f32, f32) {
    let use_adaptive = state.settings.bloom_dock_adaptive
        && state.settings.bloom_dock_mode.eq_ignore_ascii_case("Fixed");
    let eff_t = if use_adaptive {
        state.bloom_dock_adaptive_t.value.clamp(0.0, 1.0)
    } else {
        0.0
    };

    let (dx, dy, dw, dh) = if dock_geo.2 >= 40 && dock_geo.3 >= 40 {
        dock_geo
    } else {
        let (sw, sh) = fallback_screen_dims();
        bloom_dock_geometry(state, sw, sh, eff_t)
    };

    let raw_scale = state.settings.bloom_scale;
    let scale = if raw_scale.is_finite() { raw_scale.clamp(0.80, 1.30) } else { 1.0 };
    let lw = (dw as f32 / scale).max(200.0);
    let lh = (dh as f32 / scale).max(76.0);
    let cap_h = 62.0;
    let bottom_gap = 8.0 * (1.0 - eff_t);
    let cap_y = lh - cap_h - bottom_gap;
    let cap_x = 4.0 * (1.0 - eff_t);
    let cap_w = (lw - cap_x * 2.0).max(200.0);
    let tile_y = cap_y + 9.0;
    let center_y = (dy as f32 + (tile_y + TILE_SZ * 0.5) * scale)
        .clamp(dy as f32 + 16.0, (dy + dh) as f32 - 12.0);

    let lo_x = dx as f32 + 16.0;
    let hi_x = (dx + dw) as f32 - 16.0;
    let clamp_x = |vx: f32| vx.clamp(lo_x.min(hi_x), lo_x.max(hi_x));

    let middle = build_middle_entries(state);
    let extras = extras_layout(state);
    let has_running = middle.iter().any(|e| e.is_running);
    let has_pinned = middle.iter().any(|e| !e.is_running);
    let sep_w = if state.settings.bloom_dock_separator && has_running && has_pinned {
        12.0
    } else {
        0.0
    };
    let task_view_w = if state.settings.bloom_dock_task_view { TILE_STEP } else { 0.0 };
    let extras_w = if extras.count > 0 {
        14.0 + extras.count as f32 * EXTRA_STEP
    } else {
        0.0
    };
    let max_mid_fit = (((cap_w - 28.0 - 3.0 * TILE_STEP - task_view_w - sep_w - extras_w) / TILE_STEP)
        .floor()
        .max(1.0)) as usize;
    let shown_mid = middle.len().min(max_mid_fit);
    let total_content_w = (3 + shown_mid) as f32 * TILE_STEP + task_view_w + sep_w + extras_w - 8.0;
    let mut x = cap_x + ((cap_w - total_content_w) * 0.5).max(12.0);

    if extras.show_left && extras.count > 0 {
        x += extras.count as f32 * EXTRA_STEP + 12.0;
    }
    // Start + optional Task View
    x += TILE_STEP;
    if state.settings.bloom_dock_task_view {
        x += TILE_STEP;
    }

    // AuraFiles pinned tile
    if target_hwnd != 0
        && state
            .open_windows
            .iter()
            .any(|w| w.hwnd == target_hwnd && w.process_name.eq_ignore_ascii_case("AuraFiles"))
    {
        return (clamp_x(dx as f32 + (x + TILE_SZ * 0.5) * scale), center_y);
    }
    x += TILE_STEP;

    if target_hwnd != 0 {
        let mut drew_sep = false;
        for item in middle.iter().take(shown_mid) {
            if !drew_sep && state.settings.bloom_dock_separator && has_running && !item.is_running {
                x += 12.0;
                drew_sep = true;
            }
            if item.hwnd == target_hwnd {
                return (clamp_x(dx as f32 + (x + TILE_SZ * 0.5) * scale), center_y);
            }
            x += TILE_STEP;
        }
    }

    (clamp_x(dx as f32 + dw as f32 * 0.5), center_y)
}

pub(crate) fn compute_bloom_dock_middle_axes(
    state: &AppState,
    win_w: f32,
    adaptive_t: f32,
) -> Vec<f32> {
    let scale = state.settings.bloom_scale.clamp(0.80, 1.30);
    let lw = (win_w / scale).max(200.0);
    let use_adaptive = state.settings.bloom_dock_adaptive
        && state.settings.bloom_dock_mode.eq_ignore_ascii_case("Fixed");
    let eff_t = if use_adaptive { adaptive_t.clamp(0.0, 1.0) } else { 0.0 };
    let cap_x = 4.0 * (1.0 - eff_t);
    let cap_w = (lw - cap_x * 2.0).max(200.0);

    let middle = build_middle_entries(state);
    let extras = extras_layout(state);
    let has_running = middle.iter().any(|e| e.is_running);
    let has_pinned = middle.iter().any(|e| !e.is_running);
    let sep_w = if state.settings.bloom_dock_separator && has_running && has_pinned {
        12.0
    } else {
        0.0
    };
    let task_view_w = if state.settings.bloom_dock_task_view { TILE_STEP } else { 0.0 };
    let extras_w = if extras.count > 0 {
        14.0 + extras.count as f32 * EXTRA_STEP
    } else {
        0.0
    };
    let max_mid_fit = (((cap_w - 28.0 - 3.0 * TILE_STEP - task_view_w - sep_w - extras_w) / TILE_STEP)
        .floor()
        .max(1.0)) as usize;
    let shown_mid = middle.len().min(max_mid_fit);
    let total_content_w = (3 + shown_mid) as f32 * TILE_STEP + task_view_w + sep_w + extras_w - 8.0;
    let mut x = cap_x + ((cap_w - total_content_w) * 0.5).max(12.0);
    if extras.show_left && extras.count > 0 {
        x += extras.count as f32 * EXTRA_STEP + 12.0;
    }
    x += TILE_STEP + task_view_w + TILE_STEP;

    let mut axes = Vec::with_capacity(shown_mid);
    let mut drew_sep = false;
    for item in middle.iter().take(shown_mid) {
        if !drew_sep && state.settings.bloom_dock_separator && has_running && !item.is_running {
            x += 12.0;
            drew_sep = true;
        }
        axes.push(x + 21.0);
        x += TILE_STEP;
    }
    axes
}

pub fn render_bloom_dock(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    win_w: f32,
    win_h: f32,
    adaptive_t: f32,
    hits: &mut Vec<HitRegion>,
) {
    render_bloom_dock_at(ctx, state, win_w, win_h, adaptive_t, 0.0, 0.0, hits);
}

#[allow(clippy::too_many_arguments)]
pub fn render_bloom_dock_at(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    win_w: f32,
    win_h: f32,
    adaptive_t: f32,
    off_x: f32,
    off_y: f32,
    hits: &mut Vec<HitRegion>,
) {
    hits.clear();
    if !state.settings.bloom_dock_enabled {
        return;
    }
    let reveal = state.dock_reveal.value.clamp(0.0, 1.0);
    if reveal <= 0.01 {
        return;
    }

    let scale = state.settings.bloom_scale.clamp(0.80, 1.30);
    let lw = win_w / scale;
    let lh = win_h / scale;
    let slide_dy = (1.0 - reveal) * (lh + 14.0);

    ctx.set_transform_scale_origin(scale, 0.0, 0.0, off_x, off_y + slide_dy);
    let _op_layer = if reveal < 0.99 {
        ctx.push_opacity_layer(Rect::new(0.0, 0.0, lw, lh), reveal)
    } else {
        None
    };

    let bp = bloom_theme::resolve(&state.settings);
    let use_adaptive = state.settings.bloom_dock_adaptive
        && state.settings.bloom_dock_mode.eq_ignore_ascii_case("Fixed");
    let eff_t = if use_adaptive { adaptive_t.clamp(0.0, 1.0) } else { 0.0 };

    let cap_h = 62.0;
    let bottom_gap = 8.0 * (1.0 - eff_t);
    let cap_y = lh - cap_h - bottom_gap;
    let cap_x = 4.0 * (1.0 - eff_t);
    let cap_w = (lw - cap_x * 2.0).max(200.0);
    let cap_rect = Rect::new(cap_x, cap_y, cap_w, cap_h);
    let cap_r = 20.0 * (1.0 - eff_t * 0.85);

    let shine = if state.settings.bloom_edge_shine {
        Some((bp.edge_line, bp.edge_side_light, bp.edge_highlight))
    } else {
        None
    };
    ctx.fill_bloom_edge_surface(
        cap_rect,
        cap_r,
        BloomEdge::Bottom,
        eff_t > 0.35,
        bp.bg,
        shine,
        if eff_t > 0.35 { 13.0 * eff_t } else { 0.0 },
    );

    let mouse_lx = state.dock_mouse_axis.map(|mx| mx / scale);
    let low_spec = state.settings.performance_mode;
    let icon_only = state.settings.bloom_dock_icon_only;
    let extras = extras_layout(state);

    let middle = build_middle_entries(state);
    let files_win = state
        .open_windows
        .iter()
        .find(|w| w.process_name.eq_ignore_ascii_case("AuraFiles"));
    let files_exe = resolve_aura_exe("AuraFiles.exe");

    // Compute centered content span so adaptive full-width mode centers icons cleanly!
    let has_running = middle.iter().any(|e| e.is_running);
    let has_pinned = middle.iter().any(|e| !e.is_running);
    let sep_w = if state.settings.bloom_dock_separator && has_running && has_pinned {
        12.0
    } else {
        0.0
    };
    let task_view_w = if state.settings.bloom_dock_task_view { TILE_STEP } else { 0.0 };
    let extras_w = if extras.count > 0 {
        14.0 + extras.count as f32 * EXTRA_STEP
    } else {
        0.0
    };
    let max_mid_fit = (((cap_w - 28.0 - 3.0 * TILE_STEP - task_view_w - sep_w - extras_w) / TILE_STEP).floor().max(1.0)) as usize;
    let shown_mid = middle.len().min(max_mid_fit);
    let total_content_w = (3 + shown_mid) as f32 * TILE_STEP + task_view_w + sep_w + extras_w - 8.0;
    let mut x = cap_x + ((cap_w - total_content_w) * 0.5).max(12.0);
    let tile_y = cap_y + 9.0;

    // Optional Extras on Left
    if extras.show_left && extras.count > 0 {
        x = draw_extras_cluster(ctx, state, &bp, &extras, x, tile_y + 4.0, hits);
        ctx.draw_line(x + 2.0, cap_y + 15.0, x + 2.0, cap_y + cap_h - 15.0, bp.border, 1.0);
        x += 12.0;
    }

    // 1. Start Button (Aura / Bloom / Windows)
    let start_r = Rect::new(x, tile_y, TILE_SZ, TILE_SZ);
    let start_scale = compute_magnify_scale(start_r.x + 21.0, mouse_lx, low_spec);
    draw_start_tile(ctx, state, &bp, start_r, start_scale, icon_only);
    hits.push(HitRegion {
        id: "bd_start".into(),
        rect: start_r.inset(-3.0, -4.0),
        action: Action::ToggleLaunchpad,
        right_action: Some(Action::TogglePowerMenu),
        tooltip: Some("Inicio / Launchpad (Clic derecho: Energía)".into()),
        slider: None,
    });
    x += TILE_STEP;

    // 2. Optional Task View Button
    if state.settings.bloom_dock_task_view {
        let tv_r = Rect::new(x, tile_y, TILE_SZ, TILE_SZ);
        let tv_scale = compute_magnify_scale(tv_r.x + 21.0, mouse_lx, low_spec);
        draw_bloom_tile(
            ctx,
            state,
            &bp,
            "bd_taskview",
            tv_r,
            "",
            VectorIcon::Maximize,
            false,
            state.overview_open,
            tv_scale,
            icon_only,
        );
        hits.push(HitRegion {
            id: "bd_taskview".into(),
            rect: tv_r.inset(-3.0, -4.0),
            action: Action::ToggleAppSwitcher,
            right_action: Some(Action::ToggleOverview),
            tooltip: Some("Cambiar de app (Win+Tab)".into()),
            slider: None,
        });
        x += TILE_STEP;
    }

    // 3. AuraFiles Pinned
    let f_r = Rect::new(x, tile_y, TILE_SZ, TILE_SZ);
    let f_scale = compute_magnify_scale(f_r.x + 21.0, mouse_lx, low_spec);
    draw_bloom_tile(
        ctx,
        state,
        &bp,
        "dock_files",
        f_r,
        &files_exe,
        VectorIcon::Folder,
        files_win.is_some(),
        files_win.map(|w| w.is_active).unwrap_or(false),
        f_scale,
        icon_only,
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
        rect: f_r.inset(-3.0, -4.0),
        action: files_win.map(|fw| Action::FocusWindow(fw.hwnd)).unwrap_or_else(|| Action::LaunchAuraFiles(None)),
        right_action: Some(files_right),
        tooltip: Some("AuraFiles · Clic abrir · Clic derecho menú".into()),
        slider: None,
    });
    x += TILE_STEP;

    // 4. Running + Pinned Apps (with optional Bloom Separator + Parabolic Magnification + Hover Top Pass)
    let mut drew_sep = false;
    let mut deferred_top: Option<(&DockEntry, Rect, f32)> = None;
    for (idx, item) in middle.iter().take(shown_mid).enumerate() {
        if !drew_sep && state.settings.bloom_dock_separator && has_running && !item.is_running {
            ctx.draw_line(x + 1.0, cap_y + 15.0, x + 1.0, cap_y + cap_h - 15.0, bp.border, 1.0);
            x += 12.0;
            drew_sep = true;
        }
        let raw_axis = x + 21.0;
        let mag_scale = compute_magnify_scale(raw_axis, mouse_lx, low_spec);
        let spring_scale = state
            .dock_item_scales
            .get(idx)
            .map(|s| s.value)
            .unwrap_or(mag_scale);

        let r = Rect::new(x, tile_y, TILE_SZ, TILE_SZ);
        hits.push(HitRegion {
            id: item.id.clone(),
            rect: r.inset(-3.0, -4.0),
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
            deferred_top = Some((item, r, spring_scale));
        } else {
            draw_bloom_tile(
                ctx,
                state,
                &bp,
                &item.id,
                r,
                &item.icon_path,
                item.fallback,
                item.is_running,
                item.is_active,
                spring_scale,
                icon_only,
            );
        }
        x += TILE_STEP;
    }

    if let Some((item, r, sc)) = deferred_top {
        draw_bloom_tile(
            ctx,
            state,
            &bp,
            &item.id,
            r,
            &item.icon_path,
            item.fallback,
            item.is_running,
            item.is_active,
            sc,
            icon_only,
        );
    }

    // 5. Launchpad 9-Dot Button
    let lp_r = Rect::new(x, tile_y, TILE_SZ, TILE_SZ);
    let lp_scale = compute_magnify_scale(lp_r.x + 21.0, mouse_lx, low_spec);
    draw_bloom_tile(
        ctx,
        state,
        &bp,
        "bd_launchpad",
        lp_r,
        "",
        VectorIcon::AppGrid,
        false,
        state.launchpad_open,
        lp_scale,
        icon_only,
    );
    hits.push(HitRegion {
        id: "bd_launchpad".into(),
        rect: lp_r.inset(-3.0, -4.0),
        action: Action::ToggleLaunchpad,
        right_action: Some(Action::PickCustomDockApp),
        tooltip: Some("Todas las apps (Tecla Win) · Clic der.: añadir app al Dock".into()),
        slider: None,
    });
    x += TILE_STEP;

    // 6. Optional Bloom Extras on Right (Drives, Folders, Recycle Bin)
    if extras.show_right && extras.count > 0 {
        ctx.draw_line(x + 1.0, cap_y + 15.0, x + 1.0, cap_y + cap_h - 15.0, bp.border, 1.0);
        x += 12.0;
        let _ = draw_extras_cluster(ctx, state, &bp, &extras, x, tile_y + 4.0, hits);
    }

    if _op_layer.is_some() {
        ctx.pop_layer();
    }
    ctx.reset_transform();
    scale_hits(hits, scale, 0.0, slide_dy);
}

fn draw_extras_cluster(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    bp: &BloomPalette,
    extras: &DockExtrasLayout,
    mut x: f32,
    y: f32,
    hits: &mut Vec<HitRegion>,
) -> f32 {
    for (i, letter) in extras.drives.iter().enumerate() {
        let r = Rect::new(x, y, EXTRA_SZ, EXTRA_SZ);
        let id = format!("bd_drv_{}", i);
        let hov = state.hovered_id.as_deref() == Some(id.as_str());
        ctx.fill_card(r, 10.0, if hov { bp.pill_hover } else { bp.pill_bg }, bp.border);
        let root_path = format!("{}:\\", letter.trim_end_matches(':').trim_end_matches('\\'));
        ctx.draw_text_center(&format!("{}:", letter.chars().next().unwrap_or('C')), r, TextStyle::Small10Bold, bp.accent);
        hits.push(HitRegion {
            id,
            rect: r,
            action: Action::LaunchAuraFiles(Some(root_path)),
            right_action: None,
            tooltip: Some(format!("Unidad {}:", letter)),
            slider: None,
        });
        x += EXTRA_STEP;
    }

    for (folder_id, lbl) in extras.folders {
        let r = Rect::new(x, y, EXTRA_SZ, EXTRA_SZ);
        let id = format!("bd_fld_{}", folder_id);
        let hov = state.hovered_id.as_deref() == Some(id.as_str());
        ctx.fill_card(r, 10.0, if hov { bp.pill_hover } else { bp.pill_bg }, bp.border);
        ctx.draw_vector_icon(VectorIcon::Folder, r.x + EXTRA_SZ * 0.5, r.y + EXTRA_SZ * 0.5, 14.0, bp.text);
        hits.push(HitRegion {
            id,
            rect: r,
            action: Action::BloomOpenKnownFolder(folder_id),
            right_action: None,
            tooltip: Some(lbl.into()),
            slider: None,
        });
        x += EXTRA_STEP;
    }

    let rb = Rect::new(x, y, EXTRA_SZ, EXTRA_SZ);
    let rb_hov = state.hovered_id.as_deref() == Some("bd_trash");
    ctx.fill_card(rb, 10.0, if rb_hov { bp.pill_hover } else { bp.pill_bg }, bp.border);
    ctx.draw_vector_icon(VectorIcon::Trash, rb.x + EXTRA_SZ * 0.5, rb.y + EXTRA_SZ * 0.5, 14.0, bp.text_muted);
    hits.push(HitRegion {
        id: "bd_trash".into(),
        rect: rb,
        action: Action::BloomOpenRecycleBin,
        right_action: None,
        tooltip: Some("Papelera de reciclaje".into()),
        slider: None,
    });
    x + EXTRA_STEP
}

fn draw_start_tile(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    bp: &BloomPalette,
    r: Rect,
    scale: f32,
    icon_only: bool,
) {
    let hov = state.hovered_id.as_deref() == Some("bd_start");
    let pop = (scale - 1.0).max(0.0) * 18.0;
    let cx = r.x + r.w * 0.5;
    let cy = r.y + r.h * 0.5 - pop;
    let sw = r.w * scale;
    let sh = r.h * scale;
    let sr = Rect::new(cx - sw * 0.5, cy - sh * 0.5, sw, sh);

    if !icon_only || hov {
        ctx.fill_card(sr, 12.0 * scale.min(1.2), if hov { bp.accent_soft } else { bp.pill_bg }, bp.border);
    }

    let style = state.settings.bloom_dock_start_icon.trim().to_ascii_lowercase();
    match style.as_str() {
        "bloom" => {
            // Stylized 5-petal Bloom rosette
            let pr = 4.2 * scale;
            let dist = 5.4 * scale;
            for k in 0..5 {
                let ang = (k as f32) * std::f32::consts::TAU / 5.0 - std::f32::consts::FRAC_PI_2;
                let px = cx + ang.cos() * dist;
                let py = cy + ang.sin() * dist;
                let col: D2D1_COLOR_F = if k % 2 == 0 { bp.accent } else { theme::with_alpha(bp.text, 0.90) };
                ctx.fill_circle(px, py, pr, col);
            }
            ctx.fill_circle(cx, cy, 3.0 * scale, theme::CRISP_WHITE);
        }
        "windows" => {
            let gap = 1.8 * scale;
            let q = 6.2 * scale;
            let col = if hov { bp.accent } else { bp.text };
            ctx.fill_rrect(Rect::new(cx - q - gap * 0.5, cy - q - gap * 0.5, q, q), 1.5, col);
            ctx.fill_rrect(Rect::new(cx + gap * 0.5, cy - q - gap * 0.5, q, q), 1.5, col);
            ctx.fill_rrect(Rect::new(cx - q - gap * 0.5, cy + gap * 0.5, q, q), 1.5, col);
            ctx.fill_rrect(Rect::new(cx + gap * 0.5, cy + gap * 0.5, q, q), 1.5, col);
        }
        _ => {
            // AuraOS signature sparkle/orb glyph
            ctx.fill_radial_glow(cx, cy, 14.0 * scale, theme::with_alpha(bp.accent, 0.45), theme::rgba(0, 0, 0, 0.0));
            ctx.draw_vector_icon(VectorIcon::Sparkle, cx, cy, 17.0 * scale, bp.accent);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_bloom_tile(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    bp: &BloomPalette,
    id: &str,
    r: Rect,
    icon_path: &str,
    fallback: VectorIcon,
    is_running: bool,
    is_active: bool,
    spring_scale: f32,
    icon_only: bool,
) {
    let hov = state.hovered_id.as_deref() == Some(id);
    let pressed = state.pressed_id.as_deref() == Some(id);
    let scale = if pressed { 0.95 } else { spring_scale.clamp(0.95, 1.44) };
    let pop = (scale - 1.0).max(0.0) * 18.0;
    let cx = r.x + r.w * 0.5;
    let cy = r.y + r.h * 0.5 - pop;
    let sw = r.w * scale;
    let sh = r.h * scale;
    let sr = Rect::new(cx - sw * 0.5, cy - sh * 0.5, sw, sh);

    if !icon_only || is_active || hov {
        let bg = if is_active {
            bp.accent_soft
        } else if hov {
            bp.pill_hover
        } else {
            bp.pill_bg
        };
        let border = if is_active || hov { bp.accent } else { bp.border };
        ctx.fill_card(sr, 12.0 * scale.min(1.2), bg, border);
    }

    let ic_sz = 27.0 * scale;
    let ic_rect = Rect::new(cx - ic_sz * 0.5, cy - ic_sz * 0.5, ic_sz, ic_sz);
    if icon_path.is_empty() || !ctx.draw_app_icon(icon_path, ic_rect) {
        let col = if is_active { bp.accent } else { bp.text };
        ctx.draw_vector_icon(fallback, cx, cy, 17.0 * scale, col);
    }

    if is_running {
        let dw = if is_active { 14.0 } else { 5.0 };
        let dot_col = if is_active { bp.accent } else { bp.text_muted };
        ctx.fill_rrect(Rect::new(r.x + r.w * 0.5 - dw * 0.5, r.y + r.h + 2.5, dw, 3.2), 1.6, dot_col);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::RunningWindow;

    #[test]
    fn bloom_dock_icon_center_never_degenerate_even_when_hidden_or_unmatched() {
        let mut state = AppState::new(1920, 1080);
        state.settings.ui_shell_style = "Bloom".into();
        state.settings.bloom_scale = 1.0;
        state.open_windows = vec![
            RunningWindow {
                hwnd: 1001,
                pid: 101,
                title: "Archivos".into(),
                process_name: "AuraFiles".into(),
                exe_path: String::new(),
                is_active: false,
                is_minimized: false,
            },
            RunningWindow {
                hwnd: 2002,
                pid: 202,
                title: "Browser".into(),
                process_name: "chrome".into(),
                exe_path: String::new(),
                is_active: true,
                is_minimized: false,
            },
        ];

        for mode in ["Fixed", "Smart", "Peek"] {
            state.settings.bloom_dock_mode = mode.into();
            state.dock_hidden = mode == "Peek";

            // Degenerate (0,0,0,0) dock_geo must fall back cleanly to valid bottom-center dock bounds
            for hwnd in [0, 1001, 2002, 9999] {
                let (gx, gy) = bloom_dock_icon_screen_center(&state, (0, 0, 0, 0), hwnd);
                assert!(gx.is_finite() && gy.is_finite());
                assert!(gx > 100.0 && gy > 200.0, "degenerate center ({}, {}) for mode={} hwnd={}", gx, gy, mode, hwnd);
            }

            // Explicit dock_geo: AuraFiles & open window must have distinct valid X centers inside geo
            let geo = bloom_dock_geometry(&state, 1920, 1080, 0.0);
            let (fx, fy) = bloom_dock_icon_screen_center(&state, geo, 1001);
            let (bx, by) = bloom_dock_icon_screen_center(&state, geo, 2002);
            assert!((fx - bx).abs() >= TILE_STEP * 0.5);
            assert!((fy - by).abs() < 1.0);
            assert!(fx >= geo.0 as f32 && fx <= (geo.0 + geo.2) as f32);
            assert!(bx >= geo.0 as f32 && bx <= (geo.0 + geo.2) as f32);
        }
    }
}
