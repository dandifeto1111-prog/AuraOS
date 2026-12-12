//! AuraShot Studio v6.2 — CleanShot X-Class Native Rust Capture, Privacy & Screen Recorder
//! - Photo Capture: Region (8-handle resize/move), Window Snap (DWM bounds), Fullscreen, Timer (0/3/5s)
//! - Screen Recorder: Hardware MP4 (H.264 + AAC 48kHz WASAPI Loopback/Mic) & Pure-Rust Animated GIF89a
//! - CleanShot Privacy & Markup: Real Live Mosaic Pixelate, Smooth Multi-Pass Blur, Solid Redact,
//!   Numbered Steps (1-2-3), Spotlight, Inline Text, Arrow, Rect, Ellipse, Highlighter, Pen, Undo/Redo
//! - Background Beautifier, WinRT OCR, CF_DIB / CF_HDROP Clipboard, Pinned Floaters & Quick Access Card

#![windows_subsystem = "windows"]

use aura_os::agent_bridge;
use aura_os::aura_window;
use aura_os::hotkey_hook::{self, KeybindCaptureGuard};
use aura_os::models::{load_settings, save_settings};
use aura_os::renderer::{DrawCtx, GpuEngine, Rect, TextStyle, WindowSurface};
use aura_os::screen_recorder::{
    align_even_region, exclude_window_from_capture, resolution_key_to_max_height, RecordingConfig,
    RecordingFormat, RecordingQuality, RecordingResult, ScreenRecorderHandle,
};
use aura_os::theme;
use aura_os::win32_shell;
use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CombineRgn, CreateCompatibleBitmap, CreateCompatibleDC, CreateRectRgn, DeleteDC,
    DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject, SetWindowRgn, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, RGN_DIFF, SRCCOPY,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, ReleaseCapture, SetCapture, UnregisterHotKey, VK_BACK,
    VK_CONTROL, VK_ESCAPE, VK_RETURN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetWindowLongW, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetCursor, SetTimer, SetWindowLongW, SetWindowPos, ShowWindow,
    TranslateMessage, GWL_EXSTYLE, HCURSOR, HWND_TOPMOST, IDC_ARROW, IDC_CROSS, MSG,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW,
    SW_SHOWNOACTIVATE, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_SETCURSOR, WM_TIMER, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

const TIMER_REC_HUD: usize = 71;
const TIMER_COUNTDOWN: usize = 72;
const TIMER_QUICK_CLOSE: usize = 73;
const HK_STOP_REC: i32 = 901;
const HK_PAUSE_REC: i32 = 902;

