//! Action dispatch, slider dragging, Material You palette sync, and async UI actions.

use crate::models::*;
use crate::motion::CubicBezier;
use crate::telemetry_worker::TelemetryCmd;
use crate::ui_state::{Action, AppState, SliderDragKind};
use crate::{
    audio, dev_hub, gradient_waves, holo_mosaic, hotkey_hook, notifications, radios,
    reactbits_shaders, system, theme, ui_clipboard, ui_dock, ui_state, updater, wallpaper,
    win32_shell, window_styler, FilePickKind, NetBgResult, ShellRuntime,
};
use std::sync::mpsc;
use std::time::Instant;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IsIconic, PostMessageW, PostQuitMessage, SetWindowPos, ShowWindow,
    HWND_BROADCAST, HWND_TOPMOST, SWP_NOACTIVATE, SW_HIDE,
};

impl ShellRuntime {
    pub(crate) fn sync_material_you_palette(&mut self) {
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

    pub(crate) fn spawn_dev_hub_refresh(&mut self) {
        let cfg = self.state.dev_hub_cfg.clone();
        let (tx, rx) = mpsc::channel();
        self.dev_hub_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(dev_hub::fetch_dev_hub_snapshot(&cfg));
        });
    }

    pub(crate) fn spawn_file_picker(
        &mut self,
        kind: FilePickKind,
        title: &'static str,
        lbl: &'static str,
        spec: &'static str,
    ) {
        if self.file_pick_rx.is_some() {
            return;
        }
        self.state.overview_open = false;
        self.state.overview_anim.snap(0.0);
        unsafe {
            let _ = ShowWindow(self.hwnd_overview, SW_HIDE);
        }
        self.redraw_topbar();

        let (tx, rx) = mpsc::channel();
        self.file_pick_rx = Some(rx);
        std::thread::spawn(move || {
            let chosen = win32_shell::pick_file_dialog(title, lbl, spec);
            let _ = tx.send((kind, chosen));
        });
    }

    pub(crate) fn execute(&mut self, action: Action) {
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
            Action::ToggleAppSwitcher => {
                if self.state.switcher_open || AppState::was_just_closed(self.state.switcher_last_closed) {
                    self.close_app_switcher();
                } else {
                    self.open_or_step_app_switcher(1);
                }
            }
            Action::AppSwitcherStep(delta) => self.open_or_step_app_switcher(delta),
            Action::AppSwitcherCommit => self.commit_app_switcher(),
            Action::SelectWheelMode(m) => {
                self.close_mode_wheel();
                self.execute(Action::ClickModeTab(m));
            }
            Action::ClickModeTab(m) => self.handle_click_mode_tab(m),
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
            Action::LaunchAuraRecorder => {
                self.hide_all_overlays_immediately();
                win32_shell::launch_aura_recorder();
            }
            Action::ToggleDirectRecord => {
                if !win32_shell::send_aurashot_ipc("WM_AURAOS_REC_TOGGLE") {
                    self.hide_all_overlays_immediately();
                    win32_shell::launch_aura_recorder_direct();
                }
            }
            Action::TogglePauseRecord => {
                let _ = win32_shell::send_aurashot_ipc("WM_AURAOS_REC_PAUSE");
            }
            Action::LaunchAuraPdf => {
                self.hide_all_overlays_immediately();
                win32_shell::launch_aura_pdf(None);
            }
            Action::LaunchAuraBeats => {
                self.hide_all_overlays_immediately();
                if !win32_shell::launch_aurabeats(None) {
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
            Action::LaunchAuraFiles(folder) => {
                self.hide_all_overlays_immediately();
                win32_shell::launch_aurafiles(folder.as_deref());
            }
            Action::ToggleCalendar => {
                if self.state.calendar_open || AppState::was_just_closed(self.state.calendar_last_closed) {
                    self.close_calendar();
                } else {
                    self.open_calendar();
                }
            }
            Action::CalPrevMonth => self.step_calendar_month(-1),
            Action::CalNextMonth => self.step_calendar_month(1),
            Action::CalToday => {
                let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
                self.state.cal_year = st.wYear as i32;
                self.state.cal_month = st.wMonth as i32;
                self.redraw_calendar();
                if self.state.bloom_notch_open {
                    self.redraw_bloom_notch();
                }
            }
            Action::RefreshWeather => {
                self.state.weather.loaded = false;
                self.state.weather.condition = "Ubicando...".to_string();
                self.redraw_widget(WidgetKind::Clock);
                self.redraw_widget(WidgetKind::Weather);
                self.spawn_weather_refresh();
            }
            Action::PomodoroToggle => {
                self.state.pomodoro_active = !self.state.pomodoro_active;
                if self.state.pomodoro_secs_left == 0 {
                    self.state.pomodoro_secs_left = if self.state.pomodoro_is_break { 5 * 60 } else { 25 * 60 };
                }
                self.redraw_calendar();
                self.redraw_topbar();
                if self.state.settings.is_bloom_mode() {
                    self.redraw_bloom_notch();
                }
            }
            Action::PomodoroMode(is_brk) => {
                self.state.pomodoro_is_break = is_brk;
                self.state.pomodoro_secs_left = if is_brk { 5 * 60 } else { 25 * 60 };
                self.state.pomodoro_active = false;
                self.redraw_calendar();
                self.redraw_topbar();
                if self.state.settings.is_bloom_mode() {
                    self.redraw_bloom_notch();
                }
            }
            Action::ToggleClipboard => {
                if self.state.clipboard_open || AppState::was_just_closed(self.state.clipboard_last_closed) {
                    self.close_clipboard();
                } else {
                    self.open_clipboard();
                }
            }
            Action::PasteClip(idx) => self.handle_paste_clip(idx),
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
            Action::SetLaunchpadCategory(cat) => {
                self.state.launchpad_category = cat;
                let idx = cat.index() as f32;
                if self.state.settings.performance_mode {
                    self.state.launchpad_cat_pill_x.snap(idx);
                } else {
                    self.state.launchpad_cat_pill_x.set_target(idx);
                }
                self.state.launchpad_scroll = 0.0;
                self.state.launchpad_scroll_target = 0.0;
                self.wake_anim_timer();
                self.redraw_launchpad();
            }
            Action::SetLaunchpadLetter(letter) => {
                if letter.is_some() && self.state.launchpad_letter == letter {
                    self.state.launchpad_letter = None;
                } else {
                    self.state.launchpad_letter = letter;
                }
                self.state.launchpad_scroll = 0.0;
                self.state.launchpad_scroll_target = 0.0;
                self.redraw_launchpad();
            }
            Action::ResetLaunchpadFilters => {
                self.state.launchpad_query.clear();
                self.state.launchpad_category = LaunchpadCategory::All;
                self.state.launchpad_letter = None;
                if self.state.settings.performance_mode {
                    self.state.launchpad_cat_pill_x.snap(0.0);
                } else {
                    self.state.launchpad_cat_pill_x.set_target(0.0);
                }
                self.state.launchpad_scroll = 0.0;
                self.state.launchpad_scroll_target = 0.0;
                self.wake_anim_timer();
                self.redraw_launchpad();
            }
            Action::ActiveWinClose => {
                let target = self.resolve_traffic_light_target();
                if self.state.bloom_notch_open {
                    self.close_bloom_notch();
                }
                self.close_window_with_anim(target);
            }
            Action::ActiveWinMin => {
                let target = self.resolve_traffic_light_target();
                if self.state.bloom_notch_open {
                    self.close_bloom_notch();
                }
                if target != 0 {
                    self.start_genie_minimize_for(target);
                }
            }
            Action::ActiveWinMaxToggle => {
                let target = self.resolve_traffic_light_target();
                window_styler::toggle_maximize_active_window(target);
            }
            Action::MediaPrev
            | Action::MediaPlayPause
            | Action::MediaNext
            | Action::MediaSeek(_)
            | Action::MediaTargetControl(_, _)
            | Action::MediaTargetSeek(_, _)
            | Action::ToggleMasterMute
            | Action::SetMasterVolume(_)
            | Action::SwitchAudioDeviceTab(_)
            | Action::SelectAudioDevice(_)
            | Action::ToggleAppMute(_, _)
            | Action::SetAppVolume(_, _) => self.execute_media_or_audio(action),

            Action::ToggleWifiRadio
            | Action::ToggleBluetoothRadio
            | Action::ToggleHotspot
            | Action::ToggleAirplaneMode
            | Action::ToggleNetworkDrawer
            | Action::ScanWifiNetworks
            | Action::ConnectWifi(_)
            | Action::DisconnectWifi
            | Action::ToggleVpnProfile(_, _)
            | Action::ToggleRadioPopover(_)
            | Action::SwitchRadioPopoverTab(_)
            | Action::CloseRadioPopover
            | Action::ScanBluetoothDevices(_)
            | Action::ToggleBluetoothDevice { .. }
            | Action::OpenWindowsBluetoothSettings => self.execute_network_action(action),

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
            Action::AdjustAiQuota(prov_id, delta) => self.adjust_ai_quota(&prov_id, Some(delta)),
            Action::ResetAiQuota(prov_id) => self.adjust_ai_quota(&prov_id, None),
            Action::RefreshDevHub => self.spawn_dev_hub_refresh(),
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
            Action::PinDockApp {
                name,
                target,
                icon_path,
            } => {
                self.close_dock_menu();
                if self
                    .state
                    .custom_items
                    .pin_dock_app(name, target.clone(), icon_path.clone())
                {
                    save_custom_items(&self.state.custom_items);
                    let icon = if !icon_path.trim().is_empty() {
                        icon_path
                    } else {
                        target
                    };
                    self.gpu.prewarm_icons(vec![icon]);
                    self.sync_dock_tight_bounds();
                    self.redraw_dock();
                    if self.state.launchpad_open {
                        self.redraw_launchpad();
                    }
                }
            }
            Action::UnpinDockApp { target, name } => {
                self.close_dock_menu();
                if self.state.custom_items.unpin_dock_app(&target, &name) {
                    save_custom_items(&self.state.custom_items);
                    self.sync_dock_tight_bounds();
                    self.redraw_dock();
                    if self.state.launchpad_open {
                        self.redraw_launchpad();
                    }
                }
            }
            Action::MoveDockPin {
                target,
                name,
                delta,
            } => {
                self.close_dock_menu();
                if self.state.custom_items.move_dock_pin(&target, &name, delta) {
                    save_custom_items(&self.state.custom_items);
                    self.redraw_dock();
                }
            }
            Action::PickCustomDockApp => {
                self.close_dock_menu();
                self.spawn_file_picker(
                    FilePickKind::CustomDockApp,
                    "Seleccionar aplicación o acceso directo para el Dock",
                    "Aplicaciones y accesos (*.exe;*.lnk;*.url;*.bat;*.cmd)",
                    "*.exe;*.lnk;*.url;*.bat;*.cmd",
                );
            }
            Action::ResetDefaultDockPins => {
                self.close_dock_menu();
                self.state
                    .custom_items
                    .reset_default_dock_pins(&self.state.all_apps);
                save_custom_items(&self.state.custom_items);
                self.sync_dock_tight_bounds();
                self.redraw_dock();
                if self.state.launchpad_open {
                    self.redraw_launchpad();
                }
            }
            Action::MinimizeWindow(hwnd) => {
                self.close_dock_menu();
                self.start_genie_minimize_for(hwnd);
            }
            Action::CloseWindowGraceful(hwnd) => {
                self.close_dock_menu();
                self.close_window_with_anim(hwnd);
            }
            Action::ForceKillWindowPid(pid, _name) => {
                self.close_dock_menu();
                if pid > 4 {
                    std::thread::spawn(move || {
                        let _ = win32_shell::force_kill_pid(pid, true);
                    });
                }
            }
            Action::FocusWindow(hwnd) => self.handle_focus_window(hwnd, true),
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
            Action::SelectWallpaper(id) => self.handle_select_wallpaper(id),
            Action::SetWavesCustomColor(hex) => self.handle_set_waves_color(hex),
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
                    cfg.size_tier = (cfg.size_tier as i8 + delta).clamp(0, 2) as u8;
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
                if let Some(upd) = self.state.pending_update.clone() {
                    updater::trigger_apply_update(&upd);
                } else {
                    let setup = app_data_dir().join("AuraShell-Setup.exe");
                    if setup.exists() {
                        let arg = if self.state.update_available_ver.is_some() { "--silent-update" } else { "" };
                        win32_shell::launch_target(&setup.to_string_lossy(), arg);
                    }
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
                self.aura_share.shutdown();
                self.dock_preview.shutdown();
                self.genie.shutdown();
                self.window_anims.shutdown();
                self.win_events.shutdown();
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
            Action::PowerRestartConfirm => self.handle_power_confirm("restart", true),
            Action::PowerShutdownConfirm => self.handle_power_confirm("shutdown", false),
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
            Action::SubmitAddDevWebModal => self.handle_submit_dev_web_modal(),
            Action::ToggleSetting(key) => self.execute_toggle_setting(key),

            Action::ToggleNotifyPanel
            | Action::ToggleDndMode
            | Action::DismissNotificationBanner(_)
            | Action::ActivateNotification(_)
            | Action::ClearAllNotifications
            | Action::TriggerSampleNotification => self.execute_notify_action(action),

            Action::SetUiShellStyle(_)
            | Action::BloomNotchToggleOpen
            | Action::BloomNotchOpenPanel(_)
            | Action::BloomNotchClose
            | Action::BloomNotchCyclePanel(_)
            | Action::BloomNotchTriggerDemoAgent
            | Action::BloomAgentDismiss(_, _)
            | Action::BloomAgentsClear
            | Action::BloomToggleVolMixer
            | Action::BloomOpenRecycleBin
            | Action::BloomOpenKnownFolder(_)
            | Action::BloomToggleEdgeShine
            | Action::BloomCycleNotchMode
            | Action::BloomCycleDockMode => self.execute_bloom_action(action),

            Action::ShareRefreshPeers
            | Action::ShareSendFilesToPeer(_)
            | Action::SharePickAnyFile
            | Action::ShareSendClipboardText
            | Action::ShareClipItem(_)
            | Action::ShareCancelDraft
            | Action::ShareAcceptOffer(_)
            | Action::ShareDeclineOffer(_)
            | Action::ShareToggleEnabled
            | Action::ShareToggleAutoAccept
            | Action::ShareOpenFolder
            | Action::ShareOpenControlTab
            | Action::OpenShareWindow
            | Action::CloseShareWindow => self.execute_share_action(action),
        }
    }

    fn handle_click_mode_tab(&mut self, m: ShellMode) {
        let mode_idx = |mode: ShellMode| match mode {
            ShellMode::PC => 0.0,
            ShellMode::Dev => 1.0,
            ShellMode::Gamer => 2.0,
            ShellMode::Creative => 3.0,
            ShellMode::Studio => 4.0,
        };
        let prev_idx = mode_idx(self.state.mode);
        let target_idx = mode_idx(m);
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

    fn step_calendar_month(&mut self, delta: i32) {
        if delta < 0 {
            if self.state.cal_month <= 1 {
                self.state.cal_month = 12;
                self.state.cal_year -= 1;
            } else {
                self.state.cal_month -= 1;
            }
        } else if self.state.cal_month >= 12 {
            self.state.cal_month = 1;
            self.state.cal_year += 1;
        } else {
            self.state.cal_month += 1;
        }
        self.redraw_calendar();
        if self.state.bloom_notch_open {
            self.redraw_bloom_notch();
        }
    }

    fn handle_paste_clip(&mut self, idx: usize) {
        if let Some(item) = self.state.clipboard_items.get(idx).cloned() {
            let target_hw = self.state.clip_target_hwnd;
            self.close_clipboard();
            win32_shell::copy_text_to_clipboard(&item.text);
            self.state.last_clip_seq = ui_clipboard::get_clipboard_seq();
            if target_hw != 0 {
                win32_shell::bring_to_front(HWND(target_hw as *mut _));
                unsafe {
                    use windows::Win32::UI::Input::KeyboardAndMouse::{
                        keybd_event, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
                    };
                    keybd_event(0x11, 0, KEYBD_EVENT_FLAGS(0), 0);
                    keybd_event(b'V', 0, KEYBD_EVENT_FLAGS(0), 0);
                    keybd_event(b'V', 0, KEYEVENTF_KEYUP, 0);
                    keybd_event(0x11, 0, KEYEVENTF_KEYUP, 0);
                }
            }
        }
    }

    fn execute_media_or_audio(&mut self, action: Action) {
        match action {
            Action::MediaPrev => {
                audio::media_prev();
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.settings.is_bloom_mode() { self.redraw_bloom_notch(); }
                self.redraw_widget(WidgetKind::Music);
            }
            Action::MediaPlayPause => {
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
                let (media, wk) = if target == "spotify" {
                    (&mut self.state.spotify_media, WidgetKind::SpotifyAlbum)
                } else {
                    (&mut self.state.ytm_media, WidgetKind::YtmAlbum)
                };
                if cmd == "play_pause" && media.active {
                    let cur = media.live_position_sec();
                    media.position_sec = cur;
                    media.sampled_at_unix_ms = now_unix_ms();
                    media.is_playing = !media.is_playing;
                }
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
                let switched = audio::set_default_audio_device(&id);
                if switched {
                    self.state.audio_switch_guard_until = Some(Instant::now() + std::time::Duration::from_millis(1200));
                }
                self.state.output_devices = audio::get_audio_devices(false);
                self.state.mic_devices = audio::get_audio_devices(true);
                let (mv, mm) = audio::get_master_volume();
                self.state.master_vol = mv;
                self.state.master_muted = mm;
                self.state.app_sessions = audio::get_app_audio_sessions();
                let _ = self.telemetry.tx.send(TelemetryCmd::RefreshControlCenter);
                self.redraw_topbar();
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
                if self.bloom_vol_hud_hwnd_visible { self.redraw_bloom_vol_hud(); }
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
            _ => {}
        }
    }

    fn execute_network_action(&mut self, action: Action) {
        match action {
            Action::ToggleWifiRadio => {
                let next_on = !self.state.radios.wifi_on;
                self.state.radios.wifi_on = next_on;
                self.state.radios.net_label = if next_on {
                    "Activando Wi-Fi...".into()
                } else {
                    "Apagando Wi-Fi...".into()
                };
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
                if self.state.radio_popover_open { self.redraw_radio_popover(); }
                self.redraw_topbar();
                let (tx, rx) = mpsc::channel();
                self.radio_rx = Some(rx);
                let bg_tx = self.net_bg_tx.clone();
                std::thread::spawn(move || {
                    let _ = radios::toggle_wifi();
                    let r = radios::query_radio_states();
                    let ssid = r.wifi_ssid.clone();
                    let _ = tx.send(r);
                    if next_on {
                        std::thread::sleep(std::time::Duration::from_millis(650));
                        let wifis = radios::scan_wifi_networks_ex(&ssid, true);
                        let vpns = radios::list_vpn_profiles();
                        let details = radios::query_network_details();
                        let _ = bg_tx.send(NetBgResult::WifiAndVpn { wifis, vpns, details });
                    }
                });
            }
            Action::ToggleBluetoothRadio => {
                let next_on = !self.state.radios.bt_on;
                self.state.radios.bt_on = next_on;
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
                if self.state.radio_popover_open { self.redraw_radio_popover(); }
                self.redraw_topbar();
                let (tx, rx) = mpsc::channel();
                self.radio_rx = Some(rx);
                let bg_tx = self.net_bg_tx.clone();
                std::thread::spawn(move || {
                    let _ = radios::toggle_bluetooth();
                    let _ = tx.send(radios::query_radio_states());
                    if next_on {
                        std::thread::sleep(std::time::Duration::from_millis(600));
                        let devs = radios::scan_bluetooth_devices(false);
                        let _ = bg_tx.send(NetBgResult::BluetoothDevices(devs));
                    }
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
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
                if self.state.radio_popover_open { self.redraw_radio_popover(); }
                self.wake_anim_timer();
                let cur_ssid = self.state.radios.wifi_ssid.clone();
                let tx = self.net_bg_tx.clone();
                std::thread::spawn(move || {
                    let wifis = radios::scan_wifi_networks_ex(&cur_ssid, true);
                    let vpns = radios::list_vpn_profiles();
                    let details = radios::query_network_details();
                    let _ = tx.send(NetBgResult::WifiAndVpn { wifis, vpns, details });
                });
            }
            Action::ToggleRadioPopover(kind) => {
                if self.state.radio_popover_open {
                    if self.state.radio_popover_kind == kind {
                        self.close_radio_popover();
                    } else {
                        self.execute(Action::SwitchRadioPopoverTab(kind));
                    }
                } else if !AppState::was_just_closed(self.state.radio_popover_last_closed) {
                    self.open_radio_popover(kind);
                }
            }
            Action::SwitchRadioPopoverTab(kind) => {
                self.state.radio_popover_kind = kind;
                self.state.radio_popover_scroll = 0.0;
                self.state.radio_popover_tab_x.set_target(if kind == ui_state::RadioPopoverKind::Wifi { 0.0 } else { 1.0 });
                self.sync_radio_popover_size();
                self.redraw_radio_popover();
                self.wake_anim_timer();
                match kind {
                    ui_state::RadioPopoverKind::Wifi => self.execute(Action::ScanWifiNetworks),
                    ui_state::RadioPopoverKind::Bluetooth => self.execute(Action::ScanBluetoothDevices(true)),
                }
            }
            Action::CloseRadioPopover => self.close_radio_popover(),
            Action::ScanBluetoothDevices(active) => {
                self.state.bt_scanning = true;
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
                if self.state.radio_popover_open { self.redraw_radio_popover(); }
                self.wake_anim_timer();
                let tx = self.net_bg_tx.clone();
                std::thread::spawn(move || {
                    let devs = radios::scan_bluetooth_devices(active);
                    let _ = tx.send(NetBgResult::BluetoothDevices(devs));
                });
            }
            Action::ToggleBluetoothDevice { address, connected, name } => {
                let tx = self.net_bg_tx.clone();
                self.state.cc_status_toast = Some((
                    format!("{} {}...", if connected { "Desconectando" } else { "Conectando" }, name),
                    true,
                    Instant::now(),
                ));
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.radio_popover_open {
                    self.sync_radio_popover_size();
                    self.redraw_radio_popover();
                }
                self.wake_anim_timer();
                std::thread::spawn(move || {
                    match radios::toggle_bluetooth_device_connection(address, connected) {
                        Ok(msg) => {
                            let _ = tx.send(NetBgResult::ToastOnly(msg, true));
                            std::thread::sleep(std::time::Duration::from_millis(500));
                        }
                        Err(msg) => {
                            if !connected {
                                win32_shell::launch_target("ms-settings:bluetooth", "");
                            }
                            let _ = tx.send(NetBgResult::ToastOnly(msg, false));
                        }
                    }
                    let devs = radios::scan_bluetooth_devices(false);
                    let _ = tx.send(NetBgResult::BluetoothDevices(devs));
                });
            }
            Action::OpenWindowsBluetoothSettings => {
                self.close_radio_popover();
                win32_shell::launch_target("ms-settings:bluetooth", "");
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
            _ => {}
        }
    }

    fn adjust_ai_quota(&mut self, prov_id: &str, delta: Option<i32>) {
        let apply = |cur: i32| match delta {
            Some(d) => (cur + d).clamp(0, 100),
            None => 100,
        };
        match prov_id {
            "antigravity" => self.state.dev_hub_cfg.antigravity_pct = apply(self.state.dev_hub_cfg.antigravity_pct),
            "gemini" => self.state.dev_hub_cfg.gemini_pct = apply(self.state.dev_hub_cfg.gemini_pct),
            "claude" => self.state.dev_hub_cfg.claude_pct = apply(self.state.dev_hub_cfg.claude_pct),
            _ => {}
        }
        dev_hub::save_dev_hub_config(&self.state.dev_hub_cfg);
        for p in &mut self.state.dev_hub.providers {
            if p.id == prov_id {
                p.pct_remaining = apply(p.pct_remaining);
            }
        }
        if self.state.overview_open {
            self.redraw_overview();
        }
    }

    pub(crate) fn focus_window_from_preview(&mut self, hwnd: isize) {
        self.handle_focus_window(hwnd, false);
    }

    fn handle_focus_window(&mut self, hwnd: isize, allow_toggle_minimize: bool) {
        self.close_dock_menu();
        self.dock_preview.hide();
        self.close_all_overlays();
        let is_left = self.dock_is_left_effective();
        let (gx, gy) = self.dock_icon_center_for(hwnd);
        let hw = HWND(hwnd as *mut _);
        let is_iconic = unsafe { IsIconic(hw).as_bool() };
        let is_fg = unsafe { GetForegroundWindow() == hw };

        if !self.state.settings.performance_mode && is_iconic {
            self.win_events.mark_aura_animating(hwnd);
            if self.genie.start_restore(&self.gpu, hwnd, gx, gy, is_left) {
                self.wake_anim_timer();
            } else {
                win32_shell::focus_window_foreground(hwnd);
            }
        } else if allow_toggle_minimize && !self.state.settings.performance_mode && is_fg {
            self.start_genie_minimize_for(hwnd);
        } else if allow_toggle_minimize {
            win32_shell::toggle_or_focus_window(hwnd);
        } else {
            win32_shell::focus_window_foreground(hwnd);
        }
    }

    fn handle_select_wallpaper(&mut self, id: String) {
        self.state.settings.wallpaper_id = id.clone();
        if id.starts_with("preset:waves_") {
            self.state.settings.waves_custom_color.clear();
            gradient_waves::set_custom_color("");
        }
        save_settings(&self.state.settings);
        self.wallpaper.set_wallpaper(&mut self.gpu, &id);
        self.sync_material_you_palette();
        self.redraw_shell_chrome_and_panels();
    }

    fn handle_set_waves_color(&mut self, hex: String) {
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
        self.redraw_shell_chrome_and_panels();
    }

    fn redraw_shell_chrome_and_panels(&mut self) {
        self.redraw_topbar();
        self.redraw_dock();
        if self.state.settings.is_bloom_mode() { self.redraw_bloom_notch(); }
        self.redraw_all_widgets();
        if self.state.overview_open { self.redraw_overview(); }
        if self.state.cc_open { self.redraw_cc(); }
        self.wake_anim_timer();
    }

    fn handle_power_confirm(&mut self, kind: &'static str, is_restart: bool) {
        if self.state.power_confirm == Some(kind) {
            self.wallpaper.shutdown();
            if is_restart {
                win32_shell::power_restart();
            } else {
                win32_shell::power_shutdown();
            }
        } else {
            self.state.power_confirm = Some(kind);
            self.redraw_power();
        }
    }

    fn handle_submit_dev_web_modal(&mut self) {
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

    fn execute_toggle_setting(&mut self, key: &'static str) {
        match key {
            "hide_taskbar" => {
                self.state.settings.hide_windows_taskbar = !self.state.settings.hide_windows_taskbar;
                win32_shell::set_taskbar_visibility(!self.state.settings.hide_windows_taskbar);
                win32_shell::apply_full_work_area(self.top_reserved_px(), self.state.settings.hide_windows_taskbar);
            }
            "topbar_auto_hide" => {
                self.state.settings.topbar_auto_hide = !self.state.settings.topbar_auto_hide;
                self.apply_ui_shell_style();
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
                self.dock_geo = (0, 0, 0, 0);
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

    fn execute_notify_action(&mut self, action: Action) {
        match action {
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
                if self.state.notify_panel_open { self.redraw_notify_panel(); }
                if !self.hidden_for_fullscreen { self.redraw_topbar(); }
            }
            Action::DismissNotificationBanner(id) => {
                self.state.active_banners.retain(|b| b.id != id);
                self.sync_notify_banner_window();
                if self.state.notify_panel_open { self.redraw_notify_panel(); }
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
                if self.state.notify_panel_open { self.redraw_notify_panel(); }
                if !self.hidden_for_fullscreen { self.redraw_topbar(); }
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
            _ => {}
        }
    }

    fn execute_bloom_action(&mut self, action: Action) {
        match action {
            Action::SetUiShellStyle(style) => {
                self.state.settings.ui_shell_style = style;
                save_settings(&self.state.settings);
                self.apply_ui_shell_style();
                unsafe {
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
            Action::BloomNotchOpenPanel(panel) => self.open_bloom_notch(Some(panel)),
            Action::BloomNotchClose => self.close_bloom_notch(),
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
                self.sync_top_surface_after_policy_change();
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
            _ => {}
        }
    }

    pub(crate) fn stage_share_text(&mut self, text: String, source: &str) {
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            self.state.cc_status_toast = Some(("El texto a compartir está vacío".into(), false, Instant::now()));
            if self.state.cc_open {
                self.redraw_cc();
            }
            return;
        }
        let is_url = trimmed.starts_with("http://") || trimmed.starts_with("https://");
        let snippet: String = if trimmed.chars().count() > 38 {
            format!("{}…", trimmed.chars().take(38).collect::<String>())
        } else {
            trimmed.clone()
        };
        let label = format!("{}: {}", if is_url { "Enlace" } else { "Texto" }, snippet);
        self.state.share_draft = Some(crate::ui_state::ShareOutgoingDraft {
            paths: Vec::new(),
            text: Some(trimmed),
            label,
            source_app: source.to_string(),
            created_at: Instant::now(),
        });
        self.open_share_window();
    }

    fn execute_share_action(&mut self, action: Action) {
        match action {
            Action::ShareRefreshPeers => {
                self.aura_share.refresh_discovery();
                self.state.aura_share_snap = self.aura_share.snapshot();
                self.state.share_transfer_flash = Some((
                    true,
                    "Buscando dispositivos Quick Share y LocalSend...".into(),
                    Instant::now(),
                ));
                if self.state.share_win_open { self.redraw_share(); }
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
            }
            Action::ShareSendFilesToPeer(peer_id) => {
                self.state.share_active_peer_id = Some(peer_id.clone());
                if let Some(draft) = self.state.share_draft.take() {
                    if let Some(txt) = draft.text {
                        self.aura_share.send_text(peer_id, txt);
                        self.state.share_transfer_flash = Some((
                            true,
                            format!("Enviando {}...", draft.label),
                            Instant::now(),
                        ));
                    } else if !draft.paths.is_empty() {
                        self.aura_share.send_files(peer_id, draft.paths);
                        self.state.share_transfer_flash = Some((
                            true,
                            format!("Enviando {}...", draft.label),
                            Instant::now(),
                        ));
                    }
                    if self.state.share_win_open { self.redraw_share(); }
                    if self.state.cc_open { self.redraw_cc(); }
                    if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
                    return;
                }
                self.share_send_target_peer = Some(peer_id);
                self.spawn_file_picker(
                    FilePickKind::AuraShareSend,
                    "Seleccionar archivo para enviar vía AuraShare",
                    "Todos los archivos (*.*)",
                    "*.*",
                );
            }
            Action::SharePickAnyFile => {
                self.spawn_file_picker(
                    FilePickKind::AuraShareDraft,
                    "Elegir archivo para compartir en AuraShare",
                    "Todos los archivos (*.*)",
                    "*.*",
                );
            }
            Action::ShareSendClipboardText => {
                if let Some(txt) = win32_shell::read_clipboard_text().filter(|s| !s.trim().is_empty()) {
                    self.stage_share_text(txt, "Portapapeles");
                } else {
                    self.state.share_transfer_flash = Some((
                        false,
                        "El portapapeles no tiene texto ni enlaces".into(),
                        Instant::now(),
                    ));
                    self.state.cc_status_toast = Some((
                        "El portapapeles no tiene texto ni enlaces".into(),
                        false,
                        Instant::now(),
                    ));
                    if self.state.share_win_open { self.redraw_share(); }
                    if self.state.cc_open { self.redraw_cc(); }
                }
            }
            Action::ShareClipItem(idx) => {
                if let Some(item) = self.state.clipboard_items.get(idx).cloned() {
                    if self.state.clipboard_open {
                        self.close_clipboard();
                    }
                    self.stage_share_text(item.text, "AuraClip");
                }
            }
            Action::ShareCancelDraft => {
                self.state.share_draft = None;
                self.state.share_active_peer_id = None;
                if self.state.share_win_open { self.redraw_share(); }
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
            }
            Action::ShareAcceptOffer(oid) => {
                self.aura_share.accept_offer(&oid);
                self.state.aura_share_snap = self.aura_share.snapshot();
                if self.state.share_win_open { self.redraw_share(); }
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
            }
            Action::ShareDeclineOffer(oid) => {
                self.aura_share.decline_offer(&oid);
                self.state.aura_share_snap = self.aura_share.snapshot();
                if self.state.share_win_open { self.redraw_share(); }
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
            }
            Action::ShareToggleEnabled => {
                self.state.settings.aura_share_enabled = !self.state.settings.aura_share_enabled;
                save_settings(&self.state.settings);
                self.aura_share.update_config(crate::aura_share::ShareServiceConfig::from_shell_settings(&self.state.settings));
                self.state.aura_share_snap = self.aura_share.snapshot();
                if self.state.share_win_open { self.redraw_share(); }
                if self.state.cc_open { self.redraw_cc(); }
                if self.state.bloom_notch_open { self.redraw_bloom_notch(); }
            }
            Action::ShareToggleAutoAccept => {
                self.state.settings.aura_share_auto_accept = !self.state.settings.aura_share_auto_accept;
                save_settings(&self.state.settings);
                self.aura_share.update_config(crate::aura_share::ShareServiceConfig::from_shell_settings(&self.state.settings));
                self.state.aura_share_snap = self.aura_share.snapshot();
                if self.state.share_win_open { self.redraw_share(); }
                if self.state.cc_open { self.redraw_cc(); }
            }
            Action::ShareOpenFolder => {
                let dir = crate::aura_share::resolve_save_dir(&self.state.settings.aura_share_save_dir);
                self.close_cc();
                self.close_bloom_notch();
                win32_shell::launch_aurafiles(Some(&dir.to_string_lossy()));
            }
            Action::ShareOpenControlTab | Action::OpenShareWindow => {
                self.open_share_window();
            }
            Action::CloseShareWindow => {
                self.close_share_window();
            }
            _ => {}
        }
    }

    pub(crate) fn apply_slider_drag(&mut self, px: f32, py: f32) {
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
                self.execute(Action::SetGlassOpacity(0.50 + frac * 0.46));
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
                self.execute(Action::SetMasterVolume((frac * 100.0).round() as i32));
            }
            SliderDragKind::VerticalBrightness { y, h } => {
                let frac = ((y + h - py) / h.max(1.0)).clamp(0.0, 1.0);
                self.execute(Action::SetBrightness((35.0 + frac * 65.0).round() as i32));
            }
            SliderDragKind::VerticalAppVolume { y, h, pids } => {
                let frac = ((y + h - py) / h.max(1.0)).clamp(0.0, 1.0);
                self.execute(Action::SetAppVolume(pids, (frac * 100.0).round() as i32));
            }
        }
    }
}
