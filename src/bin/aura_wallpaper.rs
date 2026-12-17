#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)]

//! AuraWallpaper v5.5 — Isolated Hardware GPU Wallpaper Subprocess (Video + React Bits GradientWaves)
//! - Mode 1 (`--thumb <video>`): Isolated video thumbnail extractor (keeps Media Foundation out of AuraShell)
//! - Mode 2 (`--video <path>`): Native-resolution 60 FPS DXVA/D3D11 hardware video wallpaper
//! - Mode 3 (`--waves <preset>`): Hardware D3D11 HLSL 3D GradientWaves shader (React Bits 1:1) with
//!   real-time mouse hover swells & click spikes ("picos del fondo"), smooth live color/preset crossfade
//!   via `WM_AURAOS_SETTINGS_CHANGED`, and 0.00% CPU/GPU impact on `AuraShell.exe`!
//! - Mode 4 (`--capture-waves <out.png> <preset> [--spike]`): Offscreen GPU render capture for QA.
//! - True pause (`WM_AURA_WP_PAUSE` / `WM_AURA_WP_RESUME`): 0.00% CPU & 0.00% GPU when covered/gaming!

use aura_os::gradient_waves;
use aura_os::holo_mosaic;
use aura_os::holo_mosaic_gpu::GpuHoloRenderer;
use aura_os::models::{app_data_dir, load_settings};
use aura_os::reactbits_gpu::GpuReactBitsRenderer;
use aura_os::reactbits_shaders;
use aura_os::renderer::{GpuEngine, Rect, WindowSurface};
use aura_os::theme;
use aura_os::video_decoder::{self, NativeVideoStream};
use aura_os::wallpaper;
use aura_os::waves_gpu::GpuWavesRenderer;
use aura_os::win32_shell::{self, to_wide};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, SetPriorityClass, WaitForSingleObject,
    BELOW_NORMAL_PRIORITY_CLASS, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClassNameW, GetCursorPos,
    GetMessageW, GetSystemMetrics, IsWindow, KillTimer, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SetParent, SetTimer, ShowWindow, TranslateMessage,
    WindowFromPoint, HWND_MESSAGE, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOWNOACTIVATE,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_TIMER, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};

const TIMER_WATCHDOG: usize = 1;
const TIMER_WAVES_FRAME: usize = 2;

fn log_worker_error(context: &str, err: &str) {
    let dir = app_data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("AuraWallpaper.log"), format!("[AuraWallpaper] {context}: {err}\n"));
    eprintln!("[AuraWallpaper] {context}: {err}");
}

enum WorkerBackend {
    Video {
        gpu: GpuEngine,
        surf: WindowSurface,
        stream: Option<NativeVideoStream>,
        frame_pending: Arc<AtomicBool>,
        frame_scratch: Vec<u8>,
        last_seq: u64,
    },
    Waves {
        renderer: GpuWavesRenderer,
        last_tick: Instant,
        prev_lbtn_down: bool,
        frame_ms: u32,
        wm_settings_changed: u32,
    },
    Holo {
        renderer: GpuHoloRenderer,
        last_tick: Instant,
        prev_lbtn_down: bool,
        frame_ms: u32,
        wm_settings_changed: u32,
    },
    ReactBits {
        renderer: GpuReactBitsRenderer,
        last_tick: Instant,
        prev_lbtn_down: bool,
        frame_ms: u32,
        wm_settings_changed: u32,
    },
}

struct WpRuntime {
    hwnd: HWND,
    ipc_hwnd: HWND,
    mounted_parent: HWND,
    backend: WorkerBackend,
    parent_pid: u32,
    screen_w: i32,
    screen_h: i32,
    paused: bool,
    trim_countdown: u8,
    idle_ms: u32,
    cur_ms: u32,
    boost_until: Option<Instant>,
    last_cursor: POINT,
}

fn is_on_battery() -> bool {
    unsafe {
        let mut sps = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut sps).is_ok() {
            return sps.BatteryFlag != 128 && sps.BatteryFlag != 255 && sps.ACLineStatus == 0;
        }
    }
    false
}

fn shader_render_budget(sw: i32, sh: i32, perf_mode: bool) -> (u32, u32, u32) {
    let on_bat = is_on_battery();
    if perf_mode || on_bat {
        let rw = (sw.max(640) as u32 / 2).clamp(640, 960);
        let rh = (sh.max(360) as u32 / 2).clamp(360, 540);
        (rw, rh, 55)
    } else {
        let rw = ((sw.max(1280) as u32 * 2) / 3).clamp(800, 1280);
        let rh = ((sh.max(720) as u32 * 2) / 3).clamp(450, 720);
        (rw, rh, 40)
    }
}

fn update_adaptive_shader_timer(rt: &mut WpRuntime, now: Instant, moved_or_clicked: bool, on_desk: bool) {
    if moved_or_clicked && on_desk {
        rt.boost_until = Some(now + Duration::from_millis(1400));
    }
    let want_ms = if rt.boost_until.map(|t| now < t).unwrap_or(false) {
        16
    } else {
        rt.idle_ms
    };
    if want_ms != rt.cur_ms {
        rt.cur_ms = want_ms;
        unsafe {
            SetTimer(rt.hwnd, TIMER_WAVES_FRAME, want_ms, None);
        }
    }
}

