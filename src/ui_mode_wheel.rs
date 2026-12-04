//! AuraOS v5.8.1 Mac-Style Floating Dynamic Island + Animated Radial Mode Wheel with GPU Backdrop Blur
//! - Replaces the wide TopBar segmented bar with a sleek center Dynamic Island pill
//! - Opens a silky spring-animated 5-sector radial wheel (`PC`, `Dev`, `Gamer`, `Studio`, `Fondos`)
//!   centered on screen over a fast single-shot 1/4-resolution GDI + separable box-blurred desktop backdrop!

use crate::models::ShellMode;
use crate::renderer::{DecodedAsset, DrawCtx, Rect, TextStyle};
use crate::theme::{self, VectorIcon};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    SetStretchBltMode, StretchBlt, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HALFTONE,
    SRCCOPY,
};

pub const WHEEL_INNER_R: f32 = 66.0;
pub const WHEEL_OUTER_R: f32 = 212.0;
pub const WHEEL_HIT_MAX_R: f32 = 236.0;

pub const WHEEL_MODES: [(ShellMode, &str, &str, VectorIcon, (u8, u8, u8)); 5] = [
    (ShellMode::PC, "PC", "Escritorio y Apps", VectorIcon::AppGrid, (124, 92, 255)),
    (ShellMode::Dev, "Dev", "Código, Git e IA", VectorIcon::Code, (34, 197, 94)),
    (ShellMode::Gamer, "Gamer", "Juegos y Boost", VectorIcon::Gamepad, (242, 109, 125)),
    (ShellMode::Creative, "Studio", "AuraBeats y ArtCraft", VectorIcon::MusicNote, (192, 108, 255)),
    (ShellMode::Studio, "Fondos", "Wallpapers y Widgets", VectorIcon::Image, (56, 189, 248)),
];

pub fn mode_meta(mode: ShellMode) -> (&'static str, &'static str, VectorIcon, (u8, u8, u8)) {
    for &(m, label, sub, ic, rgb) in &WHEEL_MODES {
        if m == mode {
            return (label, sub, ic, rgb);
        }
    }
    ("PC", "Escritorio y Apps", VectorIcon::AppGrid, (124, 92, 255))
}

pub fn mode_index(mode: ShellMode) -> usize {
    WHEEL_MODES
        .iter()
        .position(|(m, _, _, _, _)| *m == mode)
        .unwrap_or(0)
}

/// Captures the live desktop once at 1/4 resolution and runs a fast 2-pass separable blur
/// (<2 ms in release) for a zero-overhead frosted-glass backdrop behind the radial wheel.
pub fn capture_blurred_backdrop(sw: i32, sh: i32) -> Option<DecodedAsset> {
    if sw <= 0 || sh <= 0 {
        return None;
    }
    let bw = (sw / 4).clamp(160, 960);
    let bh = (sh / 4).clamp(90, 540);
    let total_bytes = (bw * bh * 4) as usize;
    let mut buf = vec![0u8; total_bytes];

    unsafe {
        let hdc_screen = GetDC(HWND::default());
        if hdc_screen.is_invalid() {
            return None;
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem.is_invalid() {
            let _ = ReleaseDC(HWND::default(), hdc_screen);
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: bw,
                biHeight: -bh, // Top-down BGRA
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: total_bytes as u32,
                ..Default::default()
            },
            bmiColors: [Default::default()],
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(hbmp) = CreateDIBSection(hdc_screen, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(hdc_mem);
            let _ = ReleaseDC(HWND::default(), hdc_screen);
            return None;
        };
        let old = SelectObject(hdc_mem, hbmp);
        let _ = SetStretchBltMode(hdc_mem, HALFTONE);
        let ok = StretchBlt(
            hdc_mem,
            0,
            0,
            bw,
            bh,
            hdc_screen,
            0,
            0,
            sw,
            sh,
            SRCCOPY,
        )
        .as_bool();
        if ok && !bits.is_null() {
            std::ptr::copy_nonoverlapping(bits as *const u8, buf.as_mut_ptr(), total_bytes);
        }
        let _ = SelectObject(hdc_mem, old);
        let _ = DeleteObject(hbmp);
        let _ = DeleteDC(hdc_mem);
        let _ = ReleaseDC(HWND::default(), hdc_screen);
        if !ok {
            return None;
        }
    }

    // Two sliding-window box blur passes approximate a silky Gaussian frosted glass in O(pixels)
    let w = bw as usize;
    let h = bh as usize;
    let mut scratch = vec![0u8; total_bytes];
    box_blur_h(&buf, &mut scratch, w, h, 6);
    box_blur_v(&scratch, &mut buf, w, h, 6);
    box_blur_h(&buf, &mut scratch, w, h, 5);
    box_blur_v(&scratch, &mut buf, w, h, 5);

    // Ensure opaque premultiplied alpha so D2D composites crisply with DrawBitmap opacity
    for px in buf.chunks_exact_mut(4) {
        px[3] = 255;
    }

    Some(DecodedAsset {
        width: bw as u32,
        height: bh as u32,
        bgra: buf,
    })
}

fn box_blur_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let win = (radius * 2 + 1) as u32;
    let r = radius as isize;
    for y in 0..h {
        let row = y * w * 4;
        let mut sb = 0u32;
        let mut sg = 0u32;
        let mut sr = 0u32;
        for k in -r..=r {
            let x = k.clamp(0, (w - 1) as isize) as usize;
            let i = row + x * 4;
            sb += src[i] as u32;
            sg += src[i + 1] as u32;
            sr += src[i + 2] as u32;
        }
        for x in 0..w {
            let di = row + x * 4;
            dst[di] = (sb / win) as u8;
            dst[di + 1] = (sg / win) as u8;
            dst[di + 2] = (sr / win) as u8;
            dst[di + 3] = 255;

            let rem_x = (x as isize - r).clamp(0, (w - 1) as isize) as usize;
            let add_x = (x as isize + r + 1).clamp(0, (w - 1) as isize) as usize;
            let ri = row + rem_x * 4;
            let ai = row + add_x * 4;
            sb = sb + src[ai] as u32 - src[ri] as u32;
            sg = sg + src[ai + 1] as u32 - src[ri + 1] as u32;
            sr = sr + src[ai + 2] as u32 - src[ri + 2] as u32;
        }
    }
}

