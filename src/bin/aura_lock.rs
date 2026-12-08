#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)]

//! AuraLock v4.3 — Native Pure-Rust Direct2D/DirectComposition GPU Lock Screen for AuraOS
//! - Custom Static HD Images, Steam Workshop Wallpapers, Live FFmpeg Video Wallpapers & Animated GPU Presets
//! - macOS Sonoma-inspired Hero Clock + Spanish Date + Live Weather Pill + Async MTA Now Playing Card
//! - Custom AuraLock SHA-256 PIN OR Real Windows Password Verification (LogonUserW) OR Instant Unlock
//! - Unified macOS Traffic Lights & Frosted Glass Power / Wallpaper Controls
//! - 100% User-Space, Zero LogonUI/Vanguard Interference, Supports `--capture <out.png>` Visual QA!

use aura_os::audio;
use aura_os::aura_window;
use aura_os::gradient_waves;
use aura_os::holo_mosaic;
use aura_os::holo_mosaic_gpu::GpuHoloRenderer;
use aura_os::models::{
    load_custom_items, load_settings, save_settings, verify_lock_pin, NowPlaying, ShellSettings,
    WallpaperItem, WallpaperKind, WeatherInfo,
};
use aura_os::reactbits_gpu::GpuReactBitsRenderer;
use aura_os::reactbits_shaders;
use aura_os::renderer::{GpuEngine, Rect, TextStyle, WindowSurface};
use aura_os::system;
use aura_os::theme::{self, VectorIcon};
use aura_os::video_decoder::{self, NativeVideoStream};
use aura_os::wallpaper;
use aura_os::waves_gpu::GpuWavesRenderer;
use aura_os::win32_shell;
use std::cell::RefCell;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass, HIGH_PRIORITY_CLASS};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SetFocus, VK_BACK, VK_CONTROL, VK_ESCAPE, VK_F4, VK_LWIN, VK_MENU,
    VK_RETURN, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetSystemMetrics, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassW, SetForegroundWindow,
    SetTimer, SetWindowPos, SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx,
    HHOOK, HWND_TOPMOST, IDC_ARROW, KBDLLHOOKSTRUCT, MSG, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOW,
    SW_SHOWNOACTIVATE, WA_INACTIVE, WH_KEYBOARD_LL, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_DESTROY,
    WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP,
};

static LOCK_HOOK: AtomicIsize = AtomicIsize::new(0);
static LOCK_PROTECTED_FLAG: AtomicBool = AtomicBool::new(false);

fn zeroize_string(s: &mut String) {
    unsafe {
        let bytes = s.as_bytes_mut();
        for b in bytes.iter_mut() {
            std::ptr::write_volatile(b, 0);
        }
    }
    s.clear();
}

unsafe extern "system" fn lock_kbd_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 || !LOCK_PROTECTED_FLAG.load(Ordering::Relaxed) {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
    let vk = kb.vkCode as u16;
    let msg = wparam.0 as u32;
    let is_sys = msg == WM_SYSKEYDOWN || msg == WM_SYSKEYUP;
    let alt = is_sys || (kb.flags.0 & 0x20) != 0 || (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
    let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
    let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;

    // Suppress Win keys, PrintScreen, Alt+Tab, Alt+Esc, Alt+F4, Ctrl+Esc, Ctrl+Shift+Esc while locked
    if vk == VK_LWIN.0
        || vk == VK_RWIN.0
        || vk == 0x2C
        || (alt && (vk == VK_TAB.0 || vk == VK_ESCAPE.0 || vk == VK_F4.0))
        || (ctrl && vk == VK_ESCAPE.0)
        || (ctrl && shift && vk == VK_ESCAPE.0)
    {
        return LRESULT(1);
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn install_lock_hook(protected: bool) {
    LOCK_PROTECTED_FLAG.store(protected, Ordering::SeqCst);
    if !protected || LOCK_HOOK.load(Ordering::SeqCst) != 0 {
        return;
    }
    unsafe {
        if let Ok(hh) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(lock_kbd_hook_proc), None, 0) {
            LOCK_HOOK.store(hh.0 as isize, Ordering::SeqCst);
        }
    }
}

fn uninstall_lock_hook() {
    LOCK_PROTECTED_FLAG.store(false, Ordering::SeqCst);
    let raw = LOCK_HOOK.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(raw as *mut _));
        }
    }
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const TIMER_FRAME: usize = 1;
const TIMER_SLOW: usize = 2;

#[link(name = "advapi32")]
extern "system" {
    fn LogonUserW(
        lpszUsername: *const u16,
        lpszDomain: *const u16,
        lpszPassword: *const u16,
        dwLogonType: u32,
        dwLogonProvider: u32,
        phToken: *mut HANDLE,
    ) -> BOOL;
}

fn verify_windows_password(username: &str, password: &str) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    let u = win32_shell::to_wide(username);
    let d = win32_shell::to_wide(".");
    let p = win32_shell::to_wide(password);
    let mut tok = HANDLE::default();
    unsafe {
        let ok = LogonUserW(u.as_ptr(), d.as_ptr(), p.as_ptr(), 3, 0, &mut tok).as_bool();
        if ok && !tok.is_invalid() {
            let _ = CloseHandle(tok);
        }
        ok
    }
}

#[derive(Clone)]
enum LockAct {
    UnlockAttempt,
    CycleWallpaper,
    PickLocalWallpaper,
    TogglePickerDrawer,
    SelectWallpaper(String),
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    WinLock,
    Sleep,
    Restart,
    Shutdown,
    QuickExitIfUnprotected,
}

#[derive(Clone)]
struct Hit {
    id: String,
    rect: Rect,
    act: LockAct,
}

fn lock_video_target_dims(pri_w: i32, pri_h: i32) -> (u32, u32, u32) {
    let w = (pri_w.max(0) as u32).clamp(1280, 2560);
    let h = (pri_h.max(0) as u32).clamp(720, 1440);
    (w, h, 30)
}

fn resolve_lock_image_path_with<F>(item: &WallpaperItem, exists: F) -> Option<String>
where
    F: Fn(&str) -> bool,
{
    if item.kind == WallpaperKind::Image && !item.file_path.is_empty() && exists(&item.file_path) {
        return Some(item.file_path.clone());
    }
    if let Some(prev) = &item.preview_path {
        if !prev.is_empty() && exists(prev) {
            return Some(prev.clone());
        }
    }
    None
}

/// Resolves the active lock screen wallpaper ID, syncing cleanly with desktop wallpaper when unset or "external".
fn effective_lock_wallpaper_id(wp_id: &str, desktop_wp_id: &str) -> String {
    let trimmed = wp_id.trim();
    if trimmed.is_empty() || trimmed == "external" {
        let desk = desktop_wp_id.trim();
        if desk.is_empty() || desk == "external" {
            "preset:waves_ocean".to_string()
        } else {
            desk.to_string()
        }
    } else {
        trimmed.to_string()
    }
}

