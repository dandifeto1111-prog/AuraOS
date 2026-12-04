//! AuraNotify Engine — Native Crystal Sound Chime & Unified Notification Bridge
//! - Synthesizes a soft obsidian/iOS-style harmonic marimba chime in memory (PlaySoundW, zero external WAV files).
//! - Bridges Windows 11 `UserNotificationListener` events cleanly off the UI thread with zero busy-polling.
//! - Also watches `%LOCALAPPDATA%\AuraShell\ipc\notify_queue.jsonl` so Aura suite apps can trigger banners natively.
//! - Reversibly toggles `NOC_GLOBAL_SETTING_ALLOW_NOTIFICATION_SOUND` so Windows' harsh default ding stays muted when AuraNotify is active.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use windows::Foundation::{AsyncStatus, IAsyncOperation, TypedEventHandler};
use windows::UI::Notifications::Management::{
    UserNotificationListener, UserNotificationListenerAccessStatus,
};
use windows::UI::Notifications::{
    KnownNotificationBindings, NotificationKinds, UserNotification, UserNotificationChangedEventArgs,
    UserNotificationChangedKind,
};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};

#[derive(Debug, Clone)]
pub struct AuraNotification {
    pub id: u64,
    pub win_id: Option<u32>,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub time_label: String,
    pub accent_kind: NotifyKind,
    pub created_at: Instant,
    pub expires_at: Instant,
    pub read: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyKind {
    Message,
    System,
    Media,
    Dev,
    Alert,
}

#[derive(Debug, Clone)]
pub struct IncomingNotification {
    pub win_id: Option<u32>,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub accent_kind: NotifyKind,
}

#[derive(serde::Deserialize)]
struct IpcNotifyLine {
    #[serde(default)]
    app: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    kind: String,
}

static CHIME_WAV: OnceLock<Vec<u8>> = OnceLock::new();

pub fn current_time_hm() -> String {
    let st = unsafe { GetLocalTime() };
    format!("{:02}:{:02}", st.wHour, st.wMinute)
}

/// Builds a warm crystalline 2-note harmonic chime (G5 -> D6 with gentle shimmer, 44.1 kHz PCM WAV).
pub fn build_crystal_chime_wav() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 44_100;
    const DURATION_MS: u32 = 540;
    let total_samples = (SAMPLE_RATE * DURATION_MS / 1000) as usize;
    let data_bytes = (total_samples * 2) as u32;
    let riff_size = 36 + data_bytes;

    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // Mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    let tau = std::f32::consts::TAU;
    for i in 0..total_samples {
        let t = i as f32 / SAMPLE_RATE as f32;
        let mut s = 0.0f32;

        // Note 1: soft bell G5 (783.99 Hz) + gentle 2x crystal shimmer
        if t < 0.36 {
            let att = if t < 0.008 {
                0.5 - 0.5 * (t / 0.008 * std::f32::consts::PI).cos()
            } else {
                1.0
            };
            let env = att * (-t * 10.5).exp();
            s += env * 0.42 * (tau * 783.99 * t).sin();
            s += env * 0.09 * (tau * 1567.98 * t).sin();
        }

        // Note 2: airy D6 (1174.66 Hz) + faint octave sparkle at 90ms offset
        let t2 = t - 0.090;
        if t2 >= 0.0 {
            let att = if t2 < 0.008 {
                0.5 - 0.5 * (t2 / 0.008 * std::f32::consts::PI).cos()
            } else {
                1.0
            };
            let env = att * (-t2 * 7.8).exp();
            s += env * 0.52 * (tau * 1174.66 * t2).sin();
            s += env * 0.11 * (tau * 2349.32 * t2).sin();
            s += env * 0.08 * (tau * 987.77 * t2).sin();
        }

        // Gentle fade-out in final 30ms so playback never clicks
        let rem = (total_samples - 1 - i) as f32 / SAMPLE_RATE as f32;
        if rem < 0.030 {
            s *= (rem / 0.030).clamp(0.0, 1.0);
        }

        let sample_i16 = (s.clamp(-0.92, 0.92) * 28000.0).round() as i16;
        wav.extend_from_slice(&sample_i16.to_le_bytes());
    }
    wav
}