thread_local! {
    static WP_RT: RefCell<Option<WpRuntime>> = const { RefCell::new(None) };
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return true;
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return false;
        };
        let wait = WaitForSingleObject(h, 0);
        let _ = CloseHandle(h);
        wait != WAIT_OBJECT_0
    }
}

/// Checks if the screen point `pt` is directly over the desktop / wallpaper layer (not an app window)
fn is_point_on_desktop(pt: POINT) -> bool {
    unsafe {
        let hw = WindowFromPoint(pt);
        if hw.is_invalid() {
            return true;
        }
        let mut buf = [0u16; 64];
        let n = GetClassNameW(hw, &mut buf);
        if n <= 0 {
            return false;
        }
        let cls = String::from_utf16_lossy(&buf[..n as usize]);
        matches!(
            cls.as_str(),
            "SysListView32" | "SHELLDLL_DefView" | "WorkerW" | "Progman" | "FolderView"
        ) || cls == wallpaper::WP_WORKER_CLASS
    }
}

fn sync_waves_from_settings(renderer: &mut GpuWavesRenderer) {
    let settings = load_settings();
    gradient_waves::set_tuning(settings.waves_speed, settings.waves_relief);
    gradient_waves::set_custom_color(&settings.waves_custom_color);
    let key = settings
        .wallpaper_id
        .strip_prefix("preset:")
        .filter(|k| gradient_waves::is_waves_key(k))
        .unwrap_or("waves_ocean");
    if let Some(p) = gradient_waves::preset_by_key(key) {
        let color = gradient_waves::custom_color_rgb().unwrap_or(p.wave_color);
        renderer.set_target_preset(p, color, settings.waves_speed, settings.waves_relief);
    }
}

fn sync_holo_from_settings(renderer: &mut GpuHoloRenderer) {
    let settings = load_settings();
    let key = settings
        .wallpaper_id
        .strip_prefix("preset:")
        .filter(|k| holo_mosaic::is_holo_key(k))
        .unwrap_or("holo_full");
    if let Some(p) = holo_mosaic::preset_by_key(key) {
        let sat = if settings.holo_saturation >= 0.0 {
            Some(settings.holo_saturation)
        } else {
            None
        };
        renderer.set_target_preset(p, Some(settings.holo_speed), sat, &settings.holo_filter);
    }
}

fn sync_rb_from_settings(renderer: &mut GpuReactBitsRenderer) {
    let settings = load_settings();
    if let Some(key) = settings
        .wallpaper_id
        .strip_prefix("preset:")
        .filter(|k| reactbits_shaders::is_rb_key(k))
    {
        if let Some(p) = reactbits_shaders::preset_by_key(key) {
            let _ = renderer.switch_preset(p);
        }
    }
}

