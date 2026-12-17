//! Real Windows Core Audio COM + IPolicyConfig (1-Click Output/Mic Switching) + WinRT SMTC Media Player

use crate::models::{now_unix_ms, AudioAppSession, AudioDevice, NowPlaying};
use crate::win32_shell::{get_process_info, is_process_running, launch_aura_app, to_wide};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, PCWSTR};
use windows::Win32::Foundation::S_OK;
use windows::Foundation::{AsyncStatus, IAsyncOperation};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession,
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionMediaProperties,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, EDataFlow, ERole,
    IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, IMMEndpoint,
    ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
};

const VK_MEDIA_NEXT: u8 = 0xB0;
const VK_MEDIA_PREV: u8 = 0xB1;
const VK_MEDIA_PLAY_PAUSE: u8 = 0xB3;

const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

#[windows::core::interface("F8679F50-850A-41CF-9C72-430F290290C8")]
unsafe trait IPolicyConfig: IUnknown {
    fn get_mix_format(&self, a: PCWSTR, b: *mut std::ffi::c_void) -> HRESULT;
    fn get_device_format(&self, a: PCWSTR, b: i32, c: *mut std::ffi::c_void) -> HRESULT;
    fn reset_device_format(&self, a: PCWSTR) -> HRESULT;
    fn set_device_format(&self, a: PCWSTR, b: *mut std::ffi::c_void, c: *mut std::ffi::c_void) -> HRESULT;
    fn get_processing_period(&self, a: PCWSTR, b: i32, c: *mut i64, d: *mut i64) -> HRESULT;
    fn set_processing_period(&self, a: PCWSTR, b: *mut i64) -> HRESULT;
    fn get_share_mode(&self, a: PCWSTR, b: *mut std::ffi::c_void) -> HRESULT;
    fn set_share_mode(&self, a: PCWSTR, b: *mut std::ffi::c_void) -> HRESULT;
    fn get_property_value(&self, a: PCWSTR, b: *const std::ffi::c_void, c: *mut std::ffi::c_void) -> HRESULT;
    fn set_property_value(&self, a: PCWSTR, b: *const std::ffi::c_void, c: *mut std::ffi::c_void) -> HRESULT;
    fn set_default_endpoint(&self, wsz_device_id: PCWSTR, role: u32) -> HRESULT;
    fn set_endpoint_visibility(&self, a: PCWSTR, b: i32) -> HRESULT;
}

#[windows::core::interface("568B9108-44BF-40B4-9006-86AFE5B5A620")]
unsafe trait IPolicyConfigVista: IUnknown {
    fn get_mix_format(&self, a: PCWSTR, b: *mut std::ffi::c_void) -> HRESULT;
    fn get_device_format(&self, a: PCWSTR, b: i32, c: *mut std::ffi::c_void) -> HRESULT;
    fn set_device_format(&self, a: PCWSTR, b: *mut std::ffi::c_void, c: *mut std::ffi::c_void) -> HRESULT;
    fn get_processing_period(&self, a: PCWSTR, b: i32, c: *mut i64, d: *mut i64) -> HRESULT;
    fn set_processing_period(&self, a: PCWSTR, b: *mut i64) -> HRESULT;
    fn get_share_mode(&self, a: PCWSTR, b: *mut std::ffi::c_void) -> HRESULT;
    fn set_share_mode(&self, a: PCWSTR, b: *mut std::ffi::c_void) -> HRESULT;
    fn get_property_value(&self, a: PCWSTR, b: *const std::ffi::c_void, c: *mut std::ffi::c_void) -> HRESULT;
    fn set_property_value(&self, a: PCWSTR, b: *const std::ffi::c_void, c: *mut std::ffi::c_void) -> HRESULT;
    fn set_default_endpoint(&self, wsz_device_id: PCWSTR, role: u32) -> HRESULT;
    fn set_endpoint_visibility(&self, a: PCWSTR, b: i32) -> HRESULT;
}

fn ensure_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn tap_media_key(vk: u8) {
    unsafe {
        keybd_event(vk, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
    }
}

/// Runs SMTC transport controls on a detached MTA thread with strict 220ms bound + panic shield
/// so clicking Play/Pause/Prev/Next with ZERO songs playing NEVER blocks or crashes AuraShell!
fn dispatch_media_transport(kind: u8) {
    std::thread::spawn(move || {
        let _ = std::panic::catch_unwind(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let mut handled = false;
            if let Some(mgr) = await_winrt_bounded(
                GlobalSystemMediaTransportControlsSessionManager::RequestAsync(),
                220,
            ) {
                if let Ok(sess) = mgr.GetCurrentSession() {
                    let op = match kind {
                        0 => sess.TryTogglePlayPauseAsync(),
                        1 => sess.TrySkipNextAsync(),
                        _ => sess.TrySkipPreviousAsync(),
                    };
                    if let Some(ok) = await_winrt_bounded(op, 220) {
                        handled = ok;
                    }
                }
            }
            if !handled {
                let vk = match kind {
                    0 => VK_MEDIA_PLAY_PAUSE,
                    1 => VK_MEDIA_NEXT,
                    _ => VK_MEDIA_PREV,
                };
                tap_media_key(vk);
            }
        });
    });
}

