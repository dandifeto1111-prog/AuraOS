//! AuraOS v5.1 Modular Draggable Desktop Widgets (Material You 3 + illogical-impulse Styles!)
//! - Clock Widget with 3 Expressive Styles:
//!   • `Vertical` (bold stacked `23` / `47` + side date & weather badge)
//!   • `Cookie` (Material 3 scalloped rosette clock badge)
//!   • `Horizontal` (classic wide translucent glass clock)
//! - Animated Music Widget with Material You aura, 26-bar harmonic wave + wavy progress bar!
//! - Live Weather & PC Monitor Widgets fully synchronized with dynamic Material You palette!

use crate::models::WidgetKind;
use crate::renderer::{DrawCtx, Rect, TextStyle};
use crate::theme::{self, VectorIcon};
use crate::ui_state::{Action, AppState, HitRegion};

pub fn widget_base_size(kind: WidgetKind) -> (f32, f32) {
    match kind {
        WidgetKind::Clock => (420.0, 196.0),
        WidgetKind::Music => (396.0, 174.0),
        WidgetKind::Weather => (308.0, 152.0),
        WidgetKind::Monitor => (308.0, 144.0),
        WidgetKind::SpotifyAlbum | WidgetKind::YtmAlbum => (246.0, 304.0),
    }
}

pub fn widget_scale_factor(tier: u8) -> f32 {
    match tier {
        0 => 0.85,
        2 => 1.18,
        _ => 1.0,
    }
}

pub fn widget_window_dims(kind: WidgetKind, tier: u8) -> (i32, i32) {
    let (bw, bh) = widget_base_size(kind);
    let s = widget_scale_factor(tier);
    ((bw * s).round() as i32, (bh * s).round() as i32)
}

pub fn render_desktop_widget(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    kind: WidgetKind,
    tier: u8,
    hovered_window: bool,
    magnetic_locked: bool,
    hits: &mut Vec<HitRegion>,
) {
    hits.clear();
    let p = theme::pal();
    let (bw, bh) = widget_base_size(kind);
    let scale = widget_scale_factor(tier);
    let scaled = (scale - 1.0).abs() > 0.001;
    if scaled {
        ctx.set_transform_scale_origin(scale, 0.0, 0.0, 0.0, 0.0);
    }

    match kind {
        WidgetKind::Clock => render_clock_widget(ctx, state, bw, bh, hits),
        WidgetKind::Music => render_music_widget(ctx, state, bw, bh, hits),
        WidgetKind::Weather => render_weather_widget(ctx, state, bw, bh),
        WidgetKind::Monitor => render_monitor_widget(ctx, state, bw, bh),
        WidgetKind::SpotifyAlbum => render_album_widget(ctx, state, bw, bh, true, hits),
        WidgetKind::YtmAlbum => render_album_widget(ctx, state, bw, bh, false, hits),
    }

    if magnetic_locked {
        let card = Rect::new(4.0, 4.0, bw - 8.0, bh - 8.0);
        ctx.stroke_rrect(card, 22.0, p.accent_light, 2.4);
        let badge = Rect::new(bw - 104.0, 10.0, 90.0, 18.0);
        ctx.fill_rrect(badge, 9.0, p.accent);
        ctx.draw_text_center("Acoplado", badge, TextStyle::Small9Reg, theme::CRISP_WHITE);
    }

    // Unified macOS Traffic Lights in top-left of EVERY desktop widget (× hide, − shrink, + grow)
    let lights = [
        ("wg_hide", 20.0f32, theme::CORAL, "×", Action::ToggleWidget(kind), "Ocultar widget"),
        ("wg_dec", 36.0f32, theme::AMBER, "−", Action::ResizeWidget(kind, -1), "Reducir tamaño"),
        ("wg_inc", 52.0f32, theme::EMERALD, "+", Action::ResizeWidget(kind, 1), "Aumentar tamaño"),
    ];
    let any_light_hov = hovered_window
        || matches!(state.hovered_id.as_deref(), Some("wg_hide") | Some("wg_dec") | Some("wg_inc"));
    let pill = Rect::new(11.0, 10.0, 50.0, 17.0);
    if any_light_hov {
        ctx.fill_card(pill, 8.5, theme::with_alpha(p.canvas, 0.86), p.border_strong);
    }
    for (id, cx, col, glyph, action, tip) in lights {
        let cy = 18.5;
        let draw_col = if any_light_hov { col } else { theme::with_alpha(col, 0.72) };
        ctx.fill_circle(cx, cy, if any_light_hov { 5.2 } else { 4.3 }, draw_col);
        if any_light_hov {
            ctx.draw_text_center(glyph, Rect::new(cx - 5.5, cy - 6.5, 11.0, 12.0), TextStyle::Small9Reg, theme::DARK_INK);
        }
        hits.push(HitRegion {
            id: id.into(),
            rect: Rect::new((cx - 7.5) * scale, (cy - 8.0) * scale, 15.0 * scale, 16.0 * scale),
            action,
            right_action: None,
            tooltip: Some(tip.into()),
            slider: None,
        });
    }

    if scaled {
        for h in hits.iter_mut() {
            if !h.id.starts_with("wg_") {
                h.rect = Rect::new(h.rect.x * scale, h.rect.y * scale, h.rect.w * scale, h.rect.h * scale);
            }
        }
        ctx.reset_transform();
    }
}

