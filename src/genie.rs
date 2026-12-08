//! AuraOS v5.2 Silky 120Hz+ macOS Genie Effect Engine (Zero Windows Double-Animation!)
//! - Suppresses Windows DWM native minimize/restore animation (`DWMWA_TRANSITIONS_FORCEDISABLED`)
//!   across the full Genie playback window so ONLY our smooth curved Bezier suction moves.
//! - Uploads the captured window texture ONCE to GPU `ID2D1Bitmap` (downscaled max 960px wide)
//!   instead of re-uploading every frame -> true 120/144/240Hz smoothness with <2 MB RAM.
//! - Lazy Swapchain Trimming: keeps `WindowSurface` at `2×2` when hidden (`~0 MB` idle GPU RAM).
//! - RAII GDI wrappers guarantee zero HDC / HBITMAP leaks on any early-return or error path.

use crate::motion::CubicBezier;
use crate::renderer::{GpuEngine, WindowSurface};
use crate::win32_shell::to_wide;
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, ID2D1Bitmap,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, SetStretchBltMode, StretchBlt, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HALFTONE, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: HWND, hdcblt: HDC, nflags: u32) -> i32;
}

use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowPlacement, GetWindowRect, IsIconic,
    IsWindow, IsWindowVisible, RegisterClassW, SetForegroundWindow, SetWindowPos, ShowWindow,
    HWND_TOPMOST, SHOW_WINDOW_CMD, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_MINIMIZE,
    SW_RESTORE, SW_SHOWNOACTIVATE, WINDOWPLACEMENT, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub const GENIE_SLICES: usize = 72;
pub const GENIE_DURATION_SEC: f32 = 0.24;
pub const GENIE_EASE_MIN: CubicBezier = CubicBezier {
    x1: 0.22,
    y1: 0.85,
    x2: 0.25,
    y2: 1.0,
};
const MAX_CONCURRENT_GENIES: usize = 4;
const MAX_CAPTURE_W: u32 = 960;
const MAX_SNAPSHOT_CACHE: usize = 8;
const ICON_FUNNEL_HALF_PX: f32 = 18.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GenieDir {
    MinimizeIn,
    RestoreOut,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GenieSliceRect {
    pub src_left: f32,
    pub src_top: f32,
    pub src_right: f32,
    pub src_bottom: f32,
    pub dst_left: f32,
    pub dst_top: f32,
    pub dst_right: f32,
    pub dst_bottom: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GenieBounds {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

struct ActiveGenie {
    target_hwnd: HWND,
    dir: GenieDir,
    win_rect: RECT,
    dock_x: f32,
    dock_y: f32,
    is_left_dock: bool,
    bmp_w: u32,
    bmp_h: u32,
    bgra: Vec<u8>,
    gpu_bmp: Option<ID2D1Bitmap>,
    started: Instant,
    action_applied: bool,
    dwm_disabled: bool,
}

impl Drop for ActiveGenie {
    fn drop(&mut self) {
        self.gpu_bmp = None;
        if self.dwm_disabled && !self.target_hwnd.is_invalid() {
            unsafe {
                if IsWindow(self.target_hwnd).as_bool() {
                    set_dwm_transitions_disabled(self.target_hwnd, false);
                }
            }
            self.dwm_disabled = false;
        }
    }
}

struct ScreenDcGuard(HDC);
impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = ReleaseDC(None, self.0);
            }
        }
    }
}

struct CompatDcGuard(HDC);
impl Drop for CompatDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct DibSectionGuard {
    hdc: HDC,
    hbmp: HBITMAP,
    old_obj: Option<HGDIOBJ>,
}
impl DibSectionGuard {
    fn new(hdc: HDC, hbmp: HBITMAP) -> Self {
        let old_obj = if !hdc.is_invalid() && !hbmp.is_invalid() {
            Some(unsafe { SelectObject(hdc, hbmp) })
        } else {
            None
        };
        Self { hdc, hbmp, old_obj }
    }
}
impl Drop for DibSectionGuard {
    fn drop(&mut self) {
        unsafe {
            if let Some(old) = self.old_obj.take() {
                if !self.hdc.is_invalid() && !old.is_invalid() {
                    let _ = SelectObject(self.hdc, old);
                }
            }
            if !self.hbmp.is_invalid() {
                let _ = DeleteObject(self.hbmp);
            }
        }
    }
}

