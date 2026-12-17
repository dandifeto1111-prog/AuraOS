//! Origin-aware, interruptible Right-Click Floating Popover for Wi-Fi & Bluetooth
//! Works identically across both Classic AuraOS (TopBar / Control Center) and Bloom (Notch Command Center).
//! Follows Apple Fluid Interfaces & Emil Kowalski design engineering:
//! - Velocity-preserving spring reveal from exact right-click trigger origin (never scale(0))
//! - Single container entrance (zero per-row stagger), instant pointer-down feedback, non-blocking close
//! - Full reduced-motion support when `state.settings.performance_mode` is enabled

use crate::bloom_theme;
use crate::radios::{BtDeviceKind, BluetoothDeviceInfoItem, NetKind};
use crate::renderer::{DrawCtx, Rect, TextStyle};
use crate::theme::{self, VectorIcon};
use crate::ui_state::{Action, AppState, HitRegion, RadioPopoverKind};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

pub const RADIO_POPOVER_W: f32 = 348.0;
pub const RADIO_POPOVER_MIN_H: f32 = 258.0;
pub const RADIO_POPOVER_MAX_H: f32 = 442.0;

struct PopoverColors {
    surface: D2D1_COLOR_F,
    card_bg: D2D1_COLOR_F,
    elevated: D2D1_COLOR_F,
    elevated_hover: D2D1_COLOR_F,
    pill_bg: D2D1_COLOR_F,
    border: D2D1_COLOR_F,
    border_strong: D2D1_COLOR_F,
    accent: D2D1_COLOR_F,
    accent_tint: D2D1_COLOR_F,
    accent_border: D2D1_COLOR_F,
    text_primary: D2D1_COLOR_F,
    text_secondary: D2D1_COLOR_F,
    text_tertiary: D2D1_COLOR_F,
}

fn popover_colors(state: &AppState) -> PopoverColors {
    if state.settings.is_bloom_mode() {
        let bp = bloom_theme::resolve(&state.settings);
        PopoverColors {
            surface: bp.bg_expanded,
            card_bg: bp.group_bg,
            elevated: bp.pill_bg,
            elevated_hover: bp.pill_hover,
            pill_bg: bp.pill_bg,
            border: bp.border,
            border_strong: bp.border,
            accent: bp.accent,
            accent_tint: bp.accent_soft,
            accent_border: theme::with_alpha(bp.accent, 0.55),
            text_primary: bp.text,
            text_secondary: bp.text,
            text_tertiary: bp.text_muted,
        }
    } else {
        let p = theme::pal();
        PopoverColors {
            surface: p.surface,
            card_bg: p.card_bg,
            elevated: p.elevated,
            elevated_hover: p.elevated_hover,
            pill_bg: p.pill_subtle,
            border: p.border,
            border_strong: p.border_strong,
            accent: p.accent,
            accent_tint: p.accent_tint,
            accent_border: p.accent_border,
            text_primary: p.text_primary,
            text_secondary: p.text_secondary,
            text_tertiary: p.text_tertiary,
        }
    }
}

pub fn bt_kind_icon(kind: BtDeviceKind) -> VectorIcon {
    match kind {
        BtDeviceKind::Audio => VectorIcon::Volume,
        BtDeviceKind::Keyboard | BtDeviceKind::Mouse => VectorIcon::Keyboard,
        BtDeviceKind::Gamepad => VectorIcon::Gamepad,
        _ => VectorIcon::Bluetooth,
    }
}

pub fn compute_popover_height(state: &AppState) -> f32 {
    let has_toast = state
        .cc_status_toast
        .as_ref()
        .is_some_and(|(_, _, at)| at.elapsed().as_secs_f32() < 4.0);
    let toast_h = if has_toast { 30.0 } else { 0.0 };
    let list_h = match state.radio_popover_kind {
        RadioPopoverKind::Wifi => {
            if !state.radios.wifi_on || state.cc_wifi_networks.is_empty() {
                86.0
            } else {
                let conn_count = state.cc_wifi_networks.iter().filter(|n| n.connected).count();
                let avail_count = state.cc_wifi_networks.len().saturating_sub(conn_count).min(6);
                let mut h = 0.0f32;
                if conn_count > 0 {
                    h += 54.0;
                }
                if avail_count > 0 {
                    h += 22.0 + avail_count as f32 * 43.0;
                }
                h.max(86.0)
            }
        }
        RadioPopoverKind::Bluetooth => {
            if !state.radios.bt_on || state.bt_devices.is_empty() {
                86.0
            } else {
                let conn_count = state.bt_devices.iter().filter(|d| d.connected).count();
                let avail_count = state.bt_devices.len().saturating_sub(conn_count).min(6);
                let mut h = 0.0f32;
                if conn_count > 0 {
                    h += 22.0 + (conn_count.min(3) as f32) * 43.0;
                }
                if avail_count > 0 {
                    h += 22.0 + avail_count as f32 * 43.0;
                }
                h.max(86.0)
            }
        }
    };
    (152.0 + toast_h + list_h).clamp(RADIO_POPOVER_MIN_H, RADIO_POPOVER_MAX_H)
}

