#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)]

mod agent_bridge;
mod apk_engine;
mod audio;
mod aura_share;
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
mod quickshare;
mod radios;
mod reactbits_shaders;
mod renderer;
mod shell_actions;
mod shell_autohide;
mod shell_timers;
mod shell_windows;
mod system;
mod telemetry_worker;
mod theme;
mod ui_app_switcher;
mod ui_aurashare;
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
mod ui_radio_popover;
mod ui_state;
mod ui_topbar;
mod ui_widgets;
mod updater;
mod wallpaper;
mod win32_shell;
mod win_events;
mod window_anims;
mod window_styler;
mod zip_util;

use models::*;
use radios::RadioStates;
use renderer::{GpuEngine, Rect, WindowSurface};
use telemetry_worker::TelemetryWorker;
use updater::UpdateInfo;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;
use ui_aurashare::{SHARE_HEIGHT, SHARE_WIDTH};
use ui_calendar::{CAL_HEIGHT, CAL_WIDTH};
use ui_clipboard::{ClipItem, CLIP_HEIGHT, CLIP_WIDTH, OSD_HEIGHT, OSD_WIDTH};
use ui_control_center::{CC_MAX_H, CC_WIDTH};
use ui_dock::DOCK_THICKNESS;
use ui_notifications::{NOTIFY_BANNER_W, NOTIFY_PANEL_H, NOTIFY_PANEL_W};
use ui_power_menu::{POWER_MENU_H, POWER_MENU_W};
use ui_radio_popover::{RADIO_POPOVER_MIN_H, RADIO_POPOVER_W};
use ui_state::{Action, AppState, HitRegion};
use ui_topbar::TOPBAR_HEIGHT;
use ui_widgets::widget_window_dims;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, RegisterHotKey, ReleaseCapture, SetCapture, TrackMouseEvent, UnregisterHotKey,
    MOD_ALT, MOD_CONTROL, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_DELETE, VK_DOWN, VK_ESCAPE,
    VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer,
    LoadCursorW, RegisterClassW, RegisterWindowMessageW, SetTimer, SetWindowPos,
    TranslateMessage, HWND_BOTTOM, IDC_ARROW, MA_NOACTIVATE, MSG,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, WA_INACTIVE, WM_ACTIVATE, WM_CHAR,
    WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_TIMER, WM_WINDOWPOSCHANGING,
    WINDOWPOS, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub(crate) const TIMER_ANIM: usize = 1;
pub(crate) const TIMER_FAST: usize = 2;
pub(crate) const TIMER_SLOW: usize = 3;

const HK_OVERVIEW: i32 = 1001;
const HK_FILES: i32 = 1002;
const HK_RESTORE: i32 = 1003;
const HK_LOCK: i32 = 1004;
const HK_TASKS: i32 = 1005;
const HK_MODE_WHEEL: i32 = 1006;

const NOTIFY_FOR_THIS_SESSION: u32 = 0;
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_UNLOCK: usize = 0x8;
const WM_POWERBROADCAST: u32 = 0x0218;
const PBT_APMRESUMESUSPEND: usize = 0x7;
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;
const PBT_APMPOWERSTATUSCHANGE: usize = 0xA;