pub fn media_play_pause() {
    dispatch_media_transport(0);
}

pub fn media_next() {
    dispatch_media_transport(1);
}

pub fn media_prev() {
    dispatch_media_transport(2);
}

/// Seeks the active SMTC media session (YouTube, Spotify, Chrome, Edge, VLC...) to `frac` (0.0..=1.0).
/// Runs asynchronously on a detached MTA thread so clicking/dragging the timeline NEVER stalls the UI!
pub fn media_seek_fraction(frac: f32) {
    let frac = frac.clamp(0.0, 1.0) as f64;
    std::thread::spawn(move || {
        let _ = std::panic::catch_unwind(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            if let Some(mgr) = await_winrt_bounded(
                GlobalSystemMediaTransportControlsSessionManager::RequestAsync(),
                240,
            ) {
                if let Ok(sess) = mgr.GetCurrentSession() {
                    if let Ok(tl) = sess.GetTimelineProperties() {
                        let start = tl.StartTime().map(|t| t.Duration).unwrap_or(0);
                        let end = tl.EndTime().map(|t| t.Duration).unwrap_or(0);
                        if end > start {
                            let target = start + (((end - start) as f64) * frac).round() as i64;
                            let _ = await_winrt_bounded(
                                sess.TryChangePlaybackPositionAsync(target),
                                240,
                            );
                        }
                    }
                }
            }
        });
    });
}

thread_local! {
    static CACHED_SMTC_MGR: RefCell<Option<GlobalSystemMediaTransportControlsSessionManager>> = const { RefCell::new(None) };
    static LAST_SMTC_COVERS: RefCell<HashMap<String, (String, Option<String>)>> = RefCell::new(HashMap::new());
}

fn aura_ipc_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("AuraShell").join("ipc");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn aura_cover_cache_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("AuraShell").join("cache");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn fnv1a_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn cache_cover_bytes(prefix: &str, bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > 16 * 1024 * 1024 {
        return None;
    }
    let dir = aura_cover_cache_dir();
    let hash = fnv1a_hash(bytes);
    let ext = if bytes.starts_with(b"\x89PNG") { "png" } else { "jpg" };
    let stem = format!("cover_{prefix}_");
    let dst = dir.join(format!("{stem}{hash:016x}.{ext}"));
    if dst.exists() && std::fs::metadata(&dst).map(|m| m.len() == bytes.len() as u64).unwrap_or(false) {
        return Some(dst.to_string_lossy().into_owned());
    }
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().starts_with(&stem) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let tmp = dst.with_extension("tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &dst);
        if dst.exists() {
            return Some(dst.to_string_lossy().into_owned());
        }
    }
    None
}

fn cache_cover_from_ipc_file(prefix: &str, src: &Path) -> Option<String> {
    let meta = std::fs::metadata(src).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > 16 * 1024 * 1024 {
        return None;
    }
    let bytes = std::fs::read(src).ok()?;
    cache_cover_bytes(prefix, &bytes)
}