fn mix_press(base: D2D1_COLOR_F, pressed: bool) -> D2D1_COLOR_F {
    if !pressed {
        return base;
    }
    D2D1_COLOR_F {
        r: (base.r * 0.84).clamp(0.0, 1.0),
        g: (base.g * 0.84).clamp(0.0, 1.0),
        b: (base.b * 0.84).clamp(0.0, 1.0),
        a: base.a,
    }
}

/// Renders the floating Wi-Fi & Bluetooth popover. Returns total logical list content height.
pub fn render_radio_popover(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    win_h: f32,
    hits: &mut Vec<HitRegion>,
) -> f32 {
    hits.clear();
    let t = state.radio_popover_anim.value.clamp(0.0, 1.0);
    if t <= 0.01 {
        return 0.0;
    }

    let c = popover_colors(state);
    let interactive = state.radio_popover_open;
    let w = RADIO_POPOVER_W;
    let h = win_h.max(RADIO_POPOVER_MIN_H);
    let full = Rect::new(0.0, 0.0, w, h);
    let alpha = (t * 1.75).clamp(0.0, 1.0);

    let _op_layer = if alpha < 0.99 {
        ctx.push_opacity_layer(full, alpha)
    } else {
        None
    };

    if !state.settings.performance_mode && t < 0.999 {
        let scale = 0.94 + 0.06 * t;
        let dy = (1.0 - t) * -5.0;
        let ox = state.radio_popover_origin_x.clamp(16.0, w - 16.0);
        let oy = state.radio_popover_origin_y.clamp(12.0, h - 12.0);
        ctx.set_transform_scale_origin(scale, ox, oy, 0.0, dy);
    }

    // Main floating glass-obsidian card
    let card = Rect::new(6.0, 6.0, w - 12.0, h - 12.0);
    ctx.fill_card(card, 18.0, c.surface, c.border_strong);

    let lx = 16.0;
    let cw = w - 32.0;
    let mut y = 15.0;

    // 1. Top Segmented Switcher ([ Wi-Fi ] [ Bluetooth ]) + Refresh/Scan + Close
    let seg_r = Rect::new(lx, y, 206.0, 28.0);
    ctx.fill_card(seg_r, 10.0, c.card_bg, c.border);

    let tab_pos = state.radio_popover_tab_x.value.clamp(0.0, 1.0);
    let ind_w = 99.0;
    let ind_x = seg_r.x + 3.0 + tab_pos * (seg_r.w - 6.0 - ind_w);
    ctx.fill_rrect(Rect::new(ind_x, seg_r.y + 3.0, ind_w, 22.0), 8.0, c.accent);

    let wifi_tab_r = Rect::new(seg_r.x + 3.0, seg_r.y + 3.0, ind_w, 22.0);
    let bt_tab_r = Rect::new(seg_r.x + seg_r.w - 3.0 - ind_w, seg_r.y + 3.0, ind_w, 22.0);
    let is_wifi = state.radio_popover_kind == RadioPopoverKind::Wifi;

    ctx.draw_vector_icon(
        VectorIcon::Wifi,
        wifi_tab_r.x + 20.0,
        wifi_tab_r.y + 11.0,
        11.0,
        if is_wifi { theme::CRISP_WHITE } else { c.text_tertiary },
    );
    ctx.draw_text(
        "Wi-Fi",
        Rect::new(wifi_tab_r.x + 31.0, wifi_tab_r.y, 58.0, 22.0),
        TextStyle::Small10Bold,
        if is_wifi { theme::CRISP_WHITE } else { c.text_secondary },
    );

    ctx.draw_vector_icon(
        VectorIcon::Bluetooth,
        bt_tab_r.x + 15.0,
        bt_tab_r.y + 11.0,
        11.0,
        if !is_wifi { theme::CRISP_WHITE } else { c.text_tertiary },
    );
    ctx.draw_text(
        "Bluetooth",
        Rect::new(bt_tab_r.x + 26.0, bt_tab_r.y, 68.0, 22.0),
        TextStyle::Small10Bold,
        if !is_wifi { theme::CRISP_WHITE } else { c.text_secondary },
    );

    let scanning = if is_wifi { state.cc_wifi_scanning } else { state.bt_scanning };
    let scan_r = Rect::new(lx + cw - 58.0, y + 1.0, 26.0, 26.0);
    let scan_hov = state.hovered_id.as_deref() == Some("rp_scan");
    let scan_press = state.pressed_id.as_deref() == Some("rp_scan");
    let scan_bg = if scanning {
        c.accent_tint
    } else if scan_hov {
        c.elevated_hover
    } else {
        c.pill_bg
    };
    ctx.fill_card(scan_r, 9.0, mix_press(scan_bg, scan_press), if scanning { c.accent_border } else { c.border });
    if scanning {
        let pulse = 0.55 + 0.45 * (state.radio_popover_spin_phase * std::f32::consts::TAU).sin().abs();
        ctx.draw_vector_icon(
            VectorIcon::Refresh,
            scan_r.x + 13.0,
            scan_r.y + 13.0,
            11.5,
            theme::with_alpha(c.accent, pulse),
        );
    } else {
        ctx.draw_vector_icon(VectorIcon::Refresh, scan_r.x + 13.0, scan_r.y + 13.0, 11.5, c.text_secondary);
    }

    let close_r = Rect::new(lx + cw - 26.0, y + 1.0, 26.0, 26.0);
    let close_hov = state.hovered_id.as_deref() == Some("rp_close");
    let close_press = state.pressed_id.as_deref() == Some("rp_close");
    ctx.fill_card(
        close_r,
        9.0,
        mix_press(if close_hov { theme::CORAL_BG } else { c.pill_bg }, close_press),
        c.border,
    );
    ctx.draw_vector_icon(
        VectorIcon::Close,
        close_r.x + 13.0,
        close_r.y + 13.0,
        10.0,
        if close_hov { theme::CORAL } else { c.text_tertiary },
    );

    if interactive {
        hits.push(HitRegion {
            id: "rp_tab_wifi".into(),
            rect: wifi_tab_r,
            action: Action::SwitchRadioPopoverTab(RadioPopoverKind::Wifi),
            right_action: None,
            tooltip: None,
            slider: None,
        });
        hits.push(HitRegion {
            id: "rp_tab_bt".into(),
            rect: bt_tab_r,
            action: Action::SwitchRadioPopoverTab(RadioPopoverKind::Bluetooth),
            right_action: None,
            tooltip: None,
            slider: None,
        });
        hits.push(HitRegion {
            id: "rp_scan".into(),
            rect: scan_r,
            action: if is_wifi {
                Action::ScanWifiNetworks
            } else {
                Action::ScanBluetoothDevices(true)
            },
            right_action: None,
            tooltip: Some(if is_wifi {
                "Buscar redes Wi-Fi".into()
            } else {
                "Buscar dispositivos Bluetooth".into()
            }),
            slider: None,
        });
        hits.push(HitRegion {
            id: "rp_close".into(),
            rect: close_r,
            action: Action::CloseRadioPopover,
            right_action: None,
            tooltip: Some("Cerrar".into()),
            slider: None,
        });
    }
    y += 36.0;

    // 2. Radio Header Row + Native Apple Toggle Switch
    let radio_on = if is_wifi { state.radios.wifi_on } else { state.radios.bt_on };
    let hdr_card = Rect::new(lx, y, cw, 48.0);
    let hdr_accent = if is_wifi { c.accent } else { theme::BLUE };
    ctx.fill_card(
        hdr_card,
        13.0,
        c.card_bg,
        if radio_on { theme::with_alpha(hdr_accent, 0.45) } else { c.border },
    );

    let ic_box = Rect::new(hdr_card.x + 10.0, hdr_card.y + 9.0, 30.0, 30.0);
    ctx.fill_rrect(ic_box, 10.0, if radio_on { hdr_accent } else { c.elevated });
    ctx.draw_vector_icon(
        if is_wifi { VectorIcon::Wifi } else { VectorIcon::Bluetooth },
        ic_box.x + 15.0,
        ic_box.y + 15.0,
        14.0,
        if radio_on { theme::CRISP_WHITE } else { c.text_tertiary },
    );

    let bt_conn_cnt = state.bt_devices.iter().filter(|d| d.connected).count();
    let hdr_title = if is_wifi { "Wi-Fi" } else { "Bluetooth" };
    let hdr_sub = if is_wifi {
        if !state.radios.wifi_available {
            "Sin adaptador Wi-Fi · Ethernet".to_string()
        } else if !state.radios.wifi_on {
            "Desactivado".to_string()
        } else if !state.radios.wifi_ssid.is_empty() {
            let band = state
                .cc_wifi_networks
                .iter()
                .find(|n| n.connected)
                .map(|n| n.band.as_str())
                .unwrap_or("");
            if band.is_empty() {
                format!("{} · {}%", state.radios.wifi_ssid, state.radios.wifi_signal_pct)
            } else {
                format!("{} · {}% · {}", state.radios.wifi_ssid, state.radios.wifi_signal_pct, band)
            }
        } else if state.radios.net_kind == NetKind::Ethernet {
            format!("Ethernet conectado · {} redes visibles", state.cc_wifi_networks.len())
        } else if scanning {
            "Buscando redes cercanas...".to_string()
        } else {
            format!("Activado · {} redes visibles", state.cc_wifi_networks.len())
        }
    } else if !state.radios.bt_available {
        "Adaptador Bluetooth no disponible".to_string()
    } else if !state.radios.bt_on {
        "Desactivado".to_string()
    } else if bt_conn_cnt > 0 {
        format!("Activado · {} conectado(s)", bt_conn_cnt)
    } else if scanning {
        "Buscando dispositivos...".to_string()
    } else if !state.bt_devices.is_empty() {
        format!("Activado · {} dispositivo(s)", state.bt_devices.len())
    } else {
        "Activado · Sin dispositivos conectados".to_string()
    };

    ctx.draw_text(
        hdr_title,
        Rect::new(hdr_card.x + 48.0, hdr_card.y + 6.0, cw - 112.0, 18.0),
        TextStyle::Body12Semi,
        c.text_primary,
    );
    ctx.draw_text(
        &hdr_sub,
        Rect::new(hdr_card.x + 48.0, hdr_card.y + 24.0, cw - 112.0, 16.0),
        TextStyle::Small9Reg,
        c.text_tertiary,
    );

    // Tactile Apple Switch
    let sw_r = Rect::new(hdr_card.x + hdr_card.w - 52.0, hdr_card.y + 12.0, 42.0, 24.0);
    let sw_hov = state.hovered_id.as_deref() == Some("rp_radio_toggle");
    let sw_press = state.pressed_id.as_deref() == Some("rp_radio_toggle");
    let sw_bg = if radio_on {
        theme::EMERALD
    } else if sw_hov {
        c.elevated_hover
    } else {
        c.elevated
    };
    ctx.fill_rrect(sw_r, 12.0, mix_press(sw_bg, sw_press));
    let knob_x = if radio_on { sw_r.x + sw_r.w - 12.0 } else { sw_r.x + 12.0 };
    ctx.fill_circle(knob_x, sw_r.y + 12.0, 8.5, theme::CRISP_WHITE);

    if interactive {
        hits.push(HitRegion {
            id: "rp_radio_toggle".into(),
            rect: sw_r.inset(-4.0, -4.0),
            action: if is_wifi {
                Action::ToggleWifiRadio
            } else {
                Action::ToggleBluetoothRadio
            },
            right_action: None,
            tooltip: Some(if is_wifi {
                "Activar / desactivar Wi-Fi".into()
            } else {
                "Activar / desactivar Bluetooth".into()
            }),
            slider: None,
        });
    }
    y += 56.0;

    // 3. Inline status feedback toast
    if let Some((ref msg, ok, at)) = state.cc_status_toast {
        if at.elapsed().as_secs_f32() < 4.0 {
            let tr = Rect::new(lx, y, cw, 24.0);
            ctx.fill_card(tr, 8.0, c.card_bg, if ok { theme::EMERALD } else { theme::CORAL });
            ctx.draw_text(
                msg,
                Rect::new(tr.x + 10.0, tr.y, tr.w - 20.0, 24.0),
                TextStyle::Small9Reg,
                if ok { theme::EMERALD } else { theme::CORAL },
            );
            y += 30.0;
        }
    }

    // 4. Scrollable Device / Network List (single container entrance, zero per-row stagger)
    let footer_h = 34.0;
    let list_top = y;
    let list_bottom = h - 14.0 - footer_h;
    let list_view_h = (list_bottom - list_top).max(60.0);
    let list_clip = Rect::new(lx - 2.0, list_top, cw + 4.0, list_view_h);
    ctx.push_clip(list_clip);

    let scroll = state.radio_popover_scroll.max(0.0);
    let mut dy = list_top - scroll;
    let start_dy = dy;

    if is_wifi {
        dy = render_wifi_list(ctx, state, &c, lx, cw, dy, interactive, hits);
    } else {
        dy = render_bt_list(ctx, state, &c, lx, cw, dy, interactive, hits);
    }

    let content_h = (dy - start_dy).max(0.0);
    ctx.pop_clip();

    // 5. Footer Strip
    let fy = h - 12.0 - footer_h + 4.0;
    ctx.draw_line(lx, fy - 4.0, lx + cw, fy - 4.0, c.border, 1.0);

    let foot_btn = Rect::new(lx, fy, cw - 78.0, 26.0);
    let f_hov = state.hovered_id.as_deref() == Some("rp_footer_cfg");
    let f_press = state.pressed_id.as_deref() == Some("rp_footer_cfg");
    ctx.fill_rrect(
        foot_btn,
        8.0,
        mix_press(if f_hov { c.elevated_hover } else { c.pill_bg }, f_press),
    );
    ctx.draw_vector_icon(VectorIcon::Settings, foot_btn.x + 13.0, foot_btn.y + 13.0, 11.0, c.accent);
    ctx.draw_text(
        if is_wifi { "Ajustes de Red" } else { "Emparejar en Windows" },
        Rect::new(foot_btn.x + 26.0, foot_btn.y, foot_btn.w - 30.0, 26.0),
        TextStyle::Small10Bold,
        c.text_secondary,
    );

    let count_lbl = if is_wifi {
        format!("{} redes", state.cc_wifi_networks.len())
    } else {
        format!("{} disp.", state.bt_devices.len())
    };
    ctx.draw_text_right(
        &count_lbl,
        Rect::new(lx + cw - 74.0, fy, 74.0, 26.0),
        TextStyle::Small9Reg,
        c.text_tertiary,
    );

    if interactive {
        hits.push(HitRegion {
            id: "rp_footer_cfg".into(),
            rect: foot_btn,
            action: if is_wifi {
                Action::LaunchAuraSettings(Some("network".into()))
            } else {
                Action::OpenWindowsBluetoothSettings
            },
            right_action: None,
            tooltip: Some(if is_wifi {
                "Abrir Red y Wi-Fi en Configuración de AuraOS".into()
            } else {
                "Abrir Configuración de Bluetooth de Windows".into()
            }),
            slider: None,
        });
    }

    if !state.settings.performance_mode && t < 0.999 {
        ctx.reset_transform();
    }
    if _op_layer.is_some() {
        ctx.pop_layer();
    }

    content_h
}