enum LockGpuBackdrop {
    Waves(GpuWavesRenderer),
    Holo(GpuHoloRenderer),
    ReactBits(GpuReactBitsRenderer),
}

impl LockGpuBackdrop {
    fn render_frame(&mut self, dt: f32) {
        match self {
            Self::Waves(r) => r.render_frame(dt, 0),
            Self::Holo(r) => r.render_frame(dt, 0),
            Self::ReactBits(r) => r.render_frame(dt, 0),
        }
    }
}

fn hide_and_destroy_window(hwnd: HWND) {
    if !hwnd.is_invalid() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = DestroyWindow(hwnd);
        }
    }
}

struct LockRuntime {
    hwnd: HWND,
    hwnd_bg: HWND,
    gpu: GpuEngine,
    surf: WindowSurface,
    gpu_backdrop: Option<LockGpuBackdrop>,
    width: f32,
    height: f32,
    pri_w: i32,
    pri_h: i32,
    pri_rect: (f32, f32, f32, f32),
    settings: ShellSettings,
    wallpapers: Vec<WallpaperItem>,
    active_wp_id: String,
    active_img_path: Option<String>,
    video: Option<NativeVideoStream>,
    video_seq: u64,
    video_dims: (u32, u32),
    video_buf: Vec<u8>,
    username: String,
    display_name: String,
    input: String,
    error_msg: String,
    shake_t: f32,
    phase: f32,
    fade_in: f32,
    picker_open: bool,
    now_playing: NowPlaying,
    weather: WeatherInfo,
    bg_rx: Receiver<LockBgMsg>,
    hits: Vec<Hit>,
    hovered_id: Option<String>,
    last_frame: Instant,
    last_clock_sec: u16,
    confirm_pwr: Option<&'static str>,
    failed_attempts: u32,
    locked_until: Option<Instant>,
}

enum LockBgMsg {
    Weather(WeatherInfo),
    Media(NowPlaying),
}

thread_local! {
    static LOCK_RT: RefCell<Option<LockRuntime>> = RefCell::new(None);
}

impl LockRuntime {
    fn is_protected(&self) -> bool {
        self.settings.lock_use_windows_pwd || !self.settings.lock_pin_hash.trim().is_empty()
    }

    fn apply_wallpaper(&mut self, wp_id: &str) {
        if let Some(mut v) = self.video.take() {
            v.stop_now();
        }
        self.video_seq = 0;
        self.video_dims = (0, 0);
        self.video_buf.clear();
        self.active_img_path = None;
        self.gpu_backdrop = None;
        if !self.hwnd_bg.is_invalid() {
            unsafe {
                let _ = ShowWindow(self.hwnd_bg, SW_HIDE);
            }
        }

        let effective = effective_lock_wallpaper_id(wp_id, &self.settings.wallpaper_id);
        self.active_wp_id = effective.clone();

        let hd_max_w = (self.width.max(self.height).round() as u32).clamp(1920, 4096);
        let (vid_w, vid_h, vid_fps) = lock_video_target_dims(self.pri_w, self.pri_h);

        if let Some(p) = effective.strip_prefix("image:") {
            if Path::new(p).exists() {
                self.gpu.request_image_async(p, hd_max_w);
                self.active_img_path = Some(p.to_string());
                return;
            }
        }
        if let Some(p) = effective.strip_prefix("video:") {
            if Path::new(p).exists() {
                self.video = NativeVideoStream::spawn(p, vid_w, vid_h, vid_fps);
                if let Some(item) = self.wallpapers.iter().find(|w| w.id == effective) {
                    self.active_img_path = item.preview_path.clone();
                }
                return;
            }
        }
        if let Some(key) = effective.strip_prefix("preset:") {
            if self.try_activate_gpu_preset(key) {
                return;
            }
        }
        if let Some(item) = self.wallpapers.iter().find(|w| w.id == effective).cloned() {
            if item.kind == WallpaperKind::Preset {
                let key = item.id.strip_prefix("preset:").unwrap_or(&item.file_path);
                if self.try_activate_gpu_preset(key) {
                    return;
                }
            }
            if item.kind == WallpaperKind::Video && !item.file_path.is_empty() && Path::new(&item.file_path).exists() {
                self.video = NativeVideoStream::spawn(&item.file_path, vid_w, vid_h, vid_fps);
            }
            if let Some(img_path) = resolve_lock_image_path_with(&item, |p| Path::new(p).exists()) {
                self.gpu.request_image_async(&img_path, hd_max_w);
                self.active_img_path = Some(img_path);
            }
        }
    }

