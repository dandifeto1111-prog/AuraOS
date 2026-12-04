//! Native Direct2D port of Bloom's Edge HUDs (`src/Overlay.tsx` + `Overlay.css`):
//! - Left-edge Volume HUD (`46x204` attached with concave flares + Edge Shine) expandable into
//!   horizontal per-app Volume Mixer (`bloom_vol_mixer_open`).
//! - Right-edge Brightness HUD (`46x204` attached with concave flares + Edge Shine + Night Light quick toggle).
//! - Optional top rounded screen corner overlays (`bloom_corners_enabled`).

use crate::bloom_theme;
use crate::renderer::{BloomEdge, DrawCtx, Rect, TextStyle};
use crate::theme::{self, VectorIcon};
use crate::ui_state::{Action, AppState, HitRegion, SliderDragKind};

pub const HUD_BASE_W: f32 = 46.0;
pub const HUD_BASE_H: f32 = 204.0;
pub const HUD_FLARE: f32 = 13.0;
pub const CORNER_SIZE: i32 = 18;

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
                SliderDragKind::VerticalMasterVolume { y, h }
                | SliderDragKind::VerticalBrightness { y, h }
                | SliderDragKind::VerticalAppVolume { y, h, .. } => {
                    *y = *y * scale + dy;
                    *h *= scale;
                }
                _ => {}
            }
        }
    }
}

pub fn vol_hud_target_logical_w(state: &AppState) -> f32 {
    if state.bloom_vol_mixer_open {
        let count = state.app_sessions.len().clamp(1, 5) as f32;
        HUD_BASE_W + count * 42.0 + 16.0
    } else {
        HUD_BASE_W
    }
}

pub fn vol_hud_window_rect(state: &AppState, sh: i32) -> (i32, i32, i32, i32) {
    let scale = state.settings.bloom_scale.clamp(0.80, 1.30);
    let lw = state.bloom_vol_hud_w.value.max(HUD_BASE_W);
    let lh = HUD_BASE_H + HUD_FLARE * 2.0 + 8.0;
    let w = ((lw + 8.0) * scale).ceil() as i32;
    let h = (lh * scale).ceil() as i32;
    let y = ((sh - h) / 2).max(0);
    (0, y, w.max(2), h.max(2))
}

pub fn bri_hud_window_rect(state: &AppState, sw: i32, sh: i32) -> (i32, i32, i32, i32) {
    let scale = state.settings.bloom_scale.clamp(0.80, 1.30);
    let lw = HUD_BASE_W;
    let lh = HUD_BASE_H + HUD_FLARE * 2.0 + 8.0;
    let w = ((lw + 8.0) * scale).ceil() as i32;
    let h = (lh * scale).ceil() as i32;
    let x = (sw - w).max(0);
    let y = ((sh - h) / 2).max(0);
    (x, y, w.max(2), h.max(2))
}

pub fn render_bloom_vol_hud(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    win_w: f32,
    win_h: f32,
    hits: &mut Vec<HitRegion>,
) {
    render_bloom_vol_hud_at(ctx, state, win_w, win_h, 0.0, 0.0, hits);
}

