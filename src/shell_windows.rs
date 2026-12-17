//! Window management, Z-order, visibility, bounds sync, overlay orchestration,
//! magnetic widget layout, and unified Genie / active-HWND helpers for AuraShell.

use crate::agent_bridge;
use crate::models::*;
use crate::motion::CubicBezier;
use crate::notifications;
use crate::renderer::WindowSurface;
use crate::telemetry_worker::TelemetryCmd;
use crate::ui_aurashare::{self, SHARE_HEIGHT, SHARE_WIDTH};
use crate::ui_calendar::{CAL_HEIGHT, CAL_WIDTH};
use crate::ui_clipboard::{ClipItem, CLIP_HEIGHT, CLIP_WIDTH, OSD_HEIGHT, OSD_WIDTH};
use crate::ui_control_center::{CC_MAX_H, CC_WIDTH};
use crate::ui_notifications::{banners_window_height, NOTIFY_BANNER_W, NOTIFY_PANEL_H, NOTIFY_PANEL_W};
use crate::ui_power_menu::{POWER_MENU_H, POWER_MENU_W};
use crate::ui_state::HitRegion;
use crate::ui_topbar::TOPBAR_HEIGHT;
use crate::ui_widgets::widget_window_dims;
use crate::{
    ui_app_switcher, ui_bloom_dock, ui_bloom_hud, ui_bloom_notch, ui_calendar, ui_clipboard,
    ui_control_center, ui_dock, ui_launchpad, ui_mode_wheel, ui_notifications, ui_overview,
    ui_power_menu, ui_state, ui_topbar, ui_widgets, win32_shell, window_styler, ShellRuntime,
    WinKind,
};
use std::time::Instant;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    SetWindowPos, ShowWindow, HWND_BOTTOM, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE,
};

#[inline]
pub(crate) fn is_own_process_hwnd(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid != 0 && pid == std::process::id()
}

#[inline]
pub(crate) fn is_valid_user_hwnd(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 {
        return false;
    }
    let hw = HWND(hwnd_raw as *mut _);
    if is_own_process_hwnd(hw) {
        return false;
    }
    unsafe {
        IsWindow(hw).as_bool() && IsWindowVisible(hw).as_bool() && !IsIconic(hw).as_bool()
    }
}

pub(crate) fn launch_aura_lock_with_boot(boot_lock: bool) {
    if win32_shell::is_aura_lock_active() {
        return;
    }
    if boot_lock {
        if let Some(exe) = win32_shell::resolve_aura_app_path("AuraLock.exe") {
            let _ = std::process::Command::new(exe).arg("--boot-lock").spawn();
            return;
        }
    }
    win32_shell::launch_aura_lock();
}

#[inline]
pub(crate) fn build_top_autohide_config(settings: &ShellSettings) -> crate::shell_autohide::TopBarAutoHideConfig {
    if settings.is_bloom_mode() {
        crate::shell_autohide::TopBarAutoHideConfig::for_bloom_notch(
            &settings.bloom_notch_mode,
            settings.top_edge_trigger_px,
            settings.bloom_notch_edge_delay_ms,
        )
    } else {
        crate::shell_autohide::TopBarAutoHideConfig::for_classic_topbar(
            settings.topbar_auto_hide,
            settings.top_edge_trigger_px,
            settings.bloom_notch_edge_delay_ms,
        )
    }
}

#[inline]
fn hide_and_trim(hw: HWND, surf: &mut WindowSurface, gpu: &crate::renderer::GpuEngine) {
    unsafe {
        let _ = ShowWindow(hw, SW_HIDE);
    }
    surf.trim_hidden(gpu);
}

#[inline]
fn hide_if_visible_and_trim(hw: HWND, surf: &mut WindowSurface, gpu: &crate::renderer::GpuEngine) -> bool {
    unsafe {
        if IsWindowVisible(hw).as_bool() {
            let _ = ShowWindow(hw, SW_HIDE);
            surf.trim_hidden(gpu);
            return true;
        }
    }
    false
}

impl ShellRuntime {
    pub(crate) fn kind_of(&self, hwnd: HWND) -> Option<WinKind> {
        if hwnd == self.hwnd_topbar { return Some(WinKind::TopBar); }
        if hwnd == self.hwnd_dock { return Some(WinKind::Dock); }
        if hwnd == self.hwnd_notch { return Some(WinKind::DockNotch); }
        if hwnd == self.hwnd_bloom_notch { return Some(WinKind::BloomNotch); }
        if hwnd == self.hwnd_bloom_vol_hud { return Some(WinKind::BloomVolHud); }
        if hwnd == self.hwnd_bloom_bri_hud { return Some(WinKind::BloomBriHud); }
        if hwnd == self.hwnd_bloom_corner_l || hwnd == self.hwnd_bloom_corner_r {
            return Some(WinKind::BloomCorners);
        }
        if hwnd == self.hwnd_dock_menu { return Some(WinKind::DockMenu); }
        if hwnd == self.hwnd_cc { return Some(WinKind::ControlCenter); }
        if hwnd == self.hwnd_power { return Some(WinKind::PowerMenu); }
        if hwnd == self.hwnd_radio_popover { return Some(WinKind::RadioPopover); }
        if hwnd == self.hwnd_calendar { return Some(WinKind::Calendar); }
        if hwnd == self.hwnd_clipboard { return Some(WinKind::Clipboard); }
        if hwnd == self.hwnd_share { return Some(WinKind::AuraShare); }
        if hwnd == self.hwnd_osd { return Some(WinKind::VolumeOsd); }
        if hwnd == self.hwnd_notify { return Some(WinKind::NotifyBanner); }
        if hwnd == self.hwnd_notify_panel { return Some(WinKind::NotifyPanel); }
        if hwnd == self.hwnd_launchpad { return Some(WinKind::Launchpad); }
        if hwnd == self.hwnd_overview { return Some(WinKind::Overview); }
        if hwnd == self.hwnd_mode_wheel { return Some(WinKind::ModeWheel); }
        if hwnd == self.hwnd_switcher { return Some(WinKind::AppSwitcher); }
        self.widget_wins
            .iter()
            .find(|w| w.hwnd == hwnd)
            .map(|w| WinKind::Widget(w.kind))
    }

