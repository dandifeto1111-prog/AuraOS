#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)]

mod agent_bridge;
mod apk_engine;
mod audio;
mod aura_window;
mod bloom_agents;
mod bloom_theme;
mod dev_hub;
mod dock_preview;
mod genie;
mod gradient_waves;
mod holo_mosaic;
mod hotkey_hook;
mod math_eval;
mod models;
mod motion;
mod notifications;
mod radios;
mod reactbits_shaders;
mod renderer;
mod system;
mod telemetry_worker;
mod theme;
mod ui_bloom_dock;
mod ui_bloom_hud;
mod ui_bloom_notch;
mod ui_calendar;
mod ui_clipboard;
mod ui_control_center;
mod ui_dock;
mod ui_launchpad;
mod ui_mode_wheel;
mod ui_notifications;
mod ui_overview;
mod ui_power_menu;
mod ui_state;
mod ui_topbar;
mod ui_widgets;
mod updater;
mod wallpaper;
mod win32_shell;
mod window_styler;

use models::*;
use motion::{CubicBezier, Spring};
use radios::RadioStates;
use renderer::{GpuEngine, Rect, WindowSurface};
use telemetry_worker::{TelemetryCmd, TelemetryUpdate, TelemetryWorker};
use updater::UpdateInfo;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;
use ui_calendar::{CAL_HEIGHT, CAL_WIDTH};
use ui_clipboard::{ClipItem, CLIP_HEIGHT, CLIP_WIDTH, OSD_HEIGHT, OSD_WIDTH};
use ui_control_center::{CC_MAX_H, CC_WIDTH};
use ui_dock::DOCK_THICKNESS;
use ui_notifications::{banners_window_height, NOTIFY_BANNER_W, NOTIFY_PANEL_H, NOTIFY_PANEL_W};
use ui_power_menu::{POWER_MENU_H, POWER_MENU_W};
use ui_state::{Action, AppState, HitRegion, SliderDragKind};
use ui_topbar::TOPBAR_HEIGHT;
use ui_widgets::widget_window_dims;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, UnregisterHotKey,
    MOD_ALT, MOD_CONTROL, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_DOWN, VK_ESCAPE, VK_LEFT,
    VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, IsWindowVisible, KillTimer,
    LoadCursorW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetTimer, SetWindowPos,
    ShowWindow, TranslateMessage, HWND_BOTTOM, HWND_TOPMOST, IDC_ARROW, MA_NOACTIVATE, MSG,
    SWP_NOACTIVATE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, WA_INACTIVE, WM_ACTIVATE, WM_CHAR,
    WM_CLOSE, WM_DESTROY, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const TIMER_ANIM: usize = 1;
const TIMER_FAST: usize = 2;
const TIMER_SLOW: usize = 3;

const HK_OVERVIEW: i32 = 1001;
const HK_FILES: i32 = 1002;
const HK_RESTORE: i32 = 1003;
const HK_LOCK: i32 = 1004;
const HK_TASKS: i32 = 1005;
const HK_MODE_WHEEL: i32 = 1006;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WinKind {
    TopBar,
    Dock,
    DockNotch,
    BloomNotch,
    BloomVolHud,
    BloomBriHud,
    BloomCorners,
    DockMenu,
    ControlCenter,
    PowerMenu,
    Calendar,
    Clipboard,
    VolumeOsd,
    NotifyBanner,
    NotifyPanel,
    Launchpad,
    Overview,
    ModeWheel,
    Widget(WidgetKind),
}

enum NetBgResult {
    WifiAndVpn {
        wifis: Vec<radios::WifiNetwork>,
        vpns: Vec<radios::VpnProfile>,
        details: radios::NetworkDetails,
    },
    RadioAndToast {
        radios: RadioStates,
        toast: Option<(String, bool)>,
    },
    ToastOnly(String, bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilePickKind {
    DevLocal,
    CustomGame,
    CustomWallpaper,
}

struct DesktopWidgetWin {
    kind: WidgetKind,
    hwnd: HWND,
    surf: WindowSurface,
    hits: Vec<HitRegion>,
    hovered: bool,
}

struct StartupCatalog {
    all_apps: Vec<AppEntry>,
    dev_ai_apps: Vec<AppEntry>,
    games: Vec<GameEntry>,
    wallpapers: Vec<WallpaperItem>,
    drives: Vec<DriveInfo>,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct TopBarSig {
    cur_min: u32,
    active_window: String,
    cpu_pct_i: i32,
    ram_tenths: i32,
    master_vol: i32,
    master_muted: bool,
    keyboard_lang: String,
    temp_c: i32,
    city: String,
    playing: bool,
    unread_notify: usize,
    notify_dnd: bool,
    bloom_mode: bool,
    bloom_agent_active: bool,
    bloom_banner_cnt: usize,
}

struct ShellRuntime {
    gpu: GpuEngine,
    state: AppState,
    cpu: system::CpuTracker,
    boost: system::GameBoost,
    wallpaper: wallpaper::WallpaperEngine,
    dock_preview: dock_preview::DockPreviewPopup,
    genie: genie::GenieAnimator,
    startup_rx: Option<Receiver<StartupCatalog>>,
    weather_rx: Option<Receiver<WeatherInfo>>,
    radio_rx: Option<Receiver<RadioStates>>,
    net_bg_tx: mpsc::Sender<NetBgResult>,
    net_bg_rx: Receiver<NetBgResult>,
    dev_hub_rx: Option<Receiver<dev_hub::DevHubSnapshot>>,
    file_pick_rx: Option<Receiver<(FilePickKind, Option<String>)>>,

    hwnd_topbar: HWND,
    hwnd_dock: HWND,
    hwnd_notch: HWND,
    hwnd_bloom_notch: HWND,
    hwnd_bloom_vol_hud: HWND,
    hwnd_bloom_bri_hud: HWND,
    hwnd_bloom_corner_l: HWND,
    hwnd_bloom_corner_r: HWND,
    hwnd_dock_menu: HWND,
    hwnd_cc: HWND,
    hwnd_power: HWND,
    hwnd_calendar: HWND,
    hwnd_clipboard: HWND,
    hwnd_osd: HWND,
    hwnd_notify: HWND,
    hwnd_notify_panel: HWND,
    hwnd_launchpad: HWND,
    hwnd_overview: HWND,
    hwnd_mode_wheel: HWND,

    surf_topbar: WindowSurface,
    surf_dock: WindowSurface,
    surf_notch: WindowSurface,
    surf_bloom_notch: WindowSurface,
    surf_bloom_vol_hud: WindowSurface,
    surf_bloom_bri_hud: WindowSurface,
    surf_bloom_corner_l: WindowSurface,
    surf_bloom_corner_r: WindowSurface,
    surf_dock_menu: WindowSurface,
    surf_cc: WindowSurface,
    surf_power: WindowSurface,
    surf_calendar: WindowSurface,
    surf_clipboard: WindowSurface,
    surf_osd: WindowSurface,
    surf_notify: WindowSurface,
    surf_notify_panel: WindowSurface,
    surf_launchpad: WindowSurface,
    surf_overview: WindowSurface,
    surf_mode_wheel: WindowSurface,

    mode_wheel_backdrop: Option<(u64, renderer::DecodedAsset)>,
    mode_wheel_bg_gen: u64,

    widget_wins: Vec<DesktopWidgetWin>,
    dragging_widget: Option<(WidgetKind, i32, i32)>, // (kind, grab_offset_x, grab_offset_y)
    snapped_widget: Option<WidgetKind>,              // Currently magnetically docked widget during drag!

    hits_topbar: Vec<HitRegion>,
    hits_dock: Vec<HitRegion>,
    hits_bloom_notch: Vec<HitRegion>,
    hits_bloom_vol_hud: Vec<HitRegion>,
    hits_bloom_bri_hud: Vec<HitRegion>,
    hits_dock_menu: Vec<HitRegion>,
    hits_cc: Vec<HitRegion>,
    hits_power: Vec<HitRegion>,
    hits_calendar: Vec<HitRegion>,
    hits_clipboard: Vec<HitRegion>,
    hits_notify: Vec<HitRegion>,
    hits_notify_panel: Vec<HitRegion>,
    hits_launchpad: Vec<HitRegion>,
    hits_overview: Vec<HitRegion>,

    cc_content_h: f32,
    lp_content_h: f32,
    notify_panel_content_h: f32,
    screen_w: i32,
    screen_h: i32,
    hidden_for_fullscreen: bool,
    desktop_covered: bool,
    last_frame: Instant,
    wm_activate_existing: u32,
    wm_settings_changed: u32,
    wm_aura_shortcut: u32,
    wm_dock_preview_click: u32,
    wm_genie_minimize: u32,
    last_dock_hover_exit: Instant,
    mouse_in_dock: bool,
    mouse_in_notch: bool,
    dock_hwnd_visible: bool,
    notch_visible: bool,
    dock_geo: (i32, i32, i32, i32),
    slow_tick_count: u32,
    fast_tick_count: u32,
    anim_interval_ms: u32,
    fast_interval_ms: u32,
    music_anim_accum: f32,
    last_clock_min: u32,
    last_fg_hwnd_seen: isize,
    last_topbar_sig: TopBarSig,
    telemetry: TelemetryWorker,
    notify_bridge: notifications::NotificationBridge,
    notify_visible: bool,
    notify_h: i32,
    update_rx: Receiver<UpdateInfo>,
    auto_update_triggered: bool,
    bloom_agent_rx: Receiver<bloom_agents::AgentAlert>,
    bloom_notch_geo: (i32, i32, i32, i32),
    bloom_notch_hwnd_visible: bool,
    mouse_in_bloom_notch: bool,
    bloom_vol_hud_hwnd_visible: bool,
    mouse_in_bloom_vol: bool,
    bloom_bri_hud_hwnd_visible: bool,
    mouse_in_bloom_bri: bool,
    bloom_corners_visible: bool,
    bloom_top_edge_since: Option<Instant>,
    bloom_bottom_edge_since: Option<Instant>,
    fs_peek_notch: bool,
    fs_peek_dock: bool,
    fs_notch_leave_at: Option<Instant>,
    fs_dock_leave_at: Option<Instant>,
}

thread_local! {
    static RUNTIME: RefCell<Option<ShellRuntime>> = RefCell::new(None);
}

fn with_rt<R, F: FnOnce(&mut ShellRuntime) -> R>(f: F) -> Option<R> {
    RUNTIME.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return None;
        };
        guard.as_mut().map(f)
    })
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    std::panic::set_hook(Box::new(|info| {
        let _ = std::fs::write(
            app_data_dir().join("AuraShell_v3.log"),
            format!("Panic: {}\n", info),
        );
        win32_shell::restore_windows_safely();
    }));

    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1].eq_ignore_ascii_case("--capture") {
        run_visual_capture(&PathBuf::from(&args[2]));
        return;
    }

    if !win32_shell::acquire_single_instance_mutex("AuraShell_SingleInstance_Mutex_v3") {
        return;
    }

    if let Err(e) = run_shell() {
        win32_shell::restore_windows_safely();
        let _ = std::fs::write(app_data_dir().join("AuraShell_v3.log"), format!("Error: {:?}", e));
    }
    win32_shell::restore_windows_safely();
}

fn run_shell() -> windows::core::Result<()> {
    let mut gpu = GpuEngine::new()?;
    let (sw, sh) = win32_shell::screen_size();
    let mut state = AppState::new(sw, sh);

    // INSTANT TAKEOVER (<120ms first paint!): hide classic Windows taskbar immediately at logon
    // BEFORE running any slow filesystem scans for apps, games, or wallpapers!
    if state.settings.hide_windows_taskbar {
        win32_shell::set_taskbar_visibility(false);
    }
    if state.settings.lock_on_startup {
        win32_shell::launch_aura_lock();
    }

    // Enable non-blocking background STA icon & thumbnail decoder immediately
    gpu.enable_async_loader();

    // Move heavy catalog scans (135+ apps, Steam/Epic/Riot games, Workshop wallpapers, drives)
    // completely OFF the startup critical path so AuraTopBar + AuraDock + Wallpaper paint in <120ms!
    let custom_snapshot = state.custom_items.clone();
    let (cat_tx, cat_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let all_apps = system::scan_all_apps(&custom_snapshot);
        let dev_ai_apps = system::build_dev_ai_entries(&all_apps, &custom_snapshot);
        let games = system::scan_all_games(&custom_snapshot);
        let wallpapers = wallpaper::scan_wallpapers(&custom_snapshot);
        let drives = system::get_local_drives();
        let _ = cat_tx.send(StartupCatalog {
            all_apps,
            dev_ai_apps,
            games,
            wallpapers,
            drives,
        });
    });

    // Only ultra-fast (<2ms) local Win32 queries before first paint — ZERO blocking COM/WinRT calls!
    state.open_windows = win32_shell::get_open_user_windows();
    state.active_window_label = win32_shell::get_active_window_label();
    state.active_user_hwnd = win32_shell::get_active_user_hwnd();
    state.keyboard_lang = win32_shell::get_keyboard_layout_short();
    state.active_keyboard_hkl = win32_shell::get_active_keyboard_hkl();
    state.keyboard_layouts = win32_shell::get_installed_keyboard_layouts();
    let (ru, rt_gb, rp) = system::get_ram_stats();
    state.ram_used_gb = ru;
    state.ram_total_gb = rt_gb;
    state.ram_pct = rp;
    state.update_available_ver = check_pending_update();

    // Async Open-Meteo weather + WinRT Radio states on background threads!
    let (w_tx, w_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = w_tx.send(system::fetch_weather_blocking());
    });
    let (r_tx, r_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = r_tx.send(radios::query_radio_states());
    });

    // Apply v5.1 Material You 3 palette, display brightness/night-light & keep-awake immediately!
    let _ = theme::load_active_palette();
    if state.settings.brightness_pct < 100 || state.settings.night_light {
        win32_shell::apply_display_gamma(state.settings.brightness_pct, state.settings.night_light);
    }
    if state.settings.keep_awake {
        win32_shell::set_keep_awake(true);
    }
    let dh_cfg = state.dev_hub_cfg.clone();
    let (dh_tx, dh_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = dh_tx.send(dev_hub::fetch_dev_hub_snapshot(&dh_cfg));
    });

    // Initialize integrated lightweight Wallpaper Engine (behind desktop icons!)
    let mut wp_engine = wallpaper::WallpaperEngine::new(&gpu, sw, sh);
    wp_engine.set_performance_mode(state.settings.performance_mode);
    gradient_waves::set_tuning(state.settings.waves_speed, state.settings.waves_relief);
    gradient_waves::set_custom_color(&state.settings.waves_custom_color);
    let init_wp = state.settings.wallpaper_id.clone();
    wp_engine.set_wallpaper(&mut gpu, &init_wp);

    // Register shared Win32 window class
    let hinst = unsafe { GetModuleHandleW(None)? };
    let cls_name = win32_shell::to_wide("AuraOS_Rust_v3_Wnd");
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
    }

    let is_left = !state.settings.dock_position.eq_ignore_ascii_case("Bottom");
    let top_h = TOPBAR_HEIGHT as i32;
    let body_h = (sh - top_h).max(400);

    let hwnd_topbar = create_layered_window(&cls_name, "AuraTopBar", 0, 0, sw, top_h, true, true)?;
    aura_window::apply_app_icon(hwnd_topbar);
    let (dx, dy, dw, dh) = if state.settings.is_bloom_mode() {
        ui_bloom_dock::bloom_dock_geometry(&state, sw, sh, 0.0)
    } else {
        ui_dock::dock_tight_geometry(&state, sw, sh, is_left)
    };
    let hwnd_dock = create_layered_window(&cls_name, "AuraDock", dx, dy, dw, dh, true, true)?;
    let (nx, ny, nw, nh) = ui_dock::notch_geometry(sw, sh, if state.settings.is_bloom_mode() { false } else { is_left });
    let hwnd_notch = create_layered_window(&cls_name, "AuraDockNotch", nx, ny, nw, nh, true, true)?;
    let (bnx, bny, bnw, bnh) = ui_bloom_notch::notch_window_rect(&state, sw);
    let hwnd_bloom_notch = create_layered_window(&cls_name, "AuraBloomNotch", bnx, bny, bnw, bnh, true, true)?;
    let (vhx, vhy, vhw, vhh) = ui_bloom_hud::vol_hud_window_rect(&state, sh);
    let hwnd_bloom_vol_hud = create_layered_window(&cls_name, "AuraBloomVolHud", vhx, vhy, vhw, vhh, true, true)?;
    let (bhx, bhy, bhw, bhh) = ui_bloom_hud::bri_hud_window_rect(&state, sw, sh);
    let hwnd_bloom_bri_hud = create_layered_window(&cls_name, "AuraBloomBriHud", bhx, bhy, bhw, bhh, true, true)?;
    let csz = ui_bloom_hud::CORNER_SIZE;
    let hwnd_bloom_corner_l = create_layered_window_ex(&cls_name, "AuraBloomCornerL", 0, 0, csz, csz, true, true, true)?;
    let hwnd_bloom_corner_r = create_layered_window_ex(&cls_name, "AuraBloomCornerR", sw - csz, 0, csz, csz, true, true, true)?;
    let hwnd_dock_menu = create_layered_window(&cls_name, "AuraDockMenu", 100, 100, ui_dock::DOCK_MENU_W as i32, 266, true, false)?;
    let cc_h = (sh - top_h - 18).min(CC_MAX_H as i32);
    let hwnd_cc = create_layered_window(&cls_name, "AuraControlCenter", sw - CC_WIDTH as i32 - 10, top_h + 6, CC_WIDTH as i32, cc_h, true, false)?;
    let hwnd_power = create_layered_window(&cls_name, "AuraPowerMenu", sw - POWER_MENU_W as i32 - 10, top_h + 6, POWER_MENU_W as i32, POWER_MENU_H as i32, true, false)?;
    let cal_x = (sw - CAL_WIDTH as i32) / 2;
    let hwnd_calendar = create_layered_window(&cls_name, "AuraCalendar", cal_x, top_h + 6, CAL_WIDTH as i32, CAL_HEIGHT as i32, true, false)?;
    let clip_x = (sw - CLIP_WIDTH as i32) / 2;
    let clip_y = ((sh - CLIP_HEIGHT as i32) / 2).max(top_h + 16);
    let hwnd_clipboard = create_layered_window(&cls_name, "AuraClipboard", clip_x, clip_y, CLIP_WIDTH as i32, CLIP_HEIGHT as i32, true, false)?;
    let osd_x = (sw - OSD_WIDTH as i32) / 2;
    let osd_y = sh - 138;
    let hwnd_osd = create_layered_window(&cls_name, "AuraOSD", osd_x, osd_y, OSD_WIDTH as i32, OSD_HEIGHT as i32, true, true)?;
    let ntf_x = (sw - NOTIFY_BANNER_W as i32) / 2;
    let hwnd_notify = create_layered_window(&cls_name, "AuraNotify", ntf_x, top_h + 10, NOTIFY_BANNER_W as i32, 86, true, true)?;
    let np_x = (sw - NOTIFY_PANEL_W as i32 - 12).max(12);
    let np_h = (sh - top_h - 20).min(NOTIFY_PANEL_H as i32).max(320);
    let hwnd_notify_panel = create_layered_window(&cls_name, "AuraNotifyPanel", np_x, top_h + 6, NOTIFY_PANEL_W as i32, np_h, true, false)?;
    let hwnd_launchpad = create_layered_window(&cls_name, "AuraLaunchpad", 0, top_h, sw, body_h, true, false)?;
    let hwnd_overview = create_layered_window(&cls_name, "AuraOverview", 0, top_h, sw, body_h, true, false)?;
    let hwnd_mode_wheel = create_layered_window(&cls_name, "AuraModeWheel", 0, 0, sw, sh, true, false)?;

    // Create 6 modular interactive draggable Desktop Widget windows (HWND_BOTTOM)!
    let widget_specs = [
        (WidgetKind::Clock, "AuraWidgetClock"),
        (WidgetKind::Music, "AuraWidgetMusic"),
        (WidgetKind::Weather, "AuraWidgetWeather"),
        (WidgetKind::Monitor, "AuraWidgetMonitor"),
        (WidgetKind::SpotifyAlbum, "AuraWidgetSpotify"),
        (WidgetKind::YtmAlbum, "AuraWidgetYtm"),
    ];
    let mut widget_wins = Vec::new();
    for (wk, title) in widget_specs {
        let cfg = state.widgets.get(wk).cloned().unwrap_or(WidgetConfig {
            kind: wk,
            enabled: false,
            x: 100,
            y: 100,
            size_tier: 1,
        });
        let (ww, wh) = widget_window_dims(wk, cfg.size_tier);
        let hw = create_layered_window(&cls_name, title, cfg.x, cfg.y, ww, wh, false, true)?;
        let (init_w, init_h) = if state.settings.show_desktop_widgets && cfg.enabled {
            (ww as u32, wh as u32)
        } else {
            (2, 2)
        };
        let surf = WindowSurface::new(&gpu, hw, init_w, init_h)?;
        widget_wins.push(DesktopWidgetWin {
            kind: wk,
            hwnd: hw,
            surf,
            hits: Vec::new(),
            hovered: false,
        });
    }

    // Configure real Windows AppBar + WorkArea reclaiming full bottom 48px!
    if state.settings.hide_windows_taskbar {
        win32_shell::set_taskbar_visibility(false);
    }
    if state.settings.is_bloom_mode() {
        win32_shell::apply_full_work_area(0, state.settings.hide_windows_taskbar);
    } else {
        let _rc = win32_shell::register_top_appbar(hwnd_topbar, sw, top_h);
        win32_shell::apply_full_work_area(top_h, state.settings.hide_windows_taskbar);
    }
    if state.settings.hide_windows_taskbar {
        win32_shell::refresh_maximized_windows();
    }

    // Global hotkeys (Alt+Space, Alt+E, Ctrl+Alt+W, Ctrl+Alt+L for AuraLock, Ctrl+Alt+T for AuraTasks!)
    unsafe {
        let _ = RegisterHotKey(hwnd_topbar, HK_OVERVIEW, MOD_ALT, VK_SPACE.0 as u32);
        let _ = RegisterHotKey(hwnd_topbar, HK_FILES, MOD_ALT, 'E' as u32);
        let _ = RegisterHotKey(hwnd_topbar, HK_RESTORE, MOD_CONTROL | MOD_ALT, 'W' as u32);
        let _ = RegisterHotKey(hwnd_topbar, HK_LOCK, MOD_CONTROL | MOD_ALT, 'L' as u32);
        let _ = RegisterHotKey(hwnd_topbar, HK_TASKS, MOD_CONTROL | MOD_ALT, 'T' as u32);
        let _ = RegisterHotKey(hwnd_topbar, HK_MODE_WHEEL, MOD_ALT, 'M' as u32);
    }

    // v5.1 LAZY SWAPCHAIN TRIMMING: Hidden overlays start at 2x2 (~0 MB GPU RAM!) and expand on demand!
    let surf_topbar = WindowSurface::new(&gpu, hwnd_topbar, sw as u32, top_h as u32)?;
    let surf_dock = WindowSurface::new(&gpu, hwnd_dock, dw as u32, dh as u32)?;
    let surf_notch = WindowSurface::new(&gpu, hwnd_notch, nw as u32, nh as u32)?;
    let surf_bloom_notch = WindowSurface::new(&gpu, hwnd_bloom_notch, bnw.max(2) as u32, bnh.max(2) as u32)?;
    let surf_bloom_vol_hud = WindowSurface::new(&gpu, hwnd_bloom_vol_hud, 2, 2)?;
    let surf_bloom_bri_hud = WindowSurface::new(&gpu, hwnd_bloom_bri_hud, 2, 2)?;
    let surf_bloom_corner_l = WindowSurface::new(&gpu, hwnd_bloom_corner_l, 2, 2)?;
    let surf_bloom_corner_r = WindowSurface::new(&gpu, hwnd_bloom_corner_r, 2, 2)?;
    let surf_dock_menu = WindowSurface::new(&gpu, hwnd_dock_menu, 2, 2)?;
    let surf_cc = WindowSurface::new(&gpu, hwnd_cc, 2, 2)?;
    let surf_power = WindowSurface::new(&gpu, hwnd_power, 2, 2)?;
    let surf_calendar = WindowSurface::new(&gpu, hwnd_calendar, 2, 2)?;
    let surf_clipboard = WindowSurface::new(&gpu, hwnd_clipboard, 2, 2)?;
    let surf_osd = WindowSurface::new(&gpu, hwnd_osd, 2, 2)?;
    let surf_notify = WindowSurface::new(&gpu, hwnd_notify, 2, 2)?;
    let surf_notify_panel = WindowSurface::new(&gpu, hwnd_notify_panel, 2, 2)?;
    let surf_launchpad = WindowSurface::new(&gpu, hwnd_launchpad, 2, 2)?;
    let surf_overview = WindowSurface::new(&gpu, hwnd_overview, 2, 2)?;
    let surf_mode_wheel = WindowSurface::new(&gpu, hwnd_mode_wheel, 2, 2)?;

    let wm_act = unsafe {
        let m = win32_shell::to_wide("WM_AURASHELL_V3_ACTIVATE");
        RegisterWindowMessageW(PCWSTR(m.as_ptr()))
    };
    let wm_cfg = unsafe {
        let m = win32_shell::to_wide("WM_AURAOS_SETTINGS_CHANGED");
        RegisterWindowMessageW(PCWSTR(m.as_ptr()))
    };
    let wm_shortcut = unsafe {
        let m = win32_shell::to_wide("WM_AURAOS_SHORTCUT_V45");
        RegisterWindowMessageW(PCWSTR(m.as_ptr()))
    };
    let wm_preview_click = unsafe {
        let m = win32_shell::to_wide("WM_AURAOS_DOCK_PREVIEW_CLICK_V45");
        RegisterWindowMessageW(PCWSTR(m.as_ptr()))
    };
    let wm_genie_min = unsafe {
        let m = win32_shell::to_wide("WM_AURAOS_GENIE_MINIMIZE");
        RegisterWindowMessageW(PCWSTR(m.as_ptr()))
    };

    // Install lightweight WH_KEYBOARD_LL shortcut bridge (solo Win -> Launchpad, Ctrl+Shift+Esc -> AuraTasks, Win+E/I/S!)
    hotkey_hook::install(hwnd_topbar, wm_shortcut, state.settings.intercept_win_hotkeys);

    let dock_preview = dock_preview::DockPreviewPopup::new(hwnd_topbar, wm_preview_click);
    let genie = genie::GenieAnimator::new(&gpu, sw, sh);

    let upd_settings = state.settings.clone();
    let suppress_init = state.settings.aura_notifications && state.settings.aura_suppress_win_toasts;
    notifications::apply_windows_toast_sound_suppression(suppress_init);
    let notify_bridge = notifications::NotificationBridge::spawn(suppress_init);
    let bloom_agent_rx = bloom_agents::spawn_agent_bridge();
    let (net_bg_tx, net_bg_rx) = mpsc::channel();
    let mut rt = ShellRuntime {
        gpu,
        state,
        cpu: system::CpuTracker::new(),
        boost: system::GameBoost::new(),
        wallpaper: wp_engine,
        dock_preview,
        genie,
        startup_rx: Some(cat_rx),
        weather_rx: Some(w_rx),
        radio_rx: Some(r_rx),
        net_bg_tx,
        net_bg_rx,
        dev_hub_rx: Some(dh_rx),
        file_pick_rx: None,
        hwnd_topbar,
        hwnd_dock,
        hwnd_notch,
        hwnd_bloom_notch,
        hwnd_bloom_vol_hud,
        hwnd_bloom_bri_hud,
        hwnd_bloom_corner_l,
        hwnd_bloom_corner_r,
        hwnd_dock_menu,
        hwnd_cc,
        hwnd_power,
        hwnd_calendar,
        hwnd_clipboard,
        hwnd_osd,
        hwnd_notify,
        hwnd_notify_panel,
        hwnd_launchpad,
        hwnd_overview,
        hwnd_mode_wheel,
        surf_topbar,
        surf_dock,
        surf_notch,
        surf_bloom_notch,
        surf_bloom_vol_hud,
        surf_bloom_bri_hud,
        surf_bloom_corner_l,
        surf_bloom_corner_r,
        surf_dock_menu,
        surf_cc,
        surf_power,
        surf_calendar,
        surf_clipboard,
        surf_osd,
        surf_notify,
        surf_notify_panel,
        surf_launchpad,
        surf_overview,
        surf_mode_wheel,
        mode_wheel_backdrop: None,
        mode_wheel_bg_gen: 0,
        widget_wins,
        dragging_widget: None,
        snapped_widget: None,
        hits_topbar: Vec::new(),
        hits_dock: Vec::new(),
        hits_bloom_notch: Vec::new(),
        hits_bloom_vol_hud: Vec::new(),
        hits_bloom_bri_hud: Vec::new(),
        hits_dock_menu: Vec::new(),
        hits_cc: Vec::new(),
        hits_power: Vec::new(),
        hits_calendar: Vec::new(),
        hits_clipboard: Vec::new(),
        hits_notify: Vec::new(),
        hits_notify_panel: Vec::new(),
        hits_launchpad: Vec::new(),
        hits_overview: Vec::new(),
        cc_content_h: 600.0,
        lp_content_h: 600.0,
        notify_panel_content_h: 0.0,
        screen_w: sw,
        screen_h: sh,
        hidden_for_fullscreen: false,
        desktop_covered: false,
        last_frame: Instant::now(),
        wm_activate_existing: wm_act,
        wm_settings_changed: wm_cfg,
        wm_aura_shortcut: wm_shortcut,
        wm_dock_preview_click: wm_preview_click,
        wm_genie_minimize: wm_genie_min,
        last_dock_hover_exit: Instant::now(),
        mouse_in_dock: false,
        mouse_in_notch: false,
        dock_hwnd_visible: true,
        notch_visible: false,
        dock_geo: (dx, dy, dw, dh),
        slow_tick_count: 0,
        fast_tick_count: 0,
        anim_interval_ms: 16,
        fast_interval_ms: 120,
        music_anim_accum: 0.0,
        last_clock_min: u32::MAX,
        last_fg_hwnd_seen: 0,
        last_topbar_sig: TopBarSig::default(),
        telemetry: TelemetryWorker::spawn(),
        notify_bridge,
        notify_visible: false,
        notify_h: 2,
        update_rx: updater::spawn_update_watcher(upd_settings),
        auto_update_triggered: false,
        bloom_agent_rx,
        bloom_notch_geo: (bnx, bny, bnw, bnh),
        bloom_notch_hwnd_visible: false,
        mouse_in_bloom_notch: false,
        bloom_vol_hud_hwnd_visible: false,
        mouse_in_bloom_vol: false,
        bloom_bri_hud_hwnd_visible: false,
        mouse_in_bloom_bri: false,
        bloom_corners_visible: false,
        bloom_top_edge_since: None,
        bloom_bottom_edge_since: None,
        fs_peek_notch: false,
        fs_peek_dock: false,
        fs_notch_leave_at: None,
        fs_dock_leave_at: None,
    };

    // Initial render & show active shell mode (Bloom Dynamic Island + Dock OR Classic Aura TopBar + Dock)
    rt.apply_ui_shell_style();
    rt.sync_widget_windows_visibility();
    rt.redraw_all_widgets();
    unsafe {
        SetTimer(hwnd_topbar, TIMER_ANIM, 16, None);
        SetTimer(hwnd_topbar, TIMER_FAST, 120, None);
        SetTimer(hwnd_topbar, TIMER_SLOW, 1000, None);
    }

    RUNTIME.with(|cell| *cell.borrow_mut() = Some(rt));

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd_topbar, TIMER_ANIM);
        let _ = KillTimer(hwnd_topbar, TIMER_FAST);
        let _ = KillTimer(hwnd_topbar, TIMER_SLOW);
        let _ = UnregisterHotKey(hwnd_topbar, HK_OVERVIEW);
        let _ = UnregisterHotKey(hwnd_topbar, HK_FILES);
        let _ = UnregisterHotKey(hwnd_topbar, HK_RESTORE);
        let _ = UnregisterHotKey(hwnd_topbar, HK_LOCK);
        let _ = UnregisterHotKey(hwnd_topbar, HK_TASKS);
        let _ = UnregisterHotKey(hwnd_topbar, HK_MODE_WHEEL);
    }

    hotkey_hook::uninstall();
    with_rt(|rt| {
        rt.dock_preview.shutdown();
        rt.genie.shutdown();
        rt.wallpaper.shutdown();
    });
    RUNTIME.with(|cell| {
        if let Ok(mut g) = cell.try_borrow_mut() {
            *g = None;
        }
    });
    Ok(())
}

fn create_layered_window(
    cls: &[u16],
    title: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    topmost: bool,
    no_activate: bool,
) -> windows::core::Result<HWND> {
    create_layered_window_ex(cls, title, x, y, w, h, topmost, no_activate, false)
}

fn create_layered_window_ex(
    cls: &[u16],
    title: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    topmost: bool,
    no_activate: bool,
    click_through: bool,
) -> windows::core::Result<HWND> {
    let wtitle = win32_shell::to_wide(title);
    let mut ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW;
    if topmost {
        ex |= WS_EX_TOPMOST;
    }
    if no_activate {
        ex |= WS_EX_NOACTIVATE;
    }
    if click_through {
        ex |= WS_EX_TRANSPARENT;
    }
    unsafe {
        let hinst = GetModuleHandleW(None)?;
        CreateWindowExW(
            ex,
            PCWSTR(cls.as_ptr()),
            PCWSTR(wtitle.as_ptr()),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            hinst,
            None,
        )
    }
}