fn extract_smtc_thumbnail(
    props: &GlobalSystemMediaTransportControlsSessionMediaProperties,
    prefix: &str,
) -> Option<String> {
    let thumb_ref = props.Thumbnail().ok()?;
    let stream = await_winrt_bounded(thumb_ref.OpenReadAsync(), 180)?;
    let size = stream.Size().ok()?;
    if size == 0 || size > 8 * 1024 * 1024 {
        return None;
    }
    let sz = size as u32;
    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    let load_op = reader.LoadAsync(sz).ok().and_then(|op| op.cast::<IAsyncOperation<u32>>().ok());
    await_winrt_bounded(load_op.ok_or_else(windows::core::Error::empty), 180)?;
    let mut bytes = vec![0u8; sz as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    cache_cover_bytes(prefix, &bytes)
}

fn get_cached_smtc_manager() -> Option<GlobalSystemMediaTransportControlsSessionManager> {
    if let Some(existing) = CACHED_SMTC_MGR.with(|c| c.borrow().clone()) {
        return Some(existing);
    }
    let fresh = await_winrt_bounded(
        GlobalSystemMediaTransportControlsSessionManager::RequestAsync(),
        250,
    )?;
    CACHED_SMTC_MGR.with(|c| *c.borrow_mut() = Some(fresh.clone()));
    Some(fresh)
}

fn current_utc_filetime_100ns() -> i64 {
    // 100-nanosecond intervals between 1601-01-01 and 1970-01-01
    const UNIX_EPOCH_FT: i64 = 116_444_736_000_000_000;
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    UNIX_EPOCH_FT + (dur.as_secs() as i64) * 10_000_000 + (dur.subsec_nanos() as i64) / 100
}

/// Non-blocking bounded wait for WinRT IAsyncOperation (prevents STA COM deadlocks if Edge/Spotify stalls!)
fn await_winrt_bounded<T: windows::core::RuntimeType>(
    op: windows::core::Result<IAsyncOperation<T>>,
    max_ms: u32,
) -> Option<T> {
    let op = op.ok()?;
    let steps = (max_ms / 8).max(1);
    for _ in 0..steps {
        match op.Status().ok()? {
            AsyncStatus::Completed => return op.GetResults().ok(),
            AsyncStatus::Started => std::thread::sleep(std::time::Duration::from_millis(8)),
            _ => return None,
        }
    }
    None
}

fn parse_smtc_session(
    sess: &GlobalSystemMediaTransportControlsSession,
    cover_prefix: Option<&str>,
) -> Option<(String, NowPlaying)> {
    let is_playing = sess
        .GetPlaybackInfo()
        .and_then(|pi| pi.PlaybackStatus())
        .map(|st| st == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
        .unwrap_or(false);

    let src_raw = sess.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default();
    let source_app = friendly_smtc_source(&src_raw);

    let mut position_sec = 0.0f64;
    let mut duration_sec = 0.0f64;
    let mut has_timeline = false;
    let sampled_at_unix_ms = now_unix_ms();

    if let Ok(tl) = sess.GetTimelineProperties() {
        let start = tl.StartTime().map(|t| t.Duration).unwrap_or(0);
        let end = tl.EndTime().map(|t| t.Duration).unwrap_or(0);
        let pos = tl.Position().map(|t| t.Duration).unwrap_or(0);
        let last_upd = tl.LastUpdatedTime().map(|dt| dt.UniversalTime).unwrap_or(0);
        if end > start {
            let dur_s = (end - start) as f64 / 10_000_000.0;
            if (1.0..=86_400.0).contains(&dur_s) {
                let mut pos_s = (pos - start).max(0) as f64 / 10_000_000.0;
                if is_playing && last_upd > 0 {
                    let now_ft = current_utc_filetime_100ns();
                    if now_ft > last_upd {
                        let drift_s = (now_ft - last_upd) as f64 / 10_000_000.0;
                        if drift_s > 0.0 && drift_s < dur_s + 5.0 {
                            pos_s += drift_s;
                        }
                    }
                }
                position_sec = pos_s.clamp(0.0, dur_s);
                duration_sec = dur_s;
                has_timeline = true;
            }
        }
    }

    let props = await_winrt_bounded(sess.TryGetMediaPropertiesAsync(), 250)?;
    let title = props.Title().map(|s| s.to_string()).unwrap_or_default().trim().to_string();
    if title.is_empty() {
        return None;
    }
    let artist = props.Artist().map(|s| s.to_string()).unwrap_or_default().trim().to_string();
    let album = props.AlbumTitle().map(|s| s.to_string()).unwrap_or_default().trim().to_string();

    let cover_path = cover_prefix.and_then(|prefix| {
        let track_sig = format!("{title}|{artist}|{album}");
        let cached = LAST_SMTC_COVERS.with(|map| {
            map.borrow()
                .get(prefix)
                .filter(|(sig, p)| sig == &track_sig && p.as_deref().is_some_and(|f| Path::new(f).exists()))
                .and_then(|(_, p)| p.clone())
        });
        if cached.is_some() {
            return cached;
        }
        let fresh = extract_smtc_thumbnail(&props, prefix);
        LAST_SMTC_COVERS.with(|map| {
            map.borrow_mut().insert(prefix.to_string(), (track_sig, fresh.clone()));
        });
        fresh
    });

    Some((
        src_raw,
        NowPlaying {
            title,
            artist,
            album,
            source_app,
            cover_path,
            is_playing,
            active: true,
            position_sec,
            duration_sec,
            has_timeline,
            sampled_at_unix_ms,
        },
    ))
}

#[derive(serde::Deserialize)]
struct IpcNowPlaying {
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    album: String,
    #[serde(default)]
    is_playing: bool,
    #[serde(default)]
    position_sec: f64,
    #[serde(default)]
    duration_sec: f64,
    #[serde(default)]
    updated_unix_ms: u64,
}

fn read_ipc_media(
    ipc_file: &str,
    cover_file: &str,
    cover_prefix: &str,
    default_app: &str,
    exe_stem: &str,
) -> Option<NowPlaying> {
    let dir = aura_ipc_dir();
    let text = std::fs::read_to_string(dir.join(ipc_file)).ok()?;
    let ipc: IpcNowPlaying = serde_json::from_str(&text).ok()?;
    let title = ipc.title.trim().to_string();
    if title.is_empty() {
        return None;
    }
    let age = now_unix_ms().saturating_sub(ipc.updated_unix_ms);
    if age > 3_600_000 || (age > 15_000 && !is_process_running(exe_stem)) {
        return None;
    }
    let has_tl = ipc.duration_sec >= 1.0 && ipc.duration_sec <= 86_400.0;
    let cover_path = cache_cover_from_ipc_file(cover_prefix, &dir.join(cover_file));
    Some(NowPlaying {
        title,
        artist: ipc.artist.trim().to_string(),
        album: ipc.album.trim().to_string(),
        source_app: default_app.to_string(),
        cover_path,
        is_playing: ipc.is_playing,
        active: true,
        position_sec: ipc.position_sec.clamp(0.0, ipc.duration_sec.max(0.0)),
        duration_sec: ipc.duration_sec.max(0.0),
        has_timeline: has_tl,
        sampled_at_unix_ms: if ipc.updated_unix_ms > 0 { ipc.updated_unix_ms } else { now_unix_ms() },
    })
}

fn session_matches_source(raw_id: &str, target: &str) -> bool {
    let low = raw_id.to_lowercase();
    if target == "spotify" {
        low.contains("spotify") || low.contains("auraspotify")
    } else {
        low.contains("ytm") || low.contains("auramusic") || low.contains("youtube")
    }
}

/// Real Windows SMTC live track title + artist + playback state + EXACT synced timeline (YouTube, Spotify, VLC...)
/// Uses a cached SMTC session manager (ZERO per-second WinRT broker RequestAsync leaks!)
pub fn get_now_playing() -> NowPlaying {
    if let Some(mgr) = get_cached_smtc_manager() {
        let sess = match mgr.GetCurrentSession() {
            Ok(s) => Ok(s),
            Err(_) => {
                CACHED_SMTC_MGR.with(|c| *c.borrow_mut() = None);
                get_cached_smtc_manager()
                    .map(|m2| m2.GetCurrentSession())
                    .unwrap_or(Err(windows::core::Error::empty()))
            }
        };
        if let Ok(s) = sess {
            if let Some((raw_id, mut np)) = parse_smtc_session(&s, Some("main")) {
                if np.cover_path.is_none() {
                    if session_matches_source(&raw_id, "spotify") {
                        np.cover_path = cache_cover_from_ipc_file("main", &aura_ipc_dir().join("spotify_cover.jpg"));
                    } else if session_matches_source(&raw_id, "ytm") {
                        np.cover_path = cache_cover_from_ipc_file("main", &aura_ipc_dir().join("ytm_cover.jpg"));
                    }
                }
                return np;
            }
        }
    }
    if let Some(sp) = read_ipc_media("spotify_now_playing.json", "spotify_cover.jpg", "sp", "AuraSpotify", "auraspotify") {
        if sp.is_playing {
            return sp;
        }
    }
    if let Some(ytm) = read_ipc_media("ytm_now_playing.json", "ytm_cover.jpg", "ytm", "AuraMusic", "auramusic") {
        if ytm.is_playing {
            return ytm;
        }
    }
    NowPlaying::default()
}

/// Returns live per-source metadata `(spotify_media, ytm_media)` for floating Desktop Album Widgets.
pub fn get_source_media() -> (NowPlaying, NowPlaying) {
    let mut sp = read_ipc_media("spotify_now_playing.json", "spotify_cover.jpg", "sp", "AuraSpotify", "auraspotify");
    let mut ytm = read_ipc_media("ytm_now_playing.json", "ytm_cover.jpg", "ytm", "AuraMusic", "auramusic");

    if sp.is_none() || ytm.is_none() {
        if let Some(mgr) = get_cached_smtc_manager() {
            if let Ok(sessions) = mgr.GetSessions() {
                let count = sessions.Size().unwrap_or(0);
                for i in 0..count {
                    let Ok(sess) = sessions.GetAt(i) else { continue };
                    let raw_id = sess.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default();
                    if sp.is_none() && session_matches_source(&raw_id, "spotify") {
                        if let Some((_, np)) = parse_smtc_session(&sess, Some("sp")) {
                            sp = Some(np);
                        }
                    } else if ytm.is_none() && session_matches_source(&raw_id, "ytm") {
                        if let Some((_, np)) = parse_smtc_session(&sess, Some("ytm")) {
                            ytm = Some(np);
                        }
                    }
                }
            }
        }
    }

    (
        sp.unwrap_or_else(|| NowPlaying {
            source_app: "AuraSpotify".to_string(),
            title: "AuraSpotify".to_string(),
            artist: "Abre AuraSpotify para escuchar".to_string(),
            ..NowPlaying::default()
        }),
        ytm.unwrap_or_else(|| NowPlaying {
            source_app: "AuraMusic".to_string(),
            title: "AuraMusic".to_string(),
            artist: "Abre AuraMusic para escuchar".to_string(),
            ..NowPlaying::default()
        }),
    )
}

pub fn media_control_target(source: &str, cmd: &str) {
    let (ipc_file, exe_name, exe_stem) = if source == "spotify" {
        ("spotify_cmd.txt", "AuraSpotify.exe", "auraspotify")
    } else {
        ("ytm_cmd.txt", "AuraMusic.exe", "auramusic")
    };
    if cmd == "focus" {
        if is_process_running(exe_stem) {
            let _ = std::fs::write(aura_ipc_dir().join(ipc_file), "focus\n");
        } else {
            let _ = launch_aura_app(exe_name, None);
        }
        return;
    }
    if is_process_running(exe_stem) {
        let _ = std::fs::write(aura_ipc_dir().join(ipc_file), format!("{cmd}\n"));
        return;
    }
    let src_owned = source.to_string();
    let cmd_owned = cmd.to_string();
    std::thread::spawn(move || {
        let _ = std::panic::catch_unwind(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let Some(mgr) = await_winrt_bounded(GlobalSystemMediaTransportControlsSessionManager::RequestAsync(), 220) else {
                return;
            };
            let Ok(sessions) = mgr.GetSessions() else { return };
            let count = sessions.Size().unwrap_or(0);
            for i in 0..count {
                let Ok(sess) = sessions.GetAt(i) else { continue };
                let raw_id = sess.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default();
                if !session_matches_source(&raw_id, &src_owned) {
                    continue;
                }
                match cmd_owned.as_str() {
                    "play_pause" => {
                        let _ = await_winrt_bounded(sess.TryTogglePlayPauseAsync(), 220);
                    }
                    "next" => {
                        let _ = await_winrt_bounded(sess.TrySkipNextAsync(), 220);
                    }
                    "prev" => {
                        let _ = await_winrt_bounded(sess.TrySkipPreviousAsync(), 220);
                    }
                    _ => {}
                }
                break;
            }
        });
    });
}

pub fn media_seek_target(source: &str, frac: f32) {
    let frac = frac.clamp(0.0, 1.0) as f64;
    let (ipc_file, exe_stem) = if source == "spotify" {
        ("spotify_cmd.txt", "auraspotify")
    } else {
        ("ytm_cmd.txt", "auramusic")
    };
    if is_process_running(exe_stem) {
        let _ = std::fs::write(aura_ipc_dir().join(ipc_file), format!("seek:{frac:.4}\n"));
        return;
    }
    let src_owned = source.to_string();
    std::thread::spawn(move || {
        let _ = std::panic::catch_unwind(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let Some(mgr) = await_winrt_bounded(GlobalSystemMediaTransportControlsSessionManager::RequestAsync(), 220) else {
                return;
            };
            let Ok(sessions) = mgr.GetSessions() else { return };
            let count = sessions.Size().unwrap_or(0);
            for i in 0..count {
                let Ok(sess) = sessions.GetAt(i) else { continue };
                let raw_id = sess.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default();
                if session_matches_source(&raw_id, &src_owned) {
                    if let Ok(tl) = sess.GetTimelineProperties() {
                        let start = tl.StartTime().map(|t| t.Duration).unwrap_or(0);
                        let end = tl.EndTime().map(|t| t.Duration).unwrap_or(0);
                        if end > start {
                            let target = start + (((end - start) as f64) * frac).round() as i64;
                            let _ = await_winrt_bounded(sess.TryChangePlaybackPositionAsync(target), 220);
                        }
                        break;
                    }
                }
            }
        });
    });
}

