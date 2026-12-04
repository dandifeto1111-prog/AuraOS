//! AuraNotify UI — Mobile-Style Dynamic Floating Banners & Notification Center Flyout
//! - Sleek iOS / Dynamic-Island inspired obsidian frosted cards anchored at Top-Center below AuraTopBar.
//! - Dynamically sizes window surface to stacked visible cards (up to 3) so 0 transparent pixels ever block clicks!
//! - Interactive Dismiss (`×`), Click-to-Focus matching window, History Drawer (`AuraNotifyPanel`), and DND toggle.

use crate::notifications::NotifyKind;
use crate::renderer::{DrawCtx, Rect, TextStyle};
use crate::theme::{self, VectorIcon};
use crate::ui_state::{Action, AppState, HitRegion};

pub const NOTIFY_BANNER_W: f32 = 408.0;
pub const NOTIFY_CARD_H: f32 = 76.0;
pub const NOTIFY_CARD_GAP: f32 = 8.0;
pub const NOTIFY_MAX_VISIBLE: usize = 3;

pub const NOTIFY_PANEL_W: f32 = 412.0;
pub const NOTIFY_PANEL_H: f32 = 510.0;

fn kind_visual(kind: NotifyKind) -> (windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F, VectorIcon) {
    match kind {
        NotifyKind::Message => (theme::EMERALD, VectorIcon::Bell),
        NotifyKind::Media => (theme::VIOLET_LIGHT, VectorIcon::MusicNote),
        NotifyKind::Dev => (theme::BLUE, VectorIcon::Code),
        NotifyKind::Alert => (theme::CORAL, VectorIcon::Bell),
        NotifyKind::System => (theme::pal().accent_light, VectorIcon::Sparkle),
    }
}

pub fn banners_window_height(count: usize) -> i32 {
    if count == 0 {
        return 2;
    }
    let visible = count.min(NOTIFY_MAX_VISIBLE);
    let h = 8.0 + visible as f32 * NOTIFY_CARD_H + (visible.saturating_sub(1) as f32) * NOTIFY_CARD_GAP + 8.0;
    h.ceil() as i32
}