pub fn play_aura_chime() {
    let wav = CHIME_WAV.get_or_init(build_crystal_chime_wav);
    if wav.len() > 44 {
        unsafe {
            let ptr = wav.as_ptr() as *const u16;
            let _ = PlaySoundW(
                windows::core::PCWSTR(ptr),
                None,
                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
            );
        }
    }
}

/// Reversibly configures Windows Notification Sound suppression (`NOC_GLOBAL_SETTING_ALLOW_NOTIFICATION_SOUND`).
/// Never touches `ToastEnabled`, so WNS/Action Center still delivers notifications to AuraNotify!
pub fn apply_windows_toast_sound_suppression(suppress: bool) {
    let subkey = crate::win32_shell::to_wide(
        r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings",
    );
    let val_name = crate::win32_shell::to_wide("NOC_GLOBAL_SETTING_ALLOW_NOTIFICATION_SOUND");
    unsafe {
        let mut hk = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            windows::core::PCWSTR(subkey.as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hk,
            None,
        )
        .is_ok()
        {
            let val: u32 = if suppress { 0 } else { 1 };
            let _ = RegSetValueExW(
                hk,
                windows::core::PCWSTR(val_name.as_ptr()),
                0,
                REG_DWORD,
                Some(&val.to_le_bytes()),
            );
            let _ = RegCloseKey(hk);
        }
    }
}

pub fn restore_windows_toast_sound() {
    let subkey = crate::win32_shell::to_wide(
        r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings",
    );
    let val_name = crate::win32_shell::to_wide("NOC_GLOBAL_SETTING_ALLOW_NOTIFICATION_SOUND");
    unsafe {
        let mut hk = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            windows::core::PCWSTR(subkey.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hk,
        )
        .is_ok()
        {
            let val: u32 = 1;
            let _ = RegSetValueExW(
                hk,
                windows::core::PCWSTR(val_name.as_ptr()),
                0,
                REG_DWORD,
                Some(&val.to_le_bytes()),
            );
            let _ = RegCloseKey(hk);
        }
    }
}

pub fn classify_app_kind(app: &str, title: &str) -> NotifyKind {
    let low = format!("{} {}", app, title).to_ascii_lowercase();
    if low.contains("whatsapp")
        || low.contains("telegram")
        || low.contains("discord")
        || low.contains("teams")
        || low.contains("mail")
        || low.contains("slack")
        || low.contains("chat")
    {
        NotifyKind::Message
    } else if low.contains("spotify") || low.contains("music") || low.contains("youtube") {
        NotifyKind::Media
    } else if low.contains("code")
        || low.contains("terminal")
        || low.contains("git")
        || low.contains("cargo")
        || low.contains("pomodoro")
    {
        NotifyKind::Dev
    } else if low.contains("seguridad")
        || low.contains("defender")
        || low.contains("error")
        || low.contains("bater")
        || low.contains("alerta")
    {
        NotifyKind::Alert
    } else {
        NotifyKind::System
    }
}

fn ipc_notify_queue_path() -> PathBuf {
    crate::models::app_data_dir().join("ipc").join("notify_queue.jsonl")
}

fn await_op<T: windows::core::RuntimeType>(
    op: windows::core::Result<IAsyncOperation<T>>,
    max_ms: u32,
) -> Option<T> {
    let op = op.ok()?;
    let steps = (max_ms / 10).max(1);
    for _ in 0..steps {
        match op.Status().ok()? {
            AsyncStatus::Completed => return op.GetResults().ok(),
            AsyncStatus::Started => std::thread::sleep(Duration::from_millis(10)),
            _ => return None,
        }
    }
    None
}

