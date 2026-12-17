use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShellMode {
    PC,
    Dev,
    Gamer,
    Creative, // Aura Studio — Producción Musical (AuraBeats DAW), Fotos & Video
    Studio,   // Fondos de Pantalla & Widgets del Escritorio
}

impl Default for ShellMode {
    fn default() -> Self {
        ShellMode::PC
    }
}

fn default_true() -> bool {
    true
}

fn default_false() -> bool {
    false
}

fn default_rec_quality() -> String {
    "High".to_string()
}

fn default_rec_fps() -> u32 {
    60
}

fn default_rec_resolution() -> String {
    "Native".to_string()
}

fn default_rec_format() -> String {
    "mp4".to_string()
}

fn default_share_alias() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "AuraOS".to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellSettings {
    pub glass_opacity: f32,
    pub hide_windows_taskbar: bool,
    pub start_with_windows: bool,
    pub auto_game_boost: bool,
    pub dock_auto_hide: bool,
    pub show_desktop_widgets: bool,
    pub dock_position: String, // "Left" or "Bottom"
    pub last_mode: ShellMode,
    pub style_windows_apps: bool,
    pub wallpaper_id: String, // "external", "preset:...", "video:<path>", "web:<path>", "image:<path>"
    pub wallpaper_auto_pause: bool,
    pub auto_apply_updates: bool,
    pub update_manifest_url: String, // GitHub Releases API or raw version.json URL for community updates!
    // AuraLock Native Lock Screen Configuration (v4.3+)
    pub lock_wallpaper_id: String, // "" = sync with desktop wallpaper, or "preset:...", "image:<path>", "video:<path>"
    pub lock_pin_hash: String,     // Optional salted hash of user's AuraLock password/PIN (empty = instant unlock)
    pub lock_use_windows_pwd: bool,
    pub lock_on_startup: bool,
    #[serde(default = "default_true")]
    pub instant_boot_enabled: bool,
    #[serde(default = "default_true")]
    pub replace_windows_lock_screen: bool,
    pub lock_show_media: bool,
    pub lock_avatar_path: String,  // v4.5: Custom profile photo for AuraLock
    pub lock_display_name: String, // v4.5: Optional custom profile display name on AuraLock
    // v4.5: Geolocation, Modest-PC Performance Mode & Native Windows Shortcut Interception
    pub weather_city: String,      // "" = Auto IP Geolocation, or custom city name ("Bogotá", "Madrid", etc.)
    pub performance_mode: bool,    // Ultra-low CPU/GPU mode for modest PCs (disables heavy continuous GPU loops)
    pub intercept_win_hotkeys: bool, // Intercept solo Win -> Launchpad, Ctrl+Shift+Esc -> AuraTasks, Win+E/I/S
    // v5.1: illogical-impulse Material You 3 + Unified Traffic Lights + Display Controls
    pub theme_scheme: String,      // "Auto" | "Violet" | "Sage" | "Apricot" | "Monochrome"
    pub bar_style: String,         // "Hug" | "Float" | "Rect"
    pub clock_widget_style: String, // "Horizontal" | "Vertical" | "Cookie"
    pub night_light: bool,
    pub brightness_pct: i32,
    pub keep_awake: bool,
    // v5.4: React Bits-style Gradient Waves live tuning (multipliers + optional custom hex color)
    pub waves_speed: f32,
    pub waves_relief: f32,
    pub waves_custom_color: String, // "" = active preset color, or "#RRGGBB" override
    // v5.6: React Bits HoloMosaic live tuning (speed, optional saturation override <0 = preset default, filter)
    pub holo_speed: f32,
    pub holo_saturation: f32,
    pub holo_filter: String, // "none" | "dither" | "ascii"
    // v6.0: Mobile-style AuraNotify System + Harmonic Chime + Reversible Windows Toast Suppression
    pub aura_notifications: bool,
    pub aura_notify_sound: bool,
    pub aura_notify_dnd: bool,
    pub aura_suppress_win_toasts: bool,
    // v6.1: Native Bloom (little-systems/bloom) Dynamic Island + Dock + Edge HUDs (live switchable with Aura Classic!)
    pub ui_shell_style: String,              // "Bloom" | "Aura"
    pub bloom_notch_mode: String,            // "Fixed" | "Smart" | "Peek"
    pub bloom_notch_edge_delay_ms: u32,
    pub topbar_auto_hide: bool,
    pub top_edge_trigger_px: i32,
    pub bloom_dock_enabled: bool,
    pub bloom_dock_mode: String,             // "Fixed" | "Smart" | "Peek"
    pub bloom_dock_edge_delay_ms: u32,
    pub bloom_dock_adaptive: bool,
    pub bloom_dock_icon_only: bool,
    pub bloom_dock_separator: bool,
    pub bloom_dock_task_view: bool,
    pub bloom_dock_start_icon: String,       // "aura" | "bloom" | "windows"
    pub bloom_dock_extras: String,           // "Off" | "Left" | "Right"
    pub bloom_theme_mode: String,            // "Adaptive" | "Dark" | "Light" | "Custom"
    pub bloom_theme_color: String,           // "#RRGGBB"
    pub bloom_theme_opacity: f32,            // 0.25..=1.0
    pub bloom_theme_saturation: f32,         // 0.0..=1.0
    pub bloom_theme_brightness: f32,         // 0.05..=0.92
    pub bloom_edge_shine: bool,
    pub bloom_corners_enabled: bool,
    pub bloom_scale: f32,                    // 0.80..=1.30
    pub bloom_time_24h: bool,
    pub bloom_status_left: Vec<String>,
    pub bloom_status_right: Vec<String>,
    pub bloom_music_compact_notch: bool,
    pub bloom_media_layout: String,          // "Classic" | "Compact"
    pub bloom_media_visualizer: bool,
    pub bloom_media_ambience: bool,
    pub bloom_calendar_monday_first: bool,
    pub bloom_volume_hud: bool,
    pub bloom_volume_edge_hover: bool,
    pub bloom_brightness_hud: bool,
    pub bloom_brightness_edge_hover: bool,
    pub bloom_agent_alerts: bool,
    // v6.2: Configurable global hotkeys & persisted preferences for AuraShot screen recording
    pub rec_start_hotkey: String,
    pub rec_pause_hotkey: String,
    #[serde(default = "default_rec_quality")]
    pub rec_quality: String,         // "Standard" | "High" | "Studio"
    #[serde(default = "default_rec_fps")]
    pub rec_fps: u32,                // 30 | 60
    #[serde(default = "default_rec_resolution")]
    pub rec_resolution: String,      // "Native" | "1080p" | "720p"
    #[serde(default = "default_rec_format")]
    pub rec_format: String,          // "mp4" | "gif"
    #[serde(default = "default_true")]
    pub rec_sys_audio: bool,
    #[serde(default = "default_true")]
    pub rec_mic_audio: bool,
    #[serde(default = "default_true")]
    pub rec_cursor: bool,
    #[serde(default = "default_false")]
    pub rec_clicks: bool,
    #[serde(default = "default_true")]
    pub rec_subtle_game_toast: bool,
    // AuraShare (LocalSend v2.1 + Google Quick Share LAN/mDNS/BLE)
    #[serde(default = "default_true")]
    pub aura_share_enabled: bool,
    #[serde(default = "default_true")]
    pub aura_share_quickshare: bool,
    #[serde(default = "default_share_alias")]
    pub aura_share_alias: String,
    #[serde(default)]
    pub aura_share_save_dir: String,
    #[serde(default = "default_false")]
    pub aura_share_auto_accept: bool,
    #[serde(default)]
    pub aura_share_pin: String,
}

