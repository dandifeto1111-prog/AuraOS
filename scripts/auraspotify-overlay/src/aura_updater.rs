//! AuraSpotify Auto-Updater (Path A local source rebase+build & Path B prebuilt GitHub asset).
//! Checks upstream `crmne/spotifast` releases on startup and every 6 hours,
//! never overwriting AuraSpotify with unpatched stock Spotifast binaries.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use egui::{CornerRadius, Frame, Margin, Stroke, vec2};
use serde::{Deserialize, Serialize};

use crate::theme::{self, Icon, Palette};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const UPSTREAM_LATEST_API: &str = "https://api.github.com/repos/crmne/spotifast/releases/latest";
const AURAOS_RELEASE_TAG_PREFIX: &str =
    "https://api.github.com/repos/dandifeto1111-prog/AuraOS/releases/tags/auraspotify-";
const CHECK_INTERVAL_SECS: u64 = 6 * 3600;
const LOCAL_SOURCE_DIR: &str = r"d:\AuraSpotifast";
const LOCAL_SCRIPT_PATHS: [&str; 2] = [
    r"d:\AURAOS\scripts\aura_spotifast_autoupdate.ps1",
    "aura_spotifast_autoupdate.ps1",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct UpdaterConfig {
    pub auto_update: bool,
    pub last_check_unix: u64,
    pub last_seen_upstream: Option<String>,
    pub last_status: String,
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self {
            auto_update: true,
            last_check_unix: 0,
            last_seen_upstream: None,
            last_status: "Listo".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdatePhase {
    Idle,
    Checking,
    Updating(String),
    RestartRequired(String),
    UpToDate(String),
    Error(String),
}

struct RuntimeState {
    config: UpdaterConfig,
    phase: UpdatePhase,
    banner_dismissed: bool,
    busy: bool,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self {
            config: load_config(),
            phase: UpdatePhase::Idle,
            banner_dismissed: false,
            busy: false,
        }
    }
}

static STATE: OnceLock<Mutex<RuntimeState>> = OnceLock::new();
static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

fn state_lock() -> &'static Mutex<RuntimeState> {
    STATE.get_or_init(|| Mutex::new(RuntimeState::default()))
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn aura_data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|v| PathBuf::from(v).join("AuraShell"))
}

fn config_path() -> Option<PathBuf> {
    aura_data_dir().map(|d| d.join("auraspotify_updater.json"))
}

pub fn load_config() -> UpdaterConfig {
    let Some(path) = config_path() else {
        return UpdaterConfig::default();
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return UpdaterConfig::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_config(cfg: &UpdaterConfig) {
    let Some(path) = config_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(cfg) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

pub fn parse_semver(raw: &str) -> (u64, u64, u64) {
    let clean = raw
        .trim()
        .trim_start_matches('v')
        .trim_start_matches('V')
        .split(['-', '+'])
        .next()
        .unwrap_or("");
    let mut parts = clean.split('.').map(|s| s.parse::<u64>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

pub fn is_newer_version(current: &str, remote: &str) -> bool {
    let r = parse_semver(remote);
    let c = parse_semver(current);
    r > c
}

/// Remove any stale `.old` binary left over after an atomic self-swap on Windows.
pub fn cleanup_old_binary() {
    if cfg!(test) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if let Some(name) = exe.file_name().and_then(|n| n.to_str()) {
        let old = exe.with_file_name(format!("{name}.old"));
        if old.exists() {
            let _ = std::fs::remove_file(&old);
        }
        let new = exe.with_file_name(format!("{name}.new"));
        if new.exists() {
            let _ = std::fs::remove_file(&new);
        }
    }
    // Keep tracked installed version file synced to CURRENT_VERSION on launch
    if let Some(dir) = aura_data_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("auraspotify_version.txt"), CURRENT_VERSION);
    }
}

fn find_local_script() -> Option<PathBuf> {
    if !PathBuf::from(LOCAL_SOURCE_DIR).join(".git").exists() {
        return None;
    }
    for candidate in LOCAL_SCRIPT_PATHS {
        let p = PathBuf::from(candidate);
        if p.exists() {
            return Some(p);
        }
    }
    if let Some(dir) = aura_data_dir() {
        let p = dir.join("aura_spotifast_autoupdate.ps1");
        if p.exists() {
            return Some(p);
        }
    }
    None
}

fn fetch_latest_upstream_tag() -> Result<String, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("AuraSpotify-AutoUpdater/1.0")
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let resp = client
        .get(UPSTREAM_LATEST_API)
        .send()
        .map_err(|e| format!("Network error checking Spotifast: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub API HTTP {}", resp.status()));
    }
    let json: serde_json::Value = resp
        .json()
        .map_err(|e| format!("Invalid GitHub JSON: {e}"))?;
    let tag = json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing tag_name in upstream release".to_owned())?;
    Ok(tag.to_owned())
}

fn run_local_script_update(script: &std::path::Path, tag: &str) -> Result<bool, String> {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut c = std::process::Command::new("powershell.exe");
        c.creation_flags(CREATE_NO_WINDOW);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = std::process::Command::new("pwsh");

    let out = cmd
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script.to_string_lossy(),
            "-TargetTag",
            tag,
        ])
        .output()
        .map_err(|e| format!("Failed to start updater script: {e}"))?;
    if out.status.success() {
        Ok(true)
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        Err(if detail.is_empty() {
            format!("Script exited with {}", out.status)
        } else {
            detail.chars().take(220).collect()
        })
    }
}