fn extract_user_notification(n: &UserNotification) -> Option<IncomingNotification> {
    let win_id = n.Id().ok()?;
    let app_name = n
        .AppInfo()
        .ok()
        .and_then(|ai| {
            ai.DisplayInfo()
                .ok()
                .and_then(|di| di.DisplayName().ok())
                .map(|s| s.to_string().trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    ai.AppUserModelId().ok().map(|s| {
                        let raw = s.to_string();
                        raw.rsplit(['!', '.'])
                            .next()
                            .unwrap_or("Sistema")
                            .to_string()
                    })
                })
        })
        .unwrap_or_else(|| "Windows".to_string());

    let toast_binding = KnownNotificationBindings::ToastGeneric().ok()?;
    let notif = n.Notification().ok()?;
    let visual = notif.Visual().ok()?;
    let binding = visual.GetBinding(&toast_binding).ok()?;
    let elems = binding.GetTextElements().ok()?;
    let count = elems.Size().unwrap_or(0);

    let mut lines: Vec<String> = Vec::with_capacity(count as usize);
    for i in 0..count {
        if let Ok(el) = elems.GetAt(i) {
            if let Ok(txt) = el.Text() {
                let s = txt.to_string().trim().to_string();
                if !s.is_empty() {
                    lines.push(s);
                }
            }
        }
    }

    if lines.is_empty() {
        return None;
    }

    let title = lines.remove(0);
    let body = if lines.is_empty() {
        app_name.clone()
    } else {
        lines.join(" · ")
    };

    let accent_kind = classify_app_kind(&app_name, &title);
    Some(IncomingNotification {
        win_id: Some(win_id),
        app_name,
        title,
        body,
        accent_kind,
    })
}

pub struct NotificationBridge {
    pub rx: Receiver<IncomingNotification>,
    pub listener_allowed: Arc<AtomicBool>,
    pub suppress_win: Arc<AtomicBool>,
}

impl NotificationBridge {
    pub fn spawn(initial_suppress_win: bool) -> Self {
        let (tx, rx) = mpsc::channel::<IncomingNotification>();
        let listener_allowed = Arc::new(AtomicBool::new(false));
        let suppress_win = Arc::new(AtomicBool::new(initial_suppress_win));

        let allow_c = listener_allowed.clone();
        let sup_c = suppress_win.clone();

        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }

            let (wake_tx, wake_rx) = mpsc::channel::<()>();
            let mut seen_win_ids: HashSet<u32> = HashSet::new();
            let mut listener: Option<UserNotificationListener> = None;
            let mut _event_token = None;

            if let Ok(l) = UserNotificationListener::Current() {
                let status = l
                    .GetAccessStatus()
                    .unwrap_or(UserNotificationListenerAccessStatus::Unspecified);
                let allowed = if status == UserNotificationListenerAccessStatus::Allowed {
                    true
                } else if status == UserNotificationListenerAccessStatus::Unspecified {
                    await_op(l.RequestAccessAsync(), 600)
                        .map(|s| s == UserNotificationListenerAccessStatus::Allowed)
                        .unwrap_or(false)
                } else {
                    false
                };

                allow_c.store(allowed, Ordering::Relaxed);
                if allowed {
                    // Seed currently-queued notifications silently so rebooting/starting Shell doesn't re-pop old history
                    if let Some(existing) = await_op(l.GetNotificationsAsync(NotificationKinds::Toast), 500) {
                        let cnt = existing.Size().unwrap_or(0);
                        for i in 0..cnt {
                            if let Ok(item) = existing.GetAt(i) {
                                if let Ok(id) = item.Id() {
                                    seen_win_ids.insert(id);
                                }
                            }
                        }
                    }

                    let w_tx = wake_tx.clone();
                    let handler = TypedEventHandler::<UserNotificationListener, UserNotificationChangedEventArgs>::new(
                        move |_, args| {
                            if let Some(a) = args.as_ref() {
                                if a.ChangeKind().ok() == Some(UserNotificationChangedKind::Added) {
                                    let _ = w_tx.send(());
                                }
                            }
                            Ok(())
                        },
                    );
                    if let Ok(tok) = l.NotificationChanged(&handler) {
                        _event_token = Some(tok);
                    }
                    listener = Some(l);
                }
            }