fn box_blur_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let win = (radius * 2 + 1) as u32;
    let r = radius as isize;
    let stride = w * 4;
    for x in 0..w {
        let col = x * 4;
        let mut sb = 0u32;
        let mut sg = 0u32;
        let mut sr = 0u32;
        for k in -r..=r {
            let y = k.clamp(0, (h - 1) as isize) as usize;
            let i = y * stride + col;
            sb += src[i] as u32;
            sg += src[i + 1] as u32;
            sr += src[i + 2] as u32;
        }
        for y in 0..h {
            let di = y * stride + col;
            dst[di] = (sb / win) as u8;
            dst[di + 1] = (sg / win) as u8;
            dst[di + 2] = (sr / win) as u8;
            dst[di + 3] = 255;

            let rem_y = (y as isize - r).clamp(0, (h - 1) as isize) as usize;
            let add_y = (y as isize + r + 1).clamp(0, (h - 1) as isize) as usize;
            let ri = rem_y * stride + col;
            let ai = add_y * stride + col;
            sb = sb + src[ai] as u32 - src[ri] as u32;
            sg = sg + src[ai + 1] as u32 - src[ri + 1] as u32;
            sr = sr + src[ai + 2] as u32 - src[ri + 2] as u32;
        }
    }
}

/// Maps pointer coordinates to one of the 5 radial sectors centered at `(sw/2, sh/2)`.
/// Sector 0 (`PC`) sits straight at 12 o'clock; sectors proceed clockwise in 72-degree slices.
pub fn hit_test_wheel(mx: f32, my: f32, sw: f32, sh: f32) -> Option<usize> {
    let cx = sw * 0.5;
    let cy = sh * 0.5;
    let dx = mx - cx;
    let dy = my - cy;
    let dist = (dx * dx + dy * dy).sqrt();
    if dist < WHEEL_INNER_R - 4.0 || dist > WHEEL_HIT_MAX_R {
        return None;
    }
    let deg = (dy.atan2(dx).to_degrees() + 90.0 + 36.0).rem_euclid(360.0);
    Some(((deg / 72.0).floor() as usize).min(4))
}