// ==================== 1. CLOCK WIDGET (VERTICAL / COOKIE / HORIZONTAL) ====================

fn render_clock_widget(ctx: &mut DrawCtx<'_>, state: &AppState, w: f32, h: f32, hits: &mut Vec<HitRegion>) {
    let p = theme::pal();
    let (hh, mm, am_pm, date_str) = crate::system::format_local_clock_parts(state.settings.bloom_time_24h);
    let time_str = format!("{}:{}", hh, mm);

    let raw_city = state.weather.city.trim();
    let tz_fallback = if raw_city.is_empty() {
        crate::system::local_timezone_fallback_label()
    } else {
        String::new()
    };
    let loc_label = if !raw_city.is_empty() { raw_city } else { tz_fallback.as_str() };
    let loc_pill_txt = if state.weather.loaded {
        format!("{} · {}°C", loc_label, state.weather.temp_c)
    } else {
        format!("{} · Ubicando...", loc_label)
    };
    let cond_stat_txt = if state.weather.loaded {
        format!(
            "{} · CPU {}% · RAM {}%",
            state.weather.condition,
            state.cpu_pct.round() as i32,
            state.ram_pct
        )
    } else {
        format!("CPU {}% · RAM {}%", state.cpu_pct.round() as i32, state.ram_pct)
    };

    let push_loc_hit = |hits: &mut Vec<HitRegion>, rect: Rect| {
        hits.push(HitRegion {
            id: "wg_clock_loc".into(),
            rect,
            action: Action::RefreshWeather,
            right_action: Some(Action::LaunchAuraSettings(Some("personalize".into()))),
            tooltip: Some("Clic: actualizar ubicación y clima · Clic der.: elegir ciudad".into()),
            slider: None,
        });
    };

    match state.settings.clock_widget_style.to_lowercase().as_str() {
        "vertical" => {
            // Iconic illogical-impulse stacked bold `23` / `47` + Material You info column!
            let card = Rect::new(4.0, 4.0, w - 8.0, h - 8.0);
            ctx.fill_card(card, 26.0, theme::with_alpha(p.surface, 0.72), theme::with_alpha(p.accent_border, 0.45));

            // Left stacked giant digits pill
            let dig_box = Rect::new(16.0, 32.0, 142.0, h - 46.0);
            ctx.fill_rrect(dig_box, 20.0, theme::with_alpha(p.accent_tint, 0.85));
            ctx.draw_text_center(&hh, Rect::new(dig_box.x, dig_box.y + 4.0, dig_box.w, 72.0), TextStyle::Clock72Light, p.text_primary);
            ctx.draw_text_center(&mm, Rect::new(dig_box.x, dig_box.y + 70.0, dig_box.w, 72.0), TextStyle::Clock72Light, p.accent_light);
            if let Some(ap) = am_pm {
                let ap_r = Rect::new(dig_box.x + dig_box.w - 34.0, dig_box.y + 8.0, 26.0, 15.0);
                ctx.fill_rrect(ap_r, 6.0, theme::with_alpha(p.canvas, 0.55));
                ctx.draw_text_center(ap, ap_r, TextStyle::Small9Reg, p.text_secondary);
            }

            // Right date + exact location/weather + status column
            let rx = 174.0;
            let rw = w - rx - 20.0;
            ctx.draw_text("AURAOS", Rect::new(rx, 38.0, rw, 16.0), TextStyle::Small10Bold, p.accent_light);
            ctx.draw_text(&date_str, Rect::new(rx, 58.0, rw, 26.0), TextStyle::Title16Semi, p.text_primary);

            let wp = Rect::new(rx, 94.0, rw, 30.0);
            let w_hov = state.hovered_id.as_deref() == Some("wg_clock_loc");
            ctx.fill_card(
                wp,
                12.0,
                theme::with_alpha(if w_hov { p.elevated_hover } else { p.card_bg }, 0.90),
                if w_hov { p.accent_border } else { p.border },
            );
            ctx.draw_text(&loc_pill_txt, Rect::new(wp.x + 10.0, wp.y, wp.w - 16.0, 30.0), TextStyle::Body11Med, p.text_primary);
            push_loc_hit(hits, wp);

            let up = Rect::new(rx, 134.0, rw, 28.0);
            ctx.fill_rrect(up, 11.0, theme::with_alpha(p.pill_subtle, 0.82));
            ctx.draw_text(&cond_stat_txt, Rect::new(up.x + 10.0, up.y, up.w - 16.0, 28.0), TextStyle::Mono11Med, p.text_tertiary);
        }
        "cookie" => {
            // Expressive Material 3 Scalloped Cookie / Rosette Clock Badge!
            let card = Rect::new(4.0, 4.0, w - 8.0, h - 8.0);
            ctx.fill_card(card, 28.0, theme::with_alpha(p.canvas, 0.52), theme::with_alpha(p.border, 0.55));

            let cx = 104.0;
            let cy = h * 0.5 + 4.0;
            for i in 0..10 {
                let ang = (i as f32) * (std::f32::consts::TAU / 10.0);
                ctx.fill_circle(cx + ang.cos() * 48.0, cy + ang.sin() * 48.0, 26.0, p.accent_tint);
            }
            ctx.fill_circle(cx, cy, 58.0, p.accent_tint);
            ctx.stroke_circle(cx, cy, 62.0, theme::with_alpha(p.accent_light, 0.45), 1.6);
            ctx.draw_text_center(&hh, Rect::new(cx - 50.0, cy - 44.0, 100.0, 44.0), TextStyle::HeroTemp34Bold, p.text_primary);
            ctx.draw_text_center(&mm, Rect::new(cx - 50.0, cy, 100.0, 44.0), TextStyle::HeroTemp34Bold, p.accent_light);
            if let Some(ap) = am_pm {
                ctx.draw_text_center(ap, Rect::new(cx - 24.0, cy + 36.0, 48.0, 14.0), TextStyle::Small9Reg, p.text_secondary);
            }

            let rx = 192.0;
            let rw = w - rx - 18.0;
            ctx.draw_text(&date_str, Rect::new(rx, 46.0, rw, 26.0), TextStyle::Title14Semi, p.text_primary);
            let pill = Rect::new(rx, 82.0, rw, 30.0);
            let w_hov = state.hovered_id.as_deref() == Some("wg_clock_loc");
            ctx.fill_card(
                pill,
                14.0,
                theme::with_alpha(if w_hov { p.elevated_hover } else { p.surface }, 0.88),
                p.accent_border,
            );
            ctx.draw_text(&loc_pill_txt, Rect::new(pill.x + 10.0, pill.y, pill.w - 16.0, 30.0), TextStyle::Body11Med, p.text_primary);
            push_loc_hit(hits, pill);

            let sub_line = if state.weather.loaded {
                format!("{} · {}", state.weather.condition, state.uptime_label)
            } else {
                state.uptime_label.clone()
            };
            ctx.draw_text(&sub_line, Rect::new(rx, 124.0, rw, 20.0), TextStyle::Small10Med, p.text_tertiary);
        }
        _ => {
            // Classic Horizontal Translucent Clock
            ctx.fill_card(
                Rect::new(4.0, 4.0, w - 8.0, h - 8.0),
                24.0,
                theme::with_alpha(p.canvas, 0.60),
                theme::rgba(255, 255, 255, 0.10),
            );
            ctx.draw_text_center(&time_str, Rect::new(2.0, 16.0, w, 78.0), TextStyle::Clock72Light, theme::rgba(0, 0, 0, 0.40));
            ctx.draw_text_center(&time_str, Rect::new(0.0, 14.0, w, 78.0), TextStyle::Clock72Light, p.text_primary);
            if let Some(ap) = am_pm {
                let ap_r = Rect::new(w - 58.0, 18.0, 36.0, 18.0);
                ctx.fill_rrect(ap_r, 8.0, theme::with_alpha(p.surface, 0.72));
                ctx.draw_text_center(ap, ap_r, TextStyle::Small10Bold, p.text_secondary);
            }
            ctx.draw_text_center(&date_str, Rect::new(0.0, 100.0, w, 24.0), TextStyle::Title14Semi, p.text_secondary);
            let pill_txt = if state.weather.loaded {
                format!("{} · {}°C · {}", loc_label, state.weather.temp_c, state.weather.condition)
            } else {
                loc_pill_txt.clone()
            };
            let pill = Rect::new((w - 360.0) * 0.5, 134.0, 360.0, 30.0);
            let w_hov = state.hovered_id.as_deref() == Some("wg_clock_loc");
            ctx.fill_card(
                pill,
                15.0,
                theme::with_alpha(if w_hov { p.elevated_hover } else { p.surface }, 0.86),
                p.accent_border,
            );
            ctx.draw_text_center(&pill_txt, Rect::new(pill.x + 10.0, pill.y, pill.w - 20.0, pill.h), TextStyle::Body11Med, p.text_primary);
            push_loc_hit(hits, pill);
        }
    }
}

