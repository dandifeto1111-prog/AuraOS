//! Dedicated AirDrop + Quick Share floating window rendered in Direct2D.

use crate::aura_share::{ShareProtocol, format_bytes_short};
use crate::renderer::{DrawCtx, Rect, TextStyle};
use crate::theme::{self, VectorIcon, with_alpha};
use crate::ui_state::{Action, AppState, HitRegion};

pub const SHARE_WIDTH: f32 = 492.0;
pub const SHARE_HEIGHT: f32 = 590.0;

fn peer_initials(alias: &str) -> String {
    let parts: Vec<&str> = alias.split_whitespace().filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 {
        let a = parts[0].chars().next().unwrap_or('D');
        let b = parts[1].chars().next().unwrap_or('A');
        return format!("{}{}", a.to_ascii_uppercase(), b.to_ascii_uppercase());
    }
    let clean: String = alias
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .collect();
    if clean.is_empty() {
        "DV".to_string()
    } else {
        clean.to_ascii_uppercase()
    }
}

/// Computes `(x, y)` coordinates along an upper/side AirDrop orbit around `(cx, cy)`.
fn peer_orbit_pos(idx: usize, count: usize, cx: f32, cy: f32, radius: f32) -> (f32, f32) {
    let angles_deg: &[f32] = match count {
        1 => &[-90.0],
        2 => &[-132.0, -48.0],
        3 => &[-146.0, -90.0, -34.0],
        4 => &[-158.0, -112.0, -68.0, -22.0],
        5 => &[-166.0, -128.0, -90.0, -52.0, -14.0],
        _ => &[-170.0, -138.0, -106.0, -74.0, -42.0, -10.0],
    };
    let ang = angles_deg[idx % angles_deg.len()].to_radians();
    (cx + radius * ang.cos(), cy + radius * ang.sin())
}

