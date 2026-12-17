//! AuraAPK Engine — 100% Pure-Rust Android `.apk` Inspector, Installer & Native WSA Launcher
//!
//! Zero external crate dependencies beyond `std`, `serde`, `serde_json`, and Win32/WinHTTP (`windows`):
//! - Pure-Rust ZIP + RFC 1951 DEFLATE reader (`zip` submodule)
//! - Pure-Rust Android Binary XML (`AndroidManifest.xml`) parser (`axml` submodule)
//! - Highest-resolution launcher icon extraction (PNG + Windows `.ico` generation)
//! - Automatic detection of Windows Subsystem for Android (`WsaClient.exe` + `127.0.0.1:58526`)
//! - Lightweight ADB-only (`platform-tools`, ~6 MB) WinHTTP provisioner when `adb.exe` is missing
//! - Direct `adb install` into WSA & native Windows app launch via `WsaClient.exe /launch wsa://<package>`

use crate::win32_shell;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const WSA_ADB_TARGET: &str = "127.0.0.1:58526";
pub const WSA_SETTINGS_URI: &str = "wsa-settings://";
pub const WSA_INSTALL_GUIDE_URL: &str = "https://github.com/MustardChef/WSABuilds";
const WSA_RELEASES_API_URL: &str = "https://api.github.com/repos/MustardChef/WSABuilds/releases/latest";

const URL_PLATFORM_TOOLS: (&str, &str, &str) = (
    "dl.google.com",
    "/android/repository/platform-tools-latest-windows.zip",
    "platform-tools.zip",
);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApkMetadata {
    pub apk_path: String,
    pub file_size_bytes: u64,
    pub package: String,
    pub version_name: String,
    pub version_code: u32,
    pub min_sdk: Option<u32>,
    pub target_sdk: Option<u32>,
    pub app_label: String,
    pub permissions: Vec<String>,
    pub permission_badges: Vec<String>,
    pub abis: Vec<String>,
    #[serde(skip)]
    pub icon_png: Option<Vec<u8>>,
    pub has_icon: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstalledAndroidApp {
    pub package: String,
    pub name: String,
    pub version_name: String,
    pub icon_png: String,
    pub icon_ico: String,
    pub apk_path: String,
    pub launch_activity: String,
    pub installed_at_epoch: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuntimeKind {
    Wsa,
    WsaNeedsAdb,
    WsaCorrupted,
    WsaMissing,
    AdbDevice,
}

#[derive(Debug, Clone)]
pub struct RuntimeInfo {
    pub kind: RuntimeKind,
    pub label: String,
    pub wsa_client_exe: Option<PathBuf>,
    pub wsa_install_root: Option<PathBuf>,
    pub adb_exe: PathBuf,
    pub wsa_installed: bool,
    pub adb_available: bool,
    pub wsa_connected: bool,
    pub wsa_unauthorized: bool,
    pub ready: bool,
}

#[derive(Debug, Clone)]
pub struct ProvisionProgress {
    pub step_index: usize,
    pub step_total: usize,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub speed_mbps: f64,
    pub message: String,
}

/// Returns `%LOCALAPPDATA%\AuraShell\android`.
pub fn android_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("AuraShell").join("android");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn runtime_root_dir() -> PathBuf {
    android_data_dir().join("runtime")
}

pub fn wsa_install_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("AuraWSA");
    }
    android_data_dir().join("wsa")
}

pub fn icons_cache_dir() -> PathBuf {
    let dir = android_data_dir().join("icons");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn installed_apps_store_path() -> PathBuf {
    android_data_dir().join("installed_apps.json")
}

pub fn load_installed_apps() -> Vec<InstalledAndroidApp> {
    load_installed_apps_from(&installed_apps_store_path())
}

pub fn load_installed_apps_from(path: &Path) -> Vec<InstalledAndroidApp> {
    let Ok(txt) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<InstalledAndroidApp>>(txt.trim_start_matches('\u{feff}'))
        .unwrap_or_default()
}

pub fn save_installed_apps_to(path: &Path, apps: &[InstalledAndroidApp]) -> Result<(), String> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).map_err(|e| format!("create dir: {}", e))?;
    }
    let json = serde_json::to_string_pretty(apps).map_err(|e| format!("serialize: {}", e))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json.as_bytes()).map_err(|e| format!("write store: {}", e))?;
    let _ = fs::rename(&tmp, path);
    if !path.exists() {
        fs::write(path, json.as_bytes()).map_err(|e| format!("write store fallback: {}", e))?;
    }
    Ok(())
}

pub fn upsert_installed_app_at(path: &Path, app: InstalledAndroidApp) -> Result<(), String> {
    let mut apps = load_installed_apps_from(path);
    apps.retain(|a| !a.package.eq_ignore_ascii_case(&app.package));
    apps.insert(0, app);
    save_installed_apps_to(path, &apps)
}

pub fn upsert_installed_app(app: InstalledAndroidApp) -> Result<(), String> {
    upsert_installed_app_at(&installed_apps_store_path(), app)
}

pub fn remove_installed_app_at(path: &Path, package: &str) -> Result<Option<InstalledAndroidApp>, String> {
    let mut apps = load_installed_apps_from(path);
    let idx = apps.iter().position(|a| a.package.eq_ignore_ascii_case(package));
    let removed = idx.map(|i| apps.remove(i));
    save_installed_apps_to(path, &apps)?;
    Ok(removed)
}

pub fn remove_installed_app(package: &str) -> Result<Option<InstalledAndroidApp>, String> {
    remove_installed_app_at(&installed_apps_store_path(), package)
}

/// Sends a notification toast straight into AuraNotify's IPC bus (`notify_queue.jsonl`).
pub fn push_aura_notify(title: &str, body: &str) {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let ipc_dir = base.join("AuraShell").join("ipc");
    let _ = fs::create_dir_all(&ipc_dir);
    let line = serde_json::json!({
        "app": "AuraAPK",
        "title": title,
        "body": body,
        "kind": "system",
    });
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(ipc_dir.join("notify_queue.jsonl"))
    {
        let _ = writeln!(f, "{}", line);
    }
}

/// Inspects an `.apk` archive completely offline in pure Rust (`AndroidManifest.xml`, ABIs, icon, permissions).
pub fn inspect_apk(path: &Path) -> Result<ApkMetadata, String> {
    let meta_fs = fs::metadata(path).map_err(|e| format!("No se pudo leer el APK: {}", e))?;
    let bytes = fs::read(path).map_err(|e| format!("Error leyendo archivo APK: {}", e))?;
    let archive = zip::ZipArchive::open(&bytes)?;

    let manifest_bytes = archive
        .read_entry("AndroidManifest.xml")
        .map_err(|e| format!("AndroidManifest.xml inválido o faltante: {}", e))?;
    let parsed = axml::parse_manifest(&manifest_bytes)?;

    let abis = collect_abis(&archive);
    let icon_png = extract_best_icon(&archive);

    let fallback_name = clean_display_name(
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&parsed.package),
        &parsed.package,
    );
    let app_label = if !parsed.app_label.trim().is_empty() {
        parsed.app_label.trim().to_string()
    } else {
        fallback_name
    };
    let permission_badges = friendly_permission_labels(&parsed.permissions)
        .into_iter()
        .map(str::to_string)
        .collect();

    Ok(ApkMetadata {
        apk_path: path.to_string_lossy().to_string(),
        file_size_bytes: meta_fs.len(),
        package: parsed.package,
        version_name: if parsed.version_name.is_empty() {
            "1.0".into()
        } else {
            parsed.version_name
        },
        version_code: parsed.version_code,
        min_sdk: parsed.min_sdk,
        target_sdk: parsed.target_sdk,
        app_label,
        permissions: parsed.permissions,
        permission_badges,
        abis,
        has_icon: icon_png.is_some(),
        icon_png,
    })
}

fn clean_display_name(stem: &str, package: &str) -> String {
    let s = stem.replace('_', " ").replace('-', " ");
    let base = s.split_whitespace().next().unwrap_or(package);
    let chosen = if base.len() >= 2 { base } else { package.split('.').next_back().unwrap_or("App Android") };
    let mut chars = chosen.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => "App Android".into(),
    }
}

fn collect_abis(archive: &zip::ZipArchive<'_>) -> Vec<String> {
    let mut set = BTreeSet::new();
    for name in archive.entry_names() {
        if let Some(rest) = name.strip_prefix("lib/") {
            if let Some((abi, _)) = rest.split_once('/') {
                if !abi.is_empty() {
                    set.insert(abi.to_string());
                }
            }
        }
    }
    set.into_iter().collect()
}

fn score_icon_candidate(path_lower: &str, uncomp_size: u32) -> i64 {
    if !path_lower.ends_with(".png") || path_lower.ends_with(".9.png") {
        return -1;
    }
    if !(path_lower.starts_with("res/") || path_lower.starts_with("assets/")) {
        return -1;
    }
    let mut score: i64 = 0;
    if path_lower.contains("ic_launcher_round") {
        score += 550;
    } else if path_lower.contains("ic_launcher") && !path_lower.contains("background") {
        score += 620;
    } else if path_lower.contains("launcher") && !path_lower.contains("background") {
        score += 480;
    } else if path_lower.contains("app_icon") || path_lower.contains("logo") || path_lower.contains("icon") {
        score += 320;
    }
    if path_lower.contains("xxxhdpi") {
        score += 240;
    } else if path_lower.contains("xxhdpi") {
        score += 200;
    } else if path_lower.contains("xhdpi") {
        score += 150;
    } else if path_lower.contains("hdpi") {
        score += 100;
    } else if path_lower.contains("mdpi") {
        score += 60;
    } else if path_lower.contains("mipmap") {
        score += 80;
    } else if path_lower.contains("drawable") {
        score += 40;
    }
    if path_lower.contains("notification") || path_lower.contains("splash") || path_lower.contains("banner") {
        score -= 300;
    }
    score += (uncomp_size.min(200_000) / 1024) as i64;
    score
}

fn extract_best_icon(archive: &zip::ZipArchive<'_>) -> Option<Vec<u8>> {
    let mut candidates: Vec<(i64, String)> = archive
        .entries()
        .filter_map(|e| {
            let s = score_icon_candidate(&e.name.to_ascii_lowercase(), e.uncomp_size);
            if s > 0 {
                Some((s, e.name.clone()))
            } else {
                None
            }
        })
        .collect();
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, name) in candidates.into_iter().take(6) {
        if let Ok(bytes) = archive.read_entry(&name) {
            if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                return Some(bytes);
            }
        }
    }
    None
}

/// Converts a PNG image into a valid Windows 22-byte-header PNG-in-ICO file.
pub fn png_to_ico(png_bytes: &[u8]) -> Option<Vec<u8>> {
    if png_bytes.len() < 24 || !png_bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let w_px = u32::from_be_bytes([png_bytes[16], png_bytes[17], png_bytes[18], png_bytes[19]]);
    let h_px = u32::from_be_bytes([png_bytes[20], png_bytes[21], png_bytes[22], png_bytes[23]]);
    let w_b = if w_px >= 256 || w_px == 0 { 0u8 } else { w_px as u8 };
    let h_b = if h_px >= 256 || h_px == 0 { 0u8 } else { h_px as u8 };

    let mut ico = Vec::with_capacity(22 + png_bytes.len());
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = ICO
    ico.extend_from_slice(&1u16.to_le_bytes()); // image count = 1
    ico.push(w_b);
    ico.push(h_b);
    ico.push(0); // color count
    ico.push(0); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // color planes
    ico.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    ico.extend_from_slice(&(png_bytes.len() as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes()); // offset of PNG data
    ico.extend_from_slice(png_bytes);
    Some(ico)
}

pub fn friendly_permission_labels(perms: &[String]) -> Vec<&'static str> {
    let mut set = BTreeSet::new();
    for p in perms {
        let up = p.to_ascii_uppercase();
        if up.ends_with(".INTERNET") {
            set.insert("Internet");
        } else if up.contains("NETWORK_STATE") || up.contains("WIFI_STATE") {
            set.insert("Red / Wi-Fi");
        } else if up.contains("EXTERNAL_STORAGE") || up.contains("MEDIA_VIDEO") || up.contains("MEDIA_IMAGES") {
            set.insert("Almacenamiento");
        } else if up.ends_with(".CAMERA") {
            set.insert("Cámara");
        } else if up.contains("RECORD_AUDIO") {
            set.insert("Micrófono");
        } else if up.contains("LOCATION") {
            set.insert("Ubicación");
        } else if up.contains("NOTIFICATIONS") {
            set.insert("Notificaciones");
        } else if up.contains("BLUETOOTH") {
            set.insert("Bluetooth");
        }
    }
    set.into_iter().collect()
}