impl ShellSettings {
    pub fn is_bloom_mode(&self) -> bool {
        self.ui_shell_style.eq_ignore_ascii_case("Bloom")
    }
}

impl Default for ShellSettings {
    fn default() -> Self {
        let low_spec = detect_modest_hardware();
        Self {
            glass_opacity: 0.78,
            hide_windows_taskbar: true,
            start_with_windows: true,
            auto_game_boost: true,
            dock_auto_hide: true,
            show_desktop_widgets: true,
            dock_position: "Left".to_string(),
            last_mode: ShellMode::PC,
            style_windows_apps: !low_spec,
            wallpaper_id: if low_spec {
                "preset:matte_grid".to_string()
            } else {
                "preset:waves_ocean".to_string()
            },
            wallpaper_auto_pause: true,
            auto_apply_updates: true,
            update_manifest_url: "https://api.github.com/repos/dandifeto1111-prog/AuraOS/releases/latest".to_string(),
            lock_wallpaper_id: String::new(),
            lock_pin_hash: String::new(),
            lock_use_windows_pwd: false,
            lock_on_startup: false,
            instant_boot_enabled: true,
            replace_windows_lock_screen: true,
            lock_show_media: true,
            lock_avatar_path: String::new(),
            lock_display_name: String::new(),
            weather_city: String::new(),
            performance_mode: low_spec,
            intercept_win_hotkeys: true,
            theme_scheme: "Auto".to_string(),
            bar_style: "Hug".to_string(),
            clock_widget_style: "Vertical".to_string(),
            night_light: false,
            brightness_pct: 100,
            keep_awake: false,
            waves_speed: 1.0,
            waves_relief: 1.0,
            waves_custom_color: String::new(),
            holo_speed: 0.5,
            holo_saturation: -1.0,
            holo_filter: "none".to_string(),
            aura_notifications: true,
            aura_notify_sound: true,
            aura_notify_dnd: false,
            aura_suppress_win_toasts: true,
            ui_shell_style: "Bloom".to_string(),
            bloom_notch_mode: "Smart".to_string(),
            bloom_notch_edge_delay_ms: 200,
            topbar_auto_hide: false,
            top_edge_trigger_px: 1,
            bloom_dock_enabled: true,
            bloom_dock_mode: "Smart".to_string(),
            bloom_dock_edge_delay_ms: 180,
            bloom_dock_adaptive: false,
            bloom_dock_icon_only: false,
            bloom_dock_separator: true,
            bloom_dock_task_view: false,
            bloom_dock_start_icon: "aura".to_string(),
            bloom_dock_extras: "Right".to_string(),
            bloom_theme_mode: "Adaptive".to_string(),
            bloom_theme_color: "#7C5CFF".to_string(),
            bloom_theme_opacity: 0.86,
            bloom_theme_saturation: 0.50,
            bloom_theme_brightness: 0.14,
            bloom_edge_shine: !low_spec,
            bloom_corners_enabled: false,
            bloom_scale: 1.0,
            bloom_time_24h: false,
            bloom_status_left: vec!["weather".to_string()],
            bloom_status_right: vec!["battery".to_string(), "cpu".to_string()],
            bloom_music_compact_notch: true,
            bloom_media_layout: "Classic".to_string(),
            bloom_media_visualizer: !low_spec,
            bloom_media_ambience: !low_spec,
            bloom_calendar_monday_first: true,
            bloom_volume_hud: true,
            bloom_volume_edge_hover: true,
            bloom_brightness_hud: true,
            bloom_brightness_edge_hover: true,
            bloom_agent_alerts: true,
            rec_start_hotkey: "F9".to_string(),
            rec_pause_hotkey: "F10".to_string(),
            rec_quality: default_rec_quality(),
            rec_fps: default_rec_fps(),
            rec_resolution: default_rec_resolution(),
            rec_format: default_rec_format(),
            rec_sys_audio: true,
            rec_mic_audio: true,
            rec_cursor: true,
            rec_clicks: false,
            rec_subtle_game_toast: true,
            aura_share_enabled: true,
            aura_share_quickshare: true,
            aura_share_alias: default_share_alias(),
            aura_share_save_dir: String::new(),
            aura_share_auto_accept: false,
            aura_share_pin: String::new(),
        }
    }
}