unsafe extern "system" fn wp_worker_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Handle live settings reload for smooth GPU color/preset crossfade (zero restart!)
    let handled_settings = WP_RT.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(rt) = guard.as_mut() {
                match &mut rt.backend {
                    WorkerBackend::Waves { renderer, wm_settings_changed, .. } => {
                        if msg == wallpaper::WM_AURA_WP_RELOAD_WAVES
                            || (*wm_settings_changed != 0 && msg == *wm_settings_changed)
                        {
                            sync_waves_from_settings(renderer);
                            if !rt.paused {
                                renderer.render_frame(0.016, 0);
                            }
                            return true;
                        }
                    }
                    WorkerBackend::Holo { renderer, wm_settings_changed, .. } => {
                        if msg == wallpaper::WM_AURA_WP_RELOAD_WAVES
                            || (*wm_settings_changed != 0 && msg == *wm_settings_changed)
                        {
                            sync_holo_from_settings(renderer);
                            if !rt.paused {
                                renderer.render_frame(0.016, 0);
                            }
                            return true;
                        }
                    }
                    WorkerBackend::ReactBits { renderer, wm_settings_changed, .. } => {
                        if msg == wallpaper::WM_AURA_WP_RELOAD_WAVES
                            || (*wm_settings_changed != 0 && msg == *wm_settings_changed)
                        {
                            sync_rb_from_settings(renderer);
                            if !rt.paused {
                                renderer.render_frame(0.016, 0);
                            }
                            return true;
                        }
                    }
                    WorkerBackend::Video { .. } => {}
                }
            }
        }
        false
    });
    if handled_settings {
        return LRESULT(0);
    }

    match msg {
        m if m == wallpaper::WM_AURA_WP_FRAME => {
            WP_RT.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        if let WorkerBackend::Video {
                            surf,
                            stream,
                            frame_pending,
                            frame_scratch,
                            last_seq,
                            ..
                        } = &mut rt.backend
                        {
                            frame_pending.store(false, Ordering::Release);
                            if rt.paused {
                                return;
                            }
                            if let Some(vs) = stream {
                                if let Some((fw, fh)) = vs.swap_latest_frame(last_seq, frame_scratch) {
                                    surf.draw_video_frame(fw, fh, frame_scratch);
                                }
                            }
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_TIMER if wparam.0 == TIMER_WAVES_FRAME => {
            WP_RT.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        if rt.paused {
                            return;
                        }
                        let now = Instant::now();
                        let mut moved_or_clicked = false;
                        let mut on_desk_flag = false;
                        let mut pt = POINT::default();
                        let has_cursor = GetCursorPos(&mut pt).is_ok();
                        if has_cursor {
                            on_desk_flag = is_point_on_desktop(pt);
                            if (pt.x - rt.last_cursor.x).abs() >= 3 || (pt.y - rt.last_cursor.y).abs() >= 3 {
                                rt.last_cursor = pt;
                                moved_or_clicked = true;
                            }
                        }
                        let sw_f = rt.screen_w.max(1) as f32;
                        let sh_f = rt.screen_h.max(1) as f32;
                        match &mut rt.backend {
                            WorkerBackend::Waves {
                                renderer,
                                last_tick,
                                prev_lbtn_down,
                                ..
                            } => {
                                let dt = now.duration_since(*last_tick).as_secs_f32().clamp(0.004, 0.06);
                                *last_tick = now;

                                if has_cursor {
                                    let u = (pt.x as f32 / sw_f).clamp(0.0, 1.0);
                                    let v = (pt.y as f32 / sh_f).clamp(0.0, 1.0);
                                    renderer.update_mouse(u, v, on_desk_flag, dt);

                                    let ldown = (GetAsyncKeyState(0x01) as u16 & 0x8000) != 0;
                                    if ldown && !*prev_lbtn_down && on_desk_flag {
                                        renderer.spawn_click_spike(u, v, 1.25);
                                        moved_or_clicked = true;
                                    }
                                    *prev_lbtn_down = ldown;
                                }

                                renderer.render_frame(dt, 1);
                            }
                            WorkerBackend::Holo {
                                renderer,
                                last_tick,
                                prev_lbtn_down,
                                ..
                            } => {
                                let dt = now.duration_since(*last_tick).as_secs_f32().clamp(0.004, 0.06);
                                *last_tick = now;

                                if has_cursor {
                                    let u = (pt.x as f32 / sw_f).clamp(0.0, 1.0);
                                    let v = (pt.y as f32 / sh_f).clamp(0.0, 1.0);
                                    renderer.update_mouse(u, v, on_desk_flag, dt);

                                    let ldown = (GetAsyncKeyState(0x01) as u16 & 0x8000) != 0;
                                    if ldown && !*prev_lbtn_down && on_desk_flag {
                                        renderer.spawn_click_wave(u, v);
                                        moved_or_clicked = true;
                                    }
                                    *prev_lbtn_down = ldown;
                                }

                                renderer.render_frame(dt, 1);
                            }
                            WorkerBackend::ReactBits {
                                renderer,
                                last_tick,
                                prev_lbtn_down,
                                ..
                            } => {
                                let dt = now.duration_since(*last_tick).as_secs_f32().clamp(0.004, 0.06);
                                *last_tick = now;

                                if has_cursor {
                                    let u = (pt.x as f32 / sw_f).clamp(0.0, 1.0);
                                    let v = (pt.y as f32 / sh_f).clamp(0.0, 1.0);
                                    renderer.update_mouse(u, v, on_desk_flag, dt);

                                    let ldown = (GetAsyncKeyState(0x01) as u16 & 0x8000) != 0;
                                    if ldown && !*prev_lbtn_down && on_desk_flag {
                                        renderer.spawn_click(u, v);
                                        moved_or_clicked = true;
                                    }
                                    *prev_lbtn_down = ldown;
                                }

                                renderer.render_frame(dt, 1);
                            }
                            WorkerBackend::Video { .. } => {}
                        }
                        update_adaptive_shader_timer(rt, now, moved_or_clicked, on_desk_flag);
                    }
                }
            });
            return LRESULT(0);
        }
        m if m == wallpaper::WM_AURA_WP_PAUSE => {
            WP_RT.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        if !rt.paused {
                            rt.paused = true;
                            match &mut rt.backend {
                                WorkerBackend::Video { gpu, stream, .. } => {
                                    if let Some(vs) = stream {
                                        vs.set_paused(true);
                                    }
                                    gpu.trim_gpu();
                                }
                                WorkerBackend::Waves { renderer, .. } => {
                                    let _ = KillTimer(rt.hwnd, TIMER_WAVES_FRAME);
                                    renderer.trim_gpu();
                                }
                                WorkerBackend::Holo { renderer, .. } => {
                                    let _ = KillTimer(rt.hwnd, TIMER_WAVES_FRAME);
                                    renderer.trim_gpu();
                                }
                                WorkerBackend::ReactBits { renderer, .. } => {
                                    let _ = KillTimer(rt.hwnd, TIMER_WAVES_FRAME);
                                    renderer.trim_gpu();
                                }
                            }
                            win32_shell::trim_own_working_set();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        m if m == wallpaper::WM_AURA_WP_RESUME => {
            WP_RT.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        if rt.paused {
                            rt.paused = false;
                            match &mut rt.backend {
                                WorkerBackend::Video { stream, .. } => {
                                    if let Some(vs) = stream {
                                        vs.set_paused(false);
                                    }
                                }
                                WorkerBackend::Waves { last_tick, frame_ms, .. }
                                | WorkerBackend::Holo { last_tick, frame_ms, .. }
                                | WorkerBackend::ReactBits { last_tick, frame_ms, .. } => {
                                    *last_tick = Instant::now();
                                    SetTimer(rt.hwnd, TIMER_WAVES_FRAME, *frame_ms, None);
                                }
                            }
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        m if m == wallpaper::WM_AURA_WP_QUIT || m == WM_CLOSE => {
            let (render_hw, ipc_hw) = WP_RT.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        if let WorkerBackend::Video { stream, .. } = &mut rt.backend {
                            if let Some(mut vs) = stream.take() {
                                vs.stop_now();
                            }
                        }
                        return (rt.hwnd, rt.ipc_hwnd);
                    }
                }
                (hwnd, HWND::default())
            });
            if !render_hw.is_invalid() {
                let _ = KillTimer(render_hw, TIMER_WAVES_FRAME);
                let _ = KillTimer(render_hw, TIMER_WATCHDOG);
                let _ = ShowWindow(render_hw, SW_HIDE);
                let _ = SetParent(render_hw, HWND::default());
                let _ = DestroyWindow(render_hw);
            }
            if !ipc_hw.is_invalid() && ipc_hw != render_hw {
                let _ = DestroyWindow(ipc_hw);
            }
            PostQuitMessage(0);
            return LRESULT(0);
        }
        WM_TIMER if wparam.0 == TIMER_WATCHDOG => {
            let should_exit = WP_RT.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        if rt.parent_pid != 0 && !is_pid_alive(rt.parent_pid) {
                            return true;
                        }
                        if let WorkerBackend::Video { stream, .. } = &rt.backend {
                            if let Some(vs) = stream {
                                if vs.has_failed() {
                                    return true;
                                }
                            }
                        }
                        if rt.mounted_parent.is_invalid() || !IsWindow(rt.mounted_parent).as_bool() {
                            if let Some(target) =
                                wallpaper::attach_wallpaper_window_to_desktop(rt.hwnd, rt.screen_w, rt.screen_h)
                            {
                                rt.mounted_parent = target.parent;
                            }
                        }
                        if rt.trim_countdown > 0 {
                            rt.trim_countdown -= 1;
                            if rt.trim_countdown == 0 {
                                match &rt.backend {
                                    WorkerBackend::Waves { renderer, .. } => renderer.trim_gpu(),
                                    WorkerBackend::Holo { renderer, .. } => renderer.trim_gpu(),
                                    WorkerBackend::ReactBits { renderer, .. } => renderer.trim_gpu(),
                                    WorkerBackend::Video { gpu, .. } => gpu.trim_gpu(),
                                }
                                win32_shell::trim_own_working_set();
                            }
                        }
                    }
                }
                false
            });
            if should_exit {
                let _ = PostMessageW(hwnd, wallpaper::WM_AURA_WP_QUIT, WPARAM(0), LPARAM(0));
            }
            return LRESULT(0);
        }
        WM_DISPLAYCHANGE => {
            WP_RT.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(rt) = guard.as_mut() {
                        let sw = GetSystemMetrics(SM_CXSCREEN).max(640);
                        let sh = GetSystemMetrics(SM_CYSCREEN).max(360);
                        rt.screen_w = sw;
                        rt.screen_h = sh;
                        if let Some(target) =
                            wallpaper::attach_wallpaper_window_to_desktop(rt.hwnd, sw, sh)
                        {
                            rt.mounted_parent = target.parent;
                        }
                        match &mut rt.backend {
                            WorkerBackend::Waves { renderer, .. } => {
                                renderer.update_output_size(sw as f32, sh as f32);
                                if !rt.paused {
                                    renderer.render_frame(0.0, 0);
                                }
                            }
                            WorkerBackend::Holo { renderer, .. } => {
                                renderer.update_output_size(sw as f32, sh as f32);
                                if !rt.paused {
                                    renderer.render_frame(0.0, 0);
                                }
                            }
                            WorkerBackend::ReactBits { renderer, .. } => {
                                renderer.update_output_size(sw as f32, sh as f32);
                                if !rt.paused {
                                    renderer.render_frame(0.0, 0);
                                }
                            }
                            WorkerBackend::Video { gpu, surf, .. } => {
                                surf.ensure_size(gpu, sw as u32, sh as u32);
                            }
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn create_worker_windows(sw: i32, sh: i32) -> Option<(HWND, HWND)> {
    unsafe {
        if let Some(prev) = wallpaper::find_video_worker_ipc_hwnd() {
            let _ = PostMessageW(prev, wallpaper::WM_AURA_WP_QUIT, WPARAM(0), LPARAM(0));
            std::thread::sleep(std::time::Duration::from_millis(80));
        }

        let cls_w = to_wide(wallpaper::WP_WORKER_CLASS);
        let ipc_cls_w = to_wide(wallpaper::WP_IPC_CLASS);
        let hinst = GetModuleHandleW(None).ok()?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wp_worker_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls_w.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let ipc_wc = WNDCLASSW {
            lpfnWndProc: Some(wp_worker_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(ipc_cls_w.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&ipc_wc);

        let ipc_title = to_wide("AuraWallpaperIPC");
        let ipc_hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(ipc_cls_w.as_ptr()),
            PCWSTR(ipc_title.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();

        let title = to_wide("AuraWallpaperWorker");
        // Keep top-level until swapchain/DComp target is created; caller attaches to WorkerW/Progman afterwards.
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            PCWSTR(cls_w.as_ptr()),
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
        .ok()?;
        Some((hwnd, ipc_hwnd))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();

    // Mode 1: One-shot isolated thumbnail extraction (keeps Media Foundation 100% out of AuraShell.exe!)
    if let Some(pos) = args.iter().position(|a| a == "--thumb") {
        if let Some(path) = args.get(pos + 1) {
            let _ = video_decoder::extract_video_thumbnail(path);
        }
        return;
    }

    // Mode 4a: Compile-verify ALL HLSL shaders (GradientWaves + HoloMosaic + all 16 React Bits shaders!)
    if args.iter().any(|a| a == "--verify-all-shaders") {
        let mut errs = Vec::new();
        if let Err(e) = GpuWavesRenderer::new_offscreen(128, 128, &gradient_waves::PRESETS[0], gradient_waves::PRESETS[0].wave_color) {
            errs.push(format!("GradientWaves: {e}"));
        }
        if let Err(e) = GpuHoloRenderer::new_offscreen(128, 128, &holo_mosaic::PRESETS[0], None, None, "none") {
            errs.push(format!("HoloMosaic: {e}"));
        }
        let rb_count = match aura_os::reactbits_gpu::verify_all_shaders() {
            Ok(n) => n,
            Err(e) => {
                errs.push(e);
                0
            }
        };
        if !errs.is_empty() {
            let msg = errs.join("\n");
            let _ = std::fs::write(
                args.iter()
                    .position(|a| a == "--log")
                    .and_then(|p| args.get(p + 1))
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("shader_verify.log")),
                &msg,
            );
            eprintln!("SHADER VERIFY FAILED:\n{msg}");
            std::process::exit(1);
        }
        let ok_msg = format!("VERIFIED_ALL_SHADERS: {}/{} OK (Waves + HoloMosaic + {} ReactBits)\n", rb_count + 2, rb_count + 2, rb_count);
        if let Some(p) = args.iter().position(|a| a == "--log").and_then(|i| args.get(i + 1)) {
            let _ = std::fs::write(p, &ok_msg);
        }
        println!("{ok_msg}");
        return;
    }

    // Mode 4b: Offscreen Hardware GPU GradientWaves PNG capture for visual QA
    if let Some(pos) = args.iter().position(|a| a == "--capture-waves") {
        let out = args.get(pos + 1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("waves_gpu.png"));
        let key = args.get(pos + 2).map(|s| s.as_str()).unwrap_or("waves_aurora");
        let with_spike = args.iter().any(|a| a == "--spike");
        let preset = gradient_waves::preset_by_key(key).unwrap_or(&gradient_waves::PRESETS[4]);
        match GpuWavesRenderer::new_offscreen(1600, 900, preset, preset.wave_color) {
            Ok(mut r) => {
                r.anim_time = 3.2;
                if with_spike {
                    r.spawn_click_spike(0.56, 0.56, 1.45);
                    r.render_frame(0.14, 0);
                } else {
                    r.render_frame(0.016, 0);
                }
                if let Err(e) = r.save_offscreen_png(&out) {
                    eprintln!("capture-waves save error: {e}");
                    std::process::exit(1);
                }
            }
            Err(e) => {
                eprintln!("capture-waves GPU init error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    // Mode 4c: Offscreen Hardware GPU HoloMosaic PNG capture for visual QA
    if let Some(pos) = args.iter().position(|a| a == "--capture-holo") {
        let out = args.get(pos + 1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("holo_gpu.png"));
        let key = args.get(pos + 2).map(|s| s.as_str()).unwrap_or("holo_full");
        let with_wave = args.iter().any(|a| a == "--wave");
        let filter = args
            .iter()
            .position(|a| a == "--filter")
            .and_then(|i| args.get(i + 1))
            .map(|s| s.as_str())
            .unwrap_or("none");
        let preset = holo_mosaic::preset_by_key(key).unwrap_or(&holo_mosaic::PRESETS[0]);
        match GpuHoloRenderer::new_offscreen(1600, 900, preset, None, None, filter) {
            Ok(mut r) => {
                r.set_target_preset(preset, None, None, filter);
                r.update_mouse(0.54, 0.48, true, 0.016);
                if with_wave {
                    r.spawn_click_wave(0.52, 0.50);
                    for _ in 0..18 {
                        r.render_frame(0.025, 0);
                    }
                } else {
                    r.render_frame(0.016, 0);
                }
                if let Err(e) = r.save_offscreen_png(&out) {
                    eprintln!("capture-holo save error: {e}");
                    std::process::exit(1);
                }
            }
            Err(e) => {
                eprintln!("capture-holo GPU init error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    // Mode 4d: Offscreen Hardware GPU React Bits Shader PNG capture for visual QA
    if let Some(pos) = args.iter().position(|a| a == "--capture-rb") {
        let out = args.get(pos + 1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("rb_gpu.png"));
        let key = args.get(pos + 2).map(|s| s.as_str()).unwrap_or("rb_aurora");
        let with_click = args.iter().any(|a| a == "--click");
        let preset = reactbits_shaders::preset_by_key(key).unwrap_or(&reactbits_shaders::PRESETS[0]);
        match GpuReactBitsRenderer::new_offscreen(1280, 720, preset) {
            Ok(mut r) => {
                r.update_mouse(0.56, 0.46, true, 0.016);
                if with_click {
                    r.spawn_click(0.52, 0.48);
                    for _ in 0..12 {
                        r.render_frame(0.025, 0);
                    }
                } else {
                    r.render_frame(0.016, 0);
                }
                if let Err(e) = r.save_offscreen_png(&out) {
                    eprintln!("capture-rb save error: {e}");
                    std::process::exit(1);
                }
            }
            Err(e) => {
                eprintln!("capture-rb GPU init error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    let mut video_path = String::new();
    let mut waves_key = String::new();
    let mut holo_key = String::new();
    let mut rb_key = String::new();
    let mut max_w_arg: u32 = 0;
    let mut max_h_arg: u32 = 0;
    let mut max_fps: u32 = 60;
    let mut perf_mode = false;
    let mut start_paused = false;
    let mut parent_pid: u32 = 0;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--video" if i + 1 < args.len() => {
                video_path = args[i + 1].clone();
                i += 2;
            }
            "--waves" if i + 1 < args.len() => {
                waves_key = args[i + 1].clone();
                i += 2;
            }
            "--holo" if i + 1 < args.len() => {
                holo_key = args[i + 1].clone();
                i += 2;
            }
            "--rb" if i + 1 < args.len() => {
                rb_key = args[i + 1].clone();
                i += 2;
            }
            "--max-w" if i + 1 < args.len() => {
                max_w_arg = args[i + 1].parse().unwrap_or(0);
                i += 2;
            }
            "--max-h" if i + 1 < args.len() => {
                max_h_arg = args[i + 1].parse().unwrap_or(0);
                i += 2;
            }
            "--max-fps" if i + 1 < args.len() => {
                max_fps = args[i + 1].parse().unwrap_or(60).clamp(15, 60);
                i += 2;
            }
            "--perf" if i + 1 < args.len() => {
                perf_mode = args[i + 1] == "1" || args[i + 1].eq_ignore_ascii_case("true");
                i += 2;
            }
            "--paused" if i + 1 < args.len() => {
                start_paused = args[i + 1] == "1" || args[i + 1].eq_ignore_ascii_case("true");
                i += 2;
            }
            "--parent-pid" if i + 1 < args.len() => {
                parent_pid = args[i + 1].parse().unwrap_or(0);
                i += 2;
            }
            _ => {
                if video_path.is_empty() && waves_key.is_empty() && holo_key.is_empty() && rb_key.is_empty() && !args[i].starts_with("--") {
                    video_path = args[i].clone();
                }
                i += 1;
            }
        }
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
        let sw = GetSystemMetrics(SM_CXSCREEN).max(1280);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(720);

        // Mode 3: Isolated Hardware GPU GradientWaves Shader (React Bits 1:1, 0% AuraShell CPU!)
        if !waves_key.is_empty() {
            let Some((hwnd, ipc_hwnd)) = create_worker_windows(sw, sh) else {
                return;
            };
            let settings = load_settings();
            gradient_waves::set_tuning(settings.waves_speed, settings.waves_relief);
            gradient_waves::set_custom_color(&settings.waves_custom_color);
            let preset = gradient_waves::preset_by_key(&waves_key).unwrap_or(&gradient_waves::PRESETS[0]);
            let color = gradient_waves::custom_color_rgb().unwrap_or(preset.wave_color);

            let (rw, rh, frame_ms) = shader_render_budget(sw, sh, perf_mode);

            let mut renderer = match GpuWavesRenderer::new_for_hwnd(hwnd, rw, rh, preset, color) {
                Ok(r) => r,
                Err(e) => {
                    log_worker_error("Waves GPU init", &e);
                    let _ = DestroyWindow(hwnd);
                    if !ipc_hwnd.is_invalid() {
                        let _ = DestroyWindow(ipc_hwnd);
                    }
                    std::process::exit(1);
                }
            };
            renderer.render_frame(0.016, 0);
            let mounted_parent = wallpaper::attach_wallpaper_window_to_desktop(hwnd, sw, sh)
                .map(|t| t.parent)
                .unwrap_or_default();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

            let m_set = to_wide("WM_AURAOS_SETTINGS_CHANGED");
            let wm_settings_changed = RegisterWindowMessageW(PCWSTR(m_set.as_ptr()));

            WP_RT.with(|cell| {
                *cell.borrow_mut() = Some(WpRuntime {
                    hwnd,
                    ipc_hwnd,
                    mounted_parent,
                    backend: WorkerBackend::Waves {
                        renderer,
                        last_tick: Instant::now(),
                        prev_lbtn_down: false,
                        frame_ms,
                        wm_settings_changed,
                    },
                    parent_pid,
                    screen_w: sw,
                    screen_h: sh,
                    paused: start_paused,
                    trim_countdown: 3,
                    idle_ms: frame_ms,
                    cur_ms: frame_ms,
                    boost_until: None,
                    last_cursor: POINT::default(),
                });
            });

            SetTimer(hwnd, TIMER_WATCHDOG, 1500, None);
            if !start_paused {
                SetTimer(hwnd, TIMER_WAVES_FRAME, frame_ms, None);
            }

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = KillTimer(hwnd, TIMER_WAVES_FRAME);
            let _ = KillTimer(hwnd, TIMER_WATCHDOG);
            return;
        }

        // Mode 3b: Isolated Hardware GPU HoloMosaic Shader (React Bits 1:1, 0% AuraShell CPU!)
        if !holo_key.is_empty() {
            let Some((hwnd, ipc_hwnd)) = create_worker_windows(sw, sh) else {
                return;
            };
            let settings = load_settings();
            let preset = holo_mosaic::preset_by_key(&holo_key).unwrap_or(&holo_mosaic::PRESETS[0]);
            let (rw, rh, frame_ms) = shader_render_budget(sw, sh, perf_mode);

            let sat = if settings.holo_saturation >= 0.0 {
                Some(settings.holo_saturation)
            } else {
                None
            };
            let mut renderer = match GpuHoloRenderer::new_for_hwnd(
                hwnd,
                rw,
                rh,
                preset,
                Some(settings.holo_speed),
                sat,
                &settings.holo_filter,
            ) {
                Ok(r) => r,
                Err(e) => {
                    log_worker_error("HoloMosaic GPU init", &e);
                    let _ = DestroyWindow(hwnd);
                    if !ipc_hwnd.is_invalid() {
                        let _ = DestroyWindow(ipc_hwnd);
                    }
                    std::process::exit(1);
                }
            };
            renderer.render_frame(0.016, 0);
            let mounted_parent = wallpaper::attach_wallpaper_window_to_desktop(hwnd, sw, sh)
                .map(|t| t.parent)
                .unwrap_or_default();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

            let m_set = to_wide("WM_AURAOS_SETTINGS_CHANGED");
            let wm_settings_changed = RegisterWindowMessageW(PCWSTR(m_set.as_ptr()));

            WP_RT.with(|cell| {
                *cell.borrow_mut() = Some(WpRuntime {
                    hwnd,
                    ipc_hwnd,
                    mounted_parent,
                    backend: WorkerBackend::Holo {
                        renderer,
                        last_tick: Instant::now(),
                        prev_lbtn_down: false,
                        frame_ms,
                        wm_settings_changed,
                    },
                    parent_pid,
                    screen_w: sw,
                    screen_h: sh,
                    paused: start_paused,
                    trim_countdown: 3,
                    idle_ms: frame_ms,
                    cur_ms: frame_ms,
                    boost_until: None,
                    last_cursor: POINT::default(),
                });
            });

            SetTimer(hwnd, TIMER_WATCHDOG, 1500, None);
            if !start_paused {
                SetTimer(hwnd, TIMER_WAVES_FRAME, frame_ms, None);
            }

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = KillTimer(hwnd, TIMER_WAVES_FRAME);
            let _ = KillTimer(hwnd, TIMER_WATCHDOG);
            return;
        }

        // Mode 3c: Isolated Hardware GPU React Bits Free Shaders (16 shaders, hot-swappable, 0% AuraShell CPU!)
        if !rb_key.is_empty() {
            let Some((hwnd, ipc_hwnd)) = create_worker_windows(sw, sh) else {
                return;
            };
            let preset = reactbits_shaders::preset_by_key(&rb_key).unwrap_or(&reactbits_shaders::PRESETS[0]);
            let (rw, rh, frame_ms) = shader_render_budget(sw, sh, perf_mode);

            let mut renderer = match GpuReactBitsRenderer::new_for_hwnd(hwnd, rw, rh, preset) {
                Ok(r) => r,
                Err(e) => {
                    log_worker_error("ReactBits GPU init", &e);
                    let _ = DestroyWindow(hwnd);
                    if !ipc_hwnd.is_invalid() {
                        let _ = DestroyWindow(ipc_hwnd);
                    }
                    std::process::exit(1);
                }
            };
            renderer.render_frame(0.016, 0);
            let mounted_parent = wallpaper::attach_wallpaper_window_to_desktop(hwnd, sw, sh)
                .map(|t| t.parent)
                .unwrap_or_default();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

            let m_set = to_wide("WM_AURAOS_SETTINGS_CHANGED");
            let wm_settings_changed = RegisterWindowMessageW(PCWSTR(m_set.as_ptr()));

            WP_RT.with(|cell| {
                *cell.borrow_mut() = Some(WpRuntime {
                    hwnd,
                    ipc_hwnd,
                    mounted_parent,
                    backend: WorkerBackend::ReactBits {
                        renderer,
                        last_tick: Instant::now(),
                        prev_lbtn_down: false,
                        frame_ms,
                        wm_settings_changed,
                    },
                    parent_pid,
                    screen_w: sw,
                    screen_h: sh,
                    paused: start_paused,
                    trim_countdown: 3,
                    idle_ms: frame_ms,
                    cur_ms: frame_ms,
                    boost_until: None,
                    last_cursor: POINT::default(),
                });
            });

            SetTimer(hwnd, TIMER_WATCHDOG, 1500, None);
            if !start_paused {
                SetTimer(hwnd, TIMER_WAVES_FRAME, frame_ms, None);
            }

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = KillTimer(hwnd, TIMER_WAVES_FRAME);
            let _ = KillTimer(hwnd, TIMER_WATCHDOG);
            return;
        }

        // Mode 2: Isolated Native-Res 60 FPS Video Wallpaper Worker
        if video_path.is_empty() || !std::path::Path::new(&video_path).exists() {
            return;
        }
        let mut gpu = match GpuEngine::new() {
            Ok(g) => g,
            Err(e) => {
                log_worker_error("Video GpuEngine init", &format!("{e:?}"));
                std::process::exit(1);
            }
        };
        let Some((hwnd, ipc_hwnd)) = create_worker_windows(sw, sh) else {
            log_worker_error("Video create_worker_windows", "failed to create HWND");
            std::process::exit(1);
        };
        let mut surf = match WindowSurface::new(&gpu, hwnd, sw as u32, sh as u32) {
            Ok(s) => s,
            Err(e) => {
                log_worker_error("Video WindowSurface init", &format!("{e:?}"));
                let _ = DestroyWindow(hwnd);
                if !ipc_hwnd.is_invalid() {
                    let _ = DestroyWindow(ipc_hwnd);
                }
                std::process::exit(1);
            }
        };

        let wf = sw as f32;
        let hf = sh as f32;
        surf.draw(&mut gpu, |ctx| {
            ctx.fill_rrect(Rect::new(0.0, 0.0, wf, hf), 0.0, theme::CANVAS);
        });
        let mounted_parent = wallpaper::attach_wallpaper_window_to_desktop(hwnd, sw, sh)
            .map(|t| t.parent)
            .unwrap_or_default();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let low_pow = perf_mode || is_on_battery();
        let target_w = if max_w_arg > 0 {
            max_w_arg
        } else if low_pow {
            1280
        } else {
            (sw as u32).clamp(1280, 1920)
        };
        let target_h = if max_h_arg > 0 {
            max_h_arg
        } else if low_pow {
            720
        } else {
            (sh as u32).clamp(720, 1080)
        };
        let target_fps = if low_pow { max_fps.min(24) } else { max_fps.clamp(24, 60) };

        let frame_pending = Arc::new(AtomicBool::new(false));
        let pending_cb = frame_pending.clone();
        let hwnd_raw = hwnd.0 as isize;
        let on_frame: Box<dyn Fn() + Send + 'static> = Box::new(move || {
            if !pending_cb.swap(true, Ordering::AcqRel) {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut std::ffi::c_void),
                    wallpaper::WM_AURA_WP_FRAME,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });

        let stream = NativeVideoStream::spawn_with_callback(
            &video_path,
            target_w,
            target_h,
            target_fps,
            Some(on_frame),
        );
        if start_paused {
            if let Some(vs) = &stream {
                vs.set_paused(true);
            }
        }

        WP_RT.with(|cell| {
            *cell.borrow_mut() = Some(WpRuntime {
                hwnd,
                ipc_hwnd,
                mounted_parent,
                backend: WorkerBackend::Video {
                    gpu,
                    surf,
                    stream,
                    frame_pending,
                    frame_scratch: Vec::new(),
                    last_seq: 0,
                },
                parent_pid,
                screen_w: sw,
                screen_h: sh,
                paused: start_paused,
                trim_countdown: 3,
                idle_ms: 33,
                cur_ms: 33,
                boost_until: None,
                last_cursor: POINT::default(),
            });
        });

        SetTimer(hwnd, TIMER_WATCHDOG, 1500, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = KillTimer(hwnd, TIMER_WATCHDOG);
        WP_RT.with(|cell| {
            if let Ok(mut g) = cell.try_borrow_mut() {
                if let Some(mut rt) = g.take() {
                    if let WorkerBackend::Video { stream, .. } = &mut rt.backend {
                        if let Some(mut vs) = stream.take() {
                            vs.stop_now();
                        }
                    }
                }
            }
        });
    }
}