fn friendly_smtc_source(raw: &str) -> String {
    let low = raw.to_lowercase();
    if low.contains("auraspotify") { return "AuraSpotify".to_string(); }
    if low.contains("spotify") { return "Spotify".to_string(); }
    if low.contains("auramusic") || low.contains("ytm") { return "AuraMusic".to_string(); }
    if low.contains("msedge") || low.contains("edge") { return "Microsoft Edge".to_string(); }
    if low.contains("chrome") { return "Google Chrome".to_string(); }
    if low.contains("firefox") { return "Firefox".to_string(); }
    if low.contains("brave") { return "Brave".to_string(); }
    if low.contains("vlc") { return "VLC".to_string(); }
    if low.contains("discord") { return "Discord".to_string(); }
    "Multimedia".to_string()
}

// ==================== MASTER VOLUME ====================

fn default_endpoint_volume() -> Option<IAudioEndpointVolume> {
    ensure_com();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let dev: IMMDevice = en.GetDefaultAudioEndpoint(eRender, eMultimedia).ok()?;
        dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

pub fn get_master_volume() -> (i32, bool) {
    if let Some(ep) = default_endpoint_volume() {
        unsafe {
            let scalar = ep.GetMasterVolumeLevelScalar().unwrap_or(0.5);
            let muted = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            return ((scalar.clamp(0.0, 1.0) * 100.0).round() as i32, muted);
        }
    }
    (50, false)
}

pub fn set_master_volume(percent: i32) {
    if let Some(ep) = default_endpoint_volume() {
        unsafe {
            let scalar = (percent.clamp(0, 100) as f32) / 100.0;
            let _ = ep.SetMute(false, std::ptr::null());
            let _ = ep.SetMasterVolumeLevelScalar(scalar, std::ptr::null());
        }
    }
}

pub fn toggle_master_mute() -> bool {
    if let Some(ep) = default_endpoint_volume() {
        unsafe {
            let cur = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            let _ = ep.SetMute(!cur, std::ptr::null());
            return !cur;
        }
    }
    false
}

// ==================== OUTPUT & MICROPHONE DEVICE SWITCHING ====================

fn query_default_endpoint_id(en: &IMMDeviceEnumerator, flow: EDataFlow, role: ERole) -> Option<String> {
    unsafe {
        let dev = en.GetDefaultAudioEndpoint(flow, role).ok()?;
        let p = dev.GetId().ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

pub fn get_audio_devices(capture: bool) -> Vec<AudioDevice> {
    ensure_com();
    let mut list = Vec::new();
    unsafe {
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return list;
        };
        let flow = if capture { eCapture } else { eRender };
        let def_id = query_default_endpoint_id(&en, flow, eConsole)
            .or_else(|| query_default_endpoint_id(&en, flow, eMultimedia))
            .unwrap_or_default();

        let Ok(col) = en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else { return list };
        let count = col.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(dev) = col.Item(i) else { continue };
            let id = match dev.GetId() {
                Ok(p) => {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const _));
                    s
                }
                Err(_) => continue,
            };

            let mut friendly = id.clone();
            if let Ok(store) = dev.OpenPropertyStore(STGM_READ) {
                if let Ok(pv) = store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) {
                    let s = pv.to_string();
                    if !s.is_empty() {
                        friendly = s;
                    }
                }
            }

            let (short_name, sub_label) = split_device_name(&friendly);
            list.push(AudioDevice {
                is_default: id.eq_ignore_ascii_case(&def_id),
                id,
                full_name: friendly,
                short_name,
                sub_label,
                is_capture: capture,
            });
        }
    }
    list.sort_by(|a, b| b.is_default.cmp(&a.is_default).then_with(|| a.short_name.to_lowercase().cmp(&b.short_name.to_lowercase())));
    list
}

