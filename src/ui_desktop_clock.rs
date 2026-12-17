//! Ultra-light Desktop-Layer Clock & Weather over Wallpaper Engine (HWND_BOTTOM)

use crate::renderer::{DrawCtx, Rect, TextStyle};
use crate::theme;
use crate::ui_state::AppState;

pub const CLOCK_WIN_W: f32 = 420.0;
pub const CLOCK_WIN_H: f32 = 166.0;

pub fn render_desktop_clock(ctx: &mut DrawCtx<'_>, state: &AppState) {
    let (hh, mm, am_pm, date_str) = crate::system::format_local_clock_parts(state.settings.bloom_time_24h);
    let time_str = if let Some(ap) = am_pm {
        format!("{}:{} {}", hh, mm, ap)
    } else {
        format!("{}:{}", hh, mm)
    };
    let raw_city = state.weather.city.trim();
    let tz_fallback = if raw_city.is_empty() {
        crate::system::local_timezone_fallback_label()
    } else {
        String::new()
    };
    let loc_label = if !raw_city.is_empty() { raw_city } else { tz_fallback.as_str() };
    let weather_str = if state.weather.loaded {
        format!("{} · {}°C · {}", loc_label, state.weather.temp_c, state.weather.condition)
    } else {
        format!("{} · Ubicando clima...", loc_label)
    };

    // Subtle shadow offset for legibility on any bright or dark live wallpaper
    ctx.draw_text_center(&time_str, Rect::new(2.0, 4.0, CLOCK_WIN_W, 86.0), TextStyle::Clock72Light, theme::rgba(0, 0, 0, 0.45));
    ctx.draw_text_center(&time_str, Rect::new(0.0, 2.0, CLOCK_WIN_W, 86.0), TextStyle::Clock72Light, theme::TEXT_PRIMARY);

    ctx.draw_text_center(&date_str, Rect::new(1.0, 91.0, CLOCK_WIN_W, 24.0), TextStyle::Title14Semi, theme::rgba(0, 0, 0, 0.45));
    ctx.draw_text_center(&date_str, Rect::new(0.0, 90.0, CLOCK_WIN_W, 24.0), TextStyle::Title14Semi, theme::TEXT_PRIMARY);

    let pill = Rect::new((CLOCK_WIN_W - 310.0) * 0.5, 122.0, 310.0, 26.0);
    ctx.fill_rrect(pill, 13.0, theme::rgba(14, 14, 20, 0.62));
    ctx.draw_text_center(&weather_str, pill, TextStyle::Small10Med, theme::TEXT_PRIMARY);
}