pub fn render_mode_wheel(
    ctx: &mut DrawCtx<'_>,
    active_mode: ShellMode,
    raw_t: f32,
    wheel_hover: Option<usize>,
    sector_vals: &[f32; 5],
    sw: f32,
    sh: f32,
    backdrop: Option<&(u64, DecodedAsset)>,
) {
    let t = raw_t.clamp(0.0f32, 1.0f32);
    if t <= 0.005 {
        return;
    }

    let p = theme::pal();
    let cx = sw * 0.5;
    let cy = sh * 0.5;

    // 1. Single-shot GPU-cached blurred desktop backdrop + translucent obsidian scrim
    if let Some((gen, asset)) = backdrop {
        ctx.draw_bgra_cached_alpha(&format!("mw_bg_{}", gen), asset, Rect::new(0.0, 0.0, sw, sh), t);
    }
    ctx.fill_rrect(
        Rect::new(0.0, 0.0, sw, sh),
        0.0,
        theme::rgba(6, 8, 15, 0.46 * t),
    );

    let focus_idx = wheel_hover.unwrap_or_else(|| mode_index(active_mode));
    let (_, focus_lbl, focus_sub, focus_icon, (fr, fg, fb)) = WHEEL_MODES[focus_idx];
    let focus_col = theme::rgb(fr, fg, fb);

    // Subtle Mac Dynamic Island tether glow near top-center fading out cleanly on entrance
    if t < 0.85 {
        let island_op = (1.0f32 - t / 0.85f32).clamp(0.0f32, 1.0f32) * 0.65;
        let iw = 114.0 + 38.0 * t;
        let iy = 4.0 + 18.0 * t;
        ctx.fill_card(
            Rect::new(cx - iw * 0.5, iy, iw, 26.0),
            13.0,
            theme::rgba(14, 15, 24, 0.90 * island_op),
            theme::with_alpha(focus_col, 0.65 * island_op),
        );
    }

    // 2. Elastic scale + subtle unfurl rotation around screen center
    let scale = (0.44f32 + 0.56f32 * raw_t).clamp(0.2f32, 1.08f32);
    let rot_deg = (1.0f32 - t) * -14.0;
    let drop_dy = (1.0f32 - t) * -28.0;
    ctx.set_transform_scale_rotate_origin(scale, rot_deg, cx, cy, 0.0, drop_dy);
    let _layer = if t < 0.99 {
        ctx.push_opacity_layer(Rect::new(0.0, 0.0, sw, sh), t)
    } else {
        None
    };

    // Soft ambient radial aura behind the wheel
    ctx.fill_radial_glow(
        cx,
        cy,
        WHEEL_OUTER_R + 72.0,
        theme::with_alpha(focus_col, 0.24),
        theme::rgba(0, 0, 0, 0.0),
    );

    // Outer frosted glass ring bezel
    ctx.fill_circle(cx, cy, WHEEL_OUTER_R + 10.0, theme::rgba(14, 16, 26, 0.58));
    ctx.stroke_circle(cx, cy, WHEEL_OUTER_R + 10.0, theme::with_alpha(p.border_strong, 0.72), 1.4);

    // 3. Render 5 curved annular sectors with spring hover pop-out
    for (idx, &(mode, label, _sub, icon, (r, g, b))) in WHEEL_MODES.iter().enumerate() {
        let is_active = active_mode == mode;
        let is_hov = wheel_hover == Some(idx);
        let h_spring = sector_vals[idx].clamp(0.0f32, 1.15f32);

        let sector_col = theme::rgb(r, g, b);
        let pop = h_spring * 12.0 + if is_active && wheel_hover.is_none() { 4.0 } else { 0.0 };
        let inner_r = WHEEL_INNER_R + 2.0 + h_spring * 2.5;
        let outer_r = WHEEL_OUTER_R - 4.0 + pop;

        let center_deg = -90.0 + idx as f32 * 72.0;
        let sweep_deg = 66.4;
        let start_deg = center_deg - sweep_deg * 0.5;

        let fill_alpha = if is_hov {
            0.90
        } else if is_active {
            0.34
        } else {
            0.16 + h_spring * 0.55
        };
        let fill = if is_hov {
            theme::rgba(
                (r as f32 * 0.48 + 18.0) as u8,
                (g as f32 * 0.48 + 18.0) as u8,
                (b as f32 * 0.48 + 26.0) as u8,
                fill_alpha,
            )
        } else {
            theme::rgba(r, g, b, fill_alpha * 0.65)
        };
        let base_dark = if is_hov {
            theme::rgba(18, 20, 32, 0.0)
        } else {
            theme::rgba(19, 21, 33, 0.78)
        };

        // Base glass sector + tinted glow layer
        ctx.fill_annular_sector(cx, cy, inner_r, outer_r, start_deg, sweep_deg, base_dark, None);
        let border_col = if is_hov {
            theme::with_alpha(sector_col, 0.96)
        } else if is_active {
            theme::with_alpha(sector_col, 0.68)
        } else {
            theme::rgba(255, 255, 255, 0.14)
        };
        ctx.fill_annular_sector(
            cx,
            cy,
            inner_r,
            outer_r,
            start_deg,
            sweep_deg,
            fill,
            Some((border_col, if is_hov { 2.0 } else { 1.2 })),
        );

        // Sector icon + title positioned along the radial midpoint
        let mid_rad = center_deg.to_radians();
        let label_r = (inner_r + outer_r) * 0.5;
        let lx = cx + label_r * mid_rad.cos();
        let ly = cy + label_r * mid_rad.sin();

        let icon_col = if is_hov || is_active { theme::CRISP_WHITE } else { sector_col };
        let txt_col = if is_hov || is_active { theme::CRISP_WHITE } else { p.text_primary };
        ctx.draw_vector_icon(icon, lx, ly - 10.0, if is_hov { 20.0 } else { 18.0 }, icon_col);
        ctx.draw_text_center(
            label,
            Rect::new(lx - 42.0, ly + 4.0, 84.0, 20.0),
            if is_hov || is_active { TextStyle::Body12Semi } else { TextStyle::Body11Med },
            txt_col,
        );
    }

    // 4. Center Mac Dynamic Island Hub (displays hovered/active mode live)
    let hub_r = WHEEL_INNER_R - 4.0;
    ctx.fill_circle(cx, cy, hub_r, theme::rgba(12, 14, 22, 0.94));
    ctx.stroke_circle(cx, cy, hub_r, theme::with_alpha(focus_col, 0.85), 2.2);
    ctx.draw_vector_icon(focus_icon, cx, cy - 22.0, 18.0, focus_col);
    ctx.draw_text_center(
        focus_lbl,
        Rect::new(cx - 50.0, cy - 8.0, 100.0, 22.0),
        TextStyle::Title14Semi,
        theme::CRISP_WHITE,
    );
    ctx.draw_text_center(
        focus_sub,
        Rect::new(cx - 54.0, cy + 14.0, 108.0, 16.0),
        TextStyle::Small9Reg,
        p.text_secondary,
    );
    ctx.draw_text_center(
        "Alt+M · Esc",
        Rect::new(cx - 46.0, cy + 31.0, 92.0, 14.0),
        TextStyle::Small9Reg,
        p.text_tertiary,
    );

    if _layer.is_some() {
        ctx.pop_layer();
    }
    ctx.reset_transform();
}