fn check_pending_update() -> Option<String> {
    let local_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()))?;
    let local_m: VersionManifest = std::fs::read_to_string(local_dir.join("version.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())?;
    let src_dir = if !local_m.source_dir.is_empty() {
        PathBuf::from(&local_m.source_dir)
    } else {
        PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join(r".gemini\antigravity\scratch\AuraOS-Rust")
    };
    let avail_m: VersionManifest = std::fs::read_to_string(src_dir.join("version.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())?;
    if avail_m.build_number > local_m.build_number {
        Some(avail_m.version)
    } else {
        None
    }
}

impl ShellRuntime {
    fn kind_of(&self, hwnd: HWND) -> Option<WinKind> {
        if hwnd == self.hwnd_topbar { return Some(WinKind::TopBar); }
        if hwnd == self.hwnd_dock { return Some(WinKind::Dock); }
        if hwnd == self.hwnd_notch { return Some(WinKind::DockNotch); }
        if hwnd == self.hwnd_bloom_notch { return Some(WinKind::BloomNotch); }
        if hwnd == self.hwnd_bloom_vol_hud { return Some(WinKind::BloomVolHud); }
        if hwnd == self.hwnd_bloom_bri_hud { return Some(WinKind::BloomBriHud); }
        if hwnd == self.hwnd_bloom_corner_l || hwnd == self.hwnd_bloom_corner_r { return Some(WinKind::BloomCorners); }
        if hwnd == self.hwnd_dock_menu { return Some(WinKind::DockMenu); }
        if hwnd == self.hwnd_cc { return Some(WinKind::ControlCenter); }
        if hwnd == self.hwnd_power { return Some(WinKind::PowerMenu); }
        if hwnd == self.hwnd_calendar { return Some(WinKind::Calendar); }
        if hwnd == self.hwnd_clipboard { return Some(WinKind::Clipboard); }
        if hwnd == self.hwnd_osd { return Some(WinKind::VolumeOsd); }
        if hwnd == self.hwnd_notify { return Some(WinKind::NotifyBanner); }
        if hwnd == self.hwnd_notify_panel { return Some(WinKind::NotifyPanel); }
        if hwnd == self.hwnd_launchpad { return Some(WinKind::Launchpad); }
        if hwnd == self.hwnd_overview { return Some(WinKind::Overview); }
        if hwnd == self.hwnd_mode_wheel { return Some(WinKind::ModeWheel); }
        for w in &self.widget_wins {
            if w.hwnd == hwnd {
                return Some(WinKind::Widget(w.kind));
            }
        }
        None
    }

    fn hits_for(&self, kind: WinKind) -> &[HitRegion] {
        match kind {
            WinKind::TopBar => &self.hits_topbar,
            WinKind::Dock => &self.hits_dock,
            WinKind::BloomNotch => &self.hits_bloom_notch,
            WinKind::BloomVolHud => &self.hits_bloom_vol_hud,
            WinKind::BloomBriHud => &self.hits_bloom_bri_hud,
            WinKind::DockMenu => &self.hits_dock_menu,
            WinKind::DockNotch | WinKind::VolumeOsd | WinKind::ModeWheel | WinKind::BloomCorners => &[],
            WinKind::NotifyBanner => &self.hits_notify,
            WinKind::NotifyPanel => &self.hits_notify_panel,
            WinKind::ControlCenter => &self.hits_cc,
            WinKind::PowerMenu => &self.hits_power,
            WinKind::Calendar => &self.hits_calendar,
            WinKind::Clipboard => &self.hits_clipboard,
            WinKind::Launchpad => &self.hits_launchpad,
            WinKind::Overview => &self.hits_overview,
            WinKind::Widget(wk) => self
                .widget_wins
                .iter()
                .find(|w| w.kind == wk)
                .map(|w| w.hits.as_slice())
                .unwrap_or(&[]),
        }
    }

    fn redraw(&mut self, kind: WinKind) {
        match kind {
            WinKind::TopBar => self.redraw_topbar(),
            WinKind::Dock => self.redraw_dock(),
            WinKind::DockNotch => self.redraw_notch(),
            WinKind::BloomNotch => self.redraw_bloom_notch(),
            WinKind::BloomVolHud => self.redraw_bloom_vol_hud(),
            WinKind::BloomBriHud => self.redraw_bloom_bri_hud(),
            WinKind::BloomCorners => self.redraw_bloom_corners(),
            WinKind::DockMenu => self.redraw_dock_menu(),
            WinKind::ControlCenter => self.redraw_cc(),
            WinKind::PowerMenu => self.redraw_power(),
            WinKind::Calendar => self.redraw_calendar(),
            WinKind::Clipboard => self.redraw_clipboard(),
            WinKind::VolumeOsd => self.redraw_osd(),
            WinKind::NotifyBanner => self.redraw_notify(),
            WinKind::NotifyPanel => self.redraw_notify_panel(),
            WinKind::Launchpad => self.redraw_launchpad(),
            WinKind::Overview => self.redraw_overview(),
            WinKind::ModeWheel => self.redraw_mode_wheel(),
            WinKind::Widget(wk) => self.redraw_widget(wk),
        }
    }

    #[inline]
    fn top_reserved_px(&self) -> i32 {
        if self.state.settings.is_bloom_mode() { 0 } else { TOPBAR_HEIGHT as i32 }
    }

    #[inline]
    fn dock_is_left_effective(&self) -> bool {
        !self.state.settings.is_bloom_mode()
            && !self.state.settings.dock_position.eq_ignore_ascii_case("Bottom")
    }

    fn sync_bloom_notch_target(&mut self) {
        let (tw, th, tr) = ui_bloom_notch::target_notch_dims(&self.state);
        self.state.bloom_notch_w.set_target(tw);
        self.state.bloom_notch_h.set_target(th);
        self.state.bloom_notch_r.set_target(tr);
        self.wake_anim_timer();
    }

    fn sync_bloom_notch_bounds(&mut self, force_redraw: bool) {
        let geo = ui_bloom_notch::notch_window_rect(&self.state, self.screen_w);
        if geo != self.bloom_notch_geo {
            self.bloom_notch_geo = geo;
            let (nx, ny, nw, nh) = geo;
            unsafe {
                let _ = SetWindowPos(self.hwnd_bloom_notch, HWND_TOPMOST, nx, ny, nw, nh, SWP_NOACTIVATE);
            }
            self.surf_bloom_notch.ensure_size(&self.gpu, nw as u32, nh as u32);
            self.redraw_bloom_notch();
        } else if force_redraw {
            self.redraw_bloom_notch();
        }
    }

    fn redraw_bloom_notch(&mut self) {
        let w = self.surf_bloom_notch.width as f32;
        let h = self.surf_bloom_notch.height as f32;
        let state = &self.state;
        let hits = &mut self.hits_bloom_notch;
        self.surf_bloom_notch.draw(&mut self.gpu, |ctx| {
            ui_bloom_notch::render_bloom_notch(ctx, state, w, h, hits);
        });
    }

    fn redraw_bloom_vol_hud(&mut self) {
        let w = self.surf_bloom_vol_hud.width as f32;
        let h = self.surf_bloom_vol_hud.height as f32;
        let state = &self.state;
        let hits = &mut self.hits_bloom_vol_hud;
        self.surf_bloom_vol_hud.draw(&mut self.gpu, |ctx| {
            ui_bloom_hud::render_bloom_vol_hud(ctx, state, w, h, hits);
        });
    }

    fn redraw_bloom_bri_hud(&mut self) {
        let w = self.surf_bloom_bri_hud.width as f32;
        let h = self.surf_bloom_bri_hud.height as f32;
        let state = &self.state;
        let hits = &mut self.hits_bloom_bri_hud;
        self.surf_bloom_bri_hud.draw(&mut self.gpu, |ctx| {
            ui_bloom_hud::render_bloom_bri_hud(ctx, state, w, h, hits);
        });
    }

    fn redraw_bloom_corners(&mut self) {
        let lw = self.surf_bloom_corner_l.width as f32;
        let rw = self.surf_bloom_corner_r.width as f32;
        self.surf_bloom_corner_l.draw(&mut self.gpu, |ctx| ui_bloom_hud::render_bloom_corner(ctx, lw, false));
        self.surf_bloom_corner_r.draw(&mut self.gpu, |ctx| ui_bloom_hud::render_bloom_corner(ctx, rw, true));
    }

    fn sync_bloom_corners(&mut self) {
        let show = self.state.settings.is_bloom_mode()
            && self.state.settings.bloom_corners_enabled
            && !self.hidden_for_fullscreen;
        let csz = ui_bloom_hud::CORNER_SIZE;
        if show {
            self.surf_bloom_corner_l.ensure_size(&self.gpu, csz as u32, csz as u32);
            self.surf_bloom_corner_r.ensure_size(&self.gpu, csz as u32, csz as u32);
            unsafe {
                let _ = SetWindowPos(self.hwnd_bloom_corner_l, HWND_TOPMOST, 0, 0, csz, csz, SWP_NOACTIVATE);
                let _ = SetWindowPos(self.hwnd_bloom_corner_r, HWND_TOPMOST, self.screen_w - csz, 0, csz, csz, SWP_NOACTIVATE);
                if !self.bloom_corners_visible {
                    let _ = ShowWindow(self.hwnd_bloom_corner_l, SW_SHOWNOACTIVATE);
                    let _ = ShowWindow(self.hwnd_bloom_corner_r, SW_SHOWNOACTIVATE);
                }
            }
            self.redraw_bloom_corners();
            self.bloom_corners_visible = true;
        } else if self.bloom_corners_visible {
            unsafe {
                let _ = ShowWindow(self.hwnd_bloom_corner_l, SW_HIDE);
                let _ = ShowWindow(self.hwnd_bloom_corner_r, SW_HIDE);
            }
            self.surf_bloom_corner_l.trim_hidden(&self.gpu);
            self.surf_bloom_corner_r.trim_hidden(&self.gpu);
            self.bloom_corners_visible = false;
        }
    }

    fn open_bloom_notch(&mut self, panel: Option<ui_state::BloomNotchPanel>) {
        self.close_dock_menu();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_calendar();
        self.close_clipboard();
        self.close_notify_panel();
        self.close_launchpad();
        if let Some(p) = panel {
            self.state.bloom_notch_panel = p;
        }
        self.state.bloom_notch_open = true;
        self.state.bloom_notch_hidden = false;
        self.state.bloom_notch_y.set_target(0.0);
        self.sync_bloom_notch_target();
        self.sync_bloom_notch_bounds(true);
        if !self.bloom_notch_hwnd_visible && (!self.hidden_for_fullscreen || self.fs_peek_notch) {
            unsafe { let _ = ShowWindow(self.hwnd_bloom_notch, SW_SHOWNOACTIVATE); }
            self.bloom_notch_hwnd_visible = true;
        }
        win32_shell::bring_to_front(self.hwnd_bloom_notch);
    }

    fn close_bloom_notch(&mut self) {
        if !self.state.bloom_notch_open {
            return;
        }
        self.state.bloom_notch_open = false;
        self.state.bloom_notch_last_closed = Some(Instant::now());
        self.sync_bloom_notch_target();
        self.redraw_bloom_notch();
    }

    fn show_bloom_vol_hud(&mut self, open_mixer: bool) {
        if !self.state.settings.is_bloom_mode() || !self.state.settings.bloom_volume_hud || self.hidden_for_fullscreen {
            return;
        }
        if open_mixer {
            self.state.bloom_vol_mixer_open = true;
        }
        let target_w = ui_bloom_hud::vol_hud_target_logical_w(&self.state);
        self.state.bloom_vol_hud_open = true;
        self.state.bloom_vol_hud_until = Some(Instant::now() + std::time::Duration::from_millis(2100));
        self.state.bloom_vol_hud_x.set_target(0.0);
        self.state.bloom_vol_hud_w.set_target(target_w);
        let (vx, vy, vw, vh) = ui_bloom_hud::vol_hud_window_rect(&self.state, self.screen_h);
        let max_vw = (vw.max((target_w * self.state.settings.bloom_scale.clamp(0.8, 1.3)).ceil() as i32 + 12)).max(2);
        unsafe {
            let _ = SetWindowPos(self.hwnd_bloom_vol_hud, HWND_TOPMOST, vx, vy, max_vw, vh, SWP_NOACTIVATE);
        }
        self.surf_bloom_vol_hud.ensure_size(&self.gpu, max_vw as u32, vh as u32);
        self.redraw_bloom_vol_hud();
        if !self.bloom_vol_hud_hwnd_visible {
            unsafe { let _ = ShowWindow(self.hwnd_bloom_vol_hud, SW_SHOWNOACTIVATE); }
            win32_shell::ensure_topmost(self.hwnd_bloom_vol_hud);
            self.bloom_vol_hud_hwnd_visible = true;
        }
        self.wake_anim_timer();
    }

    fn show_bloom_bri_hud(&mut self) {
        if !self.state.settings.is_bloom_mode() || !self.state.settings.bloom_brightness_hud || self.hidden_for_fullscreen {
            return;
        }
        self.state.bloom_bri_hud_open = true;
        self.state.bloom_bri_hud_until = Some(Instant::now() + std::time::Duration::from_millis(2000));
        self.state.bloom_bri_hud_x.set_target(0.0);
        let (bx, by, bw, bh) = ui_bloom_hud::bri_hud_window_rect(&self.state, self.screen_w, self.screen_h);
        unsafe {
            let _ = SetWindowPos(self.hwnd_bloom_bri_hud, HWND_TOPMOST, bx, by, bw, bh, SWP_NOACTIVATE);
        }
        self.surf_bloom_bri_hud.ensure_size(&self.gpu, bw as u32, bh as u32);
        self.redraw_bloom_bri_hud();
        if !self.bloom_bri_hud_hwnd_visible {
            unsafe { let _ = ShowWindow(self.hwnd_bloom_bri_hud, SW_SHOWNOACTIVATE); }
            win32_shell::ensure_topmost(self.hwnd_bloom_bri_hud);
            self.bloom_bri_hud_hwnd_visible = true;
        }
        self.wake_anim_timer();
    }

    fn apply_ui_shell_style(&mut self) {
        let is_bloom = self.state.settings.is_bloom_mode();
        self.dock_geo = (0, 0, 0, 0);
        let is_left = self.dock_is_left_effective();
        let (nx, ny, nw, nh) = ui_dock::notch_geometry(self.screen_w, self.screen_h, is_left);
        unsafe {
            let _ = SetWindowPos(self.hwnd_notch, HWND_TOPMOST, nx, ny, nw, nh, SWP_NOACTIVATE);
        }
        self.surf_notch.resize(&self.gpu, nw as u32, nh as u32);
        self.redraw_notch();

        if is_bloom {
            win32_shell::unregister_top_appbar();
            win32_shell::apply_full_work_area(0, self.state.settings.hide_windows_taskbar);
            unsafe {
                let _ = ShowWindow(self.hwnd_topbar, SW_HIDE);
                if self.notify_visible {
                    let _ = ShowWindow(self.hwnd_notify, SW_HIDE);
                    self.notify_visible = false;
                    self.surf_notify.trim_hidden(&self.gpu);
                }
            }
            self.state.bloom_notch_hidden = self.state.settings.bloom_notch_mode.eq_ignore_ascii_case("Peek");
            self.state.bloom_notch_y.snap(if self.state.bloom_notch_hidden { -46.0 } else { 0.0 });
            let (tw, th, tr) = ui_bloom_notch::target_notch_dims(&self.state);
            self.state.bloom_notch_w.snap(tw);
            self.state.bloom_notch_h.snap(th);
            self.state.bloom_notch_r.snap(tr);
            self.bloom_notch_geo = (0, 0, 0, 0);
            self.sync_bloom_notch_bounds(true);
            if !self.hidden_for_fullscreen {
                unsafe { let _ = ShowWindow(self.hwnd_bloom_notch, SW_SHOWNOACTIVATE); }
                win32_shell::ensure_topmost(self.hwnd_bloom_notch);
                self.bloom_notch_hwnd_visible = true;
            }
            self.sync_bloom_corners();

            if !self.state.settings.bloom_dock_enabled {
                self.dock_preview.hide();
                unsafe {
                    let _ = ShowWindow(self.hwnd_dock, SW_HIDE);
                    let _ = ShowWindow(self.hwnd_notch, SW_HIDE);
                }
                self.dock_hwnd_visible = false;
                self.notch_visible = false;
            } else {
                self.sync_dock_tight_bounds();
                self.redraw_dock();
                if !self.hidden_for_fullscreen && !self.state.dock_hidden {
                    unsafe { let _ = ShowWindow(self.hwnd_dock, SW_SHOWNOACTIVATE); }
                    win32_shell::ensure_topmost(self.hwnd_dock);
                    self.dock_hwnd_visible = true;
                }
            }
        } else {
            self.state.bloom_notch_open = false;
            self.state.bloom_vol_hud_open = false;
            self.state.bloom_bri_hud_open = false;
            unsafe {
                let _ = ShowWindow(self.hwnd_bloom_notch, SW_HIDE);
                let _ = ShowWindow(self.hwnd_bloom_vol_hud, SW_HIDE);
                let _ = ShowWindow(self.hwnd_bloom_bri_hud, SW_HIDE);
            }
            self.surf_bloom_notch.trim_hidden(&self.gpu);
            self.surf_bloom_vol_hud.trim_hidden(&self.gpu);
            self.surf_bloom_bri_hud.trim_hidden(&self.gpu);
            self.bloom_notch_hwnd_visible = false;
            self.bloom_vol_hud_hwnd_visible = false;
            self.bloom_bri_hud_hwnd_visible = false;
            self.sync_bloom_corners();

            let _ = win32_shell::register_top_appbar(self.hwnd_topbar, self.screen_w, TOPBAR_HEIGHT as i32);
            win32_shell::apply_full_work_area(TOPBAR_HEIGHT as i32, self.state.settings.hide_windows_taskbar);
            self.sync_dock_tight_bounds();
            self.redraw_topbar();
            self.redraw_dock();
            if !self.hidden_for_fullscreen {
                unsafe {
                    let _ = ShowWindow(self.hwnd_topbar, SW_SHOWNOACTIVATE);
                }
                win32_shell::ensure_topmost(self.hwnd_topbar);
                if self.state.dock_hidden {
                    self.hide_dock_show_notch();
                } else {
                    self.show_dock_hide_notch();
                }
            }
        }
        self.wake_anim_timer();
    }

    fn redraw_dock_menu(&mut self) {
        let w = self.surf_dock_menu.width as f32;
        let h = self.surf_dock_menu.height as f32;
        let state = &self.state;
        let hits = &mut self.hits_dock_menu;
        self.surf_dock_menu.draw(&mut self.gpu, |ctx| {
            ui_dock::render_dock_context_menu(ctx, state, w, h, hits);
        });
    }

    fn redraw_mode_wheel(&mut self) {
        let w = self.surf_mode_wheel.width as f32;
        let h = self.surf_mode_wheel.height as f32;
        let active_mode = self.state.mode;
        let raw_t = self.state.mode_wheel_anim.value;
        let wheel_hover = self.state.mode_wheel_hover;
        let sector_vals = [
            self.state.mode_wheel_sector_springs[0].value,
            self.state.mode_wheel_sector_springs[1].value,
            self.state.mode_wheel_sector_springs[2].value,
            self.state.mode_wheel_sector_springs[3].value,
            self.state.mode_wheel_sector_springs[4].value,
        ];
        let backdrop = self.mode_wheel_backdrop.as_ref();
        self.surf_mode_wheel.draw(&mut self.gpu, |ctx| {
            ui_mode_wheel::render_mode_wheel(ctx, active_mode, raw_t, wheel_hover, &sector_vals, w, h, backdrop);
        });
    }

    fn redraw_topbar(&mut self) {
        let w = self.surf_topbar.width as f32;
        let state = &self.state;
        let hits = &mut self.hits_topbar;
        self.surf_topbar.draw(&mut self.gpu, |ctx| ui_topbar::render_topbar(ctx, state, w, hits));
        let nodes: Vec<(String, String, f32, f32, f32, f32)> = self
            .hits_topbar
            .iter()
            .map(|h| {
                (
                    h.id.clone(),
                    h.tooltip.clone().unwrap_or_else(|| h.id.clone()),
                    h.rect.x,
                    h.rect.y,
                    h.rect.w,
                    h.rect.h,
                )
            })
            .collect();
        agent_bridge::publish_ui_tree("AuraTopBar", self.hwnd_topbar, &nodes);
    }

    fn redraw_dock(&mut self) {
        let w = self.surf_dock.width as f32;
        let h = self.surf_dock.height as f32;
        let is_left = self.dock_is_left_effective();
        let is_bloom = self.state.settings.is_bloom_mode();
        let adapt = self.state.bloom_dock_adaptive_t.value;
        let state = &self.state;
        let hits = &mut self.hits_dock;
        if is_bloom {
            self.surf_dock.draw(&mut self.gpu, |ctx| ui_bloom_dock::render_bloom_dock(ctx, state, w, h, adapt, hits));
        } else {
            self.surf_dock.draw(&mut self.gpu, |ctx| ui_dock::render_dock(ctx, state, w, h, is_left, hits));
        }
        let nodes: Vec<(String, String, f32, f32, f32, f32)> = self
            .hits_dock
            .iter()
            .map(|h| {
                (
                    h.id.clone(),
                    h.tooltip.clone().unwrap_or_else(|| h.id.clone()),
                    h.rect.x,
                    h.rect.y,
                    h.rect.w,
                    h.rect.h,
                )
            })
            .collect();
        agent_bridge::publish_ui_tree("AuraDock", self.hwnd_dock, &nodes);
    }

    fn redraw_notch(&mut self) {
        let w = self.surf_notch.width as f32;
        let h = self.surf_notch.height as f32;
        let is_left = self.dock_is_left_effective();
        let hov = self.mouse_in_notch;
        self.surf_notch.draw(&mut self.gpu, |ctx| ui_dock::render_dock_notch(ctx, w, h, is_left, hov));
    }

    /// Shrinks/fits `hwnd_dock` to the EXACT tight capsule bounding box so ZERO transparent pixels block clicks!
    fn sync_dock_tight_bounds(&mut self) {
        let geo = if self.state.settings.is_bloom_mode() {
            ui_bloom_dock::bloom_dock_geometry(
                &self.state,
                self.screen_w,
                self.screen_h,
                self.state.bloom_dock_adaptive_t.value,
            )
        } else {
            let is_left = !self.state.settings.dock_position.eq_ignore_ascii_case("Bottom");
            ui_dock::dock_tight_geometry(&self.state, self.screen_w, self.screen_h, is_left)
        };
        if geo != self.dock_geo {
            self.dock_geo = geo;
            let (dx, dy, dw, dh) = geo;
            unsafe {
                let _ = SetWindowPos(self.hwnd_dock, HWND_TOPMOST, dx, dy, dw, dh, SWP_NOACTIVATE);
            }
            self.surf_dock.resize(&self.gpu, dw as u32, dh as u32);
        }
    }

    fn show_dock_hide_notch(&mut self) {
        if self.state.settings.is_bloom_mode() && !self.state.settings.bloom_dock_enabled {
            return;
        }
        if self.notch_visible {
            unsafe { let _ = ShowWindow(self.hwnd_notch, SW_HIDE); }
            self.notch_visible = false;
            self.mouse_in_notch = false;
        }
        if !self.dock_hwnd_visible && !self.hidden_for_fullscreen {
            self.sync_dock_tight_bounds();
            self.redraw_dock();
            unsafe { let _ = ShowWindow(self.hwnd_dock, SW_SHOWNOACTIVATE); }
            win32_shell::ensure_topmost(self.hwnd_dock);
            self.dock_hwnd_visible = true;
        }
    }

    fn hide_dock_show_notch(&mut self) {
        self.dock_preview.hide();
        self.state.dock_mouse_axis = None;
        if self.dock_hwnd_visible {
            unsafe { let _ = ShowWindow(self.hwnd_dock, SW_HIDE); }
            self.dock_hwnd_visible = false;
            self.mouse_in_dock = false;
        }
        if self.state.settings.is_bloom_mode() && !self.state.settings.bloom_dock_enabled {
            return;
        }
        if !self.notch_visible && !self.hidden_for_fullscreen {
            self.redraw_notch();
            unsafe { let _ = ShowWindow(self.hwnd_notch, SW_SHOWNOACTIVATE); }
            win32_shell::ensure_topmost(self.hwnd_notch);
            self.notch_visible = true;
        }
    }

    fn redraw_cc(&mut self) {
        let h = self.surf_cc.height as f32;
        let state = &self.state;
        let hits = &mut self.hits_cc;
        let mut total_h = 600.0;
        self.surf_cc.draw(&mut self.gpu, |ctx| {
            total_h = ui_control_center::render_control_center(ctx, state, h, hits);
        });
        self.cc_content_h = total_h;
    }

    fn redraw_power(&mut self) {
        let state = &self.state;
        let hits = &mut self.hits_power;
        self.surf_power.draw(&mut self.gpu, |ctx| ui_power_menu::render_power_menu(ctx, state, hits));
    }

    fn redraw_calendar(&mut self) {
        let state = &self.state;
        let hits = &mut self.hits_calendar;
        self.surf_calendar.draw(&mut self.gpu, |ctx| ui_calendar::render_calendar(ctx, state, hits));
    }

    fn redraw_clipboard(&mut self) {
        let state = &self.state;
        let hits = &mut self.hits_clipboard;
        self.surf_clipboard.draw(&mut self.gpu, |ctx| ui_clipboard::render_clipboard(ctx, state, hits));
    }

    fn redraw_osd(&mut self) {
        let state = &self.state;
        self.surf_osd.draw(&mut self.gpu, |ctx| ui_clipboard::render_volume_osd(ctx, state));
    }

    fn trigger_volume_osd(&mut self) {
        if self.hidden_for_fullscreen {
            return;
        }
        if self.state.settings.is_bloom_mode() {
            if self.state.settings.bloom_volume_hud {
                self.show_bloom_vol_hud(false);
            }
            if self.state.bloom_notch_open {
                self.redraw_bloom_notch();
            }
            return;
        }
        self.surf_osd.ensure_size(&self.gpu, OSD_WIDTH as u32, OSD_HEIGHT as u32);
        self.state.osd_until = Some(Instant::now() + std::time::Duration::from_millis(1450));
        self.redraw_osd();
        unsafe {
            let _ = ShowWindow(self.hwnd_osd, SW_SHOWNOACTIVATE);
        }
        win32_shell::ensure_topmost(self.hwnd_osd);
    }

    fn redraw_notify(&mut self) {
        let state = &self.state;
        let hits = &mut self.hits_notify;
        self.surf_notify.draw(&mut self.gpu, |ctx| {
            ui_notifications::render_notify_banners(ctx, state, hits);
        });
    }

    fn notify_panel_height(&self) -> i32 {
        (self.screen_h - TOPBAR_HEIGHT as i32 - 20)
            .min(NOTIFY_PANEL_H as i32)
            .max(320)
    }

    fn redraw_notify_panel(&mut self) {
        let state = &self.state;
        let panel_h = self.surf_notify_panel.height.max(2) as f32;
        let hits = &mut self.hits_notify_panel;
        let mut content_h = 0.0f32;
        self.surf_notify_panel.draw(&mut self.gpu, |ctx| {
            content_h = ui_notifications::render_notify_panel(ctx, state, panel_h, hits);
        });
        self.notify_panel_content_h = content_h;
    }

    fn sync_notify_banner_window(&mut self) {
        if self.hidden_for_fullscreen
            || self.state.active_banners.is_empty()
            || !self.state.settings.aura_notifications
            || self.state.settings.is_bloom_mode()
        {
            if self.notify_visible {
                unsafe { let _ = ShowWindow(self.hwnd_notify, SW_HIDE); }
                self.notify_visible = false;
                self.surf_notify.trim_hidden(&self.gpu);
            }
            if self.state.settings.is_bloom_mode() && !self.hidden_for_fullscreen {
                if !self.state.active_banners.is_empty() {
                    self.state.bloom_notch_peek_until = Some(Instant::now() + std::time::Duration::from_millis(4500));
                    self.state.bloom_notch_hidden = false;
                    self.state.bloom_notch_y.set_target(0.0);
                }
                self.sync_bloom_notch_target();
                self.sync_bloom_notch_bounds(true);
            }
            return;
        }
        let target_h = banners_window_height(self.state.active_banners.len());
        let nx = (self.screen_w - NOTIFY_BANNER_W as i32) / 2;
        let ny = TOPBAR_HEIGHT as i32 + if self.state.calendar_open { 10 } else { 10 };
        if target_h != self.notify_h {
            self.notify_h = target_h;
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd_notify,
                    HWND_TOPMOST,
                    nx,
                    ny,
                    NOTIFY_BANNER_W as i32,
                    target_h,
                    SWP_NOACTIVATE,
                );
            }
            self.surf_notify.resize(&self.gpu, NOTIFY_BANNER_W as u32, target_h as u32);
        } else {
            self.surf_notify.ensure_size(&self.gpu, NOTIFY_BANNER_W as u32, target_h as u32);
        }
        self.redraw_notify();
        if !self.notify_visible {
            unsafe { let _ = ShowWindow(self.hwnd_notify, SW_SHOWNOACTIVATE); }
            win32_shell::ensure_topmost(self.hwnd_notify);
            self.notify_visible = true;
        }
    }

    fn push_notification(
        &mut self,
        app_name: String,
        title: String,
        body: String,
        accent_kind: notifications::NotifyKind,
        win_id: Option<u32>,
    ) {
        let id = self.state.next_notify_id;
        self.state.next_notify_id = self.state.next_notify_id.wrapping_add(1).max(1);
        let now = Instant::now();
        let item = notifications::AuraNotification {
            id,
            win_id,
            app_name,
            title,
            body,
            time_label: notifications::current_time_hm(),
            accent_kind,
            created_at: now,
            expires_at: now + std::time::Duration::from_millis(5200),
            read: false,
        };
        self.state.notify_history.insert(0, item.clone());
        if self.state.notify_history.len() > 24 {
            self.state.notify_history.truncate(24);
        }

        if self.state.settings.aura_notifications && !self.state.settings.aura_notify_dnd {
            self.state.active_banners.insert(0, item);
            if self.state.active_banners.len() > ui_notifications::NOTIFY_MAX_VISIBLE {
                self.state.active_banners.truncate(ui_notifications::NOTIFY_MAX_VISIBLE);
            }
            if !self.hidden_for_fullscreen {
                self.sync_notify_banner_window();
                self.wake_anim_timer();
            }
            if self.state.settings.aura_notify_sound {
                notifications::play_aura_chime();
            }
        }
        if self.state.notify_panel_open {
            self.redraw_notify_panel();
        }
        if !self.hidden_for_fullscreen {
            if self.state.settings.is_bloom_mode() {
                self.sync_bloom_notch_target();
                self.sync_bloom_notch_bounds(true);
            } else {
                self.redraw_topbar();
            }
        }
    }

    fn open_notify_panel(&mut self) {
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_calendar();
        self.close_clipboard();
        self.close_launchpad();
        for n in &mut self.state.notify_history {
            n.read = true;
        }
        let top_y = if self.state.settings.is_bloom_mode() { 46 } else { TOPBAR_HEIGHT as i32 + 6 };
        let panel_h = self.notify_panel_height();
        let np_x = (self.screen_w - NOTIFY_PANEL_W as i32 - 12).max(12);
        unsafe {
            let _ = SetWindowPos(
                self.hwnd_notify_panel,
                HWND_TOPMOST,
                np_x,
                top_y,
                NOTIFY_PANEL_W as i32,
                panel_h,
                SWP_NOACTIVATE,
            );
        }
        self.surf_notify_panel.ensure_size(&self.gpu, NOTIFY_PANEL_W as u32, panel_h as u32);
        self.state.notify_panel_scroll = 0.0;
        self.state.notify_panel_open = true;
        self.state.notify_panel_anim.snap(0.05);
        self.state.notify_panel_anim.animate_to(1.0, 170.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_notify_panel();
        self.redraw_topbar();
        win32_shell::bring_to_front(self.hwnd_notify_panel);
    }

    fn close_notify_panel(&mut self) {
        if !self.state.notify_panel_open {
            return;
        }
        self.state.notify_panel_open = false;
        self.state.notify_panel_last_closed = Some(Instant::now());
        self.state.notify_panel_anim.animate_to(0.0, 125.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_topbar();
    }

    fn sync_material_you_palette(&mut self) {
        let wp_id = self.state.settings.wallpaper_id.clone();
        let mut seed = (124u8, 92u8, 255u8);
        if let Some(wave_rgb) = wp_id
            .strip_prefix("preset:")
            .and_then(gradient_waves::effective_color)
        {
            seed = wave_rgb;
        } else if let Some(holo_rgb) = wp_id
            .strip_prefix("preset:")
            .and_then(holo_mosaic::effective_accent_rgb)
        {
            seed = holo_rgb;
        } else if let Some(rb_rgb) = wp_id
            .strip_prefix("preset:")
            .and_then(reactbits_shaders::effective_accent_rgb)
        {
            seed = rb_rgb;
        } else if let Some(item) = self.state.wallpapers.iter().find(|w| w.id == wp_id) {
            seed = item.accent_rgb;
            if let Some(prev) = &item.preview_path {
                if let Some(rgb) = theme::extract_seed_rgb_from_image(prev) {
                    seed = rgb;
                }
            } else if item.kind == WallpaperKind::Image {
                if let Some(rgb) = theme::extract_seed_rgb_from_image(&item.file_path) {
                    seed = rgb;
                }
            }
        } else if let Some(img_path) = wp_id.strip_prefix("image:") {
            if let Some(rgb) = theme::extract_seed_rgb_from_image(img_path) {
                seed = rgb;
            }
        } else if let Some(vid_path) = wp_id.strip_prefix("video:") {
            if let Some(thumb) = wallpaper::extract_video_thumbnail_isolated(vid_path) {
                if let Some(rgb) = theme::extract_seed_rgb_from_image(&thumb) {
                    seed = rgb;
                }
            }
        }
        theme::apply_theme_scheme(&self.state.settings.theme_scheme, seed);
        win32_shell::notify_palette_changed();
        window_styler::invalidate_styled_cache();
        if self.state.settings.style_windows_apps {
            window_styler::apply_aura_style_to_windows(&self.state.open_windows);
        }
    }

    fn spawn_dev_hub_refresh(&mut self) {
        let cfg = self.state.dev_hub_cfg.clone();
        let (tx, rx) = mpsc::channel();
        self.dev_hub_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(dev_hub::fetch_dev_hub_snapshot(&cfg));
        });
    }

    fn redraw_launchpad(&mut self) {
        let w = self.surf_launchpad.width as f32;
        let h = self.surf_launchpad.height as f32;
        let state = &self.state;
        let hits = &mut self.hits_launchpad;
        let mut total_h = 600.0;
        self.surf_launchpad.draw(&mut self.gpu, |ctx| {
            total_h = ui_launchpad::render_launchpad(ctx, state, w, h, hits);
        });
        self.lp_content_h = total_h;
    }

    fn redraw_overview(&mut self) {
        let w = self.surf_overview.width as f32;
        let h = self.surf_overview.height as f32;
        let state = &self.state;
        let hits = &mut self.hits_overview;
        self.surf_overview.draw(&mut self.gpu, |ctx| ui_overview::render_overview(ctx, state, w, h, hits));
    }

    fn redraw_widget(&mut self, kind: WidgetKind) {
        let Some(cfg) = self.state.widgets.get(kind) else { return };
        if !self.state.settings.show_desktop_widgets || !cfg.enabled {
            return;
        }
        let tier = cfg.size_tier;
        let mag = self.snapped_widget == Some(kind);
        let state = &self.state;
        if let Some(w) = self.widget_wins.iter_mut().find(|w| w.kind == kind) {
            let hov = w.hovered;
            let hits = &mut w.hits;
            w.surf.draw(&mut self.gpu, |ctx| {
                ui_widgets::render_desktop_widget(ctx, state, kind, tier, hov, mag, hits);
            });
        }
    }

    /// Magnetic Widget Grid Engine:
    /// - Snaps dragged widget cleanly above/below (stacking) or left/right (row) of nearby widgets with uniform 12px gap
    /// - Auto-aligns edges & centers when docked so widgets form a crisp automatic grid
    /// - Releases smoothly when dragged >26px away for completely free positioning!
    fn compute_magnetic_widget_pos(&self, kind: WidgetKind, raw_x: i32, raw_y: i32) -> (i32, i32, bool) {
        const SNAP_DIST: i32 = 26;
        const ALIGN_DIST: i32 = 28;
        const GRID_GAP: i32 = 12;
        const EDGE_PAD: i32 = 18;

        let tier = self.state.widgets.get(kind).map(|w| w.size_tier).unwrap_or(1);
        let (aw, ah) = widget_window_dims(kind, tier);
        let min_x = EDGE_PAD;
        let max_x = (self.screen_w - aw - EDGE_PAD).max(min_x);
        let min_y = TOPBAR_HEIGHT as i32 + 12;
        let max_y = (self.screen_h - ah - EDGE_PAD).max(min_y);

        let mut nx = raw_x.clamp(min_x, max_x);
        let mut ny = raw_y.clamp(min_y, max_y);
        let mut snapped_x = false;
        let mut snapped_y = false;
        let mut docked_to_widget = false;

        for other in &self.state.widgets.widgets {
            if other.kind == kind || !other.enabled {
                continue;
            }
            let (bw, bh) = widget_window_dims(other.kind, other.size_tier);
            let bx = other.x;
            let by = other.y;

            let horiz_near = nx < bx + bw + 48 && nx + aw > bx - 48;
            let vert_near = ny < by + bh + 48 && ny + ah > by - 48;

            // 1. Vertical stack docking (uno encima o debajo de otro!)
            if horiz_near && !snapped_y {
                let below_y = by + bh + GRID_GAP;
                let above_y = by - GRID_GAP - ah;
                if (ny - below_y).abs() <= SNAP_DIST {
                    ny = below_y;
                    snapped_y = true;
                    docked_to_widget = true;
                } else if (ny - above_y).abs() <= SNAP_DIST {
                    ny = above_y;
                    snapped_y = true;
                    docked_to_widget = true;
                }
            }

            // 2. Horizontal row docking (uno al lado de otro!)
            if vert_near && !snapped_x {
                let right_x = bx + bw + GRID_GAP;
                let left_x = bx - GRID_GAP - aw;
                if (nx - right_x).abs() <= SNAP_DIST {
                    nx = right_x;
                    snapped_x = true;
                    docked_to_widget = true;
                } else if (nx - left_x).abs() <= SNAP_DIST {
                    nx = left_x;
                    snapped_x = true;
                    docked_to_widget = true;
                }
            }

            // 3. Column & row edge/center alignment when near another widget!
            if horiz_near && !snapped_x {
                let left_align = bx;
                let right_align = bx + bw - aw;
                let center_align = bx + (bw - aw) / 2;
                if (nx - left_align).abs() <= ALIGN_DIST {
                    nx = left_align;
                    snapped_x = true;
                    docked_to_widget = true;
                } else if (nx - right_align).abs() <= ALIGN_DIST {
                    nx = right_align;
                    snapped_x = true;
                    docked_to_widget = true;
                } else if (nx - center_align).abs() <= ALIGN_DIST {
                    nx = center_align;
                    snapped_x = true;
                    docked_to_widget = true;
                }
            }
            if vert_near && !snapped_y {
                let top_align = by;
                let bot_align = by + bh - ah;
                let mid_align = by + (bh - ah) / 2;
                if (ny - top_align).abs() <= ALIGN_DIST {
                    ny = top_align;
                    snapped_y = true;
                    docked_to_widget = true;
                } else if (ny - bot_align).abs() <= ALIGN_DIST {
                    ny = bot_align;
                    snapped_y = true;
                    docked_to_widget = true;
                } else if (ny - mid_align).abs() <= ALIGN_DIST {
                    ny = mid_align;
                    snapped_y = true;
                    docked_to_widget = true;
                }
            }
        }

        // 4. Soft screen edge margin snap when floating freely near screen edges
        if !snapped_x {
            if (nx - min_x).abs() <= 20 {
                nx = min_x;
            } else if (nx - max_x).abs() <= 20 {
                nx = max_x;
            }
        }
        if !snapped_y {
            if (ny - min_y).abs() <= 20 {
                ny = min_y;
            } else if (ny - max_y).abs() <= 20 {
                ny = max_y;
            }
        }

        (nx.clamp(min_x, max_x), ny.clamp(min_y, max_y), docked_to_widget)
    }

    /// Prevents widgets from ending up overlapping on drop by cleanly settling into the closest grid slot!
    fn resolve_widget_overlap_on_drop(&mut self, kind: WidgetKind) {
        const GRID_GAP: i32 = 12;
        const EDGE_PAD: i32 = 18;
        let Some(me) = self.state.widgets.get(kind).cloned() else { return };
        let (aw, ah) = widget_window_dims(kind, me.size_tier);
        let min_x = EDGE_PAD;
        let max_x = (self.screen_w - aw - EDGE_PAD).max(min_x);
        let min_y = TOPBAR_HEIGHT as i32 + 12;
        let max_y = (self.screen_h - ah - EDGE_PAD).max(min_y);

        let mut nx = me.x;
        let mut ny = me.y;
        let mut moved = false;

        for other in &self.state.widgets.widgets {
            if other.kind == kind || !other.enabled {
                continue;
            }
            let (bw, bh) = widget_window_dims(other.kind, other.size_tier);
            let ox1 = nx.max(other.x);
            let oy1 = ny.max(other.y);
            let ox2 = (nx + aw).min(other.x + bw);
            let oy2 = (ny + ah).min(other.y + bh);
            if ox2 - ox1 > 8 && oy2 - oy1 > 8 {
                let candidates = [
                    (other.x, other.y + bh + GRID_GAP),
                    (other.x, other.y - ah - GRID_GAP),
                    (other.x + bw + GRID_GAP, other.y),
                    (other.x - aw - GRID_GAP, other.y),
                ];
                if let Some(&(cx, cy)) = candidates
                    .iter()
                    .filter(|&&(cx, cy)| cx >= min_x && cx <= max_x && cy >= min_y && cy <= max_y)
                    .min_by_key(|&&(cx, cy)| (cx - nx).abs() + (cy - ny).abs())
                {
                    nx = cx;
                    ny = cy;
                    moved = true;
                }
            }
        }
        if moved {
            if let Some(cfg) = self.state.widgets.get_mut(kind) {
                cfg.x = nx;
                cfg.y = ny;
            }
            if let Some(ww) = self.widget_wins.iter().find(|w| w.kind == kind) {
                unsafe {
                    let _ = SetWindowPos(ww.hwnd, HWND_BOTTOM, nx, ny, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
        }
    }

    /// 1-click Smart Grid Auto-Arrange: lines up all active widgets cleanly with uniform 12px spacing!
    fn arrange_widgets_in_grid(&mut self) {
        const GRID_GAP: i32 = 12;
        const EDGE_PAD: i32 = 24;
        let top_start = TOPBAR_HEIGHT as i32 + 24;
        let mut enabled: Vec<(WidgetKind, i32, i32)> = self
            .state
            .widgets
            .widgets
            .iter()
            .filter(|w| w.enabled)
            .map(|w| {
                let (ww, wh) = widget_window_dims(w.kind, w.size_tier);
                (w.kind, ww, wh)
            })
            .collect();
        if enabled.is_empty() {
            return;
        }
        let max_col_w = enabled.iter().map(|(_, w, _)| *w).max().unwrap_or(420);
        let col_x = (self.screen_w - max_col_w - EDGE_PAD).max(EDGE_PAD);
        let mut cy = top_start;
        let mut col_idx = 0;

        for (kind, ww, wh) in enabled.drain(..) {
            if cy + wh > self.screen_h - EDGE_PAD && col_idx == 0 {
                col_idx = 1;
                cy = top_start;
            }
            let x = if col_idx == 0 {
                col_x + (max_col_w - ww) // flush right column alignment!
            } else {
                (col_x - ww - GRID_GAP).max(EDGE_PAD)
            };
            if let Some(cfg) = self.state.widgets.get_mut(kind) {
                cfg.x = x;
                cfg.y = cy;
            }
            cy += wh + GRID_GAP;
        }
        save_widgets(&self.state.widgets);
        self.sync_widget_windows_visibility();
        self.redraw_all_widgets();
    }

    fn redraw_all_widgets(&mut self) {
        for wk in [
            WidgetKind::Clock,
            WidgetKind::Music,
            WidgetKind::Weather,
            WidgetKind::Monitor,
            WidgetKind::SpotifyAlbum,
            WidgetKind::YtmAlbum,
        ] {
            self.redraw_widget(wk);
        }
    }

    fn sync_widget_windows_visibility(&mut self) {
        let global_on = self.state.settings.show_desktop_widgets;
        for w in &mut self.widget_wins {
            if let Some(cfg) = self.state.widgets.get(w.kind) {
                let (ww, wh) = widget_window_dims(w.kind, cfg.size_tier);
                unsafe {
                    if global_on && cfg.enabled {
                        w.surf.ensure_size(&self.gpu, ww as u32, wh as u32);
                        let _ = SetWindowPos(w.hwnd, HWND_BOTTOM, cfg.x, cfg.y, ww, wh, SWP_NOACTIVATE);
                        let _ = ShowWindow(w.hwnd, SW_SHOWNOACTIVATE);
                    } else {
                        let _ = ShowWindow(w.hwnd, SW_HIDE);
                        w.surf.trim_hidden(&self.gpu);
                    }
                }
            }
        }
    }

    // ==================== TRUE TOGGLE OVERLAY ORCHESTRATION ====================

    fn close_dock_menu(&mut self) {
        if self.state.dock_menu.take().is_some() {
            unsafe {
                let _ = ShowWindow(self.hwnd_dock_menu, SW_HIDE);
            }
            self.surf_dock_menu.trim_hidden(&self.gpu);
            self.hits_dock_menu.clear();
        }
    }

    fn open_dock_menu(&mut self, menu: ui_state::DockContextMenu) {
        self.dock_preview.hide();
        self.close_all_overlays();
        self.state.dock_menu = Some(menu);
        let mw = ui_dock::DOCK_MENU_W as i32;
        let mh = ui_dock::dock_menu_height(&self.state) as i32;
        let (cx, cy) = win32_shell::cursor_pos();
        let is_left = self.dock_is_left_effective();
        let (dx, dy, _dw, _dh) = self.dock_geo;
        let mut mx = if is_left { dx + 78 } else { cx - mw / 2 };
        let mut my = if is_left { cy - mh / 2 } else { dy - mh - 8 };
        mx = mx.clamp(8, (self.screen_w - mw - 8).max(8));
        my = my.clamp(self.top_reserved_px() + 6, (self.screen_h - mh - 8).max(40));
        self.surf_dock_menu.ensure_size(&self.gpu, mw as u32, mh as u32);
        unsafe {
            let _ = SetWindowPos(self.hwnd_dock_menu, HWND_TOPMOST, mx, my, mw, mh, SWP_NOACTIVATE);
        }
        self.redraw_dock_menu();
        win32_shell::bring_to_front(self.hwnd_dock_menu);
    }

    /// Immediately hides ALL fullscreen/topmost overlay windows (`SW_HIDE`) BEFORE launching any
    /// external app or UAC prompt — guaranteeing Launchpad/Overview can NEVER block clicks or obscure dialogs!
    fn hide_all_overlays_immediately(&mut self) {
        self.close_dock_menu();
        self.dock_preview.hide();
        let any_was_open = self.state.overview_open
            || self.state.mode_wheel_open
            || self.state.cc_open
            || self.state.power_open
            || self.state.calendar_open
            || self.state.clipboard_open
            || self.state.launchpad_open;
        self.state.overview_open = false;
        self.state.overview_settings_view = false;
        self.state.add_modal.open = false;
        self.state.overview_anim.snap(0.0);
        self.state.mode_wheel_open = false;
        self.state.mode_wheel_hover = None;
        self.state.mode_wheel_anim.snap(0.0);
        for s in &mut self.state.mode_wheel_sector_springs {
            s.snap(0.0);
        }
        self.mode_wheel_backdrop = None;
        self.state.cc_open = false;
        self.state.cc_keyboard_menu_open = false;
        self.state.cc_network_drawer_open = false;
        self.state.todo_input_active = false;
        let _ = self.telemetry.tx.send(TelemetryCmd::SetControlCenterOpen(false));
        self.state.cc_anim.snap(0.0);
        self.state.power_open = false;
        self.state.power_confirm = None;
        self.state.power_anim.snap(0.0);
        self.state.calendar_open = false;
        self.state.calendar_anim.snap(0.0);
        self.state.clipboard_open = false;
        self.state.clipboard_anim.snap(0.0);
        self.state.notify_panel_open = false;
        self.state.notify_panel_anim.snap(0.0);
        self.state.launchpad_open = false;
        self.state.launchpad_anim.snap(0.0);
        unsafe {
            let _ = ShowWindow(self.hwnd_overview, SW_HIDE);
            let _ = ShowWindow(self.hwnd_cc, SW_HIDE);
            let _ = ShowWindow(self.hwnd_power, SW_HIDE);
            let _ = ShowWindow(self.hwnd_calendar, SW_HIDE);
            let _ = ShowWindow(self.hwnd_clipboard, SW_HIDE);
            let _ = ShowWindow(self.hwnd_notify_panel, SW_HIDE);
            let _ = ShowWindow(self.hwnd_launchpad, SW_HIDE);
            let _ = ShowWindow(self.hwnd_mode_wheel, SW_HIDE);
        }
        self.surf_overview.trim_hidden(&self.gpu);
        self.surf_cc.trim_hidden(&self.gpu);
        self.surf_power.trim_hidden(&self.gpu);
        self.surf_calendar.trim_hidden(&self.gpu);
        self.surf_clipboard.trim_hidden(&self.gpu);
        self.surf_notify_panel.trim_hidden(&self.gpu);
        self.surf_launchpad.trim_hidden(&self.gpu);
        self.surf_mode_wheel.clear_bitmap_cache();
        self.surf_mode_wheel.trim_hidden(&self.gpu);
        if any_was_open {
            self.redraw_topbar();
            self.redraw_dock();
        }
    }

    fn close_all_overlays(&mut self) {
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_calendar();
        self.close_clipboard();
        self.close_notify_panel();
        self.close_launchpad();
        self.wake_anim_timer();
    }

    fn open_mode_wheel(&mut self) {
        self.close_dock_menu();
        self.close_overview();
        self.close_cc();
        self.close_power();
        self.close_calendar();
        self.close_clipboard();
        self.close_notify_panel();
        self.close_launchpad();

        if self.state.settings.performance_mode {
            self.mode_wheel_backdrop = None;
        } else {
            self.mode_wheel_bg_gen = self.mode_wheel_bg_gen.wrapping_add(1);
            self.surf_mode_wheel.clear_bitmap_cache();
            self.mode_wheel_backdrop = ui_mode_wheel::capture_blurred_backdrop(self.screen_w, self.screen_h)
                .map(|a| (self.mode_wheel_bg_gen, a));
        }

        self.surf_mode_wheel.ensure_size(&self.gpu, self.screen_w as u32, self.screen_h as u32);
        self.state.mode_wheel_open = true;
        let cur_idx = ui_mode_wheel::mode_index(self.state.mode);
        self.state.mode_wheel_hover = Some(cur_idx);
        for (i, s) in self.state.mode_wheel_sector_springs.iter_mut().enumerate() {
            if i == cur_idx {
                s.snap(0.45);
                s.set_target(1.0);
            } else {
                s.snap(0.0);
            }
        }
        if self.state.settings.performance_mode {
            self.state.mode_wheel_anim.snap(1.0);
        } else {
            self.state.mode_wheel_anim.snap(0.06);
            self.state.mode_wheel_anim.set_target(1.0);
        }
        self.wake_anim_timer();
        self.redraw_mode_wheel();
        self.redraw_topbar();
        win32_shell::bring_to_front(self.hwnd_mode_wheel);
        unsafe {
            let _ = SetFocus(self.hwnd_mode_wheel);
        }
        win32_shell::ensure_topmost(self.hwnd_topbar);
    }

    fn close_mode_wheel(&mut self) {
        if !self.state.mode_wheel_open {
            return;
        }
        self.state.mode_wheel_open = false;
        self.state.mode_wheel_last_closed = Some(Instant::now());
        self.state.mode_wheel_hover = None;
        for s in &mut self.state.mode_wheel_sector_springs {
            s.set_target(0.0);
        }
        if self.state.settings.performance_mode {
            self.state.mode_wheel_anim.snap(0.0);
            unsafe {
                let _ = ShowWindow(self.hwnd_mode_wheel, SW_HIDE);
            }
            self.mode_wheel_backdrop = None;
            self.surf_mode_wheel.clear_bitmap_cache();
            self.surf_mode_wheel.trim_hidden(&self.gpu);
        } else {
            self.state.mode_wheel_anim.set_target(0.0);
        }
        self.wake_anim_timer();
        self.redraw_topbar();
    }

    fn open_overview(&mut self, settings_view: bool) {
        self.open_overview_ex(settings_view, false);
    }

    fn open_overview_ex(&mut self, settings_view: bool, instant_kbd: bool) {
        self.close_bloom_notch();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_calendar();
        self.close_clipboard();
        self.close_notify_panel();
        self.close_launchpad();
        let top_px = self.top_reserved_px();
        let body_h = (self.screen_h - top_px).max(400) as u32;
        unsafe {
            let _ = SetWindowPos(self.hwnd_overview, HWND_TOPMOST, 0, top_px, self.screen_w, body_h as i32, SWP_NOACTIVATE);
        }
        self.surf_overview.ensure_size(&self.gpu, self.screen_w as u32, body_h);
        let was_closed = !self.state.overview_open;
        self.state.overview_open = true;
        self.state.overview_settings_view = settings_view;
        self.state.add_modal.open = false;
        self.state.gh_input_active = false;
        self.state.search_query.clear();
        self.state.search_selected = 0;
        self.state.open_windows = win32_shell::get_open_user_windows();
        let _ = self.telemetry.tx.send(TelemetryCmd::RefreshOverview);
        if self.state.mode == ShellMode::Dev && self.dev_hub_rx.is_none() {
            self.spawn_dev_hub_refresh();
        }
        if was_closed {
            if instant_kbd || self.state.settings.performance_mode {
                // Emil Kowalski Rule #1: Keyboard actions snap instantaneously (0ms Raycast feel!)
                self.state.overview_anim.snap(1.0);
            } else {
                self.state.overview_anim.snap(0.18);
                self.state.overview_anim.animate_to(1.0, 155.0, CubicBezier::EASE_OUT);
            }
            self.state.tab_content_anim.snap(1.0);
        }
        self.wake_anim_timer();
        self.redraw_overview();
        self.redraw_topbar();
        win32_shell::bring_to_front(self.hwnd_overview);
        win32_shell::ensure_topmost(self.hwnd_topbar);
    }

    fn open_calendar(&mut self) {
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_clipboard();
        self.close_launchpad();
        let cal_x = (self.screen_w - CAL_WIDTH as i32) / 2;
        let top_y = if self.state.settings.is_bloom_mode() { 46 } else { TOPBAR_HEIGHT as i32 + 6 };
        unsafe {
            let _ = SetWindowPos(self.hwnd_calendar, HWND_TOPMOST, cal_x, top_y, CAL_WIDTH as i32, CAL_HEIGHT as i32, SWP_NOACTIVATE);
        }
        self.surf_calendar.ensure_size(&self.gpu, CAL_WIDTH as u32, CAL_HEIGHT as u32);
        let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        if self.state.cal_year == 0 {
            self.state.cal_year = st.wYear as i32;
            self.state.cal_month = st.wMonth as i32;
        }
        self.state.calendar_open = true;
        self.state.calendar_anim.snap(0.15);
        self.state.calendar_anim.animate_to(1.0, 155.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_calendar();
        self.redraw_topbar();
        win32_shell::bring_to_front(self.hwnd_calendar);
    }

    fn close_calendar(&mut self) {
        if !self.state.calendar_open {
            return;
        }
        self.state.calendar_open = false;
        self.state.calendar_last_closed = Some(Instant::now());
        self.state.calendar_anim.animate_to(0.0, 115.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_topbar();
    }

    fn open_clipboard(&mut self) {
        self.close_dock_menu();
        self.state.clip_target_hwnd = win32_shell::get_active_user_hwnd();
        self.poll_clipboard_history();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_calendar();
        self.close_launchpad();
        self.surf_clipboard.ensure_size(&self.gpu, CLIP_WIDTH as u32, CLIP_HEIGHT as u32);
        self.state.clipboard_open = true;
        self.state.clipboard_anim.snap(1.0); // Keyboard Win+V opens instantaneously!
        self.wake_anim_timer();
        self.redraw_clipboard();
        win32_shell::bring_to_front(self.hwnd_clipboard);
    }

    fn close_clipboard(&mut self) {
        if !self.state.clipboard_open {
            return;
        }
        self.state.clipboard_open = false;
        self.state.clipboard_last_closed = Some(Instant::now());
        self.state.clipboard_anim.animate_to(0.0, 110.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
    }

    fn poll_clipboard_history(&mut self) {
        let seq = ui_clipboard::get_clipboard_seq();
        if seq == self.state.last_clip_seq {
            return;
        }
        self.state.last_clip_seq = seq;
        if let Some(txt) = win32_shell::read_clipboard_text() {
            let trimmed = txt.trim().to_string();
            if trimmed.is_empty() {
                return;
            }
            if let Some(pos) = self.state.clipboard_items.iter().position(|c| c.text == trimmed) {
                let existing = self.state.clipboard_items.remove(pos);
                self.state.clipboard_items.insert(0, existing);
            } else {
                let chars_len = trimmed.chars().count();
                self.state.clipboard_items.insert(
                    0,
                    ClipItem {
                        text: trimmed,
                        pinned: false,
                        chars_len,
                    },
                );
                if self.state.clipboard_items.len() > 25 {
                    if let Some(unpinned) = self.state.clipboard_items.iter().rposition(|c| !c.pinned) {
                        self.state.clipboard_items.remove(unpinned);
                    }
                }
            }
        }
    }

    fn close_overview(&mut self) {
        if !self.state.overview_open {
            return;
        }
        self.state.overview_open = false;
        self.state.overview_settings_view = false;
        self.state.add_modal.open = false;
        self.state.overview_last_closed = Some(Instant::now());
        self.state.overview_anim.animate_to(0.0, 135.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_topbar();
    }

    fn open_cc(&mut self) {
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_power();
        self.close_calendar();
        self.close_clipboard();
        self.close_notify_panel();
        self.close_launchpad();
        let top_y = if self.state.settings.is_bloom_mode() { 46 } else { TOPBAR_HEIGHT as i32 + 6 };
        let cc_h = (self.screen_h - top_y - 12).min(CC_MAX_H as i32).max(400) as u32;
        unsafe {
            let _ = SetWindowPos(self.hwnd_cc, HWND_TOPMOST, self.screen_w - CC_WIDTH as i32 - 10, top_y, CC_WIDTH as i32, cc_h as i32, SWP_NOACTIVATE);
        }
        self.surf_cc.ensure_size(&self.gpu, CC_WIDTH as u32, cc_h);
        self.state.uptime_label = win32_shell::get_uptime_short();
        self.state.keyboard_lang = win32_shell::get_keyboard_layout_short();
        self.state.active_keyboard_hkl = win32_shell::get_active_keyboard_hkl();
        self.state.keyboard_layouts = win32_shell::get_installed_keyboard_layouts();
        self.state.cc_keyboard_menu_open = false;
        self.state.todo_input_active = false;
        self.state.cc_scroll = 0.0;
        self.state.cc_open = true;

        // Trigger fresh background MTA update + mark Control Center active (ZERO polling when closed!)
        let _ = self.telemetry.tx.send(TelemetryCmd::SetControlCenterOpen(true));
        let _ = self.telemetry.tx.send(TelemetryCmd::RefreshControlCenter);

        self.state.cc_anim.snap(0.01);
        self.state.cc_anim.animate_to(1.0, 175.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_cc();
        self.redraw_topbar();
        win32_shell::bring_to_front(self.hwnd_cc);
    }

    fn close_cc(&mut self) {
        if !self.state.cc_open {
            return;
        }
        self.state.cc_open = false;
        self.state.cc_keyboard_menu_open = false;
        self.state.cc_network_drawer_open = false;
        self.state.todo_input_active = false;
        let _ = self.telemetry.tx.send(TelemetryCmd::SetControlCenterOpen(false));
        self.state.cc_last_closed = Some(Instant::now());
        self.state.cc_anim.animate_to(0.0, 135.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_topbar();
    }

    fn open_power(&mut self) {
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_calendar();
        self.close_clipboard();
        self.close_notify_panel();
        self.close_launchpad();
        let top_y = if self.state.settings.is_bloom_mode() { 46 } else { TOPBAR_HEIGHT as i32 + 6 };
        unsafe {
            let _ = SetWindowPos(self.hwnd_power, HWND_TOPMOST, self.screen_w - POWER_MENU_W as i32 - 10, top_y, POWER_MENU_W as i32, POWER_MENU_H as i32, SWP_NOACTIVATE);
        }
        self.surf_power.ensure_size(&self.gpu, POWER_MENU_W as u32, POWER_MENU_H as u32);
        self.state.power_confirm = None;
        self.state.power_open = true;
        self.state.power_anim.snap(0.05);
        self.state.power_anim.animate_to(1.0, 165.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_power();
        self.redraw_topbar();
        win32_shell::bring_to_front(self.hwnd_power);
    }

    fn close_power(&mut self) {
        if !self.state.power_open {
            return;
        }
        self.state.power_open = false;
        self.state.power_confirm = None;
        self.state.power_last_closed = Some(Instant::now());
        self.state.power_anim.animate_to(0.0, 120.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_topbar();
    }

    fn open_launchpad(&mut self) {
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_calendar();
        self.close_clipboard();
        let top_px = self.top_reserved_px();
        let body_h = (self.screen_h - top_px).max(400) as u32;
        unsafe {
            let _ = SetWindowPos(self.hwnd_launchpad, HWND_TOPMOST, 0, top_px, self.screen_w, body_h as i32, SWP_NOACTIVATE);
        }
        self.surf_launchpad.ensure_size(&self.gpu, self.screen_w as u32, body_h);
        self.state.launchpad_query.clear();
        self.state.launchpad_scroll = 0.0;
        self.state.launchpad_scroll_target = 0.0;
        self.state.launchpad_open = true;
        // Snappy 165ms zero-layer GPU reveal (butter-smooth even during 100% GPU games!)
        self.state.launchpad_anim.snap(0.01);
        self.state.launchpad_anim.animate_to(1.0, 165.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_launchpad();
        self.redraw_dock();
        win32_shell::bring_to_front(self.hwnd_launchpad);
    }

    fn close_launchpad(&mut self) {
        if !self.state.launchpad_open {
            return;
        }
        self.state.launchpad_open = false;
        self.state.launchpad_last_closed = Some(Instant::now());
        self.state.launchpad_anim.animate_to(0.0, 175.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_dock();
    }

    // ==================== ACTION DISPATCHER ====================

    fn execute(&mut self, action: Action) {
        match action {
            Action::ToggleOverview => {
                if self.state.overview_open || AppState::was_just_closed(self.state.overview_last_closed) {
                    self.close_overview();
                } else {
                    self.state.overview_origin_x = 80.0;
                    self.open_overview(false);
                }
            }
            Action::ToggleModeWheel => {
                if self.state.mode_wheel_open || AppState::was_just_closed(self.state.mode_wheel_last_closed) {
                    self.close_mode_wheel();
                } else {
                    self.open_mode_wheel();
                }
            }
            Action::SelectWheelMode(m) => {
                self.close_mode_wheel();
                self.execute(Action::ClickModeTab(m));
            }
            Action::ClickModeTab(m) => {
                let prev_idx = match self.state.mode {
                    ShellMode::PC => 0.0,
                    ShellMode::Dev => 1.0,
                    ShellMode::Gamer => 2.0,
                    ShellMode::Creative => 3.0,
                    ShellMode::Studio => 4.0,
                };
                let target_idx = match m {
                    ShellMode::PC => 0.0,
                    ShellMode::Dev => 1.0,
                    ShellMode::Gamer => 2.0,
                    ShellMode::Creative => 3.0,
                    ShellMode::Studio => 4.0,
                };
                let same_mode = self.state.mode == m && !self.state.overview_settings_view;
                if same_mode && self.state.overview_open {
                    self.close_overview();
                    return;
                }
                self.state.mode = m;
                self.state.settings.last_mode = m;
                save_settings(&self.state.settings);
                self.state.overview_tab_pill_x.animate_to(target_idx, 185.0, CubicBezier::EASE_IN_OUT);
                if self.state.overview_open {
                    self.state.overview_settings_view = false;
                    if (target_idx - prev_idx).abs() > 0.1 {
                        self.state.tab_slide_dir = if target_idx > prev_idx { 1.0 } else { -1.0 };
                        self.state.tab_content_anim.snap(0.0);
                        self.state.tab_content_anim.animate_to(1.0, 180.0, CubicBezier::EASE_OUT);
                    }
                    self.redraw_overview();
                    self.redraw_topbar();
                } else {
                    self.state.overview_origin_x = (self.screen_w as f32 * 0.62).clamp(240.0, self.screen_w as f32 - 360.0);
                    self.open_overview(false);
                }
            }
            Action::ToggleControlCenter => {
                if self.state.cc_open || AppState::was_just_closed(self.state.cc_last_closed) {
                    self.close_cc();
                } else {
                    self.open_cc();
                }
            }
            Action::TogglePowerMenu => {
                if self.state.power_open || AppState::was_just_closed(self.state.power_last_closed) {
                    self.close_power();
                } else {
                    self.open_power();
                }
            }
            Action::ToggleLaunchpad => {
                if self.state.launchpad_open || AppState::was_just_closed(self.state.launchpad_last_closed) {
                    self.close_launchpad();
                } else {
                    self.open_launchpad();
                }
            }
            Action::OpenSettings => {
                self.hide_all_overlays_immediately();
                win32_shell::launch_aura_settings(None);
            }
            Action::LaunchAuraSettings(tab) => {
                self.hide_all_overlays_immediately();
                win32_shell::launch_aura_settings(tab.as_deref());
            }
            Action::LaunchAuraLock => {
                self.hide_all_overlays_immediately();
                win32_shell::launch_aura_lock();
            }
            Action::LaunchAuraTasks => {
                self.hide_all_overlays_immediately();
                win32_shell::launch_aura_tasks();
            }
            Action::LaunchAuraShot => {
                self.hide_all_overlays_immediately();
                win32_shell::launch_aura_shot();
            }
            Action::LaunchAuraPdf => {
                self.hide_all_overlays_immediately();
                win32_shell::launch_aura_pdf(None);
            }
            Action::LaunchAuraBeats => {
                self.hide_all_overlays_immediately();
                if !win32_shell::launch_aurabeats(None) {
                    // Refresh status in case it was installed after shell startup
                    self.state.aurabeats_installed = win32_shell::resolve_aurabeats_path().is_some();
                    self.state.aurabeats_plugin_count = win32_shell::count_aurabeats_plugins();
                }
            }
            Action::LaunchArtCraft => {
                self.hide_all_overlays_immediately();
                if !win32_shell::launch_artcraft() {
                    self.state.artcraft_installed = win32_shell::resolve_artcraft_path().is_some();
                }
            }
            Action::LaunchAuraApp(exe) => {
                self.hide_all_overlays_immediately();
                let _ = win32_shell::launch_aura_app(exe, None);
            }
            Action::ToggleCalendar => {
                if self.state.calendar_open || AppState::was_just_closed(self.state.calendar_last_closed) {
                    self.close_calendar();
                } else {
                    self.open_calendar();
                }
            }
            Action::CalPrevMonth => {
                if self.state.cal_month <= 1 {
                    self.state.cal_month = 12;
                    self.state.cal_year -= 1;
                } else {
                    self.state.cal_month -= 1;
                }
                self.redraw_calendar();
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
            }
            Action::CalNextMonth => {
                if self.state.cal_month >= 12 {
                    self.state.cal_month = 1;
                    self.state.cal_year += 1;
                } else {
                    self.state.cal_month += 1;
                }
                self.redraw_calendar();
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
            }
            Action::CalToday => {
                let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
                self.state.cal_year = st.wYear as i32;
                self.state.cal_month = st.wMonth as i32;
                self.redraw_calendar();
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
            }
            Action::PomodoroToggle => {
                self.state.pomodoro_active = !self.state.pomodoro_active;
                if self.state.pomodoro_secs_left == 0 {
                    self.state.pomodoro_secs_left = if self.state.pomodoro_is_break { 5 * 60 } else { 25 * 60 };
                }
                self.redraw_calendar();
                self.redraw_topbar();
                if self.state.settings.is_bloom_mode() { self.redraw_bloom_notch(); }
            }
            Action::PomodoroMode(is_brk) => {
                self.state.pomodoro_is_break = is_brk;
                self.state.pomodoro_secs_left = if is_brk { 5 * 60 } else { 25 * 60 };
                self.state.pomodoro_active = false;
                self.redraw_calendar();
                self.redraw_topbar();
                if self.state.settings.is_bloom_mode() { self.redraw_bloom_notch(); }
            }
            Action::ToggleClipboard => {
                if self.state.clipboard_open || AppState::was_just_closed(self.state.clipboard_last_closed) {
                    self.close_clipboard();
                } else {
                    self.open_clipboard();
                }
            }
            Action::PasteClip(idx) => {
                if let Some(item) = self.state.clipboard_items.get(idx).cloned() {
                    let target_hw = self.state.clip_target_hwnd;
                    self.close_clipboard();
                    win32_shell::copy_text_to_clipboard(&item.text);
                    self.state.last_clip_seq = ui_clipboard::get_clipboard_seq();
                    if target_hw != 0 {
                        win32_shell::bring_to_front(HWND(target_hw as *mut _));
                        // Simulate Ctrl+V into target window after restoring foreground focus!
                        unsafe {
                            use windows::Win32::UI::Input::KeyboardAndMouse::{
                                keybd_event, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
                            };
                            keybd_event(0x11, 0, KEYBD_EVENT_FLAGS(0), 0); // VK_CONTROL
                            keybd_event(b'V', 0, KEYBD_EVENT_FLAGS(0), 0);
                            keybd_event(b'V', 0, KEYEVENTF_KEYUP, 0);
                            keybd_event(0x11, 0, KEYEVENTF_KEYUP, 0);
                        }
                    }
                }
            }
            Action::PinClip(idx) => {
                if let Some(item) = self.state.clipboard_items.get_mut(idx) {
                    item.pinned = !item.pinned;
                    self.redraw_clipboard();
                }
            }
            Action::DeleteClip(idx) => {
                if idx < self.state.clipboard_items.len() {
                    self.state.clipboard_items.remove(idx);
                    self.redraw_clipboard();
                }
            }
            Action::ClearClips => {
                self.state.clipboard_items.retain(|c| c.pinned);
                self.redraw_clipboard();
            }
            Action::CopyTextAndClose(txt) => {
                win32_shell::copy_text_to_clipboard(&txt);
                self.state.last_clip_seq = ui_clipboard::get_clipboard_seq();
                self.close_all_overlays();
            }
            Action::RunShellCommand(cmd) => {
                self.hide_all_overlays_immediately();
                let _ = std::process::Command::new("cmd.exe")
                    .args(["/C", "start", "", &cmd])
                    .spawn();
            }
            Action::CloseAllOverlays => self.close_all_overlays(),
            Action::FocusSearchBar => {
                if self.state.overview_open {
                    win32_shell::bring_to_front(self.hwnd_overview);
                    self.redraw_overview();
                } else if self.state.launchpad_open {
                    win32_shell::bring_to_front(self.hwnd_launchpad);
                    self.redraw_launchpad();
                }
            }
            Action::ClearSearchBar => {
                if self.state.overview_open {
                    self.state.search_query.clear();
                    self.state.search_selected = 0;
                    win32_shell::bring_to_front(self.hwnd_overview);
                    self.redraw_overview();
                } else if self.state.launchpad_open {
                    self.state.launchpad_query.clear();
                    self.state.launchpad_scroll = 0.0;
                    self.state.launchpad_scroll_target = 0.0;
                    win32_shell::bring_to_front(self.hwnd_launchpad);
                    self.redraw_launchpad();
                }
            }
            Action::ActiveWinClose => {
                window_styler::close_active_window(self.state.active_user_hwnd);
            }
            Action::ActiveWinMin => {
                let target = self.state.active_user_hwnd;
                if target != 0 && !self.state.settings.performance_mode {
                    let is_left = self.dock_is_left_effective();
                    let (gx, gy) = if self.state.settings.is_bloom_mode() {
                        ui_bloom_dock::bloom_dock_icon_screen_center(&self.state, self.dock_geo, target)
                    } else {
                        ui_dock::dock_icon_screen_center(&self.state, self.dock_geo, is_left, target)
                    };
                    self.genie.start_minimize(&self.gpu, target, gx, gy, is_left);
                    self.wake_anim_timer();
                } else {
                    window_styler::minimize_active_window(target);
                }
            }
            Action::ActiveWinMaxToggle => {
                window_styler::toggle_maximize_active_window(self.state.active_user_hwnd);
            }
            Action::LaunchAuraFiles(folder) => {
                self.hide_all_overlays_immediately();
                win32_shell::launch_aurafiles(folder.as_deref());
            }
            Action::MediaPrev => {
                // 100% async detached MTA transport — ZERO WinRT calls on UI thread!
                audio::media_prev();
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.settings.is_bloom_mode() { self.redraw_bloom_notch(); }
                self.redraw_widget(WidgetKind::Music);
            }
            Action::MediaPlayPause => {
                // 100% async detached MTA transport — safe even when ZERO songs are playing!
                audio::media_play_pause();
                if self.state.now_playing.active {
                    let cur_pos = self.state.now_playing.live_position_sec();
                    self.state.now_playing.position_sec = cur_pos;
                    self.state.now_playing.sampled_at_unix_ms = now_unix_ms();
                    self.state.now_playing.is_playing = !self.state.now_playing.is_playing;
                }
                self.redraw_topbar();
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.settings.is_bloom_mode() { self.redraw_bloom_notch(); }
                self.redraw_widget(WidgetKind::Music);
            }
            Action::MediaNext => {
                // 100% async detached MTA transport — ZERO WinRT calls on UI thread!
                audio::media_next();
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.settings.is_bloom_mode() { self.redraw_bloom_notch(); }
                self.redraw_widget(WidgetKind::Music);
            }
            Action::MediaSeek(frac) => {
                let f = frac.clamp(0.0, 1.0);
                if self.state.now_playing.has_timeline && self.state.now_playing.duration_sec > 0.1 {
                    self.state.now_playing.position_sec = self.state.now_playing.duration_sec * f as f64;
                    self.state.now_playing.sampled_at_unix_ms = now_unix_ms();
                    audio::media_seek_fraction(f);
                    if self.state.cc_open { self.redraw_cc(); }
                    if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
                    self.redraw_widget(WidgetKind::Music);
                }
            }
            Action::MediaTargetControl(target, cmd) => {
                audio::media_control_target(target, cmd);
                let wk = if target == "spotify" {
                    if cmd == "play_pause" && self.state.spotify_media.active {
                        let cur = self.state.spotify_media.live_position_sec();
                        self.state.spotify_media.position_sec = cur;
                        self.state.spotify_media.sampled_at_unix_ms = now_unix_ms();
                        self.state.spotify_media.is_playing = !self.state.spotify_media.is_playing;
                    }
                    WidgetKind::SpotifyAlbum
                } else {
                    if cmd == "play_pause" && self.state.ytm_media.active {
                        let cur = self.state.ytm_media.live_position_sec();
                        self.state.ytm_media.position_sec = cur;
                        self.state.ytm_media.sampled_at_unix_ms = now_unix_ms();
                        self.state.ytm_media.is_playing = !self.state.ytm_media.is_playing;
                    }
                    WidgetKind::YtmAlbum
                };
                self.redraw_widget(wk);
            }
            Action::MediaTargetSeek(target, frac) => {
                let f = frac.clamp(0.0, 1.0);
                let media = if target == "spotify" { &mut self.state.spotify_media } else { &mut self.state.ytm_media };
                if media.has_timeline && media.duration_sec > 0.1 {
                    media.position_sec = media.duration_sec * f as f64;
                    media.sampled_at_unix_ms = now_unix_ms();
                    audio::media_seek_target(target, f);
                    self.redraw_widget(if target == "spotify" { WidgetKind::SpotifyAlbum } else { WidgetKind::YtmAlbum });
                }
            }
            Action::ToggleMasterMute => {
                self.state.master_muted = audio::toggle_master_mute();
                self.redraw_topbar();
                if self.state.cc_open { self.redraw_cc(); }
                self.trigger_volume_osd();
            }
            Action::SetMasterVolume(p) => {
                let p = p.clamp(0, 100);
                audio::set_master_volume(p);
                self.state.master_vol = p;
                self.state.master_muted = false;
                self.redraw_topbar();
                if self.state.cc_open { self.redraw_cc(); }
                self.trigger_volume_osd();
            }
            Action::SwitchAudioDeviceTab(mics) => {
                self.state.cc_showing_mics = mics;
                self.redraw_cc();
            }
            Action::SelectAudioDevice(id) => {
                if audio::set_default_audio_device(&id) {
                    self.state.output_devices = audio::get_audio_devices(false);
                    self.state.mic_devices = audio::get_audio_devices(true);
                    let (mv, mm) = audio::get_master_volume();
                    self.state.master_vol = mv;
                    self.state.master_muted = mm;
                    self.state.app_sessions = audio::get_app_audio_sessions();
                    self.redraw_topbar();
                    self.redraw_cc();
                    if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
                }
            }
            Action::ToggleAppMute(pids, muted) => {
                audio::set_app_session_mute(&pids, muted);
                for s in &mut self.state.app_sessions {
                    if s.pids == pids { s.is_muted = muted; }
                }
                self.redraw_cc();
                if self.bloom_vol_hud_hwnd_visible { self.redraw_bloom_vol_hud(); }
            }
            Action::SetAppVolume(pids, pct) => {
                let p = pct.clamp(0, 100);
                audio::set_app_session_volume(&pids, p);
                for s in &mut self.state.app_sessions {
                    if s.pids == pids {
                        s.volume_percent = p;
                        s.is_muted = false;
                    }
                }
                self.redraw_cc();
                if self.bloom_vol_hud_hwnd_visible {
                    self.state.bloom_vol_hud_until = Some(Instant::now() + std::time::Duration::from_millis(2100));
                    self.redraw_bloom_vol_hud();
                }
            }
            Action::ToggleWifiRadio => {
                // Optimistic UI feedback + instant background WinRT Radio toggle (0ms UI block!)
                self.state.radios.wifi_on = !self.state.radios.wifi_on;
                self.state.radios.net_label = if self.state.radios.wifi_on {
                    "Activando Wi-Fi...".into()
                } else {
                    "Apagando Wi-Fi...".into()
                };
                if self.state.cc_open { self.redraw_cc(); }
                let (tx, rx) = mpsc::channel();
                self.radio_rx = Some(rx);
                std::thread::spawn(move || {
                    let _ = radios::toggle_wifi();
                    let _ = tx.send(radios::query_radio_states());
                });
            }
            Action::ToggleBluetoothRadio => {
                self.state.radios.bt_on = !self.state.radios.bt_on;
                if self.state.cc_open { self.redraw_cc(); }
                let (tx, rx) = mpsc::channel();
                self.radio_rx = Some(rx);
                std::thread::spawn(move || {
                    let _ = radios::toggle_bluetooth();
                    let _ = tx.send(radios::query_radio_states());
                });
            }
            Action::ToggleHotspot => {
                let tx = self.net_bg_tx.clone();
                self.state.cc_status_toast = Some(("Cambiando Zona Wi-Fi (Hotspot)...".into(), true, Instant::now()));
                if self.state.cc_open { self.redraw_cc(); }
                self.wake_anim_timer();
                std::thread::spawn(move || {
                    unsafe {
                        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
                    }
                    let toast = match radios::toggle_hotspot() {
                        Ok(true) => Some(("Compartir Internet (Hotspot) ACTIVADO".into(), true)),
                        Ok(false) => Some(("Compartir Internet (Hotspot) apagado".into(), true)),
                        Err(e) => Some((e, false)),
                    };
                    let r = radios::query_radio_states();
                    let _ = tx.send(NetBgResult::RadioAndToast { radios: r, toast });
                });
            }
            Action::ToggleAirplaneMode => {
                let next_air = !self.state.radios.airplane_mode;
                self.state.radios.airplane_mode = next_air;
                let tx = self.net_bg_tx.clone();
                self.state.cc_status_toast = Some((
                    if next_air { "Activando Modo Avión...".into() } else { "Desactivando Modo Avión...".into() },
                    true,
                    Instant::now(),
                ));
                if self.state.cc_open { self.redraw_cc(); }
                self.wake_anim_timer();
                std::thread::spawn(move || {
                    unsafe {
                        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
                    }
                    let ok = radios::set_airplane_mode(next_air);
                    let r = radios::query_radio_states();
                    let msg = if !ok {
                        "Sin radios inalámbricas detectadas en este equipo".to_string()
                    } else if next_air {
                        "Modo Avión activado".to_string()
                    } else {
                        "Modo Avión desactivado".to_string()
                    };
                    let _ = tx.send(NetBgResult::RadioAndToast { radios: r, toast: Some((msg, ok)) });
                });
            }
            Action::ToggleNetworkDrawer => {
                self.state.cc_network_drawer_open = !self.state.cc_network_drawer_open;
                if self.state.cc_network_drawer_open {
                    self.state.cc_keyboard_menu_open = false;
                    self.execute(Action::ScanWifiNetworks);
                } else if self.state.cc_open {
                    self.redraw_cc();
                }
            }
            Action::ScanWifiNetworks => {
                self.state.cc_wifi_scanning = true;
                if self.state.cc_open { self.redraw_cc(); }
                self.wake_anim_timer();
                let cur_ssid = self.state.radios.wifi_ssid.clone();
                let tx = self.net_bg_tx.clone();
                std::thread::spawn(move || {
                    let wifis = radios::scan_wifi_networks(&cur_ssid);
                    let vpns = radios::list_vpn_profiles();
                    let details = radios::query_network_details();
                    let _ = tx.send(NetBgResult::WifiAndVpn { wifis, vpns, details });
                });
            }
            Action::ConnectWifi(ssid) => {
                let tx = self.net_bg_tx.clone();
                self.state.cc_status_toast = Some((format!("Conectando a {}...", ssid), true, Instant::now()));
                if self.state.cc_open { self.redraw_cc(); }
                self.wake_anim_timer();
                std::thread::spawn(move || {
                    let res = radios::connect_wifi(&ssid, None);
                    std::thread::sleep(std::time::Duration::from_millis(900));
                    let r = radios::query_radio_states();
                    let toast = match res {
                        Ok(m) => Some((m, true)),
                        Err(e) => Some((e, false)),
                    };
                    let _ = tx.send(NetBgResult::RadioAndToast { radios: r, toast });
                });
            }
            Action::DisconnectWifi => {
                let tx = self.net_bg_tx.clone();
                self.wake_anim_timer();
                std::thread::spawn(move || {
                    let ok = radios::disconnect_wifi();
                    let r = radios::query_radio_states();
                    let _ = tx.send(NetBgResult::RadioAndToast {
                        radios: r,
                        toast: Some((if ok { "Wi-Fi desconectado".into() } else { "No se pudo desconectar".into() }, ok)),
                    });
                });
            }
            Action::ToggleVpnProfile(name, is_conn) => {
                let tx = self.net_bg_tx.clone();
                self.state.cc_status_toast = Some((
                    format!("{} VPN {}...", if is_conn { "Desconectando" } else { "Conectando" }, name),
                    true,
                    Instant::now(),
                ));
                if self.state.cc_open { self.redraw_cc(); }
                self.wake_anim_timer();
                std::thread::spawn(move || {
                    let toast = match radios::toggle_vpn(&name, is_conn) {
                        Ok(m) => (m, true),
                        Err(e) => (e, false),
                    };
                    let _ = tx.send(NetBgResult::ToastOnly(toast.0, toast.1));
                    let vpns = radios::list_vpn_profiles();
                    let details = radios::query_network_details();
                    let wifis = radios::scan_wifi_networks("");
                    let _ = tx.send(NetBgResult::WifiAndVpn { wifis, vpns, details });
                });
            }
            Action::SetBrightness(pct) => {
                let p = pct.clamp(35, 100);
                self.state.settings.brightness_pct = p;
                win32_shell::apply_display_gamma(p, self.state.settings.night_light);
                save_settings(&self.state.settings);
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
                self.show_bloom_bri_hud();
            }
            Action::ToggleNightLight => {
                self.state.settings.night_light = !self.state.settings.night_light;
                win32_shell::apply_display_gamma(self.state.settings.brightness_pct, self.state.settings.night_light);
                save_settings(&self.state.settings);
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
                if self.bloom_bri_hud_hwnd_visible { self.redraw_bloom_bri_hud(); }
            }
            Action::ToggleKeepAwake => {
                self.state.settings.keep_awake = !self.state.settings.keep_awake;
                win32_shell::set_keep_awake(self.state.settings.keep_awake);
                save_settings(&self.state.settings);
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
            }
            Action::SetCcBottomTab(t) => {
                self.state.cc_bottom_tab = t;
                self.state.todo_input_active = false;
                if self.state.cc_open { self.redraw_cc(); }
            }
            Action::ToggleTodo(id) => {
                if let Some(it) = self.state.todos.iter_mut().find(|x| x.id == id) {
                    it.done = !it.done;
                    dev_hub::save_todos(&self.state.todos);
                }
                if self.state.cc_open { self.redraw_cc(); }
            }
            Action::DeleteTodo(id) => {
                self.state.todos.retain(|x| x.id != id);
                dev_hub::save_todos(&self.state.todos);
                if self.state.cc_open { self.redraw_cc(); }
            }
            Action::StartTodoInput => {
                self.state.todo_input_active = true;
                if self.state.cc_open {
                    win32_shell::bring_to_front(self.hwnd_cc);
                    self.redraw_cc();
                }
            }
            Action::SubmitTodoInput => {
                let txt = self.state.todo_input_text.trim().to_string();
                if !txt.is_empty() {
                    let next_id = self.state.todos.iter().map(|t| t.id).max().unwrap_or(0) + 1;
                    self.state.todos.insert(0, dev_hub::TodoItem { id: next_id, text: txt, done: false });
                    self.state.todo_input_text.clear();
                    dev_hub::save_todos(&self.state.todos);
                }
                self.state.todo_input_active = false;
                if self.state.cc_open { self.redraw_cc(); }
            }
            Action::AdjustAiQuota(prov_id, delta) => {
                match prov_id.as_str() {
                    "antigravity" => self.state.dev_hub_cfg.antigravity_pct = (self.state.dev_hub_cfg.antigravity_pct + delta).clamp(0, 100),
                    "gemini" => self.state.dev_hub_cfg.gemini_pct = (self.state.dev_hub_cfg.gemini_pct + delta).clamp(0, 100),
                    "claude" => self.state.dev_hub_cfg.claude_pct = (self.state.dev_hub_cfg.claude_pct + delta).clamp(0, 100),
                    _ => {}
                }
                dev_hub::save_dev_hub_config(&self.state.dev_hub_cfg);
                for p in &mut self.state.dev_hub.providers {
                    if p.id == prov_id {
                        p.pct_remaining = (p.pct_remaining + delta).clamp(0, 100);
                    }
                }
                if self.state.overview_open { self.redraw_overview(); }
            }
            Action::ResetAiQuota(prov_id) => {
                match prov_id.as_str() {
                    "antigravity" => self.state.dev_hub_cfg.antigravity_pct = 100,
                    "gemini" => self.state.dev_hub_cfg.gemini_pct = 100,
                    "claude" => self.state.dev_hub_cfg.claude_pct = 100,
                    _ => {}
                }
                dev_hub::save_dev_hub_config(&self.state.dev_hub_cfg);
                for p in &mut self.state.dev_hub.providers {
                    if p.id == prov_id {
                        p.pct_remaining = 100;
                    }
                }
                if self.state.overview_open { self.redraw_overview(); }
            }
            Action::RefreshDevHub => {
                self.spawn_dev_hub_refresh();
            }
            Action::StartGithubUserEdit => {
                self.state.gh_input_active = true;
                self.state.gh_input_text = self.state.dev_hub.github.username.clone();
                if self.state.overview_open {
                    win32_shell::bring_to_front(self.hwnd_overview);
                    self.redraw_overview();
                }
            }
            Action::SubmitGithubUserEdit => {
                self.state.gh_input_active = false;
                self.state.dev_hub_cfg.github_username = self.state.gh_input_text.trim().trim_start_matches('@').to_string();
                dev_hub::save_dev_hub_config(&self.state.dev_hub_cfg);
                self.spawn_dev_hub_refresh();
                if self.state.overview_open { self.redraw_overview(); }
            }
            Action::ToggleKeyboardMenu => {
                self.state.keyboard_layouts = win32_shell::get_installed_keyboard_layouts();
                if self.state.keyboard_layouts.len() <= 1 {
                    win32_shell::cycle_keyboard_layout();
                    self.state.keyboard_lang = win32_shell::get_keyboard_layout_short();
                    self.redraw_topbar();
                } else {
                    self.state.cc_keyboard_menu_open = !self.state.cc_keyboard_menu_open;
                }
                if self.state.cc_open { self.redraw_cc(); }
            }
            Action::SelectKeyboardLayout(hkl) => {
                win32_shell::select_keyboard_layout(hkl);
                self.state.active_keyboard_hkl = hkl;
                if let Some(found) = self.state.keyboard_layouts.iter().find(|l| l.hkl == hkl) {
                    self.state.keyboard_lang = if found.short_code.starts_with("EN") { "ENG".into() } else { "ESP".into() };
                }
                self.state.cc_keyboard_menu_open = false;
                self.redraw_topbar();
                if self.state.cc_open { self.redraw_cc(); }
            }
            Action::CycleKeyboardLayout => {
                win32_shell::cycle_keyboard_layout();
                self.state.keyboard_lang = win32_shell::get_keyboard_layout_short();
                self.state.active_keyboard_hkl = win32_shell::get_active_keyboard_hkl();
                self.redraw_topbar();
                if self.state.cc_open { self.redraw_cc(); }
            }
            Action::LaunchTarget(t) => {
                self.hide_all_overlays_immediately();
                win32_shell::launch_target(&t, "");
            }
            Action::RunTargetAsAdmin(t) => {
                self.hide_all_overlays_immediately();
                win32_shell::run_as_admin(&t, "");
            }
            Action::OpenDockContextMenu {
                title,
                process_name,
                hwnd,
                pid,
                exe_path,
                target,
                is_running,
                is_minimized,
            } => {
                self.open_dock_menu(ui_state::DockContextMenu {
                    title,
                    process_name,
                    hwnd,
                    pid,
                    exe_path,
                    target,
                    is_running,
                    is_minimized,
                });
            }
            Action::MinimizeWindow(hwnd) => {
                self.close_dock_menu();
                window_styler::minimize_active_window(hwnd);
            }
            Action::CloseWindowGraceful(hwnd) => {
                self.close_dock_menu();
                window_styler::close_active_window(hwnd);
            }
            Action::ForceKillWindowPid(pid, _name) => {
                self.close_dock_menu();
                if pid > 4 {
                    std::thread::spawn(move || {
                        let _ = win32_shell::force_kill_pid(pid, true);
                    });
                }
            }
            Action::FocusWindow(hwnd) => {
                self.close_dock_menu();
                self.dock_preview.hide();
                self.close_all_overlays();
                let is_left = self.dock_is_left_effective();
                let (gx, gy) = if self.state.settings.is_bloom_mode() {
                    ui_bloom_dock::bloom_dock_icon_screen_center(&self.state, self.dock_geo, hwnd)
                } else {
                    ui_dock::dock_icon_screen_center(&self.state, self.dock_geo, is_left, hwnd)
                };
                let hw = HWND(hwnd as *mut _);
                let is_iconic = unsafe { windows::Win32::UI::WindowsAndMessaging::IsIconic(hw).as_bool() };
                let is_fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() == hw };

                if !self.state.settings.performance_mode && is_iconic {
                    if self.genie.start_restore(&self.gpu, hwnd, gx, gy, is_left) {
                        self.wake_anim_timer();
                    } else {
                        win32_shell::toggle_or_focus_window(hwnd);
                    }
                } else if !self.state.settings.performance_mode && is_fg {
                    self.genie.start_minimize(&self.gpu, hwnd, gx, gy, is_left);
                    self.wake_anim_timer();
                } else {
                    win32_shell::toggle_or_focus_window(hwnd);
                }
            }
            Action::KillBackgroundApp(key) => {
                system::kill_process_by_name(&key);
                self.state.tray_apps = system::scan_background_tray_apps();
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.overview_open { self.redraw_overview(); }
            }
            Action::CloseExternalWallpaperEngine => {
                system::kill_process_by_name("wallpaper64");
                system::kill_process_by_name("wallpaper32");
                self.state.tray_apps = system::scan_background_tray_apps();
                if self.state.overview_open { self.redraw_overview(); }
            }
            Action::SelectWallpaper(id) => {
                self.state.settings.wallpaper_id = id.clone();
                if id.starts_with("preset:waves_") {
                    self.state.settings.waves_custom_color.clear();
                    gradient_waves::set_custom_color("");
                }
                save_settings(&self.state.settings);
                self.wallpaper.set_wallpaper(&mut self.gpu, &id);
                self.sync_material_you_palette();
                self.redraw_topbar();
                self.redraw_dock();
                if self.state.settings.is_bloom_mode() { self.redraw_bloom_notch(); }
                self.redraw_all_widgets();
                if self.state.overview_open { self.redraw_overview(); }
                if self.state.cc_open { self.redraw_cc(); }
                self.wake_anim_timer();
            }
            Action::SetWavesCustomColor(hex) => {
                let on_waves = self
                    .state
                    .settings
                    .wallpaper_id
                    .strip_prefix("preset:")
                    .map(gradient_waves::is_waves_key)
                    .unwrap_or(false);
                if !on_waves {
                    self.state.settings.wallpaper_id = gradient_waves::DEFAULT_PRESET_ID.to_string();
                    let next_id = self.state.settings.wallpaper_id.clone();
                    self.wallpaper.set_wallpaper(&mut self.gpu, &next_id);
                }
                self.state.settings.waves_custom_color = hex.clone();
                self.state.settings.theme_scheme = "Auto".to_string();
                gradient_waves::set_custom_color(&hex);
                save_settings(&self.state.settings);
                self.wallpaper.mark_dirty();
                self.sync_material_you_palette();
                self.redraw_topbar();
                self.redraw_dock();
                if self.state.settings.is_bloom_mode() { self.redraw_bloom_notch(); }
                self.redraw_all_widgets();
                if self.state.overview_open { self.redraw_overview(); }
                if self.state.cc_open { self.redraw_cc(); }
                self.wake_anim_timer();
            }
            Action::AddCustomWallpaperFile => {
                self.spawn_file_picker(
                    FilePickKind::CustomWallpaper,
                    "Seleccionar video, imagen o web para Fondo de Pantalla",
                    "Fondos (*.mp4;*.webm;*.mkv;*.mov;*.m4v;*.wmv;*.avi;*.jpg;*.png;*.webp;*.html)",
                    "*.mp4;*.webm;*.mkv;*.mov;*.m4v;*.wmv;*.avi;*.jpg;*.jpeg;*.png;*.webp;*.bmp;*.html",
                );
            }
            Action::ToggleWidget(kind) => {
                if let Some(cfg) = self.state.widgets.get_mut(kind) {
                    cfg.enabled = !cfg.enabled;
                    if cfg.enabled {
                        self.state.settings.show_desktop_widgets = true;
                        save_settings(&self.state.settings);
                    }
                }
                save_widgets(&self.state.widgets);
                self.sync_widget_windows_visibility();
                self.redraw_widget(kind);
                if self.state.overview_open { self.redraw_overview(); }
            }
            Action::ResizeWidget(kind, delta) => {
                if let Some(cfg) = self.state.widgets.get_mut(kind) {
                    let next = (cfg.size_tier as i8 + delta).clamp(0, 2) as u8;
                    cfg.size_tier = next;
                }
                save_widgets(&self.state.widgets);
                self.sync_widget_windows_visibility();
                self.redraw_widget(kind);
                if self.state.overview_open { self.redraw_overview(); }
            }
            Action::ArrangeWidgetsGrid => {
                self.arrange_widgets_in_grid();
                if self.state.overview_open { self.redraw_overview(); }
            }
            Action::ResetWidgetsLayout => {
                let enabled_flags: Vec<(WidgetKind, bool)> =
                    self.state.widgets.widgets.iter().map(|w| (w.kind, w.enabled)).collect();
                self.state.widgets = WidgetsStore::default_for_screen(self.screen_w, self.screen_h);
                for (k, en) in enabled_flags {
                    if let Some(w) = self.state.widgets.get_mut(k) {
                        w.enabled = en;
                    }
                }
                save_widgets(&self.state.widgets);
                self.sync_widget_windows_visibility();
                self.redraw_all_widgets();
                if self.state.overview_open { self.redraw_overview(); }
            }
            Action::LaunchUpdater => {
                self.hide_all_overlays_immediately();
                let setup = app_data_dir().join("AuraShell-Setup.exe");
                if setup.exists() {
                    let arg = if self.state.update_available_ver.is_some() { "--silent-update" } else { "" };
                    win32_shell::launch_target(&setup.to_string_lossy(), arg);
                }
            }
            Action::ApplyPendingUpdate => {
                if let Some(upd) = self.state.pending_update.clone() {
                    self.hide_all_overlays_immediately();
                    updater::trigger_apply_update(&upd);
                }
            }
            Action::RestoreWindowsAndExit => {
                hotkey_hook::uninstall();
                self.dock_preview.shutdown();
                self.genie.shutdown();
                self.wallpaper.shutdown();
                win32_shell::perform_complete_uninstall_and_restore();
                unsafe { PostQuitMessage(0); }
            }
            Action::PowerSleep => {
                self.close_power();
                win32_shell::power_sleep();
            }
            Action::PowerLock => {
                self.close_power();
                win32_shell::power_lock();
            }
            Action::PowerRestartConfirm => {
                if self.state.power_confirm == Some("restart") {
                    self.wallpaper.shutdown();
                    win32_shell::power_restart();
                } else {
                    self.state.power_confirm = Some("restart");
                    self.redraw_power();
                }
            }
            Action::PowerShutdownConfirm => {
                if self.state.power_confirm == Some("shutdown") {
                    self.wallpaper.shutdown();
                    win32_shell::power_shutdown();
                } else {
                    self.state.power_confirm = Some("shutdown");
                    self.redraw_power();
                }
            }
            Action::SetGlassOpacity(v) => {
                self.state.settings.glass_opacity = v.clamp(0.50, 0.96);
                save_settings(&self.state.settings);
                if self.state.overview_open { self.redraw_overview(); }
            }
            Action::ToggleGameBoost => {
                self.state.game_boost_status = self.boost.toggle();
                self.state.game_boost_active = self.boost.active;
                if self.state.overview_open { self.redraw_overview(); }
            }
            Action::OpenAddDevWebModal => {
                self.state.add_modal = ui_state::AddDevWebModal {
                    open: true,
                    name: String::new(),
                    url: "https://".to_string(),
                    active_field: 0,
                    error: String::new(),
                };
                self.redraw_overview();
            }
            Action::AddDevLocalFile => {
                self.spawn_file_picker(
                    FilePickKind::DevLocal,
                    "Seleccionar aplicación o herramienta IA / Dev",
                    "Aplicaciones (*.exe;*.lnk)",
                    "*.exe;*.lnk",
                );
            }
            Action::AddCustomGameFile => {
                self.spawn_file_picker(
                    FilePickKind::CustomGame,
                    "Seleccionar juego para tu Biblioteca Gamer",
                    "Juegos (*.exe;*.lnk)",
                    "*.exe;*.lnk",
                );
            }
            Action::RemoveCustomDevItem(cid) => {
                self.state.custom_items.dev_ai_items.retain(|x| x.id != cid);
                save_custom_items(&self.state.custom_items);
                self.state.dev_ai_apps = system::build_dev_ai_entries(&self.state.all_apps, &self.state.custom_items);
                self.redraw_overview();
            }
            Action::RemoveCustomGame(cid) => {
                self.state.custom_items.custom_games.retain(|x| x.id != cid);
                save_custom_items(&self.state.custom_items);
                self.state.games = system::scan_all_games(&self.state.custom_items);
                self.redraw_overview();
            }
            Action::FocusModalField(idx) => {
                self.state.add_modal.active_field = idx;
                self.redraw_overview();
            }
            Action::CancelModal => {
                self.state.add_modal.open = false;
                self.redraw_overview();
            }
            Action::SubmitAddDevWebModal => {
                let name = self.state.add_modal.name.trim().to_string();
                let mut url = self.state.add_modal.url.trim().to_string();
                if name.is_empty() || url.len() < 5 {
                    self.state.add_modal.error = "Escribe un nombre y una URL válida (ej. https://claude.ai)".into();
                    self.redraw_overview();
                    return;
                }
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    url = format!("https://{}", url);
                }
                let id = format!("web_{}", self.state.custom_items.dev_ai_items.len() + 100);
                self.state.custom_items.dev_ai_items.push(CustomEntry {
                    id,
                    name,
                    target: url,
                    subtitle: "IA Web personalizada".into(),
                    category: "DevAI".into(),
                    cover_path: None,
                });
                save_custom_items(&self.state.custom_items);
                self.state.dev_ai_apps = system::build_dev_ai_entries(&self.state.all_apps, &self.state.custom_items);
                self.state.add_modal.open = false;
                self.redraw_overview();
            }
            Action::ToggleSetting(key) => {
                match key {
                    "hide_taskbar" => {
                        self.state.settings.hide_windows_taskbar = !self.state.settings.hide_windows_taskbar;
                        win32_shell::set_taskbar_visibility(!self.state.settings.hide_windows_taskbar);
                        win32_shell::apply_full_work_area(TOPBAR_HEIGHT as i32, self.state.settings.hide_windows_taskbar);
                    }
                    "style_windows_apps" => {
                        self.state.settings.style_windows_apps = !self.state.settings.style_windows_apps;
                        if self.state.settings.style_windows_apps {
                            window_styler::apply_aura_style_to_windows(&self.state.open_windows);
                        } else {
                            window_styler::restore_all_styled_windows();
                        }
                    }
                    "dock_auto_hide" => {
                        self.state.settings.dock_auto_hide = !self.state.settings.dock_auto_hide;
                        if !self.state.settings.dock_auto_hide {
                            self.state.dock_hidden = false;
                            self.show_dock_hide_notch();
                            self.state.dock_reveal.set_target(1.0);
                        }
                    }
                    "dock_left" => {
                        let now_left = self.state.settings.dock_position.eq_ignore_ascii_case("Bottom");
                        self.state.settings.dock_position = if now_left { "Left".into() } else { "Bottom".into() };
                        self.dock_geo = (0, 0, 0, 0); // force geometry sync
                        self.sync_dock_tight_bounds();
                        let (nx, ny, nw, nh) = ui_dock::notch_geometry(self.screen_w, self.screen_h, now_left);
                        unsafe {
                            let _ = SetWindowPos(self.hwnd_notch, HWND_TOPMOST, nx, ny, nw, nh, SWP_NOACTIVATE);
                        }
                        self.surf_notch.resize(&self.gpu, nw as u32, nh as u32);
                        self.redraw_notch();
                        self.redraw_dock();
                    }
                    "desktop_clock" => {
                        self.state.settings.show_desktop_widgets = !self.state.settings.show_desktop_widgets;
                        self.sync_widget_windows_visibility();
                        self.redraw_all_widgets();
                    }
                    "wallpaper_auto_pause" => {
                        self.state.settings.wallpaper_auto_pause = !self.state.settings.wallpaper_auto_pause;
                        if !self.state.settings.wallpaper_auto_pause {
                            self.wallpaper.set_paused(false);
                        }
                    }
                    "auto_boost" => {
                        self.state.settings.auto_game_boost = !self.state.settings.auto_game_boost;
                    }
                    "aura_notifications" => {
                        self.state.settings.aura_notifications = !self.state.settings.aura_notifications;
                        let sup = self.state.settings.aura_notifications && self.state.settings.aura_suppress_win_toasts;
                        self.notify_bridge.set_suppress_windows(sup);
                        if !self.state.settings.aura_notifications {
                            self.state.active_banners.clear();
                            self.sync_notify_banner_window();
                        }
                    }
                    "suppress_win_toasts" => {
                        self.state.settings.aura_suppress_win_toasts = !self.state.settings.aura_suppress_win_toasts;
                        let sup = self.state.settings.aura_notifications && self.state.settings.aura_suppress_win_toasts;
                        self.notify_bridge.set_suppress_windows(sup);
                    }
                    "notify_sound" => {
                        self.state.settings.aura_notify_sound = !self.state.settings.aura_notify_sound;
                        if self.state.settings.aura_notify_sound {
                            notifications::play_aura_chime();
                        }
                        if self.state.notify_panel_open {
                            self.redraw_notify_panel();
                        }
                    }
                    _ => {}
                }
                save_settings(&self.state.settings);
                self.redraw_overview();
            }
            Action::ToggleNotifyPanel => {
                if self.state.notify_panel_open || AppState::was_just_closed(self.state.notify_panel_last_closed) {
                    self.close_notify_panel();
                } else {
                    self.open_notify_panel();
                }
            }
            Action::ToggleDndMode => {
                self.state.settings.aura_notify_dnd = !self.state.settings.aura_notify_dnd;
                if self.state.settings.aura_notify_dnd {
                    self.state.active_banners.clear();
                    self.sync_notify_banner_window();
                }
                save_settings(&self.state.settings);
                if self.state.notify_panel_open {
                    self.redraw_notify_panel();
                }
                if !self.hidden_for_fullscreen {
                    self.redraw_topbar();
                }
            }
            Action::DismissNotificationBanner(id) => {
                self.state.active_banners.retain(|b| b.id != id);
                self.sync_notify_banner_window();
                if self.state.notify_panel_open {
                    self.redraw_notify_panel();
                }
            }
            Action::ActivateNotification(id) => {
                let mut target_app = String::new();
                for n in &mut self.state.notify_history {
                    if n.id == id {
                        n.read = true;
                        target_app = n.app_name.to_ascii_lowercase();
                    }
                }
                self.state.active_banners.retain(|b| b.id != id);
                self.sync_notify_banner_window();
                self.close_notify_panel();
                if !target_app.is_empty() {
                    if let Some(win_hwnd) = self
                        .state
                        .open_windows
                        .iter()
                        .find(|w| {
                            let pn = w.process_name.to_ascii_lowercase();
                            let tl = w.title.to_ascii_lowercase();
                            pn.contains(&target_app) || target_app.contains(&pn) || tl.contains(&target_app)
                        })
                        .map(|w| w.hwnd)
                    {
                        self.execute(Action::FocusWindow(win_hwnd));
                    }
                }
            }
            Action::ClearAllNotifications => {
                self.state.notify_history.clear();
                self.state.active_banners.clear();
                self.sync_notify_banner_window();
                if self.state.notify_panel_open {
                    self.redraw_notify_panel();
                }
                if !self.hidden_for_fullscreen {
                    self.redraw_topbar();
                }
            }
            Action::TriggerSampleNotification => {
                self.push_notification(
                    "AuraOS".into(),
                    "Notificación AuraNotify activa".into(),
                    "Diseño flotante cristalino con sonido armónico integrado.".into(),
                    notifications::NotifyKind::System,
                    None,
                );
            }
            Action::SetUiShellStyle(style) => {
                self.state.settings.ui_shell_style = style;
                save_settings(&self.state.settings);
                self.apply_ui_shell_style();
                unsafe {
                    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, HWND_BROADCAST};
                    if self.wm_settings_changed != 0 {
                        let _ = PostMessageW(HWND_BROADCAST, self.wm_settings_changed, WPARAM(0), LPARAM(0));
                    }
                }
            }
            Action::BloomNotchToggleOpen => {
                if self.state.bloom_notch_open || AppState::was_just_closed(self.state.bloom_notch_last_closed) {
                    self.close_bloom_notch();
                } else {
                    self.open_bloom_notch(None);
                }
            }
            Action::BloomNotchOpenPanel(panel) => {
                self.open_bloom_notch(Some(panel));
            }
            Action::BloomNotchClose => {
                self.close_bloom_notch();
            }
            Action::BloomNotchCyclePanel(dir) => {
                let next = if dir < 0 {
                    self.state.bloom_notch_panel.prev()
                } else {
                    self.state.bloom_notch_panel.next()
                };
                self.open_bloom_notch(Some(next));
            }
            Action::BloomNotchTriggerDemoAgent => {
                self.state.bloom_agents.push_demo_alert();
                self.state.bloom_notch_peek_until = Some(Instant::now() + std::time::Duration::from_millis(4500));
                self.sync_bloom_notch_target();
                self.sync_bloom_notch_bounds(true);
            }
            Action::BloomAgentDismiss(agent, session) => {
                self.state.bloom_agents.dismiss(&agent, &session);
                self.sync_bloom_notch_target();
                self.sync_bloom_notch_bounds(true);
            }
            Action::BloomAgentsClear => {
                self.state.bloom_agents.clear();
                self.sync_bloom_notch_target();
                self.sync_bloom_notch_bounds(true);
            }
            Action::BloomToggleVolMixer => {
                self.state.bloom_vol_mixer_open = !self.state.bloom_vol_mixer_open;
                let _ = self.telemetry.tx.send(TelemetryCmd::RefreshControlCenter);
                self.show_bloom_vol_hud(self.state.bloom_vol_mixer_open);
            }
            Action::BloomOpenRecycleBin => {
                self.hide_all_overlays_immediately();
                win32_shell::launch_target("explorer.exe", "shell:RecycleBinFolder");
            }
            Action::BloomOpenKnownFolder(fid) => {
                self.hide_all_overlays_immediately();
                let profile = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\Users".into());
                let sub = match fid {
                    "downloads" => "Downloads",
                    "documents" => "Documents",
                    "desktop" => "Desktop",
                    "pictures" => "Pictures",
                    "music" => "Music",
                    "videos" => "Videos",
                    _ => "Downloads",
                };
                let target = std::path::PathBuf::from(profile).join(sub);
                win32_shell::launch_aurafiles(Some(&target.to_string_lossy()));
            }
            Action::BloomToggleEdgeShine => {
                self.state.settings.bloom_edge_shine = !self.state.settings.bloom_edge_shine;
                save_settings(&self.state.settings);
                self.redraw_bloom_notch();
                self.redraw_dock();
                if self.bloom_vol_hud_hwnd_visible { self.redraw_bloom_vol_hud(); }
                if self.bloom_bri_hud_hwnd_visible { self.redraw_bloom_bri_hud(); }
            }
            Action::BloomCycleNotchMode => {
                self.state.settings.bloom_notch_mode = match self.state.settings.bloom_notch_mode.to_ascii_lowercase().as_str() {
                    "fixed" => "Smart".into(),
                    "smart" => "Peek".into(),
                    _ => "Fixed".into(),
                };
                save_settings(&self.state.settings);
                self.redraw_bloom_notch();
            }
            Action::BloomCycleDockMode => {
                self.state.settings.bloom_dock_mode = match self.state.settings.bloom_dock_mode.to_ascii_lowercase().as_str() {
                    "fixed" => "Smart".into(),
                    "smart" => "Peek".into(),
                    _ => "Fixed".into(),
                };
                save_settings(&self.state.settings);
                self.sync_dock_tight_bounds();
                self.redraw_dock();
            }
        }
    }

    fn spawn_file_picker(&mut self, kind: FilePickKind, title: &'static str, lbl: &'static str, spec: &'static str) {
        if self.file_pick_rx.is_some() {
            return;
        }
        // Hide Topmost Overview BEFORE spawning Windows IFileOpenDialog so it never opens behind AuraOverview!
        self.state.overview_open = false;
        self.state.overview_anim.snap(0.0);
        unsafe { let _ = ShowWindow(self.hwnd_overview, SW_HIDE); }
        self.redraw_topbar();

        let (tx, rx) = mpsc::channel();
        self.file_pick_rx = Some(rx);
        std::thread::spawn(move || {
            let chosen = win32_shell::pick_file_dialog(title, lbl, spec);
            let _ = tx.send((kind, chosen));
        });
    }

    // ==================== ANIMATION & SYSTEM TIMERS ====================

    fn tick_anim(&mut self) {
        let now = Instant::now();
        let dt_sec = now.duration_since(self.last_frame).as_secs_f32().clamp(0.004, 0.033);
        let dt_ms = dt_sec * 1000.0;
        self.last_frame = now;

        // 0a. Drain background startup catalog (apps, dev/ai, games, wallpapers, drives) once ready!
        if let Some(cat) = self.startup_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.startup_rx = None;
            self.state.all_apps = cat.all_apps;
            self.state.dev_ai_apps = cat.dev_ai_apps;
            self.state.games = cat.games;
            self.state.wallpapers = cat.wallpapers;
            self.state.drives = cat.drives;
            self.sync_material_you_palette();
            // Fix live QA Catch #1: ALWAYS re-sync tight dock bounds after all_apps populates pinned icons!
            self.sync_dock_tight_bounds();
            self.redraw_topbar();
            self.redraw_dock();
            self.redraw_all_widgets();
            // Only prewarm tiny icons for open windows & creative hubs (ZERO 100MB eager wallpaper/cover decoding at idle!)
            let mut warm_icons: Vec<String> = self.state.open_windows.iter().map(|w| w.exe_path.clone()).collect();
            if let Some(p) = &self.state.aurabeats_icon_path { warm_icons.push(p.clone()); }
            if let Some(p) = &self.state.artcraft_icon_path { warm_icons.push(p.clone()); }
            self.gpu.prewarm_icons(warm_icons);
            if self.state.settings.style_windows_apps {
                window_styler::apply_aura_style_to_windows(&self.state.open_windows);
            }
            if self.state.launchpad_open {
                self.redraw_launchpad();
            }
            if self.state.overview_open {
                self.redraw_overview();
            }
            if self.state.cc_open {
                self.redraw_cc();
            }
        }

        // 0b. Drain newly decoded icons/thumbnails from background worker thread (ZERO UI thread I/O!)
        let assets_arrived = self.gpu.drain_decoded_assets();
        if assets_arrived {
            if self.state.launchpad_open {
                self.redraw_launchpad();
            }
            if self.state.overview_open {
                self.redraw_overview();
            }
            if self.state.cc_open {
                self.redraw_cc();
            }
            if !self.hidden_for_fullscreen {
                self.redraw_dock();
            }
        }

        // 1. Drain MTA Background Telemetry Worker (ZERO UI thread blocking!)
        let mut tb_dirty = false;
        let mut cc_dirty = false;
        let mut ov_tel_dirty = false;
        while let Ok(msg) = self.telemetry.rx.try_recv() {
            match msg {
                TelemetryUpdate::FastMedia { master_vol, master_muted, now_playing, spotify_media, ytm_media } => {
                    if self.state.master_vol != master_vol || self.state.master_muted != master_muted {
                        self.state.master_vol = master_vol;
                        self.state.master_muted = master_muted;
                        tb_dirty = true;
                        cc_dirty = true;
                    }
                    let np_changed = self.state.now_playing.title != now_playing.title
                        || self.state.now_playing.is_playing != now_playing.is_playing
                        || self.state.now_playing.active != now_playing.active
                        || self.state.now_playing.has_timeline != now_playing.has_timeline
                        || self.state.now_playing.cover_path != now_playing.cover_path
                        || (self.state.now_playing.live_position_sec() - now_playing.position_sec).abs() > 1.8;
                    self.state.now_playing = now_playing;
                    if np_changed {
                        tb_dirty = true;
                        cc_dirty = true;
                        if self.state.now_playing.is_playing {
                            self.wake_anim_timer();
                        }
                        self.redraw_widget(WidgetKind::Music);
                    }
                    let sp_changed = self.state.spotify_media.title != spotify_media.title
                        || self.state.spotify_media.artist != spotify_media.artist
                        || self.state.spotify_media.album != spotify_media.album
                        || self.state.spotify_media.is_playing != spotify_media.is_playing
                        || self.state.spotify_media.cover_path != spotify_media.cover_path
                        || self.state.spotify_media.has_timeline != spotify_media.has_timeline
                        || (self.state.spotify_media.live_position_sec() - spotify_media.position_sec).abs() > 1.8;
                    self.state.spotify_media = spotify_media;
                    if sp_changed {
                        if self.state.spotify_media.is_playing {
                            self.wake_anim_timer();
                        }
                        self.redraw_widget(WidgetKind::SpotifyAlbum);
                    }
                    let ytm_changed = self.state.ytm_media.title != ytm_media.title
                        || self.state.ytm_media.artist != ytm_media.artist
                        || self.state.ytm_media.album != ytm_media.album
                        || self.state.ytm_media.is_playing != ytm_media.is_playing
                        || self.state.ytm_media.cover_path != ytm_media.cover_path
                        || self.state.ytm_media.has_timeline != ytm_media.has_timeline
                        || (self.state.ytm_media.live_position_sec() - ytm_media.position_sec).abs() > 1.8;
                    self.state.ytm_media = ytm_media;
                    if ytm_changed {
                        if self.state.ytm_media.is_playing {
                            self.wake_anim_timer();
                        }
                        self.redraw_widget(WidgetKind::YtmAlbum);
                    }
                }
                TelemetryUpdate::Network(r) => {
                    self.state.net_status = r.net_label.clone();
                    self.state.radios = r;
                    tb_dirty = true;
                    cc_dirty = true;
                }
                TelemetryUpdate::ControlCenterData { output_devices, mic_devices, app_sessions, tray_apps } => {
                    self.state.output_devices = output_devices;
                    self.state.mic_devices = mic_devices;
                    self.state.app_sessions = app_sessions;
                    self.state.tray_apps = tray_apps;
                    cc_dirty = true;
                }
                TelemetryUpdate::OverviewData { dev_ports, tray_apps } => {
                    self.state.dev_ports = dev_ports;
                    self.state.tray_apps = tray_apps;
                    ov_tel_dirty = true;
                }
            }
        }

        // Check async Dev Hub snapshot (AI Quotas + GitHub/Git Commits)
        if let Some(snap) = self.dev_hub_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.dev_hub_rx = None;
            self.state.dev_hub = snap;
            if self.state.overview_open && self.state.mode == ShellMode::Dev {
                self.redraw_overview();
            }
        }

        // Check one-shot toggle radio result
        let radio_res = self.radio_rx.as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some(r) = radio_res {
            self.radio_rx = None;
            self.state.net_status = r.net_label.clone();
            self.state.radios = r;
            tb_dirty = true;
            cc_dirty = true;
        }

        // Drain async Hotspot / Airplane Mode / Wi-Fi Scan / VPN results (0ms UI block!)
        while let Ok(res) = self.net_bg_rx.try_recv() {
            match res {
                NetBgResult::WifiAndVpn { wifis, vpns, details } => {
                    self.state.cc_wifi_networks = wifis;
                    self.state.cc_vpn_profiles = vpns;
                    self.state.cc_net_details = details;
                    self.state.cc_wifi_scanning = false;
                    cc_dirty = true;
                }
                NetBgResult::RadioAndToast { radios, toast } => {
                    self.state.net_status = radios.net_label.clone();
                    self.state.radios = radios;
                    if let Some((msg, ok)) = toast {
                        self.state.cc_status_toast = Some((msg, ok, Instant::now()));
                    }
                    tb_dirty = true;
                    cc_dirty = true;
                }
                NetBgResult::ToastOnly(msg, ok) => {
                    self.state.cc_status_toast = Some((msg, ok, Instant::now()));
                    cc_dirty = true;
                }
            }
        }

        // Check background auto-updater (Local Dev hot-update OR GitHub Releases community update!)
        if let Ok(upd) = self.update_rx.try_recv() {
            let should_hot_apply = upd.is_local_dev && self.state.settings.auto_apply_updates && !self.auto_update_triggered;
            self.state.update_available_ver = Some(upd.version.clone());
            self.state.pending_update = Some(upd.clone());
            tb_dirty = true;
            if should_hot_apply {
                self.auto_update_triggered = true;
                updater::trigger_apply_update(&upd);
            }
        }

        if tb_dirty && !self.hidden_for_fullscreen {
            self.redraw_topbar();
        }
        if cc_dirty && self.state.cc_open {
            self.redraw_cc();
        }
        if ov_tel_dirty && self.state.overview_open {
            self.redraw_overview();
        }

        // 2. Check async background File Picker completion
        let picked = self.file_pick_rx.as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some((kind, path_opt)) = picked {
            self.file_pick_rx = None;
            if let Some(path) = path_opt {
                let name = std::path::Path::new(&path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Elemento")
                    .to_string();
                let ts_id = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(1);
                match kind {
                    FilePickKind::CustomGame => {
                        self.state.custom_items.custom_games.push(CustomEntry {
                            id: format!("game_{}", ts_id),
                            name,
                            target: path,
                            subtitle: "Manual".into(),
                            category: "Game".into(),
                            cover_path: None,
                        });
                        save_custom_items(&self.state.custom_items);
                        self.state.games = system::scan_all_games(&self.state.custom_items);
                        self.state.mode = ShellMode::Gamer;
                        self.state.overview_tab_pill_x.snap(2.0);
                    }
                    FilePickKind::DevLocal => {
                        self.state.custom_items.dev_ai_items.push(CustomEntry {
                            id: format!("dev_{}", ts_id),
                            name,
                            target: path,
                            subtitle: "App personalizada".into(),
                            category: "DevAI".into(),
                            cover_path: None,
                        });
                        save_custom_items(&self.state.custom_items);
                        self.state.dev_ai_apps = system::build_dev_ai_entries(&self.state.all_apps, &self.state.custom_items);
                        self.state.mode = ShellMode::Dev;
                        self.state.overview_tab_pill_x.snap(1.0);
                    }
                    FilePickKind::CustomWallpaper => {
                        let low = path.to_lowercase();
                        let is_vid = wallpaper::is_video_ext(&low);
                        let prefix = if is_vid {
                            "video"
                        } else if low.ends_with(".html") || low.ends_with(".htm") {
                            "web"
                        } else {
                            "image"
                        };
                        let wp_id = format!("{}:{}", prefix, path);
                        let cover_path = if is_vid {
                            wallpaper::extract_video_thumbnail_isolated(&path)
                        } else {
                            None
                        };
                        if !self.state.custom_items.custom_wallpapers.iter().any(|w| w.target.eq_ignore_ascii_case(&path)) {
                            self.state.custom_items.custom_wallpapers.push(CustomEntry {
                                id: format!("wp_{}", ts_id),
                                name,
                                target: path,
                                subtitle: "Fondo personalizado".into(),
                                category: "Wallpaper".into(),
                                cover_path,
                            });
                            save_custom_items(&self.state.custom_items);
                        }
                        self.state.wallpapers = wallpaper::scan_wallpapers(&self.state.custom_items);
                        self.state.settings.wallpaper_id = wp_id.clone();
                        save_settings(&self.state.settings);
                        self.wallpaper.set_wallpaper(&mut self.gpu, &wp_id);
                        self.state.mode = ShellMode::Studio;
                        self.state.overview_tab_pill_x.snap(4.0);
                        self.wake_anim_timer();
                    }
                }
            }
            self.open_overview(false);
        }

        // 3. Overview Apple Circular Reveal + Sliding Pill + Directional Content Slide
        let mut ov_dirty = false;
        if self.state.overview_anim.is_moving() {
            let moving = self.state.overview_anim.step(dt_ms);
            if !moving && !self.state.overview_open && self.state.overview_anim.value <= 0.02 {
                unsafe { let _ = ShowWindow(self.hwnd_overview, SW_HIDE); }
                self.surf_overview.trim_hidden(&self.gpu);
                self.gpu.purge_heavy_image_cache();
                self.gpu.trim_gpu();
                win32_shell::trim_own_working_set();
            } else {
                ov_dirty = true;
            }
        }
        if self.state.overview_tab_pill_x.step(dt_ms) {
            self.redraw_topbar();
            if self.state.overview_open { ov_dirty = true; }
        }
        if self.state.tab_content_anim.is_moving() {
            self.state.tab_content_anim.step(dt_ms);
            if self.state.overview_open { ov_dirty = true; }
        }
        // Smooth Apple inertial scrolling for Studio Wallpaper Gallery!
        if self.state.overview_open && self.state.mode == ShellMode::Studio {
            let sdiff = self.state.wallpaper_scroll_target - self.state.wallpaper_scroll;
            if sdiff.abs() > 0.35 {
                let k = 1.0 - (-18.0 * dt_sec).exp();
                self.state.wallpaper_scroll += sdiff * k;
                ov_dirty = true;
            } else if sdiff != 0.0 {
                self.state.wallpaper_scroll = self.state.wallpaper_scroll_target;
                ov_dirty = true;
            }
        }
        if ov_dirty {
            self.redraw_overview();
        }

        // 4. Control Center Apple Circular Reveal
        if self.state.cc_anim.is_moving() {
            let moving = self.state.cc_anim.step(dt_ms);
            if !moving && !self.state.cc_open && self.state.cc_anim.value <= 0.02 {
                unsafe { let _ = ShowWindow(self.hwnd_cc, SW_HIDE); }
                self.surf_cc.trim_hidden(&self.gpu);
                self.gpu.trim_gpu();
            } else {
                self.redraw_cc();
            }
        }

        // 5. Power Menu, Calendar & Clipboard Popovers + Volume OSD
        if self.state.power_anim.is_moving() {
            let moving = self.state.power_anim.step(dt_ms);
            if !moving && !self.state.power_open && self.state.power_anim.value <= 0.02 {
                unsafe { let _ = ShowWindow(self.hwnd_power, SW_HIDE); }
                self.surf_power.trim_hidden(&self.gpu);
            } else {
                self.redraw_power();
            }
        }
        if self.state.calendar_anim.is_moving() {
            let moving = self.state.calendar_anim.step(dt_ms);
            if !moving && !self.state.calendar_open && self.state.calendar_anim.value <= 0.02 {
                unsafe { let _ = ShowWindow(self.hwnd_calendar, SW_HIDE); }
                self.surf_calendar.trim_hidden(&self.gpu);
            } else {
                self.redraw_calendar();
            }
        }
        if self.state.clipboard_anim.is_moving() {
            let moving = self.state.clipboard_anim.step(dt_ms);
            if !moving && !self.state.clipboard_open && self.state.clipboard_anim.value <= 0.02 {
                unsafe { let _ = ShowWindow(self.hwnd_clipboard, SW_HIDE); }
                self.surf_clipboard.trim_hidden(&self.gpu);
            } else {
                self.redraw_clipboard();
            }
        }
        if self.state.notify_panel_anim.is_moving() {
            let moving = self.state.notify_panel_anim.step(dt_ms);
            if !moving && !self.state.notify_panel_open && self.state.notify_panel_anim.value <= 0.02 {
                unsafe { let _ = ShowWindow(self.hwnd_notify_panel, SW_HIDE); }
                self.surf_notify_panel.trim_hidden(&self.gpu);
            } else {
                self.redraw_notify_panel();
            }
        }
        let mut notify_animating = false;
        if !self.state.active_banners.is_empty() {
            let now_i = Instant::now();
            let prev_len = self.state.active_banners.len();
            self.state.active_banners.retain(|b| now_i < b.expires_at);
            if self.state.active_banners.len() != prev_len {
                self.sync_notify_banner_window();
            } else if !self.hidden_for_fullscreen {
                let needs_frame = self.state.active_banners.iter().any(|b| {
                    b.created_at.elapsed().as_millis() <= 230
                        || b.expires_at.saturating_duration_since(now_i).as_millis() <= 280
                });
                if needs_frame {
                    notify_animating = true;
                    self.redraw_notify();
                }
            }
        }
        let mut wheel_dirty = self.state.mode_wheel_anim.step(dt_sec);
        for s in &mut self.state.mode_wheel_sector_springs {
            if s.step(dt_sec) {
                wheel_dirty = true;
            }
        }
        if !self.state.mode_wheel_open
            && !self.state.mode_wheel_anim.is_moving()
            && self.state.mode_wheel_anim.value <= 0.02
        {
            if unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.hwnd_mode_wheel).as_bool() } {
                unsafe { let _ = ShowWindow(self.hwnd_mode_wheel, SW_HIDE); }
                self.mode_wheel_backdrop = None;
                self.surf_mode_wheel.clear_bitmap_cache();
                self.surf_mode_wheel.trim_hidden(&self.gpu);
            }
        } else if wheel_dirty {
            self.redraw_mode_wheel();
        }
        if let Some(until) = self.state.osd_until {
            if Instant::now() >= until {
                self.state.osd_until = None;
                unsafe { let _ = ShowWindow(self.hwnd_osd, SW_HIDE); }
                self.surf_osd.trim_hidden(&self.gpu);
            }
        }

        // 6. Launchpad Apple Expanding Circle Reveal + Butter-Smooth Momentum Scrolling!
        let mut lp_dirty = false;
        if self.state.launchpad_anim.is_moving() {
            let moving = self.state.launchpad_anim.step(dt_ms);
            if !moving && !self.state.launchpad_open && self.state.launchpad_anim.value <= 0.02 {
                unsafe { let _ = ShowWindow(self.hwnd_launchpad, SW_HIDE); }
                self.surf_launchpad.trim_hidden(&self.gpu);
                self.gpu.trim_gpu();
                win32_shell::trim_own_working_set();
            } else {
                lp_dirty = true;
            }
        }
        if self.state.launchpad_open {
            let sdiff = self.state.launchpad_scroll_target - self.state.launchpad_scroll;
            if sdiff.abs() > 0.35 {
                let k = 1.0 - (-18.0 * dt_sec).exp();
                self.state.launchpad_scroll += sdiff * k;
                lp_dirty = true;
            } else if sdiff != 0.0 {
                self.state.launchpad_scroll = self.state.launchpad_scroll_target;
                lp_dirty = true;
            }
        }
        if lp_dirty {
            self.redraw_launchpad();
        }

        // 7. Interruptible Dock Springs + True SW_HIDE to Zero-Interference iPhone/Android Notch!
        let mut dock_dirty = false;
        if self.state.dock_reveal.is_moving() {
            self.state.dock_reveal.step(dt_sec);
            dock_dirty = true;
        }
        for s in &mut self.state.dock_item_scales {
            if s.is_moving() {
                s.step(dt_sec);
                dock_dirty = true;
            }
        }
        if self.state.dock_hidden && self.state.dock_reveal.value <= 0.03 {
            // Completely hide hwnd_dock so ZERO transparent pixels block clicks; show sleek Notch!
            self.hide_dock_show_notch();
        } else if dock_dirty && self.dock_hwnd_visible {
            self.redraw_dock();
        }

        // 7b. Native Bloom Dynamic Island, Adaptive Dock & Edge HUD Springs + Live Agent Bridge!
        let mut bloom_notch_animating = false;
        let mut bloom_viz_animating = false;
        let mut bloom_hud_animating = false;

        if self.state.settings.is_bloom_mode() {
            while let Ok(alert) = self.bloom_agent_rx.try_recv() {
                self.state.bloom_agents.receive(alert, now_unix_ms());
                self.state.bloom_notch_peek_until = Some(Instant::now() + std::time::Duration::from_millis(4500));
                self.sync_bloom_notch_target();
                bloom_notch_animating = true;
            }

            let (tw, th, tr) = ui_bloom_notch::target_notch_dims(&self.state);
            self.state.bloom_notch_w.set_target(tw);
            self.state.bloom_notch_h.set_target(th);
            self.state.bloom_notch_r.set_target(tr);

            let mut notch_dirty = false;
            if self.state.bloom_notch_w.step(dt_sec) { notch_dirty = true; }
            if self.state.bloom_notch_h.step(dt_sec) { notch_dirty = true; }
            if self.state.bloom_notch_r.step(dt_sec) { notch_dirty = true; }
            if self.state.bloom_notch_y.step(dt_sec) { notch_dirty = true; }

            let media_playing = ui_bloom_notch::active_media_ref(&self.state).is_playing;
            let viz_visible = (self.state.bloom_notch_open
                && self.state.bloom_notch_panel == ui_state::BloomNotchPanel::Music)
                || (!self.state.bloom_notch_open && self.state.settings.bloom_music_compact_notch);
            if media_playing
                && self.state.settings.bloom_media_visualizer
                && viz_visible
                && !self.hidden_for_fullscreen
                && !self.state.bloom_notch_hidden
            {
                self.state.music_wave_phase = (self.state.music_wave_phase + dt_sec * 4.8) % 1000.0;
                for (i, sp) in self.state.bloom_viz_bars.iter_mut().enumerate() {
                    let f1 = (self.state.music_wave_phase * (1.3 + i as f32 * 0.42) + i as f32 * 1.1).sin();
                    let f2 = (self.state.music_wave_phase * (2.6 - i as f32 * 0.25) + i as f32 * 2.3).cos();
                    let tgt = (0.52 + 0.30 * f1 + 0.18 * f2).clamp(0.18, 1.0);
                    sp.set_target(tgt);
                    if sp.step(dt_sec) {
                        bloom_viz_animating = true;
                    }
                }
            }

            if (notch_dirty || bloom_viz_animating) && !self.hidden_for_fullscreen {
                bloom_notch_animating = notch_dirty;
                self.sync_bloom_notch_bounds(true);
            }

            if self.state.bloom_dock_adaptive_t.step(dt_sec) {
                self.sync_dock_tight_bounds();
                if self.dock_hwnd_visible {
                    self.redraw_dock();
                }
            }

            // Left Volume Edge HUD slide + mixer expand + auto-hide
            if let Some(until) = self.state.bloom_vol_hud_until {
                if Instant::now() >= until && !self.mouse_in_bloom_vol && self.state.active_slider.is_none() {
                    self.state.bloom_vol_hud_open = false;
                    self.state.bloom_vol_hud_until = None;
                    self.state.bloom_vol_mixer_open = false;
                    let lw = ui_bloom_hud::HUD_BASE_W;
                    self.state.bloom_vol_hud_x.set_target(-(lw + 18.0));
                    self.state.bloom_vol_hud_w.set_target(lw);
                }
            }
            let vol_moved = self.state.bloom_vol_hud_x.step(dt_sec) | self.state.bloom_vol_hud_w.step(dt_sec);
            if vol_moved {
                bloom_hud_animating = true;
                if !self.state.bloom_vol_hud_open && self.state.bloom_vol_hud_x.value <= -(ui_bloom_hud::HUD_BASE_W + 8.0) {
                    if self.bloom_vol_hud_hwnd_visible {
                        unsafe { let _ = ShowWindow(self.hwnd_bloom_vol_hud, SW_HIDE); }
                        self.surf_bloom_vol_hud.trim_hidden(&self.gpu);
                        self.bloom_vol_hud_hwnd_visible = false;
                    }
                } else if self.bloom_vol_hud_hwnd_visible {
                    self.redraw_bloom_vol_hud();
                }
            }

            // Right Brightness Edge HUD slide + auto-hide
            if let Some(until) = self.state.bloom_bri_hud_until {
                if Instant::now() >= until && !self.mouse_in_bloom_bri && self.state.active_slider.is_none() {
                    self.state.bloom_bri_hud_open = false;
                    self.state.bloom_bri_hud_until = None;
                    self.state.bloom_bri_hud_x.set_target(ui_bloom_hud::HUD_BASE_W + 18.0);
                }
            }
            if self.state.bloom_bri_hud_x.step(dt_sec) {
                bloom_hud_animating = true;
                if !self.state.bloom_bri_hud_open && self.state.bloom_bri_hud_x.value >= ui_bloom_hud::HUD_BASE_W + 8.0 {
                    if self.bloom_bri_hud_hwnd_visible {
                        unsafe { let _ = ShowWindow(self.hwnd_bloom_bri_hud, SW_HIDE); }
                        self.surf_bloom_bri_hud.trim_hidden(&self.gpu);
                        self.bloom_bri_hud_hwnd_visible = false;
                    }
                } else if self.bloom_bri_hud_hwnd_visible {
                    self.redraw_bloom_bri_hud();
                }
            }
        }

        // 8. Animated Desktop Music Visualizer (Silky 60 FPS GPU when visible & playing; 0% CPU when paused or covered!)
        let music_enabled = self.state.settings.show_desktop_widgets
            && !self.state.settings.performance_mode
            && self.state.widgets.get(WidgetKind::Music).map(|w| w.enabled).unwrap_or(false);
        let sp_enabled = self.state.settings.show_desktop_widgets
            && !self.state.settings.performance_mode
            && self.state.widgets.get(WidgetKind::SpotifyAlbum).map(|w| w.enabled).unwrap_or(false);
        let ytm_enabled = self.state.settings.show_desktop_widgets
            && !self.state.settings.performance_mode
            && self.state.widgets.get(WidgetKind::YtmAlbum).map(|w| w.enabled).unwrap_or(false);
        let wave_playing = music_enabled && self.state.now_playing.is_playing;
        let fullscreen_overlay = self.state.launchpad_open || self.state.overview_open || self.state.mode_wheel_open;
        let mut music_animating = false;
        let cc_music_animating = self.state.cc_open
            && !self.state.settings.performance_mode
            && self.state.now_playing.is_playing;
        // Equalizer waves animate on WidgetKind::Music / Control Center (~20 FPS); SpotifyAlbum & YtmAlbum
        // cards already update their 1-second progress bars cleanly in tick_slow_1s (0 wasted GPU/CPU frames!).
        if (music_enabled || sp_enabled || ytm_enabled) && !self.desktop_covered && !self.hidden_for_fullscreen && !fullscreen_overlay {
            let target_energy = if self.state.now_playing.is_playing { 1.0 } else { 0.0 };
            let diff = target_energy - self.state.music_energy;
            if wave_playing || (music_enabled && diff.abs() > 0.015) {
                music_animating = true;
                self.state.music_energy += diff * (dt_sec * 7.5).min(1.0);
                self.state.music_wave_phase += dt_sec * 2.35;
                if self.state.music_wave_phase > 1000.0 {
                    self.state.music_wave_phase -= 1000.0;
                }
                if music_enabled && (self.state.now_playing.is_playing || diff.abs() > 0.015) {
                    self.redraw_widget(WidgetKind::Music);
                }
            }
        }

        // 9. macOS Genie Effect (36-Strip Curved Suction / Un-Suction!)
        let genie_running = self.genie.tick(&mut self.gpu);

        // 10. Integrated Wallpaper Engine (Video runs isolated in AuraWallpaper.exe -> 0 Shell overhead!)
        if !self.state.launchpad_open {
            self.wallpaper.tick(&mut self.gpu, dt_sec);
        }

        // 11. Dynamic Adaptive Frame Pacing (cuts idle CPU wakeups by >95%!)
        let ui_animating = genie_running
            || self.state.overview_anim.is_moving()
            || self.state.overview_tab_pill_x.is_moving()
            || self.state.tab_content_anim.is_moving()
            || self.state.mode_wheel_anim.is_moving()
            || self.state.mode_wheel_sector_springs.iter().any(|s| s.is_moving())
            || self.state.cc_anim.is_moving()
            || self.state.power_anim.is_moving()
            || self.state.calendar_anim.is_moving()
            || self.state.clipboard_anim.is_moving()
            || self.state.notify_panel_anim.is_moving()
            || notify_animating
            || self.state.osd_until.is_some()
            || self.state.launchpad_anim.is_moving()
            || self.state.dock_reveal.is_moving()
            || self.state.dock_item_scales.iter().any(|s| s.is_moving())
            || self.state.dock_mouse_axis.is_some()
            || bloom_notch_animating
            || bloom_hud_animating
            || self.state.bloom_dock_adaptive_t.is_moving()
            || (self.state.launchpad_open && (self.state.launchpad_scroll_target - self.state.launchpad_scroll).abs() > 0.35)
            || (self.state.overview_open && self.state.mode == ShellMode::Studio && (self.state.wallpaper_scroll_target - self.state.wallpaper_scroll).abs() > 0.35);

        let desired_ms = if genie_running {
            8 // Silky 120 FPS pacing during macOS Genie suction/un-suction!
        } else if ui_animating {
            16 // Butter-smooth 60 FPS for active UI transitions!
        } else if bloom_viz_animating {
            33 // Fluid 30 FPS Bloom 5-band spring visualizer
        } else if music_animating || cc_music_animating {
            50 // Smooth 20 FPS equalizer waves (-35% GPU/CPU cost vs 30 FPS)
        } else if !self.state.launchpad_open && self.wallpaper.needs_fast_tick() {
            64
        } else {
            500
        };
        if cc_music_animating {
            if !music_animating {
                self.state.music_wave_phase = (self.state.music_wave_phase + dt_sec * 2.35) % 1000.0;
            }
            self.redraw_cc();
        }
        if desired_ms != self.anim_interval_ms {
            self.anim_interval_ms = desired_ms;
            unsafe {
                SetTimer(self.hwnd_topbar, TIMER_ANIM, desired_ms, None);
            }
        }
    }

    fn wake_anim_timer(&mut self) {
        if self.anim_interval_ms != 16 {
            self.anim_interval_ms = 16;
            unsafe {
                SetTimer(self.hwnd_topbar, TIMER_ANIM, 16, None);
            }
        }
    }

    fn spawn_weather_refresh(&mut self) {
        let city = self.state.settings.weather_city.clone();
        let (w_tx, w_rx) = mpsc::channel();
        self.weather_rx = Some(w_rx);
        std::thread::spawn(move || {
            let _ = w_tx.send(system::fetch_weather_for_city(&city));
        });
    }

    fn tick_fast_120ms(&mut self) {
        self.fast_tick_count = self.fast_tick_count.wrapping_add(1);
        let any_overlay = self.state.overview_open
            || self.state.mode_wheel_open
            || self.state.cc_open
            || self.state.power_open
            || self.state.calendar_open
            || self.state.clipboard_open
            || self.state.notify_panel_open
            || self.state.launchpad_open
            || self.state.dock_menu.is_some();

        // Drain incoming Windows & AuraOS IPC notifications off background bridge
        let mut incoming_notes = Vec::new();
        while let Ok(inc) = self.notify_bridge.rx.try_recv() {
            incoming_notes.push(inc);
        }
        for inc in incoming_notes {
            self.push_notification(inc.app_name, inc.title, inc.body, inc.accent_kind, inc.win_id);
        }

        // Check expired notification banners even when idle at 500ms anim timer
        if !self.state.active_banners.is_empty() {
            let now_i = Instant::now();
            let prev_len = self.state.active_banners.len();
            self.state.active_banners.retain(|b| now_i < b.expires_at);
            if self.state.active_banners.len() != prev_len {
                self.sync_notify_banner_window();
            }
        }

        // ZERO-FREEZE OVERLAY VISIBILITY WATCHDOG (throttled to ~1s so idle loops don't poll 7 HWNDs 8x/sec!)
        if self.fast_tick_count % 8 == 0 {
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
                if !self.state.notify_panel_open && !self.state.notify_panel_anim.is_moving() && IsWindowVisible(self.hwnd_notify_panel).as_bool() {
                    let _ = ShowWindow(self.hwnd_notify_panel, SW_HIDE);
                    self.surf_notify_panel.trim_hidden(&self.gpu);
                }
                if self.state.active_banners.is_empty() && IsWindowVisible(self.hwnd_notify).as_bool() {
                    let _ = ShowWindow(self.hwnd_notify, SW_HIDE);
                    self.notify_visible = false;
                    self.surf_notify.trim_hidden(&self.gpu);
                }
                if !self.state.launchpad_open && !self.state.launchpad_anim.is_moving() && IsWindowVisible(self.hwnd_launchpad).as_bool() {
                    let _ = ShowWindow(self.hwnd_launchpad, SW_HIDE);
                    self.surf_launchpad.trim_hidden(&self.gpu);
                }
                if !self.state.overview_open && !self.state.overview_anim.is_moving() && IsWindowVisible(self.hwnd_overview).as_bool() {
                    let _ = ShowWindow(self.hwnd_overview, SW_HIDE);
                    self.surf_overview.trim_hidden(&self.gpu);
                }
                if !self.state.cc_open && !self.state.cc_anim.is_moving() && IsWindowVisible(self.hwnd_cc).as_bool() {
                    let _ = ShowWindow(self.hwnd_cc, SW_HIDE);
                    self.surf_cc.trim_hidden(&self.gpu);
                }
                if !self.state.power_open && !self.state.power_anim.is_moving() && IsWindowVisible(self.hwnd_power).as_bool() {
                    let _ = ShowWindow(self.hwnd_power, SW_HIDE);
                    self.surf_power.trim_hidden(&self.gpu);
                }
                if !self.state.calendar_open && !self.state.calendar_anim.is_moving() && IsWindowVisible(self.hwnd_calendar).as_bool() {
                    let _ = ShowWindow(self.hwnd_calendar, SW_HIDE);
                    self.surf_calendar.trim_hidden(&self.gpu);
                }
                if !self.state.clipboard_open && !self.state.clipboard_anim.is_moving() && IsWindowVisible(self.hwnd_clipboard).as_bool() {
                    let _ = ShowWindow(self.hwnd_clipboard, SW_HIDE);
                    self.surf_clipboard.trim_hidden(&self.gpu);
                }
                if !self.state.mode_wheel_open && !self.state.mode_wheel_anim.is_moving() && IsWindowVisible(self.hwnd_mode_wheel).as_bool() {
                    let _ = ShowWindow(self.hwnd_mode_wheel, SW_HIDE);
                    self.mode_wheel_backdrop = None;
                    self.surf_mode_wheel.clear_bitmap_cache();
                    self.surf_mode_wheel.trim_hidden(&self.gpu);
                }
                if self.state.dock_menu.is_none() && IsWindowVisible(self.hwnd_dock_menu).as_bool() {
                    let _ = ShowWindow(self.hwnd_dock_menu, SW_HIDE);
                    self.surf_dock_menu.trim_hidden(&self.gpu);
                }
            }
            if !self.hidden_for_fullscreen {
                if self.state.settings.is_bloom_mode() {
                    if self.bloom_notch_hwnd_visible {
                        win32_shell::ensure_topmost(self.hwnd_bloom_notch);
                    }
                } else {
                    win32_shell::ensure_topmost(self.hwnd_topbar);
                }
                if self.dock_hwnd_visible && !self.state.dock_hidden {
                    win32_shell::ensure_topmost(self.hwnd_dock);
                }
                if self.notch_visible {
                    win32_shell::ensure_topmost(self.hwnd_notch);
                }
            }
        }

        // Check foreground fullscreen state every fast tick (~120ms, zero EnumWindows cost!) so
        // AuraTopBar & Dock vanish immediately on video/game fullscreen.
        let is_fs = !any_overlay && win32_shell::is_fullscreen_app_active();
        hotkey_hook::set_fullscreen_bypass(is_fs);

        if is_fs && !self.hidden_for_fullscreen {
            self.hidden_for_fullscreen = true;
            self.fs_peek_notch = false;
            self.fs_peek_dock = false;
            self.fs_notch_leave_at = None;
            self.fs_dock_leave_at = None;
            self.dock_preview.hide();
            unsafe {
                let _ = ShowWindow(self.hwnd_topbar, SW_HIDE);
                let _ = ShowWindow(self.hwnd_dock, SW_HIDE);
                let _ = ShowWindow(self.hwnd_notch, SW_HIDE);
                let _ = ShowWindow(self.hwnd_bloom_notch, SW_HIDE);
                let _ = ShowWindow(self.hwnd_bloom_vol_hud, SW_HIDE);
                let _ = ShowWindow(self.hwnd_bloom_bri_hud, SW_HIDE);
                let _ = ShowWindow(self.hwnd_bloom_corner_l, SW_HIDE);
                let _ = ShowWindow(self.hwnd_bloom_corner_r, SW_HIDE);
                let _ = ShowWindow(self.hwnd_notify, SW_HIDE);
                let _ = ShowWindow(self.hwnd_notify_panel, SW_HIDE);
            }
            if self.state.settings.wallpaper_auto_pause {
                self.wallpaper.set_paused(true);
            }
            self.dock_hwnd_visible = false;
            self.notch_visible = false;
            self.bloom_notch_hwnd_visible = false;
            self.bloom_vol_hud_hwnd_visible = false;
            self.bloom_bri_hud_hwnd_visible = false;
            self.bloom_corners_visible = false;
            self.notify_visible = false;
            self.set_fast_timer_ms(160);
            return;
        } else if !is_fs && self.hidden_for_fullscreen {
            self.hidden_for_fullscreen = false;
            self.fs_peek_notch = false;
            self.fs_peek_dock = false;
            self.fs_notch_leave_at = None;
            self.fs_dock_leave_at = None;
            self.set_fast_timer_ms(120);
            if self.state.settings.is_bloom_mode() {
                self.sync_bloom_corners();
                self.sync_bloom_notch_bounds(true);
                unsafe { let _ = ShowWindow(self.hwnd_bloom_notch, SW_SHOWNOACTIVATE); }
                win32_shell::ensure_topmost(self.hwnd_bloom_notch);
                self.bloom_notch_hwnd_visible = true;
            } else {
                unsafe {
                    let _ = ShowWindow(self.hwnd_topbar, SW_SHOWNOACTIVATE);
                }
                win32_shell::ensure_topmost(self.hwnd_topbar);
            }
            if self.state.dock_hidden {
                self.hide_dock_show_notch();
            } else {
                self.show_dock_hide_notch();
            }
        }
        if self.hidden_for_fullscreen {
            let is_bloom = self.state.settings.is_bloom_mode();
            let is_left = self.dock_is_left_effective();
            let (cx, cy) = win32_shell::cursor_pos();

            // 1. Top screen edge hover -> reveal Bloom Notch (or Aura TopBar) during fullscreen
            let top_trigger = cy <= 3 && (!is_bloom || (cx - self.screen_w / 2).abs() <= 340);
            if is_bloom {
                if top_trigger && !self.fs_peek_notch {
                    self.fs_peek_notch = true;
                    self.fs_notch_leave_at = None;
                    self.state.bloom_notch_hidden = false;
                    self.state.bloom_notch_y.set_target(0.0);
                    self.sync_bloom_notch_bounds(true);
                    unsafe { let _ = ShowWindow(self.hwnd_bloom_notch, SW_SHOWNOACTIVATE); }
                    win32_shell::ensure_topmost(self.hwnd_bloom_notch);
                    self.bloom_notch_hwnd_visible = true;
                    self.wake_anim_timer();
                } else if self.fs_peek_notch {
                    let (_, _, bnw, bnh) = self.bloom_notch_geo;
                    let in_top_band = self.mouse_in_bloom_notch
                        || self.state.bloom_notch_open
                        || (cy <= (bnh + 18) && (cx - self.screen_w / 2).abs() <= (bnw / 2 + 48));
                    if in_top_band {
                        self.fs_notch_leave_at = None;
                        win32_shell::ensure_topmost(self.hwnd_bloom_notch);
                    } else {
                        let leave = self.fs_notch_leave_at.get_or_insert_with(Instant::now);
                        if leave.elapsed().as_millis() >= 380 {
                            self.state.bloom_notch_open = false;
                            unsafe { let _ = ShowWindow(self.hwnd_bloom_notch, SW_HIDE); }
                            self.bloom_notch_hwnd_visible = false;
                            self.fs_peek_notch = false;
                            self.fs_notch_leave_at = None;
                        }
                    }
                } else {
                    unsafe {
                        if IsWindowVisible(self.hwnd_bloom_notch).as_bool() {
                            let _ = ShowWindow(self.hwnd_bloom_notch, SW_HIDE);
                            self.bloom_notch_hwnd_visible = false;
                        }
                    }
                }
            } else {
                if top_trigger && !self.fs_peek_notch {
                    self.fs_peek_notch = true;
                    self.fs_notch_leave_at = None;
                    self.redraw_topbar();
                    unsafe { let _ = ShowWindow(self.hwnd_topbar, SW_SHOWNOACTIVATE); }
                    win32_shell::ensure_topmost(self.hwnd_topbar);
                } else if self.fs_peek_notch {
                    if cy <= TOPBAR_HEIGHT as i32 + 14 || any_overlay {
                        self.fs_notch_leave_at = None;
                        win32_shell::ensure_topmost(self.hwnd_topbar);
                    } else {
                        let leave = self.fs_notch_leave_at.get_or_insert_with(Instant::now);
                        if leave.elapsed().as_millis() >= 380 {
                            unsafe { let _ = ShowWindow(self.hwnd_topbar, SW_HIDE); }
                            self.fs_peek_notch = false;
                            self.fs_notch_leave_at = None;
                        }
                    }
                } else {
                    unsafe {
                        if IsWindowVisible(self.hwnd_topbar).as_bool() {
                            let _ = ShowWindow(self.hwnd_topbar, SW_HIDE);
                        }
                    }
                }
            }

            // 2. Bottom screen edge hover (or Left edge if Aura Left Dock) -> reveal Dock during fullscreen
            let dock_allowed = !is_bloom || self.state.settings.bloom_dock_enabled;
            let dock_trigger = dock_allowed && if is_left { cx <= 3 } else { cy >= self.screen_h - 3 };
            if dock_trigger && !self.fs_peek_dock {
                self.fs_peek_dock = true;
                self.fs_dock_leave_at = None;
                self.state.dock_hidden = false;
                self.state.dock_reveal.set_target(1.0);
                self.sync_dock_tight_bounds();
                self.redraw_dock();
                unsafe { let _ = ShowWindow(self.hwnd_dock, SW_SHOWNOACTIVATE); }
                win32_shell::ensure_topmost(self.hwnd_dock);
                self.dock_hwnd_visible = true;
                self.wake_anim_timer();
            } else if self.fs_peek_dock {
                let (dx, dy, dw, dh) = self.dock_geo;
                let in_dock_tight = cx >= dx && cx <= dx + dw && cy >= dy && cy <= dy + dh;
                let in_preview = self.dock_preview.contains_point(cx, cy);
                let near_edge = if is_left {
                    cx <= (dw + 18)
                } else {
                    cy >= self.screen_h - (dh + 18)
                };
                if in_dock_tight || in_preview || self.mouse_in_dock || self.state.dock_menu.is_some() || near_edge || any_overlay {
                    self.fs_dock_leave_at = None;
                    win32_shell::ensure_topmost(self.hwnd_dock);
                } else {
                    let leave = self.fs_dock_leave_at.get_or_insert_with(Instant::now);
                    if leave.elapsed().as_millis() >= 420 {
                        self.dock_preview.hide();
                        unsafe { let _ = ShowWindow(self.hwnd_dock, SW_HIDE); }
                        self.dock_hwnd_visible = false;
                        self.fs_peek_dock = false;
                        self.fs_dock_leave_at = None;
                    }
                }
            } else if self.dock_preview.visible {
                self.dock_preview.hide();
            }

            self.set_fast_timer_ms(if self.fs_peek_notch || self.fs_peek_dock { 120 } else { 160 });
            return;
        }

        // Throttle heavy Win32 taskbar suppression & maximized scans to every 360ms
        if self.fast_tick_count % 3 == 1 {
            if self.state.settings.hide_windows_taskbar {
                win32_shell::enforce_taskbar_suppressed();
            }

            let covered = !any_overlay && win32_shell::is_any_maximized_window_visible();
            self.desktop_covered = covered;
            if self.state.settings.wallpaper_auto_pause {
                self.wallpaper.set_paused(covered || is_fs);
            }
        }

        // Fast foreground sync so Smart Desktop Dock reacts instantaneously!
        let cur_fg = win32_shell::get_active_user_hwnd();
        if cur_fg != self.state.active_user_hwnd {
            self.state.active_user_hwnd = cur_fg;
            self.state.active_window_label = win32_shell::get_active_window_label();
            self.state.open_windows = win32_shell::get_open_user_windows();
            self.sync_dock_tight_bounds();
            if self.state.settings.is_bloom_mode() {
                self.redraw_bloom_notch();
                if self.bloom_notch_hwnd_visible {
                    win32_shell::ensure_topmost(self.hwnd_bloom_notch);
                }
            } else {
                self.redraw_topbar();
                win32_shell::ensure_topmost(self.hwnd_topbar);
            }
            if self.dock_hwnd_visible {
                self.redraw_dock();
                if !self.state.dock_hidden {
                    win32_shell::ensure_topmost(self.hwnd_dock);
                }
            }
            if self.notch_visible {
                win32_shell::ensure_topmost(self.hwnd_notch);
            }
        }

        // SMART DESKTOP-AWARE DOCK AUTO-HIDE (shared cleanly between Bloom Dock & Aura Dock):
        let is_bloom = self.state.settings.is_bloom_mode();
        let is_left = self.dock_is_left_effective();
        let (cx, cy) = win32_shell::cursor_pos();
        let (nx, ny, nw, nh) = ui_dock::notch_geometry(self.screen_w, self.screen_h, is_left);
        let in_notch = cx >= nx && cx <= nx + nw && cy >= ny && cy <= ny + nh;
        let (dx, dy, dw, dh) = self.dock_geo;
        let in_dock_tight = !self.state.dock_hidden
            && self.dock_hwnd_visible
            && cx >= dx
            && cx <= dx + dw
            && cy >= dy
            && cy <= dy + dh;
        let in_preview = self.dock_preview.contains_point(cx, cy);

        // Hide live preview popup if cursor left BOTH the Dock and the preview card
        if self.dock_preview.visible && !in_dock_tight && !in_preview && !self.mouse_in_dock {
            self.dock_preview.hide();
        }

        let has_visible_app = self.state.open_windows.iter().any(|w| !w.is_minimized);
        let on_desktop = !has_visible_app || (self.state.active_user_hwnd == 0 && !self.desktop_covered);

        // Bloom Notch Fixed / Smart / Peek + Left/Right Edge HUD hover triggers
        if is_bloom {
            // Adaptive full-width dock stretch when maximized
            let want_adapt = if self.state.settings.bloom_dock_adaptive
                && self.state.settings.bloom_dock_mode.eq_ignore_ascii_case("Fixed")
                && self.desktop_covered
                && !any_overlay
            {
                1.0
            } else {
                0.0
            };
            if (self.state.bloom_dock_adaptive_t.target - want_adapt).abs() > 0.01 {
                self.state.bloom_dock_adaptive_t.set_target(want_adapt);
                self.wake_anim_timer();
            }

            // Expire peek window
            if let Some(pu) = self.state.bloom_notch_peek_until {
                if Instant::now() >= pu {
                    self.state.bloom_notch_peek_until = None;
                }
            }
            let top_edge_hit = cy <= 3 && (cx - self.screen_w / 2).abs() <= 220;
            if top_edge_hit {
                if self.bloom_top_edge_since.is_none() {
                    self.bloom_top_edge_since = Some(Instant::now());
                }
            } else {
                self.bloom_top_edge_since = None;
            }
            let top_dwell_ok = self.bloom_top_edge_since
                .map(|t| t.elapsed().as_millis() >= self.state.settings.bloom_notch_edge_delay_ms as u128)
                .unwrap_or(false);
            let nmode = self.state.settings.bloom_notch_mode.trim().to_ascii_lowercase();
            let notch_want_hidden = match nmode.as_str() {
                "smart" => {
                    !on_desktop
                        && self.desktop_covered
                        && !self.state.bloom_notch_open
                        && !self.mouse_in_bloom_notch
                        && !top_dwell_ok
                        && self.state.bloom_notch_peek_until.is_none()
                        && !ui_bloom_notch::has_fresh_banner(&self.state)
                }
                "peek" => {
                    !self.state.bloom_notch_open
                        && !self.mouse_in_bloom_notch
                        && !top_dwell_ok
                        && self.state.bloom_notch_peek_until.is_none()
                        && !ui_bloom_notch::has_fresh_banner(&self.state)
                }
                _ => false,
            };
            if notch_want_hidden != self.state.bloom_notch_hidden {
                self.state.bloom_notch_hidden = notch_want_hidden;
                self.state.bloom_notch_y.set_target(if notch_want_hidden { -46.0 } else { 0.0 });
                self.wake_anim_timer();
            }

            // Left/Right edge hover HUDs
            let mid_y_band = cy >= self.screen_h / 4 && cy <= (self.screen_h * 3) / 4;
            if self.state.settings.bloom_volume_hud && self.state.settings.bloom_volume_edge_hover && !any_overlay && cx <= 2 && mid_y_band {
                self.show_bloom_vol_hud(false);
            }
            if self.state.settings.bloom_brightness_hud && self.state.settings.bloom_brightness_edge_hover && !any_overlay && cx >= self.screen_w - 3 && mid_y_band {
                self.show_bloom_bri_hud();
            }
        }

        let want_hidden = if is_bloom {
            if !self.state.settings.bloom_dock_enabled {
                true
            } else {
                let dmode = self.state.settings.bloom_dock_mode.trim().to_ascii_lowercase();
                if dmode == "fixed" || any_overlay {
                    false
                } else {
                    let bot_edge_hit = cy >= self.screen_h - 3;
                    if bot_edge_hit {
                        if self.bloom_bottom_edge_since.is_none() {
                            self.bloom_bottom_edge_since = Some(Instant::now());
                        }
                    } else {
                        self.bloom_bottom_edge_since = None;
                    }
                    let bot_dwell_ok = self.bloom_bottom_edge_since
                        .map(|t| t.elapsed().as_millis() >= self.state.settings.bloom_dock_edge_delay_ms as u128)
                        .unwrap_or(false);
                    let active_edge = in_notch || in_dock_tight || in_preview || self.mouse_in_dock || self.mouse_in_notch || bot_dwell_ok;
                    if dmode == "peek" {
                        if active_edge {
                            self.last_dock_hover_exit = Instant::now();
                            false
                        } else if !self.state.dock_hidden && self.last_dock_hover_exit.elapsed().as_millis() < 340 {
                            false
                        } else {
                            true
                        }
                    } else if on_desktop {
                        false
                    } else if active_edge {
                        self.last_dock_hover_exit = Instant::now();
                        false
                    } else if !self.state.dock_hidden && self.last_dock_hover_exit.elapsed().as_millis() < 340 {
                        false
                    } else {
                        true
                    }
                }
            }
        } else if !self.state.settings.dock_auto_hide || any_overlay || on_desktop {
            false
        } else if in_notch || in_dock_tight || in_preview || self.mouse_in_dock || self.mouse_in_notch {
            self.last_dock_hover_exit = Instant::now();
            false
        } else if !self.state.dock_hidden && self.last_dock_hover_exit.elapsed().as_millis() < 340 {
            false
        } else {
            true
        };

        if want_hidden != self.state.dock_hidden {
            self.state.dock_hidden = want_hidden;
            self.wake_anim_timer();
            if !want_hidden {
                self.show_dock_hide_notch();
                self.state.dock_reveal.set_target(1.0);
            } else {
                self.dock_preview.hide();
                self.state.dock_reveal.set_target(0.0);
            }
        } else if want_hidden && (self.dock_hwnd_visible || !self.notch_visible) && self.state.dock_reveal.value <= 0.03 {
            self.hide_dock_show_notch();
        }

        let desired_fast = if self.desktop_covered
            && !any_overlay
            && !in_dock_tight
            && !in_notch
            && !in_preview
            && !self.state.dock_reveal.is_moving()
        {
            260
        } else {
            120
        };
        self.set_fast_timer_ms(desired_fast);
    }

    fn set_fast_timer_ms(&mut self, desired_ms: u32) {
        if self.fast_interval_ms != desired_ms {
            self.fast_interval_ms = desired_ms;
            unsafe {
                let _ = SetTimer(self.hwnd_topbar, TIMER_FAST, desired_ms, None);
            }
        }
    }

    fn tick_slow_1s(&mut self) {
        let mut weather_changed = false;
        if let Some(rx) = &self.weather_rx {
            if let Ok(w) = rx.try_recv() {
                self.state.weather = w;
                self.weather_rx = None;
                weather_changed = true;
                self.redraw_widget(WidgetKind::Clock);
                self.redraw_widget(WidgetKind::Weather);
            }
        }

        self.state.cpu_pct = self.cpu.sample();
        if self.state.overview_open
            || self.state.cc_open
            || (self.state.settings.show_desktop_widgets && !self.desktop_covered)
        {
            self.state.cpu_history = self.cpu.history.clone();
        }
        let (ru, rt_gb, rp) = system::get_ram_stats();
        self.state.ram_used_gb = ru;
        self.state.ram_total_gb = rt_gb;
        self.state.ram_pct = rp;
        self.state.active_window_label = win32_shell::get_active_window_label();
        self.state.active_user_hwnd = win32_shell::get_active_user_hwnd();
        self.state.keyboard_lang = win32_shell::get_keyboard_layout_short();
        self.slow_tick_count = self.slow_tick_count.wrapping_add(1);
        // Gentle GPU cache & working-set trim only after warm-up and every ~10m (avoids 90s page-fault churn!)
        if self.slow_tick_count == 6 || self.slow_tick_count % 600 == 0 {
            self.gpu.trim_gpu();
            win32_shell::trim_own_working_set();
        }
        if self.slow_tick_count % 15 == 1 {
            self.state.battery_status = win32_shell::get_battery_status();
            self.state.uptime_label = win32_shell::get_uptime_short();
        }

        // Zero-overhead Clipboard History tracking (`GetClipboardSequenceNumber` < 0.001ms!)
        self.poll_clipboard_history();

        // Live Pomodoro Focus Timer 1s countdown
        let mut pomo_ticked = false;
        if self.state.pomodoro_active {
            if self.state.pomodoro_secs_left > 0 {
                self.state.pomodoro_secs_left -= 1;
                pomo_ticked = true;
            } else {
                self.state.pomodoro_is_break = !self.state.pomodoro_is_break;
                self.state.pomodoro_secs_left = if self.state.pomodoro_is_break { 5 * 60 } else { 25 * 60 };
                pomo_ticked = true;
                let (ptitle, pbody) = if self.state.pomodoro_is_break {
                    ("Pomodoro completado", "Hora de tomar 5 minutos de descanso.")
                } else {
                    ("Descanso terminado", "Vuelve al enfoque de 25 minutos.")
                };
                self.push_notification(
                    "Pomodoro AuraOS".into(),
                    ptitle.into(),
                    pbody.into(),
                    notifications::NotifyKind::Dev,
                    None,
                );
            }
        }
        if self.state.calendar_open {
            self.redraw_calendar();
        }
        if pomo_ticked && !self.hidden_for_fullscreen {
            if self.state.settings.is_bloom_mode() {
                self.redraw_bloom_notch();
            } else {
                self.redraw_topbar();
            }
        }
        if self.state.settings.is_bloom_mode() && self.state.bloom_agents.prune(now_unix_ms()) {
            self.sync_bloom_notch_target();
            self.sync_bloom_notch_bounds(true);
        }

        // Periodic automatic weather refresh every 15 minutes (900 ticks)
        if self.slow_tick_count > 0 && self.slow_tick_count % 900 == 0 && self.weather_rx.is_none() {
            self.spawn_weather_refresh();
        }

        let dock_changed = if self.desktop_covered
            && !self.state.overview_open
            && !self.dock_hwnd_visible
            && self.slow_tick_count % 3 != 0
        {
            false
        } else {
            let new_wins = win32_shell::get_open_user_windows();
            let ch = new_wins.len() != self.state.open_windows.len()
                || new_wins.iter().zip(self.state.open_windows.iter()).any(|(a, b)| a.hwnd != b.hwnd || a.is_active != b.is_active);
            self.state.open_windows = new_wins;
            ch
        };

        // Cached DWM styling (only touches newly created or active-changed standard Win32 windows!)
        if self.state.settings.style_windows_apps {
            window_styler::apply_aura_style_to_windows(&self.state.open_windows);
        }

        if self.state.dock_item_scales.len() < self.state.open_windows.len() + 6 {
            self.state.dock_item_scales.resize(self.state.open_windows.len() + 6, Spring::dock_hover(1.0));
        }

        let cur_min = unsafe {
            let st = windows::Win32::System::SystemInformation::GetLocalTime();
            (st.wHour as u32) * 60 + (st.wMinute as u32)
        };
        let min_changed = cur_min != self.last_clock_min;
        if min_changed {
            self.last_clock_min = cur_min;
        }

        if !self.hidden_for_fullscreen {
            let sig = TopBarSig {
                cur_min,
                active_window: self.state.active_window_label.clone(),
                cpu_pct_i: self.state.cpu_pct.round() as i32,
                ram_tenths: (self.state.ram_used_gb * 10.0).round() as i32,
                master_vol: self.state.master_vol,
                master_muted: self.state.master_muted,
                keyboard_lang: self.state.keyboard_lang.clone(),
                temp_c: self.state.weather.temp_c,
                city: self.state.weather.city.clone(),
                playing: self.state.now_playing.is_playing,
                unread_notify: self.state.notify_history.iter().filter(|n| !n.read).count(),
                notify_dnd: self.state.settings.aura_notify_dnd,
                bloom_mode: self.state.settings.is_bloom_mode(),
                bloom_agent_active: self.state.bloom_agents.active.is_some(),
                bloom_banner_cnt: self.state.active_banners.len(),
            };
            if sig != self.last_topbar_sig || weather_changed {
                self.last_topbar_sig = sig;
                if self.state.settings.is_bloom_mode() {
                    self.sync_bloom_notch_target();
                    self.sync_bloom_notch_bounds(true);
                } else {
                    self.redraw_topbar();
                }
            } else if self.state.settings.is_bloom_mode()
                && (self.state.bloom_agents.active.is_some()
                    || (self.state.bloom_notch_open
                        && self.state.bloom_notch_panel == ui_state::BloomNotchPanel::Music
                        && ui_bloom_notch::active_media_ref(&self.state).is_playing))
            {
                self.redraw_bloom_notch();
            }
            if dock_changed {
                self.sync_dock_tight_bounds();
                if self.dock_hwnd_visible {
                    self.redraw_dock();
                }
            }
        }
        if self.state.overview_open && self.state.mode == ShellMode::PC && !self.state.overview_settings_view {
            self.redraw_overview();
        }
        // Smart dirty-checked Desktop Widgets (only redraw what ACTUALLY changed -> saves massive GPU on modest PCs!)
        if self.state.settings.show_desktop_widgets && !self.desktop_covered {
            if min_changed || weather_changed {
                self.redraw_widget(WidgetKind::Clock);
            }
            if weather_changed {
                self.redraw_widget(WidgetKind::Weather);
            }
            if !self.state.settings.performance_mode || self.slow_tick_count % 2 == 0 {
                self.redraw_widget(WidgetKind::Monitor);
            }
            // Keep Music Widgets M:SS timeline ticking smoothly once/sec even in performance_mode!
            if self.state.now_playing.is_playing && self.state.now_playing.has_timeline {
                self.redraw_widget(WidgetKind::Music);
            }
            if self.state.spotify_media.is_playing && self.state.spotify_media.has_timeline {
                self.redraw_widget(WidgetKind::SpotifyAlbum);
            }
            if self.state.ytm_media.is_playing && self.state.ytm_media.has_timeline {
                self.redraw_widget(WidgetKind::YtmAlbum);
            }
            if self.state.active_user_hwnd != self.last_fg_hwnd_seen {
                self.last_fg_hwnd_seen = self.state.active_user_hwnd;
                for w in &self.widget_wins {
                    win32_shell::send_to_desktop_bottom(w.hwnd);
                }
            }
        }
    }

    fn apply_slider_drag(&mut self, px: f32, py: f32) {
        let Some(slider) = self.state.active_slider.clone() else { return };
        match slider {
            SliderDragKind::MasterVolume { x, w } => {
                let pct = (((px - x) / w.max(1.0)).clamp(0.0, 1.0) * 100.0).round() as i32;
                self.execute(Action::SetMasterVolume(pct));
            }
            SliderDragKind::Brightness { x, w } => {
                let pct = (35.0 + ((px - x) / w.max(1.0)).clamp(0.0, 1.0) * 65.0).round() as i32;
                self.execute(Action::SetBrightness(pct));
            }
            SliderDragKind::AppVolume { x, w, pids } => {
                let pct = (((px - x) / w.max(1.0)).clamp(0.0, 1.0) * 100.0).round() as i32;
                self.execute(Action::SetAppVolume(pids, pct));
            }
            SliderDragKind::GlassOpacity { x, w } => {
                let frac = ((px - x) / w.max(1.0)).clamp(0.0, 1.0);
                let val = 0.50 + frac * 0.46;
                self.execute(Action::SetGlassOpacity(val));
            }
            SliderDragKind::MediaSeek { x, w } => {
                let frac = ((px - x) / w.max(1.0)).clamp(0.0, 1.0);
                self.execute(Action::MediaSeek(frac));
            }
            SliderDragKind::MediaSeekTarget { target, x, w } => {
                let frac = ((px - x) / w.max(1.0)).clamp(0.0, 1.0);
                self.execute(Action::MediaTargetSeek(target, frac));
            }
            SliderDragKind::VerticalMasterVolume { y, h } => {
                let frac = ((y + h - py) / h.max(1.0)).clamp(0.0, 1.0);
                let pct = (frac * 100.0).round() as i32;
                self.execute(Action::SetMasterVolume(pct));
            }
            SliderDragKind::VerticalBrightness { y, h } => {
                let frac = ((y + h - py) / h.max(1.0)).clamp(0.0, 1.0);
                let pct = (35.0 + frac * 65.0).round() as i32;
                self.execute(Action::SetBrightness(pct));
            }
            SliderDragKind::VerticalAppVolume { y, h, pids } => {
                let frac = ((y + h - py) / h.max(1.0)).clamp(0.0, 1.0);
                let pct = (frac * 100.0).round() as i32;
                self.execute(Action::SetAppVolume(pids, pct));
            }
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wnd_proc_inner(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or_else(|_| DefWindowProcW(hwnd, msg, wparam, lparam))
}

unsafe fn wnd_proc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        return LRESULT(0);
    }
    if msg == WM_CLOSE {
        with_rt(|rt| rt.close_all_overlays());
        return LRESULT(0);
    }
    if msg == WM_MOUSEACTIVATE {
        let is_chrome = with_rt(|rt| {
            let kind = rt.kind_of(hwnd);
            matches!(
                kind,
                Some(WinKind::TopBar)
                    | Some(WinKind::Dock)
                    | Some(WinKind::DockNotch)
                    | Some(WinKind::BloomVolHud)
                    | Some(WinKind::BloomBriHud)
                    | Some(WinKind::BloomCorners)
                    | Some(WinKind::VolumeOsd)
                    | Some(WinKind::NotifyBanner)
                    | Some(WinKind::Widget(_))
            ) || (kind == Some(WinKind::BloomNotch) && !rt.state.bloom_notch_open)
        })
        .unwrap_or(false);
        if is_chrome {
            return LRESULT(MA_NOACTIVATE as isize);
        }
    }

    let handled = with_rt(|rt| {
        if msg == rt.wm_activate_existing && rt.wm_activate_existing != 0 {
            rt.open_overview(false);
            return true;
        }
        if msg == rt.wm_settings_changed && rt.wm_settings_changed != 0 {
            let prev_wp = rt.state.settings.wallpaper_id.clone();
            let prev_hide = rt.state.settings.hide_windows_taskbar;
            let prev_city = rt.state.settings.weather_city.clone();
            let prev_style = rt.state.settings.ui_shell_style.clone();
            let prev_scheme = rt.state.settings.theme_scheme.clone();
            let prev_dock_pos = rt.state.settings.dock_position.clone();
            let prev_bloom_dock_enabled = rt.state.settings.bloom_dock_enabled;
            let prev_bloom_corners = rt.state.settings.bloom_corners_enabled;
            let prev_bloom_notch_mode = rt.state.settings.bloom_notch_mode.clone();
            let prev_custom_wps = rt.state.custom_items.custom_wallpapers.len();
            let prev_holo = (
                rt.state.settings.holo_speed,
                rt.state.settings.holo_saturation,
                rt.state.settings.holo_filter.clone(),
            );
            rt.state.settings = load_settings();
            rt.state.custom_items = load_custom_items();
            if rt.state.settings.wallpaper_id != prev_wp || rt.state.custom_items.custom_wallpapers.len() != prev_custom_wps {
                rt.state.wallpapers = wallpaper::scan_wallpapers(&rt.state.custom_items);
            }
            rt.state.widgets = load_widgets(rt.screen_w, rt.screen_h);
            rt.wallpaper.set_performance_mode(rt.state.settings.performance_mode);
            let prev_tuning = gradient_waves::tuning();
            let prev_color = gradient_waves::custom_color_rgb();
            gradient_waves::set_tuning(rt.state.settings.waves_speed, rt.state.settings.waves_relief);
            gradient_waves::set_custom_color(&rt.state.settings.waves_custom_color);
            let holo_changed = (rt.state.settings.holo_speed - prev_holo.0).abs() > 1e-4
                || (rt.state.settings.holo_saturation - prev_holo.1).abs() > 1e-4
                || rt.state.settings.holo_filter != prev_holo.2;
            if gradient_waves::tuning() != prev_tuning || gradient_waves::custom_color_rgb() != prev_color || holo_changed {
                rt.wallpaper.mark_dirty();
            }
            hotkey_hook::set_enabled(rt.state.settings.intercept_win_hotkeys);
            if rt.state.settings.hide_windows_taskbar != prev_hide {
                win32_shell::set_taskbar_visibility(!rt.state.settings.hide_windows_taskbar);
                win32_shell::apply_full_work_area(rt.top_reserved_px(), rt.state.settings.hide_windows_taskbar);
            }
            if rt.state.settings.wallpaper_id != prev_wp {
                let next_wp = rt.state.settings.wallpaper_id.clone();
                rt.wallpaper.set_wallpaper(&mut rt.gpu, &next_wp);
            }
            if rt.state.settings.wallpaper_id != prev_wp || rt.state.settings.theme_scheme != prev_scheme {
                rt.sync_material_you_palette();
            }
            win32_shell::apply_display_gamma(rt.state.settings.brightness_pct, rt.state.settings.night_light);
            win32_shell::set_keep_awake(rt.state.settings.keep_awake);
            if rt.state.settings.weather_city != prev_city {
                rt.spawn_weather_refresh();
            }
            let style_changed = rt.state.settings.ui_shell_style != prev_style;
            let dock_enable_changed = rt.state.settings.bloom_dock_enabled != prev_bloom_dock_enabled;
            let classic_dock_moved = !rt.state.settings.is_bloom_mode() && rt.state.settings.dock_position != prev_dock_pos;
            if style_changed || dock_enable_changed || classic_dock_moved {
                rt.apply_ui_shell_style();
            } else if rt.state.settings.is_bloom_mode() {
                if rt.state.settings.bloom_notch_mode != prev_bloom_notch_mode {
                    rt.state.bloom_notch_hidden = rt.state.settings.bloom_notch_mode.eq_ignore_ascii_case("Peek");
                    rt.state.bloom_notch_y.set_target(if rt.state.bloom_notch_hidden { -46.0 } else { 0.0 });
                }
                if rt.state.settings.bloom_corners_enabled != prev_bloom_corners {
                    rt.sync_bloom_corners();
                }
                rt.sync_bloom_notch_bounds(true);
                if rt.state.settings.bloom_dock_enabled {
                    if !rt.state.settings.bloom_dock_adaptive
                        || !rt.state.settings.bloom_dock_mode.eq_ignore_ascii_case("Fixed")
                    {
                        rt.state.bloom_dock_adaptive_t.set_target(0.0);
                    }
                    rt.sync_dock_tight_bounds();
                    rt.redraw_dock();
                }
                if rt.bloom_vol_hud_hwnd_visible {
                    rt.redraw_bloom_vol_hud();
                }
                if rt.bloom_bri_hud_hwnd_visible {
                    rt.redraw_bloom_bri_hud();
                }
            } else {
                rt.sync_dock_tight_bounds();
                rt.redraw_topbar();
                rt.redraw_dock();
            }
            rt.sync_widget_windows_visibility();
            rt.redraw_all_widgets();
            if rt.state.overview_open { rt.redraw_overview(); }
            if rt.state.cc_open { rt.redraw_cc(); }
            rt.wake_anim_timer();
            return true;
        }
        if msg == rt.wm_aura_shortcut && rt.wm_aura_shortcut != 0 {
            if win32_shell::is_aura_lock_active() {
                return true;
            }
            rt.wake_anim_timer();
            match wparam.0 {
                hotkey_hook::SHORTCUT_LAUNCHPAD => rt.execute(Action::ToggleLaunchpad),
                hotkey_hook::SHORTCUT_TASKS => rt.execute(Action::LaunchAuraTasks),
                hotkey_hook::SHORTCUT_FILES => rt.execute(Action::LaunchAuraFiles(None)),
                hotkey_hook::SHORTCUT_SETTINGS => rt.execute(Action::LaunchAuraSettings(None)),
                hotkey_hook::SHORTCUT_OVERVIEW => {
                    if rt.state.overview_open {
                        rt.close_overview();
                    } else {
                        rt.open_overview_ex(false, true);
                    }
                }
                hotkey_hook::SHORTCUT_CLIPBOARD => rt.execute(Action::ToggleClipboard),
                hotkey_hook::SHORTCUT_SCREENSHOT => rt.execute(Action::LaunchAuraShot),
                _ => {}
            }
            return true;
        }
        if msg == rt.wm_dock_preview_click && rt.wm_dock_preview_click != 0 {
            let target_hwnd = lparam.0;
            rt.dock_preview.hide();
            if wparam.0 == 1 {
                window_styler::close_active_window(target_hwnd);
            } else {
                rt.execute(Action::FocusWindow(target_hwnd));
            }
            return true;
        }
        if msg == rt.wm_genie_minimize && rt.wm_genie_minimize != 0 {
            let target_hwnd = wparam.0 as isize;
            if target_hwnd != 0 {
                if !rt.state.settings.performance_mode {
                    let is_left = rt.dock_is_left_effective();
                    let (gx, gy) = ui_dock::dock_icon_screen_center(&rt.state, rt.dock_geo, is_left, target_hwnd);
                    rt.genie.start_minimize(&rt.gpu, target_hwnd, gx, gy, is_left);
                    rt.wake_anim_timer();
                } else {
                    window_styler::minimize_active_window(target_hwnd);
                }
            }
            return true;
        }

        let Some(kind) = rt.kind_of(hwnd) else { return false };

        match msg {
            WM_TIMER => {
                match wparam.0 {
                    TIMER_ANIM => rt.tick_anim(),
                    TIMER_FAST => rt.tick_fast_120ms(),
                    TIMER_SLOW => rt.tick_slow_1s(),
                    _ => {}
                }
                true
            }
            WM_HOTKEY => {
                if win32_shell::is_aura_lock_active() {
                    return true;
                }
                rt.wake_anim_timer();
                match wparam.0 as i32 {
                    HK_OVERVIEW => {
                        if rt.state.overview_open {
                            rt.close_overview();
                        } else {
                            rt.open_overview_ex(false, true);
                        }
                    }
                    HK_MODE_WHEEL => rt.execute(Action::ToggleModeWheel),
                    HK_FILES => rt.execute(Action::LaunchAuraFiles(None)),
                    HK_RESTORE => rt.execute(Action::RestoreWindowsAndExit),
                    HK_LOCK => rt.execute(Action::LaunchAuraLock),
                    HK_TASKS => rt.execute(Action::LaunchAuraTasks),
                    _ => {}
                }
                true
            }
            WM_ACTIVATE => {
                let active_state = (wparam.0 & 0xFFFF) as u32;
                if active_state == WA_INACTIVE {
                    match kind {
                        WinKind::DockMenu => rt.close_dock_menu(),
                        WinKind::BloomNotch => rt.close_bloom_notch(),
                        WinKind::ControlCenter => rt.close_cc(),
                        WinKind::PowerMenu => rt.close_power(),
                        WinKind::Calendar => rt.close_calendar(),
                        WinKind::Clipboard => rt.close_clipboard(),
                        WinKind::NotifyPanel => rt.close_notify_panel(),
                        WinKind::Launchpad => rt.close_launchpad(),
                        WinKind::ModeWheel => rt.close_mode_wheel(),
                        WinKind::Overview => {
                            if !rt.state.add_modal.open {
                                rt.close_overview();
                            }
                        }
                        _ => {}
                    }
                }
                true
            }
            0x0215 | 0x001F => {
                // WM_CAPTURECHANGED / WM_CANCELMODE: release any stuck widget drag or slider capture!
                rt.dragging_widget = None;
                rt.snapped_widget = None;
                rt.state.active_slider = None;
                rt.state.pressed_id = None;
                true
            }
            WM_MOUSEMOVE => {
                let px = (lparam.0 & 0xFFFF) as i16 as f32;
                let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;

                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);

                // Live Magnetic Desktop Widget Dragging & Grid Docking!
                if let Some((dwk, off_x, off_y)) = rt.dragging_widget {
                    let (cx, cy) = win32_shell::cursor_pos();
                    let (nx, ny, snapped) = rt.compute_magnetic_widget_pos(dwk, cx - off_x, cy - off_y);
                    let prev_snap = rt.snapped_widget;
                    rt.snapped_widget = if snapped { Some(dwk) } else { None };
                    if let Some(cfg) = rt.state.widgets.get_mut(dwk) {
                        cfg.x = nx;
                        cfg.y = ny;
                    }
                    if let Some(ww) = rt.widget_wins.iter().find(|w| w.kind == dwk) {
                        let _ = SetWindowPos(ww.hwnd, HWND_BOTTOM, nx, ny, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                    if prev_snap != rt.snapped_widget {
                        rt.redraw_widget(dwk);
                    }
                    return true;
                }

                if kind == WinKind::ModeWheel {
                    let next = ui_mode_wheel::hit_test_wheel(px, py, rt.surf_mode_wheel.width as f32, rt.surf_mode_wheel.height as f32);
                    if next != rt.state.mode_wheel_hover {
                        rt.state.mode_wheel_hover = next;
                        for (i, s) in rt.state.mode_wheel_sector_springs.iter_mut().enumerate() {
                            s.set_target(if next == Some(i) { 1.0 } else { 0.0 });
                        }
                        rt.wake_anim_timer();
                        rt.redraw_mode_wheel();
                    }
                    return true;
                }
                if kind == WinKind::DockNotch {
                    // Instant zero-latency reveal the moment cursor touches the sleek iPhone/Android muesquita!
                    rt.mouse_in_notch = true;
                    rt.last_dock_hover_exit = Instant::now();
                    rt.wake_anim_timer();
                    if rt.state.dock_hidden {
                        rt.state.dock_hidden = false;
                        rt.show_dock_hide_notch();
                        rt.state.dock_reveal.set_target(1.0);
                    }
                    return true;
                }
                if kind == WinKind::Dock {
                    rt.mouse_in_dock = true;
                    rt.last_dock_hover_exit = Instant::now();
                    let is_left = rt.dock_is_left_effective();
                    let axis = if is_left { py } else { px };
                    rt.state.dock_mouse_axis = Some(axis);
                    rt.wake_anim_timer();
                }
                if kind == WinKind::BloomNotch {
                    if !rt.mouse_in_bloom_notch {
                        rt.mouse_in_bloom_notch = true;
                        rt.state.bloom_notch_hovered = true;
                        rt.sync_bloom_notch_target();
                        rt.sync_bloom_notch_bounds(true);
                    }
                }
                if kind == WinKind::BloomVolHud {
                    rt.mouse_in_bloom_vol = true;
                    rt.state.bloom_vol_hud_until = Some(Instant::now() + std::time::Duration::from_millis(2100));
                }
                if kind == WinKind::BloomBriHud {
                    rt.mouse_in_bloom_bri = true;
                    rt.state.bloom_bri_hud_until = Some(Instant::now() + std::time::Duration::from_millis(2000));
                }
                if let WinKind::Widget(wk) = kind {
                    let mut changed = false;
                    if let Some(w) = rt.widget_wins.iter_mut().find(|w| w.kind == wk) {
                        if !w.hovered {
                            w.hovered = true;
                            changed = true;
                        }
                    }
                    if changed {
                        rt.redraw_widget(wk);
                    }
                }
                if rt.state.active_slider.is_some() {
                    rt.apply_slider_drag(px, py);
                    return true;
                }

                let new_hov_hit = rt
                    .hits_for(kind)
                    .iter()
                    .rev()
                    .find(|h| h.rect.contains(px, py))
                    .cloned();
                let new_hov = new_hov_hit.as_ref().map(|h| h.id.clone());

                // Live DWM Window Preview Popup when hovering any running app icon in AuraDock!
                if kind == WinKind::Dock {
                    if let Some(hit) = &new_hov_hit {
                        if let Some((target_hw, title)) = ui_dock::dock_preview_target_for_hit(&rt.state, &hit.id) {
                            let is_left = rt.dock_is_left_effective();
                            let (dx, dy, _dw, _dh) = rt.dock_geo;
                            let (prx, pry) = if is_left {
                                (
                                    dx + 90,
                                    dy + (hit.rect.y + hit.rect.h * 0.5) as i32 - dock_preview::PREVIEW_H / 2,
                                )
                            } else {
                                let visible_dock_top = if rt.state.settings.is_bloom_mode() {
                                    dy + (ui_bloom_dock::HEADROOM_TOP * rt.state.settings.bloom_scale.clamp(0.80, 1.30)).round() as i32
                                } else {
                                    dy
                                };
                                let ix = dx + (hit.rect.x + hit.rect.w * 0.5).round() as i32;
                                (
                                    ix - dock_preview::PREVIEW_W / 2,
                                    (visible_dock_top - dock_preview::PREVIEW_H - 12).max(8),
                                )
                            };
                            rt.dock_preview.show_for_window(target_hw, &title, prx, pry, rt.screen_w, rt.screen_h);
                        } else {
                            rt.dock_preview.hide();
                        }
                    } else {
                        rt.dock_preview.hide();
                    }
                    rt.state.hovered_id = new_hov;
                    rt.redraw_dock();
                    return true;
                }

                if new_hov != rt.state.hovered_id {
                    rt.state.hovered_id = new_hov;
                    rt.redraw(kind);
                }
                true
            }
            WM_MOUSELEAVE => {
                if kind == WinKind::ModeWheel {
                    return true;
                }
                if kind == WinKind::DockNotch {
                    rt.mouse_in_notch = false;
                    rt.redraw_notch();
                    return true;
                }
                if kind == WinKind::Dock {
                    rt.mouse_in_dock = false;
                    rt.state.dock_mouse_axis = None;
                    rt.last_dock_hover_exit = Instant::now();
                    let (cx, cy) = win32_shell::cursor_pos();
                    if !rt.dock_preview.contains_point(cx, cy) {
                        rt.dock_preview.hide();
                    }
                    rt.state.hovered_id = None;
                    rt.redraw_dock();
                    return true;
                }
                if kind == WinKind::BloomNotch {
                    rt.mouse_in_bloom_notch = false;
                    rt.state.bloom_notch_hovered = false;
                    rt.state.hovered_id = None;
                    rt.sync_bloom_notch_target();
                    rt.sync_bloom_notch_bounds(true);
                    return true;
                }
                if kind == WinKind::BloomVolHud {
                    rt.mouse_in_bloom_vol = false;
                    rt.state.hovered_id = None;
                    rt.redraw_bloom_vol_hud();
                    return true;
                }
                if kind == WinKind::BloomBriHud {
                    rt.mouse_in_bloom_bri = false;
                    rt.state.hovered_id = None;
                    rt.redraw_bloom_bri_hud();
                    return true;
                }
                if let WinKind::Widget(wk) = kind {
                    if let Some(w) = rt.widget_wins.iter_mut().find(|w| w.kind == wk) {
                        w.hovered = false;
                    }
                    rt.state.hovered_id = None;
                    rt.redraw_widget(wk);
                    return true;
                }
                if rt.state.hovered_id.is_some() {
                    rt.state.hovered_id = None;
                    rt.redraw(kind);
                }
                true
            }
            WM_LBUTTONDOWN => {
                let px = (lparam.0 & 0xFFFF) as i16 as f32;
                let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                if kind == WinKind::ModeWheel {
                    if let Some(idx) = ui_mode_wheel::hit_test_wheel(px, py, rt.surf_mode_wheel.width as f32, rt.surf_mode_wheel.height as f32) {
                        rt.execute(Action::SelectWheelMode(ui_mode_wheel::WHEEL_MODES[idx].0));
                    } else {
                        rt.close_mode_wheel();
                    }
                    return true;
                }
                let hit = rt.hits_for(kind).iter().rev().find(|h| h.rect.contains(px, py)).cloned();
                if let Some(h) = hit {
                    rt.wake_anim_timer();
                    rt.state.pressed_id = Some(h.id.clone());
                    if let Some(sl) = h.slider {
                        rt.state.active_slider = Some(sl);
                        SetCapture(hwnd);
                        rt.apply_slider_drag(px, py);
                    } else {
                        rt.redraw(kind);
                        rt.execute(h.action);
                    }
                } else if let WinKind::Widget(wk) = kind {
                    // Drag anywhere on desktop widget to reposition it smoothly!
                    let (cx, cy) = win32_shell::cursor_pos();
                    if let Some(cfg) = rt.state.widgets.get(wk) {
                        rt.dragging_widget = Some((wk, cx - cfg.x, cy - cfg.y));
                        SetCapture(hwnd);
                    }
                }
                true
            }
            WM_LBUTTONUP => {
                if let Some((dwk, _, _)) = rt.dragging_widget.take() {
                    let had_snap = rt.snapped_widget.take().is_some();
                    let _ = ReleaseCapture();
                    rt.resolve_widget_overlap_on_drop(dwk);
                    save_widgets(&rt.state.widgets);
                    if had_snap {
                        rt.redraw_widget(dwk);
                    }
                }
                if rt.state.active_slider.is_some() {
                    rt.state.active_slider = None;
                    let _ = ReleaseCapture();
                }
                if rt.state.pressed_id.is_some() {
                    rt.state.pressed_id = None;
                    rt.redraw(kind);
                }
                true
            }
            WM_RBUTTONDOWN => {
                if kind == WinKind::ModeWheel {
                    rt.close_mode_wheel();
                    return true;
                }
                let px = (lparam.0 & 0xFFFF) as i16 as f32;
                let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                let hit = rt.hits_for(kind).iter().rev().find(|h| h.rect.contains(px, py)).cloned();
                if let Some(h) = hit {
                    if let Some(ra) = h.right_action {
                        rt.execute(ra);
                    }
                }
                true
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as i16) as f32;
                let step = if delta > 0.0 { -52.0 } else { 52.0 };
                match kind {
                    WinKind::TopBar => {
                        let next = (rt.state.master_vol + if delta > 0.0 { 5 } else { -5 }).clamp(0, 100);
                        rt.execute(Action::SetMasterVolume(next));
                    }
                    WinKind::BloomNotch => {
                        let dir = if delta > 0.0 { -1i8 } else { 1i8 };
                        rt.execute(Action::BloomNotchCyclePanel(dir));
                    }
                    WinKind::Dock => {
                        rt.state.dock_scroll = (rt.state.dock_scroll + step).max(0.0);
                        rt.redraw_dock();
                    }
                    WinKind::ControlCenter => {
                        let max_s = (rt.cc_content_h - (rt.surf_cc.height as f32 - 34.0)).max(0.0);
                        rt.state.cc_scroll = (rt.state.cc_scroll + step).clamp(0.0, max_s);
                        rt.redraw_cc();
                    }
                    WinKind::NotifyPanel => {
                        let view_h = (rt.surf_notify_panel.height as f32 - 114.0).max(80.0);
                        let max_s = (rt.notify_panel_content_h - view_h).max(0.0);
                        rt.state.notify_panel_scroll = (rt.state.notify_panel_scroll + step).clamp(0.0, max_s);
                        rt.redraw_notify_panel();
                    }
                    WinKind::Launchpad => {
                        rt.wake_anim_timer();
                        let max_s = (rt.lp_content_h - (rt.surf_launchpad.height as f32 - 180.0)).max(0.0);
                        rt.state.launchpad_scroll_target = (rt.state.launchpad_scroll_target + step * 2.2).clamp(0.0, max_s);
                    }
                    WinKind::ModeWheel => {
                        let cur = rt.state.mode_wheel_hover.unwrap_or_else(|| ui_mode_wheel::mode_index(rt.state.mode));
                        let next = if delta > 0.0 { (cur + 4) % 5 } else { (cur + 1) % 5 };
                        rt.state.mode_wheel_hover = Some(next);
                        for (i, s) in rt.state.mode_wheel_sector_springs.iter_mut().enumerate() {
                            s.set_target(if i == next { 1.0 } else { 0.0 });
                        }
                        rt.wake_anim_timer();
                        rt.redraw_mode_wheel();
                    }
                    WinKind::Overview => {
                        if rt.state.mode == ShellMode::Studio {
                            rt.wake_anim_timer();
                            let rows = ((rt.state.wallpapers.len() + 2) / 3) as f32;
                            let max_s = (rows * 164.0 - 440.0).max(0.0);
                            rt.state.wallpaper_scroll_target = (rt.state.wallpaper_scroll_target + step * 1.9).clamp(0.0, max_s);
                        }
                    }
                    _ => {}
                }
                true
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                let ov_active = kind == WinKind::Overview || rt.state.overview_open;
                let lp_active = kind == WinKind::Launchpad || rt.state.launchpad_open;
                let cc_active = kind == WinKind::ControlCenter || rt.state.cc_open;
                if cc_active && rt.state.todo_input_active {
                    if vk == VK_ESCAPE.0 {
                        rt.state.todo_input_active = false;
                        rt.redraw_cc();
                    } else if vk == VK_RETURN.0 {
                        rt.execute(Action::SubmitTodoInput);
                    } else if vk == VK_BACK.0 {
                        rt.state.todo_input_text.pop();
                        rt.redraw_cc();
                    }
                    return true;
                }
                if ov_active && rt.state.gh_input_active {
                    if vk == VK_ESCAPE.0 {
                        rt.state.gh_input_active = false;
                        rt.redraw_overview();
                    } else if vk == VK_RETURN.0 {
                        rt.execute(Action::SubmitGithubUserEdit);
                    } else if vk == VK_BACK.0 {
                        rt.state.gh_input_text.pop();
                        rt.redraw_overview();
                    }
                    return true;
                }
                if vk == VK_ESCAPE.0 {
                    if rt.state.add_modal.open {
                        rt.execute(Action::CancelModal);
                    } else if ov_active && !rt.state.search_query.is_empty() {
                        rt.state.search_query.clear();
                        rt.redraw_overview();
                    } else if lp_active && !rt.state.launchpad_query.is_empty() {
                        rt.state.launchpad_query.clear();
                        rt.redraw_launchpad();
                    } else {
                        rt.close_all_overlays();
                    }
                    return true;
                }
                if kind == WinKind::ModeWheel || rt.state.mode_wheel_open {
                    let cur = rt.state.mode_wheel_hover.unwrap_or_else(|| ui_mode_wheel::mode_index(rt.state.mode));
                    let next_idx = if vk == VK_RIGHT.0 || vk == VK_DOWN.0 {
                        Some((cur + 1) % 5)
                    } else if vk == VK_LEFT.0 || vk == VK_UP.0 {
                        Some((cur + 4) % 5)
                    } else {
                        None
                    };
                    if let Some(ni) = next_idx {
                        rt.state.mode_wheel_hover = Some(ni);
                        for (i, s) in rt.state.mode_wheel_sector_springs.iter_mut().enumerate() {
                            s.set_target(if i == ni { 1.0 } else { 0.0 });
                        }
                        rt.wake_anim_timer();
                        rt.redraw_mode_wheel();
                    } else if vk == VK_RETURN.0 {
                        rt.execute(Action::SelectWheelMode(ui_mode_wheel::WHEEL_MODES[cur].0));
                    }
                    return true;
                }
                if ov_active && rt.state.add_modal.open {
                    if vk == VK_TAB.0 {
                        rt.state.add_modal.active_field = 1 - rt.state.add_modal.active_field;
                        rt.redraw_overview();
                    } else if vk == VK_RETURN.0 {
                        rt.execute(Action::SubmitAddDevWebModal);
                    } else if vk == VK_BACK.0 {
                        let target = if rt.state.add_modal.active_field == 0 {
                            &mut rt.state.add_modal.name
                        } else {
                            &mut rt.state.add_modal.url
                        };
                        target.pop();
                        rt.redraw_overview();
                    }
                    return true;
                }
                if ov_active {
                    if vk == VK_BACK.0 {
                        rt.state.search_query.pop();
                        rt.state.search_selected = 0;
                        rt.redraw_overview();
                    } else if vk == VK_DOWN.0 {
                        rt.state.search_selected = (rt.state.search_selected + 1).min(7);
                        rt.redraw_overview();
                    } else if vk == VK_UP.0 {
                        rt.state.search_selected = rt.state.search_selected.saturating_sub(1);
                        rt.redraw_overview();
                    } else if vk == VK_RETURN.0 && !rt.state.search_query.trim().is_empty() {
                        let sel_id = format!("srch_{}", rt.state.search_selected);
                        if let Some(h) = rt.hits_overview.iter().find(|x| x.id == sel_id).cloned() {
                            rt.execute(h.action);
                        }
                    }
                } else if lp_active {
                    if vk == VK_BACK.0 {
                        rt.state.launchpad_query.pop();
                        rt.state.launchpad_scroll = 0.0;
                        rt.state.launchpad_scroll_target = 0.0;
                        rt.redraw_launchpad();
                    } else if vk == VK_RETURN.0 && !rt.state.launchpad_query.trim().is_empty() {
                        if let Some(h) = rt.hits_launchpad.iter().find(|x| x.id == "lp_app_0").cloned() {
                            rt.execute(h.action);
                        }
                    }
                }
                true
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(wparam.0 as u32) {
                    if !ch.is_control() {
                        let ov_active = kind == WinKind::Overview || rt.state.overview_open;
                        let lp_active = kind == WinKind::Launchpad || rt.state.launchpad_open;
                        let cc_active = kind == WinKind::ControlCenter || rt.state.cc_open;
                        if cc_active && rt.state.todo_input_active {
                            if rt.state.todo_input_text.len() < 72 {
                                rt.state.todo_input_text.push(ch);
                                rt.redraw_cc();
                            }
                        } else if ov_active && rt.state.gh_input_active {
                            if rt.state.gh_input_text.len() < 40 && !ch.is_whitespace() {
                                rt.state.gh_input_text.push(ch);
                                rt.redraw_overview();
                            }
                        } else if ov_active && rt.state.add_modal.open {
                            if rt.state.add_modal.active_field == 0 {
                                rt.state.add_modal.name.push(ch);
                            } else {
                                rt.state.add_modal.url.push(ch);
                            }
                            rt.state.add_modal.error.clear();
                            rt.redraw_overview();
                        } else if ov_active {
                            rt.state.search_query.push(ch);
                            rt.state.search_selected = 0;
                            rt.redraw_overview();
                        } else if lp_active {
                            rt.state.launchpad_query.push(ch);
                            rt.state.launchpad_scroll = 0.0;
                            rt.state.launchpad_scroll_target = 0.0;
                            rt.redraw_launchpad();
                        }
                    }
                }
                true
            }
            _ => false,
        }
    });

    if handled == Some(true) {
        LRESULT(0)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

// ==================== VISUAL QA OFFSCREEN PNG CAPTURE (--capture <dir>) ====================

fn run_visual_capture(out_dir: &PathBuf) {
    let Ok(mut gpu) = GpuEngine::new() else { return };
    let mut state = AppState::new(1600, 900);
    state.all_apps = system::scan_all_apps(&state.custom_items);
    state.dev_ai_apps = system::build_dev_ai_entries(&state.all_apps, &state.custom_items);
    state.games = system::scan_all_games(&state.custom_items);
    state.wallpapers = wallpaper::scan_wallpapers(&state.custom_items);
    state.drives = system::get_local_drives();
    state.open_windows = win32_shell::get_open_user_windows();
    state.active_user_hwnd = 1;
    state.active_window_label = "Microsoft Edge".into();
    state.output_devices = audio::get_audio_devices(false);
    state.mic_devices = audio::get_audio_devices(true);
    state.app_sessions = audio::get_app_audio_sessions();
    state.now_playing = audio::get_now_playing();
    if !state.now_playing.active {
        state.now_playing = NowPlaying {
            title: "UNA CERVEZA".into(),
            artist: "Fuerza Regida".into(),
            album: "Pero No Te Enamores".into(),
            source_app: "Spotify".into(),
            cover_path: None,
            is_playing: true,
            active: true,
            position_sec: 84.0,
            duration_sec: 225.0,
            has_timeline: true,
            sampled_at_unix_ms: now_unix_ms(),
        };
    } else {
        state.now_playing.is_playing = true;
    }
    state.tray_apps = system::scan_background_tray_apps();
    state.dev_ports = system::scan_dev_ports();
    state.radios = radios::query_radio_states();
    state.active_keyboard_hkl = win32_shell::get_active_keyboard_hkl();
    state.keyboard_layouts = win32_shell::get_installed_keyboard_layouts();
    state.weather = system::fetch_weather_blocking();
    let (mv, mm) = audio::get_master_volume();
    state.master_vol = mv;
    state.master_muted = mm;
    let (ru, rt_gb, rp) = system::get_ram_stats();
    state.ram_used_gb = ru;
    state.ram_total_gb = rt_gb;
    state.ram_pct = rp;
    state.cpu_pct = 16.0;
    state.cpu_history = vec![14.0, 18.0, 15.0, 22.0, 27.0, 19.0, 16.0, 24.0, 21.0, 17.0, 15.0, 18.0, 14.0, 16.0, 19.0, 16.0];
    state.dock_reveal.snap(1.0);
    state.music_energy = 1.0;
    state.music_wave_phase = 2.4;

    // 1. Capture Fondos & Widgets Studio (Gradient Waves Ocean + Adaptive Ocean Material You!)
    gradient_waves::set_tuning(1.0, 1.0);
    gradient_waves::set_custom_color("");
    theme::apply_theme_scheme("Auto", (56, 189, 248));
    state.settings.wallpaper_id = "preset:waves_ocean".into();
    state.settings.waves_custom_color.clear();
    state.mode = ShellMode::Studio;
    state.overview_open = true;
    state.overview_anim.snap(1.0);
    state.tab_content_anim.snap(1.0);
    state.overview_tab_pill_x.snap(4.0);
    let _ = gpu.render_to_png(1600, 900, &out_dir.join("v31_studio.png"), |ctx| {
        let mut h1 = Vec::new();
        let mut h2 = Vec::new();
        let mut h3 = Vec::new();
        wallpaper::draw_wallpaper_frame(ctx, WallpaperKind::Preset, "waves_ocean", 1600.0, 900.0, 2.0);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, TOPBAR_HEIGHT);
        ui_overview::render_overview(ctx, &state, 1600.0, 900.0 - TOPBAR_HEIGHT, &mut h1);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, TOPBAR_HEIGHT);
        ui_dock::render_dock(ctx, &state, DOCK_THICKNESS, 900.0 - TOPBAR_HEIGHT, true, &mut h2);
        ctx.reset_transform();
        ui_topbar::render_topbar(ctx, &state, 1600.0, &mut h3);
    });

    // 1b. Capture Desktop with Gradient Waves Ocean (default AuraOS) + Adaptive Ocean Palette
    state.overview_open = false;
    let _ = gpu.render_to_png(1600, 900, &out_dir.join("v54_waves_ocean.png"), |ctx| {
        let mut h1 = Vec::new();
        let mut h2 = Vec::new();
        let mut h3 = Vec::new();
        let mut h4 = Vec::new();
        wallpaper::draw_wallpaper_frame(ctx, WallpaperKind::Preset, "waves_ocean", 1600.0, 900.0, 3.2);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 590.0, 180.0);
        ui_widgets::render_desktop_widget(ctx, &state, WidgetKind::Clock, 1, false, false, &mut h1);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 602.0, 390.0);
        ui_widgets::render_desktop_widget(ctx, &state, WidgetKind::Music, 1, true, false, &mut h2);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, TOPBAR_HEIGHT);
        ui_dock::render_dock(ctx, &state, DOCK_THICKNESS, 900.0 - TOPBAR_HEIGHT, true, &mut h3);
        ctx.reset_transform();
        ui_topbar::render_topbar(ctx, &state, 1600.0, &mut h4);
    });

    // 1c. Capture Desktop with Gradient Waves Aurora + Adaptive Emerald Palette
    theme::apply_theme_scheme("Auto", (52, 211, 153));
    state.settings.wallpaper_id = "preset:waves_aurora".into();
    let _ = gpu.render_to_png(1600, 900, &out_dir.join("v54_waves_aurora.png"), |ctx| {
        let mut h1 = Vec::new();
        let mut h2 = Vec::new();
        let mut h3 = Vec::new();
        let mut h4 = Vec::new();
        wallpaper::draw_wallpaper_frame(ctx, WallpaperKind::Preset, "waves_aurora", 1600.0, 900.0, 4.1);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 590.0, 180.0);
        ui_widgets::render_desktop_widget(ctx, &state, WidgetKind::Clock, 1, false, false, &mut h1);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 602.0, 390.0);
        ui_widgets::render_desktop_widget(ctx, &state, WidgetKind::Music, 1, true, false, &mut h2);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, TOPBAR_HEIGHT);
        ui_dock::render_dock(ctx, &state, DOCK_THICKNESS, 900.0 - TOPBAR_HEIGHT, true, &mut h3);
        ctx.reset_transform();
        ui_topbar::render_topbar(ctx, &state, 1600.0, &mut h4);
    });
    theme::apply_theme_scheme("Auto", (56, 189, 248));
    state.settings.wallpaper_id = "preset:waves_ocean".into();

    // 2. Capture Desktop with Aura Obsidian Flow Wallpaper + Animated Music Widget + Clock Widget + TopBar!
    state.overview_open = false;
    let _ = gpu.render_to_png(1600, 900, &out_dir.join("v31_desktop_widgets.png"), |ctx| {
        let mut h1 = Vec::new();
        let mut h2 = Vec::new();
        let mut h3 = Vec::new();
        let mut h4 = Vec::new();
        wallpaper::draw_wallpaper_frame(ctx, WallpaperKind::Preset, "aura_obsidian_flow", 1600.0, 900.0, 2.4);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 590.0, 180.0);
        ui_widgets::render_desktop_widget(ctx, &state, WidgetKind::Clock, 1, false, false, &mut h1);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 602.0, 390.0);
        ui_widgets::render_desktop_widget(ctx, &state, WidgetKind::Music, 1, true, false, &mut h2);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, TOPBAR_HEIGHT);
        ui_dock::render_dock(ctx, &state, DOCK_THICKNESS, 900.0 - TOPBAR_HEIGHT, true, &mut h3);
        ctx.reset_transform();
        ui_topbar::render_topbar(ctx, &state, 1600.0, &mut h4);
    });

    // 3. Capture Control Center (Android Wi-Fi / BT / Inline Keyboard + Full Dynamic Background Tray!)
    state.cc_open = true;
    state.cc_keyboard_menu_open = true;
    state.cc_anim.snap(1.0);
    let _ = gpu.render_to_png(CC_WIDTH as u32, 840, &out_dir.join("v31_control_center.png"), |ctx| {
        let mut h = Vec::new();
        ctx.fill_rrect(Rect::new(0.0, 0.0, CC_WIDTH, 840.0), 0.0, theme::CANVAS);
        ui_control_center::render_control_center(ctx, &state, 840.0, &mut h);
    });

    // 4. Capture Launchpad MID-ANIMATION (Apple Expanding Circle Reveal at t=0.45!)
    state.cc_open = false;
    state.launchpad_open = true;
    state.launchpad_anim.snap(0.45);
    let (_, dy_tight, dw_tight, dh_tight) = ui_dock::dock_tight_geometry(&state, 1600, 900, true);
    let _ = gpu.render_to_png(1600, 900, &out_dir.join("v31_launchpad_circle.png"), |ctx| {
        let mut h1 = Vec::new();
        let mut h2 = Vec::new();
        let mut h3 = Vec::new();
        wallpaper::draw_wallpaper_frame(ctx, WallpaperKind::Preset, "aura_obsidian_flow", 1600.0, 900.0, 2.0);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, dy_tight as f32);
        ui_dock::render_dock(ctx, &state, dw_tight as f32, dh_tight as f32, true, &mut h2);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, TOPBAR_HEIGHT);
        ui_launchpad::render_launchpad(ctx, &state, 1600.0, 900.0 - TOPBAR_HEIGHT, &mut h1);
        ctx.reset_transform();
        ui_topbar::render_topbar(ctx, &state, 1600.0, &mut h3);
    });

    // 5. Capture v3.2 Zero-Interference iPhone/Android Muesquita (Notch) demo!
    state.launchpad_open = false;
    let (nx_b, ny_b, nw_b, nh_b) = ui_dock::notch_geometry(1600, 900, false);
    let (nx_l, ny_l, nw_l, nh_l) = ui_dock::notch_geometry(1600, 900, true);
    let _ = gpu.render_to_png(1600, 900, &out_dir.join("v32_dock_notch.png"), |ctx| {
        let mut h_tb = Vec::new();
        wallpaper::draw_wallpaper_frame(ctx, WallpaperKind::Preset, "aura_obsidian_flow", 1600.0, 900.0, 2.0);
        // Simulate a maximized app window so the sleek bottom & left notches stand out clearly!
        ctx.fill_card(Rect::new(40.0, 56.0, 1520.0, 816.0), 14.0, theme::SURFACE, theme::VIOLET);
        ctx.draw_text_center(
            "App maximizada — 0 píxeles bloqueados · Pasa el mouse por la muesquita inferior o izquierda para desplegar el Dock",
            Rect::new(40.0, 420.0, 1520.0, 40.0),
            renderer::TextStyle::Title14Semi,
            theme::TEXT_SECONDARY,
        );
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, nx_b as f32, ny_b as f32);
        ui_dock::render_dock_notch(ctx, nw_b as f32, nh_b as f32, false, false);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, nx_l as f32, ny_l as f32);
        ui_dock::render_dock_notch(ctx, nw_l as f32, nh_l as f32, true, true);
        ctx.reset_transform();
        ui_topbar::render_topbar(ctx, &state, 1600.0, &mut h_tb);
    });

    // 6. Capture v5.0 Calendar + Pomodoro Flyout + Volume OSD!
    state.calendar_open = true;
    state.calendar_anim.snap(1.0);
    state.pomodoro_active = true;
    state.pomodoro_secs_left = 24 * 60 + 42;
    let _ = gpu.render_to_png(CAL_WIDTH as u32, CAL_HEIGHT as u32, &out_dir.join("v50_calendar_pomodoro.png"), |ctx| {
        let mut h = Vec::new();
        ctx.fill_rrect(Rect::new(0.0, 0.0, CAL_WIDTH, CAL_HEIGHT), 0.0, theme::CANVAS);
        ui_calendar::render_calendar(ctx, &state, &mut h);
    });

    // 7. Capture v5.0 AuraClip (`Win + V`) Clipboard History Manager!
    state.calendar_open = false;
    state.clipboard_open = true;
    state.clipboard_anim.snap(1.0);
    state.clipboard_items = vec![
        ClipItem { text: "https://github.com/dandifeto1111-prog/AuraOS".into(), pinned: true, chars_len: 44 },
        ClipItem { text: "cargo build --release --bins".into(), pinned: false, chars_len: 28 },
        ClipItem { text: "AuraOS v5.0 — Suite nativa PDF, Fotos, Capturas e IA".into(), pinned: false, chars_len: 52 },
    ];
    let _ = gpu.render_to_png(CLIP_WIDTH as u32, CLIP_HEIGHT as u32, &out_dir.join("v50_clipboard.png"), |ctx| {
        let mut h = Vec::new();
        ctx.fill_rrect(Rect::new(0.0, 0.0, CLIP_WIDTH, CLIP_HEIGHT), 0.0, theme::CANVAS);
        ui_clipboard::render_clipboard(ctx, &state, &mut h);
    });

    // 8. Capture v5.0 Spotlight Math Calculator (`245 * 18` -> `= 4410`)!
    state.clipboard_open = false;
    state.overview_open = true;
    state.overview_anim.snap(1.0);
    state.search_query = "245 * 18".into();
    let _ = gpu.render_to_png(1600, 900, &out_dir.join("v50_spotlight_calc.png"), |ctx| {
        let mut h1 = Vec::new();
        let mut h2 = Vec::new();
        wallpaper::draw_wallpaper_frame(ctx, WallpaperKind::Preset, "aura_obsidian_flow", 1600.0, 900.0, 2.0);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, TOPBAR_HEIGHT);
        ui_overview::render_overview(ctx, &state, 1600.0, 900.0 - TOPBAR_HEIGHT, &mut h1);
        ctx.reset_transform();
        ui_topbar::render_topbar(ctx, &state, 1600.0, &mut h2);
    });

    // 9. Capture v5.1 Dev & AI Hub (Multi-User AI Quotas + GitHub 7d Commits + Local Git Repos!)
    state.search_query.clear();
    state.mode = ShellMode::Dev;
    state.overview_tab_pill_x.snap(1.0);
    state.dev_hub = dev_hub::fetch_dev_hub_snapshot(&state.dev_hub_cfg);
    if state.dev_hub.github.daily_commits_7d.iter().all(|&c| c == 0) {
        state.dev_hub.github.daily_commits_7d = [2, 5, 3, 7, 4, 6, 9];
        state.dev_hub.github.total_recent_commits = 36;
        state.dev_hub.github.fetched_ok = true;
    }
    theme::apply_theme_scheme("Violet", (124, 92, 255));
    let _ = gpu.render_to_png(1600, 900, &out_dir.join("v51_dev_hub.png"), |ctx| {
        let mut h1 = Vec::new();
        let mut h2 = Vec::new();
        let mut h3 = Vec::new();
        wallpaper::draw_wallpaper_frame(ctx, WallpaperKind::Preset, "aura_obsidian_flow", 1600.0, 900.0, 2.0);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, TOPBAR_HEIGHT);
        ui_overview::render_overview(ctx, &state, 1600.0, 900.0 - TOPBAR_HEIGHT, &mut h1);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, TOPBAR_HEIGHT);
        ui_dock::render_dock(ctx, &state, DOCK_THICKNESS, 900.0 - TOPBAR_HEIGHT, true, &mut h2);
        ctx.reset_transform();
        ui_topbar::render_topbar(ctx, &state, 1600.0, &mut h3);
    });

    // 10. Capture v5.1 Material You Sage Forest Unified Right Sidebar (Brightness + Night Light + Wavy Music + To-Do!)
    theme::apply_theme_scheme("Sage", (162, 198, 128));
    state.overview_open = false;
    state.cc_open = true;
    state.cc_anim.snap(1.0);
    state.cc_keyboard_menu_open = false;
    state.cc_bottom_tab = 0;
    state.settings.night_light = true;
    state.settings.keep_awake = true;
    state.settings.brightness_pct = 85;
    let _ = gpu.render_to_png(CC_WIDTH as u32, 860, &out_dir.join("v51_sidebar_sage.png"), |ctx| {
        let mut h = Vec::new();
        let p = theme::pal();
        ctx.fill_rrect(Rect::new(0.0, 0.0, CC_WIDTH, 860.0), 0.0, p.canvas);
        ui_control_center::render_control_center(ctx, &state, 860.0, &mut h);
    });

    // 11. Capture v5.1 Material You Apricot Desktop (Float TopBar + Battery + Vertical Bold Clock + Wavy Music!)
    theme::apply_theme_scheme("Apricot", (244, 162, 108));
    state.cc_open = false;
    state.settings.bar_style = "Float".into();
    state.settings.clock_widget_style = "Vertical".into();
    state.battery_status = Some((88, true));
    let _ = gpu.render_to_png(1600, 900, &out_dir.join("v51_desktop_vertical_float.png"), |ctx| {
        let mut h1 = Vec::new();
        let mut h2 = Vec::new();
        let mut h3 = Vec::new();
        let mut h4 = Vec::new();
        wallpaper::draw_wallpaper_frame(ctx, WallpaperKind::Preset, "aura_obsidian_flow", 1600.0, 900.0, 2.4);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 590.0, 170.0);
        ui_widgets::render_desktop_widget(ctx, &state, WidgetKind::Clock, 1, false, false, &mut h1);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 602.0, 392.0);
        ui_widgets::render_desktop_widget(ctx, &state, WidgetKind::Music, 1, true, false, &mut h2);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, TOPBAR_HEIGHT);
        ui_dock::render_dock(ctx, &state, DOCK_THICKNESS, 900.0 - TOPBAR_HEIGHT, true, &mut h3);
        ctx.reset_transform();
        ui_topbar::render_topbar(ctx, &state, 1600.0, &mut h4);
    });

    // 12. Capture v5.1 Cookie Scalloped Clock + Sage Forest Material You!
    theme::apply_theme_scheme("Sage", (162, 198, 128));
    state.settings.bar_style = "Hug".into();
    state.settings.clock_widget_style = "Cookie".into();
    let _ = gpu.render_to_png(1600, 900, &out_dir.join("v51_desktop_cookie_sage.png"), |ctx| {
        let mut h1 = Vec::new();
        let mut h2 = Vec::new();
        let mut h3 = Vec::new();
        let mut h4 = Vec::new();
        wallpaper::draw_wallpaper_frame(ctx, WallpaperKind::Preset, "aura_obsidian_flow", 1600.0, 900.0, 2.4);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 590.0, 170.0);
        ui_widgets::render_desktop_widget(ctx, &state, WidgetKind::Clock, 1, false, false, &mut h1);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 602.0, 392.0);
        ui_widgets::render_desktop_widget(ctx, &state, WidgetKind::Music, 1, false, false, &mut h2);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, TOPBAR_HEIGHT);
        ui_dock::render_dock(ctx, &state, DOCK_THICKNESS, 900.0 - TOPBAR_HEIGHT, true, &mut h3);
        ctx.reset_transform();
        ui_topbar::render_topbar(ctx, &state, 1600.0, &mut h4);
    });

    // 13. Capture v5.3 Aura Studio Creative Suite Hub (AuraBeats DAW + AuraPhotos + Video Slot!)
    theme::apply_theme_scheme("Violet", (124, 92, 255));
    state.overview_open = true;
    state.overview_anim.snap(1.0);
    state.search_query.clear();
    state.mode = ShellMode::Creative;
    state.overview_tab_pill_x.snap(3.0);
    state.aurabeats_installed = true;
    state.aurabeats_plugin_count = state.aurabeats_plugin_count.max(28);
    state.artcraft_installed = true;
    let _ = gpu.render_to_png(1600, 900, &out_dir.join("v53_aura_studio.png"), |ctx| {
        let mut h1 = Vec::new();
        let mut h2 = Vec::new();
        let mut h3 = Vec::new();
        wallpaper::draw_wallpaper_frame(ctx, WallpaperKind::Preset, "aura_obsidian_flow", 1600.0, 900.0, 2.0);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, TOPBAR_HEIGHT);
        ui_overview::render_overview(ctx, &state, 1600.0, 900.0 - TOPBAR_HEIGHT, &mut h1);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, TOPBAR_HEIGHT);
        ui_dock::render_dock(ctx, &state, DOCK_THICKNESS, 900.0 - TOPBAR_HEIGHT, true, &mut h2);
        ctx.reset_transform();
        ui_topbar::render_topbar(ctx, &state, 1600.0, &mut h3);
    });

    // 14. Capture v6.0 Notification Center Flyout (both mid-animation circle mask & full settled state!)
    let now_i = Instant::now();
    state.notify_history = vec![
        notifications::AuraNotification {
            id: 1,
            win_id: None,
            app_name: "AuraTube".into(),
            title: "Multimedia lista".into(),
            body: "AuraTube y reproductores nativos listos en segundo plano.".into(),
            time_label: "19:15".into(),
            accent_kind: notifications::NotifyKind::Media,
            created_at: now_i,
            expires_at: now_i + std::time::Duration::from_secs(5),
            read: false,
        },
        notifications::AuraNotification {
            id: 2,
            win_id: None,
            app_name: "Sistema".into(),
            title: "Actualización AuraOS v6.1.0".into(),
            body: "Centro de notificaciones y proxy multimedia verificados.".into(),
            time_label: "19:12".into(),
            accent_kind: notifications::NotifyKind::System,
            created_at: now_i,
            expires_at: now_i + std::time::Duration::from_secs(5),
            read: true,
        },
        notifications::AuraNotification {
            id: 3,
            win_id: None,
            app_name: "GitHub / Dev".into(),
            title: "Build release completado".into(),
            body: "Todos los binarios de AuraOS Suite pasaron sin errores.".into(),
            time_label: "19:05".into(),
            accent_kind: notifications::NotifyKind::Dev,
            created_at: now_i,
            expires_at: now_i + std::time::Duration::from_secs(5),
            read: true,
        },
        notifications::AuraNotification {
            id: 4,
            win_id: None,
            app_name: "WhatsApp".into(),
            title: "Mensaje de prueba".into(),
            body: "Verificación de ajuste completo de tarjetas y bordes sin recortes.".into(),
            time_label: "18:59".into(),
            accent_kind: notifications::NotifyKind::Message,
            created_at: now_i,
            expires_at: now_i + std::time::Duration::from_secs(5),
            read: true,
        },
    ];
    state.notify_panel_open = true;
    state.notify_panel_scroll = 0.0;
    state.notify_panel_anim.snap(0.55);
    let _ = gpu.render_to_png(NOTIFY_PANEL_W as u32, NOTIFY_PANEL_H as u32, &out_dir.join("v60_notify_panel_mid_anim.png"), |ctx| {
        let mut h = Vec::new();
        let p = theme::pal();
        ctx.fill_rrect(Rect::new(0.0, 0.0, NOTIFY_PANEL_W, NOTIFY_PANEL_H), 0.0, p.canvas);
        ui_notifications::render_notify_panel(ctx, &state, NOTIFY_PANEL_H, &mut h);
    });
    state.notify_panel_anim.snap(1.0);
    let _ = gpu.render_to_png(NOTIFY_PANEL_W as u32, NOTIFY_PANEL_H as u32, &out_dir.join("v60_notify_panel.png"), |ctx| {
        let mut h = Vec::new();
        let p = theme::pal();
        ctx.fill_rrect(Rect::new(0.0, 0.0, NOTIFY_PANEL_W, NOTIFY_PANEL_H), 0.0, p.canvas);
        ui_notifications::render_notify_panel(ctx, &state, NOTIFY_PANEL_H, &mut h);
    });

    // 15. Capture v6.1 Native Bloom Integration (Notch Collapsed + 4 Expanded Panels + Dock + Edge HUDs!)
    state.notify_panel_open = false;
    state.settings.ui_shell_style = "Bloom".into();
    state.settings.bloom_theme_mode = "Adaptive".into();
    state.settings.bloom_edge_shine = true;
    state.settings.bloom_corners_enabled = true;
    state.settings.bloom_dock_extras = "Right".into();
    state.settings.bloom_dock_task_view = true;
    state.bloom_agents.push_demo_alert();
    theme::apply_theme_scheme("Auto", (56, 189, 248));
    state.dock_reveal.snap(1.0);

    // 15a. Full Bloom Desktop: Collapsed Music Notch + Bloom Dock (with Extras) + Volume Mixer HUD + Brightness HUD + Corners
    state.bloom_agents.clear();
    state.bloom_notch_open = false;
    let (cw, ch, cr) = ui_bloom_notch::target_notch_dims(&state);
    state.bloom_notch_w.snap(cw);
    state.bloom_notch_h.snap(ch);
    state.bloom_notch_r.snap(cr);
    state.bloom_notch_y.snap(0.0);
    state.bloom_viz_bars[0].snap(0.62);
    state.bloom_viz_bars[1].snap(0.90);
    state.bloom_viz_bars[2].snap(0.48);
    state.bloom_viz_bars[3].snap(0.84);
    state.bloom_viz_bars[4].snap(0.55);
    state.bloom_vol_hud_open = true;
    state.bloom_vol_mixer_open = true;
    state.bloom_vol_hud_x.snap(0.0);
    state.bloom_vol_hud_w.snap(ui_bloom_hud::vol_hud_target_logical_w(&state));
    state.bloom_bri_hud_open = true;
    state.bloom_bri_hud_x.snap(0.0);
    let (bnx, _, bnw, bnh) = ui_bloom_notch::notch_window_rect(&state, 1600);
    let (bdx, bdy, bdw, bdh) = ui_bloom_dock::bloom_dock_geometry(&state, 1600, 900, 0.0);
    let (_, bvy, bvw, bvh) = ui_bloom_hud::vol_hud_window_rect(&state, 900);
    let (bbx, bby, bbw, bbh) = ui_bloom_hud::bri_hud_window_rect(&state, 1600, 900);
    let _ = gpu.render_to_png(1600, 900, &out_dir.join("bloom_desktop_dock_huds.png"), |ctx| {
        let mut h = Vec::new();
        wallpaper::draw_wallpaper_frame(ctx, WallpaperKind::Preset, "waves_ocean", 1600.0, 900.0, 3.2);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 590.0, 175.0);
        ui_widgets::render_desktop_widget(ctx, &state, WidgetKind::Clock, 1, false, false, &mut h);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 602.0, 385.0);
        ui_widgets::render_desktop_widget(ctx, &state, WidgetKind::Music, 1, false, false, &mut h);
        ui_bloom_dock::render_bloom_dock_at(ctx, &state, bdw as f32, bdh as f32, 0.0, bdx as f32, bdy as f32, &mut h);
        ui_bloom_notch::render_bloom_notch_at(ctx, &state, bnw as f32, bnh as f32, bnx as f32, 0.0, &mut h);
        ui_bloom_hud::render_bloom_vol_hud_at(ctx, &state, bvw as f32, bvh as f32, 0.0, bvy as f32, &mut h);
        ui_bloom_hud::render_bloom_bri_hud_at(ctx, &state, bbw as f32, bbh as f32, bbx as f32, bby as f32, &mut h);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, 0.0, 0.0);
        ui_bloom_hud::render_bloom_corner(ctx, ui_bloom_hud::CORNER_SIZE as f32, false);
        ctx.set_transform_scale_origin(1.0, 0.0, 0.0, (1600 - ui_bloom_hud::CORNER_SIZE) as f32, 0.0);
        ui_bloom_hud::render_bloom_corner(ctx, ui_bloom_hud::CORNER_SIZE as f32, true);
        ctx.reset_transform();
    });

    // 15b. Capture Expanded Bloom Dynamic Island Panels (Music, CommandCenter, Calendar, Devices, AuraHub)
    state.bloom_agents.push_demo_alert();
    for (fname, panel) in [
        ("bloom_notch_music.png", ui_state::BloomNotchPanel::Music),
        ("bloom_notch_cc.png", ui_state::BloomNotchPanel::CommandCenter),
        ("bloom_notch_calendar.png", ui_state::BloomNotchPanel::Calendar),
        ("bloom_notch_devices.png", ui_state::BloomNotchPanel::Devices),
        ("bloom_notch_aura.png", ui_state::BloomNotchPanel::AuraHub),
    ] {
        state.bloom_notch_open = true;
        state.bloom_notch_panel = panel;
        let (pw, ph, pr) = ui_bloom_notch::target_notch_dims(&state);
        state.bloom_notch_w.snap(pw);
        state.bloom_notch_h.snap(ph);
        state.bloom_notch_r.snap(pr);
        let (_, _, nw, nh) = ui_bloom_notch::notch_window_rect(&state, 1600);
        let _ = gpu.render_to_png(nw as u32, nh as u32, &out_dir.join(fname), |ctx| {
            let mut h = Vec::new();
            ctx.fill_rrect(Rect::new(0.0, 0.0, nw as f32, nh as f32), 0.0, theme::rgba(14, 24, 42, 1.0));
            ui_bloom_notch::render_bloom_notch(ctx, &state, nw as f32, nh as f32, &mut h);
        });
    }
}
