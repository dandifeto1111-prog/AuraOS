//! Timer loops for AuraShell: adaptive animation pacing (`tick_anim`),
//! fast hover/fullscreen/edge watchdog (`tick_fast_120ms`), and 1s telemetry (`tick_slow_1s`).

use crate::models::*;
use crate::motion::Spring;
use crate::{
    hotkey_hook, notifications, system, ui_bloom_hud, ui_bloom_notch, ui_dock, ui_state,
    win32_shell, window_styler, NetBgResult, ShellRuntime, TopBarSig, TIMER_ANIM, TIMER_FAST,
};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Instant;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible, SetTimer, ShowWindow, SW_HIDE};

impl ShellRuntime {
    pub(crate) fn wake_anim_timer(&mut self) {
        if self.anim_interval_ms != 16 {
            self.anim_interval_ms = 16;
            unsafe {
                SetTimer(self.hwnd_topbar, TIMER_ANIM, 16, None);
            }
        }
    }

    pub(crate) fn set_fast_timer_ms(&mut self, desired_ms: u32) {
        if self.fast_interval_ms != desired_ms {
            self.fast_interval_ms = desired_ms;
            unsafe {
                let _ = SetTimer(self.hwnd_topbar, TIMER_FAST, desired_ms, None);
            }
        }
    }

    pub(crate) fn spawn_weather_refresh(&mut self) {
        let city = self.state.settings.weather_city.clone();
        let (w_tx, w_rx) = mpsc::channel();
        self.weather_rx = Some(w_rx);
        std::thread::spawn(move || {
            let _ = w_tx.send(system::fetch_weather_for_city(&city));
        });
    }

