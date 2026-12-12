//! AuraOS Desktop Widget IPC Bridge for AuraSpotify (Spotifast).
//! - Atomically writes `%LOCALAPPDATA%\AuraShell\ipc\spotify_now_playing.json` (~500ms throttle or track/play change).
//! - Caches album cover image in `%LOCALAPPDATA%\AuraShell\ipc\spotify_cover.jpg`.
//! - Consumes `%LOCALAPPDATA%\AuraShell\ipc\spotify_cmd.txt` for instant widget control (`play_pause`, `next`, `prev`, `focus`, `seek:<frac>`).

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::model::Action;

#[derive(Serialize)]
struct IpcNowPlaying<'a> {
    title: &'a str,
    artist: &'a str,
    album: &'a str,
    cover_path: Option<&'a str>,
    cover_url: Option<&'a str>,
    is_playing: bool,
    position_sec: f64,
    duration_sec: f64,
    updated_unix_ms: u64,
    source: &'static str,
}

#[derive(Default)]
struct IpcCache {
    last_write: Option<Instant>,
    last_cmd_poll: Option<Instant>,
    last_sig: String,
    last_playing: Option<bool>,
    last_cover_url: Option<String>,
    downloading_url: Option<String>,
}

static IPC_STATE: OnceLock<Mutex<IpcCache>> = OnceLock::new();

fn ipc_dir() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join("AuraShell").join("ipc"))
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn publish_now_playing(
    title: Option<&str>,
    artist: Option<&str>,
    album: Option<&str>,
    cover_url: Option<&str>,
    cached_art: Option<&Path>,
    is_playing: bool,
    position_ms: u32,
    duration_ms: u32,
) {
    if cfg!(test) {
        return;
    }
    let Some(dir) = ipc_dir() else {
        return;
    };
    let Ok(mut st) = IPC_STATE.get_or_init(|| Mutex::new(IpcCache::default())).lock() else {
        return;
    };

    let t = title.unwrap_or("").trim();
    let a = artist.unwrap_or("").trim();
    let al = album.unwrap_or("").trim();
    let sig = format!("{t}\t{a}\t{al}\t{}", cover_url.unwrap_or(""));
    let state_changed = st.last_sig != sig || st.last_playing != Some(is_playing);
    let playing_refresh_due = is_playing
        && !t.is_empty()
        && st
            .last_write
            .is_none_or(|at| at.elapsed() >= Duration::from_millis(1200));
    if !state_changed && !playing_refresh_due {
        return;
    }

    let _ = std::fs::create_dir_all(&dir);
    let cover_dst = dir.join("spotify_cover.jpg");
    let cover_dst_tmp = dir.join("spotify_cover.jpg.tmp");

    if st.last_sig != sig || (cover_url.is_some() && !cover_dst.exists()) {
        if let Some(src) = cached_art.filter(|p| p.exists()) {
            if std::fs::copy(src, &cover_dst_tmp).is_ok() {
                let _ = std::fs::rename(&cover_dst_tmp, &cover_dst);
                st.last_cover_url = cover_url.map(str::to_owned);
            }
        } else if let Some(url) = cover_url.filter(|u| !u.starts_with("spotifast-art:") && !u.is_empty())
            && st.last_cover_url.as_deref() != Some(url)
            && st.downloading_url.as_deref() != Some(url)
        {
            st.downloading_url = Some(url.to_owned());
            let url_owned = url.to_owned();
            let dst = cover_dst.clone();
            let tmp = cover_dst_tmp.clone();
            std::thread::spawn(move || {
                if let Ok(resp) = reqwest::blocking::get(&url_owned)
                    && resp.status().is_success()
                    && let Ok(bytes) = resp.bytes()
                    && std::fs::write(&tmp, &bytes).is_ok()
                {
                    let _ = std::fs::rename(&tmp, &dst);
                }
                if let Ok(mut g) = IPC_STATE.get_or_init(|| Mutex::new(IpcCache::default())).lock() {
                    g.last_cover_url = Some(url_owned);
                    g.downloading_url = None;
                }
            });
        }
    }

    let cover_path_str = if cover_dst.exists() && !t.is_empty() {
        Some(cover_dst.to_string_lossy().into_owned())
    } else {
        None
    };

    let payload = IpcNowPlaying {
        title: t,
        artist: a,
        album: al,
        cover_path: cover_path_str.as_deref(),
        cover_url,
        is_playing,
        position_sec: f64::from(position_ms) / 1000.0,
        duration_sec: f64::from(duration_ms) / 1000.0,
        updated_unix_ms: unix_ms(),
        source: "AuraSpotify",
    };
    if let Ok(json) = serde_json::to_string(&payload) {
        let dst = dir.join("spotify_now_playing.json");
        let tmp = dir.join("spotify_now_playing.json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &dst);
        }
    }
    st.last_write = Some(Instant::now());
    st.last_sig = sig;
    st.last_playing = Some(is_playing);
}

pub fn poll_commands(duration_ms: u32) -> Vec<Action> {
    if cfg!(test) {
        return Vec::new();
    }
    let Some(dir) = ipc_dir() else {
        return Vec::new();
    };
    let Ok(mut st) = IPC_STATE.get_or_init(|| Mutex::new(IpcCache::default())).lock() else {
        return Vec::new();
    };
    if !st
        .last_cmd_poll
        .is_none_or(|at| at.elapsed() >= Duration::from_millis(250))
    {
        return Vec::new();
    }
    st.last_cmd_poll = Some(Instant::now());
    drop(st);

    let cmd_file = dir.join("spotify_cmd.txt");
    if std::fs::metadata(&cmd_file).is_err() {
        return Vec::new();
    }
    let Ok(raw) = std::fs::read_to_string(&cmd_file) else {
        return Vec::new();
    };
    let _ = std::fs::remove_file(&cmd_file);

    let mut out = Vec::new();
    for line in raw.lines() {
        let cmd = line.trim().to_ascii_lowercase();
        match cmd.as_str() {
            "play_pause" => out.push(Action::TogglePlay),
            "next" => out.push(Action::Next),
            "prev" => out.push(Action::Previous),
            "focus" => out.push(Action::ShowWindow),
            _ => {
                if let Some(frac_s) = cmd.strip_prefix("seek:")
                    && let Ok(frac) = frac_s.parse::<f32>()
                    && duration_ms > 0
                {
                    let pos = (frac.clamp(0.0, 1.0) * duration_ms as f32).round() as u32;
                    out.push(Action::Seek(pos));
                }
            }
        }
    }
    out
}