fn download_prebuilt_release(tag: &str) -> Result<bool, String> {
    let url = format!("{AURAOS_RELEASE_TAG_PREFIX}{tag}");
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(60))
        .user_agent("AuraSpotify-AutoUpdater/1.0")
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let resp = client
        .get(&url)
        .send()
        .map_err(|e| format!("Error checking AuraOS release {tag}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Compilacion precompilada para {tag} aun en camino (HTTP {}).",
            resp.status()
        ));
    }
    let val: serde_json::Value = resp
        .json()
        .map_err(|e| format!("Invalid AuraOS release JSON: {e}"))?;
    let asset_url = val
        .get("assets")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter().find_map(|item| {
                let name = item.get("name")?.as_str()?;
                if name.eq_ignore_ascii_case("AuraSpotify-windows-x64.exe") {
                    item.get("browser_download_url")
                        .and_then(|u| u.as_str())
                        .map(str::to_owned)
                } else {
                    None
                }
            })
        })
        .ok_or_else(|| format!("Asset AuraSpotify-windows-x64.exe not found in {tag}"))?;

    let bytes = client
        .get(&asset_url)
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.bytes())
        .map_err(|e| format!("Failed downloading update: {e}"))?;
    if bytes.len() < 1_000_000 {
        return Err("Downloaded AuraSpotify binary looks truncated".to_owned());
    }

    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    let name = exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("AuraSpotify.exe");
    let new_path = exe.with_file_name(format!("{name}.new"));
    let old_path = exe.with_file_name(format!("{name}.old"));
    std::fs::write(&new_path, &bytes).map_err(|e| format!("Failed writing .new exe: {e}"))?;
    if old_path.exists() {
        let _ = std::fs::remove_file(&old_path);
    }
    if exe.exists() {
        std::fs::rename(&exe, &old_path)
            .map_err(|e| format!("Failed moving running exe to .old: {e}"))?;
    }
    if let Err(e) = std::fs::rename(&new_path, &exe) {
        let _ = std::fs::rename(&old_path, &exe);
        return Err(format!("Failed swapping new exe: {e}"));
    }
    if let Some(dir) = aura_data_dir() {
        let _ = std::fs::write(
            dir.join("auraspotify_version.txt"),
            tag.trim_start_matches('v'),
        );
    }
    Ok(true)
}

fn perform_check_and_update(manual: bool) {
    {
        let Ok(mut st) = state_lock().lock() else {
            return;
        };
        if st.busy {
            return;
        }
        if !manual && !st.config.auto_update {
            return;
        }
        st.busy = true;
        st.phase = UpdatePhase::Checking;
    }

    let tag_res = fetch_latest_upstream_tag();
    let tag = match tag_res {
        Ok(tag) => tag,
        Err(err) => {
            if let Ok(mut st) = state_lock().lock() {
                st.config.last_check_unix = unix_secs();
                st.config.last_status = err.clone();
                save_config(&st.config);
                st.phase = if manual {
                    UpdatePhase::Error(err)
                } else {
                    UpdatePhase::Idle
                };
                st.busy = false;
            }
            return;
        }
    };

    if !is_newer_version(CURRENT_VERSION, &tag) {
        if let Ok(mut st) = state_lock().lock() {
            st.config.last_check_unix = unix_secs();
            st.config.last_seen_upstream = Some(tag.clone());
            st.config.last_status = format!("Al dia ({CURRENT_VERSION} / upstream {tag})");
            save_config(&st.config);
            st.phase = if manual {
                UpdatePhase::UpToDate(tag)
            } else {
                UpdatePhase::Idle
            };
            st.busy = false;
        }
        return;
    }

    if let Ok(mut st) = state_lock().lock() {
        st.config.last_check_unix = unix_secs();
        st.config.last_seen_upstream = Some(tag.clone());
        st.config.last_status = format!("Actualizando a {tag}...");
        save_config(&st.config);
        st.phase = UpdatePhase::Updating(tag.clone());
        st.banner_dismissed = false;
    }

    let result = if let Some(script) = find_local_script() {
        run_local_script_update(&script, &tag)
    } else {
        download_prebuilt_release(&tag)
    };

    if let Ok(mut st) = state_lock().lock() {
        match result {
            Ok(_) => {
                st.config.last_status = format!("Listo para reiniciar ({tag})");
                st.phase = UpdatePhase::RestartRequired(tag);
                st.banner_dismissed = false;
            }
            Err(err) => {
                st.config.last_status = err.clone();
                st.phase = UpdatePhase::Error(err);
            }
        }
        save_config(&st.config);
        st.busy = false;
    }
}

pub fn start_background_watcher() {
    if cfg!(test) || WATCHER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(10));
        loop {
            perform_check_and_update(false);
            std::thread::sleep(Duration::from_secs(CHECK_INTERVAL_SECS));
        }
    });
}