// ==================== 2. ANIMATED MUSIC WIDGET (MATERIAL YOU + WAVY BAR!) ====================

fn render_music_widget(ctx: &mut DrawCtx<'_>, state: &AppState, w: f32, h: f32, hits: &mut Vec<HitRegion>) {
    let p = theme::pal();
    let playing = state.now_playing.is_playing;
    let phase = state.music_wave_phase;
    let energy = state.music_energy.clamp(0.0, 1.0);

    let card = Rect::new(4.0, 4.0, w - 8.0, h - 8.0);
    let border = if playing {
        theme::with_alpha(p.accent, 0.48 + 0.16 * (phase * 1.4).sin().abs())
    } else {
        p.border_strong
    };
    ctx.fill_card(card, 22.0, theme::with_alpha(p.surface, 0.90), border);

    // Zero-allocation axis-aligned clip (replaces heavy per-frame CreateLayer offscreen GPU surface!)
    ctx.push_clip(card.inset(2.0, 2.0));
    if energy > 0.02 {
        let gx = card.x + 68.0 + (phase * 0.7).sin() * 20.0;
        let gy = card.y + 52.0 + (phase * 0.5).cos() * 12.0;
        ctx.fill_radial_glow(gx, gy, 130.0, theme::with_alpha(p.accent, 0.20 * energy), theme::with_alpha(p.accent, 0.0));
    }

    let pulse = 1.0 + 0.04 * energy * (phase * 3.2).sin();
    let art_sz = 50.0 * pulse;
    let art_r = Rect::new(card.x + 16.0 + (50.0 - art_sz) * 0.5, card.y + 30.0 + (50.0 - art_sz) * 0.5, art_sz, art_sz);
    ctx.fill_gradient_rrect(art_r, 15.0, p.accent_light, p.accent_deep);
    ctx.stroke_circle(art_r.x + art_r.w * 0.5, art_r.y + art_r.h * 0.5, 15.0, theme::rgba(255, 255, 255, 0.16), 1.2);
    ctx.draw_vector_icon(VectorIcon::MusicNote, art_r.x + art_r.w * 0.5, art_r.y + art_r.h * 0.5, 19.0, theme::CRISP_WHITE);

    let source_badge = if state.now_playing.source_app.is_empty() { "Reproductor" } else { state.now_playing.source_app.as_str() };
    ctx.fill_circle(card.x + 80.0, card.y + 36.0, 3.5, if playing { theme::EMERALD } else { p.text_tertiary });
    let hdr_txt = format!("{} · {}", source_badge, if playing { "Reproduciendo" } else { "En pausa" });
    ctx.draw_text(&hdr_txt, Rect::new(card.x + 89.0, card.y + 28.0, card.w - 190.0, 16.0), TextStyle::Small10Med, p.accent_light);
    ctx.draw_text(&state.now_playing.title, Rect::new(card.x + 76.0, card.y + 46.0, card.w - 192.0, 22.0), TextStyle::Title14Semi, p.text_primary);
    let artist_line = if state.now_playing.artist.is_empty() { "Abre Spotify, YouTube o tu reproductor".to_string() } else { state.now_playing.artist.clone() };
    ctx.draw_text(&artist_line, Rect::new(card.x + 76.0, card.y + 68.0, card.w - 192.0, 17.0), TextStyle::Body11Reg, p.text_secondary);

    let btns = [
        ("mw_prev", VectorIcon::Prev, false, Action::MediaPrev),
        ("mw_play", VectorIcon::PlayPause, true, Action::MediaPlayPause),
        ("mw_next", VectorIcon::Next, false, Action::MediaNext),
    ];
    let mut bx = card.x + card.w - 108.0;
    for (id, ic, hero, act) in btns {
        let sz = if hero { 32.0 } else { 25.0 };
        let by = card.y + 60.0 - sz * 0.5;
        let br = Rect::new(bx, by, sz, sz);
        let hov = state.hovered_id.as_deref() == Some(id);
        let bg = if hero {
            if hov { p.accent_light } else { theme::CRISP_WHITE }
        } else if hov {
            p.elevated_hover
        } else {
            p.elevated
        };
        ctx.fill_rrect(br, sz * 0.5, bg);
        ctx.draw_vector_icon(ic, br.x + sz * 0.5, br.y + sz * 0.5, if hero { 13.0 } else { 11.0 }, if hero { theme::DARK_INK } else { p.text_primary });
        hits.push(HitRegion { id: id.into(), rect: br, action: act, right_action: None, tooltip: None, slider: None });
        bx += sz + 6.0;
    }

    // Harmonic Visualizer + Material 3 Wavy Progress Line
    let viz_r = Rect::new(card.x + 16.0, card.y + 92.0, card.w - 32.0, 42.0);
    ctx.fill_rrect(viz_r, 12.0, theme::rgba(255, 255, 255, 0.035));
    let bars = 26usize;
    let bar_gap = 4.0f32;
    let bar_w = ((viz_r.w - 16.0 - (bars as f32 - 1.0) * bar_gap) / bars as f32).max(4.0);
    let mid_y = viz_r.y + viz_r.h * 0.5;
    for i in 0..bars {
        let u = i as f32 / (bars - 1) as f32;
        let env = (std::f32::consts::PI * u).sin().powf(0.75);
        let w1 = (phase * 4.2 + i as f32 * 0.55).sin();
        let w2 = (phase * 6.7 - i as f32 * 0.92).cos() * 0.55;
        let w3 = (phase * 2.4 + i as f32 * 0.28).sin() * 0.45;
        let norm = ((w1 + w2 + w3) * 0.35 + 0.55).clamp(0.08, 1.0);
        let bar_h = 4.0 + energy * env * norm * (viz_r.h - 10.0);
        let x = viz_r.x + 8.0 + i as f32 * (bar_w + bar_gap);
        let y = mid_y - bar_h * 0.5;
        let col = if energy > 0.05 {
            theme::with_alpha(p.accent_light, 0.45 + 0.52 * norm * energy)
        } else {
            theme::with_alpha(p.text_tertiary, 0.28)
        };
        ctx.fill_rrect(Rect::new(x, y, bar_w, bar_h), bar_w * 0.5, col);
    }

    // Real SMTC-synced Material 3 Wavy Timeline Bar + Live MM:SS Timestamps + Click/Drag-to-Seek!
    let has_tl = state.now_playing.has_timeline;
    let wave_prog = state.now_playing.live_progress();
    let (bar_x, bar_w) = if has_tl {
        let pos_txt = crate::models::NowPlaying::format_time(state.now_playing.live_position_sec());
        let dur_txt = crate::models::NowPlaying::format_time(state.now_playing.duration_sec);
        let ty = card.y + card.h - 24.0;
        ctx.draw_text(&pos_txt, Rect::new(card.x + 16.0, ty, 44.0, 14.0), TextStyle::Small9Reg, p.text_secondary);
        ctx.draw_text_right(&dur_txt, Rect::new(card.x + card.w - 60.0, ty, 44.0, 14.0), TextStyle::Small9Reg, p.text_tertiary);
        (card.x + 62.0, (card.w - 124.0).max(60.0))
    } else {
        (card.x + 18.0, (card.w - 36.0).max(60.0))
    };
    let bar_r = Rect::new(bar_x, card.y + card.h - 23.0, bar_w, 14.0);
    ctx.draw_wavy_progress_bar(
        bar_r,
        wave_prog,
        phase,
        playing && has_tl,
        p.accent_light,
        theme::with_alpha(p.border_strong, 0.72),
    );
    if has_tl {
        hits.push(HitRegion {
            id: "mw_seek".into(),
            rect: Rect::new(bar_r.x - 4.0, bar_r.y - 4.0, bar_r.w + 8.0, bar_r.h + 8.0),
            action: Action::MediaSeek(wave_prog),
            right_action: None,
            tooltip: Some("Saltar a cualquier punto de la pista".into()),
            slider: Some(crate::ui_state::SliderDragKind::MediaSeek { x: bar_r.x, w: bar_r.w }),
        });
    }

    ctx.pop_clip();
}

