//! Native Direct2D port of Bloom's Top Dynamic Island Notch (`src/App.tsx` + `App.css`)
//! fused with AuraOS's 5-Mode Switcher, Active Window Traffic Lights, AuraNotify & SMTC Player.

use crate::bloom_agents::{AgentAlertState, QueuedAgentAlert};
use crate::bloom_theme::{self, BloomPalette};
use crate::models::{now_unix_ms, NowPlaying};
use crate::renderer::{BloomEdge, DrawCtx, Rect, TextStyle};
use crate::theme::{self, VectorIcon};
use crate::ui_calendar;
use crate::ui_mode_wheel;
use crate::ui_radio_popover;
use crate::ui_state::{Action, AppState, BloomNotchPanel, HitRegion, RadioPopoverKind, SliderDragKind};
use windows::Win32::System::SystemInformation::GetLocalTime;

pub const FLARE_W: f32 = 13.0;

fn scale_hits(hits: &mut [HitRegion], scale: f32, dx: f32, dy: f32) {
    for h in hits.iter_mut() {
        h.rect = Rect::new(
            h.rect.x * scale + dx,
            h.rect.y * scale + dy,
            h.rect.w * scale,
            h.rect.h * scale,
        );
        if let Some(ref mut sl) = h.slider {
            match sl {
                SliderDragKind::MasterVolume { x, w }
                | SliderDragKind::Brightness { x, w }
                | SliderDragKind::MediaSeek { x, w } => {
                    *x = *x * scale + dx;
                    *w *= scale;
                }
                _ => {}
            }
        }
    }
}

pub fn format_notch_clock(use_24h: bool) -> String {
    let st = unsafe { GetLocalTime() };
    if use_24h {
        format!("{:02}:{:02}", st.wHour, st.wMinute)
    } else {
        let h12 = match st.wHour % 12 {
            0 => 12,
            v => v,
        };
        let suffix = if st.wHour >= 12 { "PM" } else { "AM" };
        format!("{}:{:02} {}", h12, st.wMinute, suffix)
    }
}

pub fn active_media_ref(state: &AppState) -> &NowPlaying {
    if state.now_playing.active || state.now_playing.is_playing {
        &state.now_playing
    } else if state.spotify_media.active || state.spotify_media.is_playing {
        &state.spotify_media
    } else if state.ytm_media.active || state.ytm_media.is_playing {
        &state.ytm_media
    } else {
        &state.now_playing
    }
}

pub fn has_fresh_banner(state: &AppState) -> bool {
    state.settings.aura_notifications
        && !state.settings.aura_notify_dnd
        && !state.active_banners.is_empty()
}

/// Returns right-side Bloom notch status keys, automatically ensuring `"battery"` is visible on laptops.
pub fn effective_right_keys(state: &AppState) -> Vec<String> {
    let mut right: Vec<String> = state.settings.bloom_status_right.iter().take(2).cloned().collect();
    if state.battery_status.is_some() {
        let has_bat = state
            .settings
            .bloom_status_left
            .iter()
            .chain(state.settings.bloom_status_right.iter())
            .any(|k| k.eq_ignore_ascii_case("battery"));
        if !has_bat {
            if right.len() >= 2 {
                right[0] = "battery".to_string();
            } else {
                right.insert(0, "battery".to_string());
            }
        }
    }
    right
}

pub fn target_notch_dims(state: &AppState) -> (f32, f32, f32) {
    if state.bloom_notch_open {
        return match state.bloom_notch_panel {
            BloomNotchPanel::Music => {
                if state.settings.bloom_media_layout.eq_ignore_ascii_case("Compact") {
                    (332.0, 128.0, 22.0)
                } else {
                    (382.0, 188.0, 24.0)
                }
            }
            BloomNotchPanel::CommandCenter => (438.0, 326.0, 26.0),
            BloomNotchPanel::Calendar => (434.0, 266.0, 28.0),
            BloomNotchPanel::Devices => (432.0, 272.0, 26.0),
            BloomNotchPanel::AuraHub => (446.0, 236.0, 26.0),
        };
    }

    let hover_w = if state.bloom_notch_hovered { 12.0 } else { 0.0 };
    let hover_h = if state.bloom_notch_hovered { 2.0 } else { 0.0 };

    if has_fresh_banner(state) {
        return (356.0, 44.0, 20.0);
    }

    if state.settings.bloom_agent_alerts && state.bloom_agents.active.is_some() {
        return (304.0 + hover_w, 36.0 + hover_h, 18.0);
    }

    let media = active_media_ref(state);
    if state.settings.bloom_music_compact_notch && (media.is_playing || media.active) {
        let bat_w = if state.battery_status.is_some() { 54.0 } else { 0.0 };
        return (298.0 + bat_w + hover_w, 34.0 + hover_h, 18.0);
    }

    let right_keys = effective_right_keys(state);
    let left_n = state.settings.bloom_status_left.len().min(3) as f32;
    let right_n = right_keys.len().min(3) as f32;
    let pomo_w = if state.pomodoro_active { 46.0 } else { 0.0 };
    let bat_pad = if state.battery_status.is_some() { 24.0 } else { 0.0 };
    let base_w = (128.0 + (left_n + right_n) * 48.0 + pomo_w + bat_pad).clamp(198.0, 418.0);
    (base_w + hover_w, 34.0 + hover_h, 18.0)
}

pub fn notch_window_rect(state: &AppState, sw: i32) -> (i32, i32, i32, i32) {
    notch_window_rect_with_reveal(state, sw, 1.0)
}

/// Computes the stable Direct2D/DXGI envelope for the Bloom Dynamic Island.
/// When `reveal <= 0.02`, returns a minimal `2x2` size for zero GPU RAM while tucked.
/// Otherwise keeps `win_h` fixed at the full pill envelope so reveal slides NEVER thrash `ResizeBuffers`.
pub fn notch_window_rect_with_reveal(state: &AppState, sw: i32, reveal: f32) -> (i32, i32, i32, i32) {
    let r = if reveal.is_finite() { reveal.clamp(0.0, 1.0) } else { 1.0 };
    if r <= 0.02 {
        return (((sw / 2) - 1).max(0), 0, 2, 2);
    }
    let scale = state.settings.bloom_scale.clamp(0.80, 1.30);
    let (tw, th, _) = target_notch_dims(state);
    let pw = state.bloom_notch_w.value.max(tw);
    let ph = state.bloom_notch_h.value.max(th);
    let win_w = ((pw + FLARE_W * 2.0 + 12.0) * scale).ceil() as i32;
    let win_h = ((ph + 12.0) * scale).ceil() as i32;
    let x = ((sw - win_w) / 2).max(0);
    (x, 0, win_w.max(2), win_h.max(2))
}

pub fn render_bloom_notch(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    win_w: f32,
    win_h: f32,
    hits: &mut Vec<HitRegion>,
) {
    render_bloom_notch_inner(ctx, state, win_w, win_h, 0.0, 0.0, 1.0, hits);
}

pub fn render_bloom_notch_with_reveal(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    win_w: f32,
    win_h: f32,
    reveal: f32,
    hits: &mut Vec<HitRegion>,
) {
    render_bloom_notch_inner(ctx, state, win_w, win_h, 0.0, 0.0, reveal, hits);
}

pub fn render_bloom_notch_at(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    win_w: f32,
    win_h: f32,
    off_x: f32,
    off_y: f32,
    hits: &mut Vec<HitRegion>,
) {
    render_bloom_notch_inner(ctx, state, win_w, win_h, off_x, off_y, 1.0, hits);
}

#[allow(clippy::too_many_arguments)]
fn render_bloom_notch_inner(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    win_w: f32,
    win_h: f32,
    off_x: f32,
    off_y: f32,
    reveal: f32,
    hits: &mut Vec<HitRegion>,
) {
    hits.clear();

    if win_w < 8.0 || win_h < 8.0 {
        return;
    }
    let raw_scale = state.settings.bloom_scale;
    let scale = if raw_scale.is_finite() { raw_scale.clamp(0.80, 1.30) } else { 1.0 };
    let logical_win_w = (win_w / scale).max(180.0);
    let max_pw = (logical_win_w - FLARE_W * 2.0 - 2.0).max(160.0);
    let raw_pw = state.bloom_notch_w.value;
    let pill_w = if raw_pw.is_finite() { raw_pw.clamp(160.0, max_pw) } else { 198.0 };
    let raw_ph = state.bloom_notch_h.value;
    let pill_h = if raw_ph.is_finite() { raw_ph.max(24.0) } else { 32.0 };
    let raw_pr = state.bloom_notch_r.value;
    let radius = if raw_pr.is_finite() { raw_pr.clamp(12.0, 30.0) } else { 18.0 };

    let opacity = if reveal.is_finite() { reveal.clamp(0.0, 1.0) } else { 1.0 };
    let ny_val = -(1.0 - opacity) * (pill_h + 8.0);
    let y_shift = ny_val * scale;

    if opacity <= 0.01 || pill_h + ny_val <= 2.0 {
        return;
    }

    ctx.set_transform_scale_origin(scale, 0.0, 0.0, off_x, off_y + y_shift);
    let bp = bloom_theme::resolve(&state.settings);
    let pill_x = (logical_win_w - pill_w) * 0.5;
    let pill = Rect::new(pill_x, 0.0, pill_w, pill_h);

    let _op_layer = if opacity < 0.99 {
        ctx.push_opacity_layer(
            Rect::new(pill.x - FLARE_W - 4.0, -2.0, pill.w + FLARE_W * 2.0 + 8.0, pill.h + 6.0),
            opacity,
        )
    } else {
        None
    };

    let shine = if state.settings.bloom_edge_shine {
        Some((bp.edge_line, bp.edge_side_light, bp.edge_highlight))
    } else {
        None
    };
    let surface_fill = if state.bloom_notch_open {
        bp.bg_expanded
    } else {
        bp.bg
    };

    ctx.fill_bloom_edge_surface(pill, radius, BloomEdge::Top, true, surface_fill, shine, FLARE_W);

    let _clip = ctx.push_rrect_mask_layer(
        Rect::new(pill.x - 2.0, 0.0, pill.w + 4.0, pill.h + 2.0),
        Rect::new(pill.x, -radius, pill.w, pill.h + radius),
        radius,
        1.0,
    );

    if state.bloom_notch_open {
        render_expanded(ctx, state, &bp, pill, hits);
    } else {
        render_collapsed(ctx, state, &bp, pill, hits);
    }

    if _clip.is_some() {
        ctx.pop_layer();
    }
    if _op_layer.is_some() {
        ctx.pop_layer();
    }
    ctx.reset_transform();
    scale_hits(hits, scale, off_x, off_y + y_shift);
}