            let queue_path = ipc_notify_queue_path();
            let mut last_win_poll = Instant::now();

            loop {
                let wait_ms = if listener.is_some() { 1500 } else { 2200 };
                let woken = wake_rx.recv_timeout(Duration::from_millis(wait_ms)).is_ok();

                // Drain Aura companion app IPC notifications (`notify_queue.jsonl`)
                if std::fs::metadata(&queue_path).is_ok() {
                    let proc_path = queue_path.with_extension("jsonl.proc");
                    if std::fs::rename(&queue_path, &proc_path).is_ok() {
                        if let Ok(raw) = std::fs::read_to_string(&proc_path) {
                            for line in raw.lines() {
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                if let Ok(item) = serde_json::from_str::<IpcNotifyLine>(trimmed) {
                                    let title = item.title.trim().to_string();
                                    let body = item.body.trim().to_string();
                                    if title.is_empty() && body.is_empty() {
                                        continue;
                                    }
                                    let app = if item.app.trim().is_empty() {
                                        "AuraOS".to_string()
                                    } else {
                                        item.app.trim().to_string()
                                    };
                                    let kind = match item.kind.as_str() {
                                        "message" => NotifyKind::Message,
                                        "media" => NotifyKind::Media,
                                        "dev" => NotifyKind::Dev,
                                        "alert" => NotifyKind::Alert,
                                        _ => classify_app_kind(&app, &title),
                                    };
                                    let _ = tx.send(IncomingNotification {
                                        win_id: None,
                                        app_name: app,
                                        title: if title.is_empty() { "AuraOS".into() } else { title },
                                        body,
                                        accent_kind: kind,
                                    });
                                }
                            }
                        }
                        let _ = std::fs::remove_file(&proc_path);
                    }
                }

                // Query Windows Toast queue cleanly whenever NotificationChanged fires (plus 6s fallback)
                if let Some(ref l) = listener {
                    if woken || last_win_poll.elapsed() >= Duration::from_secs(6) {
                        last_win_poll = Instant::now();
                        while wake_rx.try_recv().is_ok() {}
                        if let Some(list) = await_op(l.GetNotificationsAsync(NotificationKinds::Toast), 450) {
                            let cnt = list.Size().unwrap_or(0);
                            if seen_win_ids.len() > 512 {
                                seen_win_ids.clear();
                            }
                            let do_suppress = sup_c.load(Ordering::Relaxed);
                            for i in 0..cnt {
                                let Ok(n) = list.GetAt(i) else { continue };
                                let Ok(id) = n.Id() else { continue };
                                if !seen_win_ids.insert(id) {
                                    continue;
                                }
                                if let Some(inc) = extract_user_notification(&n) {
                                    let _ = tx.send(inc);
                                }
                                if do_suppress {
                                    let _ = l.RemoveNotification(id);
                                }
                            }
                        }
                    }
                }
            }
        });

        Self {
            rx,
            listener_allowed,
            suppress_win,
        }
    }

    pub fn set_suppress_windows(&self, suppress: bool) {
        self.suppress_win.store(suppress, Ordering::Relaxed);
        apply_windows_toast_sound_suppression(suppress);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_crystal_chime_wav_header() {
        let wav = build_crystal_chime_wav();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        assert!(wav.len() > 20_000);
    }

    #[test]
    fn classifies_apps_into_accent_kinds() {
        assert_eq!(classify_app_kind("WhatsApp", "Hola"), NotifyKind::Message);
        assert_eq!(classify_app_kind("AuraSpotify", "Play"), NotifyKind::Media);
        assert_eq!(classify_app_kind("VS Code", "Build"), NotifyKind::Dev);
        assert_eq!(classify_app_kind("Windows Defender", "Alerta"), NotifyKind::Alert);
    }
}