pub fn check_now() {
    if cfg!(test) {
        return;
    }
    std::thread::spawn(|| {
        perform_check_and_update(true);
    });
}

fn restart_current_app() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).spawn();
        std::process::exit(0);
    }
}

pub fn draw_top_banner(ui: &mut egui::Ui, palette: &Palette) {
    let Ok(st) = state_lock().lock() else {
        return;
    };
    if st.banner_dismissed {
        return;
    }
    let phase = st.phase.clone();
    drop(st);

    let (msg, show_restart, is_err) = match &phase {
        UpdatePhase::Updating(tag) => (
            format!("Actualizando AuraSpotify a {tag} en segundo plano..."),
            false,
            false,
        ),
        UpdatePhase::RestartRequired(tag) => (
            format!("AuraSpotify {tag} descargado y listo. Reinicia para aplicar."),
            true,
            false,
        ),
        UpdatePhase::Error(err) => (format!("Auto-update AuraSpotify: {err}"), false, true),
        _ => return,
    };

    ui.add_space(4.0);
    Frame::new()
        .fill(if is_err {
            palette.danger.gamma_multiply(0.14)
        } else {
            palette.accent.gamma_multiply(0.14)
        })
        .stroke(Stroke::new(
            1.0,
            if is_err {
                palette.danger.gamma_multiply(0.5)
            } else {
                palette.accent.gamma_multiply(0.5)
            },
        ))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                theme::icon(
                    ui,
                    if is_err {
                        Icon::CircleAlert
                    } else {
                        Icon::Sparkles
                    },
                    16.0,
                    if is_err {
                        palette.danger
                    } else {
                        palette.accent
                    },
                );
                ui.add_space(6.0);
                theme::text(ui, &msg, theme::medium(13.0), palette.text);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if theme::soft_button(ui, palette, Some(Icon::X), "Cerrar", false).clicked()
                        && let Ok(mut st) = state_lock().lock()
                    {
                        st.banner_dismissed = true;
                    }
                    if show_restart
                        && theme::pill_button(ui, palette, "Reiniciar ahora", true).clicked()
                    {
                        restart_current_app();
                    }
                });
            });
        });
}

pub fn draw_settings_panel(ui: &mut egui::Ui, palette: &Palette) {
    let Ok(st) = state_lock().lock() else {
        return;
    };
    let mut auto_update = st.config.auto_update;
    let last_upstream = st
        .config
        .last_seen_upstream
        .clone()
        .unwrap_or_else(|| "Sin verificar".to_owned());
    let last_status = st.config.last_status.clone();
    let phase = st.phase.clone();
    let busy = st.busy;
    drop(st);

    Frame::new()
        .fill(palette.surface)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                theme::icon(ui, Icon::Refresh, 18.0, palette.accent);
                ui.add_space(6.0);
                theme::text(
                    ui,
                    "Auto-actualizacion AuraSpotify (upstream Spotifast)",
                    theme::semibold(15.0),
                    palette.text,
                );
            });
            ui.add_space(6.0);
            theme::text(
                ui,
                format!("Version instalada: {CURRENT_VERSION}  |  Ultimo Spotifast visto: {last_upstream}"),
                theme::regular(13.0),
                palette.secondary,
            );
            ui.add_space(4.0);
            theme::text(
                ui,
                format!("Estado: {last_status}"),
                theme::regular(12.5),
                palette.dim,
            );
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 6.0);
                if ui
                    .checkbox(
                        &mut auto_update,
                        "Actualizar automaticamente al salir nueva version de Spotifast",
                    )
                    .changed()
                    && let Ok(mut st) = state_lock().lock()
                {
                    st.config.auto_update = auto_update;
                    save_config(&st.config);
                }

                let btn_label = if busy {
                    "Verificando / Actualizando..."
                } else {
                    "Buscar y actualizar ahora"
                };
                if theme::soft_button(ui, palette, Some(Icon::Refresh), btn_label, false).clicked()
                    && !busy
                {
                    check_now();
                }

                if matches!(phase, UpdatePhase::RestartRequired(_))
                    && theme::pill_button(ui, palette, "Reiniciar AuraSpotify", true).clicked()
                {
                    restart_current_app();
                }
            });
        });
    ui.add_space(8.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_prerelease() {
        assert!(is_newer_version("0.17.3", "v0.18.0"));
        assert!(is_newer_version("0.18.0", "v0.18.1"));
        assert!(is_newer_version("0.18.0", "0.19.0"));
        assert!(!is_newer_version("0.18.0", "v0.18.0"));
        assert!(!is_newer_version("0.18.1", "v0.18.0"));
    }

    #[test]
    fn updater_config_json_roundtrip() {
        let cfg = UpdaterConfig {
            auto_update: false,
            last_check_unix: 1_760_000_000,
            last_seen_upstream: Some("v0.18.0".to_owned()),
            last_status: "OK".to_owned(),
        };
        let raw = serde_json::to_string(&cfg).unwrap();
        let back: UpdaterConfig = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, cfg);
    }
}