fn render_collapsed(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    bp: &BloomPalette,
    pill: Rect,
    hits: &mut Vec<HitRegion>,
) {
    // Priority 1: Fresh AuraNotify live banner inside the Dynamic Island!
    if has_fresh_banner(state) {
        if let Some(note) = state.active_banners.first() {
            let dot_col = match note.accent_kind {
                crate::notifications::NotifyKind::Message => theme::EMERALD,
                crate::notifications::NotifyKind::Media => theme::VIOLET_LIGHT,
                crate::notifications::NotifyKind::Dev => theme::BLUE,
                crate::notifications::NotifyKind::Alert => theme::CORAL,
                crate::notifications::NotifyKind::System => bp.accent,
            };
            ctx.fill_circle(pill.x + 18.0, pill.h * 0.5, 5.0, dot_col);
            let title_r = Rect::new(pill.x + 30.0, 4.0, pill.w - 64.0, 17.0);
            let body_r = Rect::new(pill.x + 30.0, 21.0, pill.w - 64.0, 17.0);
            ctx.draw_text(&note.title, title_r, TextStyle::Small10Bold, bp.text);
            let sub = if note.body.is_empty() {
                note.app_name.as_str()
            } else {
                note.body.as_str()
            };
            ctx.draw_text(sub, body_r, TextStyle::Small9Reg, bp.text_muted);

            let dis_r = Rect::new(pill.x + pill.w - 28.0, pill.h * 0.5 - 10.0, 20.0, 20.0);
            ctx.fill_rrect(dis_r, 10.0, bp.pill_bg);
            ctx.draw_vector_icon(VectorIcon::Close, dis_r.x + 10.0, dis_r.y + 10.0, 9.0, bp.text_muted);
            hits.push(HitRegion {
                id: "bn_pill_body".into(),
                rect: pill,
                action: Action::ActivateNotification(note.id),
                right_action: Some(Action::BloomNotchOpenPanel(BloomNotchPanel::AuraHub)),
                tooltip: Some("Clic para enfocar notificación · Clic derecho Hub Aura".into()),
                slider: None,
            });
            hits.push(HitRegion {
                id: "bn_note_dismiss".into(),
                rect: dis_r,
                action: Action::DismissNotificationBanner(note.id),
                right_action: None,
                tooltip: Some("Descartar notificación".into()),
                slider: None,
            });
            return;
        }
    }

    // Priority 2: Active Live Agent Activity (Claude Code, Codex, OpenCode, AuraAgent)
    if state.settings.bloom_agent_alerts {
        if let Some(ref entry) = state.bloom_agents.active {
            render_collapsed_agent(ctx, bp, pill, entry, hits);
            return;
        }
    }

    // Priority 3: Compact Music Island (artwork + ambient glow + clock + 5-band spring visualizer)
    let media = active_media_ref(state);
    if state.settings.bloom_music_compact_notch && (media.is_playing || media.active) {
        let art_r = Rect::new(pill.x + 10.0, (pill.h - 22.0) * 0.5, 22.0, 22.0);
        if state.settings.bloom_media_ambience {
            ctx.fill_radial_glow(
                art_r.x + 11.0,
                art_r.y + 11.0,
                20.0,
                theme::with_alpha(bp.accent, 0.38),
                theme::rgba(0, 0, 0, 0.0),
            );
        }
        let drew_art = media
            .cover_path
            .as_deref()
            .is_some_and(|cp| ctx.draw_image_rrect(cp, art_r, 6.0, 1.0));
        if !drew_art {
            ctx.fill_rrect(art_r, 6.0, bp.accent_soft);
            ctx.draw_vector_icon(VectorIcon::MusicNote, art_r.x + 11.0, art_r.y + 11.0, 11.0, bp.accent);
        }

        // Center clock + optional pomodoro badge (leave room for laptop battery badge + visualizer on right)
        let bat_reserve = if state.battery_status.is_some() { 50.0 } else { 0.0 };
        let clock = format_notch_clock(state.settings.bloom_time_24h);
        let clk_str = if state.pomodoro_active {
            format!("{} · {:02}:{:02}", clock, state.pomodoro_secs_left / 60, state.pomodoro_secs_left % 60)
        } else {
            clock
        };
        let title_r = Rect::new(pill.x + 40.0, 0.0, (pill.w - 94.0 - bat_reserve).max(76.0), pill.h);
        let center_label = if media.title.is_empty() || media.title == "Sin reproducción activa" {
            clk_str
        } else {
            format!("{}  ·  {}", clk_str, media.title)
        };
        ctx.draw_text_center(&center_label, title_r, TextStyle::Small10Bold, bp.text);

        // Laptop Battery indicator right before the visualizer
        if let Some((pct, charging)) = state.battery_status {
            let bx = pill.x + pill.w - if state.settings.bloom_media_visualizer { 92.0 } else { 58.0 };
            let bcol = DrawCtx::battery_color_for(pct, charging, bp.text);
            ctx.draw_battery_glyph(bx + 8.0, pill.h * 0.5, 8.2, pct, charging, bcol, bcol);
            let btxt = if charging { format!("{}%+", pct) } else { format!("{}%", pct) };
            ctx.draw_text(&btxt, Rect::new(bx + 17.0, 0.0, 32.0, pill.h), TextStyle::Small9Reg, bcol);
        }

        // Right 5-band spring audio visualizer
        if state.settings.bloom_media_visualizer {
            let vx = pill.x + pill.w - 42.0;
            let vy_mid = pill.h * 0.5;
            for (i, sp) in state.bloom_viz_bars.iter().enumerate() {
                let norm = if media.is_playing { sp.value.clamp(0.18, 1.0) } else { 0.22 };
                let bh = 3.5 + norm * 12.5;
                let bar = Rect::new(vx + i as f32 * 5.2, vy_mid - bh * 0.5, 3.0, bh);
                let col = if media.is_playing { bp.accent } else { bp.text_muted };
                ctx.fill_rrect(bar, 1.5, col);
            }
        }

        hits.push(HitRegion {
            id: "bn_pill_music".into(),
            rect: pill,
            action: Action::BloomNotchOpenPanel(BloomNotchPanel::Music),
            right_action: Some(Action::BloomNotchOpenPanel(BloomNotchPanel::AuraHub)),
            tooltip: Some("Isla Bloom (Música) · Clic expandir · Rueda cambiar panel".into()),
            slider: None,
        });
        return;
    }

    // Priority 4: Standard Bloom Status Pill (Left widgets | Clock + Aura Mode Dot | Right widgets)
    let clock = format_notch_clock(state.settings.bloom_time_24h);
    let full_clock = if state.pomodoro_active {
        format!("{} · {:02}:{:02}", clock, state.pomodoro_secs_left / 60, state.pomodoro_secs_left % 60)
    } else {
        clock
    };
    let (_, _, _, (mr, mg, mb)) = ui_mode_wheel::mode_meta(state.mode);
    let mode_col = theme::rgb(mr, mg, mb);

    let side_w = ((pill.w - 116.0) * 0.5).max(30.0);
    draw_status_cluster(
        ctx,
        state,
        bp,
        &state.settings.bloom_status_left,
        Rect::new(pill.x + 12.0, 0.0, side_w, pill.h),
        false,
    );

    // Center clock + subtle Aura mode indicator dot
    let clk_w = if state.pomodoro_active { 126.0 } else { 96.0 };
    let clk_x = pill.x + (pill.w - clk_w) * 0.5;
    ctx.fill_circle(clk_x + 7.0, pill.h * 0.5, 3.2, mode_col);
    ctx.draw_text_center(
        &full_clock,
        Rect::new(clk_x + 12.0, 0.0, clk_w - 14.0, pill.h),
        TextStyle::Body12Semi,
        bp.text,
    );

    let right_keys = effective_right_keys(state);
    draw_status_cluster(
        ctx,
        state,
        bp,
        &right_keys,
        Rect::new(pill.x + pill.w - side_w - 12.0, 0.0, side_w, pill.h),
        true,
    );

    // Subtle unread/update indicator dot
    if state.pending_update.is_some() {
        ctx.fill_circle(pill.x + pill.w - 9.0, 8.0, 2.5, theme::EMERALD);
    } else if state.notify_history.iter().any(|n| !n.read) {
        ctx.fill_circle(pill.x + pill.w - 9.0, 8.0, 2.5, theme::CORAL);
    }

    hits.push(HitRegion {
        id: "bn_pill_status".into(),
        rect: pill,
        action: Action::BloomNotchToggleOpen,
        right_action: Some(Action::BloomNotchOpenPanel(BloomNotchPanel::AuraHub)),
        tooltip: Some("Isla Dinámica Bloom · Clic abrir · Rueda cambiar panel · Clic derecho Aura Hub".into()),
        slider: None,
    });
}