#[cfg(test)]
mod tests {
    use super::hit_test_wheel;

    #[test]
    fn wheel_sector_hit_test_maps_all_five_modes_and_bounds() {
        let (sw, sh) = (1920.0, 1080.0);
        let (cx, cy) = (sw * 0.5, sh * 0.5);
        // Center hub & far outside should return None
        assert_eq!(hit_test_wheel(cx, cy, sw, sh), None);
        assert_eq!(hit_test_wheel(cx, cy - 260.0, sw, sh), None);
        // Top (12 o'clock) -> sector 0 (PC)
        assert_eq!(hit_test_wheel(cx, cy - 140.0, sw, sh), Some(0));
        // Upper-right (72 deg) -> sector 1 (Dev)
        let a1 = (-90.0f32 + 72.0).to_radians();
        assert_eq!(hit_test_wheel(cx + 140.0 * a1.cos(), cy + 140.0 * a1.sin(), sw, sh), Some(1));
        // Lower-right (144 deg) -> sector 2 (Gamer)
        let a2 = (-90.0f32 + 144.0).to_radians();
        assert_eq!(hit_test_wheel(cx + 140.0 * a2.cos(), cy + 140.0 * a2.sin(), sw, sh), Some(2));
        // Lower-left (216 deg) -> sector 3 (Studio)
        let a3 = (-90.0f32 + 216.0).to_radians();
        assert_eq!(hit_test_wheel(cx + 140.0 * a3.cos(), cy + 140.0 * a3.sin(), sw, sh), Some(3));
        // Upper-left (288 deg) -> sector 4 (Fondos)
        let a4 = (-90.0f32 + 288.0).to_radians();
        assert_eq!(hit_test_wheel(cx + 140.0 * a4.cos(), cy + 140.0 * a4.sin(), sw, sh), Some(4));
    }
}