unsafe extern "system" fn genie_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub(crate) fn set_dwm_transitions_disabled(hwnd: HWND, disabled: bool) {
    if hwnd.is_invalid() {
        return;
    }
    unsafe {
        let val = BOOL(if disabled { 1 } else { 0 });
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &val as *const BOOL as *const _,
            std::mem::size_of::<BOOL>() as u32,
        );
    }
}

/// Instantaneous minimize/restore with Windows' built-in DWM animation disabled!
pub(crate) fn instant_show_no_dwm_anim(hwnd: HWND, cmd: SHOW_WINDOW_CMD) {
    unsafe {
        set_dwm_transitions_disabled(hwnd, true);
        let _ = ShowWindow(hwnd, cmd);
        set_dwm_transitions_disabled(hwnd, false);
    }
}

/// Captures window snapshot downscaled to <= 960px wide so upload is <0.5ms and RAM is ~2 MB!
/// Uses RAII GDI wrappers so no HDC or HBITMAP can leak on any failure path.
pub(crate) fn capture_window_bgra(hwnd: HWND, rc: RECT) -> Option<(u32, u32, Vec<u8>)> {
    // Reject off-screen minimized coordinates (e.g. -32000) or tiny windows.
    if rc.left <= -10000 || rc.top <= -10000 {
        return None;
    }
    let span_w = rc.right - rc.left;
    let span_h = rc.bottom - rc.top;
    if span_w < 16 || span_h < 16 {
        return None;
    }

    let raw_w = span_w.clamp(64, 3840) as u32;
    let raw_h = span_h.clamp(64, 2160) as u32;
    let (dst_w, dst_h) = if raw_w > MAX_CAPTURE_W {
        let scale = MAX_CAPTURE_W as f32 / raw_w as f32;
        (MAX_CAPTURE_W, ((raw_h as f32 * scale).round() as u32).max(48))
    } else {
        (raw_w, raw_h)
    };

    unsafe {
        let screen_dc = ScreenDcGuard(GetDC(None));
        if screen_dc.0.is_invalid() {
            return None;
        }
        let full_dc = CompatDcGuard(CreateCompatibleDC(screen_dc.0));
        if full_dc.0.is_invalid() {
            return None;
        }

        let bmi_full = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: raw_w as i32,
                biHeight: -(raw_h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut full_bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbmp_f = CreateDIBSection(full_dc.0, &bmi_full, DIB_RGB_COLORS, &mut full_bits, None, 0).ok()?;
        let _full_bmp_guard = DibSectionGuard::new(full_dc.0, hbmp_f);
        if hbmp_f.is_invalid() || full_bits.is_null() {
            return None;
        }

        let printed = PrintWindow(hwnd, full_dc.0, 2) != 0;
        if !printed {
            let _ = BitBlt(
                full_dc.0,
                0,
                0,
                raw_w as i32,
                raw_h as i32,
                screen_dc.0,
                rc.left,
                rc.top,
                SRCCOPY,
            );
        }

        let sample_slice =
            std::slice::from_raw_parts(full_bits as *const u8, (raw_w * raw_h * 4) as usize);
        let mut non_zero = 0usize;
        for px in sample_slice.chunks_exact(4).step_by(37) {
            if (px[0] | px[1] | px[2]) != 0 {
                non_zero += 1;
                if non_zero > 12 {
                    break;
                }
            }
        }
        if non_zero <= 12 {
            let _ = BitBlt(
                full_dc.0,
                0,
                0,
                raw_w as i32,
                raw_h as i32,
                screen_dc.0,
                rc.left,
                rc.top,
                SRCCOPY,
            );
        }

        if dst_w == raw_w && dst_h == raw_h {
            let mut buf = sample_slice.to_vec();
            for px in buf.chunks_exact_mut(4) {
                px[3] = 255;
            }
            return Some((dst_w, dst_h, buf));
        }

        let dst_dc = CompatDcGuard(CreateCompatibleDC(screen_dc.0));
        if dst_dc.0.is_invalid() {
            return None;
        }
        let bmi_dst = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: dst_w as i32,
                biHeight: -(dst_h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut dst_bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbmp_d = CreateDIBSection(dst_dc.0, &bmi_dst, DIB_RGB_COLORS, &mut dst_bits, None, 0).ok()?;
        let _dst_bmp_guard = DibSectionGuard::new(dst_dc.0, hbmp_d);
        if hbmp_d.is_invalid() || dst_bits.is_null() {
            return None;
        }

        SetStretchBltMode(dst_dc.0, HALFTONE);
        let _ = StretchBlt(
            dst_dc.0,
            0,
            0,
            dst_w as i32,
            dst_h as i32,
            full_dc.0,
            0,
            0,
            raw_w as i32,
            raw_h as i32,
            SRCCOPY,
        );
        let mut buf =
            std::slice::from_raw_parts(dst_bits as *const u8, (dst_w * dst_h * 4) as usize).to_vec();
        for px in buf.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Some((dst_w, dst_h, buf))
    }
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(0.0001)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fast-launch, silky-settle Emil-Kowalski curve for Genie Minimize & Restore.
pub fn genie_ease(raw_p: f32, is_minimize: bool) -> f32 {
    let p = if raw_p.is_finite() {
        raw_p.clamp(0.0, 1.0)
    } else {
        1.0
    };
    if is_minimize {
        GENIE_EASE_MIN.eval(p)
    } else {
        CubicBezier::EASE_OUT.eval(p)
    }
}

/// Validates and clamps dock target coordinates `(dock_x, dock_y)` inside the visible screen
/// so Genie suction never flies off-screen when the Dock is hidden or Bloom Dock is collapsed/inactive.
pub fn clamp_dock_target(
    dock_x: f32,
    dock_y: f32,
    screen_w: i32,
    screen_h: i32,
    is_left_dock: bool,
) -> (f32, f32) {
    let sw = (screen_w.max(64)) as f32;
    let sh = (screen_h.max(64)) as f32;

    if is_left_dock {
        let min_x = 20.0_f32.min(sw * 0.5);
        let max_x = (sw - 24.0).max(min_x);
        let min_y = 24.0_f32.min(sh * 0.5);
        let max_y = (sh - 24.0).max(min_y);

        let x = if !dock_x.is_finite() || dock_x <= 1.0 {
            32.0_f32.clamp(min_x, max_x)
        } else {
            dock_x.clamp(min_x, max_x)
        };
        let y = if !dock_y.is_finite() || dock_y <= 1.0 {
            (sh * 0.5).clamp(min_y, max_y)
        } else {
            dock_y.clamp(min_y, max_y)
        };
        (x, y)
    } else {
        let min_x = 24.0_f32.min(sw * 0.5);
        let max_x = (sw - 24.0).max(min_x);
        let min_y = 24.0_f32.min(sh * 0.5);
        let max_y = (sh - 12.0).max(min_y);

        let x = if !dock_x.is_finite() || dock_x <= 1.0 {
            (sw * 0.5).clamp(min_x, max_x)
        } else {
            dock_x.clamp(min_x, max_x)
        };
        let y = if !dock_y.is_finite() || dock_y <= 1.0 {
            (sh - 28.0).clamp(min_y, max_y)
        } else {
            dock_y.clamp(min_y, max_y)
        };
        (x, y)
    }
}

/// Computes the source and destination rectangles for one Genie suction slice.
/// Pure function: returns `None` only on degenerate/invalid input; all returned coordinates are finite.
pub fn compute_genie_slice_rect(
    win_rect: (f32, f32, f32, f32),
    bmp_size: (u32, u32),
    dock_pos: (f32, f32),
    is_left_dock: bool,
    t: f32,
    slice_idx: usize,
    slice_count: usize,
) -> Option<GenieSliceRect> {
    let (win_l, win_t, win_r, win_b) = win_rect;
    let (bw, bh) = bmp_size;
    let (dock_x, dock_y) = dock_pos;
    if slice_count == 0
        || slice_idx >= slice_count
        || bw == 0
        || bh == 0
        || !win_l.is_finite()
        || !win_t.is_finite()
        || !win_r.is_finite()
        || !win_b.is_finite()
        || !dock_x.is_finite()
        || !dock_y.is_finite()
        || !t.is_finite()
        || win_r <= win_l
        || win_b <= win_t
    {
        return None;
    }

    let t = t.clamp(0.0, 1.0);
    let pinch = smoothstep(0.0, 0.54, t);
    let slide = smoothstep(0.12, 1.0, t);
    let u0 = slice_idx as f32 / slice_count as f32;
    let u1 = (slice_idx + 1) as f32 / slice_count as f32;

    if !is_left_dock {
        let top_now = win_t + (dock_y - win_t) * slide;
        let bot_now = win_b + (dock_y - win_b) * (slide * 0.64 + pinch * 0.36);
        let span_top = top_now.min(bot_now);
        let total_span = (bot_now - top_now).abs().max(4.0);
        let slice_dst_h = total_span / slice_count as f32;

        let y_dst0 = span_top + u0 * total_span;
        let y_dst1 = (span_top + u1 * total_span + 0.75).max(y_dst0 + slice_dst_h.max(0.5));
        let denom = (dock_y - win_t).abs().max(40.0);
        let v = ((y_dst0 - win_t).abs() / denom).clamp(0.0, 1.0);
        let s_curve = smoothstep(0.0, 1.0, v) * pinch;

        let left_edge = win_l + ((dock_x - ICON_FUNNEL_HALF_PX) - win_l) * s_curve;
        let right_edge = win_r + ((dock_x + ICON_FUNNEL_HALF_PX) - win_r) * s_curve;
        if right_edge <= left_edge + 0.5 {
            return None;
        }

        Some(GenieSliceRect {
            src_left: 0.0,
            src_top: u0 * bh as f32,
            src_right: bw as f32,
            src_bottom: u1 * bh as f32,
            dst_left: left_edge,
            dst_top: y_dst0,
            dst_right: right_edge,
            dst_bottom: y_dst1,
        })
    } else {
        let left_now = win_l + (dock_x - win_l) * (slide * 0.64 + pinch * 0.36);
        let right_now = win_r + (dock_x - win_r) * slide;
        let span_left = left_now.min(right_now);
        let total_span = (right_now - left_now).abs().max(4.0);
        let slice_dst_w = total_span / slice_count as f32;

        let x_dst0 = span_left + u0 * total_span;
        let x_dst1 = (span_left + u1 * total_span + 0.75).max(x_dst0 + slice_dst_w.max(0.5));
        let denom = (win_r - dock_x).abs().max(40.0);
        let v = ((win_r - x_dst0).abs() / denom).clamp(0.0, 1.0);
        let s_curve = smoothstep(0.0, 1.0, v) * pinch;

        let top_edge = win_t + ((dock_y - ICON_FUNNEL_HALF_PX) - win_t) * s_curve;
        let bot_edge = win_b + ((dock_y + ICON_FUNNEL_HALF_PX) - win_b) * s_curve;
        if bot_edge <= top_edge + 0.5 {
            return None;
        }

        Some(GenieSliceRect {
            src_left: u0 * bw as f32,
            src_top: 0.0,
            src_right: u1 * bw as f32,
            src_bottom: bh as f32,
            dst_left: x_dst0,
            dst_top: top_edge,
            dst_right: x_dst1,
            dst_bottom: bot_edge,
        })
    }
}

/// Computes the aggregate bounding box across all Genie slices at progress `t`.
pub fn genie_mesh_bounds(
    win_rect: (f32, f32, f32, f32),
    bmp_size: (u32, u32),
    dock_pos: (f32, f32),
    is_left_dock: bool,
    t: f32,
    slice_count: usize,
) -> Option<GenieBounds> {
    let mut bounds: Option<GenieBounds> = None;
    for i in 0..slice_count {
        if let Some(s) =
            compute_genie_slice_rect(win_rect, bmp_size, dock_pos, is_left_dock, t, i, slice_count)
        {
            bounds = Some(match bounds {
                None => GenieBounds {
                    min_x: s.dst_left,
                    min_y: s.dst_top,
                    max_x: s.dst_right,
                    max_y: s.dst_bottom,
                },
                Some(b) => GenieBounds {
                    min_x: b.min_x.min(s.dst_left),
                    min_y: b.min_y.min(s.dst_top),
                    max_x: b.max_x.max(s.dst_right),
                    max_y: b.max_y.max(s.dst_bottom),
                },
            });
        }
    }
    bounds
}

pub struct GenieAnimator {
    hwnd: HWND,
    surf: Option<WindowSurface>,
    screen_w: i32,
    screen_h: i32,
    active: Vec<ActiveGenie>,
    cached_snapshots: Vec<(isize, RECT, u32, u32, Vec<u8>)>,
}

impl GenieAnimator {
    pub fn new(gpu: &GpuEngine, sw: i32, sh: i32) -> Self {
        let hwnd = unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls = to_wide("AuraGenieOverlay_v51");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(genie_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let title = to_wide("AuraGenieOverlay");
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT,
                PCWSTR(cls.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                0,
                0,
                sw,
                sh,
                None,
                None,
                hinst,
                None,
            )
            .unwrap_or_default()
        };
        // Start trimmed at 2x2 -> saves ~16 MB GPU/RAM until a Genie transition actually plays!
        let surf = if !hwnd.is_invalid() {
            WindowSurface::new(gpu, hwnd, 2, 2).ok()
        } else {
            None
        };
        Self {
            hwnd,
            surf,
            screen_w: sw,
            screen_h: sh,
            active: Vec::new(),
            cached_snapshots: Vec::new(),
        }
    }

    pub fn overlay_hwnd(&self) -> isize {
        self.hwnd.0 as isize
    }

    pub fn is_active(&self) -> bool {
        !self.active.is_empty()
    }

    pub fn is_animating_hwnd(&self, target_hwnd: isize) -> bool {
        self.active
            .iter()
            .any(|a| a.target_hwnd.0 as isize == target_hwnd)
    }

    pub fn has_cached_snapshot(&self, target_hwnd: isize) -> bool {
        self.cached_snapshots.iter().any(|(h, ..)| *h == target_hwnd)
    }

    pub fn get_cached_snapshot(&self, target_hwnd: isize) -> Option<(RECT, u32, u32, Vec<u8>)> {
        self.cached_snapshots
            .iter()
            .find(|(h, ..)| *h == target_hwnd)
            .map(|(_, rc, bw, bh, bgra)| (*rc, *bw, *bh, bgra.clone()))
    }

    pub fn store_snapshot(&mut self, target_hwnd: isize, rc: RECT, bw: u32, bh: u32, bgra: Vec<u8>) {
        if target_hwnd == 0 || bw == 0 || bh == 0 || bgra.len() < (bw * bh * 4) as usize {
            return;
        }
        self.cached_snapshots.retain(|(h, ..)| *h != target_hwnd);
        if self.cached_snapshots.len() >= MAX_SNAPSHOT_CACHE {
            self.cached_snapshots.remove(0);
        }
        self.cached_snapshots.push((target_hwnd, rc, bw, bh, bgra));
    }

    pub fn evict_snapshot(&mut self, target_hwnd: isize) {
        self.cached_snapshots.retain(|(h, ..)| *h != target_hwnd);
    }

    /// Pre-captures a visible, non-minimized foreground window so Genie & Close animations
    /// still have crisp pixels even after Windows begins minimizing or tearing down the HWND.
    pub fn cache_foreground_snapshot(&mut self, target_hwnd: isize) -> bool {
        if target_hwnd == 0 || target_hwnd == self.overlay_hwnd() {
            return false;
        }
        let hw = HWND(target_hwnd as *mut _);
        unsafe {
            if !IsWindow(hw).as_bool() || !IsWindowVisible(hw).as_bool() || IsIconic(hw).as_bool() {
                return false;
            }
            let mut rc = RECT::default();
            if GetWindowRect(hw, &mut rc).is_err() {
                return false;
            }
            if let Some((bw, bh, bgra)) = capture_window_bgra(hw, rc) {
                self.store_snapshot(target_hwnd, rc, bw, bh, bgra);
                return true;
            }
        }
        false
    }

    fn activate_overlay(&mut self, gpu: &GpuEngine, active: ActiveGenie) {
        if let Some(s) = &mut self.surf {
            s.ensure_size(gpu, self.screen_w.max(2) as u32, self.screen_h.max(2) as u32);
        }
        let target_raw = active.target_hwnd.0 as isize;
        self.active.retain(|a| a.target_hwnd.0 as isize != target_raw);
        if self.active.len() >= MAX_CONCURRENT_GENIES {
            self.active.remove(0);
        }
        self.active.push(active);
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
    }

    /// Triggers silky macOS Genie Suction into the Dock icon with ZERO Windows native minimize animation!
    pub fn start_minimize(
        &mut self,
        gpu: &GpuEngine,
        target_hwnd: isize,
        dock_x: f32,
        dock_y: f32,
        is_left_dock: bool,
    ) {
        if self.hwnd.is_invalid() || self.surf.is_none() || target_hwnd == 0 {
            return;
        }
        let hw = HWND(target_hwnd as *mut _);
        unsafe {
            if !IsWindow(hw).as_bool() || IsIconic(hw).as_bool() {
                return;
            }
            let mut rc = RECT::default();
            let captured = if GetWindowRect(hw, &mut rc).is_ok() {
                capture_window_bgra(hw, rc).map(|(bw, bh, bgra)| (rc, bw, bh, bgra))
            } else {
                None
            };

            let Some((rc, bw, bh, bgra)) = captured.or_else(|| self.get_cached_snapshot(target_hwnd)) else {
                instant_show_no_dwm_anim(hw, SW_MINIMIZE);
                return;
            };

            self.store_snapshot(target_hwnd, rc, bw, bh, bgra.clone());
            let (cx, cy) = clamp_dock_target(dock_x, dock_y, self.screen_w, self.screen_h, is_left_dock);

            // Keep DWMWA_TRANSITIONS_FORCEDISABLED enabled across the full Genie playback!
            set_dwm_transitions_disabled(hw, true);
            let _ = ShowWindow(hw, SW_MINIMIZE);

            self.activate_overlay(
                gpu,
                ActiveGenie {
                    target_hwnd: hw,
                    dir: GenieDir::MinimizeIn,
                    win_rect: rc,
                    dock_x: cx,
                    dock_y: cy,
                    is_left_dock,
                    bmp_w: bw,
                    bmp_h: bh,
                    bgra,
                    gpu_bmp: None,
                    started: Instant::now(),
                    action_applied: true,
                    dwm_disabled: true,
                },
            );
        }
    }

    /// Triggers Genie suction when Windows native minimize (`EVENT_SYSTEM_MINIMIZESTART`) already began.
    /// Uses pre-captured snapshot if the window is already iconic or partially hidden.
    pub fn start_minimize_from_hook(
        &mut self,
        gpu: &GpuEngine,
        target_hwnd: isize,
        dock_x: f32,
        dock_y: f32,
        is_left_dock: bool,
        fallback_snapshot: Option<(RECT, u32, u32, Vec<u8>)>,
    ) -> bool {
        if self.hwnd.is_invalid() || self.surf.is_none() || target_hwnd == 0 {
            return false;
        }
        // Avoid re-triggering if we are already animating this exact HWND.
        if self
            .active
            .iter()
            .any(|act| act.target_hwnd.0 as isize == target_hwnd && act.dir == GenieDir::MinimizeIn)
        {
            return true;
        }
        let hw = HWND(target_hwnd as *mut _);
        unsafe {
            if !IsWindow(hw).as_bool() {
                return false;
            }
            let snap = fallback_snapshot
                .or_else(|| self.get_cached_snapshot(target_hwnd))
                .or_else(|| {
                    if IsIconic(hw).as_bool() {
                        return None;
                    }
                    let mut rc = RECT::default();
                    if GetWindowRect(hw, &mut rc).is_ok() {
                        capture_window_bgra(hw, rc).map(|(bw, bh, bgra)| (rc, bw, bh, bgra))
                    } else {
                        None
                    }
                });

            let Some((rc, bw, bh, bgra)) = snap else {
                set_dwm_transitions_disabled(hw, true);
                set_dwm_transitions_disabled(hw, false);
                return false;
            };

            self.store_snapshot(target_hwnd, rc, bw, bh, bgra.clone());
            let (cx, cy) = clamp_dock_target(dock_x, dock_y, self.screen_w, self.screen_h, is_left_dock);

            set_dwm_transitions_disabled(hw, true);
            if !IsIconic(hw).as_bool() {
                let _ = ShowWindow(hw, SW_MINIMIZE);
            }

            self.activate_overlay(
                gpu,
                ActiveGenie {
                    target_hwnd: hw,
                    dir: GenieDir::MinimizeIn,
                    win_rect: rc,
                    dock_x: cx,
                    dock_y: cy,
                    is_left_dock,
                    bmp_w: bw,
                    bmp_h: bh,
                    bgra,
                    gpu_bmp: None,
                    started: Instant::now(),
                    action_applied: true,
                    dwm_disabled: true,
                },
            );
            true
        }
    }

    /// Triggers reverse Genie Un-Suction blooming out of the Dock icon with ZERO Windows double-animation!
    pub fn start_restore(
        &mut self,
        gpu: &GpuEngine,
        target_hwnd: isize,
        dock_x: f32,
        dock_y: f32,
        is_left_dock: bool,
    ) -> bool {
        if self.hwnd.is_invalid() || self.surf.is_none() || target_hwnd == 0 {
            return false;
        }
        let hw = HWND(target_hwnd as *mut _);
        unsafe {
            if !IsWindow(hw).as_bool() {
                return false;
            }
        }

        let (rc, bw, bh, bgra) = if let Some(cached) = self.get_cached_snapshot(target_hwnd) {
            cached
        } else {
            let mut wp = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            let rc = unsafe {
                if GetWindowPlacement(hw, &mut wp).is_ok() {
                    wp.rcNormalPosition
                } else {
                    RECT {
                        left: self.screen_w / 6,
                        top: self.screen_h / 6,
                        right: (self.screen_w * 5) / 6,
                        bottom: (self.screen_h * 5) / 6,
                    }
                }
            };
            let bw = 240u32;
            let bh = 150u32;
            let mut buf = vec![0u8; (bw * bh * 4) as usize];
            for px in buf.chunks_exact_mut(4) {
                px[0] = 36;
                px[1] = 24;
                px[2] = 26;
                px[3] = 240;
            }
            (rc, bw, bh, buf)
        };

        let (cx, cy) = clamp_dock_target(dock_x, dock_y, self.screen_w, self.screen_h, is_left_dock);

        self.activate_overlay(
            gpu,
            ActiveGenie {
                target_hwnd: hw,
                dir: GenieDir::RestoreOut,
                win_rect: rc,
                dock_x: cx,
                dock_y: cy,
                is_left_dock,
                bmp_w: bw,
                bmp_h: bh,
                bgra,
                gpu_bmp: None,
                started: Instant::now(),
                action_applied: false,
                dwm_disabled: false,
            },
        );
        true
    }

    pub fn tick(&mut self, gpu: &mut GpuEngine) -> bool {
        if self.active.is_empty() {
            return false;
        }

        let mut progress = Vec::with_capacity(self.active.len());
        for act in &self.active {
            let raw_p = (act.started.elapsed().as_secs_f32() / GENIE_DURATION_SEC).clamp(0.0, 1.0);
            let is_min = act.dir == GenieDir::MinimizeIn;
            let eased = genie_ease(raw_p, is_min);
            let t = if is_min { eased } else { 1.0 - eased };
            progress.push((raw_p, t));
        }

        if let Some(surf) = &mut self.surf {
            let active = &mut self.active;
            surf.draw(gpu, |ctx| {
                for (act, &(_raw_p, t)) in active.iter_mut().zip(progress.iter()) {
                    let win_rect = (
                        act.win_rect.left as f32,
                        act.win_rect.top as f32,
                        act.win_rect.right as f32,
                        act.win_rect.bottom as f32,
                    );
                    let dock_pos = (act.dock_x, act.dock_y);
                    let is_left = act.is_left_dock;
                    let bw = act.bmp_w;
                    let bh = act.bmp_h;
                    let bgra = &act.bgra;
                    let gpu_bmp_slot = &mut act.gpu_bmp;

                    // Upload ONCE on frame 0 and reuse across ALL 120/144/240fps Genie frames!
                    if gpu_bmp_slot.is_none() {
                        let props = D2D1_BITMAP_PROPERTIES {
                            pixelFormat: D2D1_PIXEL_FORMAT {
                                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                            },
                            dpiX: 96.0,
                            dpiY: 96.0,
                        };
                        *gpu_bmp_slot = unsafe {
                            ctx.rt
                                .CreateBitmap(
                                    D2D_SIZE_U { width: bw, height: bh },
                                    Some(bgra.as_ptr() as *const _),
                                    bw * 4,
                                    &props,
                                )
                                .ok()
                        };
                    }
                    let Some(bmp) = gpu_bmp_slot.as_ref() else {
                        continue;
                    };

                    let alpha = (1.0 - smoothstep(0.86, 1.0, t)).max(0.06);

                    for i in 0..GENIE_SLICES {
                        let Some(s) = compute_genie_slice_rect(
                            win_rect,
                            (bw, bh),
                            dock_pos,
                            is_left,
                            t,
                            i,
                            GENIE_SLICES,
                        ) else {
                            continue;
                        };
                        let src_r = D2D_RECT_F {
                            left: s.src_left,
                            top: s.src_top,
                            right: s.src_right,
                            bottom: s.src_bottom,
                        };
                        let dst_r = D2D_RECT_F {
                            left: s.dst_left,
                            top: s.dst_top,
                            right: s.dst_right,
                            bottom: s.dst_bottom,
                        };
                        unsafe {
                            ctx.rt.DrawBitmap(
                                bmp,
                                Some(&dst_r),
                                alpha,
                                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                Some(&src_r),
                            );
                        }
                    }
                }
            });
        }

        let mut remaining = Vec::with_capacity(self.active.len());
        for (mut act, (raw_p, _)) in self.active.drain(..).zip(progress.into_iter()) {
            if raw_p >= 1.0 {
                if act.dir == GenieDir::RestoreOut && !act.action_applied {
                    unsafe {
                        if IsWindow(act.target_hwnd).as_bool() {
                            instant_show_no_dwm_anim(act.target_hwnd, SW_RESTORE);
                            let _ = SetForegroundWindow(act.target_hwnd);
                        }
                    }
                }
                if act.dwm_disabled {
                    unsafe {
                        if IsWindow(act.target_hwnd).as_bool() {
                            set_dwm_transitions_disabled(act.target_hwnd, false);
                        }
                    }
                    act.dwm_disabled = false;
                }
                drop(act);
            } else {
                remaining.push(act);
            }
        }
        self.active = remaining;

        if self.active.is_empty() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            if let Some(s) = &mut self.surf {
                s.trim_hidden(gpu);
            }
            false
        } else {
            true
        }
    }

    pub fn shutdown(&mut self) {
        self.active.clear();
        self.cached_snapshots.clear();
        self.surf = None;
        unsafe {
            if !self.hwnd.is_invalid() {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }
        }
    }
}

impl Drop for GenieAnimator {
    fn drop(&mut self) {
        self.shutdown();
    }
}