fn render_collapsed_agent(
    ctx: &mut DrawCtx<'_>,
    bp: &BloomPalette,
    pill: Rect,
    entry: &QueuedAgentAlert,
    hits: &mut Vec<HitRegion>,
) {
    let dot_col = match entry.alert.kind.as_str() {
        "working" => theme::EMERALD,
        "attention" => theme::AMBER,
        "error" => theme::CORAL,
        _ => bp.accent,
    };
    ctx.fill_radial_glow(
        pill.x + 20.0,
        pill.h * 0.5,
        12.0,
        theme::with_alpha(dot_col, 0.42),
        theme::rgba(0, 0, 0, 0.0),
    );
    ctx.fill_circle(pill.x + 20.0, pill.h * 0.5, 4.5, dot_col);

    let msg = format!(
        "{} · {}",
        entry.alert.agent_display_name(),
        entry.alert.status_label_es()
    );
    ctx.draw_text(
        &msg,
        Rect::new(pill.x + 32.0, 0.0, pill.w - 94.0, pill.h),
        TextStyle::Small10Bold,
        bp.text,
    );
    let elapsed = AgentAlertState::elapsed_str(entry, now_unix_ms());
    ctx.draw_text_right(
        &elapsed,
        Rect::new(pill.x + pill.w - 64.0, 0.0, 48.0, pill.h),
        TextStyle::Mono11Med,
        dot_col,
    );

    hits.push(HitRegion {
        id: "bn_pill_agent".into(),
        rect: pill,
        action: Action::BloomNotchOpenPanel(BloomNotchPanel::Devices),
        right_action: Some(Action::BloomAgentDismiss(
            entry.alert.agent.clone(),
            entry.alert.session.clone(),
        )),
        tooltip: Some("Actividad en vivo de Agente IA · Clic ver · Clic derecho descartar".into()),
        slider: None,
    });
}

fn draw_status_cluster(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    bp: &BloomPalette,
    keys: &[String],
    area: Rect,
    align_right: bool,
) {
    let mut bat_val: Option<(u8, bool)> = None;
    let mut text_items: Vec<String> = Vec::new();
    for k in keys.iter().take(2) {
        match k.to_ascii_lowercase().as_str() {
            "battery" => {
                if let Some((pct, chg)) = state.battery_status {
                    bat_val = Some((pct, chg));
                }
            }
            "weather" => {
                text_items.push(if state.weather.loaded {
                    format!("{}°", state.weather.temp_c)
                } else {
                    "--°".to_string()
                });
            }
            "cpu" => text_items.push(format!("{}%", state.cpu_pct.round() as i32)),
            "ram" => text_items.push(format!("R{}%", state.ram_pct)),
            "disk" => {
                if let Some(d) = state.drives.first() {
                    text_items.push(format!("{}%D", d.used_pct.round() as i32));
                }
            }
            "net" => text_items.push(match state.radios.net_kind {
                crate::radios::NetKind::Ethernet => "ETH".to_string(),
                crate::radios::NetKind::Wifi => "WiFi".to_string(),
                crate::radios::NetKind::Offline => "Off".to_string(),
            }),
            _ => {}
        }
    }
    if bat_val.is_none() && text_items.is_empty() {
        return;
    }

    let cy = area.y + area.h * 0.5;
    if let Some((pct, chg)) = bat_val {
        let bat_col = DrawCtx::battery_color_for(pct, chg, bp.text);
        let bat_txt = if chg { format!("{}%+", pct) } else { format!("{}%", pct) };
        let bat_w = if chg || pct >= 100 { 48.0 } else { 42.0 };
        if align_right {
            let bat_x = area.x + area.w - bat_w;
            ctx.draw_battery_glyph(bat_x + 8.0, cy, 8.6, pct, chg, bat_col, bat_col);
            ctx.draw_text(
                &bat_txt,
                Rect::new(bat_x + 17.0, area.y, (bat_w - 17.0).max(20.0), area.h),
                TextStyle::Small10Bold,
                bat_col,
            );
            if !text_items.is_empty() && area.w > bat_w + 18.0 {
                let joined = format!("{} ·", text_items.join(" · "));
                ctx.draw_text_right(
                    &joined,
                    Rect::new(area.x, area.y, (area.w - bat_w - 4.0).max(16.0), area.h),
                    TextStyle::Small10Bold,
                    bp.text_muted,
                );
            }
        } else {
            ctx.draw_battery_glyph(area.x + 8.0, cy, 8.6, pct, chg, bat_col, bat_col);
            ctx.draw_text(
                &bat_txt,
                Rect::new(area.x + 17.0, area.y, (bat_w - 17.0).max(20.0), area.h),
                TextStyle::Small10Bold,
                bat_col,
            );
            if !text_items.is_empty() && area.w > bat_w + 18.0 {
                let joined = format!("· {}", text_items.join(" · "));
                ctx.draw_text(
                    &joined,
                    Rect::new(area.x + bat_w + 2.0, area.y, (area.w - bat_w - 2.0).max(16.0), area.h),
                    TextStyle::Small10Bold,
                    bp.text_muted,
                );
            }
        }
        return;
    }

    let joined = text_items.join(" · ");
    if align_right {
        ctx.draw_text_right(&joined, area, TextStyle::Small10Bold, bp.text_muted);
    } else {
        ctx.draw_text(&joined, area, TextStyle::Small10Bold, bp.text_muted);
    }
}

fn render_expanded(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    bp: &BloomPalette,
    pill: Rect,
    hits: &mut Vec<HitRegion>,
) {
    // Top Header Navigation Tabs + Cycle Arrows + Close Button
    let pad = 16.0;
    let hx = pill.x + pad;
    let hy = 10.0;
    let hw = pill.w - pad * 2.0;

    let close_r = Rect::new(hx + hw - 22.0, hy, 22.0, 22.0);
    let close_hov = state.hovered_id.as_deref() == Some("bn_close");
    ctx.fill_rrect(close_r, 11.0, if close_hov { theme::CORAL_BG } else { bp.pill_bg });
    ctx.draw_vector_icon(
        VectorIcon::Close,
        close_r.x + 11.0,
        close_r.y + 11.0,
        9.5,
        if close_hov { theme::CORAL } else { bp.text_muted },
    );
    hits.push(HitRegion {
        id: "bn_close".into(),
        rect: close_r,
        action: Action::BloomNotchClose,
        right_action: None,
        tooltip: Some("Contraer Isla Bloom".into()),
        slider: None,
    });

    let next_r = Rect::new(close_r.x - 26.0, hy, 22.0, 22.0);
    let prev_r = Rect::new(next_r.x - 24.0, hy, 22.0, 22.0);
    for (id, r, ic, dir) in [
        ("bn_prev_p", prev_r, VectorIcon::ChevronLeft, -1i8),
        ("bn_next_p", next_r, VectorIcon::ChevronRight, 1i8),
    ] {
        let hov = state.hovered_id.as_deref() == Some(id);
        ctx.fill_rrect(r, 11.0, if hov { bp.pill_hover } else { bp.pill_bg });
        ctx.draw_vector_icon(ic, r.x + 11.0, r.y + 11.0, 9.5, bp.text_muted);
        hits.push(HitRegion {
            id: id.into(),
            rect: r,
            action: Action::BloomNotchCyclePanel(dir),
            right_action: None,
            tooltip: None,
            slider: None,
        });
    }

    // Panel Tabs (left side of header, proportional width so long labels never clip)
    let tabs_avail = (prev_r.x - hx - 8.0).max(160.0);
    let weights = [0.95f32, 1.0, 1.0, 1.48, 0.82];
    let total_w: f32 = weights.iter().sum();
    let usable_tabs_w = (tabs_avail - 16.0).max(140.0);
    let mut tx = hx;
    for (i, &panel) in BloomNotchPanel::ALL.iter().enumerate() {
        let w_i = (usable_tabs_w * weights[i] / total_w).clamp(38.0, 92.0);
        let tr = Rect::new(tx, hy, w_i, 22.0);
        tx += w_i + 4.0;
        let active = state.bloom_notch_panel == panel;
        let tid = format!("bn_tab_{}", i);
        let hov = state.hovered_id.as_deref() == Some(tid.as_str());
        let bg = if active {
            bp.accent_soft
        } else if hov {
            bp.pill_hover
        } else {
            bp.group_bg
        };
        ctx.fill_card(
            tr,
            11.0,
            bg,
            if active { bp.accent } else { theme::rgba(0, 0, 0, 0.0) },
        );
        ctx.draw_text_center(
            panel.label(),
            tr,
            if active { TextStyle::Small10Bold } else { TextStyle::Small9Reg },
            if active { bp.text } else { bp.text_muted },
        );
        hits.push(HitRegion {
            id: tid,
            rect: tr,
            action: Action::BloomNotchOpenPanel(panel),
            right_action: None,
            tooltip: None,
            slider: None,
        });
    }

    let body = Rect::new(hx, 40.0, hw, (pill.h - 52.0).max(60.0));
    match state.bloom_notch_panel {
        BloomNotchPanel::Music => render_panel_music(ctx, state, bp, body, hits),
        BloomNotchPanel::CommandCenter => render_panel_cc(ctx, state, bp, body, hits),
        BloomNotchPanel::Calendar => render_panel_calendar(ctx, state, bp, body, hits),
        BloomNotchPanel::Devices => render_panel_devices(ctx, state, bp, body, hits),
        BloomNotchPanel::AuraHub => render_panel_aura_hub(ctx, state, bp, body, hits),
    }
}