pub fn render_bloom_vol_hud_at(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    win_w: f32,
    win_h: f32,
    off_x: f32,
    off_y: f32,
    hits: &mut Vec<HitRegion>,
) {
    hits.clear();
    let slide_x = state.bloom_vol_hud_x.value;
    let scale = state.settings.bloom_scale.clamp(0.80, 1.30);
    let lw = state.bloom_vol_hud_w.value.max(HUD_BASE_W);
    let lh = win_h / scale;

    if slide_x <= -lw + 2.0 {
        return;
    }

    let dx = slide_x * scale;
    ctx.set_transform_scale_origin(scale, 0.0, 0.0, off_x + dx, off_y);

    let bp = bloom_theme::resolve(&state.settings);
    let card_y = (lh - HUD_BASE_H) * 0.5;
    let card = Rect::new(0.0, card_y, lw.min(win_w / scale), HUD_BASE_H);
    let shine = if state.settings.bloom_edge_shine {
        Some((bp.edge_line, bp.edge_side_light, bp.edge_highlight))
    } else {
        None
    };

    ctx.fill_bloom_edge_surface(card, 18.0, BloomEdge::Left, true, bp.bg_expanded, shine, HUD_FLARE);

    // Master Volume column on the left
    let mix_btn = Rect::new(11.0, card.y + 12.0, 24.0, 22.0);
    let mix_hov = state.hovered_id.as_deref() == Some("vh_mix");
    ctx.fill_rrect(
        mix_r_or_pad(mix_btn),
        8.0,
        if state.bloom_vol_mixer_open { bp.accent_soft } else if mix_hov { bp.pill_hover } else { bp.pill_bg },
    );
    ctx.draw_vector_icon(
        VectorIcon::MusicNote,
        mix_btn.x + 12.0,
        mix_btn.y + 11.0,
        11.0,
        if state.bloom_vol_mixer_open { bp.accent } else { bp.text_muted },
    );
    hits.push(HitRegion {
        id: "vh_mix".into(),
        rect: mix_btn,
        action: Action::BloomToggleVolMixer,
        right_action: None,
        tooltip: Some("Expandir mezclador por aplicación".into()),
        slider: None,
    });

    // Vertical Master Volume Track
    let bar_r = Rect::new(18.0, card.y + 42.0, 10.0, HUD_BASE_H - 92.0);
    let frac = if state.master_muted {
        0.0
    } else {
        (state.master_vol as f32 / 100.0).clamp(0.0, 1.0)
    };
    ctx.fill_rrect(bar_r, 5.0, bp.pill_bg);
    let fh = bar_r.h * frac;
    if fh > 1.0 {
        ctx.fill_rrect(Rect::new(bar_r.x, bar_r.y + bar_r.h - fh, bar_r.w, fh), 5.0, bp.accent);
    }
    hits.push(HitRegion {
        id: "vh_master_sl".into(),
        rect: Rect::new(bar_r.x - 10.0, bar_r.y - 4.0, 30.0, bar_r.h + 8.0),
        action: Action::SetMasterVolume(state.master_vol),
        right_action: None,
        tooltip: Some(format!("Volumen maestro {}%", state.master_vol)),
        slider: Some(SliderDragKind::VerticalMasterVolume { y: bar_r.y, h: bar_r.h }),
    });

    // Bottom Speaker / Mute toggle + %
    let mute_r = Rect::new(8.0, card.y + HUD_BASE_H - 42.0, 30.0, 32.0);
    ctx.draw_vector_icon(
        if state.master_muted { VectorIcon::VolumeMute } else { VectorIcon::Volume },
        mute_r.x + 15.0,
        mute_r.y + 10.0,
        12.5,
        if state.master_muted { theme::CORAL } else { bp.text },
    );
    let lbl = if state.master_muted { "M".to_string() } else { format!("{}%", state.master_vol) };
    ctx.draw_text_center(&lbl, Rect::new(mute_r.x, mute_r.y + 18.0, mute_r.w, 14.0), TextStyle::Small9Reg, bp.text_muted);
    hits.push(HitRegion {
        id: "vh_mute".into(),
        rect: mute_r,
        action: Action::ToggleMasterMute,
        right_action: None,
        tooltip: Some("Silenciar / activar sonido".into()),
        slider: None,
    });

    // Expanded Per-App Mixer Channels (Bloom Overlay Mixer)
    if state.bloom_vol_mixer_open && lw > HUD_BASE_W + 24.0 {
        ctx.draw_line(HUD_BASE_W + 2.0, card.y + 18.0, HUD_BASE_W + 2.0, card.y + HUD_BASE_H - 18.0, bp.border, 1.0);
        if state.app_sessions.is_empty() {
            ctx.draw_text_center(
                "Sin audio\npor app",
                Rect::new(HUD_BASE_W + 6.0, card.y + 40.0, lw - HUD_BASE_W - 14.0, 80.0),
                TextStyle::Small9Reg,
                bp.text_muted,
            );
        } else {
            for (i, sess) in state.app_sessions.iter().take(5).enumerate() {
                let cx = HUD_BASE_W + 12.0 + i as f32 * 42.0;
                if cx + 32.0 > lw {
                    break;
                }
                let sbar = Rect::new(cx + 11.0, card.y + 34.0, 10.0, HUD_BASE_H - 86.0);
                let sfrac = if sess.is_muted { 0.0 } else { (sess.volume_percent as f32 / 100.0).clamp(0.0, 1.0) };
                ctx.fill_rrect(sbar, 5.0, bp.pill_bg);
                let sfh = sbar.h * sfrac;
                if sfh > 1.0 {
                    ctx.fill_rrect(Rect::new(sbar.x, sbar.y + sbar.h - sfh, sbar.w, sfh), 5.0, bp.accent);
                }
                hits.push(HitRegion {
                    id: format!("vh_app_sl_{}", i),
                    rect: Rect::new(cx, sbar.y - 4.0, 34.0, sbar.h + 8.0),
                    action: Action::SetAppVolume(sess.pids.clone(), sess.volume_percent),
                    right_action: None,
                    tooltip: Some(format!("{} ({}%)", sess.display_name, sess.volume_percent)),
                    slider: Some(SliderDragKind::VerticalAppVolume {
                        y: sbar.y,
                        h: sbar.h,
                        pids: sess.pids.clone(),
                    }),
                });

                // App icon / mute pill at bottom
                let btn = Rect::new(cx + 4.0, card.y + HUD_BASE_H - 42.0, 24.0, 24.0);
                let drew_ic = !sess.exe_path.is_empty() && ctx.draw_app_icon(&sess.exe_path, btn.inset(2.0, 2.0));
                if !drew_ic {
                    ctx.fill_rrect(btn, 7.0, if sess.is_muted { theme::CORAL_BG } else { bp.pill_bg });
                    let init: String = sess.display_name.chars().take(1).collect();
                    ctx.draw_text_center(&init, btn, TextStyle::Small10Bold, bp.text);
                }
                if sess.is_muted {
                    ctx.fill_circle(btn.x + 20.0, btn.y + 4.0, 3.0, theme::CORAL);
                }
                hits.push(HitRegion {
                    id: format!("vh_app_m_{}", i),
                    rect: btn,
                    action: Action::ToggleAppMute(sess.pids.clone(), !sess.is_muted),
                    right_action: None,
                    tooltip: Some(sess.display_name.clone()),
                    slider: None,
                });
            }
        }
    }

    ctx.reset_transform();
    scale_hits(hits, scale, dx, 0.0);
}