pub fn render_aurashare(ctx: &mut DrawCtx, state: &AppState, hits: &mut Vec<HitRegion>) {
    hits.clear();
    let p = theme::pal();
    let t = state.share_win_anim.value.clamp(0.0, 1.0);
    if t <= 0.01 && !state.share_win_open {
        return;
    }

    let w = SHARE_WIDTH;
    let h = SHARE_HEIGHT;
    let frame_r = Rect::new(2.0, 2.0, w - 4.0, h - 4.0);
    let _layer = ctx.push_rrect_mask_layer(Rect::new(0.0, 0.0, w, h), frame_r, 24.0, t);
    let sc = 0.94 + 0.06 * t;
    ctx.set_transform_scale_origin(sc, w * 0.5, h * 0.5, 0.0, (1.0 - t) * 10.0);

    // Base frosted obsidian glass surface
    ctx.fill_card(frame_r, 24.0, with_alpha(p.surface, 0.98), p.border_strong);

    let snap = &state.aura_share_snap;
    let phase = state.share_radar_phase;
    let has_prog = snap.progress.is_some();
    let is_receiving = snap.progress.as_ref().map(|pr| !pr.is_sending).unwrap_or(false);
    let flash_active = state
        .share_transfer_flash
        .as_ref()
        .filter(|(_, _, at)| at.elapsed().as_secs_f32() < 5.0);

    // Ambient radar glow tuned to state (Emerald for incoming/success, Accent for discovery/send)
    let glow_base = if is_receiving || flash_active.map(|(ok, _, _)| *ok) == Some(true) {
        theme::EMERALD
    } else if flash_active.map(|(ok, _, _)| *ok) == Some(false) {
        theme::CORAL
    } else {
        p.accent_light
    };
    let radar_cx = w * 0.5;
    let radar_cy = 278.0;
    ctx.fill_radial_glow(
        radar_cx,
        radar_cy - 18.0,
        220.0,
        with_alpha(glow_base, 0.14),
        with_alpha(glow_base, 0.0),
    );

    // ==================== 1. HEADER BAR (macOS Traffic Lights + Controls) ====================
    let close_r = Rect::new(14.0, 14.0, 14.0, 14.0);
    let min_r = Rect::new(34.0, 14.0, 14.0, 14.0);
    let close_hov = state.hovered_id.as_deref() == Some("sh_win_close");
    let min_hov = state.hovered_id.as_deref() == Some("sh_win_min");
    ctx.fill_circle(21.0, 21.0, 6.2, theme::CORAL);
    ctx.fill_circle(41.0, 21.0, 6.2, theme::AMBER);
    if close_hov {
        ctx.draw_text_center("×", Rect::new(14.0, 12.5, 14.0, 15.0), TextStyle::Small10Bold, theme::DARK_INK);
    }
    if min_hov {
        ctx.draw_text_center("−", Rect::new(34.0, 12.5, 14.0, 15.0), TextStyle::Small10Bold, theme::DARK_INK);
    }
    hits.push(HitRegion {
        id: "sh_win_close".into(),
        rect: close_r,
        action: Action::CloseShareWindow,
        right_action: None,
        tooltip: Some("Cerrar AuraShare".into()),
        slider: None,
    });
    hits.push(HitRegion {
        id: "sh_win_min".into(),
        rect: min_r,
        action: Action::CloseShareWindow,
        right_action: None,
        tooltip: Some("Ocultar en segundo plano".into()),
        slider: None,
    });

    ctx.draw_text(
        "AuraShare",
        Rect::new(62.0, 10.0, 120.0, 22.0),
        TextStyle::Title14Semi,
        p.text_primary,
    );
    ctx.draw_text(
        "AirDrop · Quick Share · LocalSend",
        Rect::new(62.0, 30.0, 195.0, 14.0),
        TextStyle::Small9Reg,
        p.text_tertiary,
    );

    // Top-right quick toggles: [Activo] [Auto] [Carpeta] [↻]
    let tog_r = Rect::new(w - 224.0, 13.0, 60.0, 24.0);
    let auto_r = Rect::new(w - 158.0, 13.0, 62.0, 24.0);
    let dir_r = Rect::new(w - 90.0, 13.0, 48.0, 24.0);
    let ref_r = Rect::new(w - 36.0, 13.0, 24.0, 24.0);

    ctx.fill_rrect(tog_r, 8.0, if snap.enabled { with_alpha(theme::EMERALD, 0.22) } else { p.elevated });
    ctx.stroke_rrect(tog_r, 8.0, if snap.enabled { theme::EMERALD } else { p.border }, 1.0);
    ctx.fill_circle(tog_r.x + 11.0, tog_r.y + 12.0, 3.2, if snap.running { theme::EMERALD } else { p.text_tertiary });
    ctx.draw_text(
        if snap.enabled { "Activo" } else { "Pausa" },
        Rect::new(tog_r.x + 18.0, tog_r.y + 4.5, 40.0, 16.0),
        TextStyle::Small9Reg,
        if snap.enabled { theme::EMERALD } else { p.text_secondary },
    );

    ctx.fill_rrect(auto_r, 8.0, if snap.auto_accept { with_alpha(p.accent, 0.28) } else { p.elevated });
    ctx.draw_text_center(
        if snap.auto_accept { "Auto: ON" } else { "Auto: OFF" },
        auto_r,
        TextStyle::Small9Reg,
        if snap.auto_accept { p.accent_light } else { p.text_secondary },
    );

    ctx.fill_rrect(dir_r, 8.0, p.elevated);
    ctx.draw_text_center("Carpeta", dir_r, TextStyle::Small9Reg, p.text_primary);

    ctx.fill_rrect(ref_r, 8.0, if state.hovered_id.as_deref() == Some("sh_win_ref") { p.elevated_hover } else { p.elevated });
    ctx.draw_vector_icon(VectorIcon::Refresh, ref_r.x + 12.0, ref_r.y + 12.0, 12.0, p.accent_light);

    hits.push(HitRegion { id: "sh_win_tog".into(), rect: tog_r, action: Action::ShareToggleEnabled, right_action: None, tooltip: Some("Activar o pausar AuraShare".into()), slider: None });
    hits.push(HitRegion { id: "sh_win_auto".into(), rect: auto_r, action: Action::ShareToggleAutoAccept, right_action: None, tooltip: Some("Aceptar archivos entrantes automáticamente".into()), slider: None });
    hits.push(HitRegion { id: "sh_win_dir".into(), rect: dir_r, action: Action::ShareOpenFolder, right_action: None, tooltip: Some("Abrir carpeta AuraShare en AuraFiles".into()), slider: None });
    hits.push(HitRegion { id: "sh_win_ref".into(), rect: ref_r, action: Action::ShareRefreshPeers, right_action: None, tooltip: Some("Escanear dispositivos cercanos".into()), slider: None });

    // ==================== 2. OUTGOING DRAFT / PICK BAR ====================
    let bar_y = 54.0;
    if let Some(ref dr) = state.share_draft {
        let dr_r = Rect::new(16.0, bar_y, w - 32.0, 48.0);
        ctx.fill_card(dr_r, 14.0, with_alpha(p.accent_tint, 0.92), p.accent_border);
        ctx.draw_vector_icon(VectorIcon::External, dr_r.x + 18.0, dr_r.y + 24.0, 14.0, p.accent_light);
        ctx.draw_text(
            &format!("Listo para enviar ({}) · toca un dispositivo en el radar", dr.source_app),
            Rect::new(dr_r.x + 34.0, dr_r.y + 6.0, dr_r.w - 72.0, 15.0),
            TextStyle::Small10Bold,
            p.accent_light,
        );
        ctx.draw_text(
            &dr.label,
            Rect::new(dr_r.x + 34.0, dr_r.y + 23.0, dr_r.w - 72.0, 17.0),
            TextStyle::Body11Med,
            theme::CRISP_WHITE,
        );
        let cx_r = Rect::new(dr_r.x + dr_r.w - 30.0, dr_r.y + 12.0, 22.0, 24.0);
        ctx.fill_rrect(cx_r, 7.0, theme::CORAL_BG);
        ctx.draw_text_center("×", cx_r, TextStyle::Body11Med, theme::CORAL);
        hits.push(HitRegion {
            id: "sh_win_cancel_draft".into(),
            rect: cx_r,
            action: Action::ShareCancelDraft,
            right_action: None,
            tooltip: Some("Cancelar elemento preparado".into()),
            slider: None,
        });
    } else {
        let half_w = (w - 40.0) * 0.5;
        let pick_r = Rect::new(16.0, bar_y, half_w, 38.0);
        let clip_r = Rect::new(24.0 + half_w, bar_y, half_w, 38.0);
        let pick_hov = state.hovered_id.as_deref() == Some("sh_win_pick");
        let clip_hov = state.hovered_id.as_deref() == Some("sh_win_clip");

        ctx.fill_card(pick_r, 12.0, if pick_hov { p.elevated_hover } else { p.card_bg }, p.border);
        ctx.draw_vector_icon(VectorIcon::Plus, pick_r.x + 18.0, pick_r.y + 19.0, 13.0, p.accent_light);
        ctx.draw_text("Elegir archivo...", Rect::new(pick_r.x + 32.0, pick_r.y + 10.5, pick_r.w - 40.0, 18.0), TextStyle::Body11Med, p.text_primary);

        ctx.fill_card(clip_r, 12.0, if clip_hov { p.elevated_hover } else { p.card_bg }, p.border);
        ctx.draw_vector_icon(VectorIcon::External, clip_r.x + 18.0, clip_r.y + 19.0, 13.0, theme::EMERALD);
        ctx.draw_text("Portapapeles / Enlace", Rect::new(clip_r.x + 32.0, clip_r.y + 10.5, clip_r.w - 40.0, 18.0), TextStyle::Body11Med, p.text_primary);

        hits.push(HitRegion { id: "sh_win_pick".into(), rect: pick_r, action: Action::SharePickAnyFile, right_action: None, tooltip: Some("Seleccionar archivo para compartir en el radar".into()), slider: None });
        hits.push(HitRegion { id: "sh_win_clip".into(), rect: clip_r, action: Action::ShareSendClipboardText, right_action: None, tooltip: Some("Preparar URL o texto del portapapeles".into()), slider: None });
    }

    // ==================== 3. APPLE AIRDROP + QUICK SHARE ANIMATED RADAR ====================
    // Static orbital guide rings
    ctx.stroke_circle(radar_cx, radar_cy, 62.0, with_alpha(p.border_strong, 0.55), 1.0);
    ctx.stroke_circle(radar_cx, radar_cy, 108.0, with_alpha(p.border, 0.70), 1.0);

    // 4 smooth concentric AirDrop sonar ripples
    if snap.enabled {
        for i in 0..4 {
            let rp = (phase + i as f32 * 0.25) % 1.0;
            let rr = 26.0 + rp * 112.0;
            let ra = (1.0 - rp).powf(1.55) * if has_prog { 0.48 } else { 0.28 };
            ctx.stroke_circle(radar_cx, radar_cy, rr, with_alpha(glow_base, ra), 1.6);
        }
    }

    // Orbiting peer nodes around upper semicircle (`radar_r = 104.0`)
    let visible_peers: Vec<_> = snap.peers.iter().take(6).collect();
    let orbit_r = 104.0;
    let has_draft = state.share_draft.is_some();

    for (i, peer) in visible_peers.iter().enumerate() {
        let (px, py) = peer_orbit_pos(i, visible_peers.len(), radar_cx, radar_cy, orbit_r);
        let id = format!("sh_radar_p_{i}");
        let is_hov = state.hovered_id.as_deref() == Some(id.as_str());
        let is_target_active = has_prog
            && (state.share_active_peer_id.as_deref() == Some(peer.id.as_str())
                || (state.share_active_peer_id.is_none() && i == 0));

        let node_col = match peer.protocol {
            ShareProtocol::QuickShare => p.accent_light,
            ShareProtocol::LocalSend => theme::EMERALD,
        };

        // Animated AirDrop flying packet pulse beam between PC hub and peer!
        if is_target_active {
            ctx.draw_line(radar_cx, radar_cy, px, py, with_alpha(node_col, 0.28), 2.0);
            let stream_t = (phase * 2.2) % 1.0;
            let (ax, ay, bx, by) = if is_receiving {
                (px, py, radar_cx, radar_cy)
            } else {
                (radar_cx, radar_cy, px, py)
            };
            let dot_x = ax + (bx - ax) * stream_t;
            let dot_y = ay + (by - ay) * stream_t;
            ctx.fill_radial_glow(dot_x, dot_y, 14.0, with_alpha(node_col, 0.55), with_alpha(node_col, 0.0));
            ctx.fill_circle(dot_x, dot_y, 4.0, theme::CRISP_WHITE);
        } else if has_draft {
            // Subtle dotted-like attraction line when ready to drop
            ctx.draw_line(radar_cx, radar_cy, px, py, with_alpha(node_col, if is_hov { 0.42 } else { 0.14 }), 1.2);
        }

        // Hover / ready pulse halo
        if is_hov || has_draft {
            let pulse = ((phase * std::f32::consts::TAU).sin() * 0.5 + 0.5) * 3.5;
            ctx.fill_radial_glow(
                px,
                py,
                34.0 + pulse,
                with_alpha(node_col, if is_hov { 0.34 } else { 0.16 }),
                with_alpha(node_col, 0.0),
            );
        }

        // Node circle body
        let node_r = if is_hov { 27.0 } else { 25.0 };
        ctx.fill_circle(px, py, node_r, if is_hov { p.elevated_hover } else { p.elevated });
        ctx.stroke_circle(px, py, node_r, with_alpha(node_col, if is_hov || has_draft { 0.95 } else { 0.55 }), if is_hov { 2.2 } else { 1.4 });

        // Active AirDrop circular arc progress gauge wrapping the node!
        if is_target_active {
            if let Some(ref prog) = snap.progress {
                let pct_sweep = (prog.ratio() * 358.0).max(16.0);
                ctx.draw_arc_segment(px, py, node_r + 5.0, 3.2, -90.0, pct_sweep, node_col);
            }
        }

        // Initials inside node + alias + protocol pill beneath
        let init = peer_initials(&peer.alias);
        ctx.draw_text_center(
            &init,
            Rect::new(px - 22.0, py - 12.0, 44.0, 24.0),
            TextStyle::Title14Semi,
            theme::CRISP_WHITE,
        );

        let badge = if is_target_active {
            snap.progress
                .as_ref()
                .map(|pr| format!("{}%", (pr.ratio() * 100.0).round() as i32))
                .unwrap_or_else(|| peer.protocol.label().to_string())
        } else {
            peer.protocol.label().to_string()
        };
        ctx.draw_text_center(
            &peer.alias,
            Rect::new(px - 60.0, py + 28.0, 120.0, 15.0),
            TextStyle::Small10Bold,
            p.text_primary,
        );
        ctx.draw_text_center(
            &badge,
            Rect::new(px - 52.0, py + 43.0, 104.0, 13.0),
            TextStyle::Small9Reg,
            node_col,
        );

        hits.push(HitRegion {
            id,
            rect: Rect::new(px - 36.0, py - 32.0, 72.0, 88.0),
            action: Action::ShareSendFilesToPeer(peer.id.clone()),
            right_action: None,
            tooltip: Some(if has_draft {
                format!("Enviar a {} ({})", peer.alias, peer.protocol.label())
            } else {
                format!("Elegir y enviar archivo a {} ({})", peer.alias, peer.protocol.label())
            }),
            slider: None,
        });
    }

    // Central Local PC Hub Avatar + Incoming AirDrop Ring
    let hub_r = 28.0;
    ctx.fill_radial_glow(radar_cx, radar_cy, 44.0, with_alpha(p.accent, 0.30), with_alpha(p.accent, 0.0));
    ctx.fill_circle(radar_cx, radar_cy, hub_r, p.accent_tint);
    ctx.stroke_circle(radar_cx, radar_cy, hub_r, p.accent_light, 2.0);
    if is_receiving {
        if let Some(ref prog) = snap.progress {
            let sweep = (prog.ratio() * 358.0).max(20.0);
            ctx.draw_arc_segment(radar_cx, radar_cy, hub_r + 5.5, 3.2, -90.0, sweep, theme::EMERALD);
        }
    } else if snap.enabled && visible_peers.is_empty() {
        // Gentle scanning arc around hub while discovering
        let scan_deg = (phase * 360.0) % 360.0;
        ctx.draw_arc_segment(radar_cx, radar_cy, hub_r + 5.0, 2.2, scan_deg, 82.0, with_alpha(p.accent_light, 0.78));
    }
    ctx.draw_text_center("PC", Rect::new(radar_cx - 24.0, radar_cy - 12.0, 48.0, 24.0), TextStyle::Title14Semi, theme::CRISP_WHITE);
    ctx.draw_text_center(
        &snap.alias,
        Rect::new(radar_cx - 110.0, radar_cy + 34.0, 220.0, 16.0),
        TextStyle::Small10Bold,
        p.text_primary,
    );
    ctx.draw_text_center(
        if !snap.enabled {
            "Visibilidad desactivada"
        } else if visible_peers.is_empty() {
            "Abre Quick Share ('Todos') o LocalSend en tu teléfono"
        } else {
            "Toca un dispositivo para enviar al instante"
        },
        Rect::new(24.0, radar_cy + 52.0, w - 48.0, 15.0),
        TextStyle::Small9Reg,
        p.text_tertiary,
    );

    // ==================== 4. CONTEXTUAL BOTTOM SHEET AREA ====================
    let mut by = 368.0;

    // A. Incoming Offer Prompt (highest interaction priority)
    if let Some(offer) = snap.pending.first() {
        let card = Rect::new(16.0, by, w - 32.0, 90.0);
        ctx.fill_card(card, 16.0, p.accent_tint, p.accent_border);
        let first_name = offer.files.first().map(|(n, _)| n.as_str()).unwrap_or("Archivo");
        let extra = if offer.files.len() > 1 {
            format!(" (+{} más)", offer.files.len() - 1)
        } else {
            String::new()
        };
        let pin_str = if offer.pin.is_empty() {
            String::new()
        } else {
            format!(" · PIN {}", offer.pin)
        };
        ctx.draw_text(
            &format!("{} · {} quiere enviarte:", offer.protocol.label(), offer.sender_alias),
            Rect::new(card.x + 14.0, card.y + 10.0, card.w - 28.0, 16.0),
            TextStyle::Small10Bold,
            p.accent_light,
        );
        ctx.draw_text(
            &format!("{first_name}{extra} ({}{pin_str})", format_bytes_short(offer.total_bytes)),
            Rect::new(card.x + 14.0, card.y + 28.0, card.w - 28.0, 18.0),
            TextStyle::Body11Med,
            theme::CRISP_WHITE,
        );
        let bw = (card.w - 40.0) * 0.5;
        let dec_r = Rect::new(card.x + 14.0, card.y + 54.0, bw, 28.0);
        let acc_r = Rect::new(dec_r.x + bw + 12.0, card.y + 54.0, bw, 28.0);
        ctx.fill_rrect(dec_r, 9.0, theme::CORAL_BG);
        ctx.fill_rrect(acc_r, 9.0, theme::EMERALD);
        ctx.draw_text_center("Rechazar", dec_r, TextStyle::Body11Med, theme::CORAL);
        ctx.draw_text_center("Aceptar archivo", acc_r, TextStyle::Body11Med, theme::DARK_INK);
        hits.push(HitRegion { id: "sh_win_dec".into(), rect: dec_r, action: Action::ShareDeclineOffer(offer.id.clone()), right_action: None, tooltip: None, slider: None });
        hits.push(HitRegion { id: "sh_win_acc".into(), rect: acc_r, action: Action::ShareAcceptOffer(offer.id.clone()), right_action: None, tooltip: None, slider: None });
        by += 98.0;
    } else if let Some(ref prog) = snap.progress {
        // B. Live Transfer Card
        let card = Rect::new(16.0, by, w - 32.0, 62.0);
        let bar_col = if prog.is_sending { p.accent_light } else { theme::EMERALD };
        ctx.fill_card(card, 16.0, p.card_bg, with_alpha(bar_col, 0.65));
        ctx.draw_text(
            &format!("{} {}", if prog.is_sending { "↑" } else { "↓" }, prog.label),
            Rect::new(card.x + 14.0, card.y + 10.0, card.w - 92.0, 18.0),
            TextStyle::Body11Med,
            theme::CRISP_WHITE,
        );
        ctx.draw_text_right(
            &format!("{}%", (prog.ratio() * 100.0).round() as i32),
            Rect::new(card.x + card.w - 78.0, card.y + 10.0, 64.0, 18.0),
            TextStyle::Body12Semi,
            bar_col,
        );
        let track = Rect::new(card.x + 14.0, card.y + 34.0, card.w - 28.0, 7.0);
        ctx.fill_rrect(track, 3.5, p.elevated);
        let fill_w = (track.w * prog.ratio()).max(8.0);
        ctx.fill_gradient_rrect(
            Rect::new(track.x, track.y, fill_w, track.h),
            3.5,
            p.accent,
            theme::EMERALD,
        );
        ctx.draw_text(
            &format!("{} / {}", format_bytes_short(prog.bytes_done), format_bytes_short(prog.total_bytes)),
            Rect::new(card.x + 14.0, card.y + 44.0, card.w - 28.0, 13.0),
            TextStyle::Small9Reg,
            p.text_tertiary,
        );
        by += 70.0;
    } else if let Some((ok, msg, _)) = flash_active {
        // C. Recent Completion / Error Card
        let card = Rect::new(16.0, by, w - 32.0, 48.0);
        let fg = if *ok { theme::EMERALD } else { theme::CORAL };
        let bg = if *ok { with_alpha(theme::EMERALD, 0.14) } else { theme::CORAL_BG };
        ctx.fill_card(card, 14.0, bg, with_alpha(fg, 0.65));
        ctx.draw_text(
            &format!("{} {}", if *ok { "✓" } else { "!" }, msg),
            Rect::new(card.x + 14.0, card.y + 14.0, card.w - 28.0, 20.0),
            TextStyle::Body11Med,
            if *ok { theme::EMERALD } else { theme::CORAL },
        );
        by += 56.0;
    }

    // D. Recent History Strip (bottom section up to h - 18)
    let rem_h = (h - 14.0) - by;
    if rem_h >= 42.0 {
        ctx.draw_text(
            "TRANSFERENCIAS RECIENTES",
            Rect::new(20.0, by, w - 40.0, 14.0),
            TextStyle::Small9Reg,
            p.text_tertiary,
        );
        by += 18.0;
        let max_rows = (((h - 16.0 - by) / 36.0).floor() as usize).clamp(1, 3);
        if snap.history.is_empty() {
            let empty_r = Rect::new(16.0, by, w - 32.0, 40.0);
            ctx.fill_card(empty_r, 12.0, with_alpha(p.card_bg, 0.65), p.border);
            ctx.draw_text_center(
                "Sin transferencias en esta sesión · arrastra o elige cualquier archivo",
                empty_r,
                TextStyle::Small9Reg,
                p.text_tertiary,
            );
        } else {
            for (hi, item) in snap.history.iter().take(max_rows).enumerate() {
                let row = Rect::new(16.0, by, w - 32.0, 32.0);
                let id = format!("sh_win_hist_{hi}");
                let hov = state.hovered_id.as_deref() == Some(id.as_str());
                ctx.fill_card(row, 10.0, if hov { p.elevated_hover } else { p.card_bg }, p.border);
                let dir_col = if item.incoming { theme::EMERALD } else { p.accent_light };
                let dir_lbl = if item.incoming { "↓" } else { "↑" };
                ctx.fill_circle(row.x + 15.0, row.y + 16.0, 9.0, with_alpha(dir_col, 0.18));
                ctx.draw_text_center(dir_lbl, Rect::new(row.x + 6.0, row.y + 6.0, 18.0, 20.0), TextStyle::Small10Bold, dir_col);
                ctx.draw_text(
                    &format!("{} · {}", item.name, format_bytes_short(item.size)),
                    Rect::new(row.x + 30.0, row.y + 8.0, row.w - 138.0, 16.0),
                    TextStyle::Small10Bold,
                    p.text_primary,
                );
                ctx.draw_text_right(
                    &format!("{} · {}", item.peer_name, item.protocol.label()),
                    Rect::new(row.x + row.w - 104.0, row.y + 9.0, 94.0, 14.0),
                    TextStyle::Small9Reg,
                    p.text_tertiary,
                );
                hits.push(HitRegion {
                    id,
                    rect: row,
                    action: Action::ShareOpenFolder,
                    right_action: None,
                    tooltip: Some("Abrir carpeta de descargas AuraShare".into()),
                    slider: None,
                });
                by += 36.0;
            }
        }
    }

    ctx.reset_transform();
    if _layer.is_some() {
        ctx.pop_layer();
    }
}