#[link(name = "wtsapi32")]
extern "system" {
    fn WTSRegisterSessionNotification(hwnd: HWND, dwflags: u32) -> BOOL;
    fn WTSUnRegisterSessionNotification(hwnd: HWND) -> BOOL;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WinKind {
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
    RadioPopover,
    Calendar,
    Clipboard,
    AuraShare,
    VolumeOsd,
    NotifyBanner,
    NotifyPanel,
    Launchpad,
    Overview,
    ModeWheel,
    AppSwitcher,
    Widget(WidgetKind),
}

pub(crate) enum NetBgResult {
    WifiAndVpn {
        wifis: Vec<radios::WifiNetwork>,
        vpns: Vec<radios::VpnProfile>,
        details: radios::NetworkDetails,
    },
    BluetoothDevices(Vec<radios::BluetoothDeviceInfoItem>),
    RadioAndToast {
        radios: RadioStates,
        toast: Option<(String, bool)>,
    },
    ToastOnly(String, bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FilePickKind {
    DevLocal,
    CustomGame,
    CustomWallpaper,
    AuraShareSend,
    AuraShareDraft,
    CustomDockApp,
}

pub(crate) struct DesktopWidgetWin {
    pub(crate) kind: WidgetKind,
    pub(crate) hwnd: HWND,
    pub(crate) surf: WindowSurface,
    pub(crate) hits: Vec<HitRegion>,
    pub(crate) hovered: bool,
}

pub(crate) struct StartupCatalog {
    pub(crate) all_apps: Vec<AppEntry>,
    pub(crate) dev_ai_apps: Vec<AppEntry>,
    pub(crate) games: Vec<GameEntry>,
    pub(crate) wallpapers: Vec<WallpaperItem>,
    pub(crate) drives: Vec<DriveInfo>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct TopBarSig {
    pub(crate) cur_min: u32,
    pub(crate) active_window: String,
    pub(crate) cpu_pct_i: i32,
    pub(crate) ram_tenths: i32,
    pub(crate) master_vol: i32,
    pub(crate) master_muted: bool,
    pub(crate) keyboard_lang: String,
    pub(crate) temp_c: i32,
    pub(crate) city: String,
    pub(crate) playing: bool,
    pub(crate) unread_notify: usize,
    pub(crate) notify_dnd: bool,
    pub(crate) bloom_mode: bool,
    pub(crate) bloom_agent_active: bool,
    pub(crate) bloom_banner_cnt: usize,
    pub(crate) battery_status: Option<(u8, bool)>,
}

pub(crate) struct ShellRuntime {
    pub(crate) gpu: GpuEngine,
    pub(crate) state: AppState,
    pub(crate) cpu: system::CpuTracker,
    pub(crate) boost: system::GameBoost,
    pub(crate) wallpaper: wallpaper::WallpaperEngine,
    pub(crate) dock_preview: dock_preview::DockPreviewPopup,
    pub(crate) genie: genie::GenieAnimator,
    pub(crate) window_anims: window_anims::WindowAnimEngine,
    pub(crate) win_events: win_events::WinEventWatcher,
    pub(crate) top_autohide: shell_autohide::TopBarAutoHide,
    pub(crate) topbar_hwnd_visible: bool,
    pub(crate) topbar_geo: (i32, i32, i32, i32),
    pub(crate) last_auto_lock_at: Option<Instant>,
    pub(crate) boot_guard_until: Option<Instant>,
    pub(crate) startup_rx: Option<Receiver<StartupCatalog>>,
    pub(crate) weather_rx: Option<Receiver<WeatherInfo>>,
    pub(crate) radio_rx: Option<Receiver<RadioStates>>,
    pub(crate) net_bg_tx: mpsc::Sender<NetBgResult>,
    pub(crate) net_bg_rx: Receiver<NetBgResult>,
    pub(crate) dev_hub_rx: Option<Receiver<dev_hub::DevHubSnapshot>>,
    pub(crate) file_pick_rx: Option<Receiver<(FilePickKind, Option<String>)>>,
    pub(crate) share_send_target_peer: Option<String>,
    pub(crate) aura_share: aura_share::AuraShareService,

    pub(crate) hwnd_topbar: HWND,
    pub(crate) hwnd_dock: HWND,
    pub(crate) hwnd_notch: HWND,
    pub(crate) hwnd_bloom_notch: HWND,
    pub(crate) hwnd_bloom_vol_hud: HWND,
    pub(crate) hwnd_bloom_bri_hud: HWND,
    pub(crate) hwnd_bloom_corner_l: HWND,
    pub(crate) hwnd_bloom_corner_r: HWND,
    pub(crate) hwnd_dock_menu: HWND,
    pub(crate) hwnd_cc: HWND,
    pub(crate) hwnd_power: HWND,
    pub(crate) hwnd_radio_popover: HWND,
    pub(crate) hwnd_calendar: HWND,
    pub(crate) hwnd_clipboard: HWND,
    pub(crate) hwnd_share: HWND,
    pub(crate) hwnd_osd: HWND,
    pub(crate) hwnd_notify: HWND,
    pub(crate) hwnd_notify_panel: HWND,
    pub(crate) hwnd_launchpad: HWND,
    pub(crate) hwnd_overview: HWND,
    pub(crate) hwnd_mode_wheel: HWND,
    pub(crate) hwnd_switcher: HWND,

    pub(crate) surf_topbar: WindowSurface,
    pub(crate) surf_dock: WindowSurface,
    pub(crate) surf_notch: WindowSurface,
    pub(crate) surf_bloom_notch: WindowSurface,
    pub(crate) surf_bloom_vol_hud: WindowSurface,
    pub(crate) surf_bloom_bri_hud: WindowSurface,
    pub(crate) surf_bloom_corner_l: WindowSurface,
    pub(crate) surf_bloom_corner_r: WindowSurface,
    pub(crate) surf_dock_menu: WindowSurface,
    pub(crate) surf_cc: WindowSurface,
    pub(crate) surf_power: WindowSurface,
    pub(crate) surf_radio_popover: WindowSurface,
    pub(crate) surf_calendar: WindowSurface,
    pub(crate) surf_clipboard: WindowSurface,
    pub(crate) surf_share: WindowSurface,
    pub(crate) surf_osd: WindowSurface,
    pub(crate) surf_notify: WindowSurface,
    pub(crate) surf_notify_panel: WindowSurface,
    pub(crate) surf_launchpad: WindowSurface,
    pub(crate) surf_overview: WindowSurface,
    pub(crate) surf_mode_wheel: WindowSurface,
    pub(crate) surf_switcher: WindowSurface,

    pub(crate) mode_wheel_backdrop: Option<(u64, renderer::DecodedAsset)>,
    pub(crate) mode_wheel_bg_gen: u64,

    pub(crate) widget_wins: Vec<DesktopWidgetWin>,
    pub(crate) dragging_widget: Option<(WidgetKind, i32, i32)>,
    pub(crate) dragging_share: Option<(i32, i32)>,
    pub(crate) snapped_widget: Option<WidgetKind>,

    pub(crate) hits_topbar: Vec<HitRegion>,
    pub(crate) hits_dock: Vec<HitRegion>,
    pub(crate) hits_bloom_notch: Vec<HitRegion>,
    pub(crate) hits_bloom_vol_hud: Vec<HitRegion>,
    pub(crate) hits_bloom_bri_hud: Vec<HitRegion>,
    pub(crate) hits_dock_menu: Vec<HitRegion>,
    pub(crate) hits_cc: Vec<HitRegion>,
    pub(crate) hits_power: Vec<HitRegion>,
    pub(crate) hits_radio_popover: Vec<HitRegion>,
    pub(crate) hits_calendar: Vec<HitRegion>,
    pub(crate) hits_clipboard: Vec<HitRegion>,
    pub(crate) hits_share: Vec<HitRegion>,
    pub(crate) hits_notify: Vec<HitRegion>,
    pub(crate) hits_notify_panel: Vec<HitRegion>,
    pub(crate) hits_launchpad: Vec<HitRegion>,
    pub(crate) hits_overview: Vec<HitRegion>,
    pub(crate) hits_switcher: Vec<HitRegion>,

    pub(crate) cc_content_h: f32,
    pub(crate) radio_popover_content_h: f32,
    pub(crate) lp_content_h: f32,
    pub(crate) notify_panel_content_h: f32,
    pub(crate) screen_w: i32,
    pub(crate) screen_h: i32,
    pub(crate) hidden_for_fullscreen: bool,
    pub(crate) desktop_covered: bool,
    pub(crate) last_frame: Instant,
    pub(crate) wm_activate_existing: u32,
    pub(crate) wm_settings_changed: u32,
    pub(crate) wm_aura_shortcut: u32,
    pub(crate) wm_dock_preview_click: u32,
    pub(crate) wm_genie_minimize: u32,
    pub(crate) wm_win_event: u32,
    pub(crate) wm_share_request: u32,
    pub(crate) last_dock_hover_exit: Instant,
    pub(crate) mouse_in_dock: bool,
    pub(crate) mouse_in_notch: bool,
    pub(crate) dock_hwnd_visible: bool,
    pub(crate) notch_visible: bool,
    pub(crate) dock_geo: (i32, i32, i32, i32),
    pub(crate) slow_tick_count: u32,
    pub(crate) fast_tick_count: u32,
    pub(crate) anim_interval_ms: u32,
    pub(crate) fast_interval_ms: u32,
    pub(crate) music_anim_accum: f32,
    pub(crate) last_clock_min: u32,
    pub(crate) last_clock_widget_min: u32,
    pub(crate) last_fg_hwnd_seen: isize,
    pub(crate) last_topbar_sig: TopBarSig,
    pub(crate) telemetry: TelemetryWorker,
    pub(crate) notify_bridge: notifications::NotificationBridge,
    pub(crate) notify_visible: bool,
    pub(crate) notify_h: i32,
    pub(crate) update_rx: Receiver<UpdateInfo>,
    pub(crate) auto_update_triggered: bool,
    pub(crate) bloom_agent_rx: Receiver<bloom_agents::AgentAlert>,
    pub(crate) bloom_notch_geo: (i32, i32, i32, i32),
    pub(crate) bloom_notch_hwnd_visible: bool,
    pub(crate) mouse_in_bloom_notch: bool,
    pub(crate) bloom_vol_hud_hwnd_visible: bool,
    pub(crate) mouse_in_bloom_vol: bool,
    pub(crate) bloom_bri_hud_hwnd_visible: bool,
    pub(crate) mouse_in_bloom_bri: bool,
    pub(crate) bloom_corners_visible: bool,
    pub(crate) bloom_bottom_edge_since: Option<Instant>,
    pub(crate) fs_exit_misses: u8,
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

    let mut share_cli_invoked = false;
    if let Some(pos) = args.iter().position(|a| a.eq_ignore_ascii_case("--share")) {
        share_cli_invoked = true;
        let paths: Vec<PathBuf> = args[pos + 1..]
            .iter()
            .filter(|a| !a.starts_with("--"))
            .map(PathBuf::from)
            .collect();
        if !paths.is_empty() {
            let _ = aura_share::enqueue_share_request(&paths, None, "Explorer");
        }
    } else if let Some(pos) = args.iter().position(|a| a.eq_ignore_ascii_case("--share-text")) {
        share_cli_invoked = true;
        let txt = args[pos + 1..].join(" ");
        if !txt.trim().is_empty() {
            let _ = aura_share::enqueue_share_request(&[], Some(&txt), "AuraShareCLI");
        }
    }

    if share_cli_invoked {
        let top_w = win32_shell::to_wide("AuraTopBar");
        let existing = unsafe {
            windows::Win32::UI::WindowsAndMessaging::FindWindowW(None, PCWSTR(top_w.as_ptr()))
        };
        if let Ok(hw) = existing {
            if !hw.is_invalid() {
                return;
            }
        }
    }

    let is_boot = args.iter().any(|a| a.eq_ignore_ascii_case("--boot"));

    if !win32_shell::acquire_single_instance_mutex("AuraShell_SingleInstance_Mutex_v3") {
        return;
    }

    if let Err(e) = run_shell(is_boot) {
        win32_shell::restore_windows_safely();
        let _ = std::fs::write(app_data_dir().join("AuraShell_v3.log"), format!("Error: {:?}", e));
    }
    win32_shell::restore_windows_safely();
}

fn run_shell(is_boot: bool) -> windows::core::Result<()> {
    // INSTANT TAKEOVER (<120ms first paint!): elevate boot scheduling priority briefly and
    // hide classic Windows taskbar immediately at logon BEFORE initializing D2D/GPU or scanning files.
    if is_boot {
        unsafe {
            let _ = windows::Win32::System::Threading::SetPriorityClass(
                windows::Win32::System::Threading::GetCurrentProcess(),
                windows::Win32::System::Threading::ABOVE_NORMAL_PRIORITY_CLASS,
            );
        }
    }
    let early_settings = load_settings();
    if early_settings.hide_windows_taskbar {
        win32_shell::set_taskbar_visibility(false);
    }
    if is_boot && (early_settings.lock_on_startup || early_settings.replace_windows_lock_screen) {
        shell_windows::launch_aura_lock_with_boot(true);
    }

    let mut gpu = GpuEngine::new()?;
    let (sw, sh) = win32_shell::screen_size();
    let mut state = AppState::new(sw, sh);

    if state.settings.hide_windows_taskbar {
        win32_shell::set_taskbar_visibility(false);
    }
    if !is_boot && state.settings.lock_on_startup {
        shell_windows::launch_aura_lock_with_boot(false);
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
    let hwnd_radio_popover = create_layered_window(&cls_name, "AuraRadioPopover", sw - RADIO_POPOVER_W as i32 - 14, top_h + 6, RADIO_POPOVER_W as i32, RADIO_POPOVER_MIN_H as i32, true, false)?;
    let cal_x = (sw - CAL_WIDTH as i32) / 2;
    let hwnd_calendar = create_layered_window(&cls_name, "AuraCalendar", cal_x, top_h + 6, CAL_WIDTH as i32, CAL_HEIGHT as i32, true, false)?;
    let clip_x = (sw - CLIP_WIDTH as i32) / 2;
    let clip_y = ((sh - CLIP_HEIGHT as i32) / 2).max(top_h + 16);
    let hwnd_clipboard = create_layered_window(&cls_name, "AuraClipboard", clip_x, clip_y, CLIP_WIDTH as i32, CLIP_HEIGHT as i32, true, false)?;
    let sh_x = ((sw - SHARE_WIDTH as i32) / 2).max(16);
    let sh_y = ((sh - SHARE_HEIGHT as i32) / 2).max(top_h + 16);
    let hwnd_share = create_layered_window(&cls_name, "AuraShare", sh_x, sh_y, SHARE_WIDTH as i32, SHARE_HEIGHT as i32, false, false)?;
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
    let hwnd_switcher = create_layered_window(&cls_name, "AuraAppSwitcher", 0, 0, 320, ui_app_switcher::SWITCHER_H as i32, true, false)?;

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
    if state.settings.is_bloom_mode() || state.settings.topbar_auto_hide {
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
        let _ = WTSRegisterSessionNotification(hwnd_topbar, NOTIFY_FOR_THIS_SESSION);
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
    let surf_radio_popover = WindowSurface::new(&gpu, hwnd_radio_popover, 2, 2)?;
    let surf_calendar = WindowSurface::new(&gpu, hwnd_calendar, 2, 2)?;
    let surf_clipboard = WindowSurface::new(&gpu, hwnd_clipboard, 2, 2)?;
    let surf_share = WindowSurface::new(&gpu, hwnd_share, 2, 2)?;
    let surf_osd = WindowSurface::new(&gpu, hwnd_osd, 2, 2)?;
    let surf_notify = WindowSurface::new(&gpu, hwnd_notify, 2, 2)?;
    let surf_notify_panel = WindowSurface::new(&gpu, hwnd_notify_panel, 2, 2)?;
    let surf_launchpad = WindowSurface::new(&gpu, hwnd_launchpad, 2, 2)?;
    let surf_overview = WindowSurface::new(&gpu, hwnd_overview, 2, 2)?;
    let surf_mode_wheel = WindowSurface::new(&gpu, hwnd_mode_wheel, 2, 2)?;
    let surf_switcher = WindowSurface::new(&gpu, hwnd_switcher, 2, 2)?;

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
    let wm_win_event = unsafe {
        let m = win32_shell::to_wide("WM_AURAOS_WIN_EVENT");
        RegisterWindowMessageW(PCWSTR(m.as_ptr()))
    };
    let wm_share_request = unsafe {
        let m = win32_shell::to_wide(aura_share::WM_AURAOS_SHARE_REQUEST_NAME);
        RegisterWindowMessageW(PCWSTR(m.as_ptr()))
    };

    // Install lightweight WH_KEYBOARD_LL shortcut bridge (solo Win -> Launchpad, Ctrl+Shift+Esc -> AuraTasks, Win+E/I/S, Win+L -> AuraLock!)
    hotkey_hook::install(hwnd_topbar, wm_shortcut, state.settings.intercept_win_hotkeys);
    hotkey_hook::set_replace_win_lock(state.settings.replace_windows_lock_screen);
    hotkey_hook::set_record_hotkeys(&state.settings.rec_start_hotkey, &state.settings.rec_pause_hotkey);

    let dock_preview = dock_preview::DockPreviewPopup::new(hwnd_topbar, wm_preview_click);
    let genie = genie::GenieAnimator::new(&gpu, sw, sh);
    let window_anims = window_anims::WindowAnimEngine::new(&gpu, sw, sh);
    let mut win_events = win_events::WinEventWatcher::new();
    win_events.set_notify_target(hwnd_topbar.0 as isize, wm_win_event);
    win_events.set_animations_enabled(!state.settings.performance_mode);
    for hw in [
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
        hwnd_radio_popover,
        hwnd_calendar,
        hwnd_clipboard,
        hwnd_share,
        hwnd_osd,
        hwnd_notify,
        hwnd_notify_panel,
        hwnd_launchpad,
        hwnd_overview,
        hwnd_mode_wheel,
        hwnd_switcher,
    ] {
        win_events.register_ignored_hwnd(hw.0 as isize);
    }
    for w in &widget_wins {
        win_events.register_ignored_hwnd(w.hwnd.0 as isize);
    }
    win_events.register_ignored_hwnd(genie.overlay_hwnd());
    win_events.register_ignored_hwnd(window_anims.overlay_hwnd());
    let top_autohide = shell_autohide::TopBarAutoHide::new(shell_windows::build_top_autohide_config(&state.settings));

    let upd_settings = state.settings.clone();
    let suppress_init = state.settings.aura_notifications && state.settings.aura_suppress_win_toasts;
    notifications::apply_windows_toast_sound_suppression(suppress_init);
    let notify_bridge = notifications::NotificationBridge::spawn(suppress_init);
    let bloom_agent_rx = bloom_agents::spawn_agent_bridge();
    let aura_share = aura_share::AuraShareService::spawn(aura_share::ShareServiceConfig::from_shell_settings(&upd_settings));
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(dir) = exe_path.parent().map(|d| d.to_path_buf()) {
            std::thread::spawn(move || {
                aura_share::register_windows_context_menu(&dir);
            });
        }
    }
    let (net_bg_tx, net_bg_rx) = mpsc::channel();
    let net_boot_tx = net_bg_tx.clone();
    std::thread::spawn(move || {
        let cur_ssid = radios::query_radio_states().wifi_ssid;
        let wifis = radios::scan_wifi_networks_ex(&cur_ssid, false);
        let vpns = radios::list_vpn_profiles();
        let details = radios::query_network_details();
        let _ = net_boot_tx.send(NetBgResult::WifiAndVpn { wifis, vpns, details });
        let bt = radios::scan_bluetooth_devices(false);
        let _ = net_boot_tx.send(NetBgResult::BluetoothDevices(bt));
    });
    let mut rt = ShellRuntime {
        gpu,
        state,
        cpu: system::CpuTracker::new(),
        boost: system::GameBoost::new(),
        wallpaper: wp_engine,
        dock_preview,
        genie,
        window_anims,
        win_events,
        top_autohide,
        topbar_hwnd_visible: false,
        topbar_geo: (0, 0, 0, 0),
        last_auto_lock_at: if is_boot && (early_settings.lock_on_startup || early_settings.replace_windows_lock_screen) {
            Some(Instant::now())
        } else {
            None
        },
        boot_guard_until: is_boot.then(|| Instant::now() + std::time::Duration::from_secs(6)),
        startup_rx: Some(cat_rx),
        weather_rx: Some(w_rx),
        radio_rx: Some(r_rx),
        net_bg_tx,
        net_bg_rx,
        dev_hub_rx: Some(dh_rx),
        file_pick_rx: None,
        share_send_target_peer: None,
        aura_share,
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
        hwnd_radio_popover,
        hwnd_calendar,
        hwnd_clipboard,
        hwnd_share,
        hwnd_osd,
        hwnd_notify,
        hwnd_notify_panel,
        hwnd_launchpad,
        hwnd_overview,
        hwnd_mode_wheel,
        hwnd_switcher,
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
        surf_radio_popover,
        surf_calendar,
        surf_clipboard,
        surf_share,
        surf_osd,
        surf_notify,
        surf_notify_panel,
        surf_launchpad,
        surf_overview,
        surf_mode_wheel,
        surf_switcher,
        mode_wheel_backdrop: None,
        mode_wheel_bg_gen: 0,
        widget_wins,
        dragging_widget: None,
        dragging_share: None,
        snapped_widget: None,
        hits_topbar: Vec::new(),
        hits_dock: Vec::new(),
        hits_bloom_notch: Vec::new(),
        hits_bloom_vol_hud: Vec::new(),
        hits_bloom_bri_hud: Vec::new(),
        hits_dock_menu: Vec::new(),
        hits_cc: Vec::new(),
        hits_power: Vec::new(),
        hits_radio_popover: Vec::new(),
        hits_calendar: Vec::new(),
        hits_clipboard: Vec::new(),
        hits_share: Vec::new(),
        hits_notify: Vec::new(),
        hits_notify_panel: Vec::new(),
        hits_launchpad: Vec::new(),
        hits_overview: Vec::new(),
        hits_switcher: Vec::new(),
        cc_content_h: 600.0,
        radio_popover_content_h: 0.0,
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
        wm_win_event,
        wm_share_request,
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
        last_clock_widget_min: u32::MAX,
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
        bloom_bottom_edge_since: None,
        fs_exit_misses: 0,
    };

    // Initial render & show active shell mode (Bloom Dynamic Island + Dock OR Classic Aura TopBar + Dock)
    rt.apply_ui_shell_style();
    rt.sync_widget_windows_visibility();
    rt.redraw_all_widgets();
    rt.drain_share_ipc_queue();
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
        let _ = WTSUnRegisterSessionNotification(hwnd_topbar);
    }

    hotkey_hook::uninstall();
    with_rt(|rt| {
        rt.dock_preview.shutdown();
        rt.genie.shutdown();
        rt.window_anims.shutdown();
        rt.win_events.shutdown();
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
    if msg == WM_WINDOWPOSCHANGING && lparam.0 != 0 {
        let is_widget = with_rt(|rt| matches!(rt.kind_of(hwnd), Some(WinKind::Widget(_)))).unwrap_or(false);
        if is_widget {
            let wp = &mut *(lparam.0 as *mut WINDOWPOS);
            if wp.hwndInsertAfter == HWND_BOTTOM {
                wp.flags |= SWP_NOZORDER;
            }
            return LRESULT(0);
        }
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
            let prev_topbar_auto_hide = rt.state.settings.topbar_auto_hide;
            let prev_top_trigger_px = rt.state.settings.top_edge_trigger_px;
            let prev_top_delay_ms = rt.state.settings.bloom_notch_edge_delay_ms;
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
            rt.win_events.set_animations_enabled(!rt.state.settings.performance_mode && !rt.hidden_for_fullscreen);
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
            hotkey_hook::set_replace_win_lock(rt.state.settings.replace_windows_lock_screen);
            hotkey_hook::set_record_hotkeys(&rt.state.settings.rec_start_hotkey, &rt.state.settings.rec_pause_hotkey);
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
            let topbar_hide_changed = rt.state.settings.topbar_auto_hide != prev_topbar_auto_hide;
            let top_cfg_changed = topbar_hide_changed
                || rt.state.settings.bloom_notch_mode != prev_bloom_notch_mode
                || rt.state.settings.top_edge_trigger_px != prev_top_trigger_px
                || rt.state.settings.bloom_notch_edge_delay_ms != prev_top_delay_ms;
            if top_cfg_changed {
                rt.top_autohide.set_config(shell_windows::build_top_autohide_config(&rt.state.settings));
            }
            if style_changed || dock_enable_changed || classic_dock_moved || (!rt.state.settings.is_bloom_mode() && topbar_hide_changed) {
                rt.apply_ui_shell_style();
            } else if rt.state.settings.is_bloom_mode() {
                if rt.state.settings.bloom_notch_mode != prev_bloom_notch_mode {
                    rt.sync_top_surface_after_policy_change();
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
            rt.aura_share.update_config(aura_share::ShareServiceConfig::from_shell_settings(&rt.state.settings));
            rt.state.aura_share_snap = rt.aura_share.snapshot();
            rt.wake_anim_timer();
            return true;
        }
        if msg == rt.wm_aura_shortcut && rt.wm_aura_shortcut != 0 {
            if win32_shell::is_aura_lock_active() {
                return true;
            }
            rt.wake_anim_timer();
            match wparam.0 {
                hotkey_hook::SHORTCUT_LAUNCHPAD => {
                    if rt.state.launchpad_open {
                        rt.close_launchpad();
                    } else {
                        rt.open_launchpad();
                    }
                }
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
                hotkey_hook::SHORTCUT_RECORD => rt.execute(Action::LaunchAuraRecorder),
                hotkey_hook::SHORTCUT_RECORD_DIRECT => rt.execute(Action::ToggleDirectRecord),
                hotkey_hook::SHORTCUT_RECORD_PAUSE => rt.execute(Action::TogglePauseRecord),
                hotkey_hook::SHORTCUT_LOCK => rt.execute(Action::LaunchAuraLock),
                hotkey_hook::SHORTCUT_APP_SWITCHER => rt.execute(Action::AppSwitcherStep(1)),
                hotkey_hook::SHORTCUT_APP_SWITCHER_PREV => rt.execute(Action::AppSwitcherStep(-1)),
                _ => {}
            }
            return true;
        }
        if msg == rt.wm_dock_preview_click && rt.wm_dock_preview_click != 0 {
            let target_hwnd = lparam.0;
            rt.dock_preview.hide();
            if wparam.0 == 1 {
                rt.close_window_with_anim(target_hwnd);
            } else {
                rt.focus_window_from_preview(target_hwnd);
            }
            return true;
        }
        if msg == rt.wm_genie_minimize && rt.wm_genie_minimize != 0 {
            let target_hwnd = wparam.0 as isize;
            if target_hwnd != 0 {
                rt.start_genie_minimize_for(target_hwnd);
            }
            return true;
        }
        if msg == rt.wm_win_event && rt.wm_win_event != 0 {
            rt.process_win_events();
            return true;
        }
        if msg == rt.wm_share_request && rt.wm_share_request != 0 {
            rt.drain_share_ipc_queue();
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
            WM_WTSSESSION_CHANGE => {
                if hwnd == rt.hwnd_topbar
                    && wparam.0 == WTS_SESSION_UNLOCK
                    && rt.state.settings.replace_windows_lock_screen
                {
                    let allow = rt
                        .last_auto_lock_at
                        .map(|t| t.elapsed().as_secs() >= 3)
                        .unwrap_or(true);
                    if allow {
                        rt.last_auto_lock_at = Some(Instant::now());
                        shell_windows::launch_aura_lock_with_boot(false);
                    }
                }
                true
            }
            WM_POWERBROADCAST => {
                if hwnd == rt.hwnd_topbar {
                    if wparam.0 == PBT_APMPOWERSTATUSCHANGE
                        || wparam.0 == PBT_APMRESUMESUSPEND
                        || wparam.0 == PBT_APMRESUMEAUTOMATIC
                    {
                        rt.state.battery_status = win32_shell::get_battery_status();
                        if !rt.hidden_for_fullscreen {
                            if rt.state.settings.is_bloom_mode() {
                                rt.sync_bloom_notch_target();
                                rt.sync_bloom_notch_bounds(true);
                            } else {
                                rt.redraw_topbar();
                            }
                            if rt.state.cc_open {
                                rt.redraw_cc();
                            }
                            if rt.state.settings.show_desktop_widgets && !rt.desktop_covered {
                                rt.redraw_widget(WidgetKind::Monitor);
                            }
                        }
                    }
                    if (wparam.0 == PBT_APMRESUMESUSPEND || wparam.0 == PBT_APMRESUMEAUTOMATIC)
                        && rt.state.settings.replace_windows_lock_screen
                    {
                        let allow = rt
                            .last_auto_lock_at
                            .map(|t| t.elapsed().as_secs() >= 3)
                            .unwrap_or(true);
                        if allow {
                            rt.last_auto_lock_at = Some(Instant::now());
                            shell_windows::launch_aura_lock_with_boot(false);
                        }
                    }
                }
                true
            }
            WM_DISPLAYCHANGE => {
                if hwnd == rt.hwnd_topbar {
                    let (sw, sh) = win32_shell::screen_size();
                    if sw >= 320 && sh >= 200 {
                        rt.screen_w = sw;
                        rt.screen_h = sh;
                        rt.wallpaper.on_display_change(&mut rt.gpu, sw, sh);
                        rt.apply_ui_shell_style();
                        rt.sync_widget_windows_visibility();
                        rt.redraw_all_widgets();
                    }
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
                        WinKind::RadioPopover => rt.close_radio_popover(),
                        WinKind::Calendar => rt.close_calendar(),
                        WinKind::Clipboard => rt.close_clipboard(),
                        WinKind::NotifyPanel => rt.close_notify_panel(),
                        WinKind::Launchpad => rt.close_launchpad(),
                        WinKind::ModeWheel => rt.close_mode_wheel(),
                        WinKind::AppSwitcher => rt.close_app_switcher(),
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
                rt.dragging_share = None;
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
                        win32_shell::position_desktop_widget(ww.hwnd, Some((nx, ny)), None, true);
                    }
                    if prev_snap != rt.snapped_widget {
                        rt.redraw_widget(dwk);
                    }
                    return true;
                }

                if let Some((off_x, off_y)) = rt.dragging_share {
                    let (cx, cy) = win32_shell::cursor_pos();
                    let sw = SHARE_WIDTH as i32;
                    let sh = SHARE_HEIGHT as i32;
                    let nx = (cx - off_x).clamp(8, (rt.screen_w - sw - 8).max(8));
                    let ny = (cy - off_y).clamp(8, (rt.screen_h - sh - 8).max(8));
                    rt.state.share_win_x = nx;
                    rt.state.share_win_y = ny;
                    let _ = SetWindowPos(
                        rt.hwnd_share,
                        windows::Win32::UI::WindowsAndMessaging::HWND_TOP,
                        nx,
                        ny,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE,
                    );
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
                    if rt.hidden_for_fullscreen {
                        return true;
                    }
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
                    rt.sync_dock_item_spring_targets();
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
                if rt.dragging_share.take().is_some() {
                    let _ = ReleaseCapture();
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

                if kind == WinKind::AppSwitcher {
                    if let Some(hit) = &new_hov_hit {
                        if let Some(idx_s) = hit.id.strip_prefix("sw_card_").or_else(|| hit.id.strip_prefix("sw_close_")) {
                            if let Ok(idx) = idx_s.parse::<usize>() {
                                if idx < rt.state.switcher_items.len() && rt.state.switcher_selected != idx {
                                    rt.state.switcher_selected = idx;
                                    rt.state.switcher_pill_x.set_target(idx as f32 * ui_app_switcher::card_slot_step());
                                    rt.wake_anim_timer();
                                }
                            }
                        }
                    }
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
                    rt.sync_dock_item_spring_targets();
                    rt.last_dock_hover_exit = Instant::now();
                    let (cx, cy) = win32_shell::cursor_pos();
                    if !rt.dock_preview.contains_point(cx, cy) {
                        rt.dock_preview.hide();
                    }
                    rt.state.hovered_id = None;
                    rt.wake_anim_timer();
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
                    // Anchor above desktop layer before starting capture drag (keeps widget visible while dragging).
                    win32_shell::send_to_desktop_bottom(hwnd);
                    let (cx, cy) = win32_shell::cursor_pos();
                    if let Some(cfg) = rt.state.widgets.get(wk) {
                        rt.dragging_widget = Some((wk, cx - cfg.x, cy - cfg.y));
                        SetCapture(hwnd);
                    }
                } else if kind == WinKind::AuraShare {
                    let (cx, cy) = win32_shell::cursor_pos();
                    rt.dragging_share = Some((cx - rt.state.share_win_x, cy - rt.state.share_win_y));
                    SetCapture(hwnd);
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
                if rt.dragging_share.take().is_some() {
                    let _ = ReleaseCapture();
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
                    WinKind::RadioPopover => {
                        let view_h = (rt.surf_radio_popover.height as f32 - 152.0).max(60.0);
                        let max_s = (rt.radio_popover_content_h - view_h).max(0.0);
                        rt.state.radio_popover_scroll = (rt.state.radio_popover_scroll + step).clamp(0.0, max_s);
                        rt.redraw_radio_popover();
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
                    if kind == WinKind::AuraShare {
                        rt.close_share_window();
                        return true;
                    }
                    if kind == WinKind::RadioPopover {
                        rt.close_radio_popover();
                        return true;
                    }
                    if rt.state.add_modal.open {
                        rt.execute(Action::CancelModal);
                    } else if ov_active && !rt.state.search_query.is_empty() {
                        rt.state.search_query.clear();
                        rt.redraw_overview();
                    } else if lp_active
                        && (!rt.state.launchpad_query.is_empty()
                            || rt.state.launchpad_category != LaunchpadCategory::All
                            || rt.state.launchpad_letter.is_some())
                    {
                        rt.execute(Action::ResetLaunchpadFilters);
                    } else {
                        rt.close_all_overlays();
                    }
                    return true;
                }
                if kind == WinKind::AppSwitcher || rt.state.switcher_open {
                    if vk == VK_TAB.0 {
                        let shift = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
                        rt.execute(Action::AppSwitcherStep(if shift { -1 } else { 1 }));
                    } else if vk == VK_RIGHT.0 || vk == VK_DOWN.0 {
                        rt.execute(Action::AppSwitcherStep(1));
                    } else if vk == VK_LEFT.0 || vk == VK_UP.0 {
                        rt.execute(Action::AppSwitcherStep(-1));
                    } else if vk == VK_RETURN.0 || vk == VK_SPACE.0 {
                        rt.execute(Action::AppSwitcherCommit);
                    } else if vk == VK_DELETE.0 {
                        if let Some(win) = rt.state.switcher_items.get(rt.state.switcher_selected).cloned() {
                            rt.execute(Action::CloseWindowGraceful(win.hwnd));
                            rt.state.switcher_items.retain(|w| w.hwnd != win.hwnd);
                            if rt.state.switcher_items.is_empty() {
                                rt.close_app_switcher();
                            } else {
                                rt.state.switcher_selected = rt.state.switcher_selected.min(rt.state.switcher_items.len() - 1);
                                rt.state.switcher_pill_x.set_target(rt.state.switcher_selected as f32 * ui_app_switcher::card_slot_step());
                                rt.redraw_app_switcher();
                            }
                        }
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

    // 16. Capture v6.4 Dedicated AirDrop + Quick Share Window!
    state.bloom_notch_open = false;
    state.share_win_open = true;
    state.share_win_anim.snap(1.0);
    state.share_radar_phase = 0.35;
    state.share_draft = Some(ui_state::ShareOutgoingDraft {
        paths: vec![PathBuf::from("C:\\Fotos\\AuraShot_clip.mp4")],
        text: None,
        label: "AuraShot_clip.mp4".into(),
        source_app: "AuraFiles".into(),
        created_at: Instant::now(),
    });
    state.aura_share_snap = aura_share::ShareSnapshot {
        enabled: true,
        running: true,
        quickshare_active: true,
        ble_advertising: true,
        ls_port: 53317,
        qs_port: 54912,
        alias: "DANDEPC".into(),
        save_dir: PathBuf::from("C:\\Users\\Danilo\\Downloads\\AuraShare"),
        auto_accept: false,
        status_line: "Visible para todos".into(),
        peers: vec![
            aura_share::SharePeer {
                id: "qs:pixel".into(),
                alias: "Pixel de Danilo".into(),
                device_model: "Android".into(),
                ip: "192.168.1.45".into(),
                port: 44123,
                protocol: aura_share::ShareProtocol::QuickShare,
                fingerprint: String::new(),
                is_https: false,
                last_seen_ms: 0,
                ls_device: None,
                qs_fullname: None,
            },
            aura_share::SharePeer {
                id: "ls:galaxy".into(),
                alias: "Galaxy Tab S9".into(),
                device_model: "Tablet".into(),
                ip: "192.168.1.62".into(),
                port: 53317,
                protocol: aura_share::ShareProtocol::LocalSend,
                fingerprint: String::new(),
                is_https: true,
                last_seen_ms: 0,
                ls_device: None,
                qs_fullname: None,
            },
        ],
        pending: Vec::new(),
        progress: Some(aura_share::ShareProgress {
            label: "Enviando a Pixel de Danilo".into(),
            bytes_done: 14_800_000,
            total_bytes: 20_000_000,
            is_sending: true,
        }),
        history: vec![aura_share::ShareHistoryItem {
            name: "captura_fortnite.mp4".into(),
            path: None,
            size: 42_500_000,
            peer_name: "Pixel de Danilo".into(),
            incoming: true,
            protocol: aura_share::ShareProtocol::QuickShare,
        }],
    };
    state.share_active_peer_id = Some("qs:pixel".into());
    let _ = gpu.render_to_png(SHARE_WIDTH as u32, SHARE_HEIGHT as u32, &out_dir.join("v64_aurashare_window.png"), |ctx| {
        let mut h = Vec::new();
        ctx.fill_rrect(Rect::new(0.0, 0.0, SHARE_WIDTH, SHARE_HEIGHT), 0.0, theme::rgba(10, 12, 20, 1.0));
        ui_aurashare::render_aurashare(ctx, &state, &mut h);
    });
}
