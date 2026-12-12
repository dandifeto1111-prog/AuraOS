//! Spotify AI DJ (formerly "DJ X" / "DJ Livi") support and UI for AuraSpotify.
//! - Uses canonical Spotify DJ playlist URI `spotify:playlist:37i9dQZF1EYkqdzj48dyYq`.
//! - Plays via built-in `librespot` (patched with `librespot#1797` lexicon session paging & TTS narration),
//!   bypassing Soloist's WS API where Spotify DJ is not supported.

use egui::{CornerRadius, Frame, Margin, Stroke, Vec2, vec2};

use crate::app::App;
use crate::model::Action;
use crate::theme::{self, Icon, Palette};

pub const DJ_PLAYLIST_ID: &str = "37i9dQZF1EYkqdzj48dyYq";
pub const DJ_PLAYLIST_URI: &str = "spotify:playlist:37i9dQZF1EYkqdzj48dyYq";

#[inline]
pub fn is_dj_id(id: &str) -> bool {
    id.trim().eq_ignore_ascii_case(DJ_PLAYLIST_ID)
}

#[inline]
pub fn is_dj_uri(uri: &str) -> bool {
    let trimmed = uri.trim();
    trimmed.eq_ignore_ascii_case(DJ_PLAYLIST_URI)
        || trimmed
            .strip_prefix("spotify:playlist:")
            .is_some_and(is_dj_id)
}

pub fn play_dj_action() -> Action {
    Action::PlayContext {
        uri: DJ_PLAYLIST_URI.to_owned(),
        offset_uri: None,
        offset_index: None,
    }
}

pub fn draw_dj_page(app: &mut App, ui: &mut egui::Ui) {
    let palette: Palette = app.palette;
    let now = app.now_playing();
    let playing_dj = app.playing_context_uri().as_deref().is_some_and(is_dj_uri);
    let is_playing = playing_dj && app.believed_playing();

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(28.0);
            Frame::new()
                .fill(palette.surface)
                .stroke(Stroke::new(1.0, palette.outline))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(Margin::symmetric(28, 24))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (badge_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(84.0), egui::Sense::hover());
                        ui.painter().circle_filled(
                            badge_rect.center(),
                            42.0,
                            palette.accent.gamma_multiply(0.18),
                        );
                        ui.painter().circle_stroke(
                            badge_rect.center(),
                            41.0,
                            Stroke::new(2.0, palette.accent),
                        );
                        Icon::Sparkles
                            .image(palette.accent, 38.0)
                            .paint_at(ui, badge_rect.shrink(23.0));

                        ui.add_space(18.0);
                        ui.vertical(|ui| {
                            theme::text(
                                ui,
                                "SESION PERSONALIZADA DE SPOTIFY AI",
                                theme::semibold(11.0),
                                palette.accent,
                            );
                            ui.add_space(4.0);
                            theme::text(ui, "DJ AI / DJ Livi", theme::bold(28.0), palette.text);
                            ui.add_space(4.0);
                            theme::text(
                                ui,
                                "Mezcla continua con narracion hablada entre bloques de canciones.",
                                theme::regular(13.5),
                                palette.secondary,
                            );
                        });
                    });

                    ui.add_space(20.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
                        let play_label = if is_playing {
                            "Pausar DJ"
                        } else if playing_dj {
                            "Reanudar DJ"
                        } else {
                            "Iniciar DJ"
                        };
                        if theme::pill_button(ui, &palette, play_label, true).clicked() {
                            if playing_dj {
                                app.actions.push(Action::TogglePlay);
                            } else {
                                app.actions.push(play_dj_action());
                            }
                        }

                        if theme::soft_button(
                            ui,
                            &palette,
                            Some(Icon::Refresh),
                            "Nuevo set / Cambiar vibra",
                            false,
                        )
                        .clicked()
                        {
                            app.actions.push(play_dj_action());
                        }

                        if playing_dj
                            && theme::soft_button(
                                ui,
                                &palette,
                                Some(Icon::SkipForward),
                                "Siguiente",
                                false,
                            )
                            .clicked()
                        {
                            app.actions.push(Action::Next);
                        }
                    });
                });

            ui.add_space(16.0);
            Frame::new()
                .fill(palette.panel)
                .stroke(Stroke::new(1.0, palette.outline))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(20, 16))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    if playing_dj {
                        if let Some(track) = &now {
                            theme::text(
                                ui,
                                "SONANDO AHORA EN TU SESION DJ",
                                theme::semibold(11.0),
                                palette.accent,
                            );
                            ui.add_space(6.0);
                            theme::text(ui, &track.title, theme::semibold(16.0), palette.text);
                            if !track.subtitle.is_empty() {
                                theme::text(
                                    ui,
                                    &track.subtitle,
                                    theme::regular(13.5),
                                    palette.secondary,
                                );
                            }
                        } else {
                            theme::text(
                                ui,
                                "Conectando con el stream de DJ...",
                                theme::medium(13.5),
                                palette.secondary,
                            );
                        }
                    } else {
                        theme::text(
                            ui,
                            "Pulsa Iniciar DJ para generar tu bloque musical con comentarios en vivo.",
                            theme::medium(13.5),
                            palette.text,
                        );
                    }

                    ui.add_space(10.0);
                    theme::text(
                        ui,
                        "Motor integrado: reproduccion local directa (librespot con sintesis de narracion TTS). Nota: Spotify actualiza periodicamente las voces del DJ desde sus servidores (por ejemplo Fabi/Nico en espanol).",
                        theme::regular(12.0),
                        palette.dim,
                    );
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_canonical_dj_id_and_uri() {
        assert!(is_dj_id(DJ_PLAYLIST_ID));
        assert!(is_dj_id(" 37i9dQZF1EYkqdzj48dyYq "));
        assert!(!is_dj_id("37i9dQZF1DXcBWIGoYBM5M"));

        assert!(is_dj_uri(DJ_PLAYLIST_URI));
        assert!(is_dj_uri("spotify:playlist:37i9dQZF1EYkqdzj48dyYq"));
        assert!(!is_dj_uri("spotify:playlist:12345"));
    }

    #[test]
    fn play_dj_action_targets_canonical_context() {
        match play_dj_action() {
            Action::PlayContext {
                uri,
                offset_uri,
                offset_index,
            } => {
                assert_eq!(uri, DJ_PLAYLIST_URI);
                assert!(offset_uri.is_none());
                assert!(offset_index.is_none());
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }
}