fn format_audio_output_signal(seq_ms: u64, device_id: &str) -> String {
    format!("{seq_ms}\n{device_id}\n")
}

#[cfg(test)]
fn parse_audio_output_signal(raw: &str) -> Option<(u64, String)> {
    let mut lines = raw.lines();
    let seq = lines.next()?.trim().parse::<u64>().ok()?;
    let id = lines.next().unwrap_or("").trim().to_string();
    Some((seq, id))
}

fn write_audio_output_signal_to(dir: &Path, seq_ms: u64, device_id: &str) -> bool {
    let _ = std::fs::create_dir_all(dir);
    let dst = dir.join("audio_output_changed.txt");
    let tmp = dir.join(format!("audio_output_changed.tmp.{}", std::process::id()));
    let body = format_audio_output_signal(seq_ms, device_id);
    if std::fs::write(&tmp, body.as_bytes()).is_ok() {
        if std::fs::rename(&tmp, &dst).is_ok() {
            return true;
        }
        let _ = std::fs::remove_file(&dst);
        if std::fs::rename(&tmp, &dst).is_ok() {
            return true;
        }
        let _ = std::fs::remove_file(&tmp);
    }
    std::fs::write(&dst, body.as_bytes()).is_ok()
}

fn notify_audio_output_changed(device_id: &str) {
    let dir = aura_ipc_dir();
    let seq = now_unix_ms().max(1);
    let _ = write_audio_output_signal_to(&dir, seq, device_id);
}