fn render_panel_music(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    bp: &BloomPalette,
    body: Rect,
    hits: &mut Vec<HitRegion>,
) {
    let media = active_media_ref(state);
    let compact = state.settings.bloom_media_layout.eq_ignore_ascii_case("Compact");
    let art_sz = if compact { 52.0 } else { 80.0 };
    let art_r = Rect::new(body.x, body.y + 4.0, art_sz, art_sz);

    if state.settings.bloom_media_ambience {
        ctx.fill_radial_glow(
            art_r.x + art_sz * 0.5,
            art_r.y + art_sz * 0.5,
            art_sz * 0.9,
            theme::with_alpha(bp.accent, if media.is_playing { 0.36 } else { 0.16 }),
            theme::rgba(0, 0, 0, 0.0),
        );
    }

    let drew_art = media
        .cover_path
        .as_deref()
        .is_some_and(|cp| ctx.draw_image_rrect(cp, art_r, 14.0, 1.0));
    if !drew_art {
        ctx.fill_card(art_r, 14.0, bp.pill_bg, bp.border);
        ctx.draw_vector_icon(
            VectorIcon::MusicNote,
            art_r.x + art_sz * 0.5,
            art_r.y + art_sz * 0.5,
            art_sz * 0.36,
            bp.accent,
        );
    }

    let tx = art_r.x + art_sz + 14.0;
    let tw = (body.w - art_sz - 14.0).max(120.0);
    let title = if media.title.is_empty() {
        "Sin reproducción activa"
    } else {
        media.title.as_str()
    };
    let artist = if media.artist.is_empty() {
        media.source_app.as_str()
    } else {
        media.artist.as_str()
    };
    ctx.draw_text(title, Rect::new(tx, body.y + 4.0, tw - 48.0, 20.0), TextStyle::Title14Semi, bp.text);
    ctx.draw_text(artist, Rect::new(tx, body.y + 24.0, tw - 48.0, 16.0), TextStyle::Body11Med, bp.text_muted);

    // 5-band spring audio visualizer on top-right
    if state.settings.bloom_media_visualizer {
        let vx = tx + tw - 32.0;
        let vy_mid = body.y + 20.0;
        for (i, sp) in state.bloom_viz_bars.iter().enumerate() {
            let norm = if media.is_playing { sp.value.clamp(0.18, 1.0) } else { 0.20 };
            let bh = 4.0 + norm * 16.0;
            ctx.fill_rrect(
                Rect::new(vx + i as f32 * 5.8, vy_mid - bh * 0.5, 3.4, bh),
                1.7,
                if media.is_playing { bp.accent } else { bp.text_muted },
            );
        }
    }

    // Timeline seek slider
    let seek_y = if compact { body.y + 48.0 } else { body.y + 62.0 };
    let prog = media.live_progress();
    let cur_lbl = NowPlaying::format_time(media.live_position_sec());
    let dur_lbl = NowPlaying::format_time(media.duration_sec);
    let track_r = Rect::new(tx, seek_y, tw, 8.0);
    ctx.fill_rrect(track_r, 4.0, bp.pill_bg);
    if prog > 0.01 {
        ctx.fill_rrect(Rect::new(track_r.x, track_r.y, track_r.w * prog, track_r.h), 4.0, bp.accent);
    }
    if !compact {
        ctx.draw_text(&cur_lbl, Rect::new(tx, seek_y + 11.0, 56.0, 14.0), TextStyle::Small9Reg, bp.text_muted);
        ctx.draw_text_right(&dur_lbl, Rect::new(tx + tw - 56.0, seek_y + 11.0, 56.0, 14.0), TextStyle::Small9Reg, bp.text_muted);
    }
    hits.push(HitRegion {
        id: "bn_media_seek".into(),
        rect: track_r.inset(-4.0, -7.0),
        action: Action::MediaSeek(0.5),
        right_action: None,
        tooltip: Some("Buscar en pista".into()),
        slider: Some(SliderDragKind::MediaSeek { x: track_r.x, w: track_r.w }),
    });

    // Transport Controls centered below
    let ctrl_y = if compact { body.y + 64.0 } else { body.y + 98.0 };
    let cx = body.x + body.w * 0.5;
    let btns = [
        ("bn_m_prev", cx - 56.0, 32.0, VectorIcon::Prev, Action::MediaPrev, false),
        ("bn_m_pp", cx - 18.0, 36.0, if media.is_playing { VectorIcon::Pause } else { VectorIcon::Play }, Action::MediaPlayPause, true),
        ("bn_m_next", cx + 24.0, 32.0, VectorIcon::Next, Action::MediaNext, false),
    ];
    for (id, bx, sz, ic, act, primary) in btns {
        let br = Rect::new(bx, ctrl_y, sz, sz);
        let hov = state.hovered_id.as_deref() == Some(id);
        let bg = if primary {
            bp.accent
        } else if hov {
            bp.pill_hover
        } else {
            bp.pill_bg
        };
        ctx.fill_rrect(br, sz * 0.5, bg);
        let ic_col = if primary { theme::CRISP_WHITE } else { bp.text };
        ctx.draw_vector_icon(ic, br.x + sz * 0.5, br.y + sz * 0.5, sz * 0.42, ic_col);
        hits.push(HitRegion {
            id: id.into(),
            rect: br,
            action: act,
            right_action: None,
            tooltip: None,
            slider: None,
        });
    }
}