fn render_wifi_list(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    c: &PopoverColors,
    lx: f32,
    cw: f32,
    mut dy: f32,
    interactive: bool,
    hits: &mut Vec<HitRegion>,
) -> f32 {
    if !state.radios.wifi_available {
        return render_empty_state(
            ctx,
            c,
            lx,
            cw,
            dy,
            "Sin adaptador Wi-Fi detectado",
            if state.radios.ethernet_up {
                "Conectado actualmente por Ethernet."
            } else {
                "Conecta un adaptador Wi-Fi para ver redes cercanas."
            },
            None,
            interactive,
            hits,
        );
    }
    if !state.radios.wifi_on {
        return render_empty_state(
            ctx,
            c,
            lx,
            cw,
            dy,
            "Wi-Fi desactivado",
            "Enciende Wi-Fi para ver y conectarte a redes cercanas.",
            Some(("rp_turn_wifi", "Encender Wi-Fi", Action::ToggleWifiRadio)),
            interactive,
            hits,
        );
    }
    if state.cc_wifi_networks.is_empty() {
        return render_empty_state(
            ctx,
            c,
            lx,
            cw,
            dy,
            if state.cc_wifi_scanning {
                "Escaneando redes Wi-Fi..."
            } else {
                "No se encontraron redes cercanas"
            },
            "Pulsa actualizar para buscar redes disponibles.",
            if state.cc_wifi_scanning {
                None
            } else {
                Some(("rp_rescan_wifi", "Buscar redes", Action::ScanWifiNetworks))
            },
            interactive,
            hits,
        );
    }

    if let Some(conn) = state.cc_wifi_networks.iter().find(|n| n.connected) {
        let cr = Rect::new(lx, dy, cw, 46.0);
        let hov = state.hovered_id.as_deref() == Some("rp_wifi_conn");
        let press = state.pressed_id.as_deref() == Some("rp_wifi_conn");
        let bg = if hov {
            theme::rgba(34, 197, 94, 0.22)
        } else {
            theme::rgba(34, 197, 94, 0.14)
        };
        ctx.fill_card(cr, 12.0, mix_press(bg, press), theme::with_alpha(theme::EMERALD, 0.55));
        ctx.draw_wifi_signal(
            cr.x + 17.0,
            cr.y + 23.0,
            13.5,
            conn.bars.max(1),
            theme::EMERALD,
            theme::rgba(255, 255, 255, 0.22),
        );
        ctx.draw_text(
            &conn.ssid,
            Rect::new(cr.x + 34.0, cr.y + 6.0, cr.w - 118.0, 17.0),
            TextStyle::Body11Med,
            c.text_primary,
        );
        let sub = if conn.band.is_empty() {
            format!("Conectada · {}%", conn.signal_pct)
        } else {
            format!("Conectada · {}% · {}", conn.signal_pct, conn.band)
        };
        ctx.draw_text(
            &sub,
            Rect::new(cr.x + 34.0, cr.y + 23.0, cr.w - 118.0, 14.0),
            TextStyle::Small9Reg,
            theme::EMERALD,
        );

        let btn = Rect::new(cr.x + cr.w - 82.0, cr.y + 11.0, 74.0, 24.0);
        ctx.fill_rrect(btn, 8.0, c.card_bg);
        ctx.draw_text_center("Desconectar", btn, TextStyle::Small9Reg, theme::CORAL);

        if interactive {
            hits.push(HitRegion {
                id: "rp_wifi_conn".into(),
                rect: cr,
                action: Action::DisconnectWifi,
                right_action: None,
                tooltip: Some(format!("Desconectar de {}", conn.ssid)),
                slider: None,
            });
        }
        dy += 54.0;
    }

    let avail: Vec<_> = state
        .cc_wifi_networks
        .iter()
        .filter(|n| !n.connected)
        .take(12)
        .collect();
    if !avail.is_empty() {
        ctx.draw_text(
            &format!("REDES DISPONIBLES ({})", avail.len()),
            Rect::new(lx + 2.0, dy + 2.0, cw - 4.0, 15.0),
            TextStyle::Small9Reg,
            c.text_tertiary,
        );
        dy += 21.0;

        for (i, net) in avail.iter().enumerate() {
            let nr = Rect::new(lx, dy, cw, 38.0);
            let id = format!("rp_wifi_row_{}", i);
            let hov = state.hovered_id.as_deref() == Some(id.as_str());
            let press = state.pressed_id.as_deref() == Some(id.as_str());
            let bg = if hov { c.elevated_hover } else { c.card_bg };
            ctx.fill_card(nr, 11.0, mix_press(bg, press), c.border);

            ctx.draw_wifi_signal(
                nr.x + 17.0,
                nr.y + 19.0,
                12.5,
                net.bars.max(1),
                if net.saved { c.accent } else { c.text_secondary },
                theme::rgba(255, 255, 255, 0.18),
            );
            ctx.draw_text(
                &net.ssid,
                Rect::new(nr.x + 34.0, nr.y + 4.0, nr.w - 118.0, 16.0),
                TextStyle::Body11Med,
                c.text_primary,
            );
            let mut meta_parts = vec![format!("{}%", net.signal_pct)];
            if !net.band.is_empty() {
                meta_parts.push(net.band.clone());
            }
            if net.saved {
                meta_parts.push("Guardada".into());
            } else if net.secured {
                meta_parts.push("Segura".into());
            } else {
                meta_parts.push("Abierta".into());
            }
            ctx.draw_text(
                &meta_parts.join(" · "),
                Rect::new(nr.x + 34.0, nr.y + 20.0, nr.w - 118.0, 13.0),
                TextStyle::Small9Reg,
                c.text_tertiary,
            );

            if net.secured {
                ctx.draw_vector_icon(VectorIcon::Lock, nr.x + nr.w - 84.0, nr.y + 19.0, 9.5, c.text_tertiary);
            }
            let act_lbl = if net.saved || !net.secured { "Conectar" } else { "Ajustes" };
            let pill = Rect::new(nr.x + nr.w - 72.0, nr.y + 8.0, 64.0, 22.0);
            ctx.fill_rrect(pill, 7.0, if hov { c.accent } else { c.pill_bg });
            ctx.draw_text_center(
                act_lbl,
                pill,
                TextStyle::Small9Reg,
                if hov { theme::CRISP_WHITE } else { c.accent },
            );

            if interactive {
                let act = if net.saved || !net.secured {
                    Action::ConnectWifi(net.ssid.clone())
                } else {
                    Action::LaunchAuraSettings(Some("network".into()))
                };
                hits.push(HitRegion {
                    id,
                    rect: nr,
                    action: act,
                    right_action: None,
                    tooltip: Some(if net.saved || !net.secured {
                        format!("Conectar a {}", net.ssid)
                    } else {
                        format!("Configurar clave para {}", net.ssid)
                    }),
                    slider: None,
                });
            }
            dy += 43.0;
        }
    }

    dy
}