unsafe fn apply_default_endpoint_com(device_id: &str) -> bool {
    let w = to_wide(device_id);
    let mut console_ok = false;
    let mut media_ok = false;

    if let Ok(policy) = CoCreateInstance::<_, IPolicyConfig>(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) {
        console_ok = policy.set_default_endpoint(PCWSTR(w.as_ptr()), eConsole.0 as u32).is_ok();
        media_ok = policy.set_default_endpoint(PCWSTR(w.as_ptr()), eMultimedia.0 as u32).is_ok();
        let _ = policy.set_default_endpoint(PCWSTR(w.as_ptr()), eCommunications.0 as u32);
    }

    if !console_ok || !media_ok {
        if let Ok(vista) = CoCreateInstance::<_, IPolicyConfigVista>(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) {
            if !console_ok {
                console_ok = vista.set_default_endpoint(PCWSTR(w.as_ptr()), eConsole.0 as u32).is_ok();
            }
            if !media_ok {
                media_ok = vista.set_default_endpoint(PCWSTR(w.as_ptr()), eMultimedia.0 as u32).is_ok();
            }
            let _ = vista.set_default_endpoint(PCWSTR(w.as_ptr()), eCommunications.0 as u32);
        }
    }

    console_ok && media_ok || console_ok || media_ok
}

fn run_on_mta_or_inline<F, T>(f: F) -> Option<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
            return Some(f());
        }
    }
    std::thread::spawn(move || unsafe {
        let co_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let out = f();
        if co_ok {
            CoUninitialize();
        }
        out
    })
    .join()
    .ok()
}

