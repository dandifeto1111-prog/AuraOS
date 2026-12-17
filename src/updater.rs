//! Automatic Seamless Updater for AuraOS v4.1+ (Local Workspace + GitHub Releases / Discord Production)
//! - Watches local SourceDir\version.json for zero-friction instant hot-updates while developing
//! - Also checks optional remote `update_manifest_url` (GitHub Releases API or raw version.json)
//!   so community users on GitHub/Discord automatically receive update notifications & 1-click installs!
//! - Runs 100% off the UI thread (0ms impact on shell FPS!)

use crate::models::{app_data_dir, ShellSettings};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub version: String,
    pub build_number: i64,
    pub changelog: String,
    pub is_local_dev: bool,
    pub download_url: String,
    pub source_dir: Option<PathBuf>,
}

#[derive(Debug, Deserialize, Default)]
struct LocalManifest {
    #[serde(rename = "Version", default)]
    version: String,
    #[serde(rename = "BuildNumber", default)]
    build_number: i64,
    #[serde(rename = "SourceDir", default)]
    source_dir: String,
    #[serde(rename = "Changelog", default)]
    changelog: String,
    #[serde(rename = "DownloadUrl", default)]
    download_url: String,
}

fn read_manifest_file(path: &Path) -> Option<LocalManifest> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<LocalManifest>(raw.trim_start_matches('\u{FEFF}')).ok()
}

fn parse_semver_tuple(v: &str) -> (u32, u32, u32) {
    let clean = v.trim().trim_start_matches('v').trim_start_matches('V');
    let mut parts = clean.split('.').map(|s| s.parse::<u32>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

fn check_local_source_update() -> Option<UpdateInfo> {
    let inst_dir = app_data_dir();
    let installed = read_manifest_file(&inst_dir.join("version.json"))?;
    let src_dir = if !installed.source_dir.trim().is_empty() {
        PathBuf::from(&installed.source_dir)
    } else {
        return None;
    };
    if !src_dir.exists() || src_dir.to_string_lossy().eq_ignore_ascii_case(&inst_dir.to_string_lossy()) {
        return None;
    }
    let avail = read_manifest_file(&src_dir.join("version.json"))?;
    if !src_dir.join("AuraShell.exe").exists() {
        return None;
    }

    let newer_build = avail.build_number > installed.build_number;
    let newer_ver = parse_semver_tuple(&avail.version) > parse_semver_tuple(&installed.version);
    if newer_build || newer_ver {
        return Some(UpdateInfo {
            version: avail.version,
            build_number: avail.build_number,
            changelog: avail.changelog,
            is_local_dev: true,
            download_url: String::new(),
            source_dir: Some(src_dir),
        });
    }
    None
}

/// Fetches a remote JSON manifest (either GitHub Releases API `/releases/latest` or raw `version.json`)
fn fetch_https_text(url: &str) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
        WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_FLAG_SECURE,
    };

    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{}", p))).unwrap_or((rest, "/".to_string()));
    let w_agent = crate::win32_shell::to_wide("AuraOS-Updater/4.1");
    let w_host = crate::win32_shell::to_wide(host);
    let w_path = crate::win32_shell::to_wide(&path);
    let w_get = crate::win32_shell::to_wide("GET");

    unsafe {
        let h_sess = WinHttpOpen(PCWSTR(w_agent.as_ptr()), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, PCWSTR::null(), PCWSTR::null(), 0);
        if h_sess.is_null() { return None; }
        let h_conn = WinHttpConnect(h_sess, PCWSTR(w_host.as_ptr()), 443, 0);
        if h_conn.is_null() {
            let _ = WinHttpCloseHandle(h_sess);
            return None;
        }
        let h_req = WinHttpOpenRequest(
            h_conn,
            PCWSTR(w_get.as_ptr()),
            PCWSTR(w_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null_mut(),
            WINHTTP_FLAG_SECURE,
        );
        if h_req.is_null() {
            let _ = WinHttpCloseHandle(h_conn);
            let _ = WinHttpCloseHandle(h_sess);
            return None;
        }

        let mut body = Vec::new();
        if WinHttpSendRequest(h_req, None, None, 0, 0, 0).is_ok()
            && WinHttpReceiveResponse(h_req, std::ptr::null_mut()).is_ok()
        {
            loop {
                let mut avail = 0u32;
                if WinHttpQueryDataAvailable(h_req, &mut avail).is_err() || avail == 0 {
                    break;
                }
                let mut chunk = vec![0u8; avail.min(16384) as usize];
                let mut read = 0u32;
                if WinHttpReadData(h_req, chunk.as_mut_ptr() as *mut _, chunk.len() as u32, &mut read).is_err() || read == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..read as usize]);
                if body.len() > 262_144 {
                    break;
                }
            }
        }
        let _ = WinHttpCloseHandle(h_req);
        let _ = WinHttpCloseHandle(h_conn);
        let _ = WinHttpCloseHandle(h_sess);

        if body.is_empty() { None } else { String::from_utf8(body).ok() }
    }
}