// ==================== 3. LIVE WEATHER CARD WIDGET ====================

fn render_weather_widget(ctx: &mut DrawCtx<'_>, state: &AppState, w: f32, h: f32) {
    let p = theme::pal();
    let card = Rect::new(4.0, 4.0, w - 8.0, h - 8.0);
    ctx.fill_gradient_rrect(card, 22.0, p.accent_light, p.accent_deep);
    ctx.stroke_rrect(card, 22.0, theme::rgba(255, 255, 255, 0.16), 1.0);

    let ic_r = Rect::new(card.x + 16.0, card.y + 32.0, 38.0, 38.0);
    ctx.fill_rrect(ic_r, 12.0, theme::rgba(255, 255, 255, 0.22));
    ctx.draw_vector_icon(
        if state.weather.weather_code <= 1 { VectorIcon::Sun } else { VectorIcon::Cloud },
        ic_r.x + 19.0,
        ic_r.y + 19.0,
        18.0,
        if state.weather.weather_code <= 1 { theme::AMBER } else { theme::CRISP_WHITE },
    );

    let city_lbl = if state.weather.loaded && !state.weather.city.is_empty() { state.weather.city.as_str() } else { "Ubicando..." };
    let temp_lbl = if state.weather.loaded { format!("{}°", state.weather.temp_c) } else { "--°".to_string() };
    ctx.draw_text("CLIMA EN VIVO", Rect::new(card.x + 64.0, card.y + 33.0, 120.0, 14.0), TextStyle::Small9Reg, theme::rgba(245, 245, 255, 0.85));
    ctx.draw_text(city_lbl, Rect::new(card.x + 64.0, card.y + 48.0, 140.0, 20.0), TextStyle::Body12Semi, theme::CRISP_WHITE);
    ctx.draw_text_right(&temp_lbl, Rect::new(card.x + card.w - 84.0, card.y + 28.0, 68.0, 44.0), TextStyle::HeroTemp34Bold, theme::CRISP_WHITE);

    let pw = (card.w - 44.0) / 3.0;
    let pills = [
        format!("Sens {}°", state.weather.feels_like_c),
        format!("Hum {}%", state.weather.humidity_pct),
        format!("{} km/h", state.weather.wind_kmh),
    ];
    for (i, txt) in pills.into_iter().enumerate() {
        let pr = Rect::new(card.x + 14.0 + i as f32 * (pw + 8.0), card.y + card.h - 40.0, pw, 26.0);
        ctx.fill_rrect(pr, 9.0, theme::rgba(0, 0, 0, 0.22));
        ctx.draw_text_center(&txt, pr, TextStyle::Small10Med, theme::CRISP_WHITE);
    }
}