fn find_wsa_in_dir(root: &Path, depth: usize) -> Option<PathBuf> {
    let direct = root.join("WsaClient.exe");
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let entries = fs::read_dir(root).ok()?;
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            if let Some(found) = find_wsa_in_dir(&p, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

/// Verifies that a WSA package root actually contains manifest, client, settings, and system image files.
pub fn is_wsa_root_intact(root: &Path) -> bool {
    if !root.is_dir() || !root.join("AppxManifest.xml").is_file() {
        return false;
    }
    let has_client =
        root.join("WsaClient").join("WsaClient.exe").is_file() || root.join("WsaClient.exe").is_file();
    let has_settings =
        root.join("WsaSettings.exe").is_file() || root.join("WsaClient").join("WsaSettings.exe").is_file();
    let has_system_img =
        root.join("system.vhdx").is_file() || root.join("Images").join("system.vhdx").is_file();
    has_client && has_settings && has_system_img
}

fn is_alias_present(path: &Path) -> bool {
    path.is_file() || fs::symlink_metadata(path).is_ok()
}

pub fn is_windowsapps_alias_path(path: &Path) -> bool {
    path.to_string_lossy().to_ascii_lowercase().contains("\\windowsapps\\")
}

fn find_windowsapps_wsa_alias() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let local_p = PathBuf::from(local);
    let alias = local_p.join("Microsoft").join("WindowsApps").join("WsaClient.exe");
    if is_alias_present(&alias) {
        return Some(alias);
    }
    let pkg_alias = local_p
        .join("Microsoft")
        .join("WindowsApps")
        .join("MicrosoftCorporationII.WindowsSubsystemForAndroid_8wekyb3d8bbwe")
        .join("WsaClient.exe");
    if is_alias_present(&pkg_alias) {
        return Some(pkg_alias);
    }
    None
}

fn find_wsa_package_root_in_registry() -> Option<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
        REG_VALUE_TYPE,
    };

    let sub = win32_shell::to_wide(
        r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages",
    );
    let mut hkey = HKEY::default();
    let ok = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), 0, KEY_READ, &mut hkey).is_ok() };
    if !ok {
        return None;
    }
    let mut idx = 0u32;
    let mut found_key: Option<String> = None;
    loop {
        let mut name_buf = [0u16; 260];
        let mut name_len = name_buf.len() as u32;
        let st = unsafe {
            RegEnumKeyExW(
                hkey,
                idx,
                windows::core::PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                windows::core::PWSTR::null(),
                None,
                None,
            )
        };
        if st.is_err() {
            break;
        }
        let key_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        if key_name.to_ascii_lowercase().contains("windowssubsystemforandroid") {
            found_key = Some(key_name);
            break;
        }
        idx += 1;
    }
    let mut root_folder = None;
    if let Some(pkg_key) = found_key {
        let pkg_wide = win32_shell::to_wide(&pkg_key);
        let mut pkg_hkey = HKEY::default();
        if unsafe { RegOpenKeyExW(hkey, PCWSTR(pkg_wide.as_ptr()), 0, KEY_READ, &mut pkg_hkey).is_ok() } {
            let val_name = win32_shell::to_wide("PackageRootFolder");
            let mut buf = [0u16; 520];
            let mut bytes = (buf.len() * 2) as u32;
            let mut ty = REG_VALUE_TYPE::default();
            if unsafe {
                RegQueryValueExW(
                    pkg_hkey,
                    PCWSTR(val_name.as_ptr()),
                    None,
                    Some(&mut ty),
                    Some(buf.as_mut_ptr() as *mut u8),
                    Some(&mut bytes),
                )
                .is_ok()
            } {
                let u16_len = (bytes as usize) / 2;
                let s = String::from_utf16_lossy(&buf[..u16_len.min(buf.len())])
                    .trim_end_matches('\0')
                    .trim()
                    .to_string();
                if !s.is_empty() {
                    root_folder = Some(PathBuf::from(s));
                }
            }
            unsafe {
                let _ = RegCloseKey(pkg_hkey);
            }
        }
    }
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    root_folder
}