pub fn set_default_audio_device(device_id: &str) -> bool {
    if device_id.trim().is_empty() {
        return false;
    }
    let id_owned = device_id.to_string();
    let res = run_on_mta_or_inline(move || unsafe {
        if !apply_default_endpoint_com(&id_owned) {
            return (false, false);
        }
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return (true, true);
        };
        let w = to_wide(&id_owned);
        let flow = en
            .GetDevice(PCWSTR(w.as_ptr()))
            .ok()
            .and_then(|d| d.cast::<IMMEndpoint>().ok())
            .and_then(|ep| ep.GetDataFlow().ok())
            .unwrap_or(eRender);

        let mut verified = false;
        for attempt in 0..4 {
            let c_id = query_default_endpoint_id(&en, flow, eConsole).unwrap_or_default();
            let m_id = query_default_endpoint_id(&en, flow, eMultimedia).unwrap_or_default();
            if c_id.eq_ignore_ascii_case(&id_owned) && m_id.eq_ignore_ascii_case(&id_owned) {
                verified = true;
                break;
            }
            if attempt == 1 {
                let _ = apply_default_endpoint_com(&id_owned);
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        if !verified {
            let c_ok = query_default_endpoint_id(&en, flow, eConsole)
                .is_some_and(|s| s.eq_ignore_ascii_case(&id_owned));
            let m_ok = query_default_endpoint_id(&en, flow, eMultimedia)
                .is_some_and(|s| s.eq_ignore_ascii_case(&id_owned));
            verified = c_ok || m_ok;
        }
        (verified, flow == eRender)
    });

    match res {
        Some((ok, is_render)) => {
            if ok && is_render {
                notify_audio_output_changed(device_id);
            }
            ok
        }
        None => false,
    }
}

fn split_device_name(full: &str) -> (String, String) {
    if let Some(open) = full.find('(') {
        if full.ends_with(')') && open > 0 {
            let head = full[..open].trim();
            let tail = full[open + 1..full.len() - 1].trim();
            let low = head.to_lowercase();
            if matches!(low.as_str(), "altavoces" | "speakers" | "micrófono" | "microphone" | "auriculares") {
                return (tail.to_string(), head.to_string());
            }
            return (head.to_string(), tail.to_string());
        }
    }
    (full.to_string(), String::new())
}

// ==================== PER-APP GROUPED VOLUME MIXER ====================

fn friendly_app_name(proc_name: &str) -> String {
    match proc_name.to_lowercase().as_str() {
        "msedge" => "Microsoft Edge".to_string(),
        "chrome" => "Google Chrome".to_string(),
        "brave" => "Brave".to_string(),
        "firefox" => "Firefox".to_string(),
        "opera" => "Opera".to_string(),
        "spotify" => "Spotify".to_string(),
        "discord" => "Discord".to_string(),
        "whatsapp" => "WhatsApp".to_string(),
        "telegram" => "Telegram".to_string(),
        "leagueclientux" | "leagueclientuxrender" | "league of legends" => "League of Legends".to_string(),
        "riotclientservices" | "riotclientux" | "riotclientuxrender" => "Riot Client".to_string(),
        "valorant-win64-shipping" | "valorant" => "VALORANT".to_string(),
        "fortniteclient-win64-shipping" => "Fortnite".to_string(),
        "wallpaper64" | "wallpaper32" => "Wallpaper Engine".to_string(),
        "antigravity" => "Antigravity".to_string(),
        "steamwebhelper" | "steam" => "Steam".to_string(),
        "epicgameslauncher" => "Epic Games".to_string(),
        "obs64" => "OBS Studio".to_string(),
        "vlc" => "VLC Media Player".to_string(),
        "code" => "VS Code".to_string(),
        "aurabeats" | "lemonstudio" => "AuraBeats DAW".to_string(),
        "aurawallpaper" => "AuraOS Fondos".to_string(),
        "aurashell" => "AuraOS".to_string(),
        "" => String::new(),
        other => {
            let mut ch = other.chars();
            match ch.next() {
                Some(first) => first.to_uppercase().collect::<String>() + ch.as_str(),
                None => String::new(),
            }
        }
    }
}

/// Fallback process stem extractor from Core Audio SessionIdentifier (works even for elevated/protected apps!)
fn stem_from_session_id(ctrl2: &IAudioSessionControl2) -> String {
    unsafe {
        if let Ok(p) = ctrl2.GetSessionIdentifier() {
            let s = p.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
            // Format: "...|\Device\HarddiskVolume3\...\msedge.exe%b{guid}"
            let cut = s.split("%b").next().unwrap_or(&s);
            if let Some(pos) = cut.rfind('\\') {
                let file = &cut[pos + 1..];
                let stem = file.strip_suffix(".exe")
                    .or_else(|| file.strip_suffix(".EXE"))
                    .unwrap_or(file);
                if !stem.is_empty() && !stem.contains('{') {
                    return stem.to_string();
                }
            }
        }
        if let Ok(p) = ctrl2.GetDisplayName() {
            let s = p.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
            let trimmed = s.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('@') {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

fn all_active_render_devices() -> Vec<IMMDevice> {
    ensure_com();
    let mut devices = Vec::new();
    let mut seen = HashSet::new();
    unsafe {
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return devices;
        };
        if let Ok(def) = en.GetDefaultAudioEndpoint(eRender, eMultimedia) {
            if let Ok(p) = def.GetId() {
                let s = p.to_string().unwrap_or_default().to_lowercase();
                windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
                seen.insert(s);
            }
            devices.push(def);
        }
        if let Ok(col) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) {
            let count = col.GetCount().unwrap_or(0);
            for i in 0..count {
                if let Ok(dev) = col.Item(i) {
                    if let Ok(p) = dev.GetId() {
                        let s = p.to_string().unwrap_or_default().to_lowercase();
                        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
                        if seen.insert(s) {
                            devices.push(dev);
                        }
                    }
                }
            }
        }
    }
    devices
}

pub fn get_app_audio_sessions() -> Vec<AudioAppSession> {
    let devices = all_active_render_devices();
    let mut grouped: HashMap<String, AudioAppSession> = HashMap::new();
    let mut sys_sounds: Option<AudioAppSession> = None;

    unsafe {
        for (d_idx, dev) in devices.iter().enumerate() {
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(sess_enum) = mgr.GetSessionEnumerator() else { continue };
            let count = sess_enum.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(base) = sess_enum.GetSession(i) else { continue };
                let Ok(ctrl2) = base.cast::<IAudioSessionControl2>() else { continue };
                let Ok(vol) = base.cast::<ISimpleAudioVolume>() else { continue };

                let state = ctrl2.GetState().map(|s| s.0).unwrap_or(2);
                if state == 2 {
                    continue; // Expired
                }
                let level = vol.GetMasterVolume().unwrap_or(1.0);
                let muted = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                let pct = (level.clamp(0.0, 1.0) * 100.0).round() as i32;
                let pid = ctrl2.GetProcessId().unwrap_or(0);

                // CRITICAL COM FIX: IsSystemSoundsSession() returns S_OK (0) for System Sounds
                // and S_FALSE (1) for normal apps! In windows-rs, S_FALSE.is_ok() is TRUE,
                // so we MUST compare strictly with == S_OK!
                let is_sys_session = pid == 0 || ctrl2.IsSystemSoundsSession() == S_OK;
                if is_sys_session {
                    if d_idx == 0 && sys_sounds.is_none() {
                        sys_sounds = Some(AudioAppSession {
                            display_name: "Sonidos del sistema".to_string(),
                            exe_path: String::new(),
                            volume_percent: pct,
                            is_muted: muted,
                            pids: vec![0],
                        });
                    }
                    continue;
                }

                let (mut pn, exe) = get_process_info(pid);
                if pn.is_empty() {
                    pn = stem_from_session_id(&ctrl2);
                }
                let name = friendly_app_name(&pn);
                if name.is_empty() {
                    continue;
                }
                let key = name.to_lowercase();
                if let Some(entry) = grouped.get_mut(&key) {
                    if !entry.pids.contains(&pid) {
                        entry.pids.push(pid);
                    }
                    if entry.exe_path.is_empty() && !exe.is_empty() {
                        entry.exe_path = exe;
                    }
                } else {
                    grouped.insert(
                        key,
                        AudioAppSession {
                            display_name: name,
                            exe_path: exe,
                            volume_percent: pct,
                            is_muted: muted,
                            pids: vec![pid],
                        },
                    );
                }
            }
        }
    }

    let mut out: Vec<AudioAppSession> = grouped.into_values().collect();
    out.sort_by(|a, b| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()));
    out.truncate(12);
    if let Some(sys) = sys_sounds {
        out.push(sys);
    }
    out
}

pub fn set_app_session_volume(pids: &[u32], percent: i32) {
    let scalar = (percent.clamp(0, 100) as f32) / 100.0;
    mutate_app_sessions(pids, |vol| unsafe {
        let _ = vol.SetMute(false, std::ptr::null());
        let _ = vol.SetMasterVolume(scalar, std::ptr::null());
    });
}

pub fn set_app_session_mute(pids: &[u32], muted: bool) {
    mutate_app_sessions(pids, |vol| unsafe {
        let _ = vol.SetMute(muted, std::ptr::null());
    });
}

fn mutate_app_sessions<F: Fn(&ISimpleAudioVolume)>(pids: &[u32], f: F) {
    let devices = all_active_render_devices();
    let is_sys = pids.contains(&0);
    unsafe {
        for (d_idx, dev) in devices.iter().enumerate() {
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(sess_enum) = mgr.GetSessionEnumerator() else { continue };
            let count = sess_enum.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(base) = sess_enum.GetSession(i) else { continue };
                let Ok(ctrl2) = base.cast::<IAudioSessionControl2>() else { continue };
                let Ok(vol) = base.cast::<ISimpleAudioVolume>() else { continue };
                let pid = ctrl2.GetProcessId().unwrap_or(0);
                if is_sys && d_idx == 0 && (pid == 0 || ctrl2.IsSystemSoundsSession() == S_OK) {
                    f(&vol);
                } else if !is_sys && pid != 0 && ctrl2.IsSystemSoundsSession() != S_OK && pids.contains(&pid) {
                    f(&vol);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_output_ipc_signal_writes_timestamp_and_device_id() {
        let tmp_dir = std::env::temp_dir().join(format!("aura_audio_sig_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let dev_id = "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}";
        assert!(write_audio_output_signal_to(&tmp_dir, 1_797_400_000_123, dev_id));
        let raw = std::fs::read_to_string(tmp_dir.join("audio_output_changed.txt")).expect("read signal");
        let parsed = parse_audio_output_signal(&raw).expect("parse signal");
        assert_eq!(parsed.0, 1_797_400_000_123);
        assert_eq!(parsed.1, dev_id);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn set_default_audio_device_reapplies_current_default_both_roles() {
        let devices = get_audio_devices(false);
        let Some(cur) = devices.into_iter().find(|d| d.is_default) else {
            return; // No active render endpoint on headless CI
        };
        assert!(
            set_default_audio_device(&cur.id),
            "set_default_audio_device failed for {}",
            cur.full_name
        );
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let en = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .expect("IMMDeviceEnumerator");
            let c_id = query_default_endpoint_id(&en, eRender, eConsole).unwrap_or_default();
            let m_id = query_default_endpoint_id(&en, eRender, eMultimedia).unwrap_or_default();
            assert!(
                c_id.eq_ignore_ascii_case(&cur.id),
                "eConsole mismatch: expected {}, got {}",
                cur.id,
                c_id
            );
            assert!(
                m_id.eq_ignore_ascii_case(&cur.id),
                "eMultimedia mismatch: expected {}, got {}",
                cur.id,
                m_id
            );
        }
    }
}