fn render_panel_cc(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    bp: &BloomPalette,
    body: Rect,
    hits: &mut Vec<HitRegion>,
) {
    // 6 Quick Toggle Tiles (3 cols x 2 rows)
    let tile_w = (body.w - 16.0) / 3.0;
    let tile_h = 42.0;

    let wifi_sub = if !state.radios.wifi_on {
        "OFF · Clic der.".to_string()
    } else if !state.radios.wifi_ssid.is_empty() {
        state.radios.wifi_ssid.clone()
    } else if !state.cc_wifi_networks.is_empty() {
        format!("{} redes ›", state.cc_wifi_networks.len())
    } else if state.radios.ethernet_up {
        "Ethernet".to_string()
    } else {
        "Clic der. redes".to_string()
    };

    let bt_conn = state.bt_devices.iter().find(|d| d.connected).map(|d| d.name.as_str());
    let bt_sub = if !state.radios.bt_on {
        "OFF · Clic der.".to_string()
    } else if let Some(name) = bt_conn {
        name.to_string()
    } else if !state.bt_devices.is_empty() {
        format!("{} disp. ›", state.bt_devices.len())
    } else {
        "Clic der. disp.".to_string()
    };

    let tiles = [
        (
            "bn_cc_wifi",
            "Wi-Fi",
            Some(wifi_sub),
            VectorIcon::Wifi,
            state.radios.wifi_on,
            Action::ToggleWifiRadio,
            Some(Action::ToggleRadioPopover(RadioPopoverKind::Wifi)),
            Some("Clic: Wi-Fi ON/OFF · Clic der.: ver redes disponibles"),
        ),
        (
            "bn_cc_bt",
            "Bluetooth",
            Some(bt_sub),
            VectorIcon::Bluetooth,
            state.radios.bt_on,
            Action::ToggleBluetoothRadio,
            Some(Action::ToggleRadioPopover(RadioPopoverKind::Bluetooth)),
            Some("Clic: Bluetooth ON/OFF · Clic der.: ver dispositivos Bluetooth"),
        ),
        (
            "bn_cc_dnd",
            "No Molestar",
            None,
            VectorIcon::Bell,
            state.settings.aura_notify_dnd,
            Action::ToggleDndMode,
            None,
            None,
        ),
        (
            "bn_cc_nl",
            "Luz Nocturna",
            None,
            VectorIcon::Moon,
            state.settings.night_light,
            Action::ToggleNightLight,
            None,
            None,
        ),
        (
            "bn_cc_cafe",
            "Café Activo",
            None,
            VectorIcon::Coffee,
            state.settings.keep_awake,
            Action::ToggleKeepAwake,
            None,
            None,
        ),
        (
            "bn_cc_hs",
            "Hotspot",
            None,
            VectorIcon::Sparkle,
            state.radios.hotspot.is_on,
            Action::ToggleHotspot,
            None,
            None,
        ),
    ];
    for (i, (id, lbl, sub_opt, ic, on, act, right_act, tip)) in tiles.into_iter().enumerate() {
        let col = (i % 3) as f32;
        let row = (i / 3) as f32;
        let r = Rect::new(body.x + col * (tile_w + 8.0), body.y + row * (tile_h + 7.0), tile_w, tile_h);
        let hov = state.hovered_id.as_deref() == Some(id);
        let bg = if on {
            bp.accent
        } else if hov {
            bp.pill_hover
        } else {
            bp.group_bg
        };
        ctx.fill_card(r, 12.0, bg, if on { bp.accent } else { bp.border });
        let fg = if on { theme::CRISP_WHITE } else { bp.text };
        ctx.draw_vector_icon(ic, r.x + 17.0, r.y + tile_h * 0.5, 13.0, fg);
        if let Some(sub) = sub_opt {
            ctx.draw_text(lbl, Rect::new(r.x + 30.0, r.y + 5.0, r.w - 34.0, 16.0), TextStyle::Small10Bold, fg);
            ctx.draw_text(
                &sub,
                Rect::new(r.x + 30.0, r.y + 21.0, r.w - 34.0, 14.0),
                TextStyle::Small9Reg,
                if on { theme::rgba(255, 255, 255, 0.85) } else { bp.text_muted },
            );
        } else {
            ctx.draw_text(lbl, Rect::new(r.x + 30.0, r.y, r.w - 34.0, tile_h), TextStyle::Small10Bold, fg);
        }
        hits.push(HitRegion {
            id: id.into(),
            rect: r,
            action: act,
            right_action: right_act,
            tooltip: tip.map(|s| s.to_string()),
            slider: None,
        });
    }

    // Volume & Brightness interactive capsule sliders
    let mut sy = body.y + 98.0;
    let vol_frac = if state.master_muted { 0.0 } else { (state.master_vol as f32 / 100.0).clamp(0.0, 1.0) };
    let bri_frac = ((state.settings.brightness_pct as f32 - 35.0) / 65.0).clamp(0.0, 1.0);

    for (id, btn_id, ic, lbl, val_txt, frac, act, slider_maker) in [
        (
            "bn_cc_vol_sl",
            "bn_cc_mute",
            if state.master_muted { VectorIcon::VolumeMute } else { VectorIcon::Volume },
            "Volumen",
            if state.master_muted { "MUTE".to_string() } else { format!("{}%", state.master_vol) },
            vol_frac,
            Action::ToggleMasterMute,
            true,
        ),
        (
            "bn_cc_bri_sl",
            "bn_cc_bri_btn",
            VectorIcon::Sun,
            "Brillo",
            format!("{}%", state.settings.brightness_pct),
            bri_frac,
            Action::ToggleNightLight,
            false,
        ),
    ] {
        let icon_r = Rect::new(body.x, sy, 26.0, 24.0);
        ctx.fill_rrect(icon_r, 8.0, bp.pill_bg);
        ctx.draw_vector_icon(ic, icon_r.x + 13.0, icon_r.y + 12.0, 11.5, bp.text);
        hits.push(HitRegion {
            id: btn_id.into(),
            rect: icon_r,
            action: act,
            right_action: None,
            tooltip: Some(lbl.into()),
            slider: None,
        });

        let bar_r = Rect::new(body.x + 34.0, sy + 4.0, body.w - 84.0, 16.0);
        ctx.fill_rrect(bar_r, 8.0, bp.pill_bg);
        let fill_w = (bar_r.w * frac).max(if frac > 0.02 { 14.0 } else { 0.0 });
        if fill_w > 0.0 {
            ctx.fill_rrect(Rect::new(bar_r.x, bar_r.y, fill_w, bar_r.h), 8.0, bp.accent);
        }
        ctx.draw_text_right(&val_txt, Rect::new(body.x + body.w - 46.0, sy, 46.0, 24.0), TextStyle::Mono11Med, bp.text_muted);

        let sl = if slider_maker {
            SliderDragKind::MasterVolume { x: bar_r.x, w: bar_r.w }
        } else {
            SliderDragKind::Brightness { x: bar_r.x, w: bar_r.w }
        };
        hits.push(HitRegion {
            id: id.into(),
            rect: bar_r.inset(-2.0, -4.0),
            action: Action::BloomNotchOpenPanel(BloomNotchPanel::CommandCenter),
            right_action: None,
            tooltip: Some(lbl.into()),
            slider: Some(sl),
        });
        sy += 28.0;
    }

    // Direct 2-Column Live Preview Cards: Available Wi-Fi & Bluetooth Devices inside Bloom Notch!
    let pv_y = sy + 4.0;
    let pv_h = (body.y + body.h - 32.0 - pv_y).max(66.0);
    let pv_w = (body.w - 8.0) * 0.5;

    // Wi-Fi Preview Column
    let w_box = Rect::new(body.x, pv_y, pv_w, pv_h);
    ctx.fill_card(w_box, 12.0, bp.group_bg, bp.border);
    ctx.draw_text(
        &format!("WI-FI ({})", state.cc_wifi_networks.len()),
        Rect::new(w_box.x + 8.0, w_box.y + 4.0, w_box.w - 42.0, 15.0),
        TextStyle::Small9Reg,
        bp.text_muted,
    );
    ctx.draw_text_right(
        "Ver ›",
        Rect::new(w_box.x + w_box.w - 40.0, w_box.y + 4.0, 32.0, 15.0),
        TextStyle::Small9Reg,
        bp.accent,
    );
    hits.push(HitRegion {
        id: "bn_pv_wifi_hdr".into(),
        rect: Rect::new(w_box.x, w_box.y, w_box.w, 21.0),
        action: Action::ToggleRadioPopover(RadioPopoverKind::Wifi),
        right_action: Some(Action::ToggleRadioPopover(RadioPopoverKind::Wifi)),
        tooltip: Some("Abrir ventanilla de redes Wi-Fi".into()),
        slider: None,
    });

    if !state.radios.wifi_on {
        ctx.draw_text_center("Wi-Fi apagado", Rect::new(w_box.x + 6.0, w_box.y + 26.0, w_box.w - 12.0, 22.0), TextStyle::Small9Reg, bp.text_muted);
    } else if state.cc_wifi_networks.is_empty() {
        ctx.draw_text_center(
            if state.cc_wifi_scanning { "Escaneando..." } else { "Toca Ver › para buscar" },
            Rect::new(w_box.x + 6.0, w_box.y + 26.0, w_box.w - 12.0, 22.0),
            TextStyle::Small9Reg,
            bp.text_muted,
        );
    } else {
        for (i, net) in state.cc_wifi_networks.iter().take(2).enumerate() {
            let rr = Rect::new(w_box.x + 6.0, w_box.y + 22.0 + i as f32 * 27.0, w_box.w - 12.0, 24.0);
            let id = format!("bn_pv_wifi_{}", i);
            let hov = state.hovered_id.as_deref() == Some(id.as_str());
            let bg = if net.connected {
                bp.accent_soft
            } else if hov {
                bp.pill_hover
            } else {
                bp.pill_bg
            };
            ctx.fill_rrect(rr, 7.0, bg);
            ctx.draw_wifi_signal(
                rr.x + 11.0,
                rr.y + 12.0,
                10.5,
                net.bars.max(1),
                if net.connected { theme::EMERALD } else { bp.accent },
                theme::rgba(255, 255, 255, 0.18),
            );
            ctx.draw_text(&net.ssid, Rect::new(rr.x + 22.0, rr.y, rr.w - 54.0, 24.0), TextStyle::Small10Bold, bp.text);
            let tag = if net.connected { "Act." } else { &format!("{}%", net.signal_pct) };
            ctx.draw_text_right(tag, Rect::new(rr.x + rr.w - 32.0, rr.y, 26.0, 24.0), TextStyle::Small9Reg, if net.connected { theme::EMERALD } else { bp.text_muted });
            let act = if net.connected {
                Action::DisconnectWifi
            } else if net.saved || !net.secured {
                Action::ConnectWifi(net.ssid.clone())
            } else {
                Action::ToggleRadioPopover(RadioPopoverKind::Wifi)
            };
            hits.push(HitRegion {
                id,
                rect: rr,
                action: act,
                right_action: Some(Action::ToggleRadioPopover(RadioPopoverKind::Wifi)),
                tooltip: Some(format!("{} · Clic: conectar · Clic der.: ventanilla Wi-Fi", net.ssid)),
                slider: None,
            });
        }
    }

    // Bluetooth Preview Column
    let b_box = Rect::new(body.x + pv_w + 8.0, pv_y, pv_w, pv_h);
    ctx.fill_card(b_box, 12.0, bp.group_bg, bp.border);
    ctx.draw_text(
        &format!("BLUETOOTH ({})", state.bt_devices.len()),
        Rect::new(b_box.x + 8.0, b_box.y + 4.0, b_box.w - 42.0, 15.0),
        TextStyle::Small9Reg,
        bp.text_muted,
    );
    ctx.draw_text_right(
        "Ver ›",
        Rect::new(b_box.x + b_box.w - 40.0, b_box.y + 4.0, 32.0, 15.0),
        TextStyle::Small9Reg,
        theme::BLUE,
    );
    hits.push(HitRegion {
        id: "bn_pv_bt_hdr".into(),
        rect: Rect::new(b_box.x, b_box.y, b_box.w, 21.0),
        action: Action::ToggleRadioPopover(RadioPopoverKind::Bluetooth),
        right_action: Some(Action::ToggleRadioPopover(RadioPopoverKind::Bluetooth)),
        tooltip: Some("Abrir ventanilla de dispositivos Bluetooth".into()),
        slider: None,
    });

    if !state.radios.bt_on {
        ctx.draw_text_center("Bluetooth OFF", Rect::new(b_box.x + 6.0, b_box.y + 26.0, b_box.w - 12.0, 22.0), TextStyle::Small9Reg, bp.text_muted);
    } else if state.bt_devices.is_empty() {
        ctx.draw_text_center(
            if state.bt_scanning { "Buscando..." } else { "Toca Ver › para buscar" },
            Rect::new(b_box.x + 6.0, b_box.y + 26.0, b_box.w - 12.0, 22.0),
            TextStyle::Small9Reg,
            bp.text_muted,
        );
    } else {
        for (i, dev) in state.bt_devices.iter().take(2).enumerate() {
            let rr = Rect::new(b_box.x + 6.0, b_box.y + 22.0 + i as f32 * 27.0, b_box.w - 12.0, 24.0);
            let id = format!("bn_pv_bt_{}", i);
            let hov = state.hovered_id.as_deref() == Some(id.as_str());
            let bg = if dev.connected {
                theme::rgba(59, 130, 246, 0.20)
            } else if hov {
                bp.pill_hover
            } else {
                bp.pill_bg
            };
            ctx.fill_rrect(rr, 7.0, bg);
            ctx.draw_vector_icon(
                ui_radio_popover::bt_kind_icon(dev.kind),
                rr.x + 11.0,
                rr.y + 12.0,
                10.5,
                if dev.connected { theme::BLUE } else { bp.text_muted },
            );
            ctx.draw_text(&dev.name, Rect::new(rr.x + 22.0, rr.y, rr.w - 54.0, 24.0), TextStyle::Small10Bold, bp.text);
            let tag = if dev.connected { "ON" } else if dev.paired { "Empar." } else { "Nuevo" };
            ctx.draw_text_right(tag, Rect::new(rr.x + rr.w - 32.0, rr.y, 26.0, 24.0), TextStyle::Small9Reg, if dev.connected { theme::BLUE } else { bp.text_muted });
            let act = if dev.paired || dev.connected {
                Action::ToggleBluetoothDevice {
                    address: dev.address,
                    connected: dev.connected,
                    name: dev.name.clone(),
                }
            } else {
                Action::ToggleRadioPopover(RadioPopoverKind::Bluetooth)
            };
            hits.push(HitRegion {
                id,
                rect: rr,
                action: act,
                right_action: Some(Action::ToggleRadioPopover(RadioPopoverKind::Bluetooth)),
                tooltip: Some(format!("{} · Clic: conectar/desc. · Clic der.: ventanilla BT", dev.name)),
                slider: None,
            });
        }
    }

    // Bottom deep link to full Aura Control Center + Per-App Audio Mixer (+ Laptop Battery badge!)
    let bat_badge_w = if state.battery_status.is_some() { 114.0 } else { 0.0 };
    let full_r = Rect::new(
        body.x,
        body.y + body.h - 26.0,
        body.w - if bat_badge_w > 0.0 { bat_badge_w + 8.0 } else { 0.0 },
        26.0,
    );
    let f_hov = state.hovered_id.as_deref() == Some("bn_cc_full");
    ctx.fill_card(full_r, 10.0, if f_hov { bp.pill_hover } else { bp.group_bg }, bp.border);
    ctx.draw_text_center(
        if state.battery_status.is_some() {
            "Abrir Centro de Control Aura"
        } else {
            "Abrir Mezclador, Wi-Fi y Centro de Control Aura"
        },
        full_r,
        TextStyle::Small10Bold,
        bp.accent,
    );
    hits.push(HitRegion {
        id: "bn_cc_full".into(),
        rect: full_r,
        action: Action::ToggleControlCenter,
        right_action: None,
        tooltip: None,
        slider: None,
    });
    if let Some((pct, chg)) = state.battery_status {
        let br = Rect::new(body.x + body.w - bat_badge_w, body.y + body.h - 26.0, bat_badge_w, 26.0);
        let bcol = DrawCtx::battery_color_for(pct, chg, bp.text);
        ctx.fill_card(br, 10.0, bp.group_bg, bp.border);
        ctx.draw_battery_glyph(br.x + 15.0, br.y + 13.0, 9.0, pct, chg, bcol, bcol);
        let lbl = if chg {
            format!("{}% · Carg.", pct)
        } else {
            format!("{}% · Bat.", pct)
        };
        ctx.draw_text(&lbl, Rect::new(br.x + 26.0, br.y, br.w - 30.0, 26.0), TextStyle::Small10Bold, bcol);
    }
}