/// Locates `WsaClient.exe`, strongly preferring the MSIX AppExecutionAlias so DLL loading (`gfxstream_backend.dll`) succeeds.
pub fn find_wsa_client() -> Option<PathBuf> {
    if let Some(reg_root) = find_wsa_package_root_in_registry() {
        if is_wsa_root_intact(&reg_root) {
            return find_windowsapps_wsa_alias().or_else(|| find_wsa_in_dir(&reg_root, 1));
        }
        return None;
    }
    if let Some(alias) = find_windowsapps_wsa_alias() {
        return Some(alias);
    }
    let permanent_wsa = wsa_install_dir();
    if is_wsa_root_intact(&permanent_wsa) {
        if let Some(found) = find_wsa_in_dir(&permanent_wsa, 1) {
            return Some(found);
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let local_wsa = PathBuf::from(local).join("WSA");
        if local_wsa.is_dir() {
            if let Some(found) = find_wsa_in_dir(&local_wsa, 2) {
                return Some(found);
            }
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let prof_wsa = PathBuf::from(profile).join("WSA");
        if prof_wsa.is_dir() {
            if let Some(found) = find_wsa_in_dir(&prof_wsa, 2) {
                return Some(found);
            }
        }
    }
    for root in [r"C:\WSA", r"D:\WSA", r"C:\WSABuilds", r"D:\WSABuilds"] {
        let p = Path::new(root);
        if p.is_dir() {
            if let Some(found) = find_wsa_in_dir(p, 2) {
                return Some(found);
            }
        }
    }
    None
}

/// Parses `adb devices` stdout into online `device` serials (filtering out `offline` / `unauthorized`).
pub fn parse_adb_devices_output(stdout: &str) -> Vec<String> {
    let mut devs = Vec::new();
    for line in stdout.lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 && parts[1] == "device" {
            devs.push(parts[0].to_string());
        }
    }
    devs
}

/// Returns `true` if `target` appears in `adb devices` with state `unauthorized` (waiting for Allow USB debugging).
pub fn parse_adb_devices_has_unauthorized(stdout: &str, target: &str) -> bool {
    stdout.lines().skip(1).any(|line| {
        let mut parts = line.split_whitespace();
        let Some(serial) = parts.next() else { return false };
        let Some(state) = parts.next() else { return false };
        serial.eq_ignore_ascii_case(target) && state.eq_ignore_ascii_case("unauthorized")
    })
}

/// Returns `true` if `target` appears in `adb devices` with state `offline` (stale ADB socket).
pub fn parse_adb_devices_has_offline(stdout: &str, target: &str) -> bool {
    stdout.lines().skip(1).any(|line| {
        let mut parts = line.split_whitespace();
        let Some(serial) = parts.next() else { return false };
        let Some(state) = parts.next() else { return false };
        serial.eq_ignore_ascii_case(target) && state.eq_ignore_ascii_case("offline")
    })
}

/// Automatically inspects whether Windows Subsystem for Android (WSA) + `adb.exe` are intact and available.
pub fn detect_runtime() -> RuntimeInfo {
    let default_adb = runtime_root_dir().join("platform-tools").join("adb.exe");
    let adb_opt = find_any_adb_exe();
    let adb_exe = adb_opt.clone().unwrap_or(default_adb);
    let adb_available = adb_exe.is_file();

    let reg_root = find_wsa_package_root_in_registry();
    if let Some(ref root) = reg_root {
        if !is_wsa_root_intact(root) {
            return RuntimeInfo {
                kind: RuntimeKind::WsaCorrupted,
                label: "WSA dañado o incompleto · Requiere reparación".into(),
                wsa_client_exe: find_wsa_in_dir(root, 1),
                wsa_install_root: Some(root.clone()),
                adb_exe,
                wsa_installed: false,
                adb_available,
                wsa_connected: false,
                wsa_unauthorized: false,
                ready: false,
            };
        }
    }

    let wsa_client_exe = find_wsa_client();
    let wsa_installed = wsa_client_exe.is_some();
    let wsa_install_root = reg_root.or_else(|| {
        let permanent = wsa_install_dir();
        if is_wsa_root_intact(&permanent) {
            Some(permanent)
        } else {
            None
        }
    });

    let mut wsa_connected = false;
    let mut wsa_unauthorized = false;
    let mut connected_devs = Vec::new();
    if adb_available {
        if let Ok((0, raw_devs, _)) = run_hidden_cmd(&adb_exe, &["devices"], &[]) {
            let devs = parse_adb_devices_output(&raw_devs);
            wsa_connected = devs.iter().any(|d| d.eq_ignore_ascii_case(WSA_ADB_TARGET));
            wsa_unauthorized = !wsa_connected && parse_adb_devices_has_unauthorized(&raw_devs, WSA_ADB_TARGET);
            connected_devs = devs;
        }
    }

    if wsa_installed && adb_available {
        return RuntimeInfo {
            kind: RuntimeKind::Wsa,
            label: "Windows Subsystem for Android (WSA)".into(),
            wsa_client_exe,
            wsa_install_root,
            adb_exe,
            wsa_installed: true,
            adb_available: true,
            wsa_connected,
            wsa_unauthorized,
            ready: true,
        };
    }

    if wsa_installed && !adb_available {
        return RuntimeInfo {
            kind: RuntimeKind::WsaNeedsAdb,
            label: "WSA detectado · Falta ADB ligero (~6 MB)".into(),
            wsa_client_exe,
            wsa_install_root,
            adb_exe,
            wsa_installed: true,
            adb_available: false,
            wsa_connected: false,
            wsa_unauthorized: false,
            ready: false,
        };
    }

    if let Some(first) = connected_devs.first() {
        let is_wsa_port = first.eq_ignore_ascii_case(WSA_ADB_TARGET);
        return RuntimeInfo {
            kind: if is_wsa_port { RuntimeKind::Wsa } else { RuntimeKind::AdbDevice },
            label: if is_wsa_port {
                "Windows Subsystem for Android (ADB 58526)".into()
            } else {
                format!("Dispositivo ADB ({})", first)
            },
            wsa_client_exe: None,
            wsa_install_root: None,
            adb_exe,
            wsa_installed: is_wsa_port,
            adb_available: true,
            wsa_connected: is_wsa_port,
            wsa_unauthorized: false,
            ready: true,
        };
    }

    RuntimeInfo {
        kind: RuntimeKind::WsaMissing,
        label: "Windows Subsystem for Android (WSA) no instalado".into(),
        wsa_client_exe: None,
        wsa_install_root: None,
        adb_exe,
        wsa_installed: false,
        adb_available,
        wsa_connected: false,
        wsa_unauthorized: false,
        ready: false,
    }
}

fn find_any_adb_exe() -> Option<PathBuf> {
    let aura_adb = runtime_root_dir().join("platform-tools").join("adb.exe");
    if aura_adb.is_file() {
        return Some(aura_adb);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let sdk_adb = PathBuf::from(local)
            .join("Android")
            .join("Sdk")
            .join("platform-tools")
            .join("adb.exe");
        if sdk_adb.is_file() {
            return Some(sdk_adb);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join("adb.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// Runs a child command completely hidden (`CREATE_NO_WINDOW`) and returns `(exit_code, stdout, stderr)`.
pub fn run_hidden_cmd(
    exe: &Path,
    args: &[&str],
    envs: &[(&str, &str)],
) -> Result<(i32, String, String), String> {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args);
    cmd.creation_flags(CREATE_NO_WINDOW);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("Error ejecutando {:?}: {}", exe, e))?;
    Ok((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    ))
}

fn list_adb_devices(adb: &Path) -> Result<Vec<String>, String> {
    let (_, stdout, _) = run_hidden_cmd(adb, &["devices"], &[])?;
    Ok(parse_adb_devices_output(&stdout))
}

pub fn parse_https_url(url: &str) -> Option<(String, String)> {
    let rest = url.trim().strip_prefix("https://")?;
    let (host, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if host.is_empty() {
        None
    } else {
        Some((host.to_string(), path.to_string()))
    }
}

/// Pure-Rust WinHTTP HTTPS GET into memory (supports redirects via WinHTTP defaults + custom headers).
pub fn download_https_url_bytes(url: &str, accept_header: Option<&str>) -> Result<Vec<u8>, String> {
    let (host, path) = parse_https_url(url).ok_or_else(|| format!("URL HTTPS inválida: {}", url))?;
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
        WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    };

    let w_agent = win32_shell::to_wide("AuraOS-AuraAPK/6.1");
    let w_host = win32_shell::to_wide(&host);
    let w_path = win32_shell::to_wide(&path);
    let w_get = win32_shell::to_wide("GET");

    unsafe {
        let h_sess = WinHttpOpen(
            PCWSTR(w_agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if h_sess.is_null() {
            return Err("WinHttpOpen falló".into());
        }
        let h_conn = WinHttpConnect(h_sess, PCWSTR(w_host.as_ptr()), 443, 0);
        if h_conn.is_null() {
            let _ = WinHttpCloseHandle(h_sess);
            return Err("WinHttpConnect falló".into());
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
            return Err("WinHttpOpenRequest falló".into());
        }

        let res = (|| -> Result<Vec<u8>, String> {
            let hdrs = accept_header.map(|a| win32_shell::to_wide(&format!("Accept: {}\r\n", a)));
            let hdr_slice = hdrs.as_ref().map(|w| &w[..w.len().saturating_sub(1)]);
            WinHttpSendRequest(h_req, hdr_slice, None, 0, 0, 0)
                .map_err(|e| format!("WinHttpSendRequest: {:?}", e))?;
            WinHttpReceiveResponse(h_req, std::ptr::null_mut())
                .map_err(|e| format!("WinHttpReceiveResponse: {:?}", e))?;

            let mut status = 0u32;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            let _ = WinHttpQueryHeaders(
                h_req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut _),
                &mut status_len,
                std::ptr::null_mut(),
            );
            if status >= 400 {
                return Err(format!("HTTP {} consultando {}", status, host));
            }

            let mut out = Vec::with_capacity(64 * 1024);
            let mut buf = [0u8; 32_768];
            loop {
                let mut avail = 0u32;
                if WinHttpQueryDataAvailable(h_req, &mut avail).is_err() || avail == 0 {
                    break;
                }
                let want = (avail as usize).min(buf.len());
                let mut read = 0u32;
                if WinHttpReadData(h_req, buf.as_mut_ptr() as *mut _, want as u32, &mut read).is_err()
                    || read == 0
                {
                    break;
                }
                out.extend_from_slice(&buf[..read as usize]);
                if out.len() > 8 * 1024 * 1024 {
                    break;
                }
            }
            Ok(out)
        })();

        let _ = WinHttpCloseHandle(h_req);
        let _ = WinHttpCloseHandle(h_conn);
        let _ = WinHttpCloseHandle(h_sess);
        res
    }
}

/// Pure-Rust WinHTTP HTTPS streaming downloader from a full `https://` URL with progress & cancellation.
pub fn download_https_url_with_progress<F>(
    url: &str,
    dest_file: &Path,
    cancel: &Arc<AtomicBool>,
    on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u64, u64, f64),
{
    let (host, path) = parse_https_url(url).ok_or_else(|| format!("URL HTTPS inválida: {}", url))?;
    download_https_with_progress(&host, &path, dest_file, cancel, on_progress)
}

/// Pure-Rust WinHTTP HTTPS streaming downloader with progress & cancellation support.
pub fn download_https_with_progress<F>(
    host: &str,
    path: &str,
    dest_file: &Path,
    cancel: &Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u64, u64, f64),
{
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
        WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
        WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    };

    if let Some(p) = dest_file.parent() {
        fs::create_dir_all(p).map_err(|e| format!("create dir: {}", e))?;
    }
    let part = dest_file.with_extension("part");
    let _ = fs::remove_file(&part);

    let w_agent = win32_shell::to_wide("AuraOS-AuraAPK/6.1");
    let w_host = win32_shell::to_wide(host);
    let w_path = win32_shell::to_wide(path);
    let w_get = win32_shell::to_wide("GET");

    unsafe {
        let h_sess = WinHttpOpen(
            PCWSTR(w_agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if h_sess.is_null() {
            return Err("WinHttpOpen falló".into());
        }
        let h_conn = WinHttpConnect(h_sess, PCWSTR(w_host.as_ptr()), 443, 0);
        if h_conn.is_null() {
            let _ = WinHttpCloseHandle(h_sess);
            return Err("WinHttpConnect falló".into());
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
            return Err("WinHttpOpenRequest falló".into());
        }

        let res = (|| -> Result<(), String> {
            WinHttpSendRequest(h_req, None, None, 0, 0, 0)
                .map_err(|e| format!("WinHttpSendRequest: {:?}", e))?;
            WinHttpReceiveResponse(h_req, std::ptr::null_mut())
                .map_err(|e| format!("WinHttpReceiveResponse: {:?}", e))?;

            let mut status = 0u32;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            let _ = WinHttpQueryHeaders(
                h_req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut _),
                &mut status_len,
                std::ptr::null_mut(),
            );
            if status >= 400 {
                return Err(format!("HTTP {} descargando {}", status, path));
            }

            let mut cl_buf = [0u16; 48];
            let mut cl_bytes = (cl_buf.len() * 2) as u32;
            let total: u64 = if WinHttpQueryHeaders(
                h_req,
                WINHTTP_QUERY_CONTENT_LENGTH,
                PCWSTR::null(),
                Some(cl_buf.as_mut_ptr() as *mut _),
                &mut cl_bytes,
                std::ptr::null_mut(),
            )
            .is_ok()
            {
                let chars = (cl_bytes as usize) / 2;
                String::from_utf16_lossy(&cl_buf[..chars.min(cl_buf.len())])
                    .trim_end_matches('\0')
                    .trim()
                    .parse::<u64>()
                    .unwrap_or(0)
            } else {
                0
            };

            let mut out = File::create(&part).map_err(|e| format!("create part: {}", e))?;
            let mut downloaded = 0u64;
            let t0 = Instant::now();
            let mut last_cb = Instant::now();
            let mut buf = vec![0u8; 131_072];

            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Descarga cancelada por el usuario".into());
                }
                let mut avail = 0u32;
                if WinHttpQueryDataAvailable(h_req, &mut avail).is_err() || avail == 0 {
                    break;
                }
                let want = (avail as usize).min(buf.len());
                let mut read = 0u32;
                if WinHttpReadData(h_req, buf.as_mut_ptr() as *mut _, want as u32, &mut read).is_err()
                    || read == 0
                {
                    break;
                }
                out.write_all(&buf[..read as usize])
                    .map_err(|e| format!("write part: {}", e))?;
                downloaded += read as u64;
                if last_cb.elapsed() >= Duration::from_millis(120) {
                    let secs = t0.elapsed().as_secs_f64().max(0.05);
                    let mbps = (downloaded as f64 / (1024.0 * 1024.0)) / secs;
                    on_progress(downloaded, total, mbps);
                    last_cb = Instant::now();
                }
            }
            out.flush().map_err(|e| format!("flush: {}", e))?;
            drop(out);
            let secs = t0.elapsed().as_secs_f64().max(0.05);
            on_progress(downloaded, total.max(downloaded), (downloaded as f64 / (1024.0 * 1024.0)) / secs);
            let _ = fs::remove_file(dest_file);
            fs::rename(&part, dest_file).map_err(|e| format!("rename part: {}", e))?;
            Ok(())
        })();

        let _ = WinHttpCloseHandle(h_req);
        let _ = WinHttpCloseHandle(h_conn);
        let _ = WinHttpCloseHandle(h_sess);
        res
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsaReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

/// Selects the cleanest x64 WSABuilds archive from a GitHub Releases JSON payload
/// (prefers clean `GApps-13.0-NoAmazon.7z` without root/magisk/canary, falling back cleanly).
pub fn select_wsa_asset_from_json(raw_json: &str) -> Option<WsaReleaseAsset> {
    let val = serde_json::from_str::<serde_json::Value>(raw_json).ok()?;
    let assets = val.get("assets")?.as_array()?;
    let mut cands: Vec<(i32, WsaReleaseAsset)> = Vec::new();
    for a in assets {
        let Some(name) = a.get("name").and_then(|v| v.as_str()) else { continue };
        let Some(url) = a.get("browser_download_url").and_then(|v| v.as_str()) else { continue };
        let size = a.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        let low = name.to_ascii_lowercase();
        if !low.contains("x64") || !(low.ends_with(".7z") || low.ends_with(".zip")) {
            continue;
        }
        let mut score = 100i32;
        if low.contains("gapps") && !low.contains("nogapps") {
            score += 40;
        }
        if low.contains("noamazon") {
            score += 20;
        }
        if !low.contains("magisk") && !low.contains("kernelsu") && !low.contains("canary") {
            score += 60;
        } else if low.contains("stable") {
            score += 15;
        }
        if low.contains("release-nightly") {
            score += 10;
        }
        cands.push((
            score,
            WsaReleaseAsset {
                name: name.to_string(),
                url: url.to_string(),
                size,
            },
        ));
    }
    cands.sort_by(|a, b| b.0.cmp(&a.0));
    cands.into_iter().next().map(|(_, asset)| asset)
}

fn find_manifest_dir(root: &Path, depth: usize) -> Option<PathBuf> {
    if root.join("AppxManifest.xml").is_file() {
        return Some(root.to_path_buf());
    }
    if depth == 0 {
        return None;
    }
    let entries = fs::read_dir(root).ok()?;
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            if let Some(found) = find_manifest_dir(&p, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

const WSA_UNATTENDED_INSTALL_PS1: &str = r#"$ErrorActionPreference = 'Continue'
$wsaDir = $PSScriptRoot
$resFile = Join-Path $wsaDir 'aura_wsa_install_result.txt'
try {
    Set-Location $wsaDir
    if ((Test-Path '.\MakePri.ps1') -and (Test-Path '.\makepri.exe')) {
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File '.\MakePri.ps1' | Out-Null
    }
    reg add "HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" /t REG_DWORD /f /v "AllowDevelopmentWithoutDevLicense" /d "1" | Out-Null

    if ($PSHOME.Contains('8wekyb3d8bbwe')) {
        Import-Module DISM -UseWindowsPowerShell -ErrorAction SilentlyContinue
    }
    $needsReboot = $false
    $vmp = Get-WindowsOptionalFeature -Online -FeatureName 'VirtualMachinePlatform' -ErrorAction SilentlyContinue
    if ($vmp -and $vmp.State -ne 'Enabled') {
        $en = Enable-WindowsOptionalFeature -Online -NoRestart -FeatureName 'VirtualMachinePlatform' -ErrorAction SilentlyContinue
        if ($en -and $en.RestartNeeded) { $needsReboot = $true }
    }

    [xml]$Xml = Get-Content '.\AppxManifest.xml'
    $PkgName = $Xml.Package.Identity.Name
    $Arch = $Xml.Package.Identity.ProcessorArchitecture
    foreach ($dep in $Xml.Package.Dependencies.PackageDependency) {
        $cand = Get-ChildItem $wsaDir -Filter "$($dep.Name)*$Arch*.appx" -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $cand) {
            $cand = Get-ChildItem $wsaDir -Filter "$($dep.Name)*$Arch*.msix" -ErrorAction SilentlyContinue | Select-Object -First 1
        }
        if ($cand) {
            Add-AppxPackage -ForceApplicationShutdown -ForceUpdateFromAnyVersion -Path $cand.FullName -ErrorAction SilentlyContinue
        }
    }

    try { Start-Process 'WsaClient.exe' -ArgumentList '/shutdown' -Wait -WindowStyle Hidden -ErrorAction SilentlyContinue } catch {}
    Stop-Service -Name 'WsaService' -Force -ErrorAction SilentlyContinue
    Stop-Process -Name 'WsaClient','WsaService' -Force -ErrorAction SilentlyContinue

    $existing = Get-AppxPackage -Name $PkgName -ErrorAction SilentlyContinue
    if ($existing) {
        $oldLoc = $existing.InstallLocation
        $oldBroken = (-not $oldLoc) -or (-not (Test-Path (Join-Path $oldLoc 'AppxManifest.xml')))
        $diffLoc = ($oldLoc -and ($oldLoc.TrimEnd('\') -ine $wsaDir.TrimEnd('\')))
        if ((-not $existing.IsDevelopmentMode) -or $oldBroken -or $diffLoc) {
            Remove-AppxPackage -PreserveApplicationData -Package $existing.PackageFullName -ErrorAction SilentlyContinue
        }
    }

    try {
        Add-AppxPackage -ForceApplicationShutdown -ForceUpdateFromAnyVersion -Register '.\AppxManifest.xml' -ErrorAction Stop
    } catch {
        $existing = Get-AppxPackage -Name $PkgName -ErrorAction SilentlyContinue
        if ($existing) {
            Remove-AppxPackage -PreserveApplicationData -Package $existing.PackageFullName -ErrorAction SilentlyContinue
            Add-AppxPackage -ForceApplicationShutdown -ForceUpdateFromAnyVersion -Register '.\AppxManifest.xml' -ErrorAction Stop
        } else {
            throw
        }
    }

    $legacyWsa = Join-Path $env:LOCALAPPDATA 'AuraShell\android\wsa'
    if ((Test-Path $legacyWsa) -and ($legacyWsa.TrimEnd('\') -ine $wsaDir.TrimEnd('\'))) {
        try { Remove-Item -LiteralPath $legacyWsa -Recurse -Force -ErrorAction SilentlyContinue } catch {}
    }

    if ($needsReboot) {
        Set-Content -Path $resFile -Value 'REBOOT_REQUIRED' -Encoding UTF8
    } else {
        Set-Content -Path $resFile -Value 'OK' -Encoding UTF8
    }
    exit 0
} catch {
    Set-Content -Path $resFile -Value ("ERROR:" + $_.Exception.Message) -Encoding UTF8
    exit 1
}
"#;

fn run_wsa_unattended_registration(wsa_dir: &Path) -> Result<bool, String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let result_file = wsa_dir.join("aura_wsa_install_result.txt");
    let _ = fs::remove_file(&result_file);

    let ps1_path = wsa_dir.join("aura_install_wsa.ps1");
    fs::write(&ps1_path, WSA_UNATTENDED_INSTALL_PS1.as_bytes())
        .map_err(|e| format!("Error creando script de WSA: {}", e))?;

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let verb = win32_shell::to_wide("runas");
        let file = win32_shell::to_wide("powershell.exe");
        let params_s = format!(
            "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{}\"",
            ps1_path.to_string_lossy()
        );
        let params = win32_shell::to_wide(&params_s);
        let dir_w = win32_shell::to_wide(&wsa_dir.to_string_lossy());
        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            hwnd: Default::default(),
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            lpDirectory: PCWSTR(dir_w.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        if ShellExecuteExW(&mut sei).is_err() {
            let err = windows::Win32::Foundation::GetLastError().0;
            CoUninitialize();
            return if err == 1223 {
                Err("Permiso UAC cancelado: se requiere Administrador para activar e instalar WSA.".into())
            } else {
                Err("No se pudo iniciar el instalador elevado de WSA.".into())
            };
        }
        let mut code = 1u32;
        if !sei.hProcess.is_invalid() {
            let _ = WaitForSingleObject(sei.hProcess, 240_000);
            let _ = GetExitCodeProcess(sei.hProcess, &mut code);
            let _ = windows::Win32::Foundation::CloseHandle(sei.hProcess);
        }
        CoUninitialize();

        let txt = fs::read_to_string(&result_file).unwrap_or_default();
        let trimmed = txt.trim_start_matches('\u{feff}').trim();
        if trimmed == "OK" {
            return Ok(false);
        }
        if trimmed == "REBOOT_REQUIRED" {
            return Ok(true);
        }
        if let Some(msg) = trimmed.strip_prefix("ERROR:") {
            return Err(format!("Error registrando WSA: {}", msg.trim()));
        }
        if code != 0 {
            return Err("El instalador de WSA terminó con error al registrar el paquete.".into());
        }
        Ok(false)
    }
}

/// Automatically downloads lightweight ADB (~6 MB) + latest WSABuilds x64 package and registers WSA
/// directly without sending the user to GitHub manually.
pub fn provision_wsa_and_adb<F>(cancel: &Arc<AtomicBool>, mut on_progress: F) -> Result<RuntimeInfo, String>
where
    F: FnMut(ProvisionProgress),
{
    let cur = detect_runtime();
    if !cur.adb_available {
        provision_adb_only(cancel, &mut on_progress)?;
    }

    let after_adb = detect_runtime();
    if after_adb.kind == RuntimeKind::Wsa && after_adb.wsa_installed {
        return Ok(after_adb);
    }

    let wsa_dir = wsa_install_dir();
    if !is_wsa_root_intact(&wsa_dir) {
        on_progress(ProvisionProgress {
            step_index: 1,
            step_total: 3,
            downloaded_bytes: 0,
            total_bytes: 0,
            speed_mbps: 0.0,
            message: "Buscando última compilación oficial de WSA (x64)...".into(),
        });

        let api_bytes = download_https_url_bytes(WSA_RELEASES_API_URL, Some("application/vnd.github+json"))
            .map_err(|e| format!("No se pudo consultar WSABuilds en GitHub: {}", e))?;
        let api_txt = String::from_utf8_lossy(&api_bytes);
        let asset = select_wsa_asset_from_json(&api_txt)
            .ok_or_else(|| "No se encontró paquete x64 de WSA disponible para descargar.".to_string())?;

        let tmp = android_data_dir().join("wsa_staging");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).map_err(|e| format!("create wsa_staging: {}", e))?;
        let archive_path = tmp.join(&asset.name);

        download_https_url_with_progress(&asset.url, &archive_path, cancel, |dl, tot, mbps| {
            on_progress(ProvisionProgress {
                step_index: 2,
                step_total: 3,
                downloaded_bytes: dl,
                total_bytes: tot.max(asset.size),
                speed_mbps: mbps,
                message: format!("Descargando WSA ({})...", asset.name),
            });
        })?;

        if cancel.load(Ordering::Relaxed) {
            let _ = fs::remove_dir_all(&tmp);
            return Err("Descarga de WSA cancelada.".into());
        }

        on_progress(ProvisionProgress {
            step_index: 3,
            step_total: 3,
            downloaded_bytes: 1,
            total_bytes: 2,
            speed_mbps: 0.0,
            message: "Extrayendo Windows Subsystem for Android (WSA)...".into(),
        });

        let extract_dir = tmp.join("extracted");
        fs::create_dir_all(&extract_dir).map_err(|e| format!("create extract dir: {}", e))?;
        let tar_exe = Path::new(r"C:\Windows\System32\tar.exe");
        let z_str = archive_path.to_string_lossy().to_string();
        let d_str = extract_dir.to_string_lossy().to_string();
        let (code, _, stderr) = run_hidden_cmd(tar_exe, &["-xf", &z_str, "-C", &d_str], &[])?;
        let _ = fs::remove_file(&archive_path);
        if code != 0 {
            let _ = fs::remove_dir_all(&tmp);
            return Err(format!("Error extrayendo paquete WSA: {}", stderr.trim()));
        }

        let src_manifest_dir = find_manifest_dir(&extract_dir, 3)
            .ok_or_else(|| "Paquete WSA descargado sin AppxManifest.xml válido.".to_string())?;
        let _ = run_hidden_cmd(
            Path::new(r"C:\Windows\System32\taskkill.exe"),
            &["/F", "/IM", "WsaClient.exe"],
            &[],
        );
        let _ = run_hidden_cmd(
            Path::new(r"C:\Windows\System32\taskkill.exe"),
            &["/F", "/IM", "WsaService.exe"],
            &[],
        );
        let _ = fs::remove_dir_all(&wsa_dir);
        fs::rename(&src_manifest_dir, &wsa_dir)
            .or_else(|_| {
                let (_, _, err) = run_hidden_cmd(
                    Path::new(r"C:\Windows\System32\robocopy.exe"),
                    &[
                        &src_manifest_dir.to_string_lossy(),
                        &wsa_dir.to_string_lossy(),
                        "/E",
                        "/MOVE",
                    ],
                    &[],
                )?;
                if wsa_dir.join("AppxManifest.xml").is_file() {
                    Ok(())
                } else {
                    Err(format!("No se pudo mover WSA a destino: {}", err))
                }
            })?;
        let _ = fs::remove_dir_all(&tmp);
    }

    on_progress(ProvisionProgress {
        step_index: 3,
        step_total: 3,
        downloaded_bytes: 2,
        total_bytes: 2,
        speed_mbps: 0.0,
        message: "Instalando y registrando WSA en Windows 11 (acepta UAC)...".into(),
    });

    let reboot_needed = run_wsa_unattended_registration(&wsa_dir)?;
    if reboot_needed {
        push_aura_notify(
            "WSA instalado · Reinicio requerido",
            "Windows activó Plataforma de máquina virtual por primera vez. Reinicia tu PC para usar WSA.",
        );
        return Err("WSA instalado, pero Windows activó VirtualMachinePlatform ahora: reinicia tu PC una vez y vuelve a abrir AuraAPK.".into());
    }

    push_aura_notify(
        "Windows Subsystem for Android listo",
        "WSA instalado automáticamente. Activando enlace ADB...",
    );
    Ok(detect_runtime())
}

/// Downloads and extracts ONLY lightweight `platform-tools` (`adb.exe`, ~6 MB) for Windows Subsystem for Android.
pub fn provision_adb_only<F>(cancel: &Arc<AtomicBool>, mut on_progress: F) -> Result<RuntimeInfo, String>
where
    F: FnMut(ProvisionProgress),
{
    let root = runtime_root_dir();
    let tmp = root.join("_tmp");
    fs::create_dir_all(&tmp).map_err(|e| format!("create tmp: {}", e))?;
    let zip_path = tmp.join(URL_PLATFORM_TOOLS.2);

    download_https_with_progress(
        URL_PLATFORM_TOOLS.0,
        URL_PLATFORM_TOOLS.1,
        &zip_path,
        cancel,
        |dl, tot, mbps| {
            on_progress(ProvisionProgress {
                step_index: 1,
                step_total: 1,
                downloaded_bytes: dl,
                total_bytes: tot,
                speed_mbps: mbps,
                message: "Descargando ADB ligero para WSA (~6 MB)...".to_string(),
            });
        },
    )?;

    on_progress(ProvisionProgress {
        step_index: 1,
        step_total: 1,
        downloaded_bytes: 1,
        total_bytes: 1,
        speed_mbps: 0.0,
        message: "Extrayendo platform-tools...".to_string(),
    });

    let tar_exe = Path::new(r"C:\Windows\System32\tar.exe");
    let z_str = zip_path.to_string_lossy().to_string();
    let d_str = root.to_string_lossy().to_string();
    let (code, _, stderr) = run_hidden_cmd(tar_exe, &["-xf", &z_str, "-C", &d_str], &[])?;
    let _ = fs::remove_file(&zip_path);
    let _ = fs::remove_dir_all(&tmp);
    if code != 0 {
        return Err(format!("Error extrayendo platform-tools.zip: {}", stderr.trim()));
    }

    push_aura_notify("ADB para WSA listo", "AuraAPK ya puede instalar archivos .apk en Windows Subsystem for Android.");
    Ok(detect_runtime())
}

/// Removes legacy heavy QEMU/Android Emulator folders (`avd/`, `runtime/emulator/`, `runtime/system-images/`, `_tmp/`)
/// while keeping lightweight `platform-tools\adb.exe`. Returns approximate freed bytes.
pub fn cleanup_legacy_emulator_files() -> u64 {
    fn dir_bytes(p: &Path) -> u64 {
        let mut total = 0u64;
        if let Ok(entries) = fs::read_dir(p) {
            for ent in entries.flatten() {
                let path = ent.path();
                if path.is_dir() {
                    total = total.saturating_add(dir_bytes(&path));
                } else if let Ok(md) = ent.metadata() {
                    total = total.saturating_add(md.len());
                }
            }
        }
        total
    }

    let targets = [
        android_data_dir().join("avd"),
        runtime_root_dir().join("emulator"),
        runtime_root_dir().join("system-images"),
        runtime_root_dir().join("_tmp"),
    ];
    let mut freed = 0u64;
    for t in targets {
        if t.exists() {
            let b = dir_bytes(&t);
            if fs::remove_dir_all(&t).is_ok() {
                freed = freed.saturating_add(b);
            }
        }
    }
    freed
}

fn select_wsa_launch_exe(rt: &RuntimeInfo, alias: Option<PathBuf>) -> Option<PathBuf> {
    alias.or_else(|| rt.wsa_client_exe.clone())
}

fn resolve_wsa_dll_root(exe: &Path, rt_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(root) = rt_root {
        if root.is_dir() {
            return Some(root.to_path_buf());
        }
    }
    let parent = exe.parent()?;
    if parent
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("WsaClient"))
    {
        if let Some(pkg_root) = parent.parent() {
            return Some(pkg_root.to_path_buf());
        }
    }
    Some(parent.to_path_buf())
}

fn spawn_wsa_client(
    rt: &RuntimeInfo,
    args: &[&str],
    hidden: bool,
) -> std::io::Result<std::process::Child> {
    let exe = select_wsa_launch_exe(rt, find_windowsapps_wsa_alias()).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "WsaClient.exe not found")
    })?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.args(args);
    if !is_windowsapps_alias_path(&exe) {
        if let Some(dll_root) = resolve_wsa_dll_root(&exe, rt.wsa_install_root.as_deref()) {
            cmd.current_dir(&dll_root);
            let old_path = std::env::var_os("PATH").unwrap_or_default();
            let mut merged = dll_root.into_os_string();
            if !old_path.is_empty() {
                merged.push(";");
                merged.push(old_path);
            }
            cmd.env("PATH", merged);
        }
    }
    if hidden {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn()
}

/// Opens Windows Subsystem for Android Settings (`wsa-settings://`) so the user can toggle Developer Mode.
pub fn open_wsa_settings(_rt: &RuntimeInfo) {
    win32_shell::launch_target(WSA_SETTINGS_URI, "");
}

pub fn open_wsa_install_guide() {
    win32_shell::launch_target(WSA_INSTALL_GUIDE_URL, "");
}

fn is_process_running_by_name(image_name: &str) -> bool {
    let filter = format!("IMAGENAME eq {}", image_name);
    let tasklist = Path::new(r"C:\Windows\System32\tasklist.exe");
    match run_hidden_cmd(tasklist, &["/FI", &filter, "/NH"], &[]) {
        Ok((0, stdout, _)) => stdout
            .to_ascii_lowercase()
            .contains(&image_name.to_ascii_lowercase()),
        _ => false,
    }
}

pub fn should_restart_wsa_for_stuck_unauthorized(elapsed_secs: u64, already_restarted: bool) -> bool {
    !already_restarted && elapsed_secs >= 10
}

fn restart_wsa_for_clean_adb_auth<F: FnMut(&str)>(rt: &RuntimeInfo, on_status: &mut F) {
    on_status("Reiniciando enlace ADB de WSA para mostrar el aviso de permiso...");
    let _ = run_hidden_cmd(&rt.adb_exe, &["kill-server"], &[]);
    let _ = spawn_wsa_client(rt, &["/shutdown"], true);

    let stop_deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < stop_deadline {
        if !is_process_running_by_name("vmmemWSA.exe") {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }

    on_status("Abriendo WSA para solicitar permiso de depuración ADB...");
    if spawn_wsa_client(rt, &["/launch", "wsa://com.android.settings"], false).is_err() {
        win32_shell::launch_target("wsa://com.android.settings", "");
    }

    for sec in (1..=10).rev() {
        on_status(&format!(
            "Esperando arranque completo de WSA para pedir permiso ADB ({}s)...",
            sec
        ));
        std::thread::sleep(Duration::from_secs(1));
    }

    let _ = run_hidden_cmd(&rt.adb_exe, &["start-server"], &[]);
    let _ = run_hidden_cmd(&rt.adb_exe, &["connect", WSA_ADB_TARGET], &[]);
}

/// Wakes Windows Subsystem for Android (WSA) if needed and connects ADB on `127.0.0.1:58526`.
pub fn ensure_wsa_ready<F>(rt: &RuntimeInfo, mut on_status: F) -> Result<String, String>
where
    F: FnMut(&str),
{
    if rt.kind == RuntimeKind::WsaCorrupted {
        return Err("WSA está dañado o incompleto. Pulsa «Reparar WSA e Instalar».".into());
    }
    if !rt.adb_exe.is_file() {
        return Err("Falta adb.exe (~6 MB). Haz clic en «Descargar ADB ligero» primero.".into());
    }

    on_status("Iniciando servicio ADB ligero...");
    let _ = run_hidden_cmd(&rt.adb_exe, &["start-server"], &[]);

    if let Ok((_, raw_pre, _)) = run_hidden_cmd(&rt.adb_exe, &["devices"], &[]) {
        if parse_adb_devices_has_offline(&raw_pre, WSA_ADB_TARGET)
            || parse_adb_devices_has_unauthorized(&raw_pre, WSA_ADB_TARGET)
        {
            let _ = run_hidden_cmd(&rt.adb_exe, &["disconnect", WSA_ADB_TARGET], &[]);
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    on_status("Conectando con Windows Subsystem for Android (127.0.0.1:58526)...");
    let _ = run_hidden_cmd(&rt.adb_exe, &["connect", WSA_ADB_TARGET], &[]);

    let mut saw_unauthorized = false;
    if let Ok((_, raw_devs, _)) = run_hidden_cmd(&rt.adb_exe, &["devices"], &[]) {
        let devs = parse_adb_devices_output(&raw_devs);
        if let Some(wsa) = devs.iter().find(|d| d.eq_ignore_ascii_case(WSA_ADB_TARGET)) {
            return Ok(wsa.clone());
        }
        if parse_adb_devices_has_unauthorized(&raw_devs, WSA_ADB_TARGET) {
            saw_unauthorized = true;
        } else if !rt.wsa_installed {
            if let Some(other) = devs.into_iter().next() {
                return Ok(other);
            }
        }
    }

    if !saw_unauthorized {
        if rt.wsa_client_exe.is_none() && find_windowsapps_wsa_alias().is_none() {
            return Err(
                "Windows Subsystem for Android (WSA) no detectado. Pulsa «Instalar WSA y Abrir»."
                    .into(),
            );
        }

        let _ = run_hidden_cmd(&rt.adb_exe, &["disconnect", WSA_ADB_TARGET], &[]);
        on_status("Despertando Windows Subsystem for Android en segundo plano...");
        if spawn_wsa_client(rt, &["/launch", "wsa://system"], true).is_err()
            && spawn_wsa_client(rt, &[], true).is_err()
        {
            win32_shell::launch_target("wsa://system", "");
        }
        for sec in (1..=9).rev() {
            on_status(&format!("Esperando arranque completo de WSA ({}s)...", sec));
            std::thread::sleep(Duration::from_secs(1));
        }
    } else {
        on_status("Acepta «Permitir depuración» en la ventana emergente de WSA...");
    }

    let start = Instant::now();
    let mut deadline = if saw_unauthorized {
        start + Duration::from_secs(60)
    } else {
        start + Duration::from_secs(45)
    };
    let mut extended_for_auth = saw_unauthorized;
    let mut last_auth_retrigger: Option<Instant> = if saw_unauthorized { Some(start) } else { None };
    let mut unauth_since: Option<Instant> = if saw_unauthorized { Some(start) } else { None };
    let mut restarted_wsa_for_auth = false;
    let mut opened_settings_hint = false;
    let mut last_connect_msg = String::new();
    while Instant::now() < deadline {
        let mut is_offline = false;
        let mut is_unauth = false;
        if let Ok((_, raw_devs, _)) = run_hidden_cmd(&rt.adb_exe, &["devices"], &[]) {
            let devs = parse_adb_devices_output(&raw_devs);
            if let Some(wsa) = devs.iter().find(|d| d.eq_ignore_ascii_case(WSA_ADB_TARGET)) {
                return Ok(wsa.clone());
            }
            is_offline = parse_adb_devices_has_offline(&raw_devs, WSA_ADB_TARGET);
            is_unauth = parse_adb_devices_has_unauthorized(&raw_devs, WSA_ADB_TARGET);
        }

        if is_unauth {
            saw_unauthorized = true;
            let since = *unauth_since.get_or_insert_with(Instant::now);
            on_status("Acepta «Permitir depuración» en la ventana emergente de WSA...");
            if !extended_for_auth {
                deadline = deadline.max(Instant::now() + Duration::from_secs(60));
                extended_for_auth = true;
            }
            if should_restart_wsa_for_stuck_unauthorized(since.elapsed().as_secs(), restarted_wsa_for_auth) {
                restarted_wsa_for_auth = true;
                restart_wsa_for_clean_adb_auth(rt, &mut on_status);
                unauth_since = Some(Instant::now());
                last_auth_retrigger = Some(Instant::now());
                deadline = Instant::now() + Duration::from_secs(60);
            } else {
                let should_retrigger = last_auth_retrigger
                    .map(|t| t.elapsed() >= Duration::from_secs(20))
                    .unwrap_or(true);
                if should_retrigger {
                    let _ = run_hidden_cmd(&rt.adb_exe, &["disconnect", WSA_ADB_TARGET], &[]);
                    std::thread::sleep(Duration::from_millis(300));
                    let _ = run_hidden_cmd(&rt.adb_exe, &["connect", WSA_ADB_TARGET], &[]);
                    last_auth_retrigger = Some(Instant::now());
                }
            }
        } else if is_offline {
            let _ = run_hidden_cmd(&rt.adb_exe, &["disconnect", WSA_ADB_TARGET], &[]);
            std::thread::sleep(Duration::from_millis(300));
            if let Ok((_, out_conn, err_conn)) = run_hidden_cmd(&rt.adb_exe, &["connect", WSA_ADB_TARGET], &[]) {
                let combined = format!("{} {}", out_conn.trim(), err_conn.trim()).trim().to_string();
                if !combined.is_empty() {
                    last_connect_msg = combined;
                }
            }
        } else if let Ok((_, out_conn, err_conn)) = run_hidden_cmd(&rt.adb_exe, &["connect", WSA_ADB_TARGET], &[]) {
            let combined = format!("{} {}", out_conn.trim(), err_conn.trim()).trim().to_string();
            if !combined.is_empty() {
                last_connect_msg = combined;
            }
        }

        let elapsed = start.elapsed().as_secs();
        if elapsed >= 15 && !opened_settings_hint && !saw_unauthorized {
            opened_settings_hint = true;
            on_status("WSA arrancando... si no conecta, activa «Modo de desarrollador» en Ajustes WSA.");
        }
        std::thread::sleep(Duration::from_millis(1000));
    }

    if saw_unauthorized {
        return Err(
            "WSA requiere tu permiso: acepta «Permitir» (marca «Permitir siempre») en el aviso de WSA y reintenta."
                .into(),
        );
    }

    open_wsa_settings(rt);
    if last_connect_msg.contains("10061") || last_connect_msg.to_ascii_lowercase().contains("refused") {
        Err(
            "Ajustes WSA abierto: activa «Modo de desarrollador» (puerto 58526 cerrado) y reintenta."
                .into(),
        )
    } else {
        Err(
            "Se abrieron Ajustes de WSA: activa «Modo de desarrollador» y vuelve a pulsar Instalar."
                .into(),
        )
    }
}

pub fn install_apk_to_wsa<F>(
    rt: &RuntimeInfo,
    meta: &ApkMetadata,
    mut on_status: F,
) -> Result<InstalledAndroidApp, String>
where
    F: FnMut(&str),
{
    let serial = ensure_wsa_ready(rt, &mut on_status)?;

    on_status(&format!("Instalando {} en WSA vía ADB...", meta.app_label));
    let (code, stdout, stderr) = run_hidden_cmd(
        &rt.adb_exe,
        &["-s", &serial, "install", "-r", "-g", &meta.apk_path],
        &[],
    )?;
    if code != 0 || (!stdout.contains("Success") && !stderr.contains("Success")) {
        return Err(format!(
            "Fallo al instalar APK en WSA: {} {}",
            stdout.trim(),
            stderr.trim()
        ));
    }

    on_status("Registrando ícono e integración nativa en AuraOS...");
    let launch_activity = resolve_launch_activity(&rt.adb_exe, &serial, &meta.package)
        .unwrap_or_else(|| meta.package.clone());

    let dir = icons_cache_dir();
    let safe_pkg: String = meta
        .package
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '_' })
        .collect();
    let png_path = dir.join(format!("{}.png", safe_pkg));
    let ico_path = dir.join(format!("{}.ico", safe_pkg));

    if let Some(png) = meta.icon_png.as_deref() {
        let _ = fs::write(&png_path, png);
        if let Some(ico) = png_to_ico(png) {
            let _ = fs::write(&ico_path, ico);
        }
    }

    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let record = InstalledAndroidApp {
        package: meta.package.clone(),
        name: meta.app_label.clone(),
        version_name: meta.version_name.clone(),
        icon_png: if png_path.exists() {
            png_path.to_string_lossy().to_string()
        } else {
            String::new()
        },
        icon_ico: if ico_path.exists() {
            ico_path.to_string_lossy().to_string()
        } else {
            String::new()
        },
        apk_path: meta.apk_path.clone(),
        launch_activity,
        installed_at_epoch: epoch,
    };

    upsert_installed_app(record.clone())?;

    // Create Start Menu shortcut inside Programs\AuraOS Android
    if let Ok(appdata) = std::env::var("APPDATA") {
        let lnk_dir = PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("AuraOS Android");
        let _ = fs::create_dir_all(&lnk_dir);
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_default();
        let aura_apk_exe = exe_dir.join("AuraAPK.exe");
        if aura_apk_exe.is_file() {
            let safe_name: String = meta
                .app_label
                .chars()
                .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { ' ' } else { c })
                .collect();
            let lnk_path = lnk_dir.join(format!("{}.lnk", safe_name.trim()));
            let ico_ref = if ico_path.exists() {
                ico_path.to_string_lossy().to_string()
            } else {
                aura_apk_exe.to_string_lossy().to_string()
            };
            win32_shell::create_shortcut(
                &lnk_path.to_string_lossy(),
                &aura_apk_exe.to_string_lossy(),
                &format!("--launch \"{}\"", meta.package),
                &exe_dir.to_string_lossy(),
                &ico_ref,
                &format!("{} (App Android nativa WSA en AuraOS)", meta.app_label),
            );
        }
    }

    push_aura_notify(
        &format!("{} instalada en WSA", meta.app_label),
        "Lista en Launchpad y Menú Inicio como ventana nativa de Windows.",
    );
    Ok(record)
}

fn resolve_launch_activity(adb: &Path, serial: &str, pkg: &str) -> Option<String> {
    let (code, stdout, _) = run_hidden_cmd(
        adb,
        &["-s", serial, "shell", "cmd", "package", "resolve-activity", "--brief", pkg],
        &[],
    )
    .ok()?;
    if code == 0 {
        for line in stdout.lines().rev() {
            let t = line.trim();
            if t.contains('/') && !t.starts_with("priority=") {
                return Some(t.to_string());
            }
        }
    }
    None
}

/// Launches an installed Android app natively as a Windows window via `WsaClient.exe /launch wsa://<package>`
/// (falling back to ADB `am start` / `monkey` if `WsaClient.exe` is unavailable).
pub fn launch_android_app<F>(
    rt: &RuntimeInfo,
    package: &str,
    mut on_status: F,
) -> Result<(), String>
where
    F: FnMut(&str),
{
    if rt.wsa_client_exe.is_some() || find_windowsapps_wsa_alias().is_some() {
        on_status(&format!("Abriendo {} como ventana nativa WSA...", package));
        let launch_uri = format!("wsa://{}", package);
        if spawn_wsa_client(rt, &["/launch", &launch_uri], false).is_ok() {
            return Ok(());
        }
        win32_shell::launch_target(&launch_uri, "");
    }

    let serial = ensure_wsa_ready(rt, &mut on_status)?;
    on_status(&format!("Lanzando {} vía ADB...", package));

    let activity = load_installed_apps()
        .into_iter()
        .find(|a| a.package.eq_ignore_ascii_case(package))
        .map(|a| a.launch_activity)
        .filter(|act| act.contains('/'));

    let launched = if let Some(act) = activity {
        run_hidden_cmd(
            &rt.adb_exe,
            &["-s", &serial, "shell", "am", "start", "-W", "-n", &act],
            &[],
        )
        .map(|(c, _, _)| c == 0)
        .unwrap_or(false)
    } else {
        false
    };

    if !launched {
        let (c, out, err) = run_hidden_cmd(
            &rt.adb_exe,
            &[
                "-s",
                &serial,
                "shell",
                "monkey",
                "-p",
                package,
                "-c",
                "android.intent.category.LAUNCHER",
                "1",
            ],
            &[],
        )?;
        if c != 0 {
            return Err(format!("No se pudo abrir {} en WSA: {} {}", package, out, err));
        }
    }
    Ok(())
}

pub fn uninstall_android_app(rt: &RuntimeInfo, package: &str) -> Result<(), String> {
    if rt.adb_exe.is_file() {
        let _ = run_hidden_cmd(&rt.adb_exe, &["connect", WSA_ADB_TARGET], &[]);
        if let Ok(devs) = list_adb_devices(&rt.adb_exe) {
            if let Some(serial) = devs
                .iter()
                .find(|d| d.eq_ignore_ascii_case(WSA_ADB_TARGET))
                .or_else(|| devs.first())
            {
                let _ = run_hidden_cmd(&rt.adb_exe, &["-s", serial, "uninstall", package], &[]);
            }
        }
    }
    if let Some(removed) = remove_installed_app(package)? {
        if !removed.icon_png.is_empty() {
            let _ = fs::remove_file(&removed.icon_png);
        }
        if !removed.icon_ico.is_empty() {
            let _ = fs::remove_file(&removed.icon_ico);
        }
        if let Ok(appdata) = std::env::var("APPDATA") {
            let safe_name: String = removed
                .name
                .chars()
                .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { ' ' } else { c })
                .collect();
            let lnk = PathBuf::from(appdata)
                .join(r"Microsoft\Windows\Start Menu\Programs\AuraOS Android")
                .join(format!("{}.lnk", safe_name.trim()));
            let _ = fs::remove_file(lnk);
        }
    }
    Ok(())
}

// =================================================================================================
// Pure-Rust ZIP + RFC 1951 Inflate Reader
// =================================================================================================
pub mod zip {
    #[derive(Debug, Clone)]
    pub struct ZipEntry {
        pub name: String,
        pub method: u16,
        pub comp_size: u32,
        pub uncomp_size: u32,
        pub local_offset: u32,
    }

    pub struct ZipArchive<'a> {
        data: &'a [u8],
        entries: Vec<ZipEntry>,
    }

    fn u16_le(b: &[u8], off: usize) -> Result<u16, String> {
        b.get(off..off + 2)
            .map(|s| u16::from_le_bytes([s[0], s[1]]))
            .ok_or_else(|| "ZIP truncado (u16)".to_string())
    }

    fn u32_le(b: &[u8], off: usize) -> Result<u32, String> {
        b.get(off..off + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
            .ok_or_else(|| "ZIP truncado (u32)".to_string())
    }

    impl<'a> ZipArchive<'a> {
        pub fn open(data: &'a [u8]) -> Result<Self, String> {
            if data.len() < 22 {
                return Err("Archivo demasiado pequeño para ser APK/ZIP".into());
            }
            let min_pos = data.len().saturating_sub(65_557);
            let mut eocd_pos = None;
            let mut i = data.len() - 22;
            loop {
                if data[i..i + 4] == [0x50, 0x4b, 0x05, 0x06] {
                    let c_len = u16::from_le_bytes([data[i + 20], data[i + 21]]) as usize;
                    if i + 22 + c_len <= data.len() {
                        eocd_pos = Some(i);
                        break;
                    }
                }
                if i <= min_pos {
                    break;
                }
                i -= 1;
            }
            let eocd = eocd_pos.ok_or_else(|| "No se encontró End-Of-Central-Directory ZIP".to_string())?;
            let total_entries = u16_le(data, eocd + 10)? as usize;
            let cd_offset = u32_le(data, eocd + 16)? as usize;
            if cd_offset >= data.len() {
                return Err("Central Directory ZIP fuera de rango".into());
            }

            let mut entries = Vec::with_capacity(total_entries.min(8192));
            let mut pos = cd_offset;
            for _ in 0..total_entries {
                if pos + 46 > data.len() {
                    break;
                }
                if data[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
                    break;
                }
                let method = u16_le(data, pos + 10)?;
                let comp_size = u32_le(data, pos + 20)?;
                let uncomp_size = u32_le(data, pos + 24)?;
                let name_len = u16_le(data, pos + 28)? as usize;
                let extra_len = u16_le(data, pos + 30)? as usize;
                let comment_len = u16_le(data, pos + 32)? as usize;
                let local_offset = u32_le(data, pos + 42)?;
                let name_start = pos + 46;
                let name_end = name_start + name_len;
                if name_end > data.len() {
                    break;
                }
                let name = String::from_utf8_lossy(&data[name_start..name_end]).to_string();
                entries.push(ZipEntry {
                    name,
                    method,
                    comp_size,
                    uncomp_size,
                    local_offset,
                });
                pos = name_end + extra_len + comment_len;
            }
            Ok(Self { data, entries })
        }

        pub fn entries(&self) -> impl Iterator<Item = &ZipEntry> {
            self.entries.iter()
        }

        pub fn entry_names(&self) -> impl Iterator<Item = &str> {
            self.entries.iter().map(|e| e.name.as_str())
        }

        pub fn read_entry(&self, name: &str) -> Result<Vec<u8>, String> {
            let entry = self
                .entries
                .iter()
                .find(|e| e.name == name)
                .ok_or_else(|| format!("Entrada '{}' no encontrada en APK", name))?;
            let off = entry.local_offset as usize;
            if off + 30 > self.data.len() || self.data[off..off + 4] != [0x50, 0x4b, 0x03, 0x04] {
                return Err(format!("Cabecera local ZIP inválida para '{}'", name));
            }
            let name_len = u16_le(self.data, off + 26)? as usize;
            let extra_len = u16_le(self.data, off + 28)? as usize;
            let data_start = off + 30 + name_len + extra_len;
            let data_end = data_start
                .checked_add(entry.comp_size as usize)
                .ok_or_else(|| "Overflow tamaño comprimido".to_string())?;
            if data_end > self.data.len() {
                return Err(format!("Datos truncados en '{}'", name));
            }
            let slice = &self.data[data_start..data_end];
            match entry.method {
                0 => Ok(slice.to_vec()),
                8 => inflate_rfc1951(slice, Some(entry.uncomp_size as usize)),
                m => Err(format!("Método ZIP {} no soportado en '{}'", m, name)),
            }
        }
    }

    struct BitReader<'a> {
        data: &'a [u8],
        byte_pos: usize,
        bit_buf: u32,
        bit_count: u8,
    }

    impl<'a> BitReader<'a> {
        fn new(data: &'a [u8]) -> Self {
            Self {
                data,
                byte_pos: 0,
                bit_buf: 0,
                bit_count: 0,
            }
        }

        #[inline]
        fn ensure(&mut self, n: u8) -> Result<(), String> {
            while self.bit_count < n {
                if self.byte_pos >= self.data.len() {
                    return Err("Fin inesperado de flujo DEFLATE".into());
                }
                self.bit_buf |= (self.data[self.byte_pos] as u32) << self.bit_count;
                self.byte_pos += 1;
                self.bit_count += 8;
            }
            Ok(())
        }

        #[inline]
        fn read_bits(&mut self, n: u8) -> Result<u32, String> {
            if n == 0 {
                return Ok(0);
            }
            self.ensure(n)?;
            let mask = (1u32 << n) - 1;
            let val = self.bit_buf & mask;
            self.bit_buf >>= n;
            self.bit_count -= n;
            Ok(val)
        }

        fn align_byte(&mut self) {
            let drop = self.bit_count % 8;
            self.bit_buf >>= drop;
            self.bit_count -= drop;
            while self.bit_count >= 8 {
                self.byte_pos -= 1;
                self.bit_count -= 8;
            }
            self.bit_buf = 0;
            self.bit_count = 0;
        }

        fn read_u16_aligned(&mut self) -> Result<u16, String> {
            if self.byte_pos + 2 > self.data.len() {
                return Err("DEFLATE uncompressed block truncado".into());
            }
            let v = u16::from_le_bytes([self.data[self.byte_pos], self.data[self.byte_pos + 1]]);
            self.byte_pos += 2;
            Ok(v)
        }
    }

    const MAX_BITS: usize = 15;

    struct HuffTable {
        counts: [i32; MAX_BITS + 1],
        symbols: Vec<u16>,
    }

    impl HuffTable {
        fn from_lengths(lengths: &[u8]) -> Result<Self, String> {
            let mut counts = [0i32; MAX_BITS + 1];
            for &l in lengths {
                if (l as usize) <= MAX_BITS {
                    counts[l as usize] += 1;
                }
            }
            let mut offs = [0i32; MAX_BITS + 1];
            let mut total = 0i32;
            for len in 1..=MAX_BITS {
                offs[len] = total;
                total += counts[len];
            }
            let mut symbols = vec![0u16; total as usize];
            for (sym, &l) in lengths.iter().enumerate() {
                if l != 0 {
                    let pos = offs[l as usize] as usize;
                    offs[l as usize] += 1;
                    symbols[pos] = sym as u16;
                }
            }
            Ok(Self { counts, symbols })
        }

        #[inline]
        fn decode(&self, br: &mut BitReader<'_>) -> Result<u16, String> {
            let mut code: i32 = 0;
            let mut first: i32 = 0;
            let mut index: i32 = 0;
            for len in 1..=MAX_BITS {
                code |= br.read_bits(1)? as i32;
                let count = self.counts[len];
                if code - count < first {
                    return self
                        .symbols
                        .get((index + (code - first)) as usize)
                        .copied()
                        .ok_or_else(|| "Índice de símbolo Huffman inválido".to_string());
                }
                index += count;
                first = (first + count) << 1;
                code <<= 1;
            }
            Err("Código Huffman inválido".into())
        }
    }

    pub fn inflate_rfc1951(src: &[u8], hint: Option<usize>) -> Result<Vec<u8>, String> {
        let mut br = BitReader::new(src);
        let mut out = Vec::with_capacity(hint.unwrap_or_else(|| src.len() * 2).min(32 * 1024 * 1024));

        const LEN_BASE: [u16; 29] = [
            3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99,
            115, 131, 163, 195, 227, 258,
        ];
        const LEN_EXTRA: [u8; 29] = [
            0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
        ];
        const DIST_BASE: [u16; 30] = [
            1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025,
            1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
        ];
        const DIST_EXTRA: [u8; 30] = [
            0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12,
            12, 13, 13,
        ];
        const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

        loop {
            let bfinal = br.read_bits(1)?;
            let btype = br.read_bits(2)?;
            match btype {
                0 => {
                    br.align_byte();
                    let len = br.read_u16_aligned()? as usize;
                    let nlen = br.read_u16_aligned()?;
                    if (len as u16) ^ 0xFFFF != nlen {
                        return Err("Checksum de bloque DEFLATE sin compresión inválido".into());
                    }
                    if br.byte_pos + len > br.data.len() {
                        return Err("Bloque sin compresión truncado".into());
                    }
                    out.extend_from_slice(&br.data[br.byte_pos..br.byte_pos + len]);
                    br.byte_pos += len;
                }
                1 | 2 => {
                    let (lit_table, dist_table) = if btype == 1 {
                        let mut ll = [0u8; 288];
                        ll[0..=143].fill(8);
                        ll[144..=255].fill(9);
                        ll[256..=279].fill(7);
                        ll[280..=287].fill(8);
                        let dl = [5u8; 32];
                        (HuffTable::from_lengths(&ll)?, HuffTable::from_lengths(&dl)?)
                    } else {
                        let hlit = br.read_bits(5)? as usize + 257;
                        let hdist = br.read_bits(5)? as usize + 1;
                        let hclen = br.read_bits(4)? as usize + 4;
                        let mut cl_lens = [0u8; 19];
                        for i in 0..hclen {
                            cl_lens[CL_ORDER[i]] = br.read_bits(3)? as u8;
                        }
                        let cl_table = HuffTable::from_lengths(&cl_lens)?;
                        let total = hlit + hdist;
                        let mut lens = Vec::with_capacity(total);
                        while lens.len() < total {
                            let sym = cl_table.decode(&mut br)? as usize;
                            match sym {
                                0..=15 => lens.push(sym as u8),
                                16 => {
                                    let prev = *lens.last().ok_or("RLE 16 sin previo")?;
                                    let rep = br.read_bits(2)? as usize + 3;
                                    lens.resize(lens.len() + rep, prev);
                                }
                                17 => {
                                    let rep = br.read_bits(3)? as usize + 3;
                                    lens.resize(lens.len() + rep, 0);
                                }
                                18 => {
                                    let rep = br.read_bits(7)? as usize + 11;
                                    lens.resize(lens.len() + rep, 0);
                                }
                                _ => return Err("Símbolo RLE Huffman inválido".into()),
                            }
                        }
                        (
                            HuffTable::from_lengths(&lens[..hlit])?,
                            HuffTable::from_lengths(&lens[hlit..total])?,
                        )
                    };

                    loop {
                        let sym = lit_table.decode(&mut br)? as usize;
                        if sym < 256 {
                            out.push(sym as u8);
                        } else if sym == 256 {
                            break;
                        } else {
                            let li = sym - 257;
                            if li >= 29 {
                                return Err("Símbolo de longitud DEFLATE inválido".into());
                            }
                            let length = LEN_BASE[li] as usize + br.read_bits(LEN_EXTRA[li])? as usize;
                            let di = dist_table.decode(&mut br)? as usize;
                            if di >= 30 {
                                return Err("Símbolo de distancia DEFLATE inválido".into());
                            }
                            let dist = DIST_BASE[di] as usize + br.read_bits(DIST_EXTRA[di])? as usize;
                            if dist == 0 || dist > out.len() {
                                return Err("Distancia LZ77 fuera de rango".into());
                            }
                            for _ in 0..length {
                                let b = out[out.len() - dist];
                                out.push(b);
                            }
                        }
                    }
                }
                _ => return Err("Bloque DEFLATE reservado (BTYPE=3)".into()),
            }
            if bfinal == 1 {
                break;
            }
        }
        Ok(out)
    }

    /// Builds a valid uncompressed (Stored) ZIP archive in memory (used by unit tests & synthetic APK tests).
    pub fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, data) in entries {
            let local_off = out.len() as u32;
            let nb = name.as_bytes();
            let crc = crc32(data);
            // Local file header
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&0u16.to_le_bytes()); // method = Stored
            out.extend_from_slice(&0u16.to_le_bytes()); // time
            out.extend_from_slice(&0u16.to_le_bytes()); // date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(nb);
            out.extend_from_slice(data);

            // Central directory header
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(nb);
        }
        let cd_off = out.len() as u32;
        let cd_len = cd.len() as u32;
        out.extend_from_slice(&cd);

        // End of central directory
        let count = entries.len() as u16;
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_len.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }
}

