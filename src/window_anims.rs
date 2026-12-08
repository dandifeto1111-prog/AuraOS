//! AuraOS Lightweight GPU Window Open & Close Animator
//! - Uses a dedicated DirectComposition + Direct2D `WindowSurface` trimmed to `2×2` when idle (~0 MB GPU RAM).
//! - Smooth Window Open: `Spring::window_open` scale (`0.94 -> 1.0`) + alpha fade-in.
//! - Smooth Window Close: `Spring::window_close` scale-down (`1.0 -> 0.92`) + alpha fade-out using
//!   either a live capture or a pre-captured snapshot from the ring cache.

use crate::genie::{capture_window_bgra, set_dwm_transitions_disabled};
use crate::motion::Spring;
use crate::renderer::{GpuEngine, Rect, WindowSurface};
use crate::win32_shell::to_wide;
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, ID2D1Bitmap,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowRect, IsIconic, IsWindow,
    IsWindowVisible, RegisterClassW, SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub const WINDOW_OPEN_SCALE_START: f32 = 0.95;
pub const WINDOW_CLOSE_SCALE_END: f32 = 0.92;
pub const WINDOW_GLIDE_Y_PX: f32 = 10.0;
const MAX_CONCURRENT_ANIMS: usize = 6;
const MAX_ANIM_AGE_SEC: f32 = 0.65;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAnimKind {
    Open,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowAnimFrame {
    pub scale: f32,
    pub alpha: f32,
    pub y_offset: f32,
    pub done: bool,
}

/// Pure curve evaluator for Window Open (`0.95 -> 1.0` scale, `+10 -> 0` vertical glide, `0.0 -> 1.0` alpha).
pub fn eval_open_frame(spring_val: f32, spring_moving: bool) -> WindowAnimFrame {
    let t = if spring_val.is_finite() {
        spring_val.clamp(0.0, 1.15)
    } else {
        1.0
    };
    let scale =
        (WINDOW_OPEN_SCALE_START + (1.0 - WINDOW_OPEN_SCALE_START) * t).clamp(WINDOW_OPEN_SCALE_START, 1.02);
    let alpha = t.clamp(0.0, 1.0);
    let y_offset = ((1.0 - alpha) * WINDOW_GLIDE_Y_PX).clamp(-2.0, WINDOW_GLIDE_Y_PX);
    WindowAnimFrame {
        scale,
        alpha,
        y_offset,
        done: !spring_moving && t >= 0.995,
    }
}

/// Pure curve evaluator for Window Close (`1.0 -> 0.92` scale, `0 -> +10` downward settle, `1.0 -> 0.0` alpha).
pub fn eval_close_frame(spring_val: f32, spring_moving: bool) -> WindowAnimFrame {
    let t = if spring_val.is_finite() {
        spring_val.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let scale =
        (1.0 - (1.0 - WINDOW_CLOSE_SCALE_END) * t).clamp(WINDOW_CLOSE_SCALE_END, 1.0);
    let alpha = (1.0 - t).clamp(0.0, 1.0);
    let y_offset = (t * WINDOW_GLIDE_Y_PX).clamp(0.0, WINDOW_GLIDE_Y_PX);
    WindowAnimFrame {
        scale,
        alpha,
        y_offset,
        done: !spring_moving && t >= 0.995,
    }
}

struct ActiveWindowAnim {
    target_hwnd: isize,
    kind: WindowAnimKind,
    rect: RECT,
    bmp_w: u32,
    bmp_h: u32,
    bgra: Option<Vec<u8>>,
    gpu_bmp: Option<ID2D1Bitmap>,
    spring: Spring,
    started: Instant,
}

unsafe extern "system" fn win_anim_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub struct WindowAnimEngine {
    hwnd: HWND,
    surf: Option<WindowSurface>,
    screen_w: i32,
    screen_h: i32,
    active: Vec<ActiveWindowAnim>,
    last_tick: Instant,
}

impl WindowAnimEngine {
    pub fn new(gpu: &GpuEngine, sw: i32, sh: i32) -> Self {
        let hwnd = unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls = to_wide("AuraWindowAnimOverlay_v1");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(win_anim_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let title = to_wide("AuraWindowAnimOverlay");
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
            last_tick: Instant::now(),
        }
    }

    pub fn overlay_hwnd(&self) -> isize {
        self.hwnd.0 as isize
    }

    pub fn is_animating(&self) -> bool {
        !self.active.is_empty()
    }

    fn show_overlay(&mut self, gpu: &GpuEngine) {
        if let Some(s) = &mut self.surf {
            s.ensure_size(gpu, self.screen_w.max(2) as u32, self.screen_h.max(2) as u32);
        }
        if self.active.len() == 1 {
            self.last_tick = Instant::now();
        }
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

    fn push_anim(&mut self, gpu: &GpuEngine, anim: ActiveWindowAnim) {
        self.active.retain(|a| a.target_hwnd != anim.target_hwnd);
        if self.active.len() >= MAX_CONCURRENT_ANIMS {
            self.active.remove(0);
        }
        self.active.push(anim);
        self.show_overlay(gpu);
    }

    /// Starts a smooth spring scale-in (`0.94 -> 1.0`) + alpha fade-in for a newly shown window.
    pub fn start_open(&mut self, gpu: &GpuEngine, target_hwnd: isize) -> bool {
        if self.hwnd.is_invalid()
            || self.surf.is_none()
            || target_hwnd == 0
            || target_hwnd == self.overlay_hwnd()
        {
            return false;
        }
        let hw = HWND(target_hwnd as *mut _);
        let rc = unsafe {
            if !IsWindow(hw).as_bool() || !IsWindowVisible(hw).as_bool() || IsIconic(hw).as_bool() {
                return false;
            }
            let mut rc = RECT::default();
            if GetWindowRect(hw, &mut rc).is_err() {
                return false;
            }
            if rc.left <= -10000 || rc.top <= -10000 || (rc.right - rc.left) < 120 || (rc.bottom - rc.top) < 80 {
                return false;
            }
            rc
        };

        // Best-effort snapshot; if the window hasn't painted its first frame yet, we render a subtle glass frame.
        let (bw, bh, bgra) = match capture_window_bgra(hw, rc) {
            Some((w, h, buf)) => (w, h, Some(buf)),
            None => (0, 0, None),
        };

        let mut spring = Spring::window_open(0.0);
        spring.set_target(1.0);

        self.push_anim(
            gpu,
            ActiveWindowAnim {
                target_hwnd,
                kind: WindowAnimKind::Open,
                rect: rc,
                bmp_w: bw,
                bmp_h: bh,
                bgra,
                gpu_bmp: None,
                spring,
                started: Instant::now(),
            },
        );
        true
    }

    /// Starts a smooth scale-down (`1.0 -> 0.92`) + alpha fade-out for a closing window,
    /// attempting a live capture if the window is still valid.
    pub fn start_close(&mut self, gpu: &GpuEngine, target_hwnd: isize) -> bool {
        if self.hwnd.is_invalid()
            || self.surf.is_none()
            || target_hwnd == 0
            || target_hwnd == self.overlay_hwnd()
        {
            return false;
        }
        let hw = HWND(target_hwnd as *mut _);
        unsafe {
            if !IsWindow(hw).as_bool() || IsIconic(hw).as_bool() {
                return false;
            }
            let mut rc = RECT::default();
            if GetWindowRect(hw, &mut rc).is_err() {
                return false;
            }
            if let Some((bw, bh, bgra)) = capture_window_bgra(hw, rc) {
                if self.start_close_with_snapshot(gpu, target_hwnd, rc, bw, bh, bgra) {
                    set_dwm_transitions_disabled(hw, true);
                    return true;
                }
            }
        }
        false
    }

    /// Starts a smooth window-close fade/scale-down using a pre-captured snapshot from the ring cache.
    pub fn start_close_with_snapshot(
        &mut self,
        gpu: &GpuEngine,
        target_hwnd: isize,
        rect: RECT,
        bmp_w: u32,
        bmp_h: u32,
        bgra: Vec<u8>,
    ) -> bool {
        if self.hwnd.is_invalid()
            || self.surf.is_none()
            || target_hwnd == 0
            || target_hwnd == self.overlay_hwnd()
            || bmp_w == 0
            || bmp_h == 0
            || bgra.len() < (bmp_w * bmp_h * 4) as usize
            || rect.right <= rect.left
            || rect.bottom <= rect.top
            || rect.left <= -10000
            || rect.top <= -10000
        {
            return false;
        }

        let mut spring = Spring::window_close(0.0);
        spring.set_target(1.0);

        self.push_anim(
            gpu,
            ActiveWindowAnim {
                target_hwnd,
                kind: WindowAnimKind::Close,
                rect,
                bmp_w,
                bmp_h,
                bgra: Some(bgra),
                gpu_bmp: None,
                spring,
                started: Instant::now(),
            },
        );
        true
    }

    pub fn tick(&mut self, gpu: &mut GpuEngine) -> bool {
        let now = Instant::now();
        let dt_sec = now.duration_since(self.last_tick).as_secs_f32().clamp(0.001, 0.05);
        self.last_tick = now;
        self.tick_dt(gpu, dt_sec)
    }

    pub fn tick_dt(&mut self, gpu: &mut GpuEngine, dt_sec: f32) -> bool {
        if self.active.is_empty() {
            return false;
        }

        let mut frames = Vec::with_capacity(self.active.len());
        for anim in &mut self.active {
            let moving = anim.spring.step(dt_sec);
            let mut frame = match anim.kind {
                WindowAnimKind::Open => eval_open_frame(anim.spring.value, moving),
                WindowAnimKind::Close => eval_close_frame(anim.spring.value, moving),
            };
            if anim.started.elapsed().as_secs_f32() >= MAX_ANIM_AGE_SEC {
                frame.done = true;
            }
            frames.push(frame);
        }

        if let Some(surf) = &mut self.surf {
            let active = &mut self.active;
            let sw_f = self.screen_w as f32;
            surf.draw(gpu, |ctx| {
                for (anim, frame) in active.iter_mut().zip(frames.iter()) {
                    let x = anim.rect.left as f32;
                    let y = anim.rect.top as f32;
                    let w = (anim.rect.right - anim.rect.left).max(1) as f32;
                    let h = (anim.rect.bottom - anim.rect.top).max(1) as f32;
                    let cx = x + w * 0.5;
                    let cy = y + h * 0.5;
                    let corner_r = if w >= sw_f - 16.0 { 0.0 } else { 10.0 };

                    ctx.set_transform_scale_origin(frame.scale, cx, cy, 0.0, frame.y_offset);

                    if anim.gpu_bmp.is_none() {
                        if let Some(buf) = anim.bgra.as_ref() {
                            let props = D2D1_BITMAP_PROPERTIES {
                                pixelFormat: D2D1_PIXEL_FORMAT {
                                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                                },
                                dpiX: 96.0,
                                dpiY: 96.0,
                            };
                            anim.gpu_bmp = unsafe {
                                ctx.rt
                                    .CreateBitmap(
                                        D2D_SIZE_U {
                                            width: anim.bmp_w,
                                            height: anim.bmp_h,
                                        },
                                        Some(buf.as_ptr() as *const _),
                                        anim.bmp_w * 4,
                                        &props,
                                    )
                                    .ok()
                            };
                        }
                    }

                    let r = Rect::new(x, y, w, h);
                    if let Some(bmp) = anim.gpu_bmp.as_ref() {
                        let draw_alpha = match anim.kind {
                            // Crossfade smoothly down to 0 without double-image ghosting over the live window.
                            WindowAnimKind::Open => ((1.0 - frame.alpha) * 0.55).clamp(0.0, 0.55),
                            WindowAnimKind::Close => frame.alpha,
                        };
                        if draw_alpha > 0.01 {
                            let _clip = if corner_r > 0.5 {
                                ctx.push_rrect_mask_layer(r, r, corner_r, 1.0)
                            } else {
                                None
                            };
                            let dst = D2D_RECT_F {
                                left: x,
                                top: y,
                                right: x + w,
                                bottom: y + h,
                            };
                            unsafe {
                                ctx.rt.DrawBitmap(
                                    bmp,
                                    Some(&dst),
                                    draw_alpha,
                                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                    None,
                                );
                            }
                            if _clip.is_some() {
                                ctx.pop_layer();
                            }
                        }
                        if anim.kind == WindowAnimKind::Open {
                            let rim_alpha = (1.0 - frame.alpha).clamp(0.0, 1.0) * 0.32;
                            if rim_alpha > 0.01 {
                                ctx.stroke_rrect(
                                    r,
                                    corner_r,
                                    D2D1_COLOR_F {
                                        r: 0.62,
                                        g: 0.74,
                                        b: 1.0,
                                        a: rim_alpha,
                                    },
                                    1.25,
                                );
                            }
                        }
                    } else if anim.kind == WindowAnimKind::Open {
                        // Subtle translucent glass rim pulse when a window hasn't painted its first frame yet.
                        let rim_alpha = (1.0 - frame.alpha).clamp(0.0, 1.0) * 0.42;
                        ctx.fill_rrect(
                            r,
                            corner_r,
                            D2D1_COLOR_F {
                                r: 0.14,
                                g: 0.16,
                                b: 0.22,
                                a: rim_alpha * 0.28,
                            },
                        );
                        ctx.stroke_rrect(
                            r,
                            corner_r,
                            D2D1_COLOR_F {
                                r: 0.62,
                                g: 0.74,
                                b: 1.0,
                                a: rim_alpha,
                            },
                            1.5,
                        );
                    }

                    ctx.reset_transform();
                }
            });
        }

        let mut idx = 0;
        self.active.retain(|_| {
            let keep = !frames[idx].done;
            idx += 1;
            keep
        });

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

impl Drop for WindowAnimEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}