fn render_panel_calendar(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    bp: &BloomPalette,
    body: Rect,
    hits: &mut Vec<HitRegion>,
) {
    let st = unsafe { GetLocalTime() };
    let cur_y = if state.cal_year > 0 { state.cal_year } else { st.wYear as i32 };
    let cur_m = if state.cal_month > 0 { state.cal_month } else { st.wMonth as i32 };

    // Left column: Month Calendar Grid
    let cal_w = (body.w * 0.56).round();
    let prev_r = Rect::new(body.x, body.y, 24.0, 22.0);
    let next_r = Rect::new(body.x + cal_w - 24.0, body.y, 24.0, 22.0);
    let today_r = Rect::new(next_r.x - 42.0, body.y, 38.0, 22.0);

    ctx.fill_rrect(prev_r, 8.0, bp.pill_bg);
    ctx.draw_vector_icon(VectorIcon::ChevronLeft, prev_r.x + 12.0, prev_r.y + 11.0, 9.0, bp.text);
    hits.push(HitRegion { id: "bn_cal_p".into(), rect: prev_r, action: Action::CalPrevMonth, right_action: None, tooltip: None, slider: None });

    let m_title = format!("{} {}", ui_calendar::month_name_es(cur_m), cur_y);
    ctx.draw_text(&m_title, Rect::new(body.x + 30.0, body.y, cal_w - 102.0, 22.0), TextStyle::Small10Bold, bp.text);

    ctx.fill_rrect(today_r, 8.0, bp.pill_bg);
    ctx.draw_text_center("Hoy", today_r, TextStyle::Small9Reg, bp.accent);
    hits.push(HitRegion { id: "bn_cal_t".into(), rect: today_r, action: Action::CalToday, right_action: None, tooltip: None, slider: None });

    ctx.fill_rrect(next_r, 8.0, bp.pill_bg);
    ctx.draw_vector_icon(VectorIcon::ChevronRight, next_r.x + 12.0, next_r.y + 11.0, 9.0, bp.text);
    hits.push(HitRegion { id: "bn_cal_n".into(), rect: next_r, action: Action::CalNextMonth, right_action: None, tooltip: None, slider: None });

    let cell_w = cal_w / 7.0;
    let headers_mon = ["L", "M", "X", "J", "V", "S", "D"];
    let headers_sun = ["D", "L", "M", "X", "J", "V", "S"];
    let hdrs = if state.settings.bloom_calendar_monday_first { headers_mon } else { headers_sun };
    for (i, d) in hdrs.iter().enumerate() {
        ctx.draw_text_center(d, Rect::new(body.x + i as f32 * cell_w, body.y + 26.0, cell_w, 16.0), TextStyle::Small9Reg, bp.text_muted);
    }

    let mon_col = ui_calendar::first_weekday_monday0(cur_y, cur_m);
    let start_col = if state.settings.bloom_calendar_monday_first {
        mon_col
    } else {
        (mon_col + 1) % 7
    };
    let total_days = ui_calendar::days_in_month(cur_y, cur_m);
    let is_this_month = cur_y == st.wYear as i32 && cur_m == st.wMonth as i32;

    for day in 1..=total_days {
        let slot = start_col + (day - 1) as usize;
        let col = (slot % 7) as f32;
        let row = (slot / 7) as f32;
        let cr = Rect::new(body.x + col * cell_w + 2.0, body.y + 44.0 + row * 26.0, cell_w - 4.0, 23.0);
        let is_today = is_this_month && day == st.wDay as i32;
        if is_today {
            ctx.fill_rrect(cr, 7.0, bp.accent);
        }
        ctx.draw_text_center(
            &day.to_string(),
            cr,
            if is_today { TextStyle::Small10Bold } else { TextStyle::Small9Reg },
            if is_today { theme::CRISP_WHITE } else { bp.text },
        );
    }

    // Right column: Pomodoro Focus Timer + Weather Card
    let rx = body.x + cal_w + 14.0;
    let rw = (body.w - cal_w - 14.0).max(110.0);
    let pomo_r = Rect::new(rx, body.y, rw, 108.0);
    ctx.fill_card(pomo_r, 14.0, bp.group_bg, bp.border);
    let mins = state.pomodoro_secs_left / 60;
    let secs = state.pomodoro_secs_left % 60;
    let p_lbl = if state.pomodoro_is_break { "POMODORO · DESCANSO" } else { "POMODORO · ENFOQUE" };
    ctx.draw_text(p_lbl, Rect::new(rx + 10.0, pomo_r.y + 8.0, rw - 20.0, 14.0), TextStyle::Small9Reg, bp.accent);
    ctx.draw_text(&format!("{:02}:{:02}", mins, secs), Rect::new(rx + 10.0, pomo_r.y + 24.0, rw - 20.0, 28.0), TextStyle::Title22Bold, bp.text);

    let p_btn = Rect::new(rx + 10.0, pomo_r.y + 58.0, rw - 20.0, 24.0);
    ctx.fill_rrect(p_btn, 8.0, if state.pomodoro_active { theme::AMBER } else { bp.accent });
    ctx.draw_text_center(
        if state.pomodoro_active { "Pausar" } else { "Iniciar" },
        p_btn,
        TextStyle::Small10Bold,
        if state.pomodoro_active { theme::DARK_INK } else { theme::CRISP_WHITE },
    );
    hits.push(HitRegion { id: "bn_pomo_pp".into(), rect: p_btn, action: Action::PomodoroToggle, right_action: None, tooltip: None, slider: None });

    let b25 = Rect::new(rx + 10.0, pomo_r.y + 84.0, (rw - 24.0) * 0.5, 18.0);
    let b05 = Rect::new(b25.x + b25.w + 4.0, pomo_r.y + 84.0, (rw - 24.0) * 0.5, 18.0);
    ctx.fill_rrect(b25, 6.0, bp.pill_bg);
    ctx.fill_rrect(b05, 6.0, bp.pill_bg);
    ctx.draw_text_center("25m", b25, TextStyle::Small9Reg, bp.text);
    ctx.draw_text_center("5m", b05, TextStyle::Small9Reg, bp.text_muted);
    hits.push(HitRegion { id: "bn_pomo_25".into(), rect: b25, action: Action::PomodoroMode(false), right_action: None, tooltip: None, slider: None });
    hits.push(HitRegion { id: "bn_pomo_5".into(), rect: b05, action: Action::PomodoroMode(true), right_action: None, tooltip: None, slider: None });

    // Weather Summary Card below Pomodoro
    let w_r = Rect::new(rx, pomo_r.y + 116.0, rw, (body.h - 116.0).max(52.0));
    ctx.fill_card(w_r, 14.0, bp.group_bg, bp.border);
    if state.weather.loaded {
        ctx.draw_text(
            &format!("{}°C", state.weather.temp_c),
            Rect::new(w_r.x + 12.0, w_r.y + 8.0, 62.0, 24.0),
            TextStyle::Title16Semi,
            bp.text,
        );
        ctx.draw_text(
            &state.weather.city,
            Rect::new(w_r.x + 68.0, w_r.y + 10.0, w_r.w - 76.0, 18.0),
            TextStyle::Small10Bold,
            bp.accent,
        );
        ctx.draw_text(
            &state.weather.condition,
            Rect::new(w_r.x + 12.0, w_r.y + 34.0, w_r.w - 24.0, 16.0),
            TextStyle::Small9Reg,
            bp.text_muted,
        );
    } else {
        ctx.draw_text_center("Clima actualizando...", w_r, TextStyle::Small9Reg, bp.text_muted);
    }
}