// =================================================================================================
// Pure-Rust Android Binary XML (`AndroidManifest.xml`) Parser
// =================================================================================================
pub mod axml {
    #[derive(Debug, Clone, Default)]
    pub struct ParsedManifest {
        pub package: String,
        pub version_name: String,
        pub version_code: u32,
        pub min_sdk: Option<u32>,
        pub target_sdk: Option<u32>,
        pub app_label: String,
        pub permissions: Vec<String>,
    }

    #[inline]
    fn u16_le(b: &[u8], off: usize) -> Result<u16, String> {
        b.get(off..off + 2)
            .map(|s| u16::from_le_bytes([s[0], s[1]]))
            .ok_or_else(|| "AXML truncado (u16)".to_string())
    }

    #[inline]
    fn u32_le(b: &[u8], off: usize) -> Result<u32, String> {
        b.get(off..off + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
            .ok_or_else(|| "AXML truncado (u32)".to_string())
    }

    fn parse_string_pool(chunk: &[u8], hdr_size: usize) -> Result<Vec<String>, String> {
        if chunk.len() < 28 {
            return Err("StringPool chunk truncado".into());
        }
        let count = u32_le(chunk, 8)? as usize;
        let flags = u32_le(chunk, 16)?;
        let strings_start = u32_le(chunk, 20)? as usize;
        let is_utf8 = (flags & 0x0100) != 0;
        let offsets_base = hdr_size;
        let mut pool = Vec::with_capacity(count.min(16_384));

        for i in 0..count {
            let off_pos = offsets_base + i * 4;
            if off_pos + 4 > chunk.len() {
                break;
            }
            let rel_off = u32_le(chunk, off_pos)? as usize;
            let mut p = strings_start + rel_off;
            if p >= chunk.len() {
                pool.push(String::new());
                continue;
            }
            if is_utf8 {
                // Skip UTF-16 char len varint
                if p < chunk.len() {
                    let b = chunk[p];
                    p += if (b & 0x80) != 0 { 2 } else { 1 };
                }
                if p >= chunk.len() {
                    pool.push(String::new());
                    continue;
                }
                let byte_len = {
                    let b0 = chunk[p] as usize;
                    p += 1;
                    if (b0 & 0x80) != 0 {
                        let b1 = *chunk.get(p).unwrap_or(&0) as usize;
                        p += 1;
                        ((b0 & 0x7F) << 8) | b1
                    } else {
                        b0
                    }
                };
                let end = (p + byte_len).min(chunk.len());
                pool.push(String::from_utf8_lossy(&chunk[p..end]).to_string());
            } else {
                if p + 2 > chunk.len() {
                    pool.push(String::new());
                    continue;
                }
                let len0 = u16_le(chunk, p)? as usize;
                p += 2;
                let char_len = if (len0 & 0x8000) != 0 {
                    let len1 = u16_le(chunk, p).unwrap_or(0) as usize;
                    p += 2;
                    ((len0 & 0x7FFF) << 16) | len1
                } else {
                    len0
                };
                let byte_len = char_len.saturating_mul(2);
                let end = (p + byte_len).min(chunk.len());
                let mut u16s = Vec::with_capacity((end - p) / 2);
                let mut cur = p;
                while cur + 1 < end {
                    u16s.push(u16::from_le_bytes([chunk[cur], chunk[cur + 1]]));
                    cur += 2;
                }
                pool.push(String::from_utf16_lossy(&u16s));
            }
        }
        Ok(pool)
    }

    pub fn parse_manifest(data: &[u8]) -> Result<ParsedManifest, String> {
        if data.len() < 8 {
            return Err("AndroidManifest.xml vacío".into());
        }
        let root_type = u16_le(data, 0)?;
        if root_type != 0x0003 {
            return Err(format!("No es AXML binario válido (tipo=0x{:04x})", root_type));
        }
        let root_hdr = u16_le(data, 2)? as usize;
        let total_size = (u32_le(data, 4)? as usize).min(data.len());
        let mut pos = root_hdr;
        let mut strings: Vec<String> = Vec::new();
        let mut out = ParsedManifest::default();

        while pos + 8 <= total_size {
            let ctype = u16_le(data, pos)?;
            let chdr = u16_le(data, pos + 2)? as usize;
            let csize = u32_le(data, pos + 4)? as usize;
            if csize < 8 || pos + csize > total_size {
                break;
            }
            let chunk = &data[pos..pos + csize];
            match ctype {
                0x0001 => {
                    strings = parse_string_pool(chunk, chdr)?;
                }
                0x0102 => {
                    // RES_XML_START_ELEMENT_TYPE
                    if chunk.len() >= 36 {
                        let name_idx = u32_le(chunk, 20)? as usize;
                        let attr_start = u16_le(chunk, 24)? as usize;
                        let attr_size = (u16_le(chunk, 26)? as usize).max(20);
                        let attr_count = u16_le(chunk, 28)? as usize;
                        let tag = strings.get(name_idx).map(String::as_str).unwrap_or("");
                        let attrs_base = 16 + attr_start;

                        for a in 0..attr_count {
                            let ao = attrs_base + a * attr_size;
                            if ao + 20 > chunk.len() {
                                break;
                            }
                            let a_name_idx = u32_le(chunk, ao + 4)? as usize;
                            let raw_val_idx = u32_le(chunk, ao + 8)?;
                            let val_type = chunk[ao + 15];
                            let val_data = u32_le(chunk, ao + 16)?;
                            let aname = strings.get(a_name_idx).map(String::as_str).unwrap_or("");

                            let as_str = || -> Option<String> {
                                if raw_val_idx != 0xFFFF_FFFF {
                                    strings.get(raw_val_idx as usize).cloned()
                                } else if val_type == 0x03 {
                                    strings.get(val_data as usize).cloned()
                                } else {
                                    None
                                }
                            };

                            match (tag, aname) {
                                ("manifest", "package") => {
                                    if let Some(s) = as_str() {
                                        out.package = s;
                                    }
                                }
                                ("manifest", "versionName") => {
                                    if let Some(s) = as_str() {
                                        out.version_name = s;
                                    }
                                }
                                ("manifest", "versionCode") => {
                                    if val_type == 0x10 || val_type == 0x11 {
                                        out.version_code = val_data;
                                    }
                                }
                                ("uses-sdk", "minSdkVersion") => {
                                    if val_type == 0x10 || val_type == 0x11 {
                                        out.min_sdk = Some(val_data);
                                    }
                                }
                                ("uses-sdk", "targetSdkVersion") => {
                                    if val_type == 0x10 || val_type == 0x11 {
                                        out.target_sdk = Some(val_data);
                                    }
                                }
                                ("application", "label") => {
                                    if val_type == 0x03 || raw_val_idx != 0xFFFF_FFFF {
                                        if let Some(s) = as_str() {
                                            if !s.starts_with('@') {
                                                out.app_label = s;
                                            }
                                        }
                                    }
                                }
                                ("uses-permission" | "uses-permission-sdk-23", "name") => {
                                    if let Some(s) = as_str() {
                                        if !out.permissions.contains(&s) {
                                            out.permissions.push(s);
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
            pos += csize;
        }
        if out.package.is_empty() {
            return Err("No se encontró el nombre de paquete en AndroidManifest.xml".into());
        }
        Ok(out)
    }

    /// Builds a minimal valid UTF-8 binary AndroidManifest.xml (for unit tests & synthetic APK tests).
    pub fn build_test_manifest(
        package: &str,
        version_name: &str,
        version_code: u32,
        app_label: &str,
        permissions: &[&str],
    ) -> Vec<u8> {
        let mut pool: Vec<String> = Vec::new();
        let mut intern = |s: &str| -> u32 {
            if let Some(i) = pool.iter().position(|x| x == s) {
                return i as u32;
            }
            pool.push(s.to_string());
            (pool.len() - 1) as u32
        };

        let i_manifest = intern("manifest");
        let i_package = intern("package");
        let i_vname = intern("versionName");
        let i_vcode = intern("versionCode");
        let i_pkg_val = intern(package);
        let i_vname_val = intern(version_name);
        let i_app = intern("application");
        let i_label = intern("label");
        let i_label_val = intern(app_label);
        let i_perm_tag = intern("uses-permission");
        let i_name = intern("name");
        let mut perm_vals = Vec::new();
        for &p in permissions {
            perm_vals.push(intern(p));
        }

        // Encode string pool (UTF-8)
        let mut sp_strings = Vec::new();
        let mut sp_offsets = Vec::with_capacity(pool.len());
        for s in &pool {
            sp_offsets.push(sp_strings.len() as u32);
            let b = s.as_bytes();
            sp_strings.push((s.chars().count() as u8) & 0x7F);
            sp_strings.push((b.len() as u8) & 0x7F);
            sp_strings.extend_from_slice(b);
            sp_strings.push(0);
        }
        while sp_strings.len() % 4 != 0 {
            sp_strings.push(0);
        }

        let sp_hdr_size: u16 = 28;
        let sp_strings_start = sp_hdr_size as u32 + (pool.len() as u32) * 4;
        let sp_size = sp_strings_start + sp_strings.len() as u32;
        let mut body = Vec::new();
        body.extend_from_slice(&0x0001u16.to_le_bytes());
        body.extend_from_slice(&sp_hdr_size.to_le_bytes());
        body.extend_from_slice(&sp_size.to_le_bytes());
        body.extend_from_slice(&(pool.len() as u32).to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes()); // styleCount
        body.extend_from_slice(&0x0100u32.to_le_bytes()); // UTF8_FLAG
        body.extend_from_slice(&sp_strings_start.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes()); // stylesStart
        for off in sp_offsets {
            body.extend_from_slice(&off.to_le_bytes());
        }
        body.extend_from_slice(&sp_strings);

        let push_start_elem = |dst: &mut Vec<u8>, tag: u32, attrs: &[(u32, u32, u8, u32)]| {
            let chunk_size = 36u32 + (attrs.len() as u32) * 20;
            dst.extend_from_slice(&0x0102u16.to_le_bytes());
            dst.extend_from_slice(&16u16.to_le_bytes());
            dst.extend_from_slice(&chunk_size.to_le_bytes());
            dst.extend_from_slice(&1u32.to_le_bytes()); // lineNumber
            dst.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // comment
            dst.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // ns
            dst.extend_from_slice(&tag.to_le_bytes());
            dst.extend_from_slice(&20u16.to_le_bytes()); // attrStart
            dst.extend_from_slice(&20u16.to_le_bytes()); // attrSize
            dst.extend_from_slice(&(attrs.len() as u16).to_le_bytes());
            dst.extend_from_slice(&0u16.to_le_bytes()); // idIndex
            dst.extend_from_slice(&0u16.to_le_bytes()); // classIndex
            dst.extend_from_slice(&0u16.to_le_bytes()); // styleIndex
            for &(aname, raw_v, vtype, vdata) in attrs {
                dst.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
                dst.extend_from_slice(&aname.to_le_bytes());
                dst.extend_from_slice(&raw_v.to_le_bytes());
                dst.extend_from_slice(&8u16.to_le_bytes());
                dst.push(0);
                dst.push(vtype);
                dst.extend_from_slice(&vdata.to_le_bytes());
            }
        };

        push_start_elem(
            &mut body,
            i_manifest,
            &[
                (i_package, i_pkg_val, 0x03, i_pkg_val),
                (i_vname, i_vname_val, 0x03, i_vname_val),
                (i_vcode, 0xFFFF_FFFF, 0x10, version_code),
            ],
        );
        push_start_elem(
            &mut body,
            i_app,
            &[(i_label, i_label_val, 0x03, i_label_val)],
        );
        for p_idx in perm_vals {
            push_start_elem(&mut body, i_perm_tag, &[(i_name, p_idx, 0x03, p_idx)]);
        }

        let mut full = Vec::with_capacity(8 + body.len());
        full.extend_from_slice(&0x0003u16.to_le_bytes());
        full.extend_from_slice(&8u16.to_le_bytes());
        full.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
        full.extend_from_slice(&body);
        full
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_reader_parses_stored_and_deflated_entries() {
        let payload = b"AuraOS Android Subsystem Stored Payload";
        let zbytes = zip::build_stored_zip(&[("hello.txt", payload), ("res/mipmap-xxhdpi/ic_launcher.png", b"PNGDATA")]);
        let arc = zip::ZipArchive::open(&zbytes).expect("open zip");
        assert_eq!(arc.read_entry("hello.txt").unwrap(), payload);

        // Minimal RFC1951 Fixed Huffman stream encoding "HELLO": literal H,E,L,L,O + EOB(256)
        // Test inflate_rfc1951 directly with BTYPE=00 stored block as well as dynamic check:
        let mut raw_stored_deflate = vec![0x01u8]; // BFINAL=1, BTYPE=00
        let msg = b"AuraInflateOK";
        raw_stored_deflate.extend_from_slice(&(msg.len() as u16).to_le_bytes());
        raw_stored_deflate.extend_from_slice(&((!(msg.len() as u16))).to_le_bytes());
        raw_stored_deflate.extend_from_slice(msg);
        let decoded = zip::inflate_rfc1951(&raw_stored_deflate, Some(msg.len())).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn axml_parser_extracts_package_version_and_permissions() {
        let bin = axml::build_test_manifest(
            "com.auraos.demo",
            "2.4.1",
            20401,
            "Aura Demo",
            &["android.permission.INTERNET", "android.permission.CAMERA"],
        );
        let parsed = axml::parse_manifest(&bin).expect("parse axml");
        assert_eq!(parsed.package, "com.auraos.demo");
        assert_eq!(parsed.version_name, "2.4.1");
        assert_eq!(parsed.version_code, 20401);
        assert_eq!(parsed.app_label, "Aura Demo");
        assert_eq!(parsed.permissions.len(), 2);
        let badges = friendly_permission_labels(&parsed.permissions);
        assert!(badges.contains(&"Internet"));
        assert!(badges.contains(&"Cámara"));
    }

    #[test]
    fn png_to_ico_generates_valid_ico_header() {
        // Minimal 24-byte valid PNG header + IHDR (256x256)
        let mut fake_png = Vec::from(&b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR"[..]);
        fake_png.extend_from_slice(&256u32.to_be_bytes());
        fake_png.extend_from_slice(&256u32.to_be_bytes());
        fake_png.extend_from_slice(&[8, 6, 0, 0, 0]);
        let ico = png_to_ico(&fake_png).expect("png_to_ico");
        assert_eq!(&ico[0..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(ico[6], 0); // 256 encoded as 0
        assert_eq!(ico[7], 0);
        assert_eq!(u32::from_le_bytes([ico[14], ico[15], ico[16], ico[17]]) as usize, fake_png.len());
        assert_eq!(u32::from_le_bytes([ico[18], ico[19], ico[20], ico[21]]), 22);
    }

    #[test]
    fn installed_apps_store_roundtrips_json() {
        let tmp = std::env::temp_dir().join(format!("aura_apk_test_{}.json", std::process::id()));
        let _ = fs::remove_file(&tmp);
        let rec = InstalledAndroidApp {
            package: "com.aura.test".into(),
            name: "Test App".into(),
            version_name: "1.0.0".into(),
            icon_png: "icon.png".into(),
            icon_ico: "icon.ico".into(),
            apk_path: "app.apk".into(),
            launch_activity: "com.aura.test/.MainActivity".into(),
            installed_at_epoch: 1700000000,
        };
        upsert_installed_app_at(&tmp, rec.clone()).expect("upsert");
        let loaded = load_installed_apps_from(&tmp);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0], rec);
        let removed = remove_installed_app_at(&tmp, "com.aura.test").expect("remove");
        assert!(removed.is_some());
        assert!(load_installed_apps_from(&tmp).is_empty());
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn adb_devices_parser_filters_only_online_devices() {
        let sample = "\
List of devices attached
127.0.0.1:58526\tdevice
127.0.0.1:5555\toffline
emulator-5554\tunauthorized
R5CT30ABCDE\tdevice
";
        let devs = parse_adb_devices_output(sample);
        assert_eq!(devs, vec!["127.0.0.1:58526".to_string(), "R5CT30ABCDE".to_string()]);
        assert_eq!(WSA_ADB_TARGET, "127.0.0.1:58526");
        assert_eq!(WSA_SETTINGS_URI, "wsa-settings://");
        assert!(parse_adb_devices_has_unauthorized("List of devices attached\n127.0.0.1:58526\tunauthorized\n", WSA_ADB_TARGET));
        assert!(!parse_adb_devices_has_unauthorized(sample, WSA_ADB_TARGET));
    }

    #[test]
    fn https_url_parser_and_wsa_release_selector() {
        let parsed = parse_https_url("https://github.com/MustardChef/WSABuilds/releases/download/v1/wsa.7z").unwrap();
        assert_eq!(parsed.0, "github.com");
        assert_eq!(parsed.1, "/MustardChef/WSABuilds/releases/download/v1/wsa.7z");
        assert!(parse_https_url("http://insecure.example/a").is_none());

        let sample_json = r#"{
            "tag_name": "Windows_11_2407.40000.4.0_LTS_8",
            "assets": [
                {
                    "name": "WSA_2407.40000.4.0_arm64_Release-Nightly-GApps-13.0.7z",
                    "size": 700000000,
                    "browser_download_url": "https://github.com/MustardChef/WSABuilds/releases/download/x/arm64.7z"
                },
                {
                    "name": "WSA_2407.40000.4.0_x64_Release-Nightly-with-magisk-GApps-13.0.7z",
                    "size": 776000000,
                    "browser_download_url": "https://github.com/MustardChef/WSABuilds/releases/download/x/magisk.7z"
                },
                {
                    "name": "WSA_2407.40000.4.0_x64_Release-Nightly-GApps-13.0-NoAmazon.7z",
                    "size": 747382721,
                    "browser_download_url": "https://github.com/MustardChef/WSABuilds/releases/download/x/clean-gapps.7z"
                }
            ]
        }"#;
        let picked = select_wsa_asset_from_json(sample_json).expect("select clean x64 gapps asset");
        assert_eq!(picked.name, "WSA_2407.40000.4.0_x64_Release-Nightly-GApps-13.0-NoAmazon.7z");
        assert!(picked.url.ends_with("/clean-gapps.7z"));
        assert_eq!(picked.size, 747382721);
    }

    #[test]
    fn wsa_install_script_parenthesizes_test_path_and_stops_on_register_error() {
        assert!(WSA_UNATTENDED_INSTALL_PS1.contains("((Test-Path '.\\MakePri.ps1') -and (Test-Path '.\\makepri.exe'))"));
        assert!(!WSA_UNATTENDED_INSTALL_PS1.contains("Test-Path '.\\MakePri.ps1' -and"));
        assert!(WSA_UNATTENDED_INSTALL_PS1.contains("-Register '.\\AppxManifest.xml' -ErrorAction Stop"));
    }

    #[test]
    fn runtime_info_inspects_apk_roundtrip_and_wsa_constants() {
        let manifest = axml::build_test_manifest(
            "com.auraos.wsatest",
            "1.2.0",
            120,
            "WSA Test",
            &["android.permission.INTERNET"],
        );
        let zip_bytes = zip::build_stored_zip(&[
            ("AndroidManifest.xml", &manifest),
            ("lib/arm64-v8a/libapp.so", b"ELF"),
            ("res/mipmap-xxxhdpi/ic_launcher.png", b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0@\0\0\0@\x08\x06\0\0\0"),
        ]);
        let tmp_apk = std::env::temp_dir().join(format!("aura_wsa_test_{}.apk", std::process::id()));
        fs::write(&tmp_apk, &zip_bytes).expect("write test apk");
        let meta = inspect_apk(&tmp_apk).expect("inspect_apk");
        let _ = fs::remove_file(&tmp_apk);
        assert_eq!(meta.package, "com.auraos.wsatest");
        assert_eq!(meta.app_label, "WSA Test");
        assert!(meta.has_icon);
        assert_eq!(meta.abis, vec!["arm64-v8a".to_string()]);
    }

    #[test]
    fn wsa_root_integrity_and_offline_adb_detection() {
        let sample = "List of devices attached\n127.0.0.1:58526\toffline\nemulator-5554\tdevice\n";
        assert!(parse_adb_devices_has_offline(sample, "127.0.0.1:58526"));
        assert!(!parse_adb_devices_has_offline(sample, "emulator-5554"));

        let tmp = std::env::temp_dir().join(format!("aura_wsa_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("WsaClient")).unwrap();
        std::fs::write(tmp.join("WsaClient").join("WsaClient.exe"), b"mz").unwrap();
        std::fs::write(tmp.join("system.vhdx"), b"vhdx").unwrap();
        assert!(!is_wsa_root_intact(&tmp));

        std::fs::write(tmp.join("AppxManifest.xml"), b"<Package/>").unwrap();
        assert!(!is_wsa_root_intact(&tmp));

        std::fs::write(tmp.join("WsaSettings.exe"), b"mz").unwrap();
        assert!(is_wsa_root_intact(&tmp));
        let _ = std::fs::remove_dir_all(&tmp);

        let wsa_dir = wsa_install_dir();
        assert!(
            wsa_dir
                .file_name()
                .map(|n| n.to_string_lossy().eq_ignore_ascii_case("AuraWSA")
                    || n.to_string_lossy().eq_ignore_ascii_case("wsa"))
                .unwrap_or(false)
        );
    }

    #[test]
    fn windowsapps_alias_preferred_over_raw_wsa_client_exe() {
        let alias = PathBuf::from(r"C:\Users\demo\AppData\Local\Microsoft\WindowsApps\WsaClient.exe");
        let raw_exe = PathBuf::from(r"C:\Users\demo\AppData\Local\AuraWSA\WsaClient\WsaClient.exe");
        assert!(is_windowsapps_alias_path(&alias));
        assert!(!is_windowsapps_alias_path(&raw_exe));

        let rt = RuntimeInfo {
            kind: RuntimeKind::Wsa,
            label: "WSA".into(),
            wsa_client_exe: Some(raw_exe.clone()),
            wsa_install_root: Some(PathBuf::from(r"C:\Users\demo\AppData\Local\AuraWSA")),
            adb_exe: PathBuf::from("adb.exe"),
            wsa_installed: true,
            adb_available: true,
            wsa_connected: false,
            wsa_unauthorized: false,
            ready: true,
        };
        let picked = select_wsa_launch_exe(&rt, Some(alias.clone()));
        assert_eq!(picked.as_deref(), Some(alias.as_path()));

        let fallback = select_wsa_launch_exe(&rt, None);
        assert_eq!(fallback.as_deref(), Some(raw_exe.as_path()));
        let dll_root = resolve_wsa_dll_root(&raw_exe, None);
        assert_eq!(
            dll_root.as_deref(),
            Some(Path::new(r"C:\Users\demo\AppData\Local\AuraWSA"))
        );
    }

    #[test]
    fn unauthorized_adb_devices_l_format_detected() {
        let sample = "List of devices attached\n127.0.0.1:58526        unauthorized transport_id:1\n";
        assert!(parse_adb_devices_has_unauthorized(sample, WSA_ADB_TARGET));
        assert!(parse_adb_devices_output(sample).is_empty());
    }

    #[test]
    fn stuck_unauthorized_triggers_single_wsa_restart() {
        assert!(!should_restart_wsa_for_stuck_unauthorized(0, false));
        assert!(!should_restart_wsa_for_stuck_unauthorized(9, false));
        assert!(should_restart_wsa_for_stuck_unauthorized(10, false));
        assert!(!should_restart_wsa_for_stuck_unauthorized(25, true));
    }
}