#[inline]
fn mix_r_or_pad(r: Rect) -> Rect {
    r
}

pub fn render_bloom_bri_hud(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    win_w: f32,
    win_h: f32,
    hits: &mut Vec<HitRegion>,
) {
    render_bloom_bri_hud_at(ctx, state, win_w, win_h, 0.0, 0.0, hits);
}

pub fn render_bloom_bri_hud_at(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    win_w: f32,
    win_h: f32,
    off_x: f32,
    off_y: f32,
    hits: &mut Vec<HitRegion>,
) {
    hits.clear();
    let slide_x = state.bloom_bri_hud_x.value;
    let scale = state.settings.bloom_scale.clamp(0.80, 1.30);
    let lw = win_w / scale;
    let lh = win_h / scale;

    if slide_x >= HUD_BASE_W - 2.0 {
        return;
    }

    let dx = slide_x * scale;
    ctx.set_transform_scale_origin(scale, 0.0, 0.0, off_x + dx, off_y);

    let bp = bloom_theme::resolve(&state.settings);
    let card_y = (lh - HUD_BASE_H) * 0.5;
    let card = Rect::new(lw - HUD_BASE_W, card_y, HUD_BASE_W, HUD_BASE_H);
    let shine = if state.settings.bloom_edge_shine {
        Some((bp.edge_line, bp.edge_side_light, bp.edge_highlight))
    } else {
        None
    };

    ctx.fill_bloom_edge_surface(card, 18.0, BloomEdge::Right, true, bp.bg_expanded, shine, HUD_FLARE);

    let nl_r = Rect::new(card.x + 11.0, card.y + 12.0, 24.0, 22.0);
    ctx.fill_rrect(nl_r, 8.0, if state.settings.night_light { bp.accent_soft } else { bp.pill_bg });
    ctx.draw_vector_icon(
        VectorIcon::Moon,
        nl_r.x + 12.0,
        nl_r.y + 11.0,
        11.0,
        if state.settings.night_light { bp.accent } else { bp.text_muted },
    );
    hits.push(HitRegion {
        id: "bh_night".into(),
        rect: nl_r,
        action: Action::ToggleNightLight,
        right_action: None,
        tooltip: Some("Luz Nocturna".into()),
        slider: None,
    });

    let bar_r = Rect::new(card.x + 18.0, card.y + 42.0, 10.0, HUD_BASE_H - 92.0);
    let frac = ((state.settings.brightness_pct as f32 - 35.0) / 65.0).clamp(0.0, 1.0);
    ctx.fill_rrect(bar_r, 5.0, bp.pill_bg);
    let fh = bar_r.h * frac;
    if fh > 1.0 {
        ctx.fill_rrect(Rect::new(bar_r.x, bar_r.y + bar_r.h - fh, bar_r.w, fh), 5.0, bp.accent);
    }
    hits.push(HitRegion {
        id: "bh_sl".into(),
        rect: Rect::new(bar_r.x - 10.0, bar_r.y - 4.0, 30.0, bar_r.h + 8.0),
        action: Action::SetBrightness(state.settings.brightness_pct),
        right_action: None,
        tooltip: Some(format!("Brillo {}%", state.settings.brightness_pct)),
        slider: Some(SliderDragKind::VerticalBrightness { y: bar_r.y, h: bar_r.h }),
    });

    let sun_r = Rect::new(card.x + 8.0, card.y + HUD_BASE_H - 42.0, 30.0, 32.0);
    ctx.draw_vector_icon(VectorIcon::Sun, sun_r.x + 15.0, sun_r.y + 10.0, 12.5, bp.text);
    ctx.draw_text_center(
        &format!("{}%", state.settings.brightness_pct),
        Rect::new(sun_r.x, sun_r.y + 18.0, sun_r.w, 14.0),
        TextStyle::Small9Reg,
        bp.text_muted,
    );

    ctx.reset_transform();
    scale_hits(hits, scale, dx, 0.0);
}

pub fn render_bloom_corner(ctx: &mut DrawCtx<'_>, w: f32, is_right: bool) {
    let col = theme::rgb(0, 0, 0);
    ctx.fill_concave_corner(if is_right { w } else { 0.0 }, 0.0, w - 2.0, is_right, col);
}