    pub(crate) fn tick_anim(&mut self) {
        let now = Instant::now();
        let dt_sec = now.duration_since(self.last_frame).as_secs_f32().clamp(0.004, 0.033);
        let dt_ms = dt_sec * 1000.0;
        self.last_frame = now;

        self.drain_startup_and_assets();
        self.drain_telemetry_and_async();
        self.drain_file_picker();

        let ov_dirty = self.step_overview_anim(dt_sec, dt_ms);
        if ov_dirty {
            self.redraw_overview();
        }
        self.step_popovers_anim(dt_sec, dt_ms);
        let notify_animating = self.step_notify_banners_anim();
        self.step_mode_wheel_anim(dt_sec);
        self.step_osd_timeout();
        self.step_launchpad_anim(dt_sec, dt_ms);
        self.step_app_switcher_anim(dt_sec);
        self.step_dock_anim(dt_sec);

        let (bloom_notch_animating, bloom_viz_animating, bloom_hud_animating) =
            self.step_bloom_anim(dt_sec);
        let top_autohide_animating = self.top_autohide.step_spring(dt_sec);
        let top_vis_mismatch = if self.state.settings.is_bloom_mode() {
            self.bloom_notch_hwnd_visible == self.top_autohide.should_hide_hwnd()
        } else {
            self.topbar_hwnd_visible == self.top_autohide.should_hide_hwnd()
        };
        if !self.hidden_for_fullscreen && (top_autohide_animating || top_vis_mismatch) {
            self.sync_top_surface_reveal(top_autohide_animating);
        }

        let eco_mode = self.state.settings.performance_mode
            || matches!(self.state.battery_status, Some((_, false)));
        let (music_animating, cc_music_animating) = if eco_mode {
            (false, false)
        } else {
            self.step_music_visualizers(dt_sec)
        };
        let genie_running = self.genie.tick(&mut self.gpu);
        let win_anim_running = self.window_anims.tick(&mut self.gpu);

        if !self.state.launchpad_open && !self.state.switcher_open {
            self.wallpaper.tick(&mut self.gpu, dt_sec);
        }

        let share_radar_running = self.state.share_win_open || self.state.share_win_anim.is_moving();
        if self.state.share_win_open {
            self.state.share_radar_phase = (self.state.share_radar_phase + dt_sec * 0.44) % 1.0;
        }
        if share_radar_running {
            self.redraw_share();
        }

        let ui_animating = genie_running
            || win_anim_running
            || top_autohide_animating
            || share_radar_running
            || self.state.overview_anim.is_moving()
            || self.state.overview_tab_pill_x.is_moving()
            || self.state.tab_content_anim.is_moving()
            || self.state.mode_wheel_anim.is_moving()
            || self.state.mode_wheel_sector_springs.iter().any(|s| s.is_moving())
            || self.state.cc_anim.is_moving()
            || self.state.power_anim.is_moving()
            || self.state.radio_popover_anim.is_moving()
            || self.state.radio_popover_tab_x.is_moving()
            || (self.state.radio_popover_open && (self.state.cc_wifi_scanning || self.state.bt_scanning))
            || self.state.calendar_anim.is_moving()
            || self.state.clipboard_anim.is_moving()
            || self.state.notify_panel_anim.is_moving()
            || notify_animating
            || self.state.osd_until.is_some()
            || self.state.launchpad_anim.is_moving()
            || (self.state.launchpad_open && self.state.launchpad_cat_pill_x.is_moving())
            || self.state.switcher_anim.is_moving()
            || self.state.switcher_pill_x.is_moving()
            || self.state.dock_reveal.is_moving()
            || self.state.dock_item_scales.iter().any(|s| s.is_moving())
            || bloom_notch_animating
            || bloom_hud_animating
            || self.state.bloom_dock_adaptive_t.is_moving()
            || (self.state.launchpad_open
                && (self.state.launchpad_scroll_target - self.state.launchpad_scroll).abs() > 0.35)
            || (self.state.overview_open
                && self.state.mode == ShellMode::Studio
                && (self.state.wallpaper_scroll_target - self.state.wallpaper_scroll).abs() > 0.35);

        let desired_ms = if genie_running || win_anim_running {
            8
        } else if ui_animating {
            16
        } else if bloom_viz_animating {
            33
        } else if music_animating || cc_music_animating {
            50
        } else if !self.state.launchpad_open && !self.state.switcher_open && self.wallpaper.needs_fast_tick() {
            if eco_mode { 100 } else { 64 }
        } else if eco_mode {
            1500
        } else {
            1000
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

    fn drain_startup_and_assets(&mut self) {
        if let Some(cat) = self.startup_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.startup_rx = None;
            self.state.all_apps = cat.all_apps;
            if self.state.custom_items.seed_default_dock_pins(&self.state.all_apps) {
                save_custom_items(&self.state.custom_items);
            }
            self.state.dev_ai_apps = cat.dev_ai_apps;
            self.state.games = cat.games;
            self.state.wallpapers = cat.wallpapers;
            self.state.drives = cat.drives;
            self.sync_material_you_palette();
            self.sync_dock_tight_bounds();
            self.redraw_topbar();
            self.redraw_dock();
            self.redraw_all_widgets();
            let mut warm_icons: Vec<String> = self.state.open_windows.iter().map(|w| w.exe_path.clone()).collect();
            for pin in &self.state.custom_items.pinned_dock_apps {
                if !pin.icon_path.trim().is_empty() {
                    warm_icons.push(pin.icon_path.clone());
                } else if !pin.target.trim().is_empty() {
                    warm_icons.push(pin.target.clone());
                }
            }
            if let Some(p) = &self.state.aurabeats_icon_path { warm_icons.push(p.clone()); }
            if let Some(p) = &self.state.artcraft_icon_path { warm_icons.push(p.clone()); }
            self.gpu.prewarm_icons(warm_icons);
            if self.state.settings.style_windows_apps {
                window_styler::apply_aura_style_to_windows(&self.state.open_windows);
            }
            if self.state.launchpad_open { self.redraw_launchpad(); }
            if self.state.overview_open { self.redraw_overview(); }
            if self.state.cc_open { self.redraw_cc(); }
        }

        if self.gpu.drain_decoded_assets() {
            if self.state.launchpad_open { self.redraw_launchpad(); }
            if self.state.overview_open { self.redraw_overview(); }
            if self.state.cc_open { self.redraw_cc(); }
            if !self.hidden_for_fullscreen {
                self.redraw_dock();
            }
        }
    }

    fn drain_telemetry_and_async(&mut self) {
        let mut tb_dirty = false;
        let mut cc_dirty = false;
        let mut ov_tel_dirty = false;
        while let Ok(msg) = self.telemetry.rx.try_recv() {
            use crate::telemetry_worker::TelemetryUpdate;
            match msg {
                TelemetryUpdate::FastMedia {
                    master_vol,
                    master_muted,
                    now_playing,
                    spotify_media,
                    ytm_media,
                } => {
                    if self.state.master_vol != master_vol || self.state.master_muted != master_muted {
                        self.state.master_vol = master_vol;
                        self.state.master_muted = master_muted;
                        tb_dirty = true;
                        cc_dirty = true;
                    }
                    let np_changed = media_changed(&self.state.now_playing, &now_playing, true);
                    self.state.now_playing = now_playing;
                    if np_changed {
                        tb_dirty = true;
                        cc_dirty = true;
                        if self.state.now_playing.is_playing { self.wake_anim_timer(); }
                        self.redraw_widget(WidgetKind::Music);
                    }
                    let sp_changed = media_changed(&self.state.spotify_media, &spotify_media, false);
                    self.state.spotify_media = spotify_media;
                    if sp_changed {
                        if self.state.spotify_media.is_playing { self.wake_anim_timer(); }
                        self.redraw_widget(WidgetKind::SpotifyAlbum);
                    }
                    let ytm_changed = media_changed(&self.state.ytm_media, &ytm_media, false);
                    self.state.ytm_media = ytm_media;
                    if ytm_changed {
                        if self.state.ytm_media.is_playing { self.wake_anim_timer(); }
                        self.redraw_widget(WidgetKind::YtmAlbum);
                    }
                }
                TelemetryUpdate::Network(r) => {
                    let came_online = !self.state.radios.has_internet && r.has_internet;
                    self.state.net_status = r.net_label.clone();
                    self.state.radios = r;
                    if came_online
                        && (!self.state.weather.loaded || self.state.weather.city.trim().is_empty())
                        && self.weather_rx.is_none()
                    {
                        self.spawn_weather_refresh();
                    }
                    tb_dirty = true;
                    cc_dirty = true;
                }
                TelemetryUpdate::ControlCenterData {
                    output_devices,
                    mic_devices,
                    app_sessions,
                    tray_apps,
                } => {
                    let guarded = self
                        .state
                        .audio_switch_guard_until
                        .is_some_and(|until| Instant::now() < until);
                    if !guarded {
                        self.state.output_devices = output_devices;
                        self.state.mic_devices = mic_devices;
                    }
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

        if let Some(snap) = self.dev_hub_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.dev_hub_rx = None;
            self.state.dev_hub = snap;
            if self.state.overview_open && self.state.mode == ShellMode::Dev {
                self.redraw_overview();
            }
        }

        if let Some(r) = self.radio_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.radio_rx = None;
            self.state.net_status = r.net_label.clone();
            self.state.radios = r;
            tb_dirty = true;
            cc_dirty = true;
            if self.state.bloom_notch_open {
                self.redraw_bloom_notch();
            }
            if self.state.radio_popover_open {
                self.sync_radio_popover_size();
                self.redraw_radio_popover();
            }
        }

        while let Ok(res) = self.net_bg_rx.try_recv() {
            match res {
                NetBgResult::WifiAndVpn { wifis, vpns, details } => {
                    self.state.cc_wifi_networks = wifis;
                    self.state.cc_vpn_profiles = vpns;
                    self.state.cc_net_details = details;
                    self.state.cc_wifi_scanning = false;
                    tb_dirty = true;
                    cc_dirty = true;
                    if self.state.bloom_notch_open {
                        self.redraw_bloom_notch();
                    }
                    if self.state.radio_popover_open {
                        self.sync_radio_popover_size();
                        self.redraw_radio_popover();
                    }
                }
                NetBgResult::BluetoothDevices(devs) => {
                    self.state.bt_devices = devs;
                    self.state.bt_scanning = false;
                    tb_dirty = true;
                    cc_dirty = true;
                    if self.state.bloom_notch_open {
                        self.redraw_bloom_notch();
                    }
                    if self.state.radio_popover_open {
                        self.sync_radio_popover_size();
                        self.redraw_radio_popover();
                    }
                }
                NetBgResult::RadioAndToast { radios, toast } => {
                    self.state.net_status = radios.net_label.clone();
                    self.state.radios = radios;
                    if let Some((msg, ok)) = toast {
                        self.state.cc_status_toast = Some((msg, ok, Instant::now()));
                    }
                    tb_dirty = true;
                    cc_dirty = true;
                    if self.state.bloom_notch_open {
                        self.redraw_bloom_notch();
                    }
                    if self.state.radio_popover_open {
                        self.sync_radio_popover_size();
                        self.redraw_radio_popover();
                    }
                }
                NetBgResult::ToastOnly(msg, ok) => {
                    self.state.cc_status_toast = Some((msg, ok, Instant::now()));
                    cc_dirty = true;
                    if self.state.radio_popover_open {
                        self.sync_radio_popover_size();
                        self.redraw_radio_popover();
                    }
                }
            }
        }

        if let Ok(upd) = self.update_rx.try_recv() {
            let should_hot_apply = upd.is_local_dev && self.state.settings.auto_apply_updates && !self.auto_update_triggered;
            self.state.update_available_ver = Some(upd.version.clone());
            self.state.pending_update = Some(upd.clone());
            tb_dirty = true;
            if should_hot_apply {
                self.auto_update_triggered = true;
                crate::updater::trigger_apply_update(&upd);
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
    }

    fn drain_file_picker(&mut self) {
        let Some((kind, path_opt)) = self.file_pick_rx.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return;
        };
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
                crate::FilePickKind::CustomGame => {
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
                crate::FilePickKind::DevLocal => {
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
                crate::FilePickKind::CustomWallpaper => {
                    let low = path.to_lowercase();
                    let is_vid = crate::wallpaper::is_video_ext(&low);
                    let prefix = if is_vid {
                        "video"
                    } else if low.ends_with(".html") || low.ends_with(".htm") {
                        "web"
                    } else {
                        "image"
                    };
                    let wp_id = format!("{}:{}", prefix, path);
                    let cover_path = if is_vid {
                        crate::wallpaper::extract_video_thumbnail_isolated(&path)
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
                    self.state.wallpapers = crate::wallpaper::scan_wallpapers(&self.state.custom_items);
                    self.state.settings.wallpaper_id = wp_id.clone();
                    save_settings(&self.state.settings);
                    self.wallpaper.set_wallpaper(&mut self.gpu, &wp_id);
                    self.state.mode = ShellMode::Studio;
                    self.state.overview_tab_pill_x.snap(4.0);
                    self.wake_anim_timer();
                }
                crate::FilePickKind::AuraShareSend => {
                    if let Some(peer_id) = self.share_send_target_peer.take() {
                        let fname = std::path::Path::new(&path)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("archivo")
                            .to_string();
                        self.state.share_active_peer_id = Some(peer_id.clone());
                        self.aura_share.send_files(peer_id, vec![PathBuf::from(&path)]);
                        self.state.share_transfer_flash = Some((
                            true,
                            format!("Enviando {fname}..."),
                            Instant::now(),
                        ));
                    }
                    if self.state.share_win_open { self.redraw_share(); }
                    if self.state.cc_open { self.redraw_cc(); }
                    return;
                }
                crate::FilePickKind::AuraShareDraft => {
                    let p = PathBuf::from(&path);
                    if let Some(url) = crate::aura_share::extract_url_from_internet_shortcut(&p) {
                        let snippet: String = if url.chars().count() > 38 {
                            format!("{}…", url.chars().take(38).collect::<String>())
                        } else {
                            url.clone()
                        };
                        self.state.share_draft = Some(crate::ui_state::ShareOutgoingDraft {
                            paths: Vec::new(),
                            text: Some(url),
                            label: format!("Enlace: {snippet}"),
                            source_app: "Selector".into(),
                            created_at: Instant::now(),
                        });
                    } else {
                        let fname = p
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Archivo")
                            .to_string();
                        self.state.share_draft = Some(crate::ui_state::ShareOutgoingDraft {
                            paths: vec![p],
                            text: None,
                            label: fname,
                            source_app: "Selector".into(),
                            created_at: Instant::now(),
                        });
                    }
                    self.open_share_window();
                    return;
                }
                crate::FilePickKind::CustomDockApp => {
                    self.execute(ui_state::Action::PinDockApp {
                        name,
                        target: path.clone(),
                        icon_path: path,
                    });
                    return;
                }
            }
        } else if matches!(
            kind,
            crate::FilePickKind::AuraShareSend
                | crate::FilePickKind::AuraShareDraft
                | crate::FilePickKind::CustomDockApp
        ) {
            self.share_send_target_peer = None;
            return;
        }
        self.open_overview(false);
    }

    fn step_overview_anim(&mut self, dt_sec: f32, dt_ms: f32) -> bool {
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
        ov_dirty
    }

    fn step_popovers_anim(&mut self, dt_sec: f32, dt_ms: f32) {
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
        if self.state.power_anim.is_moving() {
            let moving = self.state.power_anim.step(dt_ms);
            if !moving && !self.state.power_open && self.state.power_anim.value <= 0.02 {
                unsafe { let _ = ShowWindow(self.hwnd_power, SW_HIDE); }
                self.surf_power.trim_hidden(&self.gpu);
            } else {
                self.redraw_power();
            }
        }
        let rp_scan_pulse = self.state.radio_popover_open && (self.state.cc_wifi_scanning || self.state.bt_scanning);
        if rp_scan_pulse {
            self.state.radio_popover_spin_phase = (self.state.radio_popover_spin_phase + dt_sec * 1.4) % 1.0;
        }
        let rp_moved = self.state.radio_popover_anim.step(dt_sec) | self.state.radio_popover_tab_x.step(dt_sec);
        if !self.state.radio_popover_open && !self.state.radio_popover_anim.is_moving() && self.state.radio_popover_anim.value <= 0.02 {
            if unsafe { IsWindowVisible(self.hwnd_radio_popover).as_bool() } {
                unsafe { let _ = ShowWindow(self.hwnd_radio_popover, SW_HIDE); }
                self.surf_radio_popover.trim_hidden(&self.gpu);
            }
        } else if rp_moved || rp_scan_pulse {
            self.redraw_radio_popover();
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
        if self.state.share_win_anim.is_moving() {
            let moving = self.state.share_win_anim.step(dt_ms);
            if !moving && !self.state.share_win_open && self.state.share_win_anim.value <= 0.02 {
                unsafe { let _ = ShowWindow(self.hwnd_share, SW_HIDE); }
                self.surf_share.trim_hidden(&self.gpu);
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
    }

    fn step_notify_banners_anim(&mut self) -> bool {
        if self.state.active_banners.is_empty() {
            return false;
        }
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
                self.redraw_notify();
                return true;
            }
        }
        false
    }

    fn step_mode_wheel_anim(&mut self, dt_sec: f32) {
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
            if unsafe { IsWindowVisible(self.hwnd_mode_wheel).as_bool() } {
                unsafe { let _ = ShowWindow(self.hwnd_mode_wheel, SW_HIDE); }
                self.mode_wheel_backdrop = None;
                self.surf_mode_wheel.clear_bitmap_cache();
                self.surf_mode_wheel.trim_hidden(&self.gpu);
            }
        } else if wheel_dirty {
            self.redraw_mode_wheel();
        }
    }

    fn step_osd_timeout(&mut self) {
        if let Some(until) = self.state.osd_until {
            if Instant::now() >= until {
                self.state.osd_until = None;
                unsafe { let _ = ShowWindow(self.hwnd_osd, SW_HIDE); }
                self.surf_osd.trim_hidden(&self.gpu);
            }
        }
    }

    fn step_app_switcher_anim(&mut self, dt_sec: f32) {
        let mut sw_dirty = self.state.switcher_anim.step(dt_sec);
        if self.state.switcher_pill_x.step(dt_sec) {
            sw_dirty = true;
        }
        if !self.state.switcher_open
            && !self.state.switcher_anim.is_moving()
            && self.state.switcher_anim.value <= 0.02
        {
            if unsafe { IsWindowVisible(self.hwnd_switcher).as_bool() } {
                unsafe { let _ = ShowWindow(self.hwnd_switcher, SW_HIDE); }
                self.surf_switcher.trim_hidden(&self.gpu);
                self.gpu.trim_gpu();
            }
        } else if sw_dirty && self.state.switcher_open {
            self.redraw_app_switcher();
        }
    }

    fn step_launchpad_anim(&mut self, dt_sec: f32, dt_ms: f32) {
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
            if self.state.launchpad_cat_pill_x.is_moving() && self.state.launchpad_cat_pill_x.step(dt_sec) {
                lp_dirty = true;
            }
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
    }

    fn step_dock_anim(&mut self, dt_sec: f32) {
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
            self.hide_dock_show_notch();
        } else if dock_dirty && self.dock_hwnd_visible {
            self.redraw_dock();
        }
    }

    fn step_bloom_anim(&mut self, dt_sec: f32) -> (bool, bool, bool) {
        let mut bloom_notch_animating = false;
        let mut bloom_viz_animating = false;
        let mut bloom_hud_animating = false;
        if !self.state.settings.is_bloom_mode() {
            return (false, false, false);
        }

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

        let notch_dirty = self.state.bloom_notch_w.step(dt_sec)
            | self.state.bloom_notch_h.step(dt_sec)
            | self.state.bloom_notch_r.step(dt_sec);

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

        (bloom_notch_animating, bloom_viz_animating, bloom_hud_animating)
    }

    fn step_music_visualizers(&mut self, dt_sec: f32) -> (bool, bool) {
        let is_widget_on = |wk: WidgetKind| {
            self.state.settings.show_desktop_widgets
                && !self.state.settings.performance_mode
                && self.state.widgets.get(wk).map(|w| w.enabled).unwrap_or(false)
        };
        let music_enabled = is_widget_on(WidgetKind::Music);
        let sp_enabled = is_widget_on(WidgetKind::SpotifyAlbum);
        let ytm_enabled = is_widget_on(WidgetKind::YtmAlbum);
        let wave_playing = music_enabled && self.state.now_playing.is_playing;
        let fullscreen_overlay = self.state.launchpad_open || self.state.overview_open || self.state.mode_wheel_open;
        let mut music_animating = false;
        let cc_music_animating = self.state.cc_open
            && !self.state.settings.performance_mode
            && self.state.now_playing.is_playing;
        if (music_enabled || sp_enabled || ytm_enabled)
            && !self.desktop_covered
            && !self.hidden_for_fullscreen
            && !fullscreen_overlay
        {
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
        (music_animating, cc_music_animating)
    }

    pub(crate) fn drain_share_ipc_queue(&mut self) {
        let reqs = crate::aura_share::poll_share_queue();
        if reqs.is_empty() {
            return;
        }

        for req in reqs {
            if let Some(txt) = req.text.filter(|t| !t.trim().is_empty()) {
                let is_url = txt.trim().starts_with("http://") || txt.trim().starts_with("https://");
                let snippet: String = if txt.chars().count() > 38 {
                    format!("{}…", txt.chars().take(38).collect::<String>())
                } else {
                    txt.clone()
                };
                self.state.share_draft = Some(crate::ui_state::ShareOutgoingDraft {
                    paths: Vec::new(),
                    text: Some(txt),
                    label: format!("{}: {}", if is_url { "Enlace" } else { "Texto" }, snippet),
                    source_app: if req.source_app.is_empty() { "AuraOS".into() } else { req.source_app },
                    created_at: Instant::now(),
                });
                continue;
            }

            let paths: Vec<std::path::PathBuf> = req
                .paths
                .into_iter()
                .map(std::path::PathBuf::from)
                .filter(|p| p.exists())
                .collect();
            if paths.is_empty() {
                continue;
            }

            if paths.len() == 1 {
                if let Some(url) = crate::aura_share::extract_url_from_internet_shortcut(&paths[0]) {
                    let snippet: String = if url.chars().count() > 38 {
                        format!("{}…", url.chars().take(38).collect::<String>())
                    } else {
                        url.clone()
                    };
                    self.state.share_draft = Some(crate::ui_state::ShareOutgoingDraft {
                        paths: Vec::new(),
                        text: Some(url),
                        label: format!("Enlace: {}", snippet),
                        source_app: if req.source_app.is_empty() { "Enlace .url".into() } else { req.source_app },
                        created_at: Instant::now(),
                    });
                    continue;
                }
            }

            // Explorer invokes one command per selected file sequentially; merge within 1800ms!
            let can_merge = self
                .state
                .share_draft
                .as_ref()
                .map(|d| d.text.is_none() && !d.paths.is_empty() && d.created_at.elapsed().as_millis() < 1800)
                .unwrap_or(false);
            if can_merge {
                if let Some(ref mut draft) = self.state.share_draft {
                    for p in paths {
                        if !draft.paths.iter().any(|existing| existing == &p) {
                            draft.paths.push(p);
                        }
                    }
                    draft.label = format_draft_paths_label(&draft.paths);
                    draft.created_at = Instant::now();
                }
            } else {
                let label = format_draft_paths_label(&paths);
                self.state.share_draft = Some(crate::ui_state::ShareOutgoingDraft {
                    paths,
                    text: None,
                    label,
                    source_app: if req.source_app.is_empty() { "AuraOS".into() } else { req.source_app },
                    created_at: Instant::now(),
                });
            }
        }

        if self.state.share_draft.is_some() {
            self.open_share_window();
            self.wake_anim_timer();
        }
    }

    pub(crate) fn tick_fast_120ms(&mut self) {
        self.fast_tick_count = self.fast_tick_count.wrapping_add(1);
        let any_overlay = self.state.overview_open
            || self.state.mode_wheel_open
            || self.state.cc_open
            || self.state.power_open
            || self.state.radio_popover_open
            || self.state.calendar_open
            || self.state.clipboard_open
            || self.state.share_win_open
            || self.state.notify_panel_open
            || self.state.launchpad_open
            || self.state.switcher_open
            || self.state.dock_menu.is_some();

        let mut incoming_notes = Vec::new();
        while let Ok(inc) = self.notify_bridge.rx.try_recv() {
            incoming_notes.push(inc);
        }
        for inc in incoming_notes {
            self.push_notification(inc.app_name, inc.title, inc.body, inc.accent_kind, inc.win_id);
        }

        self.drain_share_ipc_queue();

        let share_events = self.aura_share.poll_events();
        if !share_events.is_empty() {
            self.state.aura_share_snap = self.aura_share.snapshot();
            for sev in share_events {
                match sev {
                    crate::aura_share::ShareUiEvent::OfferArrived(offer) => {
                        let first = offer.files.first().map(|(n, _)| n.as_str()).unwrap_or("Archivo");
                        self.push_notification(
                            "AuraShare".into(),
                            format!("{} ({}) quiere compartir", offer.sender_alias, offer.protocol.label()),
                            format!("{} · {} · Toca Aceptar en AuraShare", first, crate::aura_share::format_bytes_short(offer.total_bytes)),
                            notifications::NotifyKind::System,
                            None,
                        );
                        self.open_share_window();
                    }
                    crate::aura_share::ShareUiEvent::FileSaved { file_name, size, sender_alias, protocol, .. } => {
                        self.state.share_active_peer_id = None;
                        self.state.share_transfer_flash = Some((
                            true,
                            format!("Recibido {file_name} de {sender_alias}"),
                            Instant::now(),
                        ));
                        self.push_notification(
                            "AuraShare".into(),
                            format!("Archivo recibido de {}", sender_alias),
                            format!("{} ({}) vía {}", file_name, crate::aura_share::format_bytes_short(size), protocol.label()),
                            notifications::NotifyKind::System,
                            None,
                        );
                    }
                    crate::aura_share::ShareUiEvent::TextReceived { text, sender_alias, protocol } => {
                        self.state.share_active_peer_id = None;
                        self.state.share_transfer_flash = Some((
                            true,
                            format!("Texto/enlace recibido de {sender_alias}"),
                            Instant::now(),
                        ));
                        self.push_notification(
                            "AuraShare".into(),
                            format!("Texto recibido de {} ({})", sender_alias, protocol.label()),
                            text,
                            notifications::NotifyKind::Message,
                            None,
                        );
                    }
                    crate::aura_share::ShareUiEvent::SendFinished { ok, message, .. } => {
                        self.state.share_active_peer_id = None;
                        self.state.share_transfer_flash = Some((ok, message.clone(), Instant::now()));
                        self.state.cc_status_toast = Some((message.clone(), ok, Instant::now()));
                        self.push_notification(
                            "AuraShare".into(),
                            if ok { "Envío completado".into() } else { "Error al enviar".into() },
                            message,
                            if ok { notifications::NotifyKind::System } else { notifications::NotifyKind::Alert },
                            None,
                        );
                    }
                    crate::aura_share::ShareUiEvent::StateChanged => {}
                }
            }
            if self.state.share_win_open || self.state.share_win_anim.is_moving() {
                self.redraw_share();
            }
            if self.state.cc_open {
                self.redraw_cc();
            }
            if self.state.bloom_notch_open {
                self.sync_bloom_notch_target();
                self.sync_bloom_notch_bounds(true);
            }
        }

        if !self.state.active_banners.is_empty() {
            let now_i = Instant::now();
            let prev_len = self.state.active_banners.len();
            self.state.active_banners.retain(|b| now_i < b.expires_at);
            if self.state.active_banners.len() != prev_len {
                self.sync_notify_banner_window();
            }
        }

        if self.fast_tick_count % 8 == 0 {
            self.hide_idle_overlays_watchdog();
            if !self.hidden_for_fullscreen {
                if self.state.settings.is_bloom_mode() {
                    if self.bloom_notch_hwnd_visible {
                        win32_shell::ensure_topmost(self.hwnd_bloom_notch);
                    }
                } else if self.topbar_hwnd_visible {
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

        let raw_fs = !any_overlay && win32_shell::is_fullscreen_app_active();
        let is_fs = if raw_fs {
            self.fs_exit_misses = 0;
            true
        } else if self.hidden_for_fullscreen && !any_overlay {
            self.fs_exit_misses = self.fs_exit_misses.saturating_add(1);
            self.fs_exit_misses < 2
        } else {
            self.fs_exit_misses = 0;
            false
        };
        hotkey_hook::set_fullscreen_bypass(is_fs);

        if is_fs && !self.hidden_for_fullscreen {
            self.hidden_for_fullscreen = true;
            self.win_events.set_animations_enabled(false);
            self.fs_exit_misses = 0;
            self.top_autohide.force_hide_immediate();
            self.state.dock_menu = None;
            self.state.bloom_notch_open = false;
            self.state.bloom_vol_hud_open = false;
            self.state.bloom_bri_hud_open = false;
            self.state.osd_until = None;
            self.bloom_bottom_edge_since = None;
            self.mouse_in_dock = false;
            self.mouse_in_notch = false;
            self.mouse_in_bloom_notch = false;
            self.mouse_in_bloom_vol = false;
            self.mouse_in_bloom_bri = false;
            self.dock_preview.hide();
            self.hide_chrome_for_fullscreen();
            unsafe {
                let _ = ShowWindow(self.hwnd_notify_panel, SW_HIDE);
                let _ = ShowWindow(self.hwnd_dock_menu, SW_HIDE);
            }
            if self.state.settings.wallpaper_auto_pause {
                self.wallpaper.set_paused(true);
            }
            self.set_fast_timer_ms(200);
            return;
        } else if !is_fs && self.hidden_for_fullscreen {
            self.hidden_for_fullscreen = false;
            self.win_events.set_animations_enabled(!self.state.settings.performance_mode);
            self.fs_exit_misses = 0;
            self.set_fast_timer_ms(120);
            if self.state.settings.is_bloom_mode() {
                self.sync_bloom_corners();
            }
            self.sync_top_surface_after_policy_change();
            if self.state.dock_hidden {
                self.hide_dock_show_notch();
            } else {
                self.show_dock_hide_notch();
            }
            if self.state.settings.wallpaper_auto_pause {
                self.wallpaper.set_paused(self.desktop_covered);
            }
        }

        let eco_mode = self.state.settings.performance_mode
            || matches!(self.state.battery_status, Some((_, false)));
        if self.hidden_for_fullscreen {
            self.hide_chrome_for_fullscreen();
            if self.fast_tick_count % 8 == 0 && self.state.settings.hide_windows_taskbar {
                win32_shell::enforce_taskbar_suppressed();
            }
            self.set_fast_timer_ms(if eco_mode { 500 } else { 200 });
            return;
        }

        self.process_win_events();
        if !eco_mode {
            self.win_events.refresh_foreground_snapshot();
        }

        let in_boot_guard = if let Some(until) = self.boot_guard_until {
            if Instant::now() < until {
                if self.state.settings.hide_windows_taskbar {
                    win32_shell::enforce_taskbar_suppressed();
                }
                true
            } else {
                self.boot_guard_until = None;
                unsafe {
                    let _ = windows::Win32::System::Threading::SetPriorityClass(
                        windows::Win32::System::Threading::GetCurrentProcess(),
                        windows::Win32::System::Threading::NORMAL_PRIORITY_CLASS,
                    );
                }
                false
            }
        } else {
            false
        };

        if self.fast_tick_count % 2 == 0 {
            if !in_boot_guard && self.fast_tick_count % 4 == 0 && self.state.settings.hide_windows_taskbar {
                win32_shell::enforce_taskbar_suppressed();
            }
            let was_covered = self.desktop_covered;
            let covered = !any_overlay && win32_shell::is_any_maximized_window_visible();
            self.desktop_covered = covered;
            if self.state.settings.wallpaper_auto_pause {
                self.wallpaper.set_paused(covered || is_fs);
            }
            if was_covered && !covered && self.state.settings.show_desktop_widgets {
                let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
                self.last_clock_widget_min = (st.wHour as u32) * 60 + (st.wMinute as u32);
                self.redraw_widget(WidgetKind::Clock);
                self.redraw_widget(WidgetKind::Weather);
                self.redraw_widget(WidgetKind::Monitor);
            }
        }

        // Fast foreground sync preserving active_user_hwnd across AuraOS overlays!
        if self.refresh_active_user_hwnd() {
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

        if self.dock_preview.visible && !in_dock_tight && !in_preview && !self.mouse_in_dock {
            self.dock_preview.hide();
        }

        let has_visible_app = self.state.open_windows.iter().any(|w| !w.is_minimized);
        let on_desktop = !has_visible_app;

        // Unified TopBarAutoHide state machine for BOTH Bloom Notch & Classic Topbar!
        if let Some(pu) = self.state.bloom_notch_peek_until {
            if Instant::now() >= pu {
                self.state.bloom_notch_peek_until = None;
            }
        }
        let banner_active = ui_bloom_notch::has_fresh_banner(&self.state)
            || (self.state.settings.bloom_agent_alerts && self.state.bloom_agents.active.is_some());
        let cursor_inside_top_surface = if !self.top_autohide.is_revealed() {
            false
        } else if is_bloom {
            let (bx, by, bw, bh) = self.bloom_notch_geo;
            self.mouse_in_bloom_notch
                || (self.bloom_notch_hwnd_visible && cx >= bx && cx <= bx + bw && cy >= by && cy <= by + bh)
        } else {
            self.topbar_hwnd_visible && cy >= 0 && cy <= crate::ui_topbar::TOPBAR_HEIGHT as i32
        };
        let top_input = crate::shell_autohide::AutoHideInput {
            cursor_x: cx,
            cursor_y: cy,
            screen_w: self.screen_w,
            fullscreen_active: false,
            panel_open: any_overlay || self.state.bloom_notch_open,
            banner_active,
            cursor_inside_surface: cursor_inside_top_surface,
            on_desktop,
            desktop_covered: self.desktop_covered,
            bloom_trigger_half_w: (self.bloom_notch_geo.2 / 2).max(220),
        };
        let top_changed = self.top_autohide.update(&top_input);
        if top_changed || self.top_autohide.is_animating() {
            self.wake_anim_timer();
            self.sync_top_surface_reveal(false);
        }

        if is_bloom {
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
                    let bot_dwell_ok = self
                        .bloom_bottom_edge_since
                        .map(|t| t.elapsed().as_millis() >= self.state.settings.bloom_dock_edge_delay_ms as u128)
                        .unwrap_or(false);
                    let active_edge = in_notch || in_dock_tight || in_preview || self.mouse_in_dock || self.mouse_in_notch || bot_dwell_ok;
                    if dmode == "peek" {
                        if active_edge {
                            self.last_dock_hover_exit = Instant::now();
                            false
                        } else {
                            self.state.dock_hidden || self.last_dock_hover_exit.elapsed().as_millis() >= 340
                        }
                    } else if on_desktop {
                        false
                    } else if active_edge {
                        self.last_dock_hover_exit = Instant::now();
                        false
                    } else {
                        self.state.dock_hidden || self.last_dock_hover_exit.elapsed().as_millis() >= 340
                    }
                }
            }
        } else if !self.state.settings.dock_auto_hide || any_overlay || on_desktop {
            false
        } else if in_notch || in_dock_tight || in_preview || self.mouse_in_dock || self.mouse_in_notch {
            self.last_dock_hover_exit = Instant::now();
            false
        } else {
            self.state.dock_hidden || self.last_dock_hover_exit.elapsed().as_millis() >= 340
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

        let mut desired_fast = if cy <= 12
            || self.top_autohide.is_dwelling()
            || self.top_autohide.is_animating()
        {
            32
        } else if self.desktop_covered
            && !any_overlay
            && !in_dock_tight
            && !in_notch
            && !in_preview
            && !self.state.dock_reveal.is_moving()
        {
            if cy > 12 && cy < self.screen_h - 12 && cx > 12 && cx < self.screen_w - 12 {
                if eco_mode { 450 } else { 350 }
            } else {
                260
            }
        } else if eco_mode && !any_overlay && !in_dock_tight && !in_notch && !in_preview {
            300
        } else {
            120
        };
        if in_boot_guard {
            desired_fast = desired_fast.min(60);
        }
        self.set_fast_timer_ms(desired_fast);
    }

    pub(crate) fn process_win_events(&mut self) {
        use crate::win_events::ShellWinEventKind;
        let events = self.win_events.drain_events();
        if events.is_empty() {
            return;
        }
        let allow_anims = !self.state.settings.performance_mode && !self.hidden_for_fullscreen;
        let mut windows_changed = false;
        for ev in events {
            match ev.kind {
                ShellWinEventKind::Foreground => {
                    let _ = self.refresh_active_user_hwnd();
                    if self.state.settings.show_desktop_widgets && !self.desktop_covered {
                        self.ensure_widgets_above_desktop();
                    }
                }
                ShellWinEventKind::DesktopForeground => {
                    self.ensure_widgets_above_desktop();
                }
                ShellWinEventKind::MinimizeStart => {
                    windows_changed = true;
                    if allow_anims {
                        if !self.state.open_windows.iter().any(|w| w.hwnd == ev.hwnd) {
                            self.state.open_windows = win32_shell::get_open_user_windows();
                        }
                        let fallback = self.win_events.take_snapshot(ev.hwnd);
                        let (gx, gy) = self.dock_icon_center_for(ev.hwnd);
                        let is_left = self.dock_is_left_effective();
                        if self.genie.start_minimize_from_hook(
                            &self.gpu,
                            ev.hwnd,
                            gx,
                            gy,
                            is_left,
                            fallback,
                        ) {
                            self.wake_anim_timer();
                        }
                    } else {
                        crate::genie::set_dwm_transitions_disabled(HWND(ev.hwnd as *mut _), false);
                    }
                }
                ShellWinEventKind::MinimizeEnd => {
                    windows_changed = true;
                    if allow_anims {
                        let hw = HWND(ev.hwnd as *mut _);
                        let already_restored = unsafe { !IsIconic(hw).as_bool() };
                        if already_restored
                            && self.genie.has_cached_snapshot(ev.hwnd)
                            && !self.genie.is_animating_hwnd(ev.hwnd)
                        {
                            if self.window_anims.start_open(&self.gpu, ev.hwnd) {
                                self.wake_anim_timer();
                            }
                        }
                        let _ = self.win_events.cache_snapshot(ev.hwnd);
                    }
                }
                ShellWinEventKind::WindowShow => {
                    windows_changed = true;
                    if allow_anims {
                        let already_open = self
                            .state
                            .open_windows
                            .iter()
                            .any(|w| w.hwnd == ev.hwnd && !w.is_minimized);
                        if !already_open && self.window_anims.start_open(&self.gpu, ev.hwnd) {
                            self.wake_anim_timer();
                        }
                        let _ = self.win_events.cache_snapshot(ev.hwnd);
                    }
                }
                ShellWinEventKind::WindowHide | ShellWinEventKind::WindowDestroy => {
                    windows_changed = true;
                    if allow_anims {
                        if let Some((rc, w, h, bgra)) = self.win_events.take_snapshot(ev.hwnd) {
                            if self
                                .window_anims
                                .start_close_with_snapshot(&self.gpu, ev.hwnd, rc, w, h, bgra)
                            {
                                self.wake_anim_timer();
                            }
                        }
                    }
                }
            }
        }
        if windows_changed {
            self.state.open_windows = win32_shell::get_open_user_windows();
            if self.state.settings.hide_windows_taskbar {
                win32_shell::sweep_stranded_minimized_windows();
            }
        }
    }

    pub(crate) fn tick_slow_1s(&mut self) {
        let mut weather_changed = false;
        if let Some(rx) = &self.weather_rx {
            if let Ok(w) = rx.try_recv() {
                if w.loaded || !w.city.trim().is_empty() || !self.state.weather.loaded {
                    self.state.weather = w;
                    weather_changed = true;
                }
                self.weather_rx = None;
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
        let any_overlay_open = self.state.overview_open
            || self.state.mode_wheel_open
            || self.state.cc_open
            || self.state.power_open
            || self.state.radio_popover_open
            || self.state.calendar_open
            || self.state.clipboard_open
            || self.state.share_win_open
            || self.state.notify_panel_open
            || self.state.launchpad_open
            || self.state.switcher_open
            || self.state.dock_menu.is_some();

        let (ru, rt_gb, rp) = system::get_ram_stats();
        self.state.ram_used_gb = ru;
        self.state.ram_total_gb = rt_gb;
        self.state.ram_pct = rp;
        if !self.hidden_for_fullscreen {
            self.state.active_window_label = win32_shell::get_active_window_label();
            self.refresh_active_user_hwnd();
        }
        self.state.keyboard_lang = win32_shell::get_keyboard_layout_short();
        let eco_mode = self.state.settings.performance_mode
            || matches!(self.state.battery_status, Some((_, false)));
        let trim_mod = if eco_mode { 120 } else { 180 };
        self.slow_tick_count = self.slow_tick_count.wrapping_add(1);
        if self.slow_tick_count == 6 || (!any_overlay_open && self.slow_tick_count % trim_mod == 0) {
            self.gpu.trim_gpu();
            if self.slow_tick_count > 6 {
                self.gpu.purge_heavy_image_cache();
            }
            self.win_events.prune_stale_snapshots();
            win32_shell::trim_own_working_set();
        }
        if self.slow_tick_count % 10 == 1 {
            self.state.battery_status = win32_shell::get_battery_status();
            self.state.uptime_label = win32_shell::get_uptime_short();
        }
        self.wallpaper.check_worker_health(&mut self.gpu);

        if !self.hidden_for_fullscreen {
            self.poll_clipboard_history();
        }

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

        let needs_weather_retry = (!self.state.weather.loaded || self.state.weather.city.trim().is_empty())
            && self.state.radios.has_internet
            && self.slow_tick_count > 0
            && self.slow_tick_count % 20 == 5;
        if (needs_weather_retry || (self.slow_tick_count > 0 && self.slow_tick_count % 900 == 0))
            && self.weather_rx.is_none()
        {
            self.spawn_weather_refresh();
        }

        let dock_changed = if self.hidden_for_fullscreen {
            false
        } else {
            let poll_mod = if self.desktop_covered && !self.state.overview_open && !self.dock_hwnd_visible {
                5
            } else {
                3
            };
            if self.slow_tick_count % poll_mod != 0 {
                false
            } else {
                let new_wins = win32_shell::get_open_user_windows();
                let ch = new_wins.len() != self.state.open_windows.len()
                    || new_wins
                        .iter()
                        .zip(self.state.open_windows.iter())
                        .any(|(a, b)| a.hwnd != b.hwnd || a.is_active != b.is_active);
                self.state.open_windows = new_wins;
                ch
            }
        };

        if !self.hidden_for_fullscreen
            && !self.state.settings.performance_mode
            && self.state.settings.style_windows_apps
            && (dock_changed || self.slow_tick_count % 12 == 0)
        {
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
                battery_status: self.state.battery_status,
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
        if self.state.settings.show_desktop_widgets && !self.desktop_covered {
            let widget_min_changed = cur_min != self.last_clock_widget_min;
            if widget_min_changed || weather_changed {
                self.last_clock_widget_min = cur_min;
                self.redraw_widget(WidgetKind::Clock);
            }
            if weather_changed {
                self.redraw_widget(WidgetKind::Weather);
            }
            if !eco_mode || self.slow_tick_count % 3 == 0 {
                self.redraw_widget(WidgetKind::Monitor);
            }
            if self.state.now_playing.is_playing && self.state.now_playing.has_timeline {
                self.redraw_widget(WidgetKind::Music);
            }
            if self.state.spotify_media.is_playing && self.state.spotify_media.has_timeline {
                self.redraw_widget(WidgetKind::SpotifyAlbum);
            }
            if self.state.ytm_media.is_playing && self.state.ytm_media.has_timeline {
                self.redraw_widget(WidgetKind::YtmAlbum);
            }
            if self.state.active_user_hwnd != self.last_fg_hwnd_seen && self.dragging_widget.is_none() {
                self.last_fg_hwnd_seen = self.state.active_user_hwnd;
                self.ensure_widgets_above_desktop();
            }
        }
    }
}

fn media_changed(prev: &NowPlaying, next: &NowPlaying, check_active: bool) -> bool {
    prev.title != next.title
        || prev.artist != next.artist
        || prev.album != next.album
        || prev.is_playing != next.is_playing
        || (check_active && prev.active != next.active)
        || prev.has_timeline != next.has_timeline
        || prev.cover_path != next.cover_path
        || (prev.live_position_sec() - next.position_sec).abs() > 1.8
}

fn format_draft_paths_label(paths: &[std::path::PathBuf]) -> String {
    let first_name = paths
        .first()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("Elemento");
    if paths.len() == 1 {
        if paths[0].is_dir() {
            format!("Carpeta: {} (ZIP)", first_name)
        } else {
            first_name.to_string()
        }
    } else {
        format!("{} elementos ({} +{})", paths.len(), first_name, paths.len() - 1)
    }
}