fn render_bt_list(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    c: &PopoverColors,
    lx: f32,
    cw: f32,
    mut dy: f32,
    interactive: bool,
    hits: &mut Vec<HitRegion>,
) -> f32 {
    if !state.radios.bt_available {
        return render_empty_state(
            ctx,
            c,
            lx,
            cw,
            dy,
            "Bluetooth no disponible",
            "No se detectó radio Bluetooth en este equipo.",
            None,
            interactive,
            hits,
        );
    }
    if !state.radios.bt_on {
        return render_empty_state(
            ctx,
            c,
            lx,
            cw,
            dy,
            "Bluetooth desactivado",
            "Enciende Bluetooth para ver dispositivos emparejados y cercanos.",
            Some(("rp_turn_bt", "Encender Bluetooth", Action::ToggleBluetoothRadio)),
            interactive,
            hits,
        );
    }
    if state.bt_devices.is_empty() {
        return render_empty_state(
            ctx,
            c,
            lx,
            cw,
            dy,
            if state.bt_scanning {
                "Buscando dispositivos Bluetooth..."
            } else {
                "Sin dispositivos Bluetooth visibles"
            },
            "Pulsa buscar o abre Configuración de Bluetooth de Windows para emparejar.",
            if state.bt_scanning {
                None
            } else {
                Some(("rp_rescan_bt", "Buscar dispositivos", Action::ScanBluetoothDevices(true)))
            },
            interactive,
            hits,
        );
    }

    let connected: Vec<&BluetoothDeviceInfoItem> = state.bt_devices.iter().filter(|d| d.connected).collect();
    let others: Vec<&BluetoothDeviceInfoItem> = state.bt_devices.iter().filter(|d| !d.connected).collect();

    if !connected.is_empty() {
        ctx.draw_text(
            &format!("CONECTADOS ({})", connected.len()),
            Rect::new(lx + 2.0, dy + 2.0, cw - 4.0, 15.0),
            TextStyle::Small9Reg,
            theme::EMERALD,
        );
        dy += 21.0;

        for (i, dev) in connected.iter().take(6).enumerate() {
            dy = render_bt_row(ctx, state, c, lx, cw, dy, dev, format!("rp_bt_c_{}", i), interactive, hits);
        }
    }

    if !others.is_empty() {
        ctx.draw_text(
            &format!("DISPONIBLES ({})", others.len()),
            Rect::new(lx + 2.0, dy + 2.0, cw - 4.0, 15.0),
            TextStyle::Small9Reg,
            c.text_tertiary,
        );
        dy += 21.0;

        for (i, dev) in others.iter().take(12).enumerate() {
            dy = render_bt_row(ctx, state, c, lx, cw, dy, dev, format!("rp_bt_a_{}", i), interactive, hits);
        }
    }

    dy
}