fn check_remote_manifest_update(url: &str) -> Option<UpdateInfo> {
    if url.trim().is_empty() {
        return None;
    }
    let inst_ver = read_manifest_file(&app_data_dir().join("version.json"))
        .map(|m| m.version)
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());

    let txt = fetch_https_text(url.trim())?;
    let val: serde_json::Value = serde_json::from_str(txt.trim_start_matches('\u{FEFF}')).ok()?;

    // Support BOTH GitHub Releases API (`tag_name`, `html_url`, `body`) AND AuraOS `version.json`!
    let remote_ver = val
        .get("tag_name")
        .or_else(|| val.get("Version"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim_start_matches('v')
        .to_string();
    if remote_ver.is_empty() {
        return None;
    }
    if parse_semver_tuple(&remote_ver) <= parse_semver_tuple(&inst_ver) {
        return None;
    }

    let changelog = val
        .get("body")
        .or_else(|| val.get("Changelog"))
        .and_then(|v| v.as_str())
        .unwrap_or("Nueva versión de AuraOS disponible")
        .chars()
        .take(220)
        .collect();
    let dl_url = val
        .get("html_url")
        .or_else(|| val.get("DownloadUrl"))
        .and_then(|v| v.as_str())
        .unwrap_or(url)
        .to_string();

    Some(UpdateInfo {
        version: remote_ver,
        build_number: val.get("BuildNumber").and_then(|v| v.as_i64()).unwrap_or(0),
        changelog,
        is_local_dev: false,
        download_url: dl_url,
        source_dir: None,
    })
}

static AURASPOTIFY_WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

pub fn auraspotify_needs_update(installed: &str, remote_tag: &str) -> bool {
    let remote_clean = remote_tag.trim().trim_start_matches(['v', 'V']);
    if remote_clean.is_empty() {
        return false;
    }
    parse_semver_tuple(remote_clean) > parse_semver_tuple(installed)
}

fn check_and_update_auraspotify_once() {
    let inst_dir = app_data_dir();
    let version_file = inst_dir.join("auraspotify_version.txt");
    let exe_path = inst_dir.join("AuraSpotify.exe");
    let has_local_src = Path::new(r"d:\AuraSpotifast\.git").exists();
    if !has_local_src && !exe_path.exists() && !version_file.exists() {
        return;
    }

    let Some(raw_latest) = fetch_https_text("https://api.github.com/repos/crmne/spotifast/releases/latest") else {
        return;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw_latest.trim_start_matches('\u{FEFF}')) else {
        return;
    };
    let Some(tag_name) = val.get("tag_name").and_then(|v| v.as_str()).map(str::trim) else {
        return;
    };
    if tag_name.is_empty() {
        return;
    }

    let installed = std::fs::read_to_string(&version_file)
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "0.0.0".to_string());
    if !auraspotify_needs_update(&installed, tag_name) {
        return;
    }

    // Path A: Developer machine with source checkout + PowerShell rebase/build script
    let script_dev = Path::new(r"d:\AURAOS\scripts\aura_spotifast_autoupdate.ps1");
    let script_inst = inst_dir.join("aura_spotifast_autoupdate.ps1");
    let script = if has_local_src && script_dev.exists() {
        Some(script_dev.to_path_buf())
    } else if has_local_src && script_inst.exists() {
        Some(script_inst)
    } else {
        None
    };

    if let Some(script_path) = script {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                &script_path.to_string_lossy(),
                "-TargetTag",
                tag_name,
            ])
            .status();
        return;
    }

    // Path B: End-user machine without Rust toolchain -> download AuraSpotify-windows-x64.exe from AuraOS release
    let rel_url = format!(
        "https://api.github.com/repos/dandifeto1111-prog/AuraOS/releases/tags/auraspotify-{tag_name}"
    );
    let Some(rel_raw) = fetch_https_text(&rel_url) else {
        return;
    };
    let Ok(rel_val) = serde_json::from_str::<serde_json::Value>(rel_raw.trim_start_matches('\u{FEFF}')) else {
        return;
    };
    let Some(dl_url) = rel_val
        .get("assets")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter().find_map(|item| {
                let name = item.get("name")?.as_str()?;
                if name.eq_ignore_ascii_case("AuraSpotify-windows-x64.exe") {
                    item.get("browser_download_url")
                        .and_then(|u| u.as_str())
                        .map(str::to_string)
                } else {
                    None
                }
            })
        }) else {
        return;
    };

    let new_path = inst_dir.join("AuraSpotify.exe.new");
    let old_path = inst_dir.join("AuraSpotify.exe.old");
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let ps_cmd = format!(
            "[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; Invoke-WebRequest -Uri '{}' -OutFile '{}' -UseBasicParsing",
            dl_url.replace('\'', "''"),
            new_path.to_string_lossy().replace('\'', "''")
        );
        let Ok(st) = Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-Command", &ps_cmd])
            .status() else {
            return;
        };
        if !st.success() {
            let _ = std::fs::remove_file(&new_path);
            return;
        }
    }
    if std::fs::metadata(&new_path).map(|m| m.len()).unwrap_or(0) < 1_000_000 {
        let _ = std::fs::remove_file(&new_path);
        return;
    }
    if old_path.exists() {
        let _ = std::fs::remove_file(&old_path);
    }
    if exe_path.exists() && std::fs::rename(&exe_path, &old_path).is_err() {
        let _ = std::fs::remove_file(&new_path);
        return;
    }
    if std::fs::rename(&new_path, &exe_path).is_ok() {
        let _ = std::fs::write(&version_file, tag_name.trim_start_matches(['v', 'V']));
    } else if old_path.exists() {
        let _ = std::fs::rename(&old_path, &exe_path);
    }
}