fn render_panel_devices(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    bp: &BloomPalette,
    body: Rect,
    hits: &mut Vec<HitRegion>,
) {
    let half_w = (body.w - 10.0) * 0.5;

    // Left: Connected Audio Devices Switcher
    let dev_card = Rect::new(body.x, body.y, half_w, body.h);
    ctx.fill_card(dev_card, 14.0, bp.group_bg, bp.border);
    ctx.draw_text("DISPOSITIVOS DE AUDIO", Rect::new(dev_card.x + 12.0, dev_card.y + 10.0, dev_card.w - 24.0, 14.0), TextStyle::Small9Reg, bp.text_muted);
    let mut dy = dev_card.y + 30.0;
    let vis_count = state.output_devices.len().min(5);
    let avail_h = (dev_card.h - 36.0).max(60.0);
    let step = (avail_h / (vis_count.max(1) as f32)).min(38.0);
    let row_h = (step - 4.0).clamp(24.0, 34.0);
    let compact = row_h < 30.0;
    for (i, d) in state.output_devices.iter().take(5).enumerate() {
        let r = Rect::new(dev_card.x + 8.0, dy, dev_card.w - 16.0, row_h);
        let id = format!("bn_dev_{}", i);
        let hov = state.hovered_id.as_deref() == Some(id.as_str());
        let bg = if d.is_default {
            bp.accent_soft
        } else if hov {
            bp.pill_hover
        } else {
            bp.pill_bg
        };
        ctx.fill_card(r, 9.0, bg, if d.is_default { bp.accent } else { theme::rgba(0, 0, 0, 0.0) });
        ctx.draw_vector_icon(
            VectorIcon::Volume,
            r.x + 14.0,
            r.y + row_h * 0.5,
            11.0,
            if d.is_default { bp.accent } else { bp.text_muted },
        );
        if compact {
            ctx.draw_text(&d.short_name, Rect::new(r.x + 26.0, r.y + (row_h - 15.0) * 0.5, r.w - 42.0, 15.0), TextStyle::Small10Bold, bp.text);
        } else {
            ctx.draw_text(&d.short_name, Rect::new(r.x + 26.0, r.y + 2.0, r.w - 42.0, 16.0), TextStyle::Small10Bold, bp.text);
            ctx.draw_text(&d.sub_label, Rect::new(r.x + 26.0, r.y + 17.0, r.w - 42.0, 14.0), TextStyle::Small9Reg, bp.text_muted);
        }
        if d.is_default {
            ctx.fill_circle(r.x + r.w - 11.0, r.y + row_h * 0.5, 3.5, bp.accent);
        }
        hits.push(HitRegion {
            id,
            rect: r,
            action: Action::SelectAudioDevice(d.id.clone()),
            right_action: None,
            tooltip: Some(d.full_name.clone()),
            slider: None,
        });
        dy += step;
    }

    // Right top: AuraShare Mobile & PC Transfer Card (LocalSend + Quick Share)
    let sh_card_h = 104.0;
    let sh_card = Rect::new(body.x + half_w + 10.0, body.y, half_w, sh_card_h);
    ctx.fill_card(sh_card, 14.0, bp.group_bg, bp.border);
    let snap = &state.aura_share_snap;
    ctx.fill_circle(sh_card.x + 14.0, sh_card.y + 16.0, 3.5, if snap.running { theme::EMERALD } else { bp.text_muted });
    ctx.draw_text(
        &format!("AURASHARE ({})", snap.peers.len()),
        Rect::new(sh_card.x + 22.0, sh_card.y + 10.0, sh_card.w - 86.0, 14.0),
        TextStyle::Small9Reg,
        bp.text_muted,
    );
    let scan_r = Rect::new(sh_card.x + sh_card.w - 60.0, sh_card.y + 7.0, 52.0, 19.0);
    ctx.fill_rrect(scan_r, 7.0, bp.pill_bg);
    ctx.draw_text_center("Buscar", scan_r, TextStyle::Small9Reg, bp.accent);
    hits.push(HitRegion {
        id: "bn_sh_scan".into(),
        rect: scan_r,
        action: Action::ShareRefreshPeers,
        right_action: Some(Action::ShareOpenControlTab),
        tooltip: Some("Buscar dispositivos Android/LocalSend · Clic der. abrir panel completo".into()),
        slider: None,
    });

    if let Some(offer) = snap.pending.first() {
        let fname = offer.files.first().map(|(n, _)| n.as_str()).unwrap_or("Archivo");
        ctx.draw_text(
            &format!("{} → {}", offer.sender_alias, fname),
            Rect::new(sh_card.x + 10.0, sh_card.y + 32.0, sh_card.w - 20.0, 15.0),
            TextStyle::Small10Bold,
            bp.text,
        );
        ctx.draw_text(
            &format!("{} · {}", offer.protocol.label(), crate::aura_share::format_bytes_short(offer.total_bytes)),
            Rect::new(sh_card.x + 10.0, sh_card.y + 48.0, sh_card.w - 20.0, 14.0),
            TextStyle::Small9Reg,
            bp.accent,
        );
        let bw = (sh_card.w - 24.0) * 0.5;
        let acc_r = Rect::new(sh_card.x + 8.0, sh_card.y + 68.0, bw, 26.0);
        let dec_r = Rect::new(acc_r.x + bw + 8.0, sh_card.y + 68.0, bw, 26.0);
        ctx.fill_rrect(acc_r, 8.0, theme::EMERALD);
        ctx.fill_rrect(dec_r, 8.0, theme::CORAL_BG);
        ctx.draw_text_center("Aceptar", acc_r, TextStyle::Small9Reg, theme::DARK_INK);
        ctx.draw_text_center("Rechazar", dec_r, TextStyle::Small9Reg, theme::CORAL);
        hits.push(HitRegion { id: "bn_sh_acc".into(), rect: acc_r, action: Action::ShareAcceptOffer(offer.id.clone()), right_action: None, tooltip: None, slider: None });
        hits.push(HitRegion { id: "bn_sh_dec".into(), rect: dec_r, action: Action::ShareDeclineOffer(offer.id.clone()), right_action: None, tooltip: None, slider: None });
    } else if snap.peers.is_empty() {
        let sub = if let Some(ref dr) = state.share_draft {
            format!("Listo: {}", dr.label)
        } else {
            snap.status_line.clone()
        };
        ctx.draw_text(
            &sub,
            Rect::new(sh_card.x + 10.0, sh_card.y + 34.0, sh_card.w - 20.0, 16.0),
            TextStyle::Small9Reg,
            if state.share_draft.is_some() { bp.accent } else { bp.text_muted },
        );
        let more_r = Rect::new(sh_card.x + 8.0, sh_card.y + 68.0, sh_card.w - 16.0, 26.0);
        ctx.fill_rrect(more_r, 8.0, bp.pill_bg);
        let more_lbl = if state.share_draft.is_some() { "Abrir AuraShare para enviar" } else { "Abrir AuraShare y Carpeta" };
        ctx.draw_text_center(more_lbl, more_r, TextStyle::Small9Reg, bp.accent);
        hits.push(HitRegion { id: "bn_sh_more".into(), rect: more_r, action: Action::ShareOpenControlTab, right_action: Some(Action::ShareOpenFolder), tooltip: None, slider: None });
    } else {
        let mut sy = sh_card.y + 30.0;
        let has_draft = state.share_draft.is_some();
        for (i, peer) in snap.peers.iter().take(2).enumerate() {
            let pr = Rect::new(sh_card.x + 8.0, sy, sh_card.w - 16.0, 32.0);
            ctx.fill_rrect(pr, 8.0, bp.pill_bg);
            ctx.draw_text(&peer.alias, Rect::new(pr.x + 8.0, pr.y + 2.0, pr.w - 60.0, 15.0), TextStyle::Small10Bold, bp.text);
            let sub = if let Some(ref dr) = state.share_draft {
                format!("Enviar: {}", dr.label)
            } else {
                peer.protocol.label().to_string()
            };
            ctx.draw_text(&sub, Rect::new(pr.x + 8.0, pr.y + 16.0, pr.w - 60.0, 13.0), TextStyle::Small9Reg, bp.text_muted);
            let sr = Rect::new(pr.x + pr.w - 52.0, pr.y + 5.0, 46.0, 22.0);
            ctx.fill_rrect(sr, 7.0, if has_draft { theme::EMERALD } else { bp.accent });
            ctx.draw_text_center("Enviar", sr, TextStyle::Small9Reg, if has_draft { theme::DARK_INK } else { theme::CRISP_WHITE });
            hits.push(HitRegion { id: format!("bn_sh_send_{}", i), rect: pr, action: Action::ShareSendFilesToPeer(peer.id.clone()), right_action: None, tooltip: None, slider: None });
            sy += 35.0;
        }
    }

    // Right bottom: Live AI Agents Queue + Quick Clipboard Shelf
    let ag_card_y = body.y + sh_card_h + 8.0;
    let ag_card = Rect::new(body.x + half_w + 10.0, ag_card_y, half_w, (body.h - sh_card_h - 8.0).max(76.0));
    ctx.fill_card(ag_card, 14.0, bp.group_bg, bp.border);
    ctx.draw_text("AGENTES EN VIVO", Rect::new(ag_card.x + 12.0, ag_card.y + 10.0, ag_card.w - 78.0, 14.0), TextStyle::Small9Reg, bp.text_muted);

    let demo_r = Rect::new(ag_card.x + ag_card.w - 64.0, ag_card.y + 7.0, 56.0, 20.0);
    ctx.fill_rrect(demo_r, 7.0, bp.pill_bg);
    ctx.draw_text_center("Probar", demo_r, TextStyle::Small9Reg, bp.accent);
    hits.push(HitRegion {
        id: "bn_ag_demo".into(),
        rect: demo_r,
        action: Action::BloomNotchTriggerDemoAgent,
        right_action: None,
        tooltip: Some("Simular actividad en vivo de Claude / Codex".into()),
        slider: None,
    });

    let mut ay = ag_card.y + 30.0;
    if state.bloom_agents.entries.is_empty() {
        ctx.draw_text(
            "Sin sesiones activas.\nConecta Claude Code, Codex u OpenCode.",
            Rect::new(ag_card.x + 12.0, ay + 4.0, ag_card.w - 24.0, 38.0),
            TextStyle::Small9Reg,
            bp.text_muted,
        );
        ay += 44.0;
    } else {
        for (i, e) in state.bloom_agents.entries.iter().rev().take(1).enumerate() {
            let r = Rect::new(ag_card.x + 8.0, ay, ag_card.w - 16.0, 34.0);
            ctx.fill_rrect(r, 9.0, bp.pill_bg);
            ctx.draw_text(
                &format!("{} · {}", e.alert.agent_display_name(), e.alert.project),
                Rect::new(r.x + 10.0, r.y + 3.0, r.w - 36.0, 15.0),
                TextStyle::Small10Bold,
                bp.text,
            );
            ctx.draw_text(
                e.alert.status_label_es(),
                Rect::new(r.x + 10.0, r.y + 18.0, r.w - 36.0, 13.0),
                TextStyle::Small9Reg,
                bp.accent,
            );
            let xr = Rect::new(r.x + r.w - 22.0, r.y + 7.0, 18.0, 18.0);
            ctx.draw_vector_icon(VectorIcon::Close, xr.x + 9.0, xr.y + 9.0, 8.0, bp.text_muted);
            hits.push(HitRegion {
                id: format!("bn_ag_dis_{}", i),
                rect: xr,
                action: Action::BloomAgentDismiss(e.alert.agent.clone(), e.alert.session.clone()),
                right_action: None,
                tooltip: None,
                slider: None,
            });
            ay += 38.0;
        }
    }

    // Bottom quick clipboard shelf
    if !state.clipboard_items.is_empty() && ay + 48.0 <= ag_card.y + ag_card.h {
        ctx.draw_text("PORTAPAPELES RÁPIDO", Rect::new(ag_card.x + 12.0, ay + 2.0, ag_card.w - 24.0, 14.0), TextStyle::Small9Reg, bp.text_muted);
        ay += 18.0;
        for (i, c) in state.clipboard_items.iter().take(2).enumerate() {
            if ay + 24.0 > ag_card.y + ag_card.h - 4.0 {
                break;
            }
            let r = Rect::new(ag_card.x + 8.0, ay, ag_card.w - 16.0, 22.0);
            ctx.fill_rrect(r, 7.0, bp.pill_bg);
            ctx.draw_text(&c.text, Rect::new(r.x + 8.0, r.y + 2.0, r.w - 16.0, 18.0), TextStyle::Small9Reg, bp.text);
            hits.push(HitRegion {
                id: format!("bn_clip_{}", i),
                rect: r,
                action: Action::PasteClip(i),
                right_action: Some(Action::ShareClipItem(i)),
                tooltip: Some("Clic: pegar · Clic der.: compartir con AuraShare".into()),
                slider: None,
            });
            ay += 25.0;
        }
    }
}