pub fn render_notify_banners(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    hits: &mut Vec<HitRegion>,
) {
    hits.clear();
    let count = state.active_banners.len().min(NOTIFY_MAX_VISIBLE);
    if count == 0 {
        return;
    }

    let p = theme::pal();
    let mut y = 4.0f32;
    let w = NOTIFY_BANNER_W - 12.0;

    for (idx, item) in state.active_banners.iter().take(count).enumerate() {
        let elapsed_ms = item.created_at.elapsed().as_secs_f32() * 1000.0;
        let remain_ms = item
            .expires_at
            .saturating_duration_since(std::time::Instant::now())
            .as_secs_f32()
            * 1000.0;

        let enter_t = (elapsed_ms / 185.0).clamp(0.0f32, 1.0f32);
        let ease = 1.0f32 - (1.0f32 - enter_t).powi(3);
        let exit_alpha = if remain_ms < 240.0f32 {
            (remain_ms / 240.0f32).clamp(0.0f32, 1.0f32)
        } else {
            1.0f32
        };
        let alpha = (ease * exit_alpha).clamp(0.0f32, 1.0f32);
        let slide_y = (1.0 - ease) * -14.0;

        let card = Rect::new(6.0, y + slide_y, w, NOTIFY_CARD_H);
        let (accent_col, icon) = kind_visual(item.accent_kind);
        let card_id = format!("notify_banner_{}", item.id);
        let hov = state.hovered_id.as_deref() == Some(card_id.as_str());

        let bg = if hov {
            theme::with_alpha(p.elevated_hover, 0.96 * alpha)
        } else {
            theme::with_alpha(p.surface, 0.94 * alpha)
        };
        let border = if idx == 0 {
            theme::with_alpha(accent_col, 0.45 * alpha)
        } else {
            theme::with_alpha(p.border_strong, 0.85 * alpha)
        };

        ctx.fill_card(card, 18.0, bg, border);

        // Top subtle iOS Dynamic-Island accent highlight bar
        ctx.fill_rrect(
            Rect::new(card.x + w * 0.5 - 22.0, card.y + 4.0, 44.0, 3.0),
            1.5,
            theme::with_alpha(accent_col, 0.55 * alpha),
        );

        // 40x40 frosted app icon badge
        let badge = Rect::new(card.x + 14.0, card.y + 18.0, 40.0, 40.0);
        ctx.fill_rrect(badge, 12.0, theme::with_alpha(accent_col, 0.20 * alpha));
        ctx.draw_vector_icon(
            icon,
            badge.x + 20.0,
            badge.y + 20.0,
            18.0,
            theme::with_alpha(accent_col, alpha),
        );

        // Header line: App Name + Time + Dismiss button
        let content_x = badge.x + badge.w + 12.0;
        let content_w = card.w - 14.0 - 40.0 - 12.0 - 38.0;
        ctx.draw_text(
            &item.app_name.to_uppercase(),
            Rect::new(content_x, card.y + 11.0, content_w - 46.0, 14.0),
            TextStyle::Small9Reg,
            theme::with_alpha(accent_col, 0.92 * alpha),
        );
        ctx.draw_text_right(
            "ahora",
            Rect::new(content_x, card.y + 11.0, content_w, 14.0),
            TextStyle::Small9Reg,
            theme::with_alpha(p.text_tertiary, alpha),
        );

        ctx.draw_text(
            &item.title,
            Rect::new(content_x, card.y + 26.0, content_w, 18.0),
            TextStyle::Body12Semi,
            theme::with_alpha(p.text_primary, alpha),
        );
        ctx.draw_text(
            &item.body,
            Rect::new(content_x, card.y + 45.0, content_w, 22.0),
            TextStyle::Body11Reg,
            theme::with_alpha(p.text_secondary, alpha),
        );

        // Dismiss pill (×)
        let close_r = Rect::new(card.x + card.w - 32.0, card.y + 24.0, 22.0, 22.0);
        let close_id = format!("notify_close_{}", item.id);
        let close_hov = state.hovered_id.as_deref() == Some(close_id.as_str());
        ctx.fill_rrect(
            close_r,
            11.0,
            if close_hov {
                theme::with_alpha(theme::CORAL, 0.35 * alpha)
            } else {
                theme::with_alpha(p.pill_subtle, 0.85 * alpha)
            },
        );
        ctx.draw_vector_icon(
            VectorIcon::Close,
            close_r.x + 11.0,
            close_r.y + 11.0,
            8.5,
            theme::with_alpha(p.text_secondary, alpha),
        );
        hits.push(HitRegion {
            id: close_id,
            rect: close_r,
            action: Action::DismissNotificationBanner(item.id),
            right_action: None,
            tooltip: Some("Descartar notificación".into()),
            slider: None,
        });

        hits.push(HitRegion {
            id: card_id,
            rect: Rect::new(card.x, card.y, card.w - 34.0, card.h),
            action: Action::ActivateNotification(item.id),
            right_action: Some(Action::DismissNotificationBanner(item.id)),
            tooltip: Some("Clic: abrir · Clic derecho: descartar".into()),
            slider: None,
        });

        y += NOTIFY_CARD_H + NOTIFY_CARD_GAP;
    }
}

