//! 100% Non-Blocking MTA Background Telemetry Worker for AuraShell v4.1
//! - Moves ALL heavy WinRT / Core Audio COM / Process Snapshot / Network / Radio polling
//!   completely OFF the UI thread!
//! - Zero STA COM deadlocks, zero Control Center / Overview open lag even during heavy games or Spotify!

use crate::audio;
use crate::models::{AudioAppSession, AudioDevice, BackgroundApp, DevPort, NowPlaying};
use crate::radios::{self, RadioStates};
use crate::system;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};

#[derive(Debug, Clone, Copy)]
pub enum TelemetryCmd {
    RefreshControlCenter,
    RefreshOverview,
    RefreshNetwork,
    SetControlCenterOpen(bool),
}

#[derive(Debug, Clone)]
pub enum TelemetryUpdate {
    FastMedia {
        master_vol: i32,
        master_muted: bool,
        now_playing: NowPlaying,
        spotify_media: NowPlaying,
        ytm_media: NowPlaying,
    },
    Network(RadioStates),
    ControlCenterData {
        output_devices: Vec<AudioDevice>,
        mic_devices: Vec<AudioDevice>,
        app_sessions: Vec<AudioAppSession>,
        tray_apps: Vec<BackgroundApp>,
    },
    OverviewData {
        dev_ports: Vec<DevPort>,
        tray_apps: Vec<BackgroundApp>,
    },
}

pub struct TelemetryWorker {
    pub tx: Sender<TelemetryCmd>,
    pub rx: Receiver<TelemetryUpdate>,
}

impl TelemetryWorker {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<TelemetryCmd>();
        let (upd_tx, upd_rx) = mpsc::channel::<TelemetryUpdate>();

        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }

            // Warm initial cache immediately after launch so first Control Center open is 0ms!
            let (mv, mm) = audio::get_master_volume();
            let np = audio::get_now_playing();
            let (sp, ytm) = audio::get_source_media();
            let _ = upd_tx.send(TelemetryUpdate::FastMedia {
                master_vol: mv,
                master_muted: mm,
                now_playing: np,
                spotify_media: sp,
                ytm_media: ytm,
            });
            let _ = upd_tx.send(TelemetryUpdate::Network(radios::query_radio_states()));
            let _ = upd_tx.send(TelemetryUpdate::ControlCenterData {
                output_devices: audio::get_audio_devices(false),
                mic_devices: audio::get_audio_devices(true),
                app_sessions: audio::get_app_audio_sessions(),
                tray_apps: system::scan_background_tray_apps(),
            });

            let low_spec = crate::models::detect_modest_hardware();
            let mut last_fast = Instant::now();
            let mut last_net = Instant::now();
            let mut last_cc = Instant::now();
            let mut cc_is_open = false;
            let mut media_active = true;

            loop {
                // Coalesce on-demand requests cleanly without busy spinning
                let wait_ms = if cc_is_open {
                    1500
                } else if media_active {
                    if low_spec { 5000 } else { 2500 }
                } else if low_spec {
                    8000
                } else {
                    4000
                };
                match cmd_rx.recv_timeout(Duration::from_millis(wait_ms)) {
                    Ok(first_cmd) => {
                        let mut want_cc = matches!(first_cmd, TelemetryCmd::RefreshControlCenter);
                        let mut want_ov = matches!(first_cmd, TelemetryCmd::RefreshOverview);
                        let mut want_net = matches!(first_cmd, TelemetryCmd::RefreshNetwork);
                        if let TelemetryCmd::SetControlCenterOpen(v) = first_cmd {
                            cc_is_open = v;
                        }
                        while let Ok(more) = cmd_rx.try_recv() {
                            match more {
                                TelemetryCmd::RefreshControlCenter => want_cc = true,
                                TelemetryCmd::RefreshOverview => want_ov = true,
                                TelemetryCmd::RefreshNetwork => want_net = true,
                                TelemetryCmd::SetControlCenterOpen(v) => cc_is_open = v,
                            }
                        }
                        if want_net {
                            let _ = upd_tx.send(TelemetryUpdate::Network(radios::query_radio_states()));
                            last_net = Instant::now();
                        }
                        if want_cc {
                            let (mv, mm) = audio::get_master_volume();
                            let np = audio::get_now_playing();
                            let (sp, ytm) = audio::get_source_media();
                            let _ = upd_tx.send(TelemetryUpdate::FastMedia {
                                master_vol: mv,
                                master_muted: mm,
                                now_playing: np,
                                spotify_media: sp,
                                ytm_media: ytm,
                            });
                            let _ = upd_tx.send(TelemetryUpdate::ControlCenterData {
                                output_devices: audio::get_audio_devices(false),
                                mic_devices: audio::get_audio_devices(true),
                                app_sessions: audio::get_app_audio_sessions(),
                                tray_apps: system::scan_background_tray_apps(),
                            });
                            let _ = upd_tx.send(TelemetryUpdate::Network(radios::query_radio_states()));
                            last_fast = Instant::now();
                            last_cc = Instant::now();
                            last_net = Instant::now();
                        }
                        if want_ov {
                            let _ = upd_tx.send(TelemetryUpdate::OverviewData {
                                dev_ports: system::scan_dev_ports(),
                                tray_apps: system::scan_background_tray_apps(),
                            });
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }

                // Lightweight cached-SMTC + master volume check (2.5s active/CC, 5s idle!)
                let fast_interval_ms = if cc_is_open {
                    1800
                } else if media_active {
                    if low_spec { 5000 } else { 2500 }
                } else if low_spec {
                    8000
                } else {
                    5000
                };
                if last_fast.elapsed() >= Duration::from_millis(fast_interval_ms) {
                    let (mv, mm) = audio::get_master_volume();
                    let np = audio::get_now_playing();
                    let (sp, ytm) = audio::get_source_media();
                    media_active = np.is_playing || sp.is_playing || ytm.is_playing;
                    let _ = upd_tx.send(TelemetryUpdate::FastMedia {
                        master_vol: mv,
                        master_muted: mm,
                        now_playing: np,
                        spotify_media: sp,
                        ytm_media: ytm,
                    });
                    last_fast = Instant::now();
                }

                // Network radio WinRT check: 30s idle (60s on modest PCs/laptops)
                if last_net.elapsed() >= Duration::from_secs(if low_spec { 60 } else { 30 }) {
                    let _ = upd_tx.send(TelemetryUpdate::Network(radios::query_radio_states()));
                    last_net = Instant::now();
                }

                // ZERO background CoreAudio/Toolhelp32 churn while Control Center is closed!
                // Only refresh heavy audio devices + per-app mixer + tray apps when Control Center is open.
                if cc_is_open && last_cc.elapsed() >= Duration::from_secs(4) {
                    let _ = upd_tx.send(TelemetryUpdate::ControlCenterData {
                        output_devices: audio::get_audio_devices(false),
                        mic_devices: audio::get_audio_devices(true),
                        app_sessions: audio::get_app_audio_sessions(),
                        tray_apps: system::scan_background_tray_apps(),
                    });
                    last_cc = Instant::now();
                }
            }
        });

        Self { tx: cmd_tx, rx: upd_rx }
    }
}