// ==================== 4. SYSTEM MONITOR WIDGET ====================

fn render_monitor_widget(ctx: &mut DrawCtx<'_>, state: &AppState, w: f32, h: f32) {
    let p = theme::pal();
    let card = Rect::new(4.0, 4.0, w - 8.0, h - 8.0);
    ctx.fill_card(card, 22.0, theme::with_alpha(p.surface, 0.90), p.border_strong);

    if let Some((pct, charging)) = state.battery_status {
        let bcol = DrawCtx::battery_color_for(pct, charging, p.text_primary);
        ctx.draw_text("MON", Rect::new(card.x + 64.0, card.y + 10.0, 34.0, 15.0), TextStyle::Small9Reg, p.text_tertiary);
        ctx.draw_battery_glyph(card.x + 105.0, card.y + 17.5, 8.2, pct, charging, bcol, bcol);
        let btxt = if charging { format!("{}%+", pct) } else { format!("{}%", pct) };
        ctx.draw_text(&btxt, Rect::new(card.x + 115.0, card.y + 10.0, 42.0, 16.0), TextStyle::Small10Bold, bcol);
        ctx.draw_text_right(
            &format!("CPU {}% · R {}%", state.cpu_pct.round() as i32, state.ram_pct),
            Rect::new(card.x + 158.0, card.y + 9.0, card.w - 174.0, 18.0),
            TextStyle::Mono11Med,
            p.accent_light,
        );
    } else {
        ctx.draw_text("MONITOR", Rect::new(card.x + 66.0, card.y + 10.0, 76.0, 15.0), TextStyle::Small9Reg, p.text_tertiary);
        ctx.draw_text_right(
            &format!("CPU {}% · RAM {}%", state.cpu_pct.round() as i32, state.ram_pct),
            Rect::new(card.x + 132.0, card.y + 9.0, card.w - 148.0, 18.0),
            TextStyle::Mono11Med,
            p.accent_light,
        );
    }

    ctx.draw_area_graph(Rect::new(card.x + 16.0, card.y + 38.0, card.w - 32.0, 58.0), &state.cpu_history, p.accent);

    let ram_bar = Rect::new(card.x + 16.0, card.y + card.h - 24.0, card.w - 32.0, 7.0);
    ctx.fill_rrect(ram_bar, 3.5, p.elevated);
    ctx.fill_rrect(
        Rect::new(ram_bar.x, ram_bar.y, (state.ram_pct as f32 / 100.0).clamp(0.05, 1.0) * ram_bar.w, 7.0),
        3.5,
        if state.ram_pct > 80 { theme::CORAL } else { theme::EMERALD },
    );
}