pub fn render_notify_panel(
    ctx: &mut DrawCtx<'_>,
    state: &AppState,
    panel_h: f32,
    hits: &mut Vec<HitRegion>,
) -> f32 {
    hits.clear();
    let t = state.notify_panel_anim.value.clamp(0.0, 1.0);
    if t <= 0.01 {
        return 0.0;
    }

    let p = theme::pal();
    let ox = NOTIFY_PANEL_W - 60.0;
    let oy = 12.0;
    let max_r = (NOTIFY_PANEL_W * NOTIFY_PANEL_W + panel_h * panel_h).sqrt() + 24.0;
    let _layer = if t < 0.99 {
        ctx.push_circle_mask_layer(
            Rect::new(0.0, 0.0, NOTIFY_PANEL_W, panel_h),
            ox,
            oy,
            18.0 + (max_r - 18.0) * t,
            (t * 2.2).clamp(0.0, 1.0),
        )
    } else {
        None
    };
    ctx.set_transform_scale_origin(0.95 + 0.05 * t, ox, oy, 0.0, (1.0 - t) * -6.0);

    let outer = Rect::new(6.0, 6.0, NOTIFY_PANEL_W - 12.0, panel_h - 12.0);
    ctx.fill_card(outer, 22.0, p.surface, p.border_strong);

    let lx = 20.0;
    let cw = NOTIFY_PANEL_W - 40.0;
    let mut y = 18.0;

    ctx.draw_vector_icon(VectorIcon::Bell, lx + 10.0, y + 12.0, 14.0, p.accent_light);
    ctx.draw_text(
        "Centro de Notificaciones",
        Rect::new(lx + 26.0, y + 2.0, cw - 104.0, 22.0),
        TextStyle::Title14Semi,
        p.text_primary,
    );

    if !state.notify_history.is_empty() {
        let clr = Rect::new(lx + cw - 72.0, y, 72.0, 24.0);
        ctx.fill_card(clr, 9.0, theme::CORAL_BG, p.border);
        ctx.draw_text_center("Limpiar", clr, TextStyle::Small10Bold, theme::CORAL);
        hits.push(HitRegion {
            id: "np_clear".into(),
            rect: clr,
            action: Action::ClearAllNotifications,
            right_action: None,
            tooltip: None,
            slider: None,
        });
    }
    y += 32.0;

    // 3 sleek mobile-style quick toggles: No Molestar | Sonido Aura | Probar
    let bw = (cw - 12.0) / 3.0;
    let dnd_r = Rect::new(lx, y, bw, 28.0);
    let snd_r = Rect::new(lx + bw + 6.0, y, bw, 28.0);
    let tst_r = Rect::new(lx + (bw + 6.0) * 2.0, y, bw, 28.0);

    ctx.fill_card(
        dnd_r,
        10.0,
        if state.settings.aura_notify_dnd { theme::CORAL_BG } else { p.elevated },
        if state.settings.aura_notify_dnd { theme::CORAL } else { p.border },
    );
    ctx.draw_text_center(
        if state.settings.aura_notify_dnd { "No Molestar ON" } else { "No Molestar" },
        dnd_r,
        TextStyle::Small10Bold,
        if state.settings.aura_notify_dnd { theme::CORAL } else { p.text_secondary },
    );
    hits.push(HitRegion {
        id: "np_dnd".into(),
        rect: dnd_r,
        action: Action::ToggleDndMode,
        right_action: None,
        tooltip: Some("Silenciar banners y sonido temporalmente".into()),
        slider: None,
    });

    ctx.fill_card(
        snd_r,
        10.0,
        if state.settings.aura_notify_sound { p.accent_tint } else { p.elevated },
        if state.settings.aura_notify_sound { p.accent_border } else { p.border },
    );
    ctx.draw_text_center(
        if state.settings.aura_notify_sound { "Chime Aura: ON" } else { "Sonido: OFF" },
        snd_r,
        TextStyle::Small10Bold,
        if state.settings.aura_notify_sound { p.accent_light } else { p.text_secondary },
    );
    hits.push(HitRegion {
        id: "np_sound".into(),
        rect: snd_r,
        action: Action::ToggleSetting("notify_sound"),
        right_action: None,
        tooltip: Some("Activar/desactivar sonido cristalino Aura".into()),
        slider: None,
    });

    ctx.fill_card(tst_r, 10.0, p.elevated, p.border);
    ctx.draw_text_center("Probar Aviso", tst_r, TextStyle::Small10Bold, p.text_primary);
    hits.push(HitRegion {
        id: "np_test".into(),
        rect: tst_r,
        action: Action::TriggerSampleNotification,
        right_action: None,
        tooltip: Some("Probar diseño móvil y sonido AuraNotify".into()),
        slider: None,
    });
    y += 38.0;

    ctx.draw_line(lx, y, lx + cw, y, p.border, 1.0);
    y += 10.0;

    let list_top = y;
    let list_h = (panel_h - list_top - 16.0).max(80.0);
    let mut total_list_h = 0.0f32;

    if state.notify_history.is_empty() {
        let empty_y = list_top + (list_h * 0.5 - 28.0).max(16.0);
        ctx.draw_text_center(
            "Sin notificaciones recientes",
            Rect::new(lx + 12.0, empty_y, cw - 24.0, 20.0),
            TextStyle::Body12Semi,
            p.text_secondary,
        );
        ctx.draw_text_center(
            "Aquí aparecerán tus avisos de Windows y AuraOS.",
            Rect::new(lx + 8.0, empty_y + 24.0, cw - 16.0, 20.0),
            TextStyle::Body11Reg,
            p.text_tertiary,
        );
    } else {
        let row_h = 64.0f32;
        let gap = 8.0f32;
        total_list_h = state.notify_history.len() as f32 * (row_h + gap) - gap;
        let max_scroll = (total_list_h - list_h).max(0.0);
        let scroll = state.notify_panel_scroll.clamp(0.0, max_scroll);
        let has_scroll = max_scroll > 1.0;
        let item_w = cw - if has_scroll { 10.0 } else { 0.0 };

        let list_r = Rect::new(lx, list_top, cw, list_h);
        ctx.push_clip(list_r);
        for (idx, item) in state.notify_history.iter().enumerate() {
            let ry = list_top + idx as f32 * (row_h + gap) - scroll;
            if ry + row_h <= list_top || ry >= list_top + list_h {
                continue;
            }
            let row = Rect::new(lx, ry, item_w, row_h);
            let id = format!("np_item_{}", item.id);
            let hov = state.hovered_id.as_deref() == Some(id.as_str());
            let (acc, icon) = kind_visual(item.accent_kind);
            ctx.fill_card(
                row,
                13.0,
                if hov { p.elevated_hover } else { p.card_bg },
                if !item.read { theme::with_alpha(acc, 0.38) } else { p.border },
            );
            let ib = Rect::new(row.x + 10.0, row.y + 16.0, 32.0, 32.0);
            ctx.fill_rrect(ib, 10.0, theme::with_alpha(acc, 0.20));
            ctx.draw_vector_icon(icon, ib.x + 16.0, ib.y + 16.0, 14.0, acc);

            ctx.draw_text(
                &item.app_name,
                Rect::new(row.x + 50.0, row.y + 8.0, row.w - 114.0, 14.0),
                TextStyle::Small9Reg,
                acc,
            );
            ctx.draw_text_right(
                &item.time_label,
                Rect::new(row.x + row.w - 60.0, row.y + 8.0, 48.0, 14.0),
                TextStyle::Small9Reg,
                p.text_tertiary,
            );
            ctx.draw_text(
                &item.title,
                Rect::new(row.x + 50.0, row.y + 23.0, row.w - 62.0, 16.0),
                TextStyle::Body11Med,
                p.text_primary,
            );
            ctx.draw_text(
                &item.body,
                Rect::new(row.x + 50.0, row.y + 40.0, row.w - 62.0, 18.0),
                TextStyle::Small9Reg,
                p.text_secondary,
            );

            let hit_top = row.y.max(list_top);
            let hit_bot = (row.y + row.h).min(list_top + list_h);
            if hit_bot > hit_top {
                hits.push(HitRegion {
                    id,
                    rect: Rect::new(row.x, hit_top, row.w, hit_bot - hit_top),
                    action: Action::ActivateNotification(item.id),
                    right_action: None,
                    tooltip: None,
                    slider: None,
                });
            }
        }
        ctx.pop_clip();

        if has_scroll {
            let thumb_h = ((list_h / total_list_h) * list_h).clamp(28.0, list_h);
            let thumb_y = list_top + (scroll / max_scroll) * (list_h - thumb_h);
            ctx.fill_rrect(Rect::new(lx + cw - 5.0, thumb_y, 4.0, thumb_h), 2.0, p.border_strong);
        }
    }

    // Always restore D2D transform and pop clip layer on every path!
    ctx.reset_transform();
    if _layer.is_some() {
        ctx.pop_layer();
    }
    total_list_h
}