#[allow(clippy::too_many_arguments)]
fn render_bt_row(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    c: &PopoverColors,
    lx: f32,
    cw: f32,
    dy: f32,
    dev: &BluetoothDeviceInfoItem,
    id: String,
    interactive: bool,
    hits: &mut Vec<HitRegion>,
) -> f32 {
    let dr = Rect::new(lx, dy, cw, 38.0);
    let hov = state.hovered_id.as_deref() == Some(id.as_str());
    let press = state.pressed_id.as_deref() == Some(id.as_str());
    let bg = if dev.connected {
        if hov { theme::rgba(59, 130, 246, 0.24) } else { theme::rgba(59, 130, 246, 0.14) }
    } else if hov {
        c.elevated_hover
    } else {
        c.card_bg
    };
    let border = if dev.connected {
        theme::with_alpha(theme::BLUE, 0.55)
    } else {
        c.border
    };
    ctx.fill_card(dr, 11.0, mix_press(bg, press), border);

    let ic_bg = if dev.connected { theme::BLUE } else { c.elevated };
    let ic_box = Rect::new(dr.x + 8.0, dr.y + 7.0, 24.0, 24.0);
    ctx.fill_rrect(ic_box, 8.0, ic_bg);
    ctx.draw_vector_icon(
        bt_kind_icon(dev.kind),
        ic_box.x + 12.0,
        ic_box.y + 12.0,
        12.0,
        if dev.connected { theme::CRISP_WHITE } else { c.text_secondary },
    );

    ctx.draw_text(
        &dev.name,
        Rect::new(dr.x + 38.0, dr.y + 4.0, dr.w - 122.0, 16.0),
        TextStyle::Body11Med,
        c.text_primary,
    );
    let sub = if dev.connected {
        format!("{} · Conectado", dev.kind.label_es())
    } else if dev.paired {
        format!("{} · Emparejado", dev.kind.label_es())
    } else if let Some(sig) = dev.signal_pct {
        format!("{} · Cercano · {}%", dev.kind.label_es(), sig)
    } else {
        format!("{} · Disponible", dev.kind.label_es())
    };
    ctx.draw_text(
        &sub,
        Rect::new(dr.x + 38.0, dr.y + 20.0, dr.w - 122.0, 13.0),
        TextStyle::Small9Reg,
        if dev.connected { theme::BLUE } else { c.text_tertiary },
    );

    let pill_w = 74.0;
    let pill = Rect::new(dr.x + dr.w - pill_w - 8.0, dr.y + 8.0, pill_w, 22.0);
    let (pill_lbl, pill_bg, pill_fg) = if dev.connected {
        ("Desconectar", c.card_bg, theme::CORAL)
    } else if dev.paired {
        ("Conectar", if hov { theme::BLUE } else { c.pill_bg }, if hov { theme::CRISP_WHITE } else { theme::BLUE })
    } else {
        ("Emparejar", if hov { c.accent } else { c.pill_bg }, if hov { theme::CRISP_WHITE } else { c.text_secondary })
    };
    ctx.fill_rrect(pill, 7.0, pill_bg);
    ctx.draw_text_center(pill_lbl, pill, TextStyle::Small9Reg, pill_fg);

    if interactive {
        let act = if dev.paired || dev.connected {
            Action::ToggleBluetoothDevice {
                address: dev.address,
                connected: dev.connected,
                name: dev.name.clone(),
            }
        } else {
            Action::OpenWindowsBluetoothSettings
        };
        hits.push(HitRegion {
            id,
            rect: dr,
            action: act,
            right_action: None,
            tooltip: Some(if dev.connected {
                format!("Desconectar {}", dev.name)
            } else if dev.paired {
                format!("Conectar a {}", dev.name)
            } else {
                format!("Emparejar {} en Ajustes Bluetooth", dev.name)
            }),
            slider: None,
        });
    }
    dy + 43.0
}