/// Spawns a background watcher every 6h to keep AuraSpotify synced with upstream crmne/spotifast releases.
pub fn spawn_auraspotify_watcher() {
    if cfg!(test) || AURASPOTIFY_WATCHER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(15));
        loop {
            check_and_update_auraspotify_once();
            std::thread::sleep(Duration::from_secs(6 * 3600));
        }
    });
}

static UPDATE_TRIGGERED_IN_PROCESS: AtomicBool = AtomicBool::new(false);

pub fn pick_local_setup_candidate(src_dir: Option<&Path>, inst_dir: &Path) -> Option<PathBuf> {
    if let Some(sd) = src_dir {
        if let Some(parent) = sd.parent() {
            let parent_setup = parent.join("AuraShell-Setup.exe");
            if parent_setup.is_file() {
                return Some(parent_setup);
            }
        }
        let sd_setup = sd.join("AuraShell-Setup.exe");
        if sd_setup.is_file() {
            return Some(sd_setup);
        }
    }
    let inst_setup = inst_dir.join("AuraShell-Setup.exe");
    if inst_setup.is_file() {
        Some(inst_setup)
    } else {
        None
    }
}

/// Spawns a silent background update watcher (checks 8s after start, local dev every 60s, remote every 5 min)
pub fn spawn_update_watcher(settings: ShellSettings) -> Receiver<UpdateInfo> {
    spawn_auraspotify_watcher();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(8));
        let mut tick = 0u32;
        let mut last_sent: Option<(String, i64)> = None;
        loop {
            let found = if let Some(upd) = check_local_source_update() {
                Some(upd)
            } else if tick % 5 == 0 && !settings.update_manifest_url.trim().is_empty() {
                check_remote_manifest_update(&settings.update_manifest_url)
            } else {
                None
            };
            if let Some(upd) = found {
                let key = (upd.version.clone(), upd.build_number);
                if last_sent.as_ref() != Some(&key) {
                    last_sent = Some(key);
                    if tx.send(upd).is_err() {
                        break;
                    }
                }
            }
            tick = tick.wrapping_add(1);
            std::thread::sleep(Duration::from_secs(60));
        }
    });
    rx
}