    /// Launches a native full-resolution D3D11 HLSL shader swapchain on `hwnd_bg` for crisp 1:1 preset rendering.
    fn try_activate_gpu_preset(&mut self, key: &str) -> bool {
        if self.hwnd_bg.is_invalid() {
            return false;
        }
        let rw = self.width.max(1.0).round() as u32;
        let rh = self.height.max(1.0).round() as u32;

        let created = if holo_mosaic::is_holo_key(key) {
            let preset = holo_mosaic::preset_by_key(key).unwrap_or(&holo_mosaic::PRESETS[0]);
            let sat = (self.settings.holo_saturation >= 0.0).then_some(self.settings.holo_saturation);
            GpuHoloRenderer::new_for_hwnd(
                self.hwnd_bg,
                rw,
                rh,
                preset,
                Some(self.settings.holo_speed),
                sat,
                &self.settings.holo_filter,
            )
            .ok()
            .map(LockGpuBackdrop::Holo)
        } else if reactbits_shaders::is_rb_key(key) {
            let preset = reactbits_shaders::preset_by_key(key).unwrap_or(&reactbits_shaders::PRESETS[0]);
            GpuReactBitsRenderer::new_for_hwnd(self.hwnd_bg, rw, rh, preset)
                .ok()
                .map(LockGpuBackdrop::ReactBits)
        } else if let Some(preset) = gradient_waves::preset_by_key(key) {
            let color = gradient_waves::effective_color(key).unwrap_or(preset.wave_color);
            GpuWavesRenderer::new_for_hwnd(self.hwnd_bg, rw, rh, preset, color)
                .ok()
                .map(LockGpuBackdrop::Waves)
        } else {
            None
        };

        let Some(mut backdrop) = created else {
            return false;
        };
        backdrop.render_frame(0.016);
        self.gpu_backdrop = Some(backdrop);
        unsafe {
            let _ = SetWindowPos(self.hwnd_bg, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let _ = ShowWindow(self.hwnd_bg, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        true
    }

    fn save_lock_wallpaper(&mut self, wp_id: String) {
        self.settings.lock_wallpaper_id = wp_id.clone();
        save_settings(&self.settings);
        win32_shell::notify_shell_settings_changed();
        self.apply_wallpaper(&wp_id);
        self.redraw();
    }

    fn try_unlock(&mut self) {
        if !self.is_protected() {
            self.unlock_and_exit();
            return;
        }
        if let Some(until) = self.locked_until {
            let now = Instant::now();
            if now < until {
                let secs = until.duration_since(now).as_secs() + 1;
                zeroize_string(&mut self.input);
                self.error_msg = format!("Demasiados intentos · Espera {}s", secs);
                self.shake_t = 0.8;
                self.redraw();
                return;
            }
            self.locked_until = None;
        }
        let has_custom = !self.settings.lock_pin_hash.trim().is_empty();
        let custom_ok = has_custom && verify_lock_pin(&self.input, &self.settings.lock_pin_hash);
        let win_ok = self.settings.lock_use_windows_pwd
            && verify_windows_password(&self.username, &self.input);
        if custom_ok || win_ok {
            self.failed_attempts = 0;
            self.locked_until = None;
            zeroize_string(&mut self.input);
            self.unlock_and_exit();
        } else {
            zeroize_string(&mut self.input);
            self.failed_attempts = self.failed_attempts.saturating_add(1);
            if self.failed_attempts >= 5 {
                let wait = if self.failed_attempts >= 10 {
                    60
                } else if self.failed_attempts >= 8 {
                    30
                } else {
                    15
                };
                self.locked_until = Some(Instant::now() + Duration::from_secs(wait));
                self.error_msg = format!("Bloqueo temporal · Espera {}s", wait);
            } else {
                self.error_msg = if self.settings.lock_use_windows_pwd && !has_custom {
                    format!("Contraseña de Windows incorrecta ({}/5)", self.failed_attempts)
                } else {
                    format!("Contraseña incorrecta · Intento {}/5", self.failed_attempts)
                };
            }
            self.shake_t = 1.0;
            self.redraw();
        }
    }

    fn unlock_and_exit(&mut self) {
        zeroize_string(&mut self.input);
        uninstall_lock_hook();
        self.gpu_backdrop = None;
        if let Some(mut v) = self.video.take() {
            v.stop_now();
        }
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_FRAME);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            let _ = DestroyWindow(self.hwnd);
        }
        hide_and_destroy_window(self.hwnd_bg);
        unsafe {
            PostQuitMessage(0);
        }
    }

    fn execute(&mut self, act: LockAct) {
        let protected = self.is_protected();
        match act {
            LockAct::UnlockAttempt => self.try_unlock(),
            LockAct::QuickExitIfUnprotected => {
                if !protected {
                    self.unlock_and_exit();
                } else {
                    self.error_msg = "Introduce tu PIN para desbloquear".to_string();
                    self.shake_t = 0.7;
                    self.redraw();
                }
            }
            LockAct::TogglePickerDrawer => {
                if protected {
                    return;
                }
                self.picker_open = !self.picker_open;
                self.redraw();
            }
            LockAct::CycleWallpaper => {
                if protected {
                    return;
                }
                let candidates: Vec<String> = self
                    .wallpapers
                    .iter()
                    .filter(|w| w.id != "external")
                    .map(|w| w.id.clone())
                    .collect();
                if !candidates.is_empty() {
                    let cur = candidates
                        .iter()
                        .position(|id| id == &self.active_wp_id)
                        .unwrap_or(0);
                    let next = candidates[(cur + 1) % candidates.len()].clone();
                    self.save_lock_wallpaper(next);
                }
            }
            LockAct::PickLocalWallpaper => {
                if protected {
                    return;
                }
                if let Some(path) = win32_shell::pick_file_dialog(
                    "Elegir fondo personalizado para AuraLock (Imagen o Video)",
                    "Imágenes y Videos (*.png;*.jpg;*.jpeg;*.webp;*.mp4;*.webm;*.mkv;*.mov;*.m4v;*.wmv;*.avi)",
                    "*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.mp4;*.webm;*.mkv;*.mov;*.m4v;*.wmv;*.avi",
                ) {
                    let id = if video_decoder::is_video_ext(&path) {
                        format!("video:{}", path)
                    } else {
                        format!("image:{}", path)
                    };
                    self.picker_open = false;
                    self.save_lock_wallpaper(id);
                }
            }
            LockAct::SelectWallpaper(id) => {
                if protected {
                    return;
                }
                self.picker_open = false;
                self.save_lock_wallpaper(id);
            }
            LockAct::MediaPrev => audio::media_prev(),
            LockAct::MediaPlayPause => {
                audio::media_play_pause();
                if self.now_playing.active {
                    self.now_playing.is_playing = !self.now_playing.is_playing;
                    self.redraw();
                }
            }
            LockAct::MediaNext => audio::media_next(),
            LockAct::WinLock => {
                self.unlock_and_exit();
                win32_shell::power_lock();
            }
            LockAct::Sleep => {
                win32_shell::power_sleep();
            }
            LockAct::Restart => {
                if self.confirm_pwr == Some("restart") {
                    win32_shell::power_restart();
                } else {
                    self.confirm_pwr = Some("restart");
                    self.redraw();
                }
            }
            LockAct::Shutdown => {
                if self.confirm_pwr == Some("shutdown") {
                    win32_shell::power_shutdown();
                } else {
                    self.confirm_pwr = Some("shutdown");
                    self.redraw();
                }
            }
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().clamp(0.004, 0.06);
        self.last_frame = now;
        self.phase += dt;
        let mut dirty = false;

        if self.fade_in < 1.0 {
            self.fade_in = (self.fade_in + dt * 4.5).min(1.0);
            dirty = true;
        }
        if let Some(until) = self.locked_until {
            let now = Instant::now();
            if now >= until {
                self.locked_until = None;
                self.error_msg.clear();
            } else {
                let secs = until.duration_since(now).as_secs() + 1;
                let msg = format!("Bloqueo temporal · Espera {}s", secs);
                if self.error_msg != msg {
                    self.error_msg = msg;
                }
            }
            dirty = true;
        }
        if self.shake_t > 0.0 {
            self.shake_t = (self.shake_t - dt * 2.8).max(0.0);
            dirty = true;
        }
        while let Ok(msg) = self.bg_rx.try_recv() {
            match msg {
                LockBgMsg::Weather(w) => {
                    self.weather = w;
                    dirty = true;
                }
                LockBgMsg::Media(m) => {
                    self.now_playing = m;
                    dirty = true;
                }
            }
        }
        let cur_sec = unsafe { GetLocalTime().wSecond };
        if cur_sec != self.last_clock_sec {
            self.last_clock_sec = cur_sec;
            dirty = true;
        }
        if let Some(ref mut bd) = self.gpu_backdrop {
            bd.render_frame(dt);
        }
        if let Some(vp) = &self.video {
            if let Some((fw, fh)) = vp.swap_latest_frame(&mut self.video_seq, &mut self.video_buf) {
                self.video_dims = (fw, fh);
                dirty = true;
            }
        } else if self.gpu_backdrop.is_none() && self.active_img_path.is_none() {
            // Smooth procedural GPU gradient fallback when D3D11 backdrop is not active
            dirty = true;
        }
        if self.gpu.drain_decoded_assets() {
            dirty = true;
        }
        if dirty {
            self.redraw();
        }
    }

    fn redraw(&mut self) {
        let w = self.width;
        let h = self.height;
        let pri = self.pri_rect;
        let mut hits = Vec::new();
        let protected = self.is_protected();
        let use_win_pwd = self.settings.lock_use_windows_pwd;
        let has_custom_pwd = !self.settings.lock_pin_hash.trim().is_empty();
        let show_media = self.settings.lock_show_media;
        let active_wp_id = self.active_wp_id.clone();
        let active_img = self.active_img_path.clone();
        let avatar_path = if !self.settings.lock_avatar_path.trim().is_empty()
            && Path::new(&self.settings.lock_avatar_path).exists()
        {
            Some(self.settings.lock_avatar_path.clone())
        } else {
            None
        };
        let vf: Option<(u32, u32, &[u8])> = if self.video_dims.0 > 0 && !self.video_buf.is_empty() {
            Some((self.video_dims.0, self.video_dims.1, self.video_buf.as_slice()))
        } else {
            None
        };
        let display_name = self.display_name.clone();
        let input_len = self.input.chars().count();
        let error_msg = self.error_msg.clone();
        let shake_t = self.shake_t;
        let phase = self.phase;
        let picker_open = self.picker_open;
        let wallpapers = &self.wallpapers;
        let weather = &self.weather;
        let np = &self.now_playing;
        let hovered = self.hovered_id.as_deref();
        let confirm_pwr = self.confirm_pwr;
        let has_gpu_backdrop = self.gpu_backdrop.is_some();

        self.surf.draw(&mut self.gpu, |ctx| {
            render_lock_screen(
                ctx,
                w,
                h,
                pri,
                &active_wp_id,
                active_img.as_deref(),
                avatar_path.as_deref(),
                vf,
                &display_name,
                protected,
                use_win_pwd,
                has_custom_pwd,
                input_len,
                &error_msg,
                shake_t,
                phase,
                picker_open,
                wallpapers,
                weather,
                np,
                show_media,
                has_gpu_backdrop,
                hovered,
                confirm_pwr,
                &mut hits,
            );
        });
        self.hits = hits;
    }
}

#[allow(clippy::too_many_arguments)]
fn render_lock_screen(
    ctx: &mut aura_os::renderer::DrawCtx<'_>,
    total_w: f32,
    total_h: f32,
    pri_rect: (f32, f32, f32, f32),
    active_wp_id: &str,
    active_img: Option<&str>,
    avatar_path: Option<&str>,
    video_frame: Option<(u32, u32, &[u8])>,
    username: &str,
    protected: bool,
    use_win_pwd: bool,
    has_custom_pwd: bool,
    input_len: usize,
    error_msg: &str,
    shake_t: f32,
    phase: f32,
    picker_open: bool,
    wallpapers: &[WallpaperItem],
    weather: &WeatherInfo,
    np: &NowPlaying,
    show_media: bool,
    has_gpu_backdrop: bool,
    hovered: Option<&str>,
    confirm_pwr: Option<&'static str>,
    hits: &mut Vec<Hit>,
) {
    let full = Rect::new(0.0, 0.0, total_w, total_h);
    let (ox, oy, w, h) = pri_rect;

    // 1. FULLSCREEN WALLPAPER BACKDROP (Video / HD Custom Image / Native D3D11 HLSL Backdrop)
    let mut drew_media = false;
    if let Some((fw, fh, bgra)) = video_frame {
        ctx.draw_bgra_live_cover("lock_vid", fw, fh, bgra, full);
        drew_media = true;
    } else if let Some(img_p) = active_img {
        let hd_max_w = (total_w.max(total_h).round() as u32).clamp(1920, 4096);
        drew_media = ctx.draw_image_file_hd(img_p, full, 1.0, hd_max_w);
    }

    if !drew_media && !has_gpu_backdrop {
        let preset_key = active_wp_id.strip_prefix("preset:").unwrap_or("waves_ocean");
        wallpaper::draw_wallpaper_frame(ctx, aura_os::models::WallpaperKind::Preset, preset_key, total_w, total_h, phase);
    }

    // Cinematic dark scrim for effortless readability on bright wallpapers across all monitors
    let scrim_alpha = if has_gpu_backdrop && !drew_media { 0.28 } else { 0.42 };
    ctx.fill_rrect(full, 0.0, theme::rgba(8, 8, 14, scrim_alpha));

    // 2. TOP-LEFT UNIFIED macOS TRAFFIC LIGHTS (Cohesive AuraOS chrome!)
    if !protected {
        let tl_pill = Rect::new(ox + 18.0, oy + 16.0, 68.0, 24.0);
        ctx.fill_card(tl_pill, 12.0, theme::rgba(14, 14, 22, 0.62), theme::rgba(255, 255, 255, 0.12));
        let tl_hov = matches!(hovered, Some("lk_tl_x") | Some("lk_tl_min") | Some("lk_tl_wp"));
        let lights = [
            ("lk_tl_x", ox + 32.0f32, theme::CORAL, "×", LockAct::QuickExitIfUnprotected),
            ("lk_tl_min", ox + 52.0f32, theme::AMBER, "−", LockAct::Sleep),
            ("lk_tl_wp", ox + 72.0f32, theme::EMERALD, "+", LockAct::TogglePickerDrawer),
        ];
        for (id, cx, col, glyph, act) in lights {
            ctx.fill_circle(cx, oy + 28.0, if tl_hov { 5.8 } else { 5.2 }, col);
            if tl_hov {
                ctx.draw_text_center(glyph, Rect::new(cx - 5.5, oy + 21.5, 11.0, 12.0), TextStyle::Small9Reg, theme::DARK_INK);
            }
            hits.push(Hit { id: id.into(), rect: Rect::new(cx - 8.0, oy + 20.0, 16.0, 16.0), act });
        }
    }

    // Top-right subtle brand & status pill
    let top_r = Rect::new(ox + w - 186.0, oy + 16.0, 168.0, 24.0);
    ctx.fill_card(top_r, 12.0, theme::rgba(14, 14, 22, 0.62), theme::rgba(255, 255, 255, 0.12));
    ctx.draw_vector_icon(VectorIcon::Lock, top_r.x + 16.0, top_r.y + 12.0, 10.5, theme::accent_light());
    ctx.draw_text("AuraLock · Seguro", Rect::new(top_r.x + 28.0, top_r.y, 134.0, 24.0), TextStyle::Small10Bold, theme::TEXT_PRIMARY);

    // 3. MACOS SONOMA HERO CLOCK & DATE AT TOP CENTER
    let (time_str, date_str) = current_clock_and_date();
    let clock_y = oy + (h * 0.12).clamp(64.0, 150.0);
    ctx.draw_text_center(
        &date_str,
        Rect::new(ox, clock_y, w, 28.0),
        TextStyle::Title16Semi,
        theme::rgba(240, 240, 252, 0.90),
    );
    ctx.draw_text_center(
        &time_str,
        Rect::new(ox + 2.0, clock_y + 24.0, w, 92.0),
        TextStyle::Clock72Light,
        theme::rgba(0, 0, 0, 0.38),
    );
    ctx.draw_text_center(
        &time_str,
        Rect::new(ox, clock_y + 22.0, w, 92.0),
        TextStyle::Clock72Light,
        theme::rgba(255, 255, 255, 0.98),
    );

    if weather.loaded {
        let wp_w = 248.0;
        let wp_r = Rect::new(ox + (w - wp_w) * 0.5, clock_y + 122.0, wp_w, 30.0);
        ctx.fill_card(wp_r, 15.0, theme::rgba(16, 16, 26, 0.68), theme::rgba(255, 255, 255, 0.14));
        let w_txt = format!("{}°C  ·  {}  ·  {}", weather.temp_c, weather.condition, weather.city);
        ctx.draw_text_center(&w_txt, wp_r, TextStyle::Body11Med, theme::TEXT_PRIMARY);
    }

    // 4. OPTIONAL LIVE NOW PLAYING GLASS PILL (when music active)
    if show_media && np.active {
        let mw = 340.0;
        let mr = Rect::new(ox + (w - mw) * 0.5, clock_y + 166.0, mw, 58.0);
        ctx.fill_card(mr, 18.0, theme::rgba(18, 18, 28, 0.78), theme::accent_border());
        let ic = Rect::new(mr.x + 12.0, mr.y + 11.0, 36.0, 36.0);
        ctx.fill_gradient_rrect(ic, 11.0, theme::accent_light(), theme::accent_deep());
        ctx.draw_vector_icon(VectorIcon::MusicNote, ic.x + 18.0, ic.y + 18.0, 15.0, theme::TEXT_PRIMARY);
        ctx.draw_text(&np.title, Rect::new(mr.x + 58.0, mr.y + 10.0, 174.0, 19.0), TextStyle::Body12Semi, theme::TEXT_PRIMARY);
        ctx.draw_text(
            if np.artist.is_empty() { &np.source_app } else { &np.artist },
            Rect::new(mr.x + 58.0, mr.y + 30.0, 174.0, 16.0),
            TextStyle::Small10Med,
            theme::TEXT_SECONDARY,
        );
        let mbtns = [
            ("lk_m_prev", VectorIcon::Prev, false, LockAct::MediaPrev),
            ("lk_m_play", VectorIcon::PlayPause, true, LockAct::MediaPlayPause),
            ("lk_m_next", VectorIcon::Next, false, LockAct::MediaNext),
        ];
        let mut bx = mr.x + mr.w - 98.0;
        for (id, icon, hero, act) in mbtns {
            let sz = if hero { 30.0 } else { 24.0 };
            let br = Rect::new(bx, mr.y + (58.0 - sz) * 0.5, sz, sz);
            ctx.fill_rrect(br, sz * 0.5, if hero { theme::CRISP_WHITE } else { theme::ELEVATED });
            ctx.draw_vector_icon(icon, br.x + sz * 0.5, br.y + sz * 0.5, if hero { 12.0 } else { 10.0 }, if hero { theme::DARK_INK } else { theme::TEXT_PRIMARY });
            hits.push(Hit { id: id.into(), rect: br, act });
            bx += sz + 6.0;
        }
    }

    // 5. BOTTOM-CENTER USER AVATAR + GLASS PIN / UNLOCK PILL
    let shake_dx = if shake_t > 0.0 {
        (shake_t * 28.0).sin() * 14.0 * shake_t
    } else {
        0.0
    };
    let card_w = 328.0;
    let base_y = oy + h - 226.0;

    // Avatar circle (Custom Circular Profile Photo OR Violet Initial Badge!)
    let av_cx = ox + w * 0.5 + shake_dx;
    let av_cy = base_y - 4.0;
    let av_r = 38.0f32;
    ctx.fill_circle(av_cx, av_cy, av_r + 5.0, theme::rgba(124, 92, 255, 0.28));
    let av_rect = Rect::new(av_cx - av_r, av_cy - av_r, av_r * 2.0, av_r * 2.0);
    let mut drew_avatar = false;
    if let Some(av_p) = avatar_path {
        let _l = ctx.push_rrect_mask_layer(av_rect, av_rect, av_r, 1.0);
        drew_avatar = ctx.draw_image_file(av_p, av_rect, 1.0);
        if _l.is_some() { ctx.pop_layer(); }
    }
    if !drew_avatar {
        ctx.fill_circle(av_cx, av_cy, av_r, theme::accent());
        let initial = username.chars().next().unwrap_or('A').to_uppercase().to_string();
        ctx.draw_text_center(&initial, Rect::new(av_cx - av_r, av_cy - 18.0, av_r * 2.0, 36.0), TextStyle::Title22Bold, theme::TEXT_PRIMARY);
    }
    ctx.stroke_circle(av_cx, av_cy, av_r + 1.0, theme::rgba(255, 255, 255, 0.42), 2.0);

    ctx.draw_text_center(
        username,
        Rect::new(ox, base_y + 44.0, w, 24.0),
        TextStyle::Title16Semi,
        theme::TEXT_PRIMARY,
    );

    if protected {
        let pin_r = Rect::new(ox + (w - card_w) * 0.5 + shake_dx, base_y + 76.0, card_w, 42.0);
        ctx.fill_card(
            pin_r,
            21.0,
            theme::rgba(18, 18, 28, 0.84),
            if shake_t > 0.0 { theme::CORAL } else { theme::accent_light() },
        );
        let display = if input_len == 0 {
            if use_win_pwd && !has_custom_pwd {
                "Contraseña de Windows · Enter".to_string()
            } else {
                "Contraseña o PIN de AuraLock · Enter".to_string()
            }
        } else {
            "● ".repeat(input_len.min(18))
        };
        ctx.draw_text(
            &display,
            Rect::new(pin_r.x + 18.0, pin_r.y, pin_r.w - 64.0, 42.0),
            TextStyle::Body12Med,
            if input_len == 0 { theme::TEXT_TERTIARY } else { theme::TEXT_PRIMARY },
        );
        let go_r = Rect::new(pin_r.x + pin_r.w - 36.0, pin_r.y + 6.0, 30.0, 30.0);
        ctx.fill_rrect(go_r, 15.0, theme::accent());
        ctx.draw_vector_icon(VectorIcon::ChevronRight, go_r.x + 15.0, go_r.y + 15.0, 12.0, theme::TEXT_PRIMARY);
        hits.push(Hit { id: "lk_go".into(), rect: go_r, act: LockAct::UnlockAttempt });
    } else {
        let btn_r = Rect::new(ox + (w - 220.0) * 0.5, base_y + 74.0, 220.0, 40.0);
        let hov = hovered == Some("lk_unlock");
        ctx.fill_card(
            btn_r,
            20.0,
            if hov { theme::accent_light() } else { theme::accent() },
            theme::rgba(255, 255, 255, 0.24),
        );
        ctx.draw_text_center("Desbloquear AuraOS", btn_r, TextStyle::Body12Semi, theme::TEXT_PRIMARY);
        hits.push(Hit { id: "lk_unlock".into(), rect: btn_r, act: LockAct::UnlockAttempt });
    }

    let hint = if !error_msg.is_empty() {
        error_msg
    } else if protected {
        "Configura tu PIN o fondo en Configuración AuraOS"
    } else {
        "Pulsa Enter, Espacio o haz clic para volver al escritorio"
    };
    ctx.draw_text_center(
        hint,
        Rect::new(ox, base_y + 124.0, w, 18.0),
        TextStyle::Small10Med,
        if !error_msg.is_empty() { theme::CORAL } else { theme::rgba(230, 230, 245, 0.72) },
    );

    // 6. BOTTOM-RIGHT FROSTED WALLPAPER (unprotected only!) & POWER CONTROLS
    let mut pwr_items = Vec::new();
    if !protected {
        pwr_items.push(("lk_wp_pick", "Fondos", VectorIcon::Image, LockAct::TogglePickerDrawer));
    }
    pwr_items.push(("lk_winlock", "Win+L", VectorIcon::Lock, LockAct::WinLock));
    pwr_items.push(("lk_sleep", "Suspender", VectorIcon::Sleep, LockAct::Sleep));
    pwr_items.push(("lk_restart", if confirm_pwr == Some("restart") { "Confirmar" } else { "Reiniciar" }, VectorIcon::Restart, LockAct::Restart));
    pwr_items.push(("lk_shutdown", if confirm_pwr == Some("shutdown") { "Confirmar" } else { "Apagar" }, VectorIcon::Power, LockAct::Shutdown));

    let mut px = ox + w - 20.0;
    let py = oy + h - 54.0;
    for (id, lbl, icon, act) in pwr_items.into_iter().rev() {
        let bw = (lbl.len() as f32 * 6.5 + 38.0).max(86.0);
        px -= bw;
        let br = Rect::new(px, py, bw, 34.0);
        let hov = hovered == Some(id);
        let is_danger = (id == "lk_shutdown" && confirm_pwr == Some("shutdown"))
            || (id == "lk_restart" && confirm_pwr == Some("restart"));
        ctx.fill_card(
            br,
            17.0,
            if is_danger { theme::CORAL_BG } else if hov { theme::ELEVATED } else { theme::rgba(16, 16, 24, 0.72) },
            if is_danger { theme::CORAL } else if hov { theme::accent_light() } else { theme::rgba(255, 255, 255, 0.14) },
        );
        ctx.draw_vector_icon(icon, br.x + 16.0, br.y + 17.0, 12.0, if is_danger { theme::CORAL } else { theme::TEXT_PRIMARY });
        ctx.draw_text(lbl, Rect::new(br.x + 28.0, br.y, br.w - 34.0, 34.0), TextStyle::Small10Bold, if is_danger { theme::CORAL } else { theme::TEXT_PRIMARY });
        hits.push(Hit { id: id.into(), rect: br, act });
        px -= 8.0;
    }

    // 7. FLOATING WALLPAPER PICKER DRAWER (unprotected mode only!)
    if picker_open && !protected {
        let dw = 540.0f32.min(w - 48.0);
        let dh = 264.0;
        let dr = Rect::new(ox + w - dw - 20.0, py - dh - 12.0, dw, dh);
        ctx.fill_card(dr, 20.0, theme::rgba(15, 15, 23, 0.94), theme::accent_border());
        ctx.draw_text("Fondos de AuraLock", Rect::new(dr.x + 18.0, dr.y + 14.0, 200.0, 20.0), TextStyle::Title14Semi, theme::TEXT_PRIMARY);

        let browse_r = Rect::new(dr.x + dr.w - 176.0, dr.y + 11.0, 160.0, 26.0);
        ctx.fill_rrect(browse_r, 10.0, theme::accent());
        ctx.draw_text_center("+ Elegir imagen/video", browse_r, TextStyle::Small10Bold, theme::TEXT_PRIMARY);
        hits.push(Hit { id: "lk_pick_file".into(), rect: browse_r, act: LockAct::PickLocalWallpaper });

        let items: Vec<&WallpaperItem> = wallpapers.iter().filter(|wp| wp.id != "external").take(8).collect();
        let cols = 4usize;
        let cw = (dr.w - 36.0 - 24.0) / cols as f32;
        let ch = 92.0;
        for (i, wp) in items.iter().enumerate() {
            let col = i % cols;
            let row = i / cols;
            let cr = Rect::new(dr.x + 18.0 + col as f32 * (cw + 8.0), dr.y + 48.0 + row as f32 * (ch + 10.0), cw, ch);
            let active = wp.id == active_wp_id;
            ctx.fill_card(cr, 12.0, theme::CARD_BG, if active { theme::accent_light() } else { theme::BORDER });
            let img_r = Rect::new(cr.x + 4.0, cr.y + 4.0, cr.w - 8.0, cr.h - 26.0);
            ctx.push_clip(img_r);
            let drew = wp.preview_path.as_deref().map(|p| ctx.draw_image_file(p, img_r, 1.0)).unwrap_or(false);
            if !drew {
                if wp.kind == aura_os::models::WallpaperKind::Preset {
                    wallpaper::draw_wallpaper_preview_in_rect(ctx, &wp.file_path, img_r);
                } else {
                    ctx.fill_gradient_rrect(img_r, 8.0, theme::accent_deep(), theme::CARD_BG);
                }
            }
            ctx.pop_clip();
            ctx.draw_text(&wp.title, Rect::new(cr.x + 8.0, cr.y + cr.h - 20.0, cr.w - 16.0, 16.0), TextStyle::Small9Reg, theme::TEXT_PRIMARY);
            hits.push(Hit { id: format!("lk_wp_{}", i), rect: cr, act: LockAct::SelectWallpaper(wp.id.clone()) });
        }
    }
}

fn current_clock_and_date() -> (String, String) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    let time = format!("{:02}:{:02}", st.wHour, st.wMinute);
    let dow = match st.wDayOfWeek {
        0 => "domingo",
        1 => "lunes",
        2 => "martes",
        3 => "miércoles",
        4 => "jueves",
        5 => "viernes",
        _ => "sábado",
    };
    let mon = match st.wMonth {
        1 => "enero",
        2 => "febrero",
        3 => "marzo",
        4 => "abril",
        5 => "mayo",
        6 => "junio",
        7 => "julio",
        8 => "agosto",
        9 => "septiembre",
        10 => "octubre",
        11 => "noviembre",
        _ => "diciembre",
    };
    (time, format!("{}, {} de {}", dow, st.wDay, mon))
}

unsafe extern "system" fn lock_bg_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn lock_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        let close_bg = LOCK_RT.with(|c| {
            c.try_borrow_mut()
                .ok()
                .and_then(|mut g| {
                    g.as_mut().and_then(|r| {
                        let ok = !r.is_protected();
                        if ok {
                            zeroize_string(&mut r.input);
                            r.gpu_backdrop = None;
                            if let Some(mut v) = r.video.take() {
                                v.stop_now();
                            }
                            Some(r.hwnd_bg)
                        } else {
                            None
                        }
                    })
                })
        });
        if let Some(hwnd_bg) = close_bg {
            uninstall_lock_hook();
            let _ = KillTimer(hwnd, TIMER_FRAME);
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = DestroyWindow(hwnd);
            hide_and_destroy_window(hwnd_bg);
            PostQuitMessage(0);
        }
        return LRESULT(0);
    }
    if msg == WM_DESTROY {
        uninstall_lock_hook();
        PostQuitMessage(0);
        return LRESULT(0);
    }
    if (msg == WM_ACTIVATE && ((wparam.0 & 0xFFFF) as u32) == WA_INACTIVE) || msg == WM_KILLFOCUS {
        if LOCK_PROTECTED_FLAG.load(Ordering::Relaxed) {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(hwnd);
        }
        return LRESULT(0);
    }

    let handled = LOCK_RT.with(|cell| {
        let Ok(mut opt) = cell.try_borrow_mut() else { return false };
        let Some(rt) = opt.as_mut() else { return false };

        match msg {
            WM_TIMER if wparam.0 == TIMER_FRAME => {
                rt.tick();
                true
            }
            WM_MOUSEMOVE => {
                let px = (lparam.0 & 0xFFFF) as i16 as f32;
                let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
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
                } else if rt.picker_open {
                    rt.picker_open = false;
                    rt.redraw();
                } else {
                    rt.confirm_pwr = None;
                    rt.redraw();
                }
                true
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                if vk == VK_RETURN.0 {
                    rt.try_unlock();
                } else if vk == VK_BACK.0 {
                    rt.input.pop();
                    rt.error_msg.clear();
                    rt.redraw();
                } else if vk == VK_ESCAPE.0 {
                    if rt.picker_open {
                        rt.picker_open = false;
                        rt.redraw();
                    } else if !rt.is_protected() {
                        rt.unlock_and_exit();
                    } else {
                        rt.input.clear();
                        rt.error_msg.clear();
                        rt.redraw();
                    }
                } else if vk == VK_SPACE.0 && !rt.is_protected() {
                    rt.unlock_and_exit();
                }
                true
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(wparam.0 as u32) {
                    if !ch.is_control() && rt.is_protected() && rt.input.chars().count() < 128 {
                        rt.input.push(ch);
                        rt.error_msg.clear();
                        rt.redraw();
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

fn capture_lock_png(out_png: &Path) {
    let Ok(mut gpu) = GpuEngine::new() else { return };
    let _ = theme::load_active_palette();
    let settings = load_settings();
    gradient_waves::set_tuning(settings.waves_speed, settings.waves_relief);
    gradient_waves::set_custom_color(&settings.waves_custom_color);
    let custom = load_custom_items();
    let wallpapers = wallpaper::scan_wallpapers(&custom);
    let active_wp = effective_lock_wallpaper_id(&settings.lock_wallpaper_id, &settings.wallpaper_id);
    let active_img = active_wp
        .strip_prefix("image:")
        .map(|s| s.to_string())
        .or_else(|| {
            wallpapers
                .iter()
                .find(|w| w.id == active_wp)
                .and_then(|w| resolve_lock_image_path_with(w, |p| Path::new(p).exists()))
        });
    let username = if !settings.lock_display_name.trim().is_empty() {
        settings.lock_display_name.clone()
    } else {
        std::env::var("USERNAME").unwrap_or_else(|_| "Usuario".into())
    };
    let avatar_path = if !settings.lock_avatar_path.trim().is_empty() && Path::new(&settings.lock_avatar_path).exists() {
        Some(settings.lock_avatar_path.clone())
    } else {
        None
    };
    let weather = system::load_cached_weather().unwrap_or_else(system::fetch_weather_blocking);
    let np = NowPlaying {
        title: "Midnight City".into(),
        artist: "M83".into(),
        album: "Hurry Up, We're Dreaming".into(),
        source_app: "Spotify".into(),
        cover_path: None,
        is_playing: true,
        active: true,
        position_sec: 92.0,
        duration_sec: 243.0,
        has_timeline: true,
        sampled_at_unix_ms: 0,
    };

    let _ = gpu.render_to_png(1440, 900, out_png, |ctx| {
        let mut hits = Vec::new();
        render_lock_screen(
            ctx,
            1440.0,
            900.0,
            (0.0, 0.0, 1440.0, 900.0),
            &active_wp,
            active_img.as_deref(),
            avatar_path.as_deref(),
            None,
            &username,
            true,
            false,
            true,
            4,
            "",
            0.0,
            1.4,
            false,
            &wallpapers,
            &weather,
            &np,
            true,
            false,
            None,
            None,
            &mut hits,
        );
    });
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1].eq_ignore_ascii_case("--capture") {
        capture_lock_png(Path::new(&args[2]));
        return;
    }
    let boot_lock = args.iter().any(|a| a.eq_ignore_ascii_case("--boot-lock"));
    if boot_lock {
        unsafe {
            let _ = SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
        }
    }

    if !win32_shell::acquire_single_instance_mutex("AuraLock_SingleInstance_v43") {
        return;
    }

    let Ok(mut gpu) = GpuEngine::new() else { return };
    gpu.enable_async_loader();
    let (pri_w, pri_h) = win32_shell::screen_size();
    let (vx, vy, vw, vh) = unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw > 0 && vh > 0 { (vx, vy, vw, vh) } else { (0, 0, pri_w, pri_h) }
    };
    let pri_rect = ((-vx) as f32, (-vy) as f32, pri_w as f32, pri_h as f32);
    let _ = theme::load_active_palette();
    let settings = load_settings();
    gradient_waves::set_tuning(settings.waves_speed, settings.waves_relief);
    gradient_waves::set_custom_color(&settings.waves_custom_color);
    let custom = load_custom_items();
    let wallpapers = wallpaper::scan_wallpapers(&custom);

    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let cls_bg = win32_shell::to_wide("AuraLock_GPU_BG_v43");
    let cls_name = win32_shell::to_wide("AuraLock_GPU_v43_Wnd");
    unsafe {
        let wc_bg = WNDCLASSW {
            lpfnWndProc: Some(lock_bg_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls_bg.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc_bg);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(lock_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
    }

    let bg_title = win32_shell::to_wide("AuraLockBg");
    let hwnd_bg = unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            PCWSTR(cls_bg.as_ptr()),
            PCWSTR(bg_title.as_ptr()),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .unwrap_or_default()
    };

    let title = win32_shell::to_wide("AuraLock");
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST,
            PCWSTR(cls_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .unwrap_or_default()
    };
    if hwnd.is_invalid() {
        return;
    }

    aura_window::apply_app_icon(hwnd);
    let Ok(surf) = WindowSurface::new(&gpu, hwnd, vw as u32, vh as u32) else { return };

    // Async MTA weather & now-playing poller (0ms UI block!)
    let (bg_tx, bg_rx) = mpsc::channel();
    let tx_w = bg_tx.clone();
    std::thread::spawn(move || {
        let _ = tx_w.send(LockBgMsg::Weather(system::fetch_weather_blocking()));
    });
    std::thread::spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            );
        }
        loop {
            let np = audio::get_now_playing();
            if bg_tx.send(LockBgMsg::Media(np)).is_err() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1200));
        }
    });

    let username = std::env::var("USERNAME").unwrap_or_else(|_| "Usuario".into());
    let display_name = if !settings.lock_display_name.trim().is_empty() {
        settings.lock_display_name.clone()
    } else {
        username.clone()
    };
    let init_wp = effective_lock_wallpaper_id(&settings.lock_wallpaper_id, &settings.wallpaper_id);

    let mut rt = LockRuntime {
        hwnd,
        hwnd_bg,
        gpu,
        surf,
        gpu_backdrop: None,
        width: vw as f32,
        height: vh as f32,
        pri_w,
        pri_h,
        pri_rect,
        settings,
        wallpapers,
        active_wp_id: init_wp.clone(),
        active_img_path: None,
        video: None,
        video_seq: 0,
        video_dims: (0, 0),
        video_buf: Vec::new(),
        username,
        display_name,
        input: String::new(),
        error_msg: String::new(),
        shake_t: 0.0,
        phase: 0.0,
        fade_in: if boot_lock { 1.0 } else { 0.0 },
        picker_open: false,
        now_playing: NowPlaying::default(),
        weather: system::load_cached_weather().unwrap_or_default(),
        bg_rx,
        hits: Vec::new(),
        hovered_id: None,
        last_frame: Instant::now(),
        last_clock_sec: unsafe { GetLocalTime().wSecond },
        confirm_pwr: None,
        failed_attempts: 0,
        locked_until: None,
    };
    let start_protected = rt.is_protected();
    // Queue the HD lock backdrop BEFORE prewarming 360px picker drawer thumbnails so HD loads first.
    rt.apply_wallpaper(&init_wp);
    let preview_paths: Vec<String> = rt
        .wallpapers
        .iter()
        .filter_map(|w| w.preview_path.clone())
        .collect();
    rt.gpu.prewarm_images(preview_paths);
    rt.redraw();

    LOCK_RT.with(|c| *c.borrow_mut() = Some(rt));
    install_lock_hook(start_protected);

    unsafe {
        if boot_lock {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        win32_shell::bring_to_front(hwnd);
        let _ = SetFocus(hwnd);
        SetTimer(hwnd, TIMER_FRAME, 33, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, TIMER_FRAME);
    }

    uninstall_lock_hook();

    LOCK_RT.with(|c| {
        if let Ok(mut g) = c.try_borrow_mut() {
            if let Some(r) = g.as_mut() {
                if let Some(mut v) = r.video.take() {
                    v.stop_now();
                }
            }
            *g = None;
        }
    });
    // Guarantee clean immediate process exit so Media Foundation / MTA threads NEVER linger as a zombie!
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_lock_wallpaper_id_resolves_desktop_sync() {
        assert_eq!(
            effective_lock_wallpaper_id("", "preset:rb_dither"),
            "preset:rb_dither"
        );
        assert_eq!(
            effective_lock_wallpaper_id("external", "preset:holo_glass"),
            "preset:holo_glass"
        );
        assert_eq!(
            effective_lock_wallpaper_id("", ""),
            "preset:waves_ocean"
        );
        assert_eq!(
            effective_lock_wallpaper_id("image:C:\\wall.png", "preset:rb_dither"),
            "image:C:\\wall.png"
        );
    }

    #[test]
    fn lock_video_target_dims_clamps_to_hd_30fps() {
        assert_eq!(lock_video_target_dims(1920, 1080), (1920, 1080, 30));
        assert_eq!(lock_video_target_dims(3840, 2160), (2560, 1440, 30));
        assert_eq!(lock_video_target_dims(800, 600), (1280, 720, 30));
    }

    #[test]
    fn resolve_lock_image_path_prefers_full_file_path_over_preview() {
        let item = WallpaperItem {
            id: "ws_123".to_string(),
            title: "Workshop HD".to_string(),
            subtitle: "Steam Workshop".to_string(),
            kind: WallpaperKind::Image,
            file_path: "C:\\wallpapers\\full_4k.jpg".to_string(),
            preview_path: Some("C:\\wallpapers\\preview_360.jpg".to_string()),
            accent_rgb: (124, 92, 255),
        };
        assert_eq!(
            resolve_lock_image_path_with(&item, |_| true).as_deref(),
            Some("C:\\wallpapers\\full_4k.jpg")
        );
        // Falls back to preview_path only when file_path does not exist
        assert_eq!(
            resolve_lock_image_path_with(&item, |p| p.contains("preview")).as_deref(),
            Some("C:\\wallpapers\\preview_360.jpg")
        );
        // Video wallpapers still use preview_path as static placeholder
        let vid_item = WallpaperItem {
            id: "ws_vid".to_string(),
            title: "Workshop Vid".to_string(),
            subtitle: "Steam Workshop".to_string(),
            kind: WallpaperKind::Video,
            file_path: "C:\\wallpapers\\loop.mp4".to_string(),
            preview_path: Some("C:\\wallpapers\\preview.jpg".to_string()),
            accent_rgb: (124, 92, 255),
        };
        assert_eq!(
            resolve_lock_image_path_with(&vid_item, |_| true).as_deref(),
            Some("C:\\wallpapers\\preview.jpg")
        );
    }
}