#[allow(clippy::too_many_arguments)]
fn render_empty_state(
    ctx: &mut DrawCtx<'_>,
    c: &PopoverColors,
    lx: f32,
    cw: f32,
    dy: f32,
    title: &str,
    sub: &str,
    cta: Option<(&'static str, &'static str, Action)>,
    interactive: bool,
    hits: &mut Vec<HitRegion>,
) -> f32 {
    let h = if cta.is_some() { 84.0 } else { 58.0 };
    let r = Rect::new(lx, dy + 2.0, cw, h);
    ctx.fill_card(r, 12.0, c.card_bg, c.border);
    ctx.draw_text_center(title, Rect::new(r.x + 12.0, r.y + 8.0, r.w - 24.0, 18.0), TextStyle::Body11Med, c.text_primary);
    ctx.draw_text_center(sub, Rect::new(r.x + 12.0, r.y + 26.0, r.w - 24.0, 18.0), TextStyle::Small9Reg, c.text_tertiary);
    if let Some((id, lbl, act)) = cta {
        let br = Rect::new(r.x + (r.w - 156.0) * 0.5, r.y + 49.0, 156.0, 26.0);
        ctx.fill_rrect(br, 8.0, c.accent);
        ctx.draw_text_center(lbl, br, TextStyle::Small10Bold, theme::CRISP_WHITE);
        if interactive {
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
    dy + h + 8.0
}