fn render_panel_aura_hub(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    bp: &BloomPalette,
    body: Rect,
    hits: &mut Vec<HitRegion>,
) {
    // Row 1: AuraOS 5 Shell Modes (PC, Dev, Gamer, Studio, Fondos) + Radial Wheel
    ctx.draw_text("MODOS DE ENTORNO AURAOS", Rect::new(body.x, body.y, 180.0, 14.0), TextStyle::Small9Reg, bp.text_muted);
    let wheel_r = Rect::new(body.x + body.w - 92.0, body.y - 3.0, 92.0, 17.0);
    ctx.fill_rrect(wheel_r, 9.0, bp.pill_bg);
    ctx.draw_text_center("Rueda Radial", wheel_r, TextStyle::Small9Reg, bp.accent);
    hits.push(HitRegion { id: "bn_wheel".into(), rect: wheel_r, action: Action::ToggleModeWheel, right_action: None, tooltip: None, slider: None });

    let mw = (body.w - 20.0) / 5.0;
    for (i, &(mode, lbl, _, ic, (mr, mg, mb))) in ui_mode_wheel::WHEEL_MODES.iter().enumerate() {
        let r = Rect::new(body.x + i as f32 * (mw + 5.0), body.y + 18.0, mw, 36.0);
        let active = state.mode == mode;
        let mcol = theme::rgb(mr, mg, mb);
        let id = format!("bn_mode_{}", i);
        let hov = state.hovered_id.as_deref() == Some(id.as_str());
        let bg = if active {
            theme::with_alpha(mcol, 0.24)
        } else if hov {
            bp.pill_hover
        } else {
            bp.group_bg
        };
        ctx.fill_card(r, 10.0, bg, if active { mcol } else { bp.border });
        ctx.draw_vector_icon(ic, r.x + 15.0, r.y + 18.0, 11.5, mcol);
        ctx.draw_text(lbl, Rect::new(r.x + 26.0, r.y, r.w - 28.0, 36.0), TextStyle::Small10Bold, bp.text);
        hits.push(HitRegion {
            id,
            rect: r,
            action: Action::ClickModeTab(mode),
            right_action: None,
            tooltip: None,
            slider: None,
        });
    }

    // Row 2: Active Window macOS Traffic Lights + Window Title
    let win_r = Rect::new(body.x, body.y + 62.0, body.w, 34.0);
    ctx.fill_card(win_r, 11.0, bp.group_bg, bp.border);
    if state.active_user_hwnd != 0 {
        let lights = [
            ("bn_aw_c", theme::CORAL, Action::ActiveWinClose, "Cerrar ventana"),
            ("bn_aw_m", theme::AMBER, Action::ActiveWinMin, "Minimizar (Genie)"),
            ("bn_aw_x", theme::EMERALD, Action::ActiveWinMaxToggle, "Maximizar / Restaurar"),
        ];
        for (i, (id, col, act, tip)) in lights.into_iter().enumerate() {
            let lx = win_r.x + 16.0 + i as f32 * 18.0;
            let ly = win_r.y + 17.0;
            ctx.fill_circle(lx, ly, 5.5, col);
            hits.push(HitRegion {
                id: id.into(),
                rect: Rect::new(lx - 8.0, win_r.y + 4.0, 16.0, 26.0),
                action: act,
                right_action: None,
                tooltip: Some(tip.into()),
                slider: None,
            });
        }
        ctx.draw_text(
            &format!("Ventana activa: {}", state.active_window_label),
            Rect::new(win_r.x + 74.0, win_r.y, win_r.w - 86.0, 34.0),
            TextStyle::Body11Med,
            bp.text,
        );
    } else {
        ctx.draw_text("Escritorio AuraOS activo", Rect::new(win_r.x + 12.0, win_r.y, win_r.w - 24.0, 34.0), TextStyle::Body11Med, bp.text_muted);
    }

    // Row 3: Quick Aura Suite Apps
    let apps = [
        ("bn_q_ov", "Overview", VectorIcon::Search, Action::ToggleOverview),
        ("bn_q_fl", "Archivos", VectorIcon::Folder, Action::LaunchAuraFiles(None)),
        ("bn_q_tk", "Tareas", VectorIcon::Code, Action::LaunchAuraTasks),
        ("bn_q_nt", "Avisos", VectorIcon::Bell, Action::ToggleNotifyPanel),
        ("bn_q_lk", "Bloquear", VectorIcon::Lock, Action::LaunchAuraLock),
        ("bn_q_st", "Ajustes", VectorIcon::Settings, Action::OpenSettings),
        ("bn_q_pw", "Energía", VectorIcon::Power, Action::TogglePowerMenu),
    ];
    let bw = (body.w - 24.0) / 7.0;
    for (i, (id, lbl, ic, act)) in apps.into_iter().enumerate() {
        let r = Rect::new(body.x + i as f32 * (bw + 4.0), body.y + 104.0, bw, 44.0);
        let hov = state.hovered_id.as_deref() == Some(id);
        ctx.fill_card(r, 10.0, if hov { bp.pill_hover } else { bp.pill_bg }, bp.border);
        ctx.draw_vector_icon(ic, r.x + r.w * 0.5, r.y + 15.0, 12.5, bp.accent);
        ctx.draw_text_center(lbl, Rect::new(r.x + 2.0, r.y + 26.0, r.w - 4.0, 14.0), TextStyle::Small9Reg, bp.text);
        hits.push(HitRegion { id: id.into(), rect: r, action: act, right_action: None, tooltip: None, slider: None });
    }

    // Row 4: Live toggle back to Traditional AuraOS TopBar + Dock (plus Edge Shine quick toggle!)
    let sw_w = (body.w - 118.0).max(160.0);
    let back_r = Rect::new(body.x, body.y + body.h - 30.0, sw_w, 30.0);
    let b_hov = state.hovered_id.as_deref() == Some("bn_back_aura");
    ctx.fill_card(
        back_r,
        10.0,
        if b_hov { bp.pill_hover } else { bp.accent_soft },
        bp.accent,
    );
    ctx.draw_text_center(
        "Volver a Barra Superior y Dock Clásico de Aura",
        back_r,
        TextStyle::Small10Bold,
        bp.text,
    );
    hits.push(HitRegion {
        id: "bn_back_aura".into(),
        rect: back_r,
        action: Action::SetUiShellStyle("Aura".into()),
        right_action: None,
        tooltip: Some("Cambiar instantáneamente al diseño clásico de AuraOS".into()),
        slider: None,
    });

    let shine_r = Rect::new(back_r.x + sw_w + 8.0, body.y + body.h - 30.0, 110.0, 30.0);
    let sh_on = state.settings.bloom_edge_shine;
    ctx.fill_card(
        shine_r,
        10.0,
        if sh_on { bp.accent } else { bp.pill_bg },
        bp.border,
    );
    ctx.draw_text_center(
        if sh_on { "Brillo: ON" } else { "Brillo: OFF" },
        shine_r,
        TextStyle::Small10Bold,
        if sh_on { theme::CRISP_WHITE } else { bp.text_muted },
    );
    hits.push(HitRegion {
        id: "bn_shine_tgl".into(),
        rect: shine_r,
        action: Action::BloomToggleEdgeShine,
        right_action: None,
        tooltip: Some("Activar/desactivar Edge Shine en Isla y Dock".into()),
        slider: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notch_window_rect_with_reveal_is_size_stable_across_reveal() {
        let state = AppState::new(1920, 1080);
        let hidden = notch_window_rect_with_reveal(&state, 1920, 0.0);
        assert_eq!(hidden.2, 2);
        assert_eq!(hidden.3, 2);

        let full = notch_window_rect_with_reveal(&state, 1920, 1.0);
        assert!(full.2 >= 180 && full.3 >= 34);
        for step in 1..=9 {
            let rev = step as f32 * 0.1;
            let cur = notch_window_rect_with_reveal(&state, 1920, rev);
            assert_eq!(cur, full, "notch envelope resized mid-reveal at rev={rev}");
        }
    }

    #[test]
    fn bloom_notch_automatically_includes_battery_on_laptops() {
        let mut state = AppState::new(1920, 1080);
        state.battery_status = Some((78, false));
        state.settings.bloom_status_left = vec!["weather".to_string()];
        state.settings.bloom_status_right = vec!["cpu".to_string()];

        let eff = effective_right_keys(&state);
        assert!(eff.iter().any(|k| k == "battery"));
        assert!(eff.iter().any(|k| k == "cpu"));

        // Must not duplicate when already configured on either side
        state.settings.bloom_status_right = vec!["battery".to_string(), "cpu".to_string()];
        let eff2 = effective_right_keys(&state);
        assert_eq!(eff2.iter().filter(|k| k.as_str() == "battery").count(), 1);
    }
}