/// Returns `true` when running on a laptop/portable system with a battery present.
pub fn detect_laptop_battery() -> bool {
    unsafe {
        use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut sps = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut sps).is_ok() {
            return sps.BatteryFlag != 128 && sps.BatteryFlag != 255;
        }
    }
    false
}

/// Auto-detects modest hardware (<= 4 threads, <= 8.5 GB RAM, or modest laptops <= 6 threads / <= 12 GB RAM).
pub fn detect_modest_hardware() -> bool {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);
    if cores <= 4 {
        return true;
    }
    let mut total_gb = 16.0_f64;
    unsafe {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut ms = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut ms).is_ok() {
            total_gb = ms.ullTotalPhys as f64 / 1_073_741_824.0;
            if total_gb <= 8.5 {
                return true;
            }
        }
    }
    detect_laptop_battery() && (cores <= 6 || total_gb <= 12.0)
}

#[link(name = "bcrypt")]
extern "system" {
    fn BCryptOpenAlgorithmProvider(
        phAlgorithm: *mut isize,
        pszAlgId: *const u16,
        pszImplementation: *const u16,
        dwFlags: u32,
    ) -> i32;
    fn BCryptCloseAlgorithmProvider(hAlgorithm: isize, dwFlags: u32) -> i32;
    fn BCryptDeriveKeyPBKDF2(
        hPrf: isize,
        pbPassword: *const u8,
        cbPassword: u32,
        pbSalt: *const u8,
        cbSalt: u32,
        cIterations: u64,
        pbDerivedKey: *mut u8,
        cbDerivedKey: u32,
        dwFlags: u32,
    ) -> i32;
    fn BCryptGenRandom(
        hAlgorithm: isize,
        pbBuffer: *mut u8,
        cbBuffer: u32,
        dwFlags: u32,
    ) -> i32;
}