    pub(crate) fn hits_for(&self, kind: WinKind) -> &[HitRegion] {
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
            WinKind::RadioPopover => &self.hits_radio_popover,
            WinKind::Calendar => &self.hits_calendar,
            WinKind::Clipboard => &self.hits_clipboard,
            WinKind::AuraShare => &self.hits_share,
            WinKind::Launchpad => &self.hits_launchpad,
            WinKind::Overview => &self.hits_overview,
            WinKind::AppSwitcher => &self.hits_switcher,
            WinKind::Widget(wk) => self
                .widget_wins
                .iter()
                .find(|w| w.kind == wk)
                .map(|w| w.hits.as_slice())
                .unwrap_or(&[]),
        }
    }

    pub(crate) fn redraw(&mut self, kind: WinKind) {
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
            WinKind::RadioPopover => self.redraw_radio_popover(),
            WinKind::Calendar => self.redraw_calendar(),
            WinKind::Clipboard => self.redraw_clipboard(),
            WinKind::AuraShare => self.redraw_share(),
            WinKind::VolumeOsd => self.redraw_osd(),
            WinKind::NotifyBanner => self.redraw_notify(),
            WinKind::NotifyPanel => self.redraw_notify_panel(),
            WinKind::Launchpad => self.redraw_launchpad(),
            WinKind::Overview => self.redraw_overview(),
            WinKind::ModeWheel => self.redraw_mode_wheel(),
            WinKind::AppSwitcher => self.redraw_app_switcher(),
            WinKind::Widget(wk) => self.redraw_widget(wk),
        }
    }

    #[inline]
    pub(crate) fn top_reserved_px(&self) -> i32 {
        if self.state.settings.is_bloom_mode() || self.state.settings.topbar_auto_hide {
            0
        } else {
            TOPBAR_HEIGHT as i32
        }
    }

    #[inline]
    pub(crate) fn dock_is_left_effective(&self) -> bool {
        !self.state.settings.is_bloom_mode()
            && !self.state.settings.dock_position.eq_ignore_ascii_case("Bottom")
    }

    /// Updates `state.active_user_hwnd` without overwriting it with 0 while an AuraOS shell window
    /// (such as Bloom Notch, TopBar, or Control Center) temporarily holds foreground focus.
    pub(crate) fn refresh_active_user_hwnd(&mut self) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        if !fg.is_invalid() && is_own_process_hwnd(fg) {
            if self.state.active_user_hwnd != 0 && !is_valid_user_hwnd(self.state.active_user_hwnd) {
                self.state.active_user_hwnd = 0;
                return true;
            }
            return false;
        }
        let cur_fg = win32_shell::get_active_user_hwnd();
        if cur_fg != self.state.active_user_hwnd {
            self.state.active_user_hwnd = cur_fg;
            return true;
        }
        false
    }

    /// Resolves the target HWND for topbar/notch traffic-light actions, guarding against
    /// AuraOS shell HWNDs and stale zeroed `active_user_hwnd`.
    pub(crate) fn resolve_traffic_light_target(&mut self) -> isize {
        if is_valid_user_hwnd(self.state.active_user_hwnd) {
            return self.state.active_user_hwnd;
        }
        let cur_fg = win32_shell::get_active_user_hwnd();
        if is_valid_user_hwnd(cur_fg) {
            self.state.active_user_hwnd = cur_fg;
            return cur_fg;
        }
        let fg = unsafe { GetForegroundWindow() };
        if is_own_process_hwnd(fg) {
            if let Some(w) = self
                .state
                .open_windows
                .iter()
                .find(|w| !w.is_minimized && is_valid_user_hwnd(w.hwnd))
            {
                self.state.active_user_hwnd = w.hwnd;
                return w.hwnd;
            }
        }
        0
    }

    /// Computes valid screen-space dock icon coordinates for Genie minimize/restore across
    /// BOTH Bloom Dock and Classic Aura Dock (even when `dock_geo` is empty or dock is hidden).
    pub(crate) fn dock_icon_center_for(&self, target_hwnd: isize) -> (f32, f32) {
        let is_left = self.dock_is_left_effective();
        let is_bloom = self.state.settings.is_bloom_mode();
        let geo = if (!is_bloom || self.dock_hwnd_visible) && self.dock_geo.2 >= 40 && self.dock_geo.3 >= 40 {
            self.dock_geo
        } else if is_bloom {
            ui_bloom_dock::bloom_dock_geometry(
                &self.state,
                self.screen_w,
                self.screen_h,
                self.state.bloom_dock_adaptive_t.value,
            )
        } else {
            ui_dock::dock_tight_geometry(&self.state, self.screen_w, self.screen_h, is_left)
        };
        if is_bloom {
            ui_bloom_dock::bloom_dock_icon_screen_center(&self.state, geo, target_hwnd)
        } else {
            ui_dock::dock_icon_screen_center(&self.state, geo, is_left, target_hwnd)
        }
    }

    /// Unified Genie minimize dispatcher used by traffic lights, Dock clicks, and Win32 events.
    pub(crate) fn start_genie_minimize_for(&mut self, target_hwnd: isize) {
        if target_hwnd == 0 || is_own_process_hwnd(HWND(target_hwnd as *mut _)) {
            return;
        }
        self.win_events.mark_aura_animating(target_hwnd);
        if !self.state.settings.performance_mode {
            if !self.state.open_windows.iter().any(|w| w.hwnd == target_hwnd) {
                self.state.open_windows = win32_shell::get_open_user_windows();
            }
            let is_left = self.dock_is_left_effective();
            let (gx, gy) = self.dock_icon_center_for(target_hwnd);
            if !self.genie.has_cached_snapshot(target_hwnd) {
                if let Some((rc, bw, bh, bgra)) = self.win_events.get_snapshot(target_hwnd) {
                    self.genie.store_snapshot(target_hwnd, rc, bw, bh, bgra);
                }
            }
            self.genie.start_minimize(&self.gpu, target_hwnd, gx, gy, is_left);
            self.wake_anim_timer();
        } else {
            window_styler::minimize_active_window(target_hwnd);
        }
    }

    /// Unified smooth window close dispatcher (GPU close animation + WM_CLOSE, zero double-hook).
    pub(crate) fn close_window_with_anim(&mut self, target_hwnd: isize) {
        if target_hwnd == 0 || is_own_process_hwnd(HWND(target_hwnd as *mut _)) {
            return;
        }
        self.win_events.mark_aura_animating(target_hwnd);
        if !self.state.settings.performance_mode && !self.hidden_for_fullscreen {
            let started = if self.window_anims.start_close(&self.gpu, target_hwnd) {
                true
            } else if let Some((rc, w, h, bgra)) = self.win_events.take_snapshot(target_hwnd) {
                self.window_anims.start_close_with_snapshot(&self.gpu, target_hwnd, rc, w, h, bgra)
            } else {
                false
            };
            if started {
                self.wake_anim_timer();
            }
        }
        window_styler::close_active_window(target_hwnd);
    }

    pub(crate) fn sync_top_surface_after_policy_change(&mut self) {
        self.top_autohide.set_config(build_top_autohide_config(&self.state.settings));
        self.topbar_geo = (0, 0, 0, 0);
        self.sync_top_surface_reveal(true);
    }

    pub(crate) fn sync_top_surface_reveal(&mut self, force_redraw: bool) {
        if self.hidden_for_fullscreen {
            return;
        }
        let reveal = self.top_autohide.reveal_value();
        let should_hide = self.top_autohide.should_hide_hwnd();
        if self.state.settings.is_bloom_mode() {
            self.state.bloom_notch_hidden = !self.top_autohide.is_revealed();
            if should_hide {
                if self.bloom_notch_hwnd_visible || self.bloom_notch_geo != (0, 0, 0, 0) {
                    hide_and_trim(self.hwnd_bloom_notch, &mut self.surf_bloom_notch, &self.gpu);
                    self.bloom_notch_hwnd_visible = false;
                    self.bloom_notch_geo = (0, 0, 0, 0);
                }
            } else {
                if !self.bloom_notch_hwnd_visible {
                    unsafe { let _ = ShowWindow(self.hwnd_bloom_notch, SW_SHOWNOACTIVATE); }
                    win32_shell::ensure_topmost(self.hwnd_bloom_notch);
                    self.bloom_notch_hwnd_visible = true;
                }
                self.sync_bloom_notch_bounds(force_redraw);
            }
        } else if should_hide {
            if self.topbar_hwnd_visible || self.topbar_geo != (0, 0, 0, 0) {
                hide_and_trim(self.hwnd_topbar, &mut self.surf_topbar, &self.gpu);
                self.topbar_hwnd_visible = false;
                self.topbar_geo = (0, 0, 0, 0);
            }
        } else {
            let geo = ui_topbar::topbar_window_rect(self.screen_w, reveal);
            if geo != self.topbar_geo {
                self.topbar_geo = geo;
                let (tx, ty, tw, th) = geo;
                unsafe {
                    let _ = SetWindowPos(self.hwnd_topbar, HWND_TOPMOST, tx, ty, tw, th, SWP_NOACTIVATE);
                }
                self.surf_topbar.ensure_size(&self.gpu, tw.max(2) as u32, th.max(2) as u32);
                self.redraw_topbar();
            } else if force_redraw {
                self.redraw_topbar();
            }
            if !self.topbar_hwnd_visible {
                unsafe { let _ = ShowWindow(self.hwnd_topbar, SW_SHOWNOACTIVATE); }
                win32_shell::ensure_topmost(self.hwnd_topbar);
                self.topbar_hwnd_visible = true;
            }
        }
    }

    pub(crate) fn sync_bloom_notch_target(&mut self) {
        let (tw, th, tr) = ui_bloom_notch::target_notch_dims(&self.state);
        self.state.bloom_notch_w.set_target(tw);
        self.state.bloom_notch_h.set_target(th);
        self.state.bloom_notch_r.set_target(tr);
        self.wake_anim_timer();
    }

    pub(crate) fn sync_bloom_notch_bounds(&mut self, force_redraw: bool) {
        if self.hidden_for_fullscreen {
            return;
        }
        let reveal = self.top_autohide.reveal_value();
        let geo = ui_bloom_notch::notch_window_rect_with_reveal(&self.state, self.screen_w, reveal);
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

    pub(crate) fn redraw_bloom_notch(&mut self) {
        let w = self.surf_bloom_notch.width as f32;
        let h = self.surf_bloom_notch.height as f32;
        let reveal = self.top_autohide.reveal_value();
        let state = &self.state;
        let hits = &mut self.hits_bloom_notch;
        self.surf_bloom_notch.draw(&mut self.gpu, |ctx| {
            ui_bloom_notch::render_bloom_notch_with_reveal(ctx, state, w, h, reveal, hits);
        });
    }

    pub(crate) fn redraw_bloom_vol_hud(&mut self) {
        let w = self.surf_bloom_vol_hud.width as f32;
        let h = self.surf_bloom_vol_hud.height as f32;
        let state = &self.state;
        let hits = &mut self.hits_bloom_vol_hud;
        self.surf_bloom_vol_hud.draw(&mut self.gpu, |ctx| {
            ui_bloom_hud::render_bloom_vol_hud(ctx, state, w, h, hits);
        });
    }

    pub(crate) fn redraw_bloom_bri_hud(&mut self) {
        let w = self.surf_bloom_bri_hud.width as f32;
        let h = self.surf_bloom_bri_hud.height as f32;
        let state = &self.state;
        let hits = &mut self.hits_bloom_bri_hud;
        self.surf_bloom_bri_hud.draw(&mut self.gpu, |ctx| {
            ui_bloom_hud::render_bloom_bri_hud(ctx, state, w, h, hits);
        });
    }

    pub(crate) fn redraw_bloom_corners(&mut self) {
        let lw = self.surf_bloom_corner_l.width as f32;
        let rw = self.surf_bloom_corner_r.width as f32;
        self.surf_bloom_corner_l.draw(&mut self.gpu, |ctx| ui_bloom_hud::render_bloom_corner(ctx, lw, false));
        self.surf_bloom_corner_r.draw(&mut self.gpu, |ctx| ui_bloom_hud::render_bloom_corner(ctx, rw, true));
    }

    pub(crate) fn sync_bloom_corners(&mut self) {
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
            hide_and_trim(self.hwnd_bloom_corner_l, &mut self.surf_bloom_corner_l, &self.gpu);
            hide_and_trim(self.hwnd_bloom_corner_r, &mut self.surf_bloom_corner_r, &self.gpu);
            self.bloom_corners_visible = false;
        }
    }

    pub(crate) fn open_bloom_notch(&mut self, panel: Option<ui_state::BloomNotchPanel>) {
        if self.hidden_for_fullscreen {
            return;
        }
        self.close_dock_menu();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_radio_popover();
        self.close_calendar();
        self.close_clipboard();
        self.close_share_window();
        self.close_notify_panel();
        self.close_launchpad();
        if let Some(p) = panel {
            self.state.bloom_notch_panel = p;
        }
        self.state.bloom_notch_open = true;
        self.state.bloom_notch_hidden = false;
        let _ = self.telemetry.tx.send(TelemetryCmd::RefreshControlCenter);
        self.refresh_radio_previews_if_stale();
        self.top_autohide.force_reveal(Instant::now());
        self.sync_bloom_notch_target();
        self.sync_bloom_notch_bounds(true);
        if !self.bloom_notch_hwnd_visible && !self.hidden_for_fullscreen {
            unsafe { let _ = ShowWindow(self.hwnd_bloom_notch, SW_SHOWNOACTIVATE); }
            self.bloom_notch_hwnd_visible = true;
        }
        win32_shell::bring_to_front(self.hwnd_bloom_notch);
    }

    pub(crate) fn close_bloom_notch(&mut self) {
        if !self.state.bloom_notch_open {
            return;
        }
        self.state.bloom_notch_open = false;
        self.state.bloom_notch_last_closed = Some(Instant::now());
        self.sync_bloom_notch_target();
        self.redraw_bloom_notch();
    }

    pub(crate) fn show_bloom_vol_hud(&mut self, open_mixer: bool) {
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

    pub(crate) fn show_bloom_bri_hud(&mut self) {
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

    pub(crate) fn apply_ui_shell_style(&mut self) {
        let is_bloom = self.state.settings.is_bloom_mode();
        self.dock_geo = (0, 0, 0, 0);
        let is_left = self.dock_is_left_effective();
        let (nx, ny, nw, nh) = ui_dock::notch_geometry(self.screen_w, self.screen_h, is_left);
        unsafe {
            let _ = SetWindowPos(self.hwnd_notch, HWND_TOPMOST, nx, ny, nw, nh, SWP_NOACTIVATE);
        }
        self.surf_notch.resize(&self.gpu, nw as u32, nh as u32);
        self.redraw_notch();

        self.top_autohide.set_config(build_top_autohide_config(&self.state.settings));
        self.topbar_geo = (0, 0, 0, 0);

        if is_bloom {
            win32_shell::unregister_top_appbar();
            win32_shell::apply_full_work_area(0, self.state.settings.hide_windows_taskbar);
            win32_shell::refresh_maximized_windows();
            unsafe {
                let _ = ShowWindow(self.hwnd_topbar, SW_HIDE);
            }
            self.topbar_hwnd_visible = false;
            if self.notify_visible {
                hide_and_trim(self.hwnd_notify, &mut self.surf_notify, &self.gpu);
                self.notify_visible = false;
            }
            self.state.bloom_notch_hidden = !self.top_autohide.is_revealed();
            let (tw, th, tr) = ui_bloom_notch::target_notch_dims(&self.state);
            self.state.bloom_notch_w.snap(tw);
            self.state.bloom_notch_h.snap(th);
            self.state.bloom_notch_r.snap(tr);
            self.bloom_notch_geo = (0, 0, 0, 0);
            self.sync_bloom_notch_bounds(true);
            if !self.hidden_for_fullscreen && !self.top_autohide.should_hide_hwnd() {
                unsafe { let _ = ShowWindow(self.hwnd_bloom_notch, SW_SHOWNOACTIVATE); }
                win32_shell::ensure_topmost(self.hwnd_bloom_notch);
                self.bloom_notch_hwnd_visible = true;
            } else {
                unsafe { let _ = ShowWindow(self.hwnd_bloom_notch, SW_HIDE); }
                self.bloom_notch_hwnd_visible = false;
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
            hide_and_trim(self.hwnd_bloom_notch, &mut self.surf_bloom_notch, &self.gpu);
            hide_and_trim(self.hwnd_bloom_vol_hud, &mut self.surf_bloom_vol_hud, &self.gpu);
            hide_and_trim(self.hwnd_bloom_bri_hud, &mut self.surf_bloom_bri_hud, &self.gpu);
            self.bloom_notch_hwnd_visible = false;
            self.bloom_vol_hud_hwnd_visible = false;
            self.bloom_bri_hud_hwnd_visible = false;
            self.sync_bloom_corners();

            if self.state.settings.topbar_auto_hide {
                win32_shell::unregister_top_appbar();
                win32_shell::apply_full_work_area(0, self.state.settings.hide_windows_taskbar);
                win32_shell::refresh_maximized_windows();
            } else {
                let _ = win32_shell::register_top_appbar(self.hwnd_topbar, self.screen_w, TOPBAR_HEIGHT as i32);
                win32_shell::apply_full_work_area(TOPBAR_HEIGHT as i32, self.state.settings.hide_windows_taskbar);
                win32_shell::refresh_maximized_windows();
                self.top_autohide.reveal.snap(1.0);
            }
            self.sync_dock_tight_bounds();
            self.sync_top_surface_reveal(true);
            self.redraw_dock();
            if !self.hidden_for_fullscreen {
                if self.state.dock_hidden {
                    self.hide_dock_show_notch();
                } else {
                    self.show_dock_hide_notch();
                }
            }
        }
        self.wake_anim_timer();
    }

    pub(crate) fn redraw_dock_menu(&mut self) {
        let w = self.surf_dock_menu.width as f32;
        let h = self.surf_dock_menu.height as f32;
        let state = &self.state;
        let hits = &mut self.hits_dock_menu;
        self.surf_dock_menu.draw(&mut self.gpu, |ctx| {
            ui_dock::render_dock_context_menu(ctx, state, w, h, hits);
        });
    }

    pub(crate) fn redraw_mode_wheel(&mut self) {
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

    pub(crate) fn redraw_topbar(&mut self) {
        let w = self.surf_topbar.width as f32;
        let reveal = if self.state.settings.is_bloom_mode() {
            1.0
        } else {
            self.top_autohide.reveal_value()
        };
        let state = &self.state;
        let hits = &mut self.hits_topbar;
        self.surf_topbar.draw(&mut self.gpu, |ctx| {
            ui_topbar::render_topbar_with_reveal(ctx, state, w, reveal, hits);
        });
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

    /// Updates target magnification scale for each Dock icon spring (smooth spring-in and spring-out).
    pub(crate) fn sync_dock_item_spring_targets(&mut self) {
        let low_spec = self.state.settings.performance_mode;
        let is_bloom = self.state.settings.is_bloom_mode();
        let axes = if is_bloom {
            let win_w = self.dock_geo.2.max(200) as f32;
            ui_bloom_dock::compute_bloom_dock_middle_axes(
                &self.state,
                win_w,
                self.state.bloom_dock_adaptive_t.value,
            )
        } else {
            let is_left = self.dock_is_left_effective();
            let win_w = self.dock_geo.2.max(200) as f32;
            let win_h = self.dock_geo.3.max(96) as f32;
            ui_dock::compute_classic_dock_middle_axes(&self.state, win_w, win_h, is_left)
        };
        let mouse_lx = if is_bloom {
            let sc = self.state.settings.bloom_scale.clamp(0.80, 1.30);
            self.state.dock_mouse_axis.map(|mx| mx / sc)
        } else {
            self.state.dock_mouse_axis
        };
        if self.state.dock_item_scales.len() < axes.len() {
            self.state
                .dock_item_scales
                .resize(axes.len(), crate::motion::Spring::dock_hover(1.0));
        }
        for (idx, spring) in self.state.dock_item_scales.iter_mut().enumerate() {
            let target = if let Some(&axis) = axes.get(idx) {
                if low_spec && mouse_lx.is_none() {
                    1.0
                } else {
                    ui_dock::compute_magnify_scale(axis, mouse_lx, low_spec)
                }
            } else {
                1.0
            };
            spring.set_target(target);
        }
    }

    pub(crate) fn redraw_dock(&mut self) {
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

    pub(crate) fn redraw_notch(&mut self) {
        let w = self.surf_notch.width as f32;
        let h = self.surf_notch.height as f32;
        let is_left = self.dock_is_left_effective();
        let hov = self.mouse_in_notch;
        self.surf_notch.draw(&mut self.gpu, |ctx| ui_dock::render_dock_notch(ctx, w, h, is_left, hov));
    }

    /// Shrinks/fits `hwnd_dock` to the EXACT tight capsule bounding box so ZERO transparent pixels block clicks.
    pub(crate) fn sync_dock_tight_bounds(&mut self) {
        if self.hidden_for_fullscreen {
            return;
        }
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

    pub(crate) fn show_dock_hide_notch(&mut self) {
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

    pub(crate) fn hide_dock_show_notch(&mut self) {
        self.dock_preview.hide();
        self.state.dock_mouse_axis = None;
        for s in &mut self.state.dock_item_scales {
            s.snap(1.0);
        }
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

    pub(crate) fn redraw_cc(&mut self) {
        let h = self.surf_cc.height as f32;
        let state = &self.state;
        let hits = &mut self.hits_cc;
        let mut total_h = 600.0;
        self.surf_cc.draw(&mut self.gpu, |ctx| {
            total_h = ui_control_center::render_control_center(ctx, state, h, hits);
        });
        self.cc_content_h = total_h;
    }

    pub(crate) fn redraw_power(&mut self) {
        let state = &self.state;
        let hits = &mut self.hits_power;
        self.surf_power.draw(&mut self.gpu, |ctx| ui_power_menu::render_power_menu(ctx, state, hits));
    }

    pub(crate) fn refresh_radio_previews_if_stale(&mut self) {
        if self.state.cc_wifi_networks.is_empty() && !self.state.cc_wifi_scanning && self.state.radios.wifi_on {
            self.state.cc_wifi_scanning = true;
            let cur_ssid = self.state.radios.wifi_ssid.clone();
            let tx = self.net_bg_tx.clone();
            std::thread::spawn(move || {
                let wifis = crate::radios::scan_wifi_networks_ex(&cur_ssid, false);
                let vpns = crate::radios::list_vpn_profiles();
                let details = crate::radios::query_network_details();
                let _ = tx.send(crate::NetBgResult::WifiAndVpn { wifis, vpns, details });
            });
        }
        if self.state.bt_devices.is_empty() && !self.state.bt_scanning && self.state.radios.bt_on {
            self.state.bt_scanning = true;
            let tx = self.net_bg_tx.clone();
            std::thread::spawn(move || {
                let bt = crate::radios::scan_bluetooth_devices(false);
                let _ = tx.send(crate::NetBgResult::BluetoothDevices(bt));
            });
        }
    }

    pub(crate) fn sync_radio_popover_size(&mut self) {
        let pw = crate::ui_radio_popover::RADIO_POPOVER_W as i32;
        let ph = crate::ui_radio_popover::compute_popover_height(&self.state).round() as i32;
        if self.surf_radio_popover.width as i32 == pw && self.surf_radio_popover.height as i32 == ph {
            return;
        }
        let mut rect = windows::Win32::Foundation::RECT::default();
        let (mut px, mut py) = if unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.hwnd_radio_popover, &mut rect).is_ok() } {
            (rect.left, rect.top)
        } else {
            (self.screen_w - pw - 12, TOPBAR_HEIGHT as i32 + 6)
        };
        px = px.clamp(10, (self.screen_w - pw - 10).max(10));
        py = py.clamp(10, (self.screen_h - ph - 10).max(10));
        unsafe {
            let _ = SetWindowPos(self.hwnd_radio_popover, HWND_TOPMOST, px, py, pw, ph, SWP_NOACTIVATE);
        }
        self.surf_radio_popover.ensure_size(&self.gpu, pw as u32, ph as u32);
    }

    pub(crate) fn redraw_radio_popover(&mut self) {
        let h = self.surf_radio_popover.height as f32;
        let state = &self.state;
        let hits = &mut self.hits_radio_popover;
        let mut content_h = 0.0;
        self.surf_radio_popover.draw(&mut self.gpu, |ctx| {
            content_h = crate::ui_radio_popover::render_radio_popover(ctx, state, h, hits);
        });
        self.radio_popover_content_h = content_h;
    }

    pub(crate) fn open_radio_popover(&mut self, kind: ui_state::RadioPopoverKind) {
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_calendar();
        self.close_clipboard();
        self.close_share_window();
        self.close_notify_panel();
        self.close_launchpad();

        let was_closed = !self.state.radio_popover_open && self.state.radio_popover_anim.value <= 0.02;
        self.state.radio_popover_kind = kind;
        self.state.radio_popover_scroll = 0.0;
        let tab_target = if kind == ui_state::RadioPopoverKind::Wifi { 0.0 } else { 1.0 };
        if was_closed || self.state.settings.performance_mode {
            self.state.radio_popover_tab_x.snap(tab_target);
        } else {
            self.state.radio_popover_tab_x.set_target(tab_target);
        }

        let pw = crate::ui_radio_popover::RADIO_POPOVER_W as i32;
        let ph = crate::ui_radio_popover::compute_popover_height(&self.state).round() as i32;
        let (cx, cy) = win32_shell::cursor_pos();
        let px = if cy <= 56 {
            cx - pw + 44
        } else {
            cx - pw / 2
        }
        .clamp(10, (self.screen_w - pw - 10).max(10));
        let top_min = if self.state.settings.is_bloom_mode() { 46 } else { TOPBAR_HEIGHT as i32 + 6 };
        let py = if cy <= 56 {
            top_min
        } else {
            (cy - 22).clamp(top_min, (self.screen_h - ph - 10).max(top_min))
        };

        self.state.radio_popover_origin_x = ((cx - px) as f32).clamp(20.0, pw as f32 - 20.0);
        self.state.radio_popover_origin_y = ((cy - py) as f32).clamp(12.0, 56.0);

        unsafe {
            let _ = SetWindowPos(self.hwnd_radio_popover, HWND_TOPMOST, px, py, pw, ph, SWP_NOACTIVATE);
        }
        self.surf_radio_popover.ensure_size(&self.gpu, pw as u32, ph as u32);
        self.state.radio_popover_open = true;
        if self.state.settings.performance_mode {
            self.state.radio_popover_anim.snap(1.0);
        } else {
            if self.state.radio_popover_anim.value <= 0.02 {
                self.state.radio_popover_anim.snap(0.05);
            }
            self.state.radio_popover_anim.set_target(1.0);
        }
        self.wake_anim_timer();
        self.redraw_radio_popover();
        self.redraw_topbar();
        win32_shell::bring_to_front(self.hwnd_radio_popover);

        match kind {
            ui_state::RadioPopoverKind::Wifi => self.execute(ui_state::Action::ScanWifiNetworks),
            ui_state::RadioPopoverKind::Bluetooth => self.execute(ui_state::Action::ScanBluetoothDevices(true)),
        }
    }

    pub(crate) fn close_radio_popover(&mut self) {
        if !self.state.radio_popover_open {
            return;
        }
        self.state.radio_popover_open = false;
        self.state.radio_popover_last_closed = Some(Instant::now());
        self.hits_radio_popover.clear();
        if self.state.settings.performance_mode {
            self.state.radio_popover_anim.snap(0.0);
            hide_and_trim(self.hwnd_radio_popover, &mut self.surf_radio_popover, &self.gpu);
        } else {
            self.state.radio_popover_anim.set_target(0.0);
        }
        self.wake_anim_timer();
        self.redraw_topbar();
    }

    pub(crate) fn redraw_calendar(&mut self) {
        let state = &self.state;
        let hits = &mut self.hits_calendar;
        self.surf_calendar.draw(&mut self.gpu, |ctx| ui_calendar::render_calendar(ctx, state, hits));
    }

    pub(crate) fn redraw_clipboard(&mut self) {
        let state = &self.state;
        let hits = &mut self.hits_clipboard;
        self.surf_clipboard.draw(&mut self.gpu, |ctx| ui_clipboard::render_clipboard(ctx, state, hits));
    }

    pub(crate) fn redraw_share(&mut self) {
        let state = &self.state;
        let hits = &mut self.hits_share;
        self.surf_share.draw(&mut self.gpu, |ctx| ui_aurashare::render_aurashare(ctx, state, hits));
    }

    pub(crate) fn redraw_osd(&mut self) {
        let state = &self.state;
        self.surf_osd.draw(&mut self.gpu, |ctx| ui_clipboard::render_volume_osd(ctx, state));
    }

    pub(crate) fn trigger_volume_osd(&mut self) {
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

    pub(crate) fn redraw_notify(&mut self) {
        let state = &self.state;
        let hits = &mut self.hits_notify;
        self.surf_notify.draw(&mut self.gpu, |ctx| {
            ui_notifications::render_notify_banners(ctx, state, hits);
        });
    }

    pub(crate) fn notify_panel_height(&self) -> i32 {
        (self.screen_h - TOPBAR_HEIGHT as i32 - 20)
            .min(NOTIFY_PANEL_H as i32)
            .max(320)
    }

    pub(crate) fn redraw_notify_panel(&mut self) {
        let state = &self.state;
        let panel_h = self.surf_notify_panel.height.max(2) as f32;
        let hits = &mut self.hits_notify_panel;
        let mut content_h = 0.0f32;
        self.surf_notify_panel.draw(&mut self.gpu, |ctx| {
            content_h = ui_notifications::render_notify_panel(ctx, state, panel_h, hits);
        });
        self.notify_panel_content_h = content_h;
    }

    pub(crate) fn sync_notify_banner_window(&mut self) {
        if self.hidden_for_fullscreen
            || self.state.active_banners.is_empty()
            || !self.state.settings.aura_notifications
            || self.state.settings.is_bloom_mode()
        {
            if self.notify_visible {
                hide_and_trim(self.hwnd_notify, &mut self.surf_notify, &self.gpu);
                self.notify_visible = false;
            }
            if self.state.settings.is_bloom_mode() && !self.hidden_for_fullscreen {
                if !self.state.active_banners.is_empty() {
                    self.state.bloom_notch_peek_until = Some(Instant::now() + std::time::Duration::from_millis(4500));
                    self.state.bloom_notch_hidden = false;
                    self.top_autohide.force_reveal(Instant::now());
                }
                self.sync_bloom_notch_target();
                self.sync_bloom_notch_bounds(true);
            }
            return;
        }
        let target_h = banners_window_height(self.state.active_banners.len());
        let nx = (self.screen_w - NOTIFY_BANNER_W as i32) / 2;
        let ny = TOPBAR_HEIGHT as i32 + 10;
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

    pub(crate) fn push_notification(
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

    pub(crate) fn open_notify_panel(&mut self) {
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_radio_popover();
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

    pub(crate) fn close_notify_panel(&mut self) {
        if !self.state.notify_panel_open {
            return;
        }
        self.state.notify_panel_open = false;
        self.state.notify_panel_last_closed = Some(Instant::now());
        self.state.notify_panel_anim.animate_to(0.0, 125.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_topbar();
    }

    pub(crate) fn redraw_launchpad(&mut self) {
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

    pub(crate) fn redraw_overview(&mut self) {
        let w = self.surf_overview.width as f32;
        let h = self.surf_overview.height as f32;
        let state = &self.state;
        let hits = &mut self.hits_overview;
        self.surf_overview.draw(&mut self.gpu, |ctx| ui_overview::render_overview(ctx, state, w, h, hits));
    }

    pub(crate) fn redraw_widget(&mut self, kind: WidgetKind) {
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

    pub(crate) fn compute_magnetic_widget_pos(&self, kind: WidgetKind, raw_x: i32, raw_y: i32) -> (i32, i32, bool) {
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

            if horiz_near && !snapped_x {
                for align in [bx, bx + bw - aw, bx + (bw - aw) / 2] {
                    if (nx - align).abs() <= ALIGN_DIST {
                        nx = align;
                        snapped_x = true;
                        docked_to_widget = true;
                        break;
                    }
                }
            }
            if vert_near && !snapped_y {
                for align in [by, by + bh - ah, by + (bh - ah) / 2] {
                    if (ny - align).abs() <= ALIGN_DIST {
                        ny = align;
                        snapped_y = true;
                        docked_to_widget = true;
                        break;
                    }
                }
            }
        }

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

    pub(crate) fn resolve_widget_overlap_on_drop(&mut self, kind: WidgetKind) {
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
                win32_shell::position_desktop_widget(ww.hwnd, Some((nx, ny)), None, true);
            }
        }
    }

    pub(crate) fn arrange_widgets_in_grid(&mut self) {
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
                col_x + (max_col_w - ww)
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

    pub(crate) fn redraw_all_widgets(&mut self) {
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

    pub(crate) fn ensure_widgets_above_desktop(&self) {
        if !self.state.settings.show_desktop_widgets || self.dragging_widget.is_some() {
            return;
        }
        for w in &self.widget_wins {
            if self.state.widgets.get(w.kind).is_some_and(|c| c.enabled) {
                win32_shell::send_to_desktop_bottom(w.hwnd);
            }
        }
    }

    pub(crate) fn sync_widget_windows_visibility(&mut self) {
        let global_on = self.state.settings.show_desktop_widgets;
        for w in &mut self.widget_wins {
            if let Some(cfg) = self.state.widgets.get(w.kind) {
                let (ww, wh) = widget_window_dims(w.kind, cfg.size_tier);
                unsafe {
                    if global_on && cfg.enabled {
                        w.surf.ensure_size(&self.gpu, ww as u32, wh as u32);
                        win32_shell::position_desktop_widget(
                            w.hwnd,
                            Some((cfg.x, cfg.y)),
                            Some((ww, wh)),
                            false,
                        );
                        let _ = ShowWindow(w.hwnd, SW_SHOWNOACTIVATE);
                    } else {
                        hide_and_trim(w.hwnd, &mut w.surf, &self.gpu);
                    }
                }
            }
        }
    }

    pub(crate) fn close_dock_menu(&mut self) {
        if self.state.dock_menu.take().is_some() {
            hide_and_trim(self.hwnd_dock_menu, &mut self.surf_dock_menu, &self.gpu);
            self.hits_dock_menu.clear();
        }
    }

    pub(crate) fn open_dock_menu(&mut self, menu: ui_state::DockContextMenu) {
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

    /// Immediately hides ALL fullscreen/topmost overlay windows (`SW_HIDE`) before launching
    /// any external app or UAC prompt so overlays never block clicks or obscure dialogs.
    pub(crate) fn hide_all_overlays_immediately(&mut self) {
        self.close_dock_menu();
        self.dock_preview.hide();
        let any_was_open = self.state.overview_open
            || self.state.mode_wheel_open
            || self.state.cc_open
            || self.state.power_open
            || self.state.calendar_open
            || self.state.clipboard_open
            || self.state.share_win_open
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
        self.state.radio_popover_open = false;
        self.state.radio_popover_anim.snap(0.0);
        self.hits_radio_popover.clear();
        self.state.calendar_open = false;
        self.state.calendar_anim.snap(0.0);
        self.state.clipboard_open = false;
        self.state.clipboard_anim.snap(0.0);
        self.state.share_win_open = false;
        self.state.share_win_anim.snap(0.0);
        self.state.notify_panel_open = false;
        self.state.notify_panel_anim.snap(0.0);
        self.state.launchpad_open = false;
        self.state.launchpad_anim.snap(0.0);
        self.state.switcher_open = false;
        self.state.switcher_anim.snap(0.0);

        hide_and_trim(self.hwnd_overview, &mut self.surf_overview, &self.gpu);
        hide_and_trim(self.hwnd_cc, &mut self.surf_cc, &self.gpu);
        hide_and_trim(self.hwnd_power, &mut self.surf_power, &self.gpu);
        hide_and_trim(self.hwnd_radio_popover, &mut self.surf_radio_popover, &self.gpu);
        hide_and_trim(self.hwnd_calendar, &mut self.surf_calendar, &self.gpu);
        hide_and_trim(self.hwnd_clipboard, &mut self.surf_clipboard, &self.gpu);
        hide_and_trim(self.hwnd_share, &mut self.surf_share, &self.gpu);
        hide_and_trim(self.hwnd_notify_panel, &mut self.surf_notify_panel, &self.gpu);
        hide_and_trim(self.hwnd_launchpad, &mut self.surf_launchpad, &self.gpu);
        hide_and_trim(self.hwnd_switcher, &mut self.surf_switcher, &self.gpu);
        self.surf_mode_wheel.clear_bitmap_cache();
        hide_and_trim(self.hwnd_mode_wheel, &mut self.surf_mode_wheel, &self.gpu);
        if any_was_open {
            self.redraw_topbar();
            self.redraw_dock();
        }
    }

    pub(crate) fn close_all_overlays(&mut self) {
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_radio_popover();
        self.close_calendar();
        self.close_clipboard();
        self.close_share_window();
        self.close_notify_panel();
        self.close_launchpad();
        self.close_app_switcher();
        self.wake_anim_timer();
    }

    pub(crate) fn open_mode_wheel(&mut self) {
        self.close_dock_menu();
        self.close_overview();
        self.close_cc();
        self.close_power();
        self.close_radio_popover();
        self.close_calendar();
        self.close_clipboard();
        self.close_share_window();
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
        if !self.state.settings.is_bloom_mode() {
            self.top_autohide.force_reveal(Instant::now());
            self.sync_top_surface_reveal(true);
            win32_shell::ensure_topmost(self.hwnd_topbar);
        }
    }

    pub(crate) fn close_mode_wheel(&mut self) {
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
            self.mode_wheel_backdrop = None;
            self.surf_mode_wheel.clear_bitmap_cache();
            hide_and_trim(self.hwnd_mode_wheel, &mut self.surf_mode_wheel, &self.gpu);
        } else {
            self.state.mode_wheel_anim.set_target(0.0);
        }
        self.wake_anim_timer();
        self.redraw_topbar();
    }

    pub(crate) fn open_overview(&mut self, settings_view: bool) {
        self.open_overview_ex(settings_view, false);
    }

    pub(crate) fn open_overview_ex(&mut self, settings_view: bool, instant_kbd: bool) {
        self.close_bloom_notch();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_radio_popover();
        self.close_calendar();
        self.close_clipboard();
        self.close_share_window();
        self.close_notify_panel();
        self.close_launchpad();
        let top_px = if self.state.settings.is_bloom_mode() { 0 } else { TOPBAR_HEIGHT as i32 };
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
        if !self.state.settings.is_bloom_mode() {
            self.top_autohide.force_reveal(Instant::now());
            self.sync_top_surface_reveal(true);
            win32_shell::ensure_topmost(self.hwnd_topbar);
        }
    }

    pub(crate) fn close_overview(&mut self) {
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

    pub(crate) fn open_calendar(&mut self) {
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_radio_popover();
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

    pub(crate) fn close_calendar(&mut self) {
        if !self.state.calendar_open {
            return;
        }
        self.state.calendar_open = false;
        self.state.calendar_last_closed = Some(Instant::now());
        self.state.calendar_anim.animate_to(0.0, 115.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_topbar();
    }

    pub(crate) fn open_clipboard(&mut self) {
        self.close_dock_menu();
        self.state.clip_target_hwnd = win32_shell::get_active_user_hwnd();
        self.poll_clipboard_history();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_radio_popover();
        self.close_calendar();
        self.close_launchpad();
        self.surf_clipboard.ensure_size(&self.gpu, CLIP_WIDTH as u32, CLIP_HEIGHT as u32);
        self.state.clipboard_open = true;
        self.state.clipboard_anim.snap(1.0);
        self.wake_anim_timer();
        self.redraw_clipboard();
        win32_shell::bring_to_front(self.hwnd_clipboard);
    }

    pub(crate) fn close_clipboard(&mut self) {
        if !self.state.clipboard_open {
            return;
        }
        self.state.clipboard_open = false;
        self.state.clipboard_last_closed = Some(Instant::now());
        self.state.clipboard_anim.animate_to(0.0, 110.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
    }

    pub(crate) fn open_share_window(&mut self) {
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_radio_popover();
        self.close_calendar();
        self.close_clipboard();
        self.close_notify_panel();
        self.close_launchpad();

        let sw = SHARE_WIDTH as i32;
        let sh = SHARE_HEIGHT as i32;
        let x = self.state.share_win_x.clamp(12, (self.screen_w - sw - 12).max(12));
        let y = self.state.share_win_y.clamp(12, (self.screen_h - sh - 12).max(12));
        self.state.share_win_x = x;
        self.state.share_win_y = y;

        unsafe {
            let _ = SetWindowPos(self.hwnd_share, windows::Win32::UI::WindowsAndMessaging::HWND_TOP, x, y, sw, sh, SWP_NOACTIVATE);
        }
        self.surf_share.ensure_size(&self.gpu, SHARE_WIDTH as u32, SHARE_HEIGHT as u32);
        self.aura_share.refresh_discovery();
        self.state.aura_share_snap = self.aura_share.snapshot();
        if !self.state.share_win_open {
            self.state.share_win_open = true;
            self.state.share_win_anim.snap(0.08);
            self.state.share_win_anim.animate_to(1.0, 180.0, CubicBezier::EASE_OUT);
        } else {
            self.state.share_win_anim.snap(1.0);
        }
        self.wake_anim_timer();
        self.redraw_share();
        win32_shell::bring_to_front(self.hwnd_share);
    }

    pub(crate) fn close_share_window(&mut self) {
        if !self.state.share_win_open {
            return;
        }
        self.state.share_win_open = false;
        self.state.share_win_last_closed = Some(Instant::now());
        self.state.share_win_anim.animate_to(0.0, 130.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
    }

    pub(crate) fn poll_clipboard_history(&mut self) {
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

    pub(crate) fn open_cc(&mut self) {
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_power();
        self.close_radio_popover();
        self.close_calendar();
        self.close_clipboard();
        self.close_share_window();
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

        let _ = self.telemetry.tx.send(TelemetryCmd::SetControlCenterOpen(true));
        let _ = self.telemetry.tx.send(TelemetryCmd::RefreshControlCenter);
        self.refresh_radio_previews_if_stale();

        self.state.cc_anim.snap(0.01);
        self.state.cc_anim.animate_to(1.0, 175.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_cc();
        self.redraw_topbar();
        win32_shell::bring_to_front(self.hwnd_cc);
    }

    pub(crate) fn close_cc(&mut self) {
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

    pub(crate) fn open_power(&mut self) {
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_radio_popover();
        self.close_calendar();
        self.close_clipboard();
        self.close_share_window();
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

    pub(crate) fn close_power(&mut self) {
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

    pub(crate) fn open_launchpad(&mut self) {
        if self.hidden_for_fullscreen {
            self.hidden_for_fullscreen = false;
        }
        self.close_dock_menu();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_radio_popover();
        self.close_calendar();
        self.close_clipboard();
        let top_px = if self.state.settings.is_bloom_mode() { 0 } else { TOPBAR_HEIGHT as i32 };
        let body_h = (self.screen_h - top_px).max(400) as u32;
        unsafe {
            let _ = SetWindowPos(self.hwnd_launchpad, HWND_TOPMOST, 0, top_px, self.screen_w, body_h as i32, SWP_SHOWWINDOW);
            let _ = ShowWindow(self.hwnd_launchpad, SW_SHOW);
        }
        self.surf_launchpad.ensure_size(&self.gpu, self.screen_w as u32, body_h);
        self.state.launchpad_query.clear();
        self.state.launchpad_category = LaunchpadCategory::All;
        self.state.launchpad_letter = None;
        self.state.launchpad_cat_pill_x.snap(0.0);
        self.state.launchpad_scroll = 0.0;
        self.state.launchpad_scroll_target = 0.0;
        self.state.launchpad_open = true;
        self.state.launchpad_anim.snap(0.01);
        self.state.launchpad_anim.animate_to(1.0, 165.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_launchpad();
        self.redraw_dock();
        win32_shell::bring_to_front(self.hwnd_launchpad);
    }

    pub(crate) fn close_launchpad(&mut self) {
        if !self.state.launchpad_open {
            return;
        }
        self.state.launchpad_open = false;
        self.state.launchpad_last_closed = Some(Instant::now());
        self.state.launchpad_anim.animate_to(0.0, 175.0, CubicBezier::EASE_OUT);
        self.wake_anim_timer();
        self.redraw_dock();
    }

    pub(crate) fn redraw_app_switcher(&mut self) {
        let w = self.surf_switcher.width as f32;
        let h = self.surf_switcher.height as f32;
        let st = &self.state;
        let mut raw_hits = Vec::new();
        self.surf_switcher.draw(&mut self.gpu, |ctx| {
            raw_hits = ui_app_switcher::render_app_switcher(
                ctx,
                &st.settings,
                &st.switcher_items,
                st.switcher_selected,
                st.switcher_anim.value,
                st.switcher_pill_x.value,
                st.switcher_scroll_x,
                st.hovered_id.as_deref(),
                w,
                h,
            );
        });
        self.hits_switcher = raw_hits
            .into_iter()
            .map(|h| HitRegion {
                id: h.id,
                rect: h.rect,
                action: match h.kind {
                    ui_app_switcher::SwitcherHitKind::Focus(hwnd) => ui_state::Action::FocusWindow(hwnd),
                    ui_app_switcher::SwitcherHitKind::Close(hwnd) => {
                        ui_state::Action::CloseWindowGraceful(hwnd)
                    }
                },
                right_action: None,
                tooltip: None,
                slider: None,
            })
            .collect();
    }

    pub(crate) fn open_or_step_app_switcher(&mut self, delta: isize) {
        if self.state.switcher_open {
            let len = self.state.switcher_items.len();
            if len > 0 {
                let next = ui_app_switcher::step_index(self.state.switcher_selected, len, delta);
                self.state.switcher_selected = next;
                let step = ui_app_switcher::card_slot_step();
                let target_x = next as f32 * step;
                if self.state.settings.performance_mode {
                    self.state.switcher_pill_x.snap(target_x);
                } else {
                    self.state.switcher_pill_x.set_target(target_x);
                }
                let view_w = (self.surf_switcher.width as f32 - ui_app_switcher::SWITCHER_PAD_X * 2.0).max(ui_app_switcher::SWITCHER_CARD_W);
                let max_scroll = (len as f32 * step - ui_app_switcher::SWITCHER_CARD_GAP - view_w).max(0.0);
                if target_x < self.state.switcher_scroll_x {
                    self.state.switcher_scroll_x = target_x;
                } else if target_x + ui_app_switcher::SWITCHER_CARD_W > self.state.switcher_scroll_x + view_w {
                    self.state.switcher_scroll_x = (target_x + ui_app_switcher::SWITCHER_CARD_W - view_w).clamp(0.0, max_scroll);
                }
                self.wake_anim_timer();
                self.redraw_app_switcher();
            }
            win32_shell::bring_to_front(self.hwnd_switcher);
            unsafe { let _ = SetFocus(self.hwnd_switcher); }
            return;
        }

        self.close_dock_menu();
        self.dock_preview.hide();
        self.close_bloom_notch();
        self.close_overview();
        self.close_mode_wheel();
        self.close_cc();
        self.close_power();
        self.close_radio_popover();
        self.close_calendar();
        self.close_clipboard();
        self.close_share_window();
        self.close_notify_panel();
        self.close_launchpad();

        let fresh = win32_shell::get_open_user_windows();
        let fg = win32_shell::get_active_user_hwnd();
        let items = ui_app_switcher::ordered_windows(&fresh, fg);
        let len = items.len();
        let sel = if len <= 1 {
            0
        } else if delta < 0 {
            len - 1
        } else {
            1
        };

        let (sx, sy, sw, sh) = ui_app_switcher::compute_switcher_bounds(len, self.screen_w, self.screen_h);
        unsafe {
            let _ = SetWindowPos(self.hwnd_switcher, HWND_TOPMOST, sx, sy, sw, sh, SWP_NOACTIVATE);
        }
        self.surf_switcher.ensure_size(&self.gpu, sw as u32, sh as u32);
        let icon_paths: Vec<String> = items.iter().filter(|w| !w.exe_path.is_empty()).map(|w| w.exe_path.clone()).collect();
        self.gpu.prewarm_icons(icon_paths);

        let step = ui_app_switcher::card_slot_step();
        let target_x = sel as f32 * step;
        self.state.open_windows = fresh;
        self.state.switcher_items = items;
        self.state.switcher_selected = sel;
        self.state.switcher_scroll_x = 0.0;
        self.state.switcher_open = true;
        if self.state.settings.performance_mode {
            self.state.switcher_anim.snap(1.0);
            self.state.switcher_pill_x.snap(target_x);
        } else {
            self.state.switcher_anim.snap(0.08);
            self.state.switcher_anim.set_target(1.0);
            self.state.switcher_pill_x.snap(target_x);
        }
        self.wake_anim_timer();
        self.redraw_app_switcher();
        win32_shell::bring_to_front(self.hwnd_switcher);
        unsafe { let _ = SetFocus(self.hwnd_switcher); }
    }

    pub(crate) fn commit_app_switcher(&mut self) {
        let target = self
            .state
            .switcher_items
            .get(self.state.switcher_selected)
            .map(|w| w.hwnd);
        self.close_app_switcher();
        if let Some(hwnd) = target {
            self.focus_window_from_preview(hwnd);
        }
    }

    pub(crate) fn close_app_switcher(&mut self) {
        if !self.state.switcher_open {
            return;
        }
        self.state.switcher_open = false;
        self.state.switcher_last_closed = Some(Instant::now());
        self.hits_switcher.clear();
        if self.state.settings.performance_mode {
            self.state.switcher_anim.snap(0.0);
            hide_and_trim(self.hwnd_switcher, &mut self.surf_switcher, &self.gpu);
        } else {
            self.state.switcher_anim.set_target(0.0);
        }
        self.wake_anim_timer();
    }

    /// Periodic watchdog hiding any overlay HWNDs whose animations already completed.
    pub(crate) fn hide_idle_overlays_watchdog(&mut self) {
        if !self.state.notify_panel_open && !self.state.notify_panel_anim.is_moving() {
            hide_if_visible_and_trim(self.hwnd_notify_panel, &mut self.surf_notify_panel, &self.gpu);
        }
        if self.state.active_banners.is_empty()
            && hide_if_visible_and_trim(self.hwnd_notify, &mut self.surf_notify, &self.gpu)
        {
            self.notify_visible = false;
        }
        if !self.state.launchpad_open && !self.state.launchpad_anim.is_moving() {
            hide_if_visible_and_trim(self.hwnd_launchpad, &mut self.surf_launchpad, &self.gpu);
        }
        if !self.state.switcher_open && !self.state.switcher_anim.is_moving() {
            hide_if_visible_and_trim(self.hwnd_switcher, &mut self.surf_switcher, &self.gpu);
        }
        if !self.state.overview_open && !self.state.overview_anim.is_moving() {
            hide_if_visible_and_trim(self.hwnd_overview, &mut self.surf_overview, &self.gpu);
        }
        if !self.state.cc_open && !self.state.cc_anim.is_moving() {
            hide_if_visible_and_trim(self.hwnd_cc, &mut self.surf_cc, &self.gpu);
        }
        if !self.state.power_open && !self.state.power_anim.is_moving() {
            hide_if_visible_and_trim(self.hwnd_power, &mut self.surf_power, &self.gpu);
        }
        if !self.state.radio_popover_open && !self.state.radio_popover_anim.is_moving() {
            hide_if_visible_and_trim(self.hwnd_radio_popover, &mut self.surf_radio_popover, &self.gpu);
        }
        if !self.state.calendar_open && !self.state.calendar_anim.is_moving() {
            hide_if_visible_and_trim(self.hwnd_calendar, &mut self.surf_calendar, &self.gpu);
        }
        if !self.state.clipboard_open && !self.state.clipboard_anim.is_moving() {
            hide_if_visible_and_trim(self.hwnd_clipboard, &mut self.surf_clipboard, &self.gpu);
        }
        if !self.state.share_win_open && !self.state.share_win_anim.is_moving() {
            hide_if_visible_and_trim(self.hwnd_share, &mut self.surf_share, &self.gpu);
        }
        if !self.state.mode_wheel_open
            && !self.state.mode_wheel_anim.is_moving()
            && hide_if_visible_and_trim(self.hwnd_mode_wheel, &mut self.surf_mode_wheel, &self.gpu)
        {
            self.mode_wheel_backdrop = None;
            self.surf_mode_wheel.clear_bitmap_cache();
        }
        if self.state.dock_menu.is_none() {
            hide_if_visible_and_trim(self.hwnd_dock_menu, &mut self.surf_dock_menu, &self.gpu);
        }
    }

    /// Ensures all shell chrome windows stay hidden during true fullscreen apps (no cursor-edge peeking).
    pub(crate) fn hide_chrome_for_fullscreen(&mut self) {
        if self.dock_preview.visible {
            self.dock_preview.hide();
        }
        unsafe {
            for hw in [
                self.hwnd_topbar,
                self.hwnd_dock,
                self.hwnd_notch,
                self.hwnd_bloom_notch,
                self.hwnd_bloom_vol_hud,
                self.hwnd_bloom_bri_hud,
                self.hwnd_bloom_corner_l,
                self.hwnd_bloom_corner_r,
                self.hwnd_notify,
                self.hwnd_osd,
            ] {
                if IsWindowVisible(hw).as_bool() {
                    let _ = ShowWindow(hw, SW_HIDE);
                }
            }
        }
        self.dock_hwnd_visible = false;
        self.topbar_hwnd_visible = false;
        self.topbar_geo = (0, 0, 0, 0);
        self.notch_visible = false;
        self.bloom_notch_hwnd_visible = false;
        self.bloom_vol_hud_hwnd_visible = false;
        self.bloom_bri_hud_hwnd_visible = false;
        self.bloom_corners_visible = false;
        self.notify_visible = false;
    }
}