// ==================== 5. FLOATING ALBUM ART WIDGETS (SPOTIFY & YOUTUBE MUSIC) ====================

fn render_album_widget(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    w: f32,
    h: f32,
    is_spotify: bool,
    hits: &mut Vec<HitRegion>,
) {
    let p = theme::pal();
    let media = if is_spotify { &state.spotify_media } else { &state.ytm_media };
    let target: &'static str = if is_spotify { "spotify" } else { "ytm" };
    let accent = if is_spotify {
        theme::rgba(29, 185, 84, 1.0)
    } else {
        theme::rgba(255, 45, 85, 1.0)
    };
    let accent_deep = if is_spotify {
        theme::rgba(14, 92, 42, 1.0)
    } else {
        theme::rgba(130, 14, 42, 1.0)
    };
    let playing = media.is_playing;
    let phase = state.music_wave_phase;

    let card = Rect::new(4.0, 4.0, w - 8.0, h - 8.0);
    let border = if playing {
        theme::with_alpha(accent, 0.56 + 0.16 * (phase * 1.4).sin().abs())
    } else {
        theme::with_alpha(accent, 0.28)
    };
    ctx.fill_card(card, 22.0, theme::with_alpha(p.surface, 0.92), border);
    ctx.push_clip(card.inset(2.0, 2.0));

    ctx.fill_radial_glow(
        card.x + card.w * 0.5,
        card.y + 88.0,
        132.0,
        theme::with_alpha(accent, if playing { 0.24 } else { 0.12 }),
        theme::with_alpha(accent, 0.0),
    );

    // Top-right source pill (clears top-left traffic light cluster cleanly)
    let badge_lbl = if is_spotify { "SPOTIFY" } else { "YT MUSIC" };
    let badge_r = Rect::new(card.x + card.w - 86.0, card.y + 10.0, 74.0, 17.0);
    ctx.fill_card(badge_r, 8.5, theme::with_alpha(accent, 0.16), theme::with_alpha(accent, 0.42));
    ctx.fill_circle(
        badge_r.x + 9.0,
        badge_r.y + 8.5,
        3.0,
        if playing { accent } else { p.text_tertiary },
    );
    ctx.draw_text(
        badge_lbl,
        Rect::new(badge_r.x + 15.0, badge_r.y + 1.0, badge_r.w - 18.0, 15.0),
        TextStyle::Small9Reg,
        accent,
    );

    // Large centered square album cover art (click cover -> focus / open app)
    let cover_sz = 144.0f32;
    let art_r = Rect::new(card.x + (card.w - cover_sz) * 0.5, card.y + 32.0, cover_sz, cover_sz);
    let mut drew_cover = false;
    if let Some(cov) = media.cover_path.as_deref() {
        drew_cover = ctx.draw_image_rrect(cov, art_r, 16.0, 1.0);
    }
    if !drew_cover {
        ctx.fill_gradient_rrect(art_r, 16.0, accent, accent_deep);
        ctx.stroke_circle(art_r.x + cover_sz * 0.5, art_r.y + cover_sz * 0.5, 34.0, theme::rgba(255, 255, 255, 0.18), 1.5);
        ctx.draw_vector_icon(VectorIcon::MusicNote, art_r.x + cover_sz * 0.5, art_r.y + cover_sz * 0.5, 40.0, theme::CRISP_WHITE);
    }
    ctx.stroke_rrect(art_r, 16.0, theme::rgba(255, 255, 255, 0.18), 1.2);
    hits.push(HitRegion {
        id: format!("alb_{target}_open"),
        rect: art_r,
        action: Action::MediaTargetControl(target, "focus"),
        right_action: None,
        tooltip: Some(if is_spotify { "Abrir AuraSpotify".into() } else { "Abrir AuraMusic".into() }),
        slider: None,
    });

    // Track title + artist/album
    let text_x = card.x + 14.0;
    let text_w = card.w - 28.0;
    ctx.draw_text_center(
        &media.title,
        Rect::new(text_x, art_r.y + cover_sz + 8.0, text_w, 20.0),
        TextStyle::Title14Semi,
        p.text_primary,
    );
    let sub_line = if !media.album.is_empty() && !media.artist.is_empty() {
        format!("{} · {}", media.artist, media.album)
    } else if !media.artist.is_empty() {
        media.artist.clone()
    } else if is_spotify {
        "AuraSpotify".to_string()
    } else {
        "AuraMusic".to_string()
    };
    ctx.draw_text_center(
        &sub_line,
        Rect::new(text_x, art_r.y + cover_sz + 28.0, text_w, 16.0),
        TextStyle::Small10Med,
        p.text_secondary,
    );

    // Interactive wavy seek bar + timestamps
    let has_tl = media.has_timeline && media.duration_sec > 0.5;
    let wave_prog = media.live_progress();
    let bar_y = card.y + card.h - 58.0;
    let (bx, bw) = if has_tl {
        let pos_t = crate::models::NowPlaying::format_time(media.live_position_sec());
        let dur_t = crate::models::NowPlaying::format_time(media.duration_sec);
        ctx.draw_text(&pos_t, Rect::new(card.x + 12.0, bar_y, 38.0, 14.0), TextStyle::Small9Reg, p.text_secondary);
        ctx.draw_text_right(&dur_t, Rect::new(card.x + card.w - 50.0, bar_y, 38.0, 14.0), TextStyle::Small9Reg, p.text_tertiary);
        (card.x + 52.0, (card.w - 104.0).max(54.0))
    } else {
        (card.x + 18.0, (card.w - 36.0).max(60.0))
    };
    let bar_r = Rect::new(bx, bar_y + 1.0, bw, 12.0);
    ctx.draw_wavy_progress_bar(
        bar_r,
        wave_prog,
        phase,
        playing && has_tl,
        accent,
        theme::with_alpha(p.border_strong, 0.72),
    );
    if has_tl {
        hits.push(HitRegion {
            id: format!("alb_{target}_seek"),
            rect: Rect::new(bar_r.x - 4.0, bar_r.y - 4.0, bar_r.w + 8.0, bar_r.h + 8.0),
            action: Action::MediaTargetSeek(target, wave_prog),
            right_action: None,
            tooltip: Some("Saltar en la pista".into()),
            slider: Some(crate::ui_state::SliderDragKind::MediaSeekTarget {
                target,
                x: bar_r.x,
                w: bar_r.w,
            }),
        });
    }

    // Bottom transport controls
    let ctrl_y = card.y + card.h - 38.0;
    let cx = card.x + card.w * 0.5;
    let btns = [
        ("prev", cx - 44.0, 26.0, VectorIcon::Prev, false),
        ("play_pause", cx, 32.0, VectorIcon::PlayPause, true),
        ("next", cx + 44.0, 26.0, VectorIcon::Next, false),
    ];
    for (cmd, btn_cx, sz, ic, hero) in btns {
        let id = format!("alb_{target}_{cmd}");
        let br = Rect::new(btn_cx - sz * 0.5, ctrl_y + (32.0 - sz) * 0.5, sz, sz);
        let hov = state.hovered_id.as_deref() == Some(id.as_str());
        let bg = if hero {
            if hov { accent } else { theme::CRISP_WHITE }
        } else if hov {
            p.elevated_hover
        } else {
            p.elevated
        };
        ctx.fill_rrect(br, sz * 0.5, bg);
        ctx.draw_vector_icon(
            ic,
            btn_cx,
            br.y + sz * 0.5,
            if hero { 13.0 } else { 11.0 },
            if hero { theme::DARK_INK } else { p.text_primary },
        );
        hits.push(HitRegion {
            id,
            rect: br,
            action: Action::MediaTargetControl(target, cmd),
            right_action: None,
            tooltip: None,
            slider: None,
        });
    }

    ctx.pop_clip();
}