const BCRYPT_ALG_HANDLE_HMAC_FLAG: u32 = 0x0000_0008;
const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
const LOCK_PBKDF2_ITERS: u64 = 100_000;

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(s, "{:02x}", b);
    }
    s
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    for i in (0..b.len()).step_by(2) {
        let hi = (b[i] as char).to_digit(16)?;
        let lo = (b[i + 1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u64) -> Option<[u8; 32]> {
    let alg_w: Vec<u16> = "SHA256".encode_utf16().chain(std::iter::once(0)).collect();
    let mut h_alg: isize = 0;
    let st = unsafe {
        BCryptOpenAlgorithmProvider(
            &mut h_alg,
            alg_w.as_ptr(),
            std::ptr::null(),
            BCRYPT_ALG_HANDLE_HMAC_FLAG,
        )
    };
    if st < 0 || h_alg == 0 {
        return None;
    }
    let mut derived = [0u8; 32];
    let st2 = unsafe {
        BCryptDeriveKeyPBKDF2(
            h_alg,
            password.as_ptr(),
            password.len() as u32,
            salt.as_ptr(),
            salt.len() as u32,
            iterations,
            derived.as_mut_ptr(),
            derived.len() as u32,
            0,
        )
    };
    unsafe {
        let _ = BCryptCloseAlgorithmProvider(h_alg, 0);
    }
    if st2 < 0 { None } else { Some(derived) }
}

fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn hash_lock_pin_legacy(trimmed: &str) -> String {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    let mut h3: u64 = 0x9e3779b97f4a7c15;
    let mut h4: u64 = 0x517cc1b727220a95;
    for (i, b) in format!("AuraLock::v4.3::{}", trimmed).as_bytes().iter().enumerate() {
        let v = *b as u64 ^ ((i as u64).wrapping_mul(0x100000001b3));
        h1 = (h1 ^ v).wrapping_mul(0x100000001b3);
        h2 = (h2 ^ v.rotate_left(13)).wrapping_mul(0x9e3779b185ebca87);
        h3 = h3.wrapping_add(v ^ h1).rotate_left(17);
        h4 = (h4 ^ h2.wrapping_add(v)).wrapping_mul(0xc2b2ae3d27d4eb4f);
    }
    format!("{:016x}{:016x}{:016x}{:016x}", h1, h2, h3, h4)
}

/// Cryptographic Windows CNG PBKDF2-HMAC-SHA256 (100,000 iterations + 16-byte CSPRNG salt).
pub fn hash_lock_pin(pin: &str) -> String {
    let trimmed = pin.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut salt = [0u8; 16];
    let rng_st = unsafe {
        BCryptGenRandom(
            0,
            salt.as_mut_ptr(),
            salt.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if rng_st >= 0 {
        if let Some(dk) = pbkdf2_sha256(trimmed.as_bytes(), &salt, LOCK_PBKDF2_ITERS) {
            return format!("pbkdf2${}${}${}", LOCK_PBKDF2_ITERS, to_hex(&salt), to_hex(&dk));
        }
    }
    hash_lock_pin_legacy(trimmed)
}

/// Constant-time verification supporting both PBKDF2-HMAC-SHA256 (`pbkdf2$...`) and legacy hashes.
pub fn verify_lock_pin(pin: &str, stored: &str) -> bool {
    let trimmed = pin.trim();
    let st = stored.trim();
    if trimmed.is_empty() || st.is_empty() {
        return false;
    }
    if let Some(rest) = st.strip_prefix("pbkdf2$") {
        let mut parts = rest.split('$');
        let (Some(iters_s), Some(salt_s), Some(hash_s), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
            return false;
        };
        let Ok(iters) = iters_s.parse::<u64>() else { return false };
        if !(10_000..=5_000_000).contains(&iters) {
            return false;
        }
        let (Some(salt), Some(expected)) = (from_hex(salt_s), from_hex(hash_s)) else {
            return false;
        };
        let Some(got) = pbkdf2_sha256(trimmed.as_bytes(), &salt, iters) else {
            return false;
        };
        return constant_time_eq_bytes(&got, &expected);
    }
    let legacy = hash_lock_pin_legacy(trimmed);
    constant_time_eq_bytes(legacy.as_bytes(), st.as_bytes())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WidgetKind {
    Clock,
    Music,
    Weather,
    Monitor,
    SpotifyAlbum,
    YtmAlbum,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WidgetConfig {
    pub kind: WidgetKind,
    pub enabled: bool,
    pub x: i32,
    pub y: i32,
    pub size_tier: u8, // 0 = Compacto (0.85x), 1 = Normal (1.0x), 2 = Grande (1.18x)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WidgetsStore {
    pub widgets: Vec<WidgetConfig>,
}

impl Default for WidgetsStore {
    fn default() -> Self {
        Self::default_for_screen(1920, 1080)
    }
}

impl WidgetsStore {
    pub fn default_for_screen(sw: i32, sh: i32) -> Self {
        Self {
            widgets: vec![
                WidgetConfig {
                    kind: WidgetKind::Clock,
                    enabled: true,
                    x: (sw - 420) / 2,
                    y: (sh / 2) - 210,
                    size_tier: 1,
                },
                WidgetConfig {
                    kind: WidgetKind::Music,
                    enabled: true,
                    x: (sw - 390) / 2,
                    y: (sh / 2) + 20,
                    size_tier: 1,
                },
                WidgetConfig {
                    kind: WidgetKind::Weather,
                    enabled: false,
                    x: sw - 340,
                    y: 74,
                    size_tier: 1,
                },
                WidgetConfig {
                    kind: WidgetKind::Monitor,
                    enabled: false,
                    x: sw - 340,
                    y: 238,
                    size_tier: 1,
                },
                WidgetConfig {
                    kind: WidgetKind::SpotifyAlbum,
                    enabled: true,
                    x: ((sw - 420) / 2 - 268).max(88),
                    y: ((sh / 2) - 142).max(58),
                    size_tier: 1,
                },
                WidgetConfig {
                    kind: WidgetKind::YtmAlbum,
                    enabled: true,
                    x: ((sw + 420) / 2 + 22).min((sw - 264).max(88)),
                    y: ((sh / 2) - 142).max(58),
                    size_tier: 1,
                },
            ],
        }
    }

    pub fn get(&self, kind: WidgetKind) -> Option<&WidgetConfig> {
        self.widgets.iter().find(|w| w.kind == kind)
    }

    pub fn get_mut(&mut self, kind: WidgetKind) -> Option<&mut WidgetConfig> {
        self.widgets.iter_mut().find(|w| w.kind == kind)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperKind {
    External,
    Preset,
    Video,
    Web,
    Image,
}

#[derive(Debug, Clone)]
pub struct WallpaperItem {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub kind: WallpaperKind,
    pub file_path: String,
    pub preview_path: Option<String>,
    pub accent_rgb: (u8, u8, u8),
}

#[derive(Debug, Clone)]
pub struct KeyboardLayoutEntry {
    pub hkl: isize,
    pub short_code: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomEntry {
    pub id: String,
    pub name: String,
    pub target: String,      // exe path, lnk path, or https:// URL
    pub subtitle: String,    // e.g. "IA Web", "App local", "Juego personalizado"
    pub category: String,    // "DevAI" or "Game"
    pub cover_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedDockApp {
    pub name: String,
    pub target: String,
    #[serde(default)]
    pub icon_path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CustomItemsStore {
    pub dev_ai_items: Vec<CustomEntry>,
    pub custom_games: Vec<CustomEntry>,
    #[serde(default)]
    pub custom_wallpapers: Vec<CustomEntry>,
    #[serde(default)]
    pub pinned_dock_apps: Vec<PinnedDockApp>,
    #[serde(default)]
    pub dock_pins_initialized: bool,
}

pub fn normalize_dock_stem(path_or_name: &str) -> String {
    let trimmed = path_or_name.trim().trim_matches('"');
    if trimmed.is_empty() {
        return String::new();
    }
    let file_part = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    let low = file_part.to_ascii_lowercase();
    let stem = low
        .strip_suffix(".exe")
        .or_else(|| low.strip_suffix(".lnk"))
        .or_else(|| low.strip_suffix(".url"))
        .or_else(|| low.strip_suffix(".bat"))
        .or_else(|| low.strip_suffix(".cmd"))
        .unwrap_or(&low);
    match stem {
        "update" | "launcher" | "setup" | "app" | "bin" | "helper" => String::new(),
        other => other.to_string(),
    }
}

impl CustomItemsStore {
    pub const MAX_DOCK_PINS: usize = 16;

    pub fn dock_pin_matches(pin: &PinnedDockApp, target: &str, name: &str) -> bool {
        let pt = pin.target.trim();
        let tt = target.trim();
        if !pt.is_empty() && !tt.is_empty() && pt.eq_ignore_ascii_case(tt) {
            return true;
        }
        let pn = pin.name.trim();
        let nn = name.trim();
        if !pn.is_empty() && !nn.is_empty() && pn.eq_ignore_ascii_case(nn) {
            return true;
        }
        let pin_t_stem = normalize_dock_stem(pt);
        let pin_n_stem = normalize_dock_stem(pn);
        let tgt_stem = normalize_dock_stem(tt);
        let name_stem = normalize_dock_stem(nn);
        if !pin_t_stem.is_empty() && ((!tgt_stem.is_empty() && pin_t_stem == tgt_stem) || (!name_stem.is_empty() && pin_t_stem == name_stem)) {
            return true;
        }
        if !pin_n_stem.is_empty() && ((!tgt_stem.is_empty() && pin_n_stem == tgt_stem) || (!name_stem.is_empty() && pin_n_stem == name_stem)) {
            return true;
        }
        false
    }

    pub fn find_dock_pin_index(&self, target: &str, name: &str) -> Option<usize> {
        self.pinned_dock_apps
            .iter()
            .position(|pin| Self::dock_pin_matches(pin, target, name))
    }

    pub fn is_pinned_in_dock(&self, target: &str, name: &str) -> bool {
        self.find_dock_pin_index(target, name).is_some()
    }

    pub fn pin_dock_app(&mut self, name: String, target: String, icon_path: String) -> bool {
        self.dock_pins_initialized = true;
        let trimmed_target = target.trim().to_string();
        if trimmed_target.is_empty()
            || self.pinned_dock_apps.len() >= Self::MAX_DOCK_PINS
            || self.find_dock_pin_index(&trimmed_target, &name).is_some()
        {
            return false;
        }
        let clean_name = if name.trim().is_empty() {
            std::path::Path::new(&trimmed_target)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("App")
                .to_string()
        } else {
            name.trim().to_string()
        };
        let clean_icon = if icon_path.trim().is_empty() {
            trimmed_target.clone()
        } else {
            icon_path.trim().to_string()
        };
        self.pinned_dock_apps.push(PinnedDockApp {
            name: clean_name,
            target: trimmed_target,
            icon_path: clean_icon,
        });
        true
    }

    pub fn unpin_dock_app(&mut self, target: &str, name: &str) -> bool {
        self.dock_pins_initialized = true;
        if let Some(idx) = self.find_dock_pin_index(target, name) {
            self.pinned_dock_apps.remove(idx);
            true
        } else {
            false
        }
    }

    pub fn move_dock_pin(&mut self, target: &str, name: &str, delta: i32) -> bool {
        let Some(idx) = self.find_dock_pin_index(target, name) else {
            return false;
        };
        if self.pinned_dock_apps.len() < 2 || delta == 0 {
            return false;
        }
        let max_idx = (self.pinned_dock_apps.len() - 1) as isize;
        let next_idx = (idx as isize + delta as isize).clamp(0, max_idx) as usize;
        if next_idx == idx {
            return false;
        }
        let item = self.pinned_dock_apps.remove(idx);
        self.pinned_dock_apps.insert(next_idx, item);
        true
    }

    pub fn seed_default_dock_pins(&mut self, all_apps: &[AppEntry]) -> bool {
        if self.dock_pins_initialized || all_apps.is_empty() {
            return false;
        }
        let fav_keys = [
            "auraspotify",
            "auramusic",
            "auratube",
            "antigravity",
            "edge",
            "chrome",
            "discord",
            "spotify",
            "steam",
        ];
        for app in all_apps {
            if self.pinned_dock_apps.len() >= 6 {
                break;
            }
            let low = app.name.to_lowercase();
            if !fav_keys.iter().any(|k| low.contains(k)) {
                continue;
            }
            if self.is_pinned_in_dock(&app.target, &app.name) {
                continue;
            }
            let icon = if app.icon_path.trim().is_empty() {
                app.target.clone()
            } else {
                app.icon_path.clone()
            };
            self.pinned_dock_apps.push(PinnedDockApp {
                name: app.name.clone(),
                target: app.target.clone(),
                icon_path: icon,
            });
        }
        self.dock_pins_initialized = true;
        true
    }

    pub fn reset_default_dock_pins(&mut self, all_apps: &[AppEntry]) {
        self.pinned_dock_apps.clear();
        self.dock_pins_initialized = false;
        self.seed_default_dock_pins(all_apps);
        self.dock_pins_initialized = true;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LaunchpadCategory {
    #[default]
    All,
    Aura,
    Apps,
    Games,
    DevAi,
    Media,
    System,
    Pinned,
}

impl LaunchpadCategory {
    pub const ALL: [LaunchpadCategory; 8] = [
        LaunchpadCategory::All,
        LaunchpadCategory::Aura,
        LaunchpadCategory::Apps,
        LaunchpadCategory::Games,
        LaunchpadCategory::DevAi,
        LaunchpadCategory::Media,
        LaunchpadCategory::System,
        LaunchpadCategory::Pinned,
    ];

    pub fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Aura => 1,
            Self::Apps => 2,
            Self::Games => 3,
            Self::DevAi => 4,
            Self::Media => 5,
            Self::System => 6,
            Self::Pinned => 7,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "Todas",
            Self::Aura => "AuraOS",
            Self::Apps => "Apps",
            Self::Games => "Juegos",
            Self::DevAi => "Dev / IA",
            Self::Media => "Media",
            Self::System => "Sistema",
            Self::Pinned => "Fijadas",
        }
    }
}

fn fold_latin_char(c: char) -> char {
    match c {
        'Á' | 'À' | 'Â' | 'Ä' | 'Ã' | 'Å' => 'A',
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
        'É' | 'È' | 'Ê' | 'Ë' => 'E',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'Í' | 'Ì' | 'Î' | 'Ï' => 'I',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'Ó' | 'Ò' | 'Ô' | 'Ö' | 'Õ' => 'O',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
        'Ú' | 'Ù' | 'Û' | 'Ü' => 'U',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'Ñ' => 'N',
        'ñ' => 'n',
        'Ç' => 'C',
        'ç' => 'c',
        other => other,
    }
}

pub fn launchpad_initial_bucket(name: &str) -> char {
    let Some(first) = name.trim_start().chars().next() else {
        return '#';
    };
    let folded = fold_latin_char(first).to_ascii_uppercase();
    if folded.is_ascii_alphabetic() {
        folded
    } else {
        '#'
    }
}

pub fn launchpad_sort_key(name: &str) -> String {
    name.trim()
        .chars()
        .map(|c| fold_latin_char(c).to_ascii_lowercase())
        .collect()
}

pub fn launchpad_app_matches_category(
    cat: LaunchpadCategory,
    name: &str,
    app_category: &str,
    is_web: bool,
    is_game_entry: bool,
    is_pinned: bool,
) -> bool {
    let low = name.to_lowercase();
    let is_games = || {
        is_game_entry
            || app_category.eq_ignore_ascii_case("Game")
            || [
                "steam",
                "epic games",
                "riot",
                "valorant",
                "fortnite",
                "league of legends",
                "minecraft",
                "roblox",
                "xbox",
                "battle.net",
                "ubisoft",
                "ea app",
                "origin",
                "gog galaxy",
                "rockstar",
                "playnite",
                "geforce now",
            ]
            .iter()
            .any(|k| low.contains(k))
    };
    let is_aura = || {
        app_category.eq_ignore_ascii_case("AuraOS")
            || app_category.eq_ignore_ascii_case("Android")
            || low.starts_with("aura")
            || name.eq_ignore_ascii_case("artcraft")
    };
    let is_dev_ai = || {
        is_web
            || app_category.eq_ignore_ascii_case("Dev")
            || app_category.eq_ignore_ascii_case("AI")
            || app_category.eq_ignore_ascii_case("IA Web")
            || [
                "code",
                "visual studio",
                "git",
                "terminal",
                "powershell",
                "python",
                "node",
                "docker",
                "postman",
                "wsl",
                "antigravity",
                "cursor",
                "claude",
                "chatgpt",
                "gemini",
                "copilot",
                "jetbrains",
                "intellij",
                "android studio",
            ]
            .iter()
            .any(|k| low.contains(k))
    };
    let is_media = || {
        app_category.eq_ignore_ascii_case("Media")
            || app_category.eq_ignore_ascii_case("Studio")
            || [
                "spotify",
                "music",
                "youtube",
                "vlc",
                "obs",
                "audacity",
                "photoshop",
                "premiere",
                "after effects",
                "illustrator",
                "blender",
                "gimp",
                "davinci",
                "capcut",
                "figma",
                "beats",
                "artcraft",
                "media player",
                "fotos",
                "photos",
            ]
            .iter()
            .any(|k| low.contains(k))
    };
    let is_system = || {
        app_category.eq_ignore_ascii_case("Sistema")
            || [
                "configuración",
                "settings",
                "calculadora",
                "calculator",
                "panel de control",
                "control panel",
                "administrador de tareas",
                "task manager",
                "visor de eventos",
                "registro",
                "regedit",
                "herramientas",
                "seguridad de windows",
                "windows security",
                "bloc de notas",
                "notepad",
                "paint",
                "recortes",
                "snipping",
            ]
            .iter()
            .any(|k| low.contains(k))
    };

    match cat {
        LaunchpadCategory::All => true,
        LaunchpadCategory::Pinned => is_pinned,
        LaunchpadCategory::Games => is_games(),
        LaunchpadCategory::Aura => is_aura(),
        LaunchpadCategory::DevAi => is_dev_ai(),
        LaunchpadCategory::Media => is_media(),
        LaunchpadCategory::System => is_system(),
        LaunchpadCategory::Apps => {
            !is_game_entry && !is_games() && !is_dev_ai() && !is_system() && !is_aura()
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppEntry {
    pub name: String,
    pub target: String,
    pub icon_path: String,
    pub category: String, // "App", "Dev", "AI", "Game", "Desktop"
    pub is_web: bool,
    pub is_custom: bool,
    pub custom_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GameEntry {
    pub name: String,
    pub platform: String, // "Steam", "Epic", "Riot", "Local", "Manual"
    pub launch_target: String,
    pub icon_path: String,
    pub cover_path: Option<String>,
    pub is_custom: bool,
    pub custom_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RunningWindow {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub process_name: String,
    pub exe_path: String,
    pub is_active: bool,
    pub is_minimized: bool,
}

#[derive(Debug, Clone)]
pub struct AudioDevice {
    pub id: String,
    pub full_name: String,
    pub short_name: String,
    pub sub_label: String,
    pub is_default: bool,
    pub is_capture: bool,
}

#[derive(Debug, Clone)]
pub struct AudioAppSession {
    pub display_name: String,
    pub exe_path: String,
    pub volume_percent: i32,
    pub is_muted: bool,
    pub pids: Vec<u32>,
}

#[derive(Debug, Clone)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub source_app: String,
    pub cover_path: Option<String>,
    pub is_playing: bool,
    pub active: bool,
    /// Real SMTC timeline position (seconds) at `sampled_at_unix_ms`
    pub position_sec: f64,
    /// Real SMTC total media duration (seconds)
    pub duration_sec: f64,
    /// True when the active media session (YouTube, Spotify, VLC, etc.) reports a valid timeline
    pub has_timeline: bool,
    /// UTC Unix timestamp in milliseconds when `position_sec` was sampled
    pub sampled_at_unix_ms: u64,
}

impl Default for NowPlaying {
    fn default() -> Self {
        Self {
            title: "Sin reproducción activa".to_string(),
            artist: String::new(),
            album: String::new(),
            source_app: "Multimedia".to_string(),
            cover_path: None,
            is_playing: false,
            active: false,
            position_sec: 0.0,
            duration_sec: 0.0,
            has_timeline: false,
            sampled_at_unix_ms: 0,
        }
    }
}

pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl NowPlaying {
    /// Real-time extrapolated playback position in seconds, synced with SMTC `LastUpdatedTime`.
    pub fn live_position_sec(&self) -> f64 {
        if !self.has_timeline || self.duration_sec <= 0.1 {
            return 0.0;
        }
        let mut pos = self.position_sec;
        if self.is_playing && self.sampled_at_unix_ms > 0 {
            let now = now_unix_ms();
            if now > self.sampled_at_unix_ms {
                pos += (now - self.sampled_at_unix_ms) as f64 / 1000.0;
            }
        }
        pos.clamp(0.0, self.duration_sec)
    }

    /// True 0.0..=1.0 playback progress ratio synced with the active track/video.
    pub fn live_progress(&self) -> f32 {
        if !self.has_timeline || self.duration_sec <= 0.1 {
            return 0.0;
        }
        (self.live_position_sec() / self.duration_sec).clamp(0.0, 1.0) as f32
    }

    /// Formats seconds as `M:SS` (or `H:MM:SS` for long videos/streams).
    pub fn format_time(secs: f64) -> String {
        let total = secs.max(0.0).floor() as u64;
        let h = total / 3600;
        let m = (total % 3600) / 60;
        let s = total % 60;
        if h > 0 {
            format!("{}:{:02}:{:02}", h, m, s)
        } else {
            format!("{}:{:02}", m, s)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WeatherInfo {
    pub temp_c: i32,
    pub feels_like_c: i32,
    pub humidity_pct: i32,
    pub wind_kmh: i32,
    pub weather_code: i32,
    pub condition: String,
    pub city: String,
    pub loaded: bool,
}

impl Default for WeatherInfo {
    fn default() -> Self {
        Self {
            temp_c: 0,
            feels_like_c: 0,
            humidity_pct: 0,
            wind_kmh: 0,
            weather_code: 0,
            condition: "Actualizando...".to_string(),
            city: String::new(),
            loaded: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DriveInfo {
    pub letter: String,
    pub used_gb: f64,
    pub total_gb: f64,
    pub free_gb: f64,
    pub used_pct: f32,
}

#[derive(Debug, Clone)]
pub struct DevPort {
    pub port: u16,
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct BackgroundApp {
    pub process_key: String,
    pub display_name: String,
    pub exe_path: String,
    pub fallback_launch: String,
    pub main_hwnd: isize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionManifest {
    #[serde(rename = "Version", default)]
    pub version: String,
    #[serde(rename = "BuildNumber", default)]
    pub build_number: i64,
    #[serde(rename = "BuildTime", default)]
    pub build_time: String,
    #[serde(rename = "SourceDir", default)]
    pub source_dir: String,
    #[serde(rename = "Changelog", default)]
    pub changelog: String,
}

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".to_string());
    let dir = PathBuf::from(base).join("AuraShell");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn load_settings() -> ShellSettings {
    let p = app_data_dir().join("settings_v3.json");
    if let Ok(text) = std::fs::read_to_string(&p) {
        if let Ok(s) = serde_json::from_str::<ShellSettings>(text.trim_start_matches('\u{FEFF}')) {
            return s;
        }
    }
    ShellSettings::default()
}

fn atomic_write_json(path: &PathBuf, json: &str) {
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    if std::fs::write(&tmp, json.as_bytes()).is_ok() {
        if std::fs::rename(&tmp, path).is_ok() {
            return;
        }
        // On Windows, fs::rename may fail if target exists across some filesystems/locks: remove+rename fallback.
        let _ = std::fs::remove_file(path);
        if std::fs::rename(&tmp, path).is_ok() {
            return;
        }
        let _ = std::fs::remove_file(&tmp);
    }
    let _ = std::fs::write(path, json);
}

pub fn save_settings(settings: &ShellSettings) {
    let p = app_data_dir().join("settings_v3.json");
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        atomic_write_json(&p, &json);
    }
}

pub fn load_custom_items() -> CustomItemsStore {
    let p = app_data_dir().join("custom_items.json");
    if let Ok(text) = std::fs::read_to_string(&p) {
        if let Ok(s) = serde_json::from_str::<CustomItemsStore>(&text) {
            return s;
        }
    }
    CustomItemsStore::default()
}

pub fn save_custom_items(store: &CustomItemsStore) {
    let p = app_data_dir().join("custom_items.json");
    if let Ok(json) = serde_json::to_string_pretty(store) {
        let _ = std::fs::write(p, json);
    }
}

pub fn load_widgets(sw: i32, sh: i32) -> WidgetsStore {
    let p = app_data_dir().join("widgets_v3.json");
    if let Ok(text) = std::fs::read_to_string(&p) {
        if let Ok(mut s) = serde_json::from_str::<WidgetsStore>(&text) {
            // Ensure all 4 built-in widget kinds exist even when upgrading older configs
            let def = WidgetsStore::default_for_screen(sw, sh);
            for dw in def.widgets {
                if s.get(dw.kind).is_none() {
                    s.widgets.push(dw);
                }
            }
            return s;
        }
    }
    WidgetsStore::default_for_screen(sw, sh)
}

pub fn save_widgets(store: &WidgetsStore) {
    let p = app_data_dir().join("widgets_v3.json");
    if let Ok(json) = serde_json::to_string_pretty(store) {
        atomic_write_json(&p, &json);
    }
}

#[cfg(test)]
mod tests {
    use super::{hash_lock_pin, hash_lock_pin_legacy, verify_lock_pin};

    #[test]
    fn pbkdf2_pin_hash_salted_and_verified() {
        let h1 = hash_lock_pin("429183");
        let h2 = hash_lock_pin("429183");
        assert!(h1.starts_with("pbkdf2$100000$"));
        assert_ne!(h1, h2, "each salt must be unique");
        assert!(verify_lock_pin("429183", &h1));
        assert!(!verify_lock_pin("000000", &h1));
        assert!(!verify_lock_pin("", &h1));
    }

    #[test]
    fn legacy_pin_hash_remains_compatible() {
        let leg = hash_lock_pin_legacy("1234");
        assert!(verify_lock_pin("1234", &leg));
        assert!(!verify_lock_pin("9999", &leg));
    }

    #[test]
    fn shell_settings_default_respects_modest_hardware_profile() {
        let s = super::ShellSettings::default();
        if s.performance_mode {
            assert_eq!(s.wallpaper_id, "preset:matte_grid");
            assert!(!s.bloom_media_visualizer);
            assert!(!s.bloom_edge_shine);
            assert!(!s.style_windows_apps);
        }
    }

    #[test]
    fn dock_pins_pin_unpin_dedup_reorder_and_cap() {
        let mut store = super::CustomItemsStore::default();
        assert!(store.pin_dock_app("Chrome".into(), "C:\\Chrome\\chrome.exe".into(), String::new()));
        // Dedup by target, stem, or name
        assert!(!store.pin_dock_app("Chrome Duplicate".into(), "c:\\chrome\\chrome.exe".into(), String::new()));
        assert!(!store.pin_dock_app("chrome".into(), "D:\\Other\\chrome.exe".into(), String::new()));

        assert!(store.pin_dock_app("Code".into(), "C:\\VSCode\\Code.exe".into(), String::new()));
        assert!(store.pin_dock_app("Discord".into(), "C:\\Discord\\Discord.exe".into(), String::new()));
        assert_eq!(store.pinned_dock_apps.len(), 3);

        // Move out of bounds at start/end returns false
        assert!(!store.move_dock_pin("C:\\Chrome\\chrome.exe", "Chrome", -1));
        assert!(!store.move_dock_pin("C:\\Discord\\Discord.exe", "Discord", 1));
        assert!(store.move_dock_pin("C:\\Discord\\Discord.exe", "Discord", -1));
        assert_eq!(store.pinned_dock_apps[1].name, "Discord");
        assert_eq!(store.pinned_dock_apps[2].name, "Code");

        assert!(store.unpin_dock_app("C:\\Discord\\Discord.exe", "Discord"));
        assert!(!store.is_pinned_in_dock("C:\\Discord\\Discord.exe", "Discord"));
        assert_eq!(store.pinned_dock_apps.len(), 2);

        // Fill up to MAX_DOCK_PINS (16) and verify cap
        for i in 0..20 {
            let ok = store.pin_dock_app(
                format!("CustomApp{i}"),
                format!("C:\\Apps\\app{i}.exe"),
                String::new(),
            );
            if store.pinned_dock_apps.len() <= super::CustomItemsStore::MAX_DOCK_PINS && ok {
                assert!(store.pinned_dock_apps.len() <= super::CustomItemsStore::MAX_DOCK_PINS);
            }
        }
        assert_eq!(store.pinned_dock_apps.len(), super::CustomItemsStore::MAX_DOCK_PINS);
    }

    #[test]
    fn dock_pins_seed_respects_empty_after_unpin_and_legacy_json() {
        let legacy_json = r#"{"dev_ai_items":[],"custom_games":[],"custom_wallpapers":[]}"#;
        let mut store: super::CustomItemsStore = serde_json::from_str(legacy_json).unwrap();
        assert!(!store.dock_pins_initialized);
        assert!(store.pinned_dock_apps.is_empty());

        let apps = vec![
            super::AppEntry {
                name: "Google Chrome".into(),
                target: "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe".into(),
                icon_path: "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe".into(),
                category: "App".into(),
                is_web: false,
                is_custom: false,
                custom_id: None,
            },
            super::AppEntry {
                name: "Notepad".into(),
                target: "C:\\Windows\\notepad.exe".into(),
                icon_path: "C:\\Windows\\notepad.exe".into(),
                category: "App".into(),
                is_web: false,
                is_custom: false,
                custom_id: None,
            },
        ];

        assert!(store.seed_default_dock_pins(&apps));
        assert!(store.dock_pins_initialized);
        assert_eq!(store.pinned_dock_apps.len(), 1);
        assert_eq!(store.pinned_dock_apps[0].name, "Google Chrome");

        // Unpin all and verify seed_default_dock_pins does NOT re-add
        assert!(store.unpin_dock_app(&apps[0].target, &apps[0].name));
        assert!(store.pinned_dock_apps.is_empty());
        assert!(!store.seed_default_dock_pins(&apps));
        assert!(store.pinned_dock_apps.is_empty());

        let roundtrip: super::CustomItemsStore =
            serde_json::from_str(&serde_json::to_string(&store).unwrap()).unwrap();
        assert!(roundtrip.dock_pins_initialized);
        assert!(roundtrip.pinned_dock_apps.is_empty());
    }

    #[test]
    fn launchpad_initial_bucket_normalizes_accents_and_symbols() {
        assert_eq!(super::launchpad_initial_bucket("Ábaco"), 'A');
        assert_eq!(super::launchpad_initial_bucket("Épico"), 'E');
        assert_eq!(super::launchpad_initial_bucket("Ñandú"), 'N');
        assert_eq!(super::launchpad_initial_bucket("  chrome"), 'C');
        assert_eq!(super::launchpad_initial_bucket("7-Zip"), '#');
        assert_eq!(super::launchpad_initial_bucket(""), '#');
        assert_eq!(super::launchpad_sort_key("Ñandú Ágil"), "nandu agil");
    }

    #[test]
    fn launchpad_category_classification_covers_all_buckets() {
        use super::{launchpad_app_matches_category as matches_cat, LaunchpadCategory as Cat};
        assert!(matches_cat(Cat::Aura, "AuraFiles", "AuraOS", false, false, false));
        assert!(matches_cat(Cat::Apps, "Google Chrome", "App", false, false, false));
        assert!(!matches_cat(Cat::Apps, "Steam", "App", false, false, false));
        assert!(matches_cat(Cat::Games, "Fortnite", "Game", false, true, false));
        assert!(matches_cat(Cat::Games, "Steam", "App", false, false, false));
        assert!(matches_cat(Cat::DevAi, "Visual Studio Code", "Dev", false, false, false));
        assert!(matches_cat(Cat::DevAi, "ChatGPT", "App", true, false, false));
        assert!(matches_cat(Cat::Media, "Spotify", "Media", false, false, false));
        assert!(matches_cat(Cat::System, "Calculadora", "Sistema", false, false, false));
        assert!(matches_cat(Cat::Pinned, "Discord", "App", false, false, true));
        assert!(!matches_cat(Cat::Pinned, "Discord", "App", false, false, false));
        assert!(matches_cat(Cat::All, "Cualquier App", "App", false, false, false));
    }
}