/// Triggers seamless zero-GUI hot-update via AuraShell-Setup.exe --silent-update (only once per process)
pub fn trigger_apply_update(info: &UpdateInfo) {
    if UPDATE_TRIGGERED_IN_PROCESS.swap(true, Ordering::SeqCst) {
        return;
    }
    let inst_dir = app_data_dir();
    if info.is_local_dev {
        if let Some(setup) = pick_local_setup_candidate(info.source_dir.as_deref(), &inst_dir) {
            let mut cmd = Command::new(&setup);
            cmd.arg("--silent-update");
            if let Some(ref src_dir) = info.source_dir {
                cmd.args(["--source-dir", &src_dir.to_string_lossy()]);
            }
            let work_dir = setup.parent().unwrap_or(&inst_dir);
            if cmd.current_dir(work_dir).spawn().is_ok() {
                return;
            }
        }
        UPDATE_TRIGGERED_IN_PROCESS.store(false, Ordering::SeqCst);
        return;
    }

    let setup = inst_dir.join("AuraShell-Setup.exe");
    if setup.is_file() && Command::new(&setup).arg("--silent-update").current_dir(&inst_dir).spawn().is_ok() {
        return;
    }
    if !info.download_url.is_empty() {
        crate::win32_shell::launch_target(&info.download_url, "");
    } else {
        UPDATE_TRIGGERED_IN_PROCESS.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auraspotify_semver_upgrade_detection() {
        assert!(auraspotify_needs_update("0.17.3", "v0.18.0"));
        assert!(auraspotify_needs_update("0.18.0", "v0.18.1"));
        assert!(!auraspotify_needs_update("0.18.0", "v0.18.0"));
        assert!(!auraspotify_needs_update("0.18.2", "v0.18.0"));
    }

    #[test]
    fn pick_local_setup_candidate_prefers_source_parent_setup() {
        let base = std::env::temp_dir().join(format!("aura_upd_pick_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("repo").join("app");
        let inst_dir = base.join("installed");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&inst_dir).unwrap();

        let inst_setup = inst_dir.join("AuraShell-Setup.exe");
        std::fs::write(&inst_setup, b"old").unwrap();
        assert_eq!(pick_local_setup_candidate(Some(&src_dir), &inst_dir).as_deref(), Some(inst_setup.as_path()));

        let sd_setup = src_dir.join("AuraShell-Setup.exe");
        std::fs::write(&sd_setup, b"mid").unwrap();
        assert_eq!(pick_local_setup_candidate(Some(&src_dir), &inst_dir).as_deref(), Some(sd_setup.as_path()));

        let parent_setup = base.join("repo").join("AuraShell-Setup.exe");
        std::fs::write(&parent_setup, b"new").unwrap();
        assert_eq!(pick_local_setup_candidate(Some(&src_dir), &inst_dir).as_deref(), Some(parent_setup.as_path()));

        let _ = std::fs::remove_dir_all(&base);
    }
}