const SWATCHES: [([u8; 3], &str); 6] = [
    ([242, 109, 125], "Coral"),
    ([124, 92, 255], "Violet"),
    ([245, 183, 49], "Amber"),
    ([34, 197, 94], "Green"),
    ([59, 130, 246], "Blue"),
    ([248, 249, 252], "White"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptureMode {
    Photo,
    RecordMp4,
    RecordGif,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShotTool {
    RegionSelect,
    Arrow,
    RectBox,
    Ellipse,
    StepBadge,
    TextBox,
    Spotlight,
    Pixelate,
    Blur,
    Redact,
    Highlighter,
    Pen,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SizeTier {
    Small,
    Medium,
    Large,
}

impl SizeTier {
    fn next(self) -> Self {
        match self {
            Self::Small => Self::Medium,
            Self::Medium => Self::Large,
            Self::Large => Self::Small,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Small => "S",
            Self::Medium => "M",
            Self::Large => "L",
        }
    }
    fn stroke_w(self) -> f32 {
        match self {
            Self::Small => 2.2,
            Self::Medium => 3.4,
            Self::Large => 5.2,
        }
    }
    fn mosaic_block(self) -> i32 {
        match self {
            Self::Small => 8,
            Self::Medium => 14,
            Self::Large => 22,
        }
    }
    fn blur_radius(self) -> i32 {
        match self {
            Self::Small => 6,
            Self::Medium => 12,
            Self::Large => 20,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BeautifyPreset {
    None,
    Aurora,
    Sunset,
    Ocean,
    Noir,
}

impl BeautifyPreset {
    fn next(self) -> Self {
        match self {
            Self::None => Self::Aurora,
            Self::Aurora => Self::Sunset,
            Self::Sunset => Self::Ocean,
            Self::Ocean => Self::Noir,
            Self::Noir => Self::None,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::None => "Fondo: Off",
            Self::Aurora => "Fondo: Aurora",
            Self::Sunset => "Fondo: Sunset",
            Self::Ocean => "Fondo: Ocean",
            Self::Noir => "Fondo: Noir",
        }
    }
    fn colors(self) -> Option<(D2D1_COLOR_F, D2D1_COLOR_F)> {
        match self {
            Self::None => None,
            Self::Aurora => Some((theme::rgb(104, 72, 245), theme::rgb(26, 178, 152))),
            Self::Sunset => Some((theme::rgb(242, 102, 134), theme::rgb(245, 166, 62))),
            Self::Ocean => Some((theme::rgb(42, 118, 242), theme::rgb(18, 42, 92))),
            Self::Noir => Some((theme::rgb(34, 36, 48), theme::rgb(12, 12, 18))),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragHandle {
    Move,
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

#[derive(Clone)]
enum ShotMark {
    Arrow { x0: f32, y0: f32, x1: f32, y1: f32, color: [u8; 3], stroke_w: f32 },
    Rect { x0: f32, y0: f32, x1: f32, y1: f32, color: [u8; 3], stroke_w: f32 },
    Ellipse { x0: f32, y0: f32, x1: f32, y1: f32, color: [u8; 3], stroke_w: f32 },
    StepBadge { x: f32, y: f32, num: u32, color: [u8; 3] },
    TextBox { x: f32, y: f32, text: String, color: [u8; 3] },
    Spotlight { x0: f32, y0: f32, x1: f32, y1: f32 },
    Pixelate { x0: f32, y0: f32, x1: f32, y1: f32, block: i32 },
    Blur { x0: f32, y0: f32, x1: f32, y1: f32, radius: i32 },
    Redact { x0: f32, y0: f32, x1: f32, y1: f32 },
    Stroke { pts: Vec<(f32, f32)>, color: [u8; 3], stroke_w: f32, highlight: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecHotkeyTarget {
    StartStop,
    PauseResume,
}

#[derive(Clone)]
enum ShotAct {
    SetMode(CaptureMode),
    SetTool(ShotTool),
    ToggleWindowSnap,
    FullScreenSel,
    CycleTimer,
    SetColorIdx(usize),
    CycleSize,
    CycleBeautify,
    Undo,
    Redo,
    OcrCopy,
    PinShot,
    SavePng,
    CopyShot,
    ShareAura,
    // Recorder controls
    CycleRecFps,
    CycleRecQuality,
    CycleRecResolution,
    ToggleRecSysAudio,
    ToggleRecMicAudio,
    ToggleRecCursor,
    ToggleRecClicks,
    StartRecording,
    TogglePauseRec,
    StopRecording,
    CancelRecording,
    ListenStartHotkey,
    ListenPauseHotkey,
    ResetRecHotkeys,
    // Quick Access / Pinned controls
    QaPlayVideo,
    QaCopyFile,
    QaOpenFolder,
    CloseExit,
}

#[derive(Clone)]
struct Hit {
    id: String,
    label: String,
    rect: Rect,
    act: ShotAct,
}

enum StudioPhase {
    Editor,
    Countdown {
        for_recording: bool,
        remaining_secs: u32,
        started_at: Instant,
    },
    Recording {
        recorder: Option<ScreenRecorderHandle>,
        border_hwnd: HWND,
        border_surf: Option<WindowSurface>,
        dragging_pill: bool,
        drag_offset: (i32, i32),
    },
    QuickAccessPhoto {
        saved_path: Option<PathBuf>,
        img_w: u32,
        img_h: u32,
        img_bgra: Vec<u8>,
        created_at: Instant,
        mouse_inside: bool,
    },
    QuickAccessRecording {
        res: RecordingResult,
        created_at: Instant,
        mouse_inside: bool,
    },
    GameSavedToast {
        title: String,
        subtitle: String,
        created_at: Instant,
    },
    Pinned {
        img_w: u32,
        img_h: u32,
        img_bgra: Vec<u8>,
        zoom: f32,
        dragging: bool,
        drag_offset: (i32, i32),
        mouse_inside: bool,
    },
}

struct ShotRuntime {
    hwnd: HWND,
    border_cls: Vec<u16>,
    hinst: windows::Win32::Foundation::HINSTANCE,
    gpu: GpuEngine,
    surf: WindowSurface,
    sw: u32,
    sh: u32,

    desktop_bgra: Vec<u8>,
    preview_bgra: Vec<u8>,

    phase: StudioPhase,
    mode: CaptureMode,
    window_snap: bool,
    window_rects: Vec<(String, i32, i32, i32, i32)>,
    hovered_snap_window: Option<(String, Rect)>,

    selection: Option<Rect>,
    selecting_region: bool,
    sel_start: (f32, f32),
    active_handle: Option<DragHandle>,
    handle_start_cursor: (f32, f32),
    handle_start_rect: Rect,

    tool: ShotTool,
    color_idx: usize,
    size_tier: SizeTier,
    beautify: BeautifyPreset,
    timer_secs: u32,

    marks: Vec<ShotMark>,
    redo_marks: Vec<ShotMark>,
    editing_text: Option<(f32, f32, String, [u8; 3])>,
    drag_mark_start: Option<(f32, f32)>,
    drag_mark_cur: Option<(f32, f32)>,
    active_stroke: Vec<(f32, f32)>,

    // Recording options
    rec_mp4_fps: u32,
    rec_gif_fps: u32,
    rec_quality: RecordingQuality,
    rec_resolution: String,
    rec_sys_audio: bool,
    rec_mic_audio: bool,
    rec_cursor: bool,
    rec_clicks: bool,
    subtle_toast_mode: bool,
    toast_visible_until: Option<Instant>,
    pulse_phase: f32,

    wm_rec_toggle: u32,
    wm_rec_pause: u32,
    rec_start_hotkey: String,
    rec_pause_hotkey: String,
    listening_hotkey: Option<RecHotkeyTarget>,
    keybind_guard: Option<KeybindCaptureGuard>,
    cursor_arrow: HCURSOR,
    cursor_cross: HCURSOR,
    last_ui_sig: u64,

    hovered_id: Option<String>,
    hits: Vec<Hit>,
}

thread_local! {
    static SHOT_RT: RefCell<Option<ShotRuntime>> = const { RefCell::new(None) };
}

// ==================== SHARED PURE-RUST PIXEL ENGINE (WYSIWYG LIVE + EXPORT) ====================

fn next_step_number(marks: &[ShotMark]) -> u32 {
    marks
        .iter()
        .filter_map(|m| match m {
            ShotMark::StepBadge { num, .. } => Some(*num),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        + 1
}

fn beautifier_canvas_dims(sel_w: u32, sel_h: u32, preset: BeautifyPreset) -> (u32, u32, f32) {
    if preset == BeautifyPreset::None {
        (sel_w.max(1), sel_h.max(1), 0.0)
    } else {
        let pad = 36.0f32;
        (
            sel_w.saturating_add((pad * 2.0) as u32),
            sel_h.saturating_add((pad * 2.0) as u32),
            pad,
        )
    }
}

fn rect_bounds_clamped(x0: f32, y0: f32, x1: f32, y1: f32, fw: i32, fh: i32) -> (i32, i32, i32, i32) {
    let lx = (x0.min(x1).round() as i32).clamp(0, fw);
    let rx = (x0.max(x1).round() as i32).clamp(0, fw);
    let ty = (y0.min(y1).round() as i32).clamp(0, fh);
    let by = (y0.max(y1).round() as i32).clamp(0, fh);
    (lx, ty, rx, by)
}

/// Applies true averaged mosaic pixelation to `bgra` within `(x0, y0)..(x1, y1)`.
pub fn apply_pixelate_bgra(bgra: &mut [u8], w: u32, h: u32, x0: f32, y0: f32, x1: f32, y1: f32, block: i32) {
    let fw = w as i32;
    let fh = h as i32;
    if fw <= 0 || fh <= 0 || bgra.len() < (fw as usize * fh as usize * 4) {
        return;
    }
    let blk = block.max(4);
    let (lx, ty, rx, by) = rect_bounds_clamped(x0, y0, x1, y1, fw, fh);
    let mut by_y = ty;
    while by_y < by {
        let ye = (by_y + blk).min(by);
        let mut bx_x = lx;
        while bx_x < rx {
            let xe = (bx_x + blk).min(rx);
            let mut sum_b = 0u64;
            let mut sum_g = 0u64;
            let mut sum_r = 0u64;
            let mut cnt = 0u64;
            for yy in by_y..ye {
                for xx in bx_x..xe {
                    let si = ((yy * fw + xx) * 4) as usize;
                    sum_b += bgra[si] as u64;
                    sum_g += bgra[si + 1] as u64;
                    sum_r += bgra[si + 2] as u64;
                    cnt += 1;
                }
            }
            if cnt > 0 {
                let avg = [
                    (sum_b / cnt) as u8,
                    (sum_g / cnt) as u8,
                    (sum_r / cnt) as u8,
                    255,
                ];
                for yy in by_y..ye {
                    for xx in bx_x..xe {
                        let di = ((yy * fw + xx) * 4) as usize;
                        bgra[di..di + 4].copy_from_slice(&avg);
                    }
                }
            }
            bx_x += blk;
        }
        by_y += blk;
    }
}

/// Applies smooth 3-pass separable box blur (Gaussian approximation) inside a rectangle.
pub fn apply_blur_bgra(bgra: &mut [u8], w: u32, h: u32, x0: f32, y0: f32, x1: f32, y1: f32, radius: i32) {
    let fw = w as i32;
    let fh = h as i32;
    if fw <= 0 || fh <= 0 || bgra.len() < (fw as usize * fh as usize * 4) {
        return;
    }
    let (lx, ty, rx, by) = rect_bounds_clamped(x0, y0, x1, y1, fw, fh);
    let rw = (rx - lx) as usize;
    let rh = (by - ty) as usize;
    if rw < 2 || rh < 2 {
        return;
    }
    let rad = radius.clamp(2, 28) as isize;
    let mut patch = vec![[0u8; 3]; rw * rh];
    let mut temp = vec![[0u8; 3]; rw * rh];
    for yy in 0..rh {
        for xx in 0..rw {
            let si = (((ty + yy as i32) * fw + (lx + xx as i32)) * 4) as usize;
            patch[yy * rw + xx] = [bgra[si], bgra[si + 1], bgra[si + 2]];
        }
    }

    for _pass in 0..3 {
        // Horizontal sliding prefix pass
        for yy in 0..rh {
            let row_off = yy * rw;
            for xx in 0..rw {
                let x_start = (xx as isize - rad).max(0) as usize;
                let x_end = (xx as isize + rad).min((rw - 1) as isize) as usize;
                let mut sb = 0u32;
                let mut sg = 0u32;
                let mut sr = 0u32;
                for kx in x_start..=x_end {
                    let p = patch[row_off + kx];
                    sb += p[0] as u32;
                    sg += p[1] as u32;
                    sr += p[2] as u32;
                }
                let cnt = (x_end - x_start + 1) as u32;
                temp[row_off + xx] = [(sb / cnt) as u8, (sg / cnt) as u8, (sr / cnt) as u8];
            }
        }
        // Vertical sliding pass
        for xx in 0..rw {
            for yy in 0..rh {
                let y_start = (yy as isize - rad).max(0) as usize;
                let y_end = (yy as isize + rad).min((rh - 1) as isize) as usize;
                let mut sb = 0u32;
                let mut sg = 0u32;
                let mut sr = 0u32;
                for ky in y_start..=y_end {
                    let p = temp[ky * rw + xx];
                    sb += p[0] as u32;
                    sg += p[1] as u32;
                    sr += p[2] as u32;
                }
                let cnt = (y_end - y_start + 1) as u32;
                patch[yy * rw + xx] = [(sb / cnt) as u8, (sg / cnt) as u8, (sr / cnt) as u8];
            }
        }
    }

    for yy in 0..rh {
        for xx in 0..rw {
            let di = (((ty + yy as i32) * fw + (lx + xx as i32)) * 4) as usize;
            let p = patch[yy * rw + xx];
            bgra[di] = p[0];
            bgra[di + 1] = p[1];
            bgra[di + 2] = p[2];
            bgra[di + 3] = 255;
        }
    }
}

/// Applies solid dark privacy redaction block to `bgra`.
pub fn apply_redact_bgra(bgra: &mut [u8], w: u32, h: u32, x0: f32, y0: f32, x1: f32, y1: f32) {
    let fw = w as i32;
    let fh = h as i32;
    if fw <= 0 || fh <= 0 || bgra.len() < (fw as usize * fh as usize * 4) {
        return;
    }
    let (lx, ty, rx, by) = rect_bounds_clamped(x0, y0, x1, y1, fw, fh);
    let ink = [18u8, 16, 18, 255];
    for yy in ty..by {
        for xx in lx..rx {
            let di = ((yy * fw + xx) * 4) as usize;
            bgra[di..di + 4].copy_from_slice(&ink);
        }
    }
}

fn rebuild_filtered_bgra(
    src_bgra: &[u8],
    dst_bgra: &mut Vec<u8>,
    w: u32,
    h: u32,
    marks: &[ShotMark],
    live_mark: Option<&ShotMark>,
    selection: Option<Rect>,
) {
    dst_bgra.resize(src_bgra.len(), 0);
    dst_bgra.copy_from_slice(src_bgra);

    let mut spots: Vec<(i32, i32, i32, i32)> = Vec::new();
    let fw = w as i32;
    let fh = h as i32;

    let mut process_one = |m: &ShotMark| match m {
        ShotMark::Pixelate { x0, y0, x1, y1, block } => {
            apply_pixelate_bgra(dst_bgra, w, h, *x0, *y0, *x1, *y1, *block);
        }
        ShotMark::Blur { x0, y0, x1, y1, radius } => {
            apply_blur_bgra(dst_bgra, w, h, *x0, *y0, *x1, *y1, *radius);
        }
        ShotMark::Redact { x0, y0, x1, y1 } => {
            apply_redact_bgra(dst_bgra, w, h, *x0, *y0, *x1, *y1);
        }
        ShotMark::Spotlight { x0, y0, x1, y1 } => {
            let (lx, ty, rx, by) = rect_bounds_clamped(*x0, *y0, *x1, *y1, fw, fh);
            if rx > lx + 2 && by > ty + 2 {
                spots.push((lx, ty, rx, by));
            }
        }
        _ => {}
    };

    for m in marks {
        process_one(m);
    }
    if let Some(lm) = live_mark {
        process_one(lm);
    }

    if !spots.is_empty() {
        let (sl, st, sr, sb) = if let Some(s) = selection {
            rect_bounds_clamped(s.x, s.y, s.x + s.w, s.y + s.h, fw, fh)
        } else {
            (0, 0, fw, fh)
        };
        for yy in st..sb {
            for xx in sl..sr {
                let lit = spots.iter().any(|&(l, t, r, b)| xx >= l && xx < r && yy >= t && yy < b);
                if !lit {
                    let di = ((yy * fw + xx) * 4) as usize;
                    dst_bgra[di] = ((dst_bgra[di] as u16 * 38) / 100) as u8;
                    dst_bgra[di + 1] = ((dst_bgra[di + 1] as u16 * 38) / 100) as u8;
                    dst_bgra[di + 2] = ((dst_bgra[di + 2] as u16 * 38) / 100) as u8;
                }
            }
        }
    }
}

fn capture_screen_bgra() -> (u32, u32, Vec<u8>) {
    let (sw_i, sh_i) = win32_shell::screen_size();
    let sw = sw_i.max(320) as u32;
    let sh = sh_i.max(240) as u32;
    let mut bgra = vec![0u8; (sw * sh * 4) as usize];

    unsafe {
        let hdc_scr = GetDC(HWND::default());
        let hdc_mem = CreateCompatibleDC(hdc_scr);
        let hbmp = CreateCompatibleBitmap(hdc_scr, sw as i32, sh as i32);
        let old = SelectObject(hdc_mem, hbmp);
        let _ = BitBlt(hdc_mem, 0, 0, sw as i32, sh as i32, hdc_scr, 0, 0, SRCCOPY);

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: sw as i32,
                biHeight: -(sh as i32), // top-down BGRA
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let _ = GetDIBits(
            hdc_mem,
            hbmp,
            0,
            sh,
            Some(bgra.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );

        SelectObject(hdc_mem, old);
        let _ = DeleteObject(hbmp);
        let _ = DeleteDC(hdc_mem);
        ReleaseDC(HWND::default(), hdc_scr);
    }

    for px in bgra.chunks_exact_mut(4) {
        px[3] = 255;
    }
    (sw, sh, bgra)
}

fn run_winrt_ocr_bgra(width: u32, height: u32, bgra: &[u8]) -> Option<String> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;

    if width < 8 || height < 8 || bgra.len() < (width * height * 4) as usize {
        return None;
    }
    let writer = DataWriter::new().ok()?;
    writer.WriteBytes(&bgra[..(width * height * 4) as usize]).ok()?;
    let ibuf = writer.DetachBuffer().ok()?;
    let soft_bmp = SoftwareBitmap::CreateCopyFromBuffer(
        &ibuf,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
    )
    .ok()?;
    let engine = OcrEngine::TryCreateFromUserProfileLanguages().ok()?;
    let result = engine.RecognizeAsync(&soft_bmp).ok()?.get().ok()?;
    let txt = result.Text().ok()?.to_string();
    Some(txt)
}

fn save_bgra_png(path: &Path, width: u32, height: u32, bgra: &[u8]) -> bool {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(wic): Result<IWICImagingFactory, _> =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
        else {
            return false;
        };
        if let Some(p) = path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let Ok(bmp) = wic.CreateBitmapFromMemory(width, height, &GUID_WICPixelFormat32bppBGRA, width * 4, bgra) else {
            return false;
        };
        let Ok(stream) = wic.CreateStream() else { return false };
        let wp = win32_shell::to_wide(&path.to_string_lossy());
        if stream
            .InitializeFromFilename(PCWSTR(wp.as_ptr()), windows::Win32::Foundation::GENERIC_WRITE.0)
            .is_err()
        {
            return false;
        }
        let Ok(enc) = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()) else { return false };
        if enc.Initialize(&stream, WICBitmapEncoderNoCache).is_err() {
            return false;
        }
        let mut frame = None;
        let mut bag = None;
        if enc.CreateNewFrame(&mut frame, &mut bag).is_err() {
            return false;
        }
        let Some(frame) = frame else { return false };
        let _ = frame.Initialize(bag.as_ref());
        let _ = frame.SetSize(width, height);
        let mut pf = GUID_WICPixelFormat32bppBGRA;
        let _ = frame.SetPixelFormat(&mut pf);
        if frame.WriteSource(&bmp, std::ptr::null()).is_err() {
            return false;
        }
        frame.Commit().is_ok() && enc.Commit().is_ok()
    }
}

fn aura_shots_dir() -> PathBuf {
    std::env::var("USERPROFILE")
        .map(|p| PathBuf::from(p).join("Pictures").join("AuraShots"))
        .unwrap_or_else(|_| aura_os::models::app_data_dir().join("AuraShots"))
}

fn timestamp_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn format_mm_ss(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// Renders the exact Direct2D WYSIWYG vector annotations + privacy filters + optional Background Beautifier
/// into an opaque BGRA buffer for lossless PNG export, clipboard copy, OCR, or Pinned floating window.
fn bake_composition_bgra(
    gpu: &mut GpuEngine,
    sw: u32,
    sh: u32,
    desktop_bgra: &[u8],
    sel: Rect,
    marks: &[ShotMark],
    beautify: BeautifyPreset,
) -> (u32, u32, Vec<u8>) {
    let mut filtered = Vec::new();
    rebuild_filtered_bgra(desktop_bgra, &mut filtered, sw, sh, marks, None, Some(sel));

    let full_rendered = gpu
        .render_to_bgra(sw, sh, |ctx| {
            ctx.draw_bgra_live("bake_src", sw, sh, &filtered, Rect::new(0.0, 0.0, sw as f32, sh as f32));
            for m in marks {
                draw_shot_mark(ctx, m, false);
            }
        })
        .unwrap_or(filtered);

    let cx0 = (sel.x.round() as i32).clamp(0, sw as i32 - 1) as u32;
    let cy0 = (sel.y.round() as i32).clamp(0, sh as i32 - 1) as u32;
    let cw = (sel.w.round().max(1.0) as u32).min(sw - cx0);
    let ch = (sel.h.round().max(1.0) as u32).min(sh - cy0);

    let mut cropped = vec![0u8; (cw * ch * 4) as usize];
    for row in 0..ch {
        let s_off = (((cy0 + row) * sw + cx0) * 4) as usize;
        let d_off = ((row * cw) * 4) as usize;
        let bytes = (cw * 4) as usize;
        cropped[d_off..d_off + bytes].copy_from_slice(&full_rendered[s_off..s_off + bytes]);
    }
    for px in cropped.chunks_exact_mut(4) {
        px[3] = 255;
    }

    if let Some((c0, c1)) = beautify.colors() {
        let (bw, bh, pad) = beautifier_canvas_dims(cw, ch, beautify);
        if let Ok(mut framed) = gpu.render_to_bgra(bw, bh, |ctx| {
            let full_r = Rect::new(0.0, 0.0, bw as f32, bh as f32);
            ctx.fill_gradient_rrect(full_r, 0.0, c0, c1);
            let card = Rect::new(pad, pad, cw as f32, ch as f32);
            // Soft outer elevation shadow + clipped rounded screenshot
            ctx.fill_rrect(
                Rect::new(card.x + 2.0, card.y + 8.0, card.w, card.h),
                14.0,
                theme::rgba(6, 6, 12, 0.42),
            );
            let _mask = ctx.push_rrect_mask_layer(card, card, 12.0, 1.0);
            ctx.draw_bgra_live("beautify_crop", cw, ch, &cropped, card);
            if _mask.is_some() {
                ctx.pop_layer();
            }
            ctx.stroke_rrect(card, 12.0, theme::rgba(255, 255, 255, 0.24), 1.2);
        }) {
            for px in framed.chunks_exact_mut(4) {
                px[3] = 255;
            }
            return (bw, bh, framed);
        }
    }

    (cw, ch, cropped)
}

// ==================== ENTRY POINT & WINDOW SETUP ====================

fn create_overlay_hwnd(
    cls: &[u16],
    title: &str,
    hinst: windows::Win32::Foundation::HINSTANCE,
    ex_style: windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> HWND {
    let wt = win32_shell::to_wide(title);
    unsafe {
        CreateWindowExW(
            ex_style,
            PCWSTR(cls.as_ptr()),
            PCWSTR(wt.as_ptr()),
            WS_POPUP,
            x,
            y,
            w,
            h,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .unwrap_or_default()
    }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1].eq_ignore_ascii_case("--capture") {
        run_capture(Path::new(&args[2]));
        return;
    }
    let record_now = args.iter().any(|a| a.eq_ignore_ascii_case("--record-now"));
    let start_in_record = record_now || args.iter().any(|a| a.eq_ignore_ascii_case("--record"));

    let settings = load_settings();
    let in_fullscreen_game = if record_now {
        win32_shell::is_fullscreen_app_active()
    } else {
        false
    };
    let subtle_toast_mode = (record_now && settings.rec_subtle_game_toast) || in_fullscreen_game;

    let (sw, sh, desktop_bgra) = if record_now {
        let (sw_i, sh_i) = win32_shell::screen_size();
        (sw_i.max(320) as u32, sh_i.max(240) as u32, Vec::new())
    } else {
        capture_screen_bgra()
    };
    let preview_bgra = desktop_bgra.clone();
    let window_rects = if record_now {
        Vec::new()
    } else {
        win32_shell::enumerate_visible_window_rects()
    };

    let gpu = match GpuEngine::new() {
        Ok(g) => g,
        Err(_) => return,
    };

    let hinst: windows::Win32::Foundation::HINSTANCE =
        unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
    let cursor_cross = unsafe { LoadCursorW(None, IDC_CROSS).unwrap_or_default() };
    let cursor_arrow = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
    let cls_main = win32_shell::to_wide("AuraShot_Studio_v62_Main");
    let cls_border = win32_shell::to_wide("AuraShot_Studio_v62_Border");
    let wm_rec_toggle = unsafe {
        let m = win32_shell::to_wide("WM_AURAOS_REC_TOGGLE");
        RegisterWindowMessageW(PCWSTR(m.as_ptr()))
    };
    let wm_rec_pause = unsafe {
        let m = win32_shell::to_wide("WM_AURAOS_REC_PAUSE");
        RegisterWindowMessageW(PCWSTR(m.as_ptr()))
    };
    unsafe {
        let wc_main = WNDCLASSW {
            lpfnWndProc: Some(shot_wnd_proc),
            hInstance: hinst.into(),
            hCursor: cursor_arrow,
            lpszClassName: PCWSTR(cls_main.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc_main);
        let wc_border = WNDCLASSW {
            lpfnWndProc: Some(border_wnd_proc),
            hInstance: hinst.into(),
            hCursor: cursor_arrow,
            lpszClassName: PCWSTR(cls_border.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc_border);
    }

    let (init_w, init_h, init_x, init_y, init_ex) = if record_now && subtle_toast_mode {
        (
            310u32,
            52u32,
            (sw as i32 - 328).max(16),
            18i32,
            WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE,
        )
    } else if record_now {
        (
            468u32,
            52u32,
            ((sw as i32 - 468) / 2).max(16),
            (sh as i32 - 84).max(16),
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        )
    } else {
        (
            sw,
            sh,
            0i32,
            0i32,
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        )
    };

    let hwnd = create_overlay_hwnd(
        &cls_main,
        "AuraShot Studio",
        hinst,
        init_ex,
        init_x,
        init_y,
        init_w as i32,
        init_h as i32,
    );
    if hwnd.is_invalid() {
        return;
    }
    aura_window::apply_app_icon(hwnd);

    let Ok(surf) = WindowSurface::new(&gpu, hwnd, init_w, init_h) else {
        return;
    };

    let init_mode = if start_in_record {
        if !record_now && settings.rec_format.eq_ignore_ascii_case("gif") {
            CaptureMode::RecordGif
        } else {
            CaptureMode::RecordMp4
        }
    } else {
        CaptureMode::Photo
    };

    let mut rt = ShotRuntime {
        hwnd,
        border_cls: cls_border,
        hinst,
        gpu,
        surf,
        sw,
        sh,
        desktop_bgra,
        preview_bgra,
        phase: StudioPhase::Editor,
        mode: init_mode,
        window_snap: false,
        window_rects,
        hovered_snap_window: None,
        selection: if record_now {
            Some(Rect::new(0.0, 0.0, sw as f32, sh as f32))
        } else {
            None
        },
        selecting_region: false,
        sel_start: (0.0, 0.0),
        active_handle: None,
        handle_start_cursor: (0.0, 0.0),
        handle_start_rect: Rect::new(0.0, 0.0, 0.0, 0.0),
        tool: ShotTool::RegionSelect,
        color_idx: 0,
        size_tier: SizeTier::Medium,
        beautify: BeautifyPreset::None,
        timer_secs: if record_now { 0 } else if start_in_record { 3 } else { 0 },
        marks: Vec::new(),
        redo_marks: Vec::new(),
        editing_text: None,
        drag_mark_start: None,
        drag_mark_cur: None,
        active_stroke: Vec::new(),
        rec_mp4_fps: if settings.rec_fps <= 35 { 30 } else { 60 },
        rec_gif_fps: 15,
        rec_quality: RecordingQuality::from_key(&settings.rec_quality),
        rec_resolution: settings.rec_resolution.clone(),
        rec_sys_audio: settings.rec_sys_audio,
        rec_mic_audio: settings.rec_mic_audio,
        rec_cursor: settings.rec_cursor,
        rec_clicks: settings.rec_clicks,
        subtle_toast_mode,
        toast_visible_until: None,
        pulse_phase: 0.0,
        wm_rec_toggle,
        wm_rec_pause,
        rec_start_hotkey: settings.rec_start_hotkey,
        rec_pause_hotkey: settings.rec_pause_hotkey,
        listening_hotkey: None,
        keybind_guard: None,
        cursor_arrow,
        cursor_cross,
        last_ui_sig: 0,
        hovered_id: None,
        hits: Vec::new(),
    };

    if record_now {
        rt.begin_recording_now();
    } else {
        rt.redraw();
        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, sw as i32, sh as i32, SWP_SHOWWINDOW);
            let _ = ShowWindow(hwnd, SW_SHOW);
            win32_shell::bring_to_front(hwnd);
        }
    }

    SHOT_RT.with(|c| *c.borrow_mut() = Some(rt));

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    SHOT_RT.with(|c| {
        if let Ok(mut g) = c.try_borrow_mut() {
            *g = None;
        }
    });
}

fn run_capture(out_path: &Path) {
    let Ok(mut gpu) = GpuEngine::new() else { return };
    let w = 1280u32;
    let h = 760u32;
    let mut mock = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let fx = x as f32 / w as f32;
            let fy = y as f32 / h as f32;
            // Subtle crisp UI grid + gradient pattern so blur & pixelate filters visibly shine
            let grid = if x % 24 == 0 || y % 24 == 0 { 26.0 } else { 0.0 };
            mock[i] = ((36.0 + 92.0 * (1.0 - fy) + 48.0 * fx + grid).min(255.0)) as u8;
            mock[i + 1] = ((28.0 + 46.0 * fy + grid * 0.8).min(255.0)) as u8;
            mock[i + 2] = ((32.0 + 110.0 * fx * (1.0 - fy * 0.4) + grid * 0.6).min(255.0)) as u8;
            mock[i + 3] = 255;
        }
    }
    let sel = Some(Rect::new(190.0, 110.0, 900.0, 480.0));
    let marks = vec![
        ShotMark::Pixelate { x0: 240.0, y0: 170.0, x1: 480.0, y1: 245.0, block: 14 },
        ShotMark::Blur { x0: 240.0, y0: 270.0, x1: 480.0, y1: 350.0, radius: 12 },
        ShotMark::StepBadge { x: 565.0, y: 205.0, num: 1, color: [124, 92, 255] },
        ShotMark::Arrow { x0: 685.0, y0: 290.0, x1: 590.0, y1: 225.0, color: [242, 109, 125], stroke_w: 3.4 },
        ShotMark::TextBox {
            x: 695.0,
            y: 280.0,
            text: "Clave API protegida con CleanShot Studio".into(),
            color: [248, 249, 252],
        },
    ];
    let mut filtered = Vec::new();
    rebuild_filtered_bgra(&mock, &mut filtered, w, h, &marks, None, sel);

    let _ = gpu.render_to_png(w, h, out_path, |ctx| {
        let mut hits = Vec::new();
        render_editor_ui(
            ctx,
            w,
            h,
            &filtered,
            sel,
            None,
            CaptureMode::Photo,
            ShotTool::Pixelate,
            0,
            SizeTier::Medium,
            BeautifyPreset::Aurora,
            0,
            false,
            &marks,
            None,
            None,
            None,
            &[],
            60,
            15,
            RecordingQuality::High,
            "Nativa",
            true,
            true,
            true,
            false,
            "F9",
            "F10",
            None,
            None,
            &mut hits,
        );
    });
}

// ==================== RUNTIME STATE TRANSITIONS & ACTIONS ====================

impl ShotRuntime {
    fn active_color(&self) -> [u8; 3] {
        SWATCHES[self.color_idx.min(SWATCHES.len() - 1)].0
    }

    fn effective_sel(&self) -> Rect {
        self.selection
            .filter(|r| r.w >= 16.0 && r.h >= 16.0)
            .unwrap_or_else(|| Rect::new(0.0, 0.0, self.sw as f32, self.sh as f32))
    }

    fn sync_preview(&mut self) {
        let live_mark = self.build_live_drag_mark();
        rebuild_filtered_bgra(
            &self.desktop_bgra,
            &mut self.preview_bgra,
            self.sw,
            self.sh,
            &self.marks,
            live_mark.as_ref(),
            self.selection,
        );
    }

    fn build_live_drag_mark(&self) -> Option<ShotMark> {
        let (Some((x0, y0)), Some((x1, y1))) = (self.drag_mark_start, self.drag_mark_cur) else {
            return None;
        };
        let col = self.active_color();
        let sw = self.size_tier.stroke_w();
        Some(match self.tool {
            ShotTool::Arrow => ShotMark::Arrow { x0, y0, x1, y1, color: col, stroke_w: sw },
            ShotTool::RectBox => ShotMark::Rect { x0, y0, x1, y1, color: col, stroke_w: sw },
            ShotTool::Ellipse => ShotMark::Ellipse { x0, y0, x1, y1, color: col, stroke_w: sw },
            ShotTool::Spotlight => ShotMark::Spotlight { x0, y0, x1, y1 },
            ShotTool::Pixelate => ShotMark::Pixelate { x0, y0, x1, y1, block: self.size_tier.mosaic_block() },
            ShotTool::Blur => ShotMark::Blur { x0, y0, x1, y1, radius: self.size_tier.blur_radius() },
            ShotTool::Redact => ShotMark::Redact { x0, y0, x1, y1 },
            _ => return None,
        })
    }

    fn commit_pending_text(&mut self) {
        if let Some((tx, ty, txt, col)) = self.editing_text.take() {
            if !txt.trim().is_empty() {
                self.marks.push(ShotMark::TextBox { x: tx, y: ty, text: txt, color: col });
                self.redo_marks.clear();
            }
        }
    }

    fn push_mark(&mut self, m: ShotMark) {
        let needs_refilter = matches!(
            m,
            ShotMark::Pixelate { .. }
                | ShotMark::Blur { .. }
                | ShotMark::Redact { .. }
                | ShotMark::Spotlight { .. }
        );
        self.marks.push(m);
        self.redo_marks.clear();
        if needs_refilter {
            self.sync_preview();
        }
    }

    fn clear_timers_and_hotkeys(&self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_REC_HUD);
            let _ = KillTimer(self.hwnd, TIMER_COUNTDOWN);
            let _ = KillTimer(self.hwnd, TIMER_QUICK_CLOSE);
            let _ = UnregisterHotKey(self.hwnd, HK_STOP_REC);
            let _ = UnregisterHotKey(self.hwnd, HK_PAUSE_REC);
        }
    }

    /// Registers direct record & pause hotkeys via `RegisterHotKey` only as fallback
    /// when `AuraShell.exe` (which already handles them via LL keyboard hook + IPC) is absent.
    fn sync_standalone_hotkeys(&self) {
        unsafe {
            let _ = UnregisterHotKey(self.hwnd, HK_STOP_REC);
            let _ = UnregisterHotKey(self.hwnd, HK_PAUSE_REC);
            if matches!(self.phase, StudioPhase::Recording { .. })
                && !win32_shell::is_process_running("AuraShell.exe")
            {
                if let Some(s) = hotkey_hook::parse_hotkey(&self.rec_start_hotkey) {
                    let _ = RegisterHotKey(
                        self.hwnd,
                        HK_STOP_REC,
                        hotkey_hook::to_win32_register_mods(s.mods),
                        s.vk as u32,
                    );
                }
                if let Some(s) = hotkey_hook::parse_hotkey(&self.rec_pause_hotkey) {
                    let _ = RegisterHotKey(
                        self.hwnd,
                        HK_PAUSE_REC,
                        hotkey_hook::to_win32_register_mods(s.mods),
                        s.vk as u32,
                    );
                }
            }
        }
    }

    fn save_rec_hotkeys(&mut self) {
        let mut s = load_settings();
        s.rec_start_hotkey = self.rec_start_hotkey.clone();
        s.rec_pause_hotkey = self.rec_pause_hotkey.clone();
        save_settings(&s);
        win32_shell::notify_shell_settings_changed();
    }

    fn save_rec_preferences(&self) {
        let mut s = load_settings();
        s.rec_fps = self.rec_mp4_fps;
        s.rec_quality = self.rec_quality.as_key().to_string();
        s.rec_resolution = self.rec_resolution.clone();
        s.rec_format = if self.mode == CaptureMode::RecordGif {
            "gif".to_string()
        } else {
            "mp4".to_string()
        };
        s.rec_sys_audio = self.rec_sys_audio;
        s.rec_mic_audio = self.rec_mic_audio;
        s.rec_cursor = self.rec_cursor;
        s.rec_clicks = self.rec_clicks;
        save_settings(&s);
        win32_shell::notify_shell_settings_changed();
    }

    fn resolution_cycle_label(&self) -> &'static str {
        match self.rec_resolution.to_ascii_lowercase().as_str() {
            "1080p" => "1080p",
            "720p" => "720p",
            _ => "Nativa",
        }
    }

    fn enter_game_saved_toast(&mut self, res: &RecordingResult) {
        self.clear_timers_and_hotkeys();
        let tw = 316i32;
        let th = 54i32;
        let tx = (self.sw as i32 - tw - 18).max(16);
        let ty = 18i32;
        let mb = res.size_bytes as f32 / (1024.0 * 1024.0);
        let title = "✓ Grabación guardada".to_string();
        let subtitle = format!(
            "{} · {}×{} · {:.1} MB",
            format_mm_ss(res.duration_ms),
            res.width,
            res.height,
            mb
        );
        self.phase = StudioPhase::GameSavedToast {
            title,
            subtitle,
            created_at: Instant::now(),
        };
        self.surf.resize(&self.gpu, tw as u32, th as u32);
        unsafe {
            let ex = (GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32)
                | WS_EX_LAYERED.0
                | WS_EX_TRANSPARENT.0
                | WS_EX_NOACTIVATE.0
                | WS_EX_TOPMOST.0
                | WS_EX_TOOLWINDOW.0;
            let _ = SetWindowLongW(self.hwnd, GWL_EXSTYLE, ex as i32);
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                tx,
                ty,
                tw,
                th,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            SetTimer(self.hwnd, TIMER_QUICK_CLOSE, 150, None);
        }
        self.redraw();
    }

    fn flash_subtle_toast(&mut self, duration_ms: u64) {
        self.toast_visible_until = Some(Instant::now() + Duration::from_millis(duration_ms));
        self.redraw();
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                (self.sw as i32 - 328).max(16),
                18,
                310,
                52,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            SetTimer(self.hwnd, TIMER_REC_HUD, 120, None);
        }
    }

    fn hide_and_exit(&mut self) {
        self.keybind_guard = None;
        self.clear_timers_and_hotkeys();
        if let StudioPhase::Recording { ref mut recorder, border_hwnd, ref mut border_surf, .. } = self.phase {
            if let Some(rec) = recorder.take() {
                rec.cancel_and_delete();
            }
            teardown_border_window(border_surf, border_hwnd);
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            PostQuitMessage(0);
        }
    }

    fn enter_quick_access_photo(&mut self, saved_path: Option<PathBuf>, cw: u32, ch: u32, img_bgra: Vec<u8>) {
        self.clear_timers_and_hotkeys();
        let qa_w = 348i32;
        let qa_h = 204i32;
        let qx = 24i32;
        let qy = (self.sh as i32 - qa_h - 56).max(24);
        self.phase = StudioPhase::QuickAccessPhoto {
            saved_path,
            img_w: cw,
            img_h: ch,
            img_bgra,
            created_at: Instant::now(),
            mouse_inside: false,
        };
        self.surf.resize(&self.gpu, qa_w as u32, qa_h as u32);
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, qx, qy, qa_w, qa_h, SWP_SHOWWINDOW);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            SetTimer(self.hwnd, TIMER_QUICK_CLOSE, 250, None);
        }
        self.redraw();
    }

    fn enter_quick_access_recording(&mut self, res: RecordingResult) {
        self.clear_timers_and_hotkeys();
        let qa_w = 348i32;
        let qa_h = 196i32;
        let qx = 24i32;
        let qy = (self.sh as i32 - qa_h - 56).max(24);
        self.phase = StudioPhase::QuickAccessRecording {
            res,
            created_at: Instant::now(),
            mouse_inside: false,
        };
        self.surf.resize(&self.gpu, qa_w as u32, qa_h as u32);
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, qx, qy, qa_w, qa_h, SWP_SHOWWINDOW);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            SetTimer(self.hwnd, TIMER_QUICK_CLOSE, 250, None);
        }
        self.redraw();
    }

    fn enter_pinned(&mut self, cw: u32, ch: u32, img_bgra: Vec<u8>) {
        self.clear_timers_and_hotkeys();
        let max_w = (self.sw as f32 * 0.72).max(260.0);
        let max_h = (self.sh as f32 * 0.72).max(200.0);
        let fit = (max_w / cw.max(1) as f32).min(max_h / ch.max(1) as f32).min(1.0);
        let pw = ((cw as f32 * fit).round() as i32).max(180);
        let ph = ((ch as f32 * fit).round() as i32).max(120);
        let px = ((self.sw as i32 - pw) / 2).max(20);
        let py = ((self.sh as i32 - ph) / 2).max(20);

        self.phase = StudioPhase::Pinned {
            img_w: cw,
            img_h: ch,
            img_bgra,
            zoom: fit,
            dragging: false,
            drag_offset: (0, 0),
            mouse_inside: true,
        };
        self.surf.resize(&self.gpu, pw as u32, ph as u32);
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, px, py, pw, ph, SWP_SHOWWINDOW);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            SetTimer(self.hwnd, TIMER_QUICK_CLOSE, 250, None);
        }
        self.redraw();
    }

    fn begin_countdown_or_start(&mut self, for_recording: bool) {
        if self.timer_secs > 0 {
            let cw = 176i32;
            let ch = 176i32;
            let cx = (self.sw as i32 - cw) / 2;
            let cy = (self.sh as i32 - ch) / 2;
            exclude_window_from_capture(self.hwnd);
            self.phase = StudioPhase::Countdown {
                for_recording,
                remaining_secs: self.timer_secs,
                started_at: Instant::now(),
            };
            self.surf.resize(&self.gpu, cw as u32, ch as u32);
            unsafe {
                let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, cx, cy, cw, ch, SWP_SHOWWINDOW);
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                SetTimer(self.hwnd, TIMER_COUNTDOWN, 80, None);
            }
            self.redraw();
        } else if for_recording {
            self.begin_recording_now();
        } else {
            self.recapture_after_timer();
        }
    }

    fn recapture_after_timer(&mut self) {
        self.clear_timers_and_hotkeys();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        std::thread::sleep(Duration::from_millis(140));
        let (sw, sh, bgra) = capture_screen_bgra();
        self.sw = sw;
        self.sh = sh;
        self.desktop_bgra = bgra;
        self.preview_bgra = self.desktop_bgra.clone();
        self.marks.clear();
        self.redo_marks.clear();
        self.timer_secs = 0;
        self.phase = StudioPhase::Editor;
        self.surf.resize(&self.gpu, sw, sh);
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, sw as i32, sh as i32, SWP_SHOWWINDOW);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            win32_shell::bring_to_front(self.hwnd);
        }
        self.redraw();
    }

    fn begin_recording_now(&mut self) {
        unsafe {
            let _ = ReleaseCapture();
        }
        self.listening_hotkey = None;
        self.keybind_guard = None;
        self.clear_timers_and_hotkeys();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        std::thread::sleep(Duration::from_millis(90));

        let sel = self.effective_sel();
        let region = align_even_region(
            sel.x.round() as i32,
            sel.y.round() as i32,
            sel.w.round() as u32,
            sel.h.round() as u32,
            self.sw as i32,
            self.sh as i32,
        );
        let fmt = if self.mode == CaptureMode::RecordGif {
            RecordingFormat::Gif
        } else {
            RecordingFormat::Mp4
        };
        let ext = if fmt == RecordingFormat::Gif { "gif" } else { "mp4" };
        let out_path = aura_shots_dir().join(format!("AuraRec_{}.{}", timestamp_secs(), ext));

        let cfg = RecordingConfig {
            output_path: out_path,
            region,
            max_height: resolution_key_to_max_height(&self.rec_resolution),
            format: fmt,
            fps: if fmt == RecordingFormat::Gif { self.rec_gif_fps } else { self.rec_mp4_fps },
            quality: self.rec_quality,
            record_system_audio: fmt == RecordingFormat::Mp4 && self.rec_sys_audio,
            record_mic_audio: fmt == RecordingFormat::Mp4 && self.rec_mic_audio,
            capture_cursor: self.rec_cursor,
            highlight_clicks: self.rec_clicks,
        };

        let Ok(recorder) = ScreenRecorderHandle::start(cfg) else {
            self.hide_and_exit();
            return;
        };

        let use_subtle = self.subtle_toast_mode || win32_shell::is_fullscreen_app_active();
        self.subtle_toast_mode = use_subtle;

        // 1. Hollowed, layered, 100% click-through border ONLY for sub-regions (never block fullscreen!)
        let (rx, ry, rw, rh) = region;
        let is_fullscreen_region =
            rw >= self.sw.saturating_sub(8) && rh >= self.sh.saturating_sub(8);
        let (border_hwnd, border_surf) = if is_fullscreen_region || use_subtle {
            (HWND::default(), None)
        } else {
            let bw = rw as i32 + 6;
            let bh = rh as i32 + 6;
            let b_hwnd = create_overlay_hwnd(
                &self.border_cls,
                "AuraRecBorder",
                self.hinst,
                WS_EX_NOREDIRECTIONBITMAP
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                rx - 3,
                ry - 3,
                bw,
                bh,
            );
            exclude_window_from_capture(b_hwnd);
            // Carve out the entire interior via SetWindowRgn so clicks go straight to user apps!
            unsafe {
                let outer = CreateRectRgn(0, 0, bw, bh);
                let inner = CreateRectRgn(4, 4, (bw - 4).max(5), (bh - 4).max(5));
                if !outer.is_invalid() && !inner.is_invalid() {
                    let _ = CombineRgn(outer, outer, inner, RGN_DIFF);
                    let _ = DeleteObject(inner);
                    if SetWindowRgn(b_hwnd, outer, true) == 0 {
                        let _ = DeleteObject(outer);
                    }
                }
            }
            let b_surf =
                if let Ok(mut bsurf) = WindowSurface::new(&self.gpu, b_hwnd, rw + 6, rh + 6) {
                    bsurf.draw(&mut self.gpu, |ctx| {
                        let bfull = Rect::new(1.5, 1.5, (rw + 3) as f32, (rh + 3) as f32);
                        ctx.stroke_rrect(bfull, 4.0, theme::rgba(242, 68, 92, 0.92), 2.5);
                    });
                    Some(bsurf)
                } else {
                    None
                };
            unsafe {
                let _ = ShowWindow(b_hwnd, SW_SHOWNOACTIVATE);
            }
            (b_hwnd, b_surf)
        };

        // 2. Subtle non-activating game toast OR interactive desktop pill
        let (win_w, win_h, px, py) = if use_subtle {
            (310i32, 52i32, (self.sw as i32 - 328).max(16), 18i32)
        } else {
            (468i32, 52i32, ((self.sw as i32 - 468) / 2).max(16), (self.sh as i32 - 84).max(16))
        };
        exclude_window_from_capture(self.hwnd);
        self.phase = StudioPhase::Recording {
            recorder: Some(recorder),
            border_hwnd,
            border_surf,
            dragging_pill: false,
            drag_offset: (0, 0),
        };
        self.toast_visible_until = if use_subtle {
            Some(Instant::now() + Duration::from_millis(2800))
        } else {
            None
        };
        self.surf.resize(&self.gpu, win_w as u32, win_h as u32);
        self.redraw();
        unsafe {
            let mut ex = (GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32)
                | WS_EX_NOACTIVATE.0
                | WS_EX_TOPMOST.0
                | WS_EX_TOOLWINDOW.0;
            if use_subtle {
                ex |= WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
            }
            let _ = SetWindowLongW(self.hwnd, GWL_EXSTYLE, ex as i32);
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                px,
                py,
                win_w,
                win_h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            if !border_hwnd.is_invalid() {
                let _ = SetWindowPos(
                    border_hwnd,
                    self.hwnd,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            SetTimer(self.hwnd, TIMER_REC_HUD, if use_subtle { 120 } else { 50 }, None);
        }
        self.sync_standalone_hotkeys();
    }

    fn execute(&mut self, act: ShotAct) {
        self.commit_pending_text();
        match act {
            ShotAct::SetMode(m) => {
                self.mode = m;
                if matches!(m, CaptureMode::RecordMp4 | CaptureMode::RecordGif) {
                    self.tool = ShotTool::RegionSelect;
                    self.save_rec_preferences();
                }
            }
            ShotAct::SetTool(t) => {
                self.tool = t;
                if t != ShotTool::RegionSelect {
                    self.window_snap = false;
                }
            }
            ShotAct::ToggleWindowSnap => {
                self.window_snap = !self.window_snap;
                if self.window_snap {
                    self.tool = ShotTool::RegionSelect;
                }
            }
            ShotAct::FullScreenSel => {
                self.selection = Some(Rect::new(0.0, 0.0, self.sw as f32, self.sh as f32));
                if self.mode == CaptureMode::Photo {
                    self.tool = ShotTool::Arrow;
                }
            }
            ShotAct::CycleTimer => {
                self.timer_secs = match self.timer_secs {
                    0 => 3,
                    3 => 5,
                    _ => 0,
                };
            }
            ShotAct::SetColorIdx(i) => {
                self.color_idx = i.min(SWATCHES.len() - 1);
            }
            ShotAct::CycleSize => {
                self.size_tier = self.size_tier.next();
            }
            ShotAct::CycleBeautify => {
                self.beautify = self.beautify.next();
            }
            ShotAct::Undo => {
                if let Some(m) = self.marks.pop() {
                    self.redo_marks.push(m);
                    self.sync_preview();
                }
            }
            ShotAct::Redo => {
                if let Some(m) = self.redo_marks.pop() {
                    self.marks.push(m);
                    self.sync_preview();
                }
            }
            ShotAct::OcrCopy => {
                let sel = self.effective_sel();
                let (cw, ch, cropped) =
                    bake_composition_bgra(&mut self.gpu, self.sw, self.sh, &self.desktop_bgra, sel, &self.marks, BeautifyPreset::None);
                if let Some(text) = run_winrt_ocr_bgra(cw, ch, &cropped) {
                    if !text.trim().is_empty() {
                        win32_shell::copy_text_to_clipboard(text.trim());
                        self.hide_and_exit();
                        return;
                    }
                }
                let _ = win32_shell::copy_bgra_to_clipboard(cw, ch, &cropped);
                self.enter_quick_access_photo(None, cw, ch, cropped);
                return;
            }
            ShotAct::CopyShot => {
                match &self.phase {
                    StudioPhase::Editor => {
                        let sel = self.effective_sel();
                        let (cw, ch, cropped) = bake_composition_bgra(
                            &mut self.gpu,
                            self.sw,
                            self.sh,
                            &self.desktop_bgra,
                            sel,
                            &self.marks,
                            self.beautify,
                        );
                        let _ = win32_shell::copy_bgra_to_clipboard(cw, ch, &cropped);
                        self.enter_quick_access_photo(None, cw, ch, cropped);
                    }
                    StudioPhase::QuickAccessPhoto { img_w, img_h, img_bgra, .. } => {
                        let _ = win32_shell::copy_bgra_to_clipboard(*img_w, *img_h, img_bgra);
                        self.hide_and_exit();
                    }
                    StudioPhase::Pinned { img_w, img_h, img_bgra, .. } => {
                        let _ = win32_shell::copy_bgra_to_clipboard(*img_w, *img_h, img_bgra);
                    }
                    _ => {}
                }
                return;
            }
            ShotAct::SavePng => {
                match &mut self.phase {
                    StudioPhase::Editor => {
                        let sel = self.effective_sel();
                        let (cw, ch, cropped) = bake_composition_bgra(
                            &mut self.gpu,
                            self.sw,
                            self.sh,
                            &self.desktop_bgra,
                            sel,
                            &self.marks,
                            self.beautify,
                        );
                        let _ = win32_shell::copy_bgra_to_clipboard(cw, ch, &cropped);
                        let out = aura_shots_dir().join(format!("AuraShot_{}.png", timestamp_secs()));
                        let saved = save_bgra_png(&out, cw, ch, &cropped).then_some(out);
                        self.enter_quick_access_photo(saved, cw, ch, cropped);
                    }
                    StudioPhase::QuickAccessPhoto { saved_path, img_w, img_h, img_bgra, .. } => {
                        if saved_path.is_none() {
                            let out = aura_shots_dir().join(format!("AuraShot_{}.png", timestamp_secs()));
                            if save_bgra_png(&out, *img_w, *img_h, img_bgra) {
                                *saved_path = Some(out);
                            }
                        }
                    }
                    StudioPhase::Pinned { img_w, img_h, img_bgra, .. } => {
                        let out = aura_shots_dir().join(format!("AuraShot_{}.png", timestamp_secs()));
                        let _ = save_bgra_png(&out, *img_w, *img_h, img_bgra);
                    }
                    _ => {}
                }
                self.redraw();
                return;
            }
            ShotAct::PinShot => {
                match &self.phase {
                    StudioPhase::Editor => {
                        let sel = self.effective_sel();
                        let (cw, ch, cropped) = bake_composition_bgra(
                            &mut self.gpu,
                            self.sw,
                            self.sh,
                            &self.desktop_bgra,
                            sel,
                            &self.marks,
                            self.beautify,
                        );
                        self.enter_pinned(cw, ch, cropped);
                    }
                    StudioPhase::QuickAccessPhoto { img_w, img_h, img_bgra, .. } => {
                        let w = *img_w;
                        let h = *img_h;
                        let buf = img_bgra.clone();
                        self.enter_pinned(w, h, buf);
                    }
                    _ => {}
                }
                return;
            }
            ShotAct::CycleRecFps => {
                if self.mode == CaptureMode::RecordGif {
                    self.rec_gif_fps = match self.rec_gif_fps {
                        10 => 15,
                        15 => 20,
                        _ => 10,
                    };
                } else {
                    self.rec_mp4_fps = if self.rec_mp4_fps == 60 { 30 } else { 60 };
                    self.save_rec_preferences();
                }
            }
            ShotAct::CycleRecQuality => {
                self.rec_quality = match self.rec_quality {
                    RecordingQuality::Standard => RecordingQuality::High,
                    RecordingQuality::High => RecordingQuality::Studio,
                    RecordingQuality::Studio => RecordingQuality::Standard,
                };
                self.save_rec_preferences();
            }
            ShotAct::CycleRecResolution => {
                self.rec_resolution = match self.rec_resolution.to_ascii_lowercase().as_str() {
                    "native" => "1080p".to_string(),
                    "1080p" => "720p".to_string(),
                    _ => "Native".to_string(),
                };
                self.save_rec_preferences();
            }
            ShotAct::ToggleRecSysAudio => {
                self.rec_sys_audio = !self.rec_sys_audio;
                self.save_rec_preferences();
            }
            ShotAct::ToggleRecMicAudio => {
                self.rec_mic_audio = !self.rec_mic_audio;
                self.save_rec_preferences();
            }
            ShotAct::ToggleRecCursor => {
                self.rec_cursor = !self.rec_cursor;
                self.save_rec_preferences();
            }
            ShotAct::ToggleRecClicks => {
                self.rec_clicks = !self.rec_clicks;
                self.save_rec_preferences();
            }
            ShotAct::StartRecording => {
                if matches!(self.mode, CaptureMode::Photo) && self.timer_secs > 0 {
                    self.begin_countdown_or_start(false);
                } else {
                    if self.mode == CaptureMode::Photo {
                        self.mode = CaptureMode::RecordMp4;
                    }
                    self.begin_countdown_or_start(true);
                }
                return;
            }
            ShotAct::TogglePauseRec => {
                if let StudioPhase::Recording { recorder: Some(ref rec), .. } = self.phase {
                    let next = !rec.is_paused();
                    rec.set_paused(next);
                }
                if self.subtle_toast_mode {
                    self.flash_subtle_toast(2200);
                    return;
                }
            }
            ShotAct::StopRecording => {
                self.clear_timers_and_hotkeys();
                if let StudioPhase::Recording { ref mut recorder, border_hwnd, ref mut border_surf, .. } = self.phase {
                    teardown_border_window(border_surf, border_hwnd);
                    if let Some(rec) = recorder.take() {
                        match rec.stop_and_finalize() {
                            Ok(res) => {
                                let _ = win32_shell::copy_file_to_clipboard(&res.path);
                                if self.subtle_toast_mode || win32_shell::is_fullscreen_app_active() {
                                    self.enter_game_saved_toast(&res);
                                } else {
                                    self.enter_quick_access_recording(res);
                                }
                                return;
                            }
                            Err(_) => {
                                self.hide_and_exit();
                                return;
                            }
                        }
                    }
                }
                self.hide_and_exit();
                return;
            }
            ShotAct::CancelRecording => {
                self.hide_and_exit();
                return;
            }
            ShotAct::ListenStartHotkey => {
                self.listening_hotkey = Some(RecHotkeyTarget::StartStop);
                self.keybind_guard = KeybindCaptureGuard::acquire();
            }
            ShotAct::ListenPauseHotkey => {
                self.listening_hotkey = Some(RecHotkeyTarget::PauseResume);
                self.keybind_guard = KeybindCaptureGuard::acquire();
            }
            ShotAct::ResetRecHotkeys => {
                self.listening_hotkey = None;
                self.keybind_guard = None;
                self.rec_start_hotkey = "F9".into();
                self.rec_pause_hotkey = "F10".into();
                self.save_rec_hotkeys();
            }
            ShotAct::QaPlayVideo => {
                if let StudioPhase::QuickAccessRecording { ref res, .. } = self.phase {
                    if !win32_shell::launch_aura_app("AuraPlayer.exe", Some(&res.path.to_string_lossy())) {
                        win32_shell::launch_target(&res.path.to_string_lossy(), "");
                    }
                }
                self.hide_and_exit();
                return;
            }
            ShotAct::QaCopyFile => {
                if let StudioPhase::QuickAccessRecording { ref res, .. } = self.phase {
                    let _ = win32_shell::copy_file_to_clipboard(&res.path);
                }
                self.hide_and_exit();
                return;
            }
            ShotAct::ShareAura => {
                let mut exit_after = false;
                let share_path: Option<PathBuf> = match &self.phase {
                    StudioPhase::QuickAccessRecording { res, .. } => {
                        exit_after = true;
                        Some(res.path.clone())
                    }
                    StudioPhase::QuickAccessPhoto { saved_path, img_w, img_h, img_bgra, .. } => {
                        exit_after = true;
                        if let Some(p) = saved_path.as_ref().filter(|p| p.exists()) {
                            Some(p.clone())
                        } else {
                            let tmp_dir = std::env::temp_dir().join("AuraShare_Export");
                            let _ = std::fs::create_dir_all(&tmp_dir);
                            let out = tmp_dir.join(format!("AuraShot_{}.png", timestamp_secs()));
                            save_bgra_png(&out, *img_w, *img_h, img_bgra).then_some(out)
                        }
                    }
                    StudioPhase::Pinned { img_w, img_h, img_bgra, .. } => {
                        let tmp_dir = std::env::temp_dir().join("AuraShare_Export");
                        let _ = std::fs::create_dir_all(&tmp_dir);
                        let out = tmp_dir.join(format!("AuraShot_{}.png", timestamp_secs()));
                        save_bgra_png(&out, *img_w, *img_h, img_bgra).then_some(out)
                    }
                    StudioPhase::Editor => {
                        exit_after = true;
                        let sel = self.effective_sel();
                        let (cw, ch, cropped) = bake_composition_bgra(
                            &mut self.gpu,
                            self.sw,
                            self.sh,
                            &self.desktop_bgra,
                            sel,
                            &self.marks,
                            self.beautify,
                        );
                        let tmp_dir = std::env::temp_dir().join("AuraShare_Export");
                        let _ = std::fs::create_dir_all(&tmp_dir);
                        let out = tmp_dir.join(format!("AuraShot_{}.png", timestamp_secs()));
                        save_bgra_png(&out, cw, ch, &cropped).then_some(out)
                    }
                    _ => None,
                };
                if let Some(p) = share_path {
                    let _ = aura_os::aura_share::enqueue_share_request(&[p], None, "AuraShot");
                }
                if exit_after {
                    self.hide_and_exit();
                    return;
                }
            }
            ShotAct::QaOpenFolder => {
                match &mut self.phase {
                    StudioPhase::QuickAccessPhoto { saved_path, img_w, img_h, img_bgra, .. } => {
                        if saved_path.is_none() {
                            let out = aura_shots_dir().join(format!("AuraShot_{}.png", timestamp_secs()));
                            if save_bgra_png(&out, *img_w, *img_h, img_bgra) {
                                *saved_path = Some(out);
                            }
                        }
                        if let Some(p) = saved_path {
                            win32_shell::open_folder_select_file(p);
                        }
                    }
                    StudioPhase::QuickAccessRecording { res, .. } => {
                        win32_shell::open_folder_select_file(&res.path);
                    }
                    _ => {}
                }
                self.hide_and_exit();
                return;
            }
            ShotAct::CloseExit => {
                self.hide_and_exit();
                return;
            }
        }
        self.redraw();
    }

    fn redraw(&mut self) {
        let mut hits = Vec::new();
        match &self.phase {
            StudioPhase::Editor => {
                let sw = self.sw;
                let sh = self.sh;
                let bgra = &self.preview_bgra;
                let sel = self.selection;
                let snap_r = self.hovered_snap_window.as_ref().map(|(t, r)| (t.as_str(), *r));
                let mode = self.mode;
                let tool = self.tool;
                let color_idx = self.color_idx;
                let size_tier = self.size_tier;
                let beautify = self.beautify;
                let timer_secs = self.timer_secs;
                let window_snap = self.window_snap;
                let marks = &self.marks;
                let edit_txt = self.editing_text.as_ref();
                let d0 = self.drag_mark_start;
                let d1 = self.drag_mark_cur;
                let stroke = &self.active_stroke;
                let mp4_fps = self.rec_mp4_fps;
                let gif_fps = self.rec_gif_fps;
                let qual = self.rec_quality;
                let rec_res = self.resolution_cycle_label();
                let sys_a = self.rec_sys_audio;
                let mic_a = self.rec_mic_audio;
                let cur_on = self.rec_cursor;
                let clk_on = self.rec_clicks;
                let rec_sk = &self.rec_start_hotkey;
                let rec_pk = &self.rec_pause_hotkey;
                let listening = self.listening_hotkey;
                let hov = self.hovered_id.as_deref();

                self.surf.draw(&mut self.gpu, |ctx| {
                    render_editor_ui(
                        ctx,
                        sw,
                        sh,
                        bgra,
                        sel,
                        snap_r,
                        mode,
                        tool,
                        color_idx,
                        size_tier,
                        beautify,
                        timer_secs,
                        window_snap,
                        marks,
                        edit_txt,
                        d0,
                        d1,
                        stroke,
                        mp4_fps,
                        gif_fps,
                        qual,
                        rec_res,
                        sys_a,
                        mic_a,
                        cur_on,
                        clk_on,
                        rec_sk,
                        rec_pk,
                        listening,
                        hov,
                        &mut hits,
                    );
                });
            }
            StudioPhase::Countdown { remaining_secs, .. } => {
                let rem = *remaining_secs;
                let hov = self.hovered_id.as_deref();
                self.surf.draw(&mut self.gpu, |ctx| {
                    render_countdown_ui(ctx, 176.0, 176.0, rem, hov, &mut hits);
                });
            }
            StudioPhase::Recording { recorder: Some(ref rec), .. } => {
                let elapsed = rec.elapsed_ms();
                let paused = rec.is_paused();
                let peak = rec.audio_peak();
                let pulse = self.pulse_phase;
                let sk = &self.rec_start_hotkey;
                let pk = &self.rec_pause_hotkey;
                let subtle = self.subtle_toast_mode;
                let fps = if self.mode == CaptureMode::RecordGif {
                    self.rec_gif_fps
                } else {
                    self.rec_mp4_fps
                };
                let qual_lbl = self.rec_quality.label();
                let mic_on = self.rec_mic_audio && self.mode != CaptureMode::RecordGif;
                let hov = self.hovered_id.as_deref();
                self.surf.draw(&mut self.gpu, |ctx| {
                    if subtle {
                        render_subtle_game_toast_ui(
                            ctx, 310.0, 52.0, paused, pulse, fps, qual_lbl, mic_on, sk, pk, &mut hits,
                        );
                    } else {
                        render_recording_pill_ui(ctx, 468.0, 52.0, elapsed, paused, peak, pulse, sk, pk, hov, &mut hits);
                    }
                });
            }
            StudioPhase::Recording { recorder: None, .. } => {}
            StudioPhase::QuickAccessPhoto { saved_path, img_w, img_h, img_bgra, .. } => {
                let saved = saved_path.is_some();
                let iw = *img_w;
                let ih = *img_h;
                let buf = img_bgra;
                let hov = self.hovered_id.as_deref();
                self.surf.draw(&mut self.gpu, |ctx| {
                    render_quick_access_photo_ui(ctx, 348.0, 204.0, saved, iw, ih, buf, hov, &mut hits);
                });
            }
            StudioPhase::QuickAccessRecording { res, .. } => {
                let r = res.clone();
                let hov = self.hovered_id.as_deref();
                self.surf.draw(&mut self.gpu, |ctx| {
                    render_quick_access_rec_ui(ctx, 348.0, 196.0, &r, hov, &mut hits);
                });
            }
            StudioPhase::GameSavedToast { title, subtitle, .. } => {
                let t = title.clone();
                let s = subtitle.clone();
                self.surf.draw(&mut self.gpu, |ctx| {
                    render_game_saved_toast_ui(ctx, 316.0, 54.0, &t, &s, &mut hits);
                });
            }
            StudioPhase::Pinned { img_w, img_h, img_bgra, mouse_inside, .. } => {
                let pw = self.surf.width as f32;
                let ph = self.surf.height as f32;
                let iw = *img_w;
                let ih = *img_h;
                let buf = img_bgra;
                let show_chrome = *mouse_inside;
                let hov = self.hovered_id.as_deref();
                self.surf.draw(&mut self.gpu, |ctx| {
                    render_pinned_ui(ctx, pw, ph, iw, ih, buf, show_chrome, hov, &mut hits);
                });
            }
        }
        self.hits = hits;

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::mem::discriminant(&self.phase).hash(&mut hasher);
        for h in &self.hits {
            h.id.hash(&mut hasher);
            h.label.hash(&mut hasher);
        }
        let sig = hasher.finish();
        if sig != self.last_ui_sig {
            self.last_ui_sig = sig;
            let nodes: Vec<(String, String, f32, f32, f32, f32)> = self
                .hits
                .iter()
                .map(|h| (h.id.clone(), h.label.clone(), h.rect.x, h.rect.y, h.rect.w, h.rect.h))
                .collect();
            agent_bridge::publish_ui_tree("AuraShot", self.hwnd, &nodes);
        }
    }
}

// ==================== UI RENDERERS ====================

fn draw_pill_btn(
    ctx: &mut DrawCtx<'_>,
    r: Rect,
    lbl: &str,
    active: bool,
    primary: bool,
    danger: bool,
    hov: bool,
) {
    let bg = if danger {
        if hov { theme::CORAL } else { theme::CORAL_BG }
    } else if primary {
        if hov { theme::VIOLET_LIGHT } else { theme::VIOLET }
    } else if active {
        theme::VIOLET_TINT
    } else if hov {
        theme::ELEVATED_HOVER
    } else {
        theme::ELEVATED
    };
    let border = if danger {
        theme::CORAL
    } else if primary || active {
        theme::VIOLET_LIGHT
    } else {
        theme::BORDER
    };
    let fg = if danger && !hov {
        theme::CORAL
    } else if active && !primary {
        theme::VIOLET_LIGHT
    } else {
        theme::CRISP_WHITE
    };
    ctx.fill_card(r, 8.0, bg, border);
    ctx.draw_text_center(lbl, r, TextStyle::Small10Bold, fg);
}

#[allow(clippy::too_many_arguments)]
fn render_editor_ui(
    ctx: &mut DrawCtx<'_>,
    sw: u32,
    sh: u32,
    filtered_bgra: &[u8],
    selection: Option<Rect>,
    hovered_snap: Option<(&str, Rect)>,
    mode: CaptureMode,
    tool: ShotTool,
    color_idx: usize,
    size_tier: SizeTier,
    beautify: BeautifyPreset,
    timer_secs: u32,
    window_snap: bool,
    marks: &[ShotMark],
    editing_text: Option<&(f32, f32, String, [u8; 3])>,
    drag_start: Option<(f32, f32)>,
    drag_cur: Option<(f32, f32)>,
    active_stroke: &[(f32, f32)],
    mp4_fps: u32,
    gif_fps: u32,
    rec_quality: RecordingQuality,
    rec_resolution_lbl: &str,
    rec_sys: bool,
    rec_mic: bool,
    rec_cur: bool,
    rec_clk: bool,
    rec_start_hotkey: &str,
    rec_pause_hotkey: &str,
    listening_hotkey: Option<RecHotkeyTarget>,
    hovered_id: Option<&str>,
    hits: &mut Vec<Hit>,
) {
    hits.clear();
    let fw = sw as f32;
    let fh = sh as f32;

    // 1. Live WYSIWYG Background (includes live Pixelate / Blur / Redact / Spotlight pixels!)
    ctx.draw_bgra_live("shot_desk", sw, sh, filtered_bgra, Rect::new(0.0, 0.0, fw, fh));

    // 2. Vector & Markup Layer
    if mode == CaptureMode::Photo {
        for m in marks {
            draw_shot_mark(ctx, m, true);
        }
        let col = SWATCHES[color_idx.min(SWATCHES.len() - 1)].0;
        if let (Some((x0, y0)), Some((x1, y1))) = (drag_start, drag_cur) {
            let sw_px = size_tier.stroke_w();
            match tool {
                ShotTool::Arrow => draw_shot_mark(ctx, &ShotMark::Arrow { x0, y0, x1, y1, color: col, stroke_w: sw_px }, true),
                ShotTool::RectBox => draw_shot_mark(ctx, &ShotMark::Rect { x0, y0, x1, y1, color: col, stroke_w: sw_px }, true),
                ShotTool::Ellipse => draw_shot_mark(ctx, &ShotMark::Ellipse { x0, y0, x1, y1, color: col, stroke_w: sw_px }, true),
                ShotTool::Spotlight => draw_shot_mark(ctx, &ShotMark::Spotlight { x0, y0, x1, y1 }, true),
                ShotTool::Pixelate => draw_shot_mark(ctx, &ShotMark::Pixelate { x0, y0, x1, y1, block: size_tier.mosaic_block() }, true),
                ShotTool::Blur => draw_shot_mark(ctx, &ShotMark::Blur { x0, y0, x1, y1, radius: size_tier.blur_radius() }, true),
                ShotTool::Redact => draw_shot_mark(ctx, &ShotMark::Redact { x0, y0, x1, y1 }, true),
                _ => {}
            }
        }
        if active_stroke.len() >= 2 {
            draw_shot_mark(
                ctx,
                &ShotMark::Stroke {
                    pts: active_stroke.to_vec(),
                    color: if tool == ShotTool::Highlighter { [250, 204, 21] } else { col },
                    stroke_w: if tool == ShotTool::Highlighter { 18.0 } else { size_tier.stroke_w() },
                    highlight: tool == ShotTool::Highlighter,
                },
                true,
            );
        }
        if let Some((tx, ty, txt, col)) = editing_text {
            let preview_txt = format!("{}|", txt);
            draw_shot_mark(ctx, &ShotMark::TextBox { x: *tx, y: *ty, text: preview_txt, color: *col }, true);
        }
    }

    // 3. Dark Shroud & Active Selection or Window Snap Outline
    let active_frame = selection
        .filter(|r| r.w > 4.0 && r.h > 4.0)
        .or_else(|| hovered_snap.map(|(_, r)| r));
    let dim = theme::rgba(8, 8, 14, 0.56);
    if let Some(s) = active_frame {
        ctx.fill_rrect(Rect::new(0.0, 0.0, fw, s.y.max(0.0)), 0.0, dim);
        ctx.fill_rrect(Rect::new(0.0, s.y + s.h, fw, (fh - (s.y + s.h)).max(0.0)), 0.0, dim);
        ctx.fill_rrect(Rect::new(0.0, s.y, s.x.max(0.0), s.h), 0.0, dim);
        ctx.fill_rrect(Rect::new(s.x + s.w, s.y, (fw - (s.x + s.w)).max(0.0), s.h), 0.0, dim);

        let frame_col = if mode == CaptureMode::Photo { theme::VIOLET_LIGHT } else { theme::CORAL };
        ctx.stroke_rrect(s, 3.0, frame_col, 2.2);

        if selection.is_some() {
            // 8 resize handles (4 corners + 4 midpoints)
            let mx = s.x + s.w * 0.5;
            let my = s.y + s.h * 0.5;
            for (hx, hy) in [
                (s.x, s.y),
                (mx, s.y),
                (s.x + s.w, s.y),
                (s.x + s.w, my),
                (s.x + s.w, s.y + s.h),
                (mx, s.y + s.h),
                (s.x, s.y + s.h),
                (s.x, my),
            ] {
                ctx.fill_circle(hx, hy, 4.5, theme::CRISP_WHITE);
                ctx.stroke_circle(hx, hy, 4.5, frame_col, 1.8);
            }
        }

        // Dimensions / Beautifier badge above selection
        let badge_txt = if let Some((wt, _)) = hovered_snap.filter(|_| selection.is_none()) {
            format!("Ventana: {} ({}×{})", wt.chars().take(26).collect::<String>(), s.w.round() as i32, s.h.round() as i32)
        } else if mode == CaptureMode::Photo && beautify != BeautifyPreset::None {
            format!("{} × {} px · {}", s.w.round() as i32, s.h.round() as i32, beautify.label())
        } else {
            format!("{} × {} px", s.w.round() as i32, s.h.round() as i32)
        };
        let bw = (badge_txt.len() as f32 * 6.8 + 20.0).clamp(112.0, 320.0);
        let dim_pill = Rect::new(s.x.clamp(8.0, (fw - bw - 8.0).max(8.0)), (s.y - 30.0).max(60.0), bw, 24.0);
        ctx.fill_card(dim_pill, 7.0, theme::rgba(14, 14, 22, 0.92), theme::VIOLET_BORDER);
        ctx.draw_text_center(&badge_txt, dim_pill, TextStyle::Mono11Med, theme::CRISP_WHITE);
    } else {
        ctx.fill_rrect(Rect::new(0.0, 0.0, fw, fh), 0.0, theme::rgba(8, 8, 14, 0.42));
    }

    // 4. CleanShot Top Switcher Pill (Centered at Top)
    let top_w = 576.0f32.min(fw - 24.0);
    let top_r = Rect::new((fw - top_w) * 0.5, 14.0, top_w, 40.0);
    ctx.fill_card(top_r, 14.0, theme::rgba(16, 16, 25, 0.95), theme::BORDER_STRONG);

    let top_items: [(&str, &str, f32, ShotAct, bool, bool); 6] = [
        ("m_pic", "Captura", 84.0, ShotAct::SetMode(CaptureMode::Photo), mode == CaptureMode::Photo, false),
        ("m_mp4", "● Video MP4", 104.0, ShotAct::SetMode(CaptureMode::RecordMp4), mode == CaptureMode::RecordMp4, true),
        ("m_gif", "GIF", 64.0, ShotAct::SetMode(CaptureMode::RecordGif), mode == CaptureMode::RecordGif, false),
        ("m_win", "Ventana", 84.0, ShotAct::ToggleWindowSnap, window_snap, false),
        ("m_full", "Completa", 84.0, ShotAct::FullScreenSel, false, false),
        (
            "m_tmr",
            match timer_secs { 3 => "⏱ 3s", 5 => "⏱ 5s", _ => "⏱ 0s" },
            66.0,
            ShotAct::CycleTimer,
            timer_secs > 0,
            false,
        ),
    ];
    let mut tx = top_r.x + 8.0;
    for (id, lbl, iw, act, actv, is_rec_tab) in top_items {
        let ir = Rect::new(tx, top_r.y + 6.0, iw, 28.0);
        draw_pill_btn(
            ctx,
            ir,
            lbl,
            actv,
            actv && !is_rec_tab,
            is_rec_tab && actv,
            hovered_id == Some(id),
        );
        hits.push(Hit { id: id.into(), label: lbl.into(), rect: ir, act });
        tx += iw + 6.0;
    }
    let close_r = Rect::new(top_r.x + top_r.w - 34.0, top_r.y + 6.0, 26.0, 28.0);
    draw_pill_btn(ctx, close_r, "×", false, false, true, hovered_id == Some("m_cls"));
    hits.push(Hit { id: "m_cls".into(), label: "Cerrar".into(), rect: close_r, act: ShotAct::CloseExit });

    // 5. Bottom Floating CleanShot Studio Bar
    if mode == CaptureMode::Photo {
        let bar_w = 878.0f32.min(fw - 24.0);
        let bar_h = 84.0f32;
        let (bx, by) = if let Some(s) = selection.filter(|r| r.w > 24.0 && r.h > 24.0) {
            let x = (s.x + (s.w - bar_w) * 0.5).clamp(12.0, (fw - bar_w - 12.0).max(12.0));
            let y = if s.y + s.h + bar_h + 16.0 < fh {
                s.y + s.h + 10.0
            } else {
                (s.y - bar_h - 10.0).max(64.0)
            };
            (x, y)
        } else {
            ((fw - bar_w) * 0.5, fh - bar_h - 24.0)
        };

        let bar = Rect::new(bx, by, bar_w, bar_h);
        ctx.fill_card(bar, 15.0, theme::rgba(16, 16, 25, 0.96), theme::BORDER_STRONG);

        // Row 1: All CleanShot Annotation + Privacy Censorship Tools
        let row1: [(&str, &str, f32, ShotTool); 12] = [
            ("t_reg", "Región", 62.0, ShotTool::RegionSelect),
            ("t_arr", "Flecha", 62.0, ShotTool::Arrow),
            ("t_rct", "Cuadro", 62.0, ShotTool::RectBox),
            ("t_ell", "Elipse", 58.0, ShotTool::Ellipse),
            ("t_stp", "Paso 1·2", 72.0, ShotTool::StepBadge),
            ("t_txt", "Texto", 56.0, ShotTool::TextBox),
            ("t_spt", "Foco", 52.0, ShotTool::Spotlight),
            ("t_pix", "Pixelar", 64.0, ShotTool::Pixelate),
            ("t_blr", "Blur", 52.0, ShotTool::Blur),
            ("t_red", "Censurar", 74.0, ShotTool::Redact),
            ("t_hl", "Resaltar", 70.0, ShotTool::Highlighter),
            ("t_pen", "Pluma", 60.0, ShotTool::Pen),
        ];
        let mut rx = bx + 10.0;
        let ry1 = by + 8.0;
        for (id, lbl, iw, t) in row1 {
            let ir = Rect::new(rx, ry1, iw, 28.0);
            draw_pill_btn(ctx, ir, lbl, tool == t, false, false, hovered_id == Some(id));
            hits.push(Hit { id: id.into(), label: lbl.into(), rect: ir, act: ShotAct::SetTool(t) });
            rx += iw + 6.0;
        }

        // Row 2: Color Swatches + Size + Beautify + Undo/Redo + Actions (OCR, Pin, Save, Copy)
        let ry2 = by + 44.0;
        let mut cx2 = bx + 12.0;
        for (si, (rgb, name)) in SWATCHES.iter().enumerate() {
            let sw_r = Rect::new(cx2, ry2 + 4.0, 22.0, 22.0);
            let sc = theme::rgb(rgb[0], rgb[1], rgb[2]);
            ctx.fill_circle(sw_r.x + 11.0, sw_r.y + 11.0, 8.5, sc);
            if color_idx == si {
                ctx.stroke_circle(sw_r.x + 11.0, sw_r.y + 11.0, 10.5, theme::CRISP_WHITE, 2.0);
            }
            hits.push(Hit {
                id: format!("sw_{}", si),
                label: (*name).into(),
                rect: sw_r,
                act: ShotAct::SetColorIdx(si),
            });
            cx2 += 26.0;
        }
        cx2 += 6.0;

        let actions_r2: [(&str, &str, f32, ShotAct, bool, bool); 10] = [
            ("a_sz", size_tier.label(), 36.0, ShotAct::CycleSize, false, false),
            ("a_bg", beautify.label(), 98.0, ShotAct::CycleBeautify, beautify != BeautifyPreset::None, false),
            ("a_und", "↶", 34.0, ShotAct::Undo, false, false),
            ("a_red", "↷", 34.0, ShotAct::Redo, false, false),
            ("a_ocr", "OCR", 52.0, ShotAct::OcrCopy, false, false),
            ("a_pin", "Fijar", 56.0, ShotAct::PinShot, false, false),
            ("a_shr", "Compartir", 76.0, ShotAct::ShareAura, false, false),
            ("a_sav", "Guardar", 70.0, ShotAct::SavePng, false, false),
            ("a_cpy", "Copiar ✓", 78.0, ShotAct::CopyShot, true, false),
            ("a_rgo", "● Grabar", 76.0, ShotAct::StartRecording, false, true),
        ];
        for (id, lbl, iw, act, primary, danger) in actions_r2 {
            let ir = Rect::new(cx2, ry2 + 1.0, iw, 30.0);
            draw_pill_btn(ctx, ir, lbl, primary, primary, danger, hovered_id == Some(id));
            hits.push(Hit { id: id.into(), label: lbl.into(), rect: ir, act });
            cx2 += iw + 6.0;
        }
    } else {
        // Pre-Recording Studio Bar (MP4 / GIF + Resolution + Quality + Audio/Mic + Customizable Direct Hotkeys)
        let bar_w = 860.0f32.min(fw - 24.0);
        let bar_h = 84.0f32;
        let (bx, by) = if let Some(s) = selection.filter(|r| r.w > 24.0 && r.h > 24.0) {
            let x = (s.x + (s.w - bar_w) * 0.5).clamp(12.0, (fw - bar_w - 12.0).max(12.0));
            let y = if s.y + s.h + bar_h + 16.0 < fh {
                s.y + s.h + 10.0
            } else {
                (s.y - bar_h - 10.0).max(64.0)
            };
            (x, y)
        } else {
            ((fw - bar_w) * 0.5, fh - bar_h - 24.0)
        };
        let bar = Rect::new(bx, by, bar_w, bar_h);
        ctx.fill_card(bar, 14.0, theme::rgba(16, 16, 25, 0.96), theme::CORAL);

        let is_gif = mode == CaptureMode::RecordGif;
        let fps_lbl = if is_gif { format!("{} FPS", gif_fps) } else { format!("{} FPS", mp4_fps) };
        let rec_items: [(&str, String, f32, ShotAct, bool, bool); 8] = [
            ("r_fps", fps_lbl, 72.0, ShotAct::CycleRecFps, true, false),
            ("r_ql", rec_quality.label().into(), 78.0, ShotAct::CycleRecQuality, true, false),
            ("r_res", rec_resolution_lbl.into(), 66.0, ShotAct::CycleRecResolution, true, false),
            ("r_sys", if rec_sys && !is_gif { "🔊 Sistema".into() } else { "🔇 Sistema".into() }, 94.0, ShotAct::ToggleRecSysAudio, rec_sys && !is_gif, false),
            ("r_mic", if rec_mic && !is_gif { "🎤 Mic ON".into() } else { "🎤 Mic OFF".into() }, 94.0, ShotAct::ToggleRecMicAudio, rec_mic && !is_gif, false),
            ("r_cur", if rec_cur { "Cursor ✓".into() } else { "Sin cursor".into() }, 86.0, ShotAct::ToggleRecCursor, rec_cur, false),
            ("r_clk", if rec_clk { "✦ Clics ON".into() } else { "✦ Clics OFF".into() }, 96.0, ShotAct::ToggleRecClicks, rec_clk, false),
            ("r_go", if timer_secs > 0 { format!("● Grabar ({}s)", timer_secs) } else { "● Iniciar Grabación".into() }, 152.0, ShotAct::StartRecording, false, true),
        ];
        let mut rx = bx + 10.0;
        for (id, lbl, iw, act, actv, start_btn) in rec_items {
            let ir = Rect::new(rx, by + 8.0, iw, 30.0);
            draw_pill_btn(
                ctx,
                ir,
                &lbl,
                actv,
                start_btn,
                start_btn && hovered_id != Some(id),
                hovered_id == Some(id),
            );
            hits.push(Hit { id: id.into(), label: lbl, rect: ir, act });
            rx += iw + 7.0;
        }

        // Row 2: Customizable Direct Record / Stop & Pause Keybinds
        let ry2 = by + 44.0;
        ctx.draw_text("Atajos globales:", Rect::new(bx + 14.0, ry2 + 6.0, 108.0, 18.0), TextStyle::Small10Bold, theme::TEXT_TERTIARY);
        let listen_start = listening_hotkey == Some(RecHotkeyTarget::StartStop);
        let listen_pause = listening_hotkey == Some(RecHotkeyTarget::PauseResume);
        let hk1_lbl = if listen_start {
            "Pulsa una tecla... (ESC cancelar)".to_string()
        } else {
            format!("Grabar / Detener: {}", rec_start_hotkey)
        };
        let hk2_lbl = if listen_pause {
            "Pulsa una tecla... (ESC cancelar)".to_string()
        } else {
            format!("Pausar / Reanudar: {}", rec_pause_hotkey)
        };
        let hk1_r = Rect::new(bx + 124.0, ry2 + 1.0, 260.0, 28.0);
        draw_pill_btn(ctx, hk1_r, &hk1_lbl, listen_start, false, listen_start, hovered_id == Some("r_hk1"));
        hits.push(Hit { id: "r_hk1".into(), label: hk1_lbl, rect: hk1_r, act: ShotAct::ListenStartHotkey });

        let hk2_r = Rect::new(hk1_r.x + hk1_r.w + 8.0, ry2 + 1.0, 260.0, 28.0);
        draw_pill_btn(ctx, hk2_r, &hk2_lbl, listen_pause, false, listen_pause, hovered_id == Some("r_hk2"));
        hits.push(Hit { id: "r_hk2".into(), label: hk2_lbl, rect: hk2_r, act: ShotAct::ListenPauseHotkey });

        let rst_r = Rect::new(hk2_r.x + hk2_r.w + 8.0, ry2 + 1.0, 148.0, 28.0);
        draw_pill_btn(ctx, rst_r, "Restaurar F9/F10", false, false, false, hovered_id == Some("r_rst"));
        hits.push(Hit { id: "r_rst".into(), label: "Restaurar F9/F10".into(), rect: rst_r, act: ShotAct::ResetRecHotkeys });
    }
}

fn draw_shot_mark(ctx: &mut DrawCtx<'_>, m: &ShotMark, editing_guides: bool) {
    match m {
        ShotMark::Rect { x0, y0, x1, y1, color, stroke_w } => {
            let r = Rect::new(x0.min(*x1), y0.min(*y1), (x1 - x0).abs().max(2.0), (y1 - y0).abs().max(2.0));
            ctx.stroke_rrect(r, 4.0, theme::rgb(color[0], color[1], color[2]), *stroke_w);
        }
        ShotMark::Ellipse { x0, y0, x1, y1, color, stroke_w } => {
            let r = Rect::new(x0.min(*x1), y0.min(*y1), (x1 - x0).abs().max(2.0), (y1 - y0).abs().max(2.0));
            ctx.stroke_ellipse(r, theme::rgb(color[0], color[1], color[2]), *stroke_w);
        }
        ShotMark::Arrow { x0, y0, x1, y1, color, stroke_w } => {
            let col = theme::rgb(color[0], color[1], color[2]);
            ctx.draw_line(*x0, *y0, *x1, *y1, col, *stroke_w);
            let ang = (y1 - y0).atan2(x1 - x0);
            let head = 13.0 + stroke_w * 1.4;
            ctx.draw_line(*x1, *y1, x1 + head * (ang + 2.62).cos(), y1 + head * (ang + 2.62).sin(), col, *stroke_w);
            ctx.draw_line(*x1, *y1, x1 + head * (ang - 2.62).cos(), y1 + head * (ang - 2.62).sin(), col, *stroke_w);
        }
        ShotMark::StepBadge { x, y, num, color } => {
            let fill = theme::rgb(color[0], color[1], color[2]);
            ctx.fill_circle(*x + 1.5, *y + 2.0, 14.5, theme::rgba(8, 8, 14, 0.45));
            ctx.fill_circle(*x, *y, 14.0, fill);
            ctx.stroke_circle(*x, *y, 14.0, theme::CRISP_WHITE, 1.8);
            let txt = num.to_string();
            let fg = if color[0] > 210 && color[1] > 170 { theme::DARK_INK } else { theme::CRISP_WHITE };
            ctx.draw_text_center(&txt, Rect::new(x - 14.0, y - 14.0, 28.0, 28.0), TextStyle::Mono12Bold, fg);
        }
        ShotMark::TextBox { x, y, text, color } => {
            let tw = (text.chars().count().max(2) as f32 * 7.6 + 20.0).clamp(64.0, 480.0);
            let box_r = Rect::new(*x, *y, tw, 28.0);
            ctx.fill_card(box_r, 8.0, theme::rgba(14, 14, 22, 0.88), theme::rgb(color[0], color[1], color[2]));
            ctx.draw_text_center(text, box_r, TextStyle::Body12Semi, theme::rgb(color[0], color[1], color[2]));
        }
        ShotMark::Pixelate { x0, y0, x1, y1, .. }
        | ShotMark::Blur { x0, y0, x1, y1, .. }
        | ShotMark::Redact { x0, y0, x1, y1 } => {
            if editing_guides {
                let r = Rect::new(x0.min(*x1), y0.min(*y1), (x1 - x0).abs().max(4.0), (y1 - y0).abs().max(4.0));
                let col = match m {
                    ShotMark::Pixelate { .. } => theme::AMBER,
                    ShotMark::Blur { .. } => theme::BLUE,
                    _ => theme::CORAL,
                };
                ctx.stroke_rrect(r, 3.0, theme::with_alpha(col, 0.72), 1.4);
            }
        }
        ShotMark::Spotlight { x0, y0, x1, y1 } => {
            if editing_guides {
                let r = Rect::new(x0.min(*x1), y0.min(*y1), (x1 - x0).abs().max(4.0), (y1 - y0).abs().max(4.0));
                ctx.stroke_rrect(r, 4.0, theme::rgba(250, 204, 21, 0.75), 1.5);
            }
        }
        ShotMark::Stroke { pts, color, stroke_w, highlight } => {
            let col = theme::rgba(color[0], color[1], color[2], if *highlight { 0.34 } else { 0.96 });
            for pair in pts.windows(2) {
                ctx.draw_line(pair[0].0, pair[0].1, pair[1].0, pair[1].1, col, *stroke_w);
            }
        }
    }
}

fn render_countdown_ui(
    ctx: &mut DrawCtx<'_>,
    w: f32,
    h: f32,
    rem: u32,
    _hov: Option<&str>,
    hits: &mut Vec<Hit>,
) {
    hits.clear();
    let cx = w * 0.5;
    let cy = h * 0.5;
    ctx.fill_circle(cx, cy, 74.0, theme::rgba(16, 16, 25, 0.94));
    ctx.stroke_circle(cx, cy, 74.0, theme::CORAL, 3.0);
    ctx.draw_text_center(&rem.to_string(), Rect::new(0.0, 26.0, w, 92.0), TextStyle::HeroTemp34Bold, theme::CRISP_WHITE);
    ctx.draw_text_center("ESC cancelar", Rect::new(0.0, h - 42.0, w, 20.0), TextStyle::Small9Reg, theme::TEXT_SECONDARY);
}

#[allow(clippy::too_many_arguments)]
fn render_subtle_game_toast_ui(
    ctx: &mut DrawCtx<'_>,
    w: f32,
    h: f32,
    paused: bool,
    pulse_phase: f32,
    fps: u32,
    qual_lbl: &str,
    mic_on: bool,
    start_hotkey: &str,
    pause_hotkey: &str,
    hits: &mut Vec<Hit>,
) {
    hits.clear();
    let card = Rect::new(1.5, 1.5, w - 3.0, h - 3.0);
    let border = if paused { theme::AMBER } else { theme::rgba(255, 255, 255, 0.16) };
    ctx.fill_card(card, 14.0, theme::rgba(12, 12, 18, 0.88), border);

    let pulse = 0.55 + 0.45 * pulse_phase.sin();
    let dot_col = if paused { theme::AMBER } else { theme::rgba(242, 68, 92, pulse) };
    ctx.fill_circle(22.0, h * 0.5, 5.5, dot_col);

    let line1 = if paused {
        "⏸ Grabación en pausa".to_string()
    } else {
        format!("Grabando · {} FPS · {}", fps, qual_lbl)
    };
    let mic_lbl = if mic_on { "Mic ON" } else { "Mic OFF" };
    let line2 = format!("{} detener · {} pausar · {}", start_hotkey, pause_hotkey, mic_lbl);
    ctx.draw_text(&line1, Rect::new(36.0, 8.0, w - 48.0, 18.0), TextStyle::Body12Semi, theme::CRISP_WHITE);
    ctx.draw_text(&line2, Rect::new(36.0, 27.0, w - 48.0, 16.0), TextStyle::Small9Reg, theme::TEXT_SECONDARY);
}

fn render_game_saved_toast_ui(
    ctx: &mut DrawCtx<'_>,
    w: f32,
    h: f32,
    title: &str,
    subtitle: &str,
    hits: &mut Vec<Hit>,
) {
    hits.clear();
    let card = Rect::new(1.5, 1.5, w - 3.0, h - 3.0);
    ctx.fill_card(card, 14.0, theme::rgba(14, 24, 20, 0.92), theme::EMERALD);
    ctx.fill_circle(22.0, h * 0.5, 5.5, theme::EMERALD);
    ctx.draw_text(title, Rect::new(36.0, 9.0, w - 48.0, 18.0), TextStyle::Body12Semi, theme::CRISP_WHITE);
    ctx.draw_text(subtitle, Rect::new(36.0, 29.0, w - 48.0, 16.0), TextStyle::Small9Reg, theme::TEXT_SECONDARY);
}

#[allow(clippy::too_many_arguments)]
fn render_recording_pill_ui(
    ctx: &mut DrawCtx<'_>,
    w: f32,
    h: f32,
    elapsed_ms: u64,
    paused: bool,
    audio_peak: f32,
    pulse_phase: f32,
    start_hotkey: &str,
    pause_hotkey: &str,
    hovered_id: Option<&str>,
    hits: &mut Vec<Hit>,
) {
    hits.clear();
    let card = Rect::new(2.0, 2.0, w - 4.0, h - 4.0);
    ctx.fill_card(card, 16.0, theme::rgba(16, 16, 25, 0.96), if paused { theme::AMBER } else { theme::BORDER_STRONG });

    let pulse = 0.55 + 0.45 * pulse_phase.sin();
    let dot_col = if paused { theme::AMBER } else { theme::rgba(242, 68, 92, pulse) };
    ctx.fill_circle(22.0, h * 0.5, 6.0, dot_col);
    ctx.draw_text(&format_mm_ss(elapsed_ms), Rect::new(36.0, 14.0, 58.0, 24.0), TextStyle::Mono12Bold, theme::CRISP_WHITE);

    // 6-bar Live Audio VU Meter
    for bi in 0..6usize {
        let thresh = (bi as f32 + 0.5) / 6.0;
        let bar_h = 6.0 + (bi as f32) * 2.4;
        let lit = !paused && audio_peak >= thresh * 0.45;
        let bc = if !lit {
            theme::ELEVATED
        } else if bi >= 4 {
            theme::AMBER
        } else {
            theme::EMERALD
        };
        ctx.fill_rrect(Rect::new(98.0 + bi as f32 * 5.5, h * 0.5 - bar_h * 0.5, 4.0, bar_h), 2.0, bc);
    }

    let pause_r = Rect::new(140.0, 11.0, 140.0, 30.0);
    let pause_lbl = if paused {
        format!("▶ Reanudar [{}]", pause_hotkey)
    } else {
        format!("⏸ Pausar [{}]", pause_hotkey)
    };
    draw_pill_btn(ctx, pause_r, &pause_lbl, paused, false, false, hovered_id == Some("rec_pause"));
    hits.push(Hit { id: "rec_pause".into(), label: pause_lbl, rect: pause_r, act: ShotAct::TogglePauseRec });

    let stop_r = Rect::new(288.0, 11.0, 134.0, 30.0);
    let stop_lbl = format!("■ Detener [{}]", start_hotkey);
    draw_pill_btn(ctx, stop_r, &stop_lbl, true, false, true, hovered_id == Some("rec_stop"));
    hits.push(Hit { id: "rec_stop".into(), label: stop_lbl, rect: stop_r, act: ShotAct::StopRecording });

    let cls_r = Rect::new(430.0, 11.0, 28.0, 30.0);
    draw_pill_btn(ctx, cls_r, "×", false, false, false, hovered_id == Some("rec_x"));
    hits.push(Hit { id: "rec_x".into(), label: "Cancelar".into(), rect: cls_r, act: ShotAct::CancelRecording });
}

#[allow(clippy::too_many_arguments)]
fn render_quick_access_photo_ui(
    ctx: &mut DrawCtx<'_>,
    w: f32,
    h: f32,
    saved: bool,
    img_w: u32,
    img_h: u32,
    img_bgra: &[u8],
    hovered_id: Option<&str>,
    hits: &mut Vec<Hit>,
) {
    hits.clear();
    let card = Rect::new(2.0, 2.0, w - 4.0, h - 4.0);
    ctx.fill_card(card, 16.0, theme::rgba(16, 16, 25, 0.96), theme::BORDER_STRONG);

    let thumb_r = Rect::new(12.0, 12.0, w - 24.0, 134.0);
    let _mask = ctx.push_rrect_mask_layer(thumb_r, thumb_r, 10.0, 1.0);
    ctx.draw_bgra_live_cover("qa_thumb", img_w, img_h, img_bgra, thumb_r);
    if _mask.is_some() {
        ctx.pop_layer();
    }
    ctx.stroke_rrect(thumb_r, 10.0, theme::BORDER, 1.0);

    let dim_tag = Rect::new(20.0, 116.0, 106.0, 22.0);
    ctx.fill_rrect(dim_tag, 6.0, theme::rgba(12, 12, 18, 0.84));
    ctx.draw_text_center(&format!("{} × {}", img_w, img_h), dim_tag, TextStyle::Small9Reg, theme::CRISP_WHITE);

    let btns: [(&str, &str, f32, ShotAct, bool, bool); 6] = [
        ("qa_cpy", "Copiar", 56.0, ShotAct::CopyShot, true, false),
        ("qa_shr", "Compartir", 68.0, ShotAct::ShareAura, false, false),
        ("qa_sav", if saved { "Guardado" } else { "Guardar" }, 62.0, ShotAct::SavePng, false, false),
        ("qa_pin", "Fijar", 42.0, ShotAct::PinShot, false, false),
        ("qa_dir", "Carpeta", 50.0, ShotAct::QaOpenFolder, false, false),
        ("qa_x", "×", 26.0, ShotAct::CloseExit, false, true),
    ];
    let mut bx = 12.0;
    for (id, lbl, bw, act, prim, dng) in btns {
        let br = Rect::new(bx, h - 42.0, bw, 30.0);
        draw_pill_btn(ctx, br, lbl, prim, prim, dng, hovered_id == Some(id));
        hits.push(Hit { id: id.into(), label: lbl.into(), rect: br, act });
        bx += bw + 4.0;
    }
}

fn render_quick_access_rec_ui(
    ctx: &mut DrawCtx<'_>,
    w: f32,
    h: f32,
    res: &RecordingResult,
    hovered_id: Option<&str>,
    hits: &mut Vec<Hit>,
) {
    hits.clear();
    let card = Rect::new(2.0, 2.0, w - 4.0, h - 4.0);
    ctx.fill_card(card, 16.0, theme::rgba(16, 16, 25, 0.96), theme::BORDER_STRONG);

    let hdr = Rect::new(12.0, 12.0, w - 24.0, 126.0);
    ctx.fill_gradient_rrect(hdr, 12.0, theme::rgba(94, 42, 152, 0.72), theme::rgba(28, 28, 44, 0.94));
    let fmt_str = if res.format == RecordingFormat::Gif { "GIF Animado" } else { "Video MP4 (H.264)" };
    let mb = res.size_bytes as f32 / (1024.0 * 1024.0);
    ctx.draw_text("Grabación lista ✓", Rect::new(26.0, 26.0, w - 52.0, 24.0), TextStyle::Title16Semi, theme::CRISP_WHITE);
    ctx.draw_text(
        &format!("{} · {}", fmt_str, format_mm_ss(res.duration_ms)),
        Rect::new(26.0, 56.0, w - 52.0, 20.0),
        TextStyle::Body12Med,
        theme::TEXT_SECONDARY,
    );
    ctx.draw_text(
        &format!("{}×{} px · {} frames · {:.2} MB", res.width, res.height, res.frames, mb),
        Rect::new(26.0, 82.0, w - 52.0, 18.0),
        TextStyle::Mono11Med,
        theme::VIOLET_LIGHT,
    );
    ctx.draw_text(
        res.path.file_name().and_then(|s| s.to_str()).unwrap_or(""),
        Rect::new(26.0, 106.0, w - 52.0, 16.0),
        TextStyle::Small9Reg,
        theme::TEXT_TERTIARY,
    );

    let btns: [(&str, &str, f32, ShotAct, bool, bool); 5] = [
        ("qr_ply", "▶ Reprod.", 72.0, ShotAct::QaPlayVideo, true, false),
        ("qr_shr", "Compartir", 76.0, ShotAct::ShareAura, false, false),
        ("qr_cpy", "Copiar", 68.0, ShotAct::QaCopyFile, false, false),
        ("qr_dir", "Carpeta", 64.0, ShotAct::QaOpenFolder, false, false),
        ("qr_x", "×", 28.0, ShotAct::CloseExit, false, true),
    ];
    let mut bx = 12.0;
    for (id, lbl, bw, act, prim, dng) in btns {
        let br = Rect::new(bx, h - 42.0, bw, 30.0);
        draw_pill_btn(ctx, br, lbl, prim, prim, dng, hovered_id == Some(id));
        hits.push(Hit { id: id.into(), label: lbl.into(), rect: br, act });
        bx += bw + 4.0;
    }
}

#[allow(clippy::too_many_arguments)]
fn render_pinned_ui(
    ctx: &mut DrawCtx<'_>,
    w: f32,
    h: f32,
    img_w: u32,
    img_h: u32,
    img_bgra: &[u8],
    show_chrome: bool,
    hovered_id: Option<&str>,
    hits: &mut Vec<Hit>,
) {
    hits.clear();
    let full = Rect::new(1.0, 1.0, (w - 2.0).max(1.0), (h - 2.0).max(1.0));
    let _mask = ctx.push_rrect_mask_layer(full, full, 10.0, 1.0);
    ctx.draw_bgra_live("pin_img", img_w, img_h, img_bgra, full);
    if _mask.is_some() {
        ctx.pop_layer();
    }
    ctx.stroke_rrect(full, 10.0, theme::VIOLET_LIGHT, 1.6);

    if show_chrome && w >= 250.0 {
        let btns: [(&str, &str, f32, ShotAct, bool, bool); 4] = [
            ("pn_cpy", "Copiar", 54.0, ShotAct::CopyShot, true, false),
            ("pn_shr", "Compartir", 68.0, ShotAct::ShareAura, false, false),
            ("pn_sav", "Guardar", 60.0, ShotAct::SavePng, false, false),
            ("pn_x", "×", 26.0, ShotAct::CloseExit, false, true),
        ];
        let mut bx = (w - 224.0).max(8.0);
        for (id, lbl, bw, act, prim, dng) in btns {
            let br = Rect::new(bx, 8.0, bw, 24.0);
            draw_pill_btn(ctx, br, lbl, prim, prim, dng, hovered_id == Some(id));
            hits.push(Hit { id: id.into(), label: lbl.into(), rect: br, act });
            bx += bw + 4.0;
        }
    } else if show_chrome && w >= 180.0 {
        let btns: [(&str, &str, f32, ShotAct, bool, bool); 3] = [
            ("pn_cpy", "Copiar", 58.0, ShotAct::CopyShot, true, false),
            ("pn_sav", "Guardar", 64.0, ShotAct::SavePng, false, false),
            ("pn_x", "×", 26.0, ShotAct::CloseExit, false, true),
        ];
        let mut bx = (w - 166.0).max(8.0);
        for (id, lbl, bw, act, prim, dng) in btns {
            let br = Rect::new(bx, 8.0, bw, 24.0);
            draw_pill_btn(ctx, br, lbl, prim, prim, dng, hovered_id == Some(id));
            hits.push(Hit { id: id.into(), label: lbl.into(), rect: br, act });
            bx += bw + 4.0;
        }
    }
}

// ==================== GEOMETRY & INPUT HELPERS ====================

fn hit_test_resize_handle(s: Rect, px: f32, py: f32) -> Option<DragHandle> {
    let r = 10.0;
    let mx = s.x + s.w * 0.5;
    let my = s.y + s.h * 0.5;
    let points = [
        (DragHandle::TopLeft, s.x, s.y),
        (DragHandle::TopRight, s.x + s.w, s.y),
        (DragHandle::BottomRight, s.x + s.w, s.y + s.h),
        (DragHandle::BottomLeft, s.x, s.y + s.h),
        (DragHandle::Top, mx, s.y),
        (DragHandle::Right, s.x + s.w, my),
        (DragHandle::Bottom, mx, s.y + s.h),
        (DragHandle::Left, s.x, my),
    ];
    for (h, hx, hy) in points {
        if (px - hx).abs() <= r && (py - hy).abs() <= r {
            return Some(h);
        }
    }
    if s.contains(px, py) {
        Some(DragHandle::Move)
    } else {
        None
    }
}

fn apply_handle_drag(orig: Rect, handle: DragHandle, dx: f32, dy: f32, max_w: f32, max_h: f32) -> Rect {
    let min_sz = 20.0f32;
    let mut x0 = orig.x;
    let mut y0 = orig.y;
    let mut x1 = orig.x + orig.w;
    let mut y1 = orig.y + orig.h;
    match handle {
        DragHandle::Move => {
            let nx = (x0 + dx).clamp(0.0, (max_w - orig.w).max(0.0));
            let ny = (y0 + dy).clamp(0.0, (max_h - orig.h).max(0.0));
            return Rect::new(nx, ny, orig.w, orig.h);
        }
        DragHandle::TopLeft => {
            x0 = (x0 + dx).clamp(0.0, x1 - min_sz);
            y0 = (y0 + dy).clamp(0.0, y1 - min_sz);
        }
        DragHandle::Top => {
            y0 = (y0 + dy).clamp(0.0, y1 - min_sz);
        }
        DragHandle::TopRight => {
            x1 = (x1 + dx).clamp(x0 + min_sz, max_w);
            y0 = (y0 + dy).clamp(0.0, y1 - min_sz);
        }
        DragHandle::Right => {
            x1 = (x1 + dx).clamp(x0 + min_sz, max_w);
        }
        DragHandle::BottomRight => {
            x1 = (x1 + dx).clamp(x0 + min_sz, max_w);
            y1 = (y1 + dy).clamp(y0 + min_sz, max_h);
        }
        DragHandle::Bottom => {
            y1 = (y1 + dy).clamp(y0 + min_sz, max_h);
        }
        DragHandle::BottomLeft => {
            x0 = (x0 + dx).clamp(0.0, x1 - min_sz);
            y1 = (y1 + dy).clamp(y0 + min_sz, max_h);
        }
        DragHandle::Left => {
            x0 = (x0 + dx).clamp(0.0, x1 - min_sz);
        }
    }
    Rect::new(x0, y0, (x1 - x0).max(min_sz), (y1 - y0).max(min_sz))
}

fn teardown_border_window(border_surf: &mut Option<WindowSurface>, border_hwnd: HWND) {
    *border_surf = None;
    if !border_hwnd.is_invalid() {
        unsafe {
            let _ = DestroyWindow(border_hwnd);
        }
    }
}

unsafe extern "system" fn border_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // WM_NCHITTEST = 0x0084 -> HTTRANSPARENT (-1)
    if msg == 0x0084 {
        return LRESULT(-1);
    }
    // WM_MOUSEACTIVATE = 0x0021 -> MA_NOACTIVATE (3)
    if msg == 0x0021 {
        return LRESULT(3);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn shot_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CLOSE || msg == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }

    // WM_NCHITTEST (0x0084): return HTTRANSPARENT (-1) when showing subtle click-through toast
    if msg == 0x0084 {
        let click_through = SHOT_RT.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|g| {
                    g.as_ref().map(|r| {
                        matches!(r.phase, StudioPhase::GameSavedToast { .. })
                            || (r.subtle_toast_mode && matches!(r.phase, StudioPhase::Recording { .. }))
                    })
                })
                .unwrap_or(false)
        });
        if click_through {
            return LRESULT(-1);
        }
    }

    // WM_MOUSEACTIVATE (0x0021): prevent Recording pill clicks from stealing focus away from user apps
    if msg == 0x0021 {
        let no_activate = SHOT_RT.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|g| g.as_ref().map(|r| matches!(r.phase, StudioPhase::Recording { .. })))
                .unwrap_or(false)
        });
        if no_activate {
            return LRESULT(3); // MA_NOACTIVATE
        }
    }

    let handled = SHOT_RT.with(|cell| {
        let Ok(mut opt) = cell.try_borrow_mut() else { return false };
        let Some(rt) = opt.as_mut() else { return false };

        if rt.wm_rec_toggle != 0 && msg == rt.wm_rec_toggle {
            match rt.phase {
                StudioPhase::Recording { .. } => rt.execute(ShotAct::StopRecording),
                StudioPhase::Editor => rt.execute(ShotAct::StartRecording),
                _ => {}
            }
            return true;
        }
        if rt.wm_rec_pause != 0 && msg == rt.wm_rec_pause {
            if matches!(rt.phase, StudioPhase::Recording { .. }) {
                rt.execute(ShotAct::TogglePauseRec);
            }
            return true;
        }

        match msg {
            0x0312 => {
                // WM_HOTKEY fallback when AuraShell is not running
                if wparam.0 as i32 == HK_STOP_REC {
                    rt.execute(ShotAct::StopRecording);
                    return true;
                }
                if wparam.0 as i32 == HK_PAUSE_REC {
                    rt.execute(ShotAct::TogglePauseRec);
                    return true;
                }
                false
            }
            WM_SETCURSOR => {
                if (lparam.0 & 0xFFFF) as u32 == 1 {
                    let cur = if matches!(rt.phase, StudioPhase::Editor) && rt.hovered_id.is_none() {
                        rt.cursor_cross
                    } else {
                        rt.cursor_arrow
                    };
                    if !cur.is_invalid() {
                        SetCursor(cur);
                        return true;
                    }
                }
                false
            }
            WM_TIMER => {
                let tid = wparam.0;
                if tid == TIMER_REC_HUD {
                    if rt.subtle_toast_mode {
                        if let Some(until) = rt.toast_visible_until {
                            if Instant::now() >= until {
                                rt.toast_visible_until = None;
                                let _ = KillTimer(hwnd, TIMER_REC_HUD);
                                let _ = ShowWindow(hwnd, SW_HIDE);
                                return true;
                            }
                        }
                    }
                    rt.pulse_phase += 0.25;
                    rt.redraw();
                    return true;
                }
                if tid == TIMER_COUNTDOWN {
                    if let StudioPhase::Countdown { for_recording, remaining_secs, started_at } = &mut rt.phase {
                        let total = rt.timer_secs;
                        let elapsed = started_at.elapsed().as_secs() as u32;
                        let fr = *for_recording;
                        if elapsed >= total {
                            if fr {
                                rt.begin_recording_now();
                            } else {
                                rt.recapture_after_timer();
                            }
                            return true;
                        }
                        let new_rem = (total - elapsed).max(1);
                        if new_rem != *remaining_secs {
                            *remaining_secs = new_rem;
                            rt.redraw();
                        }
                    }
                    return true;
                }
                if tid == TIMER_QUICK_CLOSE {
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let mut wr = windows::Win32::Foundation::RECT::default();
                    let inside = GetCursorPos(&mut pt).is_ok()
                        && windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wr).is_ok()
                        && pt.x >= wr.left
                        && pt.x <= wr.right
                        && pt.y >= wr.top
                        && pt.y <= wr.bottom;
                    let mut pin_chrome_changed = false;
                    let should_close = match &mut rt.phase {
                        StudioPhase::QuickAccessPhoto { created_at, mouse_inside, .. }
                        | StudioPhase::QuickAccessRecording { created_at, mouse_inside, .. } => {
                            *mouse_inside = inside;
                            !inside && created_at.elapsed().as_secs() >= 10
                        }
                        StudioPhase::GameSavedToast { created_at, .. } => {
                            created_at.elapsed().as_millis() >= 2800
                        }
                        StudioPhase::Pinned { mouse_inside, .. } => {
                            if inside != *mouse_inside {
                                *mouse_inside = inside;
                                pin_chrome_changed = true;
                            }
                            false
                        }
                        _ => false,
                    };
                    if should_close {
                        rt.hide_and_exit();
                    } else if pin_chrome_changed {
                        rt.redraw();
                    }
                    return true;
                }
                false
            }
            WM_MOUSEMOVE => {
                let px = (lparam.0 & 0xFFFF) as i16 as f32;
                let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;

                let mut pin_chrome_dirty = false;
                let mut handled_move_early = false;
                match &mut rt.phase {
                    StudioPhase::QuickAccessPhoto { mouse_inside, .. }
                    | StudioPhase::QuickAccessRecording { mouse_inside, .. } => {
                        *mouse_inside = true;
                    }
                    StudioPhase::Pinned { dragging, drag_offset, mouse_inside, .. } => {
                        if !*mouse_inside {
                            *mouse_inside = true;
                            pin_chrome_dirty = true;
                        }
                        if *dragging {
                            let mut pt = windows::Win32::Foundation::POINT::default();
                            if GetCursorPos(&mut pt).is_ok() {
                                let _ = SetWindowPos(
                                    hwnd,
                                    HWND_TOPMOST,
                                    pt.x - drag_offset.0,
                                    pt.y - drag_offset.1,
                                    0,
                                    0,
                                    SWP_NOSIZE | SWP_NOACTIVATE,
                                );
                            }
                            handled_move_early = true;
                        }
                    }
                    StudioPhase::Recording { dragging_pill, drag_offset, .. } => {
                        if *dragging_pill {
                            let mut pt = windows::Win32::Foundation::POINT::default();
                            if GetCursorPos(&mut pt).is_ok() {
                                let _ = SetWindowPos(
                                    hwnd,
                                    HWND_TOPMOST,
                                    pt.x - drag_offset.0,
                                    pt.y - drag_offset.1,
                                    0,
                                    0,
                                    SWP_NOSIZE | SWP_NOACTIVATE,
                                );
                            }
                            handled_move_early = true;
                        }
                    }
                    StudioPhase::Editor | StudioPhase::Countdown { .. } | StudioPhase::GameSavedToast { .. } => {}
                }
                if pin_chrome_dirty {
                    rt.redraw();
                }
                if handled_move_early {
                    return true;
                }
                if matches!(rt.phase, StudioPhase::Editor) {
                    if let Some(h) = rt.active_handle {
                        let dx = px - rt.handle_start_cursor.0;
                        let dy = py - rt.handle_start_cursor.1;
                        rt.selection = Some(apply_handle_drag(
                            rt.handle_start_rect,
                            h,
                            dx,
                            dy,
                            rt.sw as f32,
                            rt.sh as f32,
                        ));
                        rt.redraw();
                        return true;
                    }
                    if rt.selecting_region {
                        let (sx, sy) = rt.sel_start;
                        rt.selection = Some(Rect::new(sx.min(px), sy.min(py), (px - sx).abs(), (py - sy).abs()));
                        rt.redraw();
                        return true;
                    }
                    if !rt.active_stroke.is_empty() {
                        rt.active_stroke.push((px, py));
                        rt.redraw();
                        return true;
                    }
                    if rt.drag_mark_start.is_some() {
                        rt.drag_mark_cur = Some((px, py));
                        if matches!(
                            rt.tool,
                            ShotTool::Pixelate | ShotTool::Blur | ShotTool::Redact | ShotTool::Spotlight
                        ) {
                            rt.sync_preview();
                        }
                        rt.redraw();
                        return true;
                    }
                    if rt.window_snap && rt.selection.is_none() {
                        let found = rt.window_rects.iter().find(|(_, x, y, w, h)| {
                            px >= *x as f32 && px <= (*x + *w) as f32 && py >= *y as f32 && py <= (*y + *h) as f32
                        });
                        let next_snap = found.map(|(t, x, y, w, h)| {
                            (t.clone(), Rect::new(*x as f32, *y as f32, *w as f32, *h as f32))
                        });
                        let changed = match (&rt.hovered_snap_window, &next_snap) {
                            (None, None) => false,
                            (Some((a, _)), Some((b, _))) => a != b,
                            _ => true,
                        };
                        if changed {
                            rt.hovered_snap_window = next_snap;
                            rt.redraw();
                            return true;
                        }
                    }
                }

                let nh = rt.hits.iter().rev().find(|h| h.rect.contains(px, py)).map(|h| h.id.clone());
                if nh != rt.hovered_id {
                    rt.hovered_id = nh;
                    rt.redraw();
                }
                true
            }
            WM_LBUTTONDOWN => {
                let px = (lparam.0 & 0xFFFF) as i16 as f32;
                let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                if let Some(hit) = rt.hits.iter().rev().find(|h| h.rect.contains(px, py)).cloned() {
                    rt.execute(hit.act);
                    return true;
                }

                match &mut rt.phase {
                    StudioPhase::Recording { dragging_pill, drag_offset, .. } => {
                        let mut pt = windows::Win32::Foundation::POINT::default();
                        let mut wr = windows::Win32::Foundation::RECT::default();
                        if GetCursorPos(&mut pt).is_ok()
                            && windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wr).is_ok()
                        {
                            *dragging_pill = true;
                            *drag_offset = (pt.x - wr.left, pt.y - wr.top);
                            SetCapture(hwnd);
                        }
                        return true;
                    }
                    StudioPhase::Pinned { dragging, drag_offset, .. } => {
                        let mut pt = windows::Win32::Foundation::POINT::default();
                        let mut wr = windows::Win32::Foundation::RECT::default();
                        if GetCursorPos(&mut pt).is_ok()
                            && windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wr).is_ok()
                        {
                            *dragging = true;
                            *drag_offset = (pt.x - wr.left, pt.y - wr.top);
                            SetCapture(hwnd);
                        }
                        return true;
                    }
                    StudioPhase::Editor => {}
                    _ => return true,
                }

                rt.commit_pending_text();

                // Window Snap single-click selection!
                if rt.window_snap && rt.selection.is_none() {
                    if let Some((_, snap_r)) = rt.hovered_snap_window.take() {
                        rt.selection = Some(snap_r);
                        rt.window_snap = false;
                        if rt.mode == CaptureMode::Photo {
                            rt.tool = ShotTool::Arrow;
                        }
                        rt.redraw();
                        return true;
                    }
                }

                // Existing selection handle/move in RegionSelect OR edge resize from any tool!
                if let Some(s) = rt.selection.filter(|r| r.w > 12.0 && r.h > 12.0) {
                    if let Some(h) = hit_test_resize_handle(s, px, py) {
                        if h != DragHandle::Move || rt.tool == ShotTool::RegionSelect {
                            rt.active_handle = Some(h);
                            rt.handle_start_cursor = (px, py);
                            rt.handle_start_rect = s;
                            SetCapture(hwnd);
                            return true;
                        }
                    }
                }

                if rt.tool == ShotTool::RegionSelect || rt.selection.is_none() {
                    rt.selecting_region = true;
                    rt.sel_start = (px, py);
                    rt.selection = Some(Rect::new(px, py, 1.0, 1.0));
                    SetCapture(hwnd);
                } else {
                    match rt.tool {
                        ShotTool::StepBadge => {
                            let num = next_step_number(&rt.marks);
                            let col = rt.active_color();
                            rt.push_mark(ShotMark::StepBadge { x: px, y: py, num, color: col });
                            rt.redraw();
                        }
                        ShotTool::TextBox => {
                            let col = rt.active_color();
                            rt.editing_text = Some((px, (py - 14.0).max(4.0), String::new(), col));
                            rt.redraw();
                        }
                        ShotTool::Highlighter | ShotTool::Pen => {
                            rt.active_stroke.clear();
                            rt.active_stroke.push((px, py));
                            SetCapture(hwnd);
                        }
                        ShotTool::Arrow
                        | ShotTool::RectBox
                        | ShotTool::Ellipse
                        | ShotTool::Spotlight
                        | ShotTool::Pixelate
                        | ShotTool::Blur
                        | ShotTool::Redact => {
                            rt.drag_mark_start = Some((px, py));
                            rt.drag_mark_cur = Some((px, py));
                            SetCapture(hwnd);
                        }
                        ShotTool::RegionSelect => {}
                    }
                }
                true
            }
            WM_LBUTTONUP => {
                match &mut rt.phase {
                    StudioPhase::Recording { dragging_pill, .. } => {
                        if *dragging_pill {
                            *dragging_pill = false;
                            let _ = ReleaseCapture();
                        }
                        return true;
                    }
                    StudioPhase::Pinned { dragging, .. } => {
                        if *dragging {
                            *dragging = false;
                            let _ = ReleaseCapture();
                        }
                        return true;
                    }
                    StudioPhase::Editor => {}
                    _ => return true,
                }

                if rt.active_handle.take().is_some() {
                    let _ = ReleaseCapture();
                    rt.redraw();
                } else if rt.selecting_region {
                    rt.selecting_region = false;
                    let _ = ReleaseCapture();
                    if rt.selection.map(|r| r.w > 12.0 && r.h > 12.0).unwrap_or(false) {
                        if rt.mode == CaptureMode::Photo {
                            rt.tool = ShotTool::Arrow;
                        }
                    } else {
                        rt.selection = None;
                    }
                    rt.redraw();
                } else if !rt.active_stroke.is_empty() {
                    let pts = std::mem::take(&mut rt.active_stroke);
                    if pts.len() >= 2 {
                        let hl = rt.tool == ShotTool::Highlighter;
                        let col = if hl { [250, 204, 21] } else { rt.active_color() };
                        let sw = if hl { 18.0 } else { rt.size_tier.stroke_w() };
                        rt.push_mark(ShotMark::Stroke { pts, color: col, stroke_w: sw, highlight: hl });
                    }
                    let _ = ReleaseCapture();
                    rt.redraw();
                } else if let (Some((x0, y0)), Some((x1, y1))) = (rt.drag_mark_start.take(), rt.drag_mark_cur.take()) {
                    if (x1 - x0).hypot(y1 - y0) > 6.0 {
                        let col = rt.active_color();
                        let sw = rt.size_tier.stroke_w();
                        let m = match rt.tool {
                            ShotTool::Arrow => Some(ShotMark::Arrow { x0, y0, x1, y1, color: col, stroke_w: sw }),
                            ShotTool::RectBox => Some(ShotMark::Rect { x0, y0, x1, y1, color: col, stroke_w: sw }),
                            ShotTool::Ellipse => Some(ShotMark::Ellipse { x0, y0, x1, y1, color: col, stroke_w: sw }),
                            ShotTool::Spotlight => Some(ShotMark::Spotlight { x0, y0, x1, y1 }),
                            ShotTool::Pixelate => Some(ShotMark::Pixelate { x0, y0, x1, y1, block: rt.size_tier.mosaic_block() }),
                            ShotTool::Blur => Some(ShotMark::Blur { x0, y0, x1, y1, radius: rt.size_tier.blur_radius() }),
                            ShotTool::Redact => Some(ShotMark::Redact { x0, y0, x1, y1 }),
                            _ => None,
                        };
                        if let Some(mark) = m {
                            rt.push_mark(mark);
                        }
                    }
                    let _ = ReleaseCapture();
                    rt.sync_preview();
                    rt.redraw();
                }
                true
            }
            WM_MOUSEWHEEL => {
                if let StudioPhase::Pinned { img_w, img_h, zoom, .. } = &mut rt.phase {
                    let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
                    *zoom = (*zoom + delta * 0.1).clamp(0.35, 2.5);
                    let nw = ((*img_w as f32 * *zoom).round() as i32).max(160);
                    let nh = ((*img_h as f32 * *zoom).round() as i32).max(100);
                    rt.surf.resize(&rt.gpu, nw as u32, nh as u32);
                    let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, nw, nh, SWP_NOMOVE | SWP_NOACTIVATE);
                    rt.redraw();
                }
                true
            }
            0x0215 | 0x001F => {
                rt.active_handle = None;
                rt.selecting_region = false;
                rt.active_stroke.clear();
                rt.drag_mark_start = None;
                rt.drag_mark_cur = None;
                true
            }
            WM_RBUTTONDOWN => {
                if !matches!(rt.phase, StudioPhase::Recording { .. }) {
                    rt.execute(ShotAct::CloseExit);
                }
                true
            }
            WM_CHAR => {
                if matches!(rt.phase, StudioPhase::Editor) {
                    if let Some((_, _, ref mut txt, _)) = rt.editing_text {
                        let ch_u32 = wparam.0 as u32;
                        if ch_u32 >= 32 {
                            if let Some(c) = char::from_u32(ch_u32) {
                                if txt.chars().count() < 80 {
                                    txt.push(c);
                                    rt.redraw();
                                }
                            }
                        }
                        return true;
                    }
                }
                false
            }
            WM_KEYDOWN | 0x0104 => {
                let vk = wparam.0 as u16;
                if let Some(target) = rt.listening_hotkey {
                    if vk == VK_ESCAPE.0 {
                        rt.listening_hotkey = None;
                        rt.keybind_guard = None;
                        rt.redraw();
                        return true;
                    }
                    if hotkey_hook::is_modifier_vk(vk) {
                        return true;
                    }
                    if let Some(formatted) =
                        hotkey_hook::format_hotkey(hotkey_hook::current_modifiers_mask(), vk)
                    {
                        match target {
                            RecHotkeyTarget::StartStop => rt.rec_start_hotkey = formatted,
                            RecHotkeyTarget::PauseResume => rt.rec_pause_hotkey = formatted,
                        }
                        rt.listening_hotkey = None;
                        rt.keybind_guard = None;
                        rt.save_rec_hotkeys();
                        rt.redraw();
                    }
                    return true;
                }
                let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;

                if matches!(rt.phase, StudioPhase::Editor) && rt.editing_text.is_some() {
                    if vk == VK_ESCAPE.0 {
                        rt.editing_text = None;
                        rt.redraw();
                        return true;
                    }
                    if vk == VK_RETURN.0 {
                        rt.commit_pending_text();
                        rt.redraw();
                        return true;
                    }
                    if vk == VK_BACK.0 {
                        if let Some((_, _, ref mut txt, _)) = rt.editing_text {
                            txt.pop();
                            rt.redraw();
                        }
                        return true;
                    }
                    return true;
                }

                if vk == VK_ESCAPE.0 {
                    rt.execute(ShotAct::CloseExit);
                } else if ctrl && shift && vk == b'Z' as u16 {
                    rt.execute(ShotAct::Redo);
                } else if ctrl && vk == b'Z' as u16 {
                    rt.execute(ShotAct::Undo);
                } else if ctrl && vk == b'Y' as u16 {
                    rt.execute(ShotAct::Redo);
                } else if ctrl && vk == b'C' as u16 {
                    rt.execute(ShotAct::CopyShot);
                } else if ctrl && vk == b'S' as u16 {
                    rt.execute(ShotAct::SavePng);
                } else if vk == VK_RETURN.0 {
                    if matches!(rt.phase, StudioPhase::Editor) {
                        if rt.mode == CaptureMode::Photo {
                            rt.execute(ShotAct::CopyShot);
                        } else {
                            rt.execute(ShotAct::StartRecording);
                        }
                    }
                }
                true
            }
            _ => false,
        }
    });

    if handled {
        LRESULT(0)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privacy_pixelate_blur_and_redact_transform_regions() {
        let mut buf = vec![0u8; 64 * 64 * 4];
        for y in 0..64u32 {
            for x in 0..64u32 {
                let i = ((y * 64 + x) * 4) as usize;
                buf[i] = (x * 4) as u8;
                buf[i + 1] = (y * 4) as u8;
                buf[i + 2] = if (x + y) % 2 == 0 { 220 } else { 20 };
                buf[i + 3] = 255;
            }
        }
        let mut pix = buf.clone();
        apply_pixelate_bgra(&mut pix, 64, 64, 8.0, 8.0, 24.0, 24.0, 8);
        // Inside 8x8 block (8..16, 8..16), neighboring pixels must share identical block average
        let a = &pix[(8 * 64 + 8) * 4..(8 * 64 + 8) * 4 + 4];
        let b = &pix[(12 * 64 + 12) * 4..(12 * 64 + 12) * 4 + 4];
        assert_eq!(a, b);
        // Outside selection must stay untouched
        assert_eq!(&pix[0..4], &buf[0..4]);

        let mut blr = buf.clone();
        apply_blur_bgra(&mut blr, 64, 64, 8.0, 8.0, 32.0, 32.0, 6);
        assert_ne!(&blr[(16 * 64 + 16) * 4..(16 * 64 + 16) * 4 + 3], &buf[(16 * 64 + 16) * 4..(16 * 64 + 16) * 4 + 3]);

        apply_redact_bgra(&mut blr, 64, 64, 40.0, 40.0, 56.0, 56.0);
        assert_eq!(&blr[(44 * 64 + 44) * 4..(44 * 64 + 44) * 4 + 4], &[18, 16, 18, 255]);
    }

    #[test]
    fn step_numbers_and_beautifier_dims_behave_cleanly() {
        let marks = vec![
            ShotMark::StepBadge { x: 10.0, y: 10.0, num: 1, color: [124, 92, 255] },
            ShotMark::StepBadge { x: 50.0, y: 50.0, num: 3, color: [124, 92, 255] },
        ];
        assert_eq!(next_step_number(&marks), 4);
        assert_eq!(beautifier_canvas_dims(800, 500, BeautifyPreset::None), (800, 500, 0.0));
        assert_eq!(beautifier_canvas_dims(800, 500, BeautifyPreset::Aurora), (872, 572, 36.0));
    }
}
