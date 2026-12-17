//! AuraShell-Setup — 100% Pure Rust Hardware-Aware Installer, Updater & Uninstaller
//! Replaces `installer/Installer.cs` with zero .NET/C# or PowerShell dependencies in repo.
//!
//! CLI flags:
//!   --install                   Silent install with recommended hardware options
//!   --silent-update | --update  Silent update preserving existing settings
//!   --uninstall | --uninstall-silent
//!   --install-dir <path>        Override target install directory (default %LOCALAPPDATA%\AuraShell)
//!   --with-optimizer            Explicitly opt-in to download & run optional optimizer via WinHTTP
//!   --verify-self               Verify embedded trailer or adjacent app/ bundle
//!   --capture <out.png> [step]  Offscreen Direct2D PNG preview for Visual QA

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(dead_code)]

use aura_os::aura_window;
use aura_os::renderer::{DrawCtx, GpuEngine, Rect, TextStyle, WindowSurface};
use aura_os::theme;
use aura_os::win32_shell::{self, from_wide, to_wide};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::process::CommandExt;
use std::process::Stdio;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::{
    EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS,
};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS, WINHTTP_QUERY_LOCATION,
};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE,
    REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::Shell::{
    SHChangeNotify, ShellExecuteW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW, GetSystemMetrics,
    KillTimer, LoadCursorW, PostQuitMessage, RegisterClassW, SendMessageW, SetTimer, ShowWindow,
    SystemParametersInfoW, TranslateMessage, HTCAPTION, IDC_ARROW, MSG, SM_CMONITORS,
    SPIF_SENDCHANGE, SPI_SETWORKAREA, SW_MINIMIZE, SW_SHOW, SW_SHOWNORMAL, WM_CLOSE, WM_DESTROY,
    WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCLBUTTONDOWN, WM_SIZE,
    WM_TIMER, WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP,
};

const TARGET_VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/dandifeto1111-prog/AuraOS/releases/latest";
const OPT_ON_DEMAND_URL: &str =
    "https://raw.githubusercontent.com/OptiJuegos/host/refs/heads/main/APBOptimizer.ps1";
const UNINSTALL_REG_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\AuraOS";
const LEGACY_UNINSTALL_REG_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\AuraShell";
const PAYLOAD_MAGIC: &[u8; 8] = b"AURAPAYL";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const TIMER_POLL: usize = 41;

const CORE_STEMS: &[&str] = &["AuraShell", "AuraWallpaper", "AuraSettings"];
const ALL_SUITE_STEMS: &[&str] = &[
    "AuraShell",
    "AuraWallpaper",
    "AuraSettings",
    "AuraFiles",
    "AuraTasks",
    "AuraPDF",
    "AuraPhotos",
    "AuraPlayer",
    "AuraNotes",
    "AuraShot",
    "AuraLock",
    "AuraAPK",
    "AuraRestore",
    "AuraSpotify",
    "AuraMusic",
    "AuraTube",
];

// ==================== DATA MODELS ====================

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct VersionManifest {
    #[serde(rename = "Version")]
    version: String,
    #[serde(rename = "BuildNumber")]
    build_number: i64,
    #[serde(rename = "BuildTime")]
    build_time: String,
    #[serde(rename = "SourceDir")]
    source_dir: String,
    #[serde(rename = "Changelog")]
    changelog: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct InstallStateRecord {
    #[serde(rename = "ApbCompleted")]
    apb_completed: bool,
    #[serde(rename = "ApbCompletedAt")]
    apb_completed_at: String,
    #[serde(rename = "HardwareTier")]
    hardware_tier: String,
    #[serde(rename = "LastInstalledVersion")]
    last_installed_version: String,
    #[serde(rename = "InstalledModules")]
    installed_modules: Vec<String>,
    #[serde(rename = "InstallDir")]
    install_dir: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HardwareTier {
    UltraGamer,
    BalancedLaptop,
    UltraLight,
}

impl HardwareTier {
    fn as_str(self) -> &'static str {
        match self {
            HardwareTier::UltraGamer => "UltraGamer",
            HardwareTier::BalancedLaptop => "BalancedLaptop",
            HardwareTier::UltraLight => "UltraLight",
        }
    }

    fn label(self) -> &'static str {
        match self {
            HardwareTier::UltraGamer => "Ultra / Gamer",
            HardwareTier::BalancedLaptop => "Equilibrado / Laptop",
            HardwareTier::UltraLight => "Ultra-Ligero",
        }
    }
}

#[derive(Debug, Clone)]
struct HardwareProfile {
    cpu_name: String,
    logical_cores: usize,
    cpu_mhz: u32,
    total_ram_gb: f64,
    available_ram_gb: f64,
    gpu_name: String,
    gpu_vram_gb: f64,
    has_dedicated_gpu: bool,
    is_laptop: bool,
    battery_pct: u8,
    screen_w: i32,
    screen_h: i32,
    refresh_hz: i32,
    monitor_count: i32,
    free_disk_gb: f64,
    windows_label: String,
    external_wallpaper_active: bool,
    recommended_tier: HardwareTier,
    recommendation_summary: String,
}

#[derive(Debug, Clone)]
struct InstallOptions {
    install_dir: PathBuf,
    selected_tier: HardwareTier,
    run_optimizer_opt_in: bool,
    create_desktop_shortcuts: bool,
    create_start_menu: bool,
    register_file_associations: bool,
    start_with_windows: bool,
    hide_taskbar_on_start: bool,
    apply_windows_dark_polish: bool,
    wallpaper_auto_pause: bool,
    dock_position: String,
    bar_style: String,
    widgets_preset: u8, // 0 = All, 1 = Clock only, 2 = Off
    launch_after: bool,
    preserve_existing_settings: bool,
    apply_hardware_profile_to_settings: bool,
    selected_modules: HashSet<String>,
    explicit_source_dir: Option<PathBuf>,
    is_update_mode: bool,
}

// ==================== PURE-RUST CRC32 + RFC 1951 DEFLATE/ZIP READER ====================

const fn build_crc32_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if (c & 1) != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC32_TABLE: [u32; 256] = build_crc32_table();

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = CRC32_TABLE[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit_buf: u32,
    bit_cnt: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            bit_buf: 0,
            bit_cnt: 0,
        }
    }

    fn ensure(&mut self, n: u8) -> Result<(), String> {
        while self.bit_cnt < n {
            if self.pos >= self.data.len() {
                return Err("Unexpected EOF in deflate stream".into());
            }
            self.bit_buf |= (self.data[self.pos] as u32) << self.bit_cnt;
            self.pos += 1;
            self.bit_cnt += 8;
        }
        Ok(())
    }

    fn read_bits(&mut self, n: u8) -> Result<u32, String> {
        if n == 0 {
            return Ok(0);
        }
        self.ensure(n)?;
        let val = self.bit_buf & ((1u32 << n) - 1);
        self.bit_buf >>= n;
        self.bit_cnt -= n;
        Ok(val)
    }

    fn align_byte(&mut self) {
        let drop = self.bit_cnt & 7;
        self.bit_buf >>= drop;
        self.bit_cnt -= drop;
    }

    fn read_u16_aligned(&mut self) -> Result<u16, String> {
        self.align_byte();
        let lo = self.read_bits(8)? as u16;
        let hi = self.read_bits(8)? as u16;
        Ok(lo | (hi << 8))
    }
}

struct HuffmanTree {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffmanTree {
    fn from_lengths(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l as usize >= counts.len() {
                return Err("Invalid Huffman code length".into());
            }
            if l > 0 {
                counts[l as usize] += 1;
            }
        }
        let mut offsets = [0u16; 16];
        let mut total = 0u16;
        for bits in 1..16 {
            offsets[bits] = total;
            total = total.saturating_add(counts[bits]);
        }
        let mut symbols = vec![0u16; total as usize];
        for (sym, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let idx = offsets[len as usize] as usize;
                offsets[len as usize] += 1;
                symbols[idx] = sym as u16;
            }
        }
        Ok(Self { counts, symbols })
    }

    fn decode(&self, br: &mut BitReader<'_>) -> Result<u16, String> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..16 {
            code |= br.read_bits(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("Invalid Huffman symbol".into())
    }
}

fn fixed_trees() -> (HuffmanTree, HuffmanTree) {
    let mut lit_lens = vec![0u8; 288];
    for l in &mut lit_lens[0..=143] {
        *l = 8;
    }
    for l in &mut lit_lens[144..=255] {
        *l = 9;
    }
    for l in &mut lit_lens[256..=279] {
        *l = 7;
    }
    for l in &mut lit_lens[280..=287] {
        *l = 8;
    }
    let dist_lens = vec![5u8; 32];
    (
        HuffmanTree::from_lengths(&lit_lens).unwrap(),
        HuffmanTree::from_lengths(&dist_lens).unwrap(),
    )
}

fn inflate_deflate(src: &[u8], expected_len: usize) -> Result<Vec<u8>, String> {
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];

    let mut out = Vec::with_capacity(expected_len);
    let mut br = BitReader::new(src);
    let (fixed_lit, fixed_dist) = fixed_trees();

    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;
        if btype == 0 {
            let len = br.read_u16_aligned()? as usize;
            let nlen = br.read_u16_aligned()?;
            if len as u16 != !nlen {
                return Err("Corrupt stored deflate block".into());
            }
            if br.pos + len > br.data.len() {
                return Err("Truncated stored deflate block".into());
            }
            out.extend_from_slice(&br.data[br.pos..br.pos + len]);
            br.pos += len;
        } else if btype == 1 || btype == 2 {
            let dyn_trees;
            let (lit_tree, dist_tree) = if btype == 1 {
                (&fixed_lit, &fixed_dist)
            } else {
                let hlit = br.read_bits(5)? as usize + 257;
                let hdist = br.read_bits(5)? as usize + 1;
                let hclen = br.read_bits(4)? as usize + 4;
                let mut cl_lens = [0u8; 19];
                for i in 0..hclen {
                    cl_lens[CL_ORDER[i]] = br.read_bits(3)? as u8;
                }
                let cl_tree = HuffmanTree::from_lengths(&cl_lens)?;
                let mut all_lens = Vec::with_capacity(hlit + hdist);
                while all_lens.len() < hlit + hdist {
                    let sym = cl_tree.decode(&mut br)?;
                    match sym {
                        0..=15 => all_lens.push(sym as u8),
                        16 => {
                            let prev = *all_lens.last().ok_or("Invalid repeat code 16")?;
                            let rep = br.read_bits(2)? as usize + 3;
                            all_lens.resize(all_lens.len() + rep, prev);
                        }
                        17 => {
                            let rep = br.read_bits(3)? as usize + 3;
                            all_lens.resize(all_lens.len() + rep, 0);
                        }
                        18 => {
                            let rep = br.read_bits(7)? as usize + 11;
                            all_lens.resize(all_lens.len() + rep, 0);
                        }
                        _ => return Err("Invalid code length symbol".into()),
                    }
                }
                if all_lens.len() != hlit + hdist {
                    return Err("Dynamic Huffman length mismatch".into());
                }
                dyn_trees = (
                    HuffmanTree::from_lengths(&all_lens[..hlit])?,
                    HuffmanTree::from_lengths(&all_lens[hlit..])?,
                );
                (&dyn_trees.0, &dyn_trees.1)
            };

            loop {
                let sym = lit_tree.decode(&mut br)?;
                if sym < 256 {
                    out.push(sym as u8);
                } else if sym == 256 {
                    break;
                } else {
                    let l_idx = (sym - 257) as usize;
                    if l_idx >= LEN_BASE.len() {
                        return Err("Invalid deflate length code".into());
                    }
                    let length =
                        LEN_BASE[l_idx] as usize + br.read_bits(LEN_EXTRA[l_idx])? as usize;
                    let d_sym = dist_tree.decode(&mut br)? as usize;
                    if d_sym >= DIST_BASE.len() {
                        return Err("Invalid deflate distance code".into());
                    }
                    let dist =
                        DIST_BASE[d_sym] as usize + br.read_bits(DIST_EXTRA[d_sym])? as usize;
                    if dist == 0 || dist > out.len() {
                        return Err("Invalid deflate back-reference".into());
                    }
                    for _ in 0..length {
                        let b = out[out.len() - dist];
                        out.push(b);
                    }
                }
            }
        } else {
            return Err("Reserved deflate block type".into());
        }
        if bfinal != 0 {
            break;
        }
    }
    Ok(out)
}

fn read_u16_le(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn read_u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

struct ZipEntry {
    name: String,
    method: u16,
    crc32: u32,
    comp_size: usize,
    uncomp_size: usize,
    local_hdr_off: usize,
}

fn parse_zip_entries(zip_bytes: &[u8]) -> Result<Vec<ZipEntry>, String> {
    if zip_bytes.len() < 22 {
        return Err("ZIP too small".into());
    }
    let min_eocd = zip_bytes.len().saturating_sub(65_557);
    let mut eocd_pos = None;
    let mut i = zip_bytes.len() - 22;
    loop {
        if read_u32_le(zip_bytes, i) == 0x0605_4B50 {
            eocd_pos = Some(i);
            break;
        }
        if i <= min_eocd {
            break;
        }
        i -= 1;
    }
    let eocd = eocd_pos.ok_or("Missing ZIP EOCD")?;
    let total_entries = read_u16_le(zip_bytes, eocd + 10) as usize;
    let cd_size = read_u32_le(zip_bytes, eocd + 12) as usize;
    let cd_off = read_u32_le(zip_bytes, eocd + 16) as usize;
    if cd_off + cd_size > zip_bytes.len() {
        return Err("ZIP central directory out of bounds".into());
    }

    let mut entries = Vec::with_capacity(total_entries);
    let mut p = cd_off;
    for _ in 0..total_entries {
        if p + 46 > zip_bytes.len() || read_u32_le(zip_bytes, p) != 0x0201_4B50 {
            return Err("Invalid ZIP central directory entry".into());
        }
        let method = read_u16_le(zip_bytes, p + 10);
        let entry_crc = read_u32_le(zip_bytes, p + 16);
        let comp_size = read_u32_le(zip_bytes, p + 20) as usize;
        let uncomp_size = read_u32_le(zip_bytes, p + 24) as usize;
        let fname_len = read_u16_le(zip_bytes, p + 28) as usize;
        let extra_len = read_u16_le(zip_bytes, p + 30) as usize;
        let comment_len = read_u16_le(zip_bytes, p + 32) as usize;
        let local_hdr_off = read_u32_le(zip_bytes, p + 42) as usize;
        let name_end = p + 46 + fname_len;
        if name_end + extra_len + comment_len > zip_bytes.len() {
            return Err("Truncated ZIP entry metadata".into());
        }
        let name = String::from_utf8_lossy(&zip_bytes[p + 46..name_end]).to_string();
        entries.push(ZipEntry {
            name,
            method,
            crc32: entry_crc,
            comp_size,
            uncomp_size,
            local_hdr_off,
        });
        p = name_end + extra_len + comment_len;
    }
    Ok(entries)
}

fn extract_zip_entry_bytes(zip_bytes: &[u8], entry: &ZipEntry) -> Result<Vec<u8>, String> {
    let lh = entry.local_hdr_off;
    if lh + 30 > zip_bytes.len() || read_u32_le(zip_bytes, lh) != 0x0403_4B50 {
        return Err("Invalid ZIP local file header".into());
    }
    let fname_len = read_u16_le(zip_bytes, lh + 26) as usize;
    let extra_len = read_u16_le(zip_bytes, lh + 28) as usize;
    let data_start = lh + 30 + fname_len + extra_len;
    let data_end = data_start + entry.comp_size;
    if data_end > zip_bytes.len() {
        return Err(format!("ZIP entry {} data out of bounds", entry.name));
    }
    let comp_slice = &zip_bytes[data_start..data_end];
    let raw = match entry.method {
        0 => comp_slice.to_vec(),
        8 => inflate_deflate(comp_slice, entry.uncomp_size)?,
        m => return Err(format!("Unsupported ZIP compression method {}", m)),
    };
    if crc32(&raw) != entry.crc32 {
        return Err(format!("CRC32 mismatch extracting {}", entry.name));
    }
    Ok(raw)
}

fn extract_zip_bytes_to_dir(
    zip_bytes: &[u8],
    dest_dir: &Path,
    strip_single_root: bool,
) -> Result<usize, String> {
    let entries = parse_zip_entries(zip_bytes)?;
    fs::create_dir_all(dest_dir).map_err(|e| format!("create_dir_all: {}", e))?;

    let mut common_prefix: Option<String> = None;
    if strip_single_root {
        for e in &entries {
            let norm = e.name.replace('/', "\\").trim_start_matches('\\').to_string();
            if let Some(idx) = norm.find('\\') {
                let first = &norm[..=idx];
                match &common_prefix {
                    None => common_prefix = Some(first.to_string()),
                    Some(prev) if !prev.eq_ignore_ascii_case(first) => {
                        common_prefix = Some(String::new());
                        break;
                    }
                    _ => {}
                }
            } else {
                common_prefix = Some(String::new());
                break;
            }
        }
        if common_prefix.as_deref() == Some("") {
            common_prefix = None;
        }
    }

    let mut extracted_files = 0usize;
    for entry in &entries {
        let mut rel = entry
            .name
            .replace('/', "\\")
            .trim_start_matches('\\')
            .to_string();
        if let Some(ref pref) = common_prefix {
            if rel.len() >= pref.len() && rel[..pref.len()].eq_ignore_ascii_case(pref) {
                rel = rel[pref.len()..].to_string();
            }
        }
        if rel.is_empty() || rel.contains("..") || rel.contains(':') {
            continue;
        }
        let out_path = dest_dir.join(&rel);
        if entry.name.ends_with('/') || entry.name.ends_with('\\') {
            let _ = fs::create_dir_all(&out_path);
            continue;
        }
        if let Some(parent) = out_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let raw = extract_zip_entry_bytes(zip_bytes, entry)?;
        if out_path.exists() {
            let _ = fs::remove_file(&out_path);
        }
        fs::write(&out_path, &raw)
            .map_err(|e| format!("write {}: {}", out_path.display(), e))?;
        extracted_files += 1;
    }
    Ok(extracted_files)
}

fn read_embedded_payload_zip() -> Option<Vec<u8>> {
    let exe = std::env::current_exe().ok()?;
    let mut f = File::open(exe).ok()?;
    let total_len = f.metadata().ok()?.len();
    if total_len < 16 {
        return None;
    }
    f.seek(SeekFrom::End(-16)).ok()?;
    let mut tail = [0u8; 16];
    f.read_exact(&mut tail).ok()?;
    if &tail[8..16] != PAYLOAD_MAGIC {
        return None;
    }
    let zip_len = u64::from_le_bytes(tail[0..8].try_into().ok()?);
    if zip_len < 64 || zip_len > total_len - 16 {
        return None;
    }
    f.seek(SeekFrom::End(-(16 + zip_len as i64))).ok()?;
    let mut buf = vec![0u8; zip_len as usize];
    f.read_exact(&mut buf).ok()?;
    Some(buf)
}

// ==================== WINHTTP DOWNLOADS ====================

fn split_https_url(url: &str) -> Option<(String, u16, String, bool)> {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return None;
    };
    let (host_port, path) = rest
        .split_once('/')
        .map(|(h, p)| (h, format!("/{}", p)))
        .unwrap_or((rest, "/".to_string()));
    let (host, port) = if let Some((h, p_str)) = host_port.rsplit_once(':') {
        (
            h.to_string(),
            p_str.parse::<u16>().unwrap_or(if secure { 443 } else { 80 }),
        )
    } else {
        (host_port.to_string(), if secure { 443 } else { 80 })
    };
    Some((host, port, path, secure))
}

fn winhttp_get_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut current_url = url.to_string();
    for _hop in 0..6 {
        let (host, port, path, secure) =
            split_https_url(&current_url).ok_or_else(|| format!("Invalid URL: {}", current_url))?;
        let w_agent = to_wide(&format!("AuraOS-Installer/{}", TARGET_VERSION));
        let w_host = to_wide(&host);
        let w_path = to_wide(&path);
        let w_get = to_wide("GET");

        unsafe {
            let h_sess = WinHttpOpen(
                PCWSTR(w_agent.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
            if h_sess.is_null() {
                return Err("WinHttpOpen failed".into());
            }
            let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
            let _ = WinHttpSetOption(
                Some(h_sess),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&policy.to_ne_bytes()),
            );

            let h_conn = WinHttpConnect(h_sess, PCWSTR(w_host.as_ptr()), port, 0);
            if h_conn.is_null() {
                let _ = WinHttpCloseHandle(h_sess);
                return Err("WinHttpConnect failed".into());
            }
            let flags = if secure {
                WINHTTP_FLAG_SECURE
            } else {
                WINHTTP_OPEN_REQUEST_FLAGS(0)
            };
            let h_req = WinHttpOpenRequest(
                h_conn,
                PCWSTR(w_get.as_ptr()),
                PCWSTR(w_path.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null_mut(),
                flags,
            );
            if h_req.is_null() {
                let _ = WinHttpCloseHandle(h_conn);
                let _ = WinHttpCloseHandle(h_sess);
                return Err("WinHttpOpenRequest failed".into());
            }

            let ok = WinHttpSendRequest(h_req, None, None, 0, 0, 0).is_ok()
                && WinHttpReceiveResponse(h_req, std::ptr::null_mut()).is_ok();
            if !ok {
                let _ = WinHttpCloseHandle(h_req);
                let _ = WinHttpCloseHandle(h_conn);
                let _ = WinHttpCloseHandle(h_sess);
                return Err(format!("HTTPS request failed for {}", host));
            }

            // Check for manual Location redirect if WinHTTP didn't follow cross-host HTTPS->HTTPS
            let mut loc_buf = [0u16; 1024];
            let mut loc_len = (loc_buf.len() * 2) as u32;
            if WinHttpQueryHeaders(
                h_req,
                WINHTTP_QUERY_LOCATION,
                PCWSTR::null(),
                Some(loc_buf.as_mut_ptr() as *mut _),
                &mut loc_len,
                std::ptr::null_mut(),
            )
            .is_ok()
            {
                let loc = from_wide(&loc_buf);
                if !loc.is_empty() && (loc.starts_with("https://") || loc.starts_with("http://")) {
                    let _ = WinHttpCloseHandle(h_req);
                    let _ = WinHttpCloseHandle(h_conn);
                    let _ = WinHttpCloseHandle(h_sess);
                    current_url = loc;
                    continue;
                }
            }

            let mut body = Vec::new();
            loop {
                let mut avail = 0u32;
                if WinHttpQueryDataAvailable(h_req, &mut avail).is_err() || avail == 0 {
                    break;
                }
                let chunk_len = avail.min(65536) as usize;
                let mut chunk = vec![0u8; chunk_len];
                let mut read = 0u32;
                if WinHttpReadData(h_req, chunk.as_mut_ptr() as *mut _, chunk_len as u32, &mut read)
                    .is_err()
                    || read == 0
                {
                    break;
                }
                body.extend_from_slice(&chunk[..read as usize]);
                if body.len() > max_bytes {
                    let _ = WinHttpCloseHandle(h_req);
                    let _ = WinHttpCloseHandle(h_conn);
                    let _ = WinHttpCloseHandle(h_sess);
                    return Err("Download exceeded size limit".into());
                }
            }

            let _ = WinHttpCloseHandle(h_req);
            let _ = WinHttpCloseHandle(h_conn);
            let _ = WinHttpCloseHandle(h_sess);
            return Ok(body);
        }
    }
    Err("Too many HTTP redirects".into())
}

// ==================== HARDWARE DETECTION ====================

fn read_reg_sz(root: HKEY, subkey: &str, value_name: Option<&str>) -> Option<String> {
    unsafe {
        let mut hk = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(to_wide(subkey).as_ptr()), 0, KEY_READ, &mut hk).is_err() {
            return None;
        }
        let mut vtype = REG_VALUE_TYPE::default();
        let mut buf = [0u16; 512];
        let mut sz = (buf.len() * 2) as u32;
        let wval = value_name.map(to_wide);
        let pval = wval
            .as_ref()
            .map(|v| PCWSTR(v.as_ptr()))
            .unwrap_or(PCWSTR::null());
        let ok = RegQueryValueExW(
            hk,
            pval,
            None,
            Some(&mut vtype),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut sz),
        )
        .is_ok();
        let _ = RegCloseKey(hk);
        if ok && vtype == REG_SZ {
            Some(from_wide(&buf))
        } else {
            None
        }
    }
}

fn read_reg_dword(root: HKEY, subkey: &str, value_name: &str) -> Option<u32> {
    unsafe {
        let mut hk = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(to_wide(subkey).as_ptr()), 0, KEY_READ, &mut hk).is_err() {
            return None;
        }
        let mut vtype = REG_VALUE_TYPE::default();
        let mut val = 0u32;
        let mut sz = std::mem::size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            hk,
            PCWSTR(to_wide(value_name).as_ptr()),
            None,
            Some(&mut vtype),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut sz),
        )
        .is_ok();
        let _ = RegCloseKey(hk);
        if ok && vtype == REG_DWORD {
            Some(val)
        } else {
            None
        }
    }
}

fn scan_gpu_dxgi() -> Option<(String, f64, bool)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut best: Option<(String, f64, bool)> = None;
        for idx in 0..8 {
            let Ok(adapter) = factory.EnumAdapters1(idx) else {
                break;
            };
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            let name = from_wide(&desc.Description).trim().to_string();
            let low = name.to_lowercase();
            if name.is_empty()
                || low.contains("microsoft basic render")
                || low.contains("virtual")
                || low.contains("parsec")
            {
                continue;
            }
            let vram_gb =
                ((desc.DedicatedVideoMemory as f64 / 1_073_741_824.0) * 10.0).round() / 10.0;
            let dedicated = low.contains("nvidia")
                || low.contains("geforce")
                || low.contains("rtx")
                || low.contains("gtx")
                || low.contains("quadro")
                || low.contains("radeon rx")
                || low.contains("intel arc")
                || vram_gb >= 3.5;

            let replace = match &best {
                None => true,
                Some((_, bv, bd)) => (dedicated && !*bd) || (dedicated == *bd && vram_gb > *bv),
            };
            if replace {
                best = Some((name, vram_gb, dedicated));
            }
        }
        best
    }
}

fn find_pids_by_name(exe_name: &str) -> Vec<u32> {
    let mut pids = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return pids;
        };
        let mut pe = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut pe).is_ok() {
            loop {
                if from_wide(&pe.szExeFile).eq_ignore_ascii_case(exe_name) {
                    pids.push(pe.th32ProcessID);
                }
                if Process32NextW(snap, &mut pe).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    pids
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn scan_hardware(install_dir: &Path) -> HardwareProfile {
    let logical_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let cpu_name = read_reg_sz(
        HKEY_LOCAL_MACHINE,
        r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
        Some("ProcessorNameString"),
    )
    .map(|s| collapse_spaces(&s))
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| "Procesador x64".into());
    let cpu_mhz = read_reg_dword(
        HKEY_LOCAL_MACHINE,
        r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
        "~MHz",
    )
    .unwrap_or(0);

    let (mut total_ram_gb, mut available_ram_gb) = (8.0, 4.0);
    unsafe {
        let mut ms = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut ms).is_ok() {
            total_ram_gb = ((ms.ullTotalPhys as f64 / 1_073_741_824.0) * 10.0).round() / 10.0;
            available_ram_gb = ((ms.ullAvailPhys as f64 / 1_073_741_824.0) * 10.0).round() / 10.0;
        }
    }

    let (gpu_name, gpu_vram_gb, has_dedicated_gpu) =
        scan_gpu_dxgi().unwrap_or_else(|| ("GPU DirectX 11".into(), 0.0, false));

    let (mut is_laptop, mut battery_pct) = (false, 100u8);
    unsafe {
        let mut sps = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut sps).is_ok() {
            is_laptop = sps.BatteryFlag != 128 && sps.BatteryFlag != 255;
            if is_laptop && sps.BatteryLifePercent <= 100 {
                battery_pct = sps.BatteryLifePercent;
            }
        }
    }

    let (mut screen_w, mut screen_h, mut refresh_hz) = (1920, 1080, 60);
    let monitor_count: i32;
    unsafe {
        monitor_count = GetSystemMetrics(SM_CMONITORS).max(1);
        let mut dm = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() {
            if dm.dmPelsWidth > 0 {
                screen_w = dm.dmPelsWidth as i32;
            }
            if dm.dmPelsHeight > 0 {
                screen_h = dm.dmPelsHeight as i32;
            }
            if dm.dmDisplayFrequency >= 24 {
                refresh_hz = dm.dmDisplayFrequency as i32;
            }
        }
    }

    let mut free_disk_gb = 50.0;
    let disk_probe = install_dir
        .ancestors()
        .find(|p| p.exists())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from(r"C:\"));
    unsafe {
        let mut free_avail = 0u64;
        let w_root = to_wide(&disk_probe.to_string_lossy());
        if GetDiskFreeSpaceExW(PCWSTR(w_root.as_ptr()), Some(&mut free_avail), None, None).is_ok()
        {
            free_disk_gb = ((free_avail as f64 / 1_073_741_824.0) * 10.0).round() / 10.0;
        }
    }

    let build_str = read_reg_sz(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        Some("CurrentBuildNumber"),
    )
    .unwrap_or_default();
    let disp_ver = read_reg_sz(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        Some("DisplayVersion"),
    )
    .unwrap_or_default();
    let bnum = build_str.trim().parse::<u32>().unwrap_or(0);
    let win_name = if bnum >= 22000 {
        "Windows 11"
    } else {
        "Windows 10"
    };
    let windows_label = if disp_ver.trim().is_empty() {
        format!("{} (Build {})", win_name, build_str)
    } else {
        format!("{} {} (Build {})", win_name, disp_ver, build_str)
    };

    let external_wallpaper_active = !find_pids_by_name("wallpaper64.exe").is_empty()
        || !find_pids_by_name("wallpaper32.exe").is_empty();

    let (recommended_tier, recommendation_summary) = if total_ram_gb <= 8.5 || logical_cores <= 4 {
        (
            HardwareTier::UltraLight,
            format!(
                "Equipo ligero ({:.1} GB RAM · {} hilos). Activaremos Modo Ultra-Ligero (<35 MB RAM, fondo estático 0% GPU).",
                total_ram_gb, logical_cores
            ),
        )
    } else if is_laptop {
        (
            HardwareTier::BalancedLaptop,
            format!(
                "Laptop detectada ({:.1} GB RAM · {} Hz). Activaremos batería, brillo, auto-pausa de fondos y motor aislado AuraWallpaper.",
                total_ram_gb, refresh_hz
            ),
        )
    } else if total_ram_gb >= 15.0 && logical_cores >= 8 && has_dedicated_gpu {
        (
            HardwareTier::UltraGamer,
            format!(
                "PC de Alto Rendimiento ({:.1} GB RAM · {} · {} Hz). Recomendamos fondos 60 FPS HD, Genie 120Hz y Game Boost.",
                total_ram_gb, gpu_name, refresh_hz
            ),
        )
    } else {
        (
            HardwareTier::BalancedLaptop,
            format!(
                "Equipo Equilibrado ({:.1} GB RAM · {} hilos). Configuraremos fluidez completa, auto-pausa de fondos y mínimo consumo.",
                total_ram_gb, logical_cores
            ),
        )
    };

    HardwareProfile {
        cpu_name,
        logical_cores,
        cpu_mhz,
        total_ram_gb,
        available_ram_gb,
        gpu_name,
        gpu_vram_gb,
        has_dedicated_gpu,
        is_laptop,
        battery_pct,
        screen_w,
        screen_h,
        refresh_hz,
        monitor_count,
        free_disk_gb,
        windows_label,
        external_wallpaper_active,
        recommended_tier,
        recommendation_summary,
    }
}

// ==================== INSTALL / UPDATE / UNINSTALL ENGINE ====================

fn default_install_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("AuraShell")
}

fn normalize_path_key(p: &Path) -> String {
    fs::canonicalize(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .trim_end_matches(&['\\', '/'][..])
        .to_ascii_lowercase()
}

fn same_path(a: &Path, b: &Path) -> bool {
    normalize_path_key(a) == normalize_path_key(b)
}

fn read_manifest(dir: &Path) -> Option<VersionManifest> {
    let raw = fs::read_to_string(dir.join("version.json")).ok()?;
    serde_json::from_str::<VersionManifest>(raw.trim_start_matches('\u{FEFF}')).ok()
}

fn load_install_state(install_dir: &Path) -> InstallStateRecord {
    let p = install_dir.join("install_state.json");
    if let Ok(raw) = fs::read_to_string(p) {
        if let Ok(rec) = serde_json::from_str::<InstallStateRecord>(raw.trim_start_matches('\u{FEFF}'))
        {
            return rec;
        }
    }
    InstallStateRecord::default()
}

fn save_install_state(install_dir: &Path, rec: &InstallStateRecord) {
    let _ = fs::create_dir_all(install_dir);
    if let Ok(json) = serde_json::to_string_pretty(rec) {
        let _ = fs::write(install_dir.join("install_state.json"), json);
    }
}

fn apply_tier_to_options(opts: &mut InstallOptions, tier: HardwareTier) {
    opts.selected_tier = tier;
    match tier {
        HardwareTier::UltraLight => {
            opts.widgets_preset = 1;
            opts.wallpaper_auto_pause = true;
            opts.bar_style = "Rect".into();
        }
        HardwareTier::BalancedLaptop | HardwareTier::UltraGamer => {
            opts.widgets_preset = 0;
            opts.wallpaper_auto_pause = true;
            opts.bar_style = "Hug".into();
        }
    }
}

fn build_recommended_options(
    hw: &HardwareProfile,
    install_dir: &Path,
    already_installed: bool,
) -> InstallOptions {
    let state = load_install_state(install_dir);
    let same_version = !state.last_installed_version.is_empty()
        && state.last_installed_version == TARGET_VERSION;
    let mut selected_modules: HashSet<String> =
        if already_installed && same_version && !state.installed_modules.is_empty() {
            let mut s: HashSet<String> = state.installed_modules.into_iter().collect();
            for c in CORE_STEMS {
                s.insert((*c).to_string());
            }
            s.insert("AuraRestore".to_string());
            s
        } else {
            ALL_SUITE_STEMS.iter().map(|s| (*s).to_string()).collect()
        };
    selected_modules.insert("AuraRestore".to_string());

    let mut hide_taskbar = true;
    let mut start_with_windows = true;
    let mut dock_position = "Left".to_string();
    let mut bar_style = "Hug".to_string();
    if already_installed {
        if let Ok(raw) = fs::read_to_string(install_dir.join("settings_v3.json")) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw.trim_start_matches('\u{FEFF}')) {
                if let Some(b) = v.get("hide_windows_taskbar").and_then(|x| x.as_bool()) {
                    hide_taskbar = b;
                }
                if let Some(b) = v.get("start_with_windows").and_then(|x| x.as_bool()) {
                    start_with_windows = b;
                }
                if let Some(s) = v.get("dock_position").and_then(|x| x.as_str()) {
                    dock_position = s.to_string();
                }
                if let Some(s) = v.get("bar_style").and_then(|x| x.as_str()) {
                    bar_style = s.to_string();
                }
            }
        }
    }

    let mut opts = InstallOptions {
        install_dir: install_dir.to_path_buf(),
        selected_tier: hw.recommended_tier,
        // NEVER auto-enable optional remote optimizer script unless explicitly opted-in!
        run_optimizer_opt_in: false,
        create_desktop_shortcuts: true,
        create_start_menu: true,
        register_file_associations: true,
        start_with_windows,
        hide_taskbar_on_start: hide_taskbar,
        apply_windows_dark_polish: true,
        wallpaper_auto_pause: true,
        dock_position,
        bar_style,
        widgets_preset: 0,
        launch_after: true,
        preserve_existing_settings: already_installed,
        apply_hardware_profile_to_settings: !already_installed,
        selected_modules,
        explicit_source_dir: None,
        is_update_mode: false,
    };
    if !already_installed {
        apply_tier_to_options(&mut opts, hw.recommended_tier);
    }
    opts
}

fn resolve_adjacent_source_dir(install_dir: &Path) -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|x| x.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));

    let app_sub = exe_dir.join("app");
    if !same_path(&app_sub, install_dir) && app_sub.join("AuraShell.exe").exists() {
        return Some(app_sub);
    }
    if !same_path(&exe_dir, install_dir) && exe_dir.join("AuraShell.exe").exists() {
        return Some(exe_dir);
    }
    None
}

fn resolve_manifest_source_dir(install_dir: &Path) -> Option<PathBuf> {
    if let Some(meta) = read_manifest(install_dir) {
        if !meta.source_dir.trim().is_empty() {
            let sd = PathBuf::from(&meta.source_dir);
            for cand in [sd.clone(), sd.join("app")] {
                if !same_path(&cand, install_dir) && cand.join("AuraShell.exe").exists() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn resolve_local_source_dir(install_dir: &Path) -> Option<PathBuf> {
    resolve_adjacent_source_dir(install_dir).or_else(|| resolve_manifest_source_dir(install_dir))
}

fn running_inside_dir(dir: &Path) -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| same_path(d, dir)))
        .unwrap_or(false)
}

fn should_skip_embedded_payload_for_self_update(is_update_mode: bool, running_in_install_dir: bool) -> bool {
    is_update_mode && running_in_install_dir
}

fn resolve_explicit_source_dir(explicit: Option<&Path>, install_dir: &Path) -> Option<PathBuf> {
    let dir = explicit?;
    for cand in [dir.to_path_buf(), dir.join("app")] {
        if !same_path(&cand, install_dir) && cand.join("AuraShell.exe").exists() {
            return Some(cand);
        }
    }
    None
}

fn extract_embedded_payload_to_temp<F: FnMut(i32, &str)>(report: &mut F) -> Result<Option<PathBuf>, String> {
    if let Some(zip_bytes) = read_embedded_payload_zip() {
        report(10, "Extrayendo paquete integrado AuraOS...");
        let emb_dir = std::env::temp_dir().join("AuraOS-Embedded-Payload");
        let _ = fs::remove_dir_all(&emb_dir);
        extract_zip_bytes_to_dir(&zip_bytes, &emb_dir, false)?;
        if emb_dir.join("AuraShell.exe").exists() {
            return Ok(Some(emb_dir));
        }
        if emb_dir.join("app").join("AuraShell.exe").exists() {
            return Ok(Some(emb_dir.join("app")));
        }
    }
    Ok(None)
}

fn ensure_payload_ready<F: FnMut(i32, &str)>(
    opts: &InstallOptions,
    mut report: F,
) -> Result<PathBuf, String> {
    let install_dir = &opts.install_dir;
    if let Some(explicit) = resolve_explicit_source_dir(opts.explicit_source_dir.as_deref(), install_dir) {
        return Ok(explicit);
    }

    if let Some(local) = resolve_adjacent_source_dir(install_dir) {
        return Ok(local);
    }

    let running_in_install_dir = running_inside_dir(install_dir);
    let checked_manifest_first = opts.is_update_mode || running_in_install_dir;
    if checked_manifest_first {
        if let Some(local) = resolve_manifest_source_dir(install_dir) {
            return Ok(local);
        }
    }

    if !should_skip_embedded_payload_for_self_update(opts.is_update_mode, running_in_install_dir) {
        if let Some(emb) = extract_embedded_payload_to_temp(&mut report)? {
            return Ok(emb);
        }
    }

    if !checked_manifest_first {
        if let Some(local) = resolve_manifest_source_dir(install_dir) {
            return Ok(local);
        }
    }

    report(8, "Consultando última versión de AuraOS en GitHub...");
    let json_bytes = match winhttp_get_bytes(LATEST_RELEASE_API_URL, 2 * 1024 * 1024) {
        Ok(b) => b,
        Err(e) => {
            if let Ok(Some(emb)) = extract_embedded_payload_to_temp(&mut report) {
                return Ok(emb);
            }
            return Err(e);
        }
    };
    let val: serde_json::Value =
        serde_json::from_slice(&json_bytes).map_err(|e| format!("JSON release invalid: {}", e))?;
    let mut zip_url = String::new();
    if let Some(assets) = val.get("assets").and_then(|a| a.as_array()) {
        for asset in assets {
            let name = asset.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let url = asset
                .get("browser_download_url")
                .and_then(|u| u.as_str())
                .unwrap_or("");
            if name.to_ascii_lowercase().ends_with(".zip") && !url.is_empty() {
                zip_url = url.to_string();
                break;
            }
        }
    }
    if zip_url.is_empty() {
        if let Ok(Some(emb)) = extract_embedded_payload_to_temp(&mut report) {
            return Ok(emb);
        }
        return Err("No se encontró archivo .zip en la última Release de GitHub.".into());
    }

    report(12, "Descargando paquete AuraOS desde GitHub...");
    let zip_data = match winhttp_get_bytes(&zip_url, 768 * 1024 * 1024) {
        Ok(d) => d,
        Err(e) => {
            if let Ok(Some(emb)) = extract_embedded_payload_to_temp(&mut report) {
                return Ok(emb);
            }
            return Err(e);
        }
    };
    let ext_dir = std::env::temp_dir().join("AuraOS-Setup-Download");
    let _ = fs::remove_dir_all(&ext_dir);
    report(18, "Descomprimiendo paquete oficial AuraOS (Pure Rust)...");
    extract_zip_bytes_to_dir(&zip_data, &ext_dir, false)?;

    if ext_dir.join("app").join("AuraShell.exe").exists() {
        Ok(ext_dir.join("app"))
    } else if ext_dir.join("AuraShell.exe").exists() {
        Ok(ext_dir)
    } else {
        Err("El paquete descargado no contiene AuraShell.exe.".into())
    }
}

fn stop_running_aura_apps() {
    let my_pid = std::process::id();
    for stem in ALL_SUITE_STEMS {
        let exe_name = format!("{}.exe", stem);
        for pid in find_pids_by_name(&exe_name) {
            if pid == my_pid {
                continue;
            }
            unsafe {
                if let Ok(h) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) {
                    let _ = TerminateProcess(h, 0);
                    let _ = WaitForSingleObject(h, 1500);
                    let _ = CloseHandle(h);
                }
            }
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(250));
}

fn copy_file_with_retry(src: &Path, dst: &Path) -> Result<(), String> {
    if !src.exists() || same_path(src, dst) {
        return Ok(());
    }
    for attempt in 0..6 {
        if fs::copy(src, dst).is_ok() {
            return Ok(());
        }
        if dst.exists() {
            let old = dst.with_extension(format!("old.{}", attempt));
            let _ = fs::remove_file(&old);
            if fs::rename(dst, &old).is_ok() && fs::copy(src, dst).is_ok() {
                return Ok(());
            }
        }
        stop_running_aura_apps();
        std::thread::sleep(std::time::Duration::from_millis(180));
    }
    fs::copy(src, dst).map(|_| ()).map_err(|e| format!("copy {:?}: {}", dst, e))
}

fn copy_self_updater(src_setup: &Path, dst_setup: &Path) {
    if !src_setup.exists() || same_path(src_setup, dst_setup) {
        return;
    }
    if let Ok(cur) = std::env::current_exe() {
        if same_path(&cur, dst_setup) {
            let old = dst_setup.with_extension("exe.old");
            let _ = fs::remove_file(&old);
            if fs::rename(dst_setup, &old).is_ok() {
                let _ = fs::copy(src_setup, dst_setup);
            }
            return;
        }
    }
    let _ = copy_file_with_retry(src_setup, dst_setup);
}

fn set_reg_sz(root: HKEY, subkey: &str, name: Option<&str>, value: &str) {
    unsafe {
        let mut hk = HKEY::default();
        if RegCreateKeyExW(
            root,
            PCWSTR(to_wide(subkey).as_ptr()),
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
            let wv = to_wide(value);
            let bytes = std::slice::from_raw_parts(wv.as_ptr() as *const u8, wv.len() * 2);
            let wn = name.map(to_wide);
            let pn = wn
                .as_ref()
                .map(|x| PCWSTR(x.as_ptr()))
                .unwrap_or(PCWSTR::null());
            let _ = RegSetValueExW(hk, pn, 0, REG_SZ, Some(bytes));
            let _ = RegCloseKey(hk);
        }
    }
}

fn set_reg_dword(root: HKEY, subkey: &str, name: &str, value: u32) -> bool {
    unsafe {
        let mut hk = HKEY::default();
        if RegCreateKeyExW(
            root,
            PCWSTR(to_wide(subkey).as_ptr()),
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
            let ok = RegSetValueExW(
                hk,
                PCWSTR(to_wide(name).as_ptr()),
                0,
                REG_DWORD,
                Some(&value.to_le_bytes()),
            )
            .is_ok();
            let _ = RegCloseKey(hk);
            return ok;
        }
    }
    false
}

fn delete_reg_value_checked(root: HKEY, subkey: &str, name: Option<&str>) -> bool {
    unsafe {
        let mut hk = HKEY::default();
        if RegOpenKeyExW(
            root,
            PCWSTR(to_wide(subkey).as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hk,
        )
        .is_ok()
        {
            let wn = name.map(to_wide);
            let pn = wn
                .as_ref()
                .map(|x| PCWSTR(x.as_ptr()))
                .unwrap_or(PCWSTR::null());
            let res = RegDeleteValueW(hk, pn);
            let _ = RegCloseKey(hk);
            return res.is_ok();
        }
    }
    true
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn current_user_id() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let domain = std::env::var("USERDOMAIN").unwrap_or_default();
    if domain.is_empty() {
        user
    } else {
        format!(r"{}\{}", domain, user)
    }
}

fn configure_instant_boot(install_dir: &Path) {
    let dst_shell = install_dir.join("AuraShell.exe");
    let exe_str = dst_shell.to_string_lossy().to_string();
    let dir_str = install_dir.to_string_lossy().to_string();
    let cmd_line = format!("\"{}\" --boot", exe_str);
    let uid = current_user_id();

    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
         <Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
         \x20 <Triggers>\r\n\
         \x20   <LogonTrigger>\r\n\
         \x20     <Enabled>true</Enabled>\r\n\
         \x20     <UserId>{uid}</UserId>\r\n\
         \x20     <Delay>PT0S</Delay>\r\n\
         \x20   </LogonTrigger>\r\n\
         \x20 </Triggers>\r\n\
         \x20 <Principals>\r\n\
         \x20   <Principal id=\"Author\">\r\n\
         \x20     <UserId>{uid}</UserId>\r\n\
         \x20     <LogonType>InteractiveToken</LogonType>\r\n\
         \x20     <RunLevel>LeastPrivilege</RunLevel>\r\n\
         \x20   </Principal>\r\n\
         \x20 </Principals>\r\n\
         \x20 <Settings>\r\n\
         \x20   <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
         \x20   <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
         \x20   <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
         \x20   <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
         \x20   <StartWhenAvailable>true</StartWhenAvailable>\r\n\
         \x20   <Priority>4</Priority>\r\n\
         \x20   <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n\
         \x20   <Enabled>true</Enabled>\r\n\
         \x20 </Settings>\r\n\
         \x20 <Actions Context=\"Author\">\r\n\
         \x20   <Exec>\r\n\
         \x20     <Command>{exe}</Command>\r\n\
         \x20     <Arguments>--boot</Arguments>\r\n\
         \x20     <WorkingDirectory>{dir}</WorkingDirectory>\r\n\
         \x20   </Exec>\r\n\
         \x20 </Actions>\r\n\
         </Task>\r\n",
        uid = xml_escape(&uid),
        exe = xml_escape(&exe_str),
        dir = xml_escape(&dir_str),
    );
    let mut utf16_bytes = Vec::with_capacity(2 + xml.len() * 2);
    utf16_bytes.extend_from_slice(&[0xFF, 0xFE]);
    for u in xml.encode_utf16() {
        utf16_bytes.extend_from_slice(&u.to_le_bytes());
    }
    let xml_path = std::env::temp_dir().join("aura_instant_boot.xml");
    if fs::write(&xml_path, &utf16_bytes).is_ok() {
        let _ = std::process::Command::new("schtasks.exe")
            .args([
                "/Create",
                "/F",
                "/TN",
                "AuraOS_InstantBoot",
                "/XML",
                &xml_path.to_string_lossy(),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let _ = fs::remove_file(&xml_path);
    }

    set_reg_dword(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize",
        "StartupDelayInMSec",
        0,
    );
    set_reg_sz(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Run",
        Some("AuraShell"),
        &cmd_line,
    );
}

fn remove_instant_boot() {
    let _ = std::process::Command::new("schtasks.exe")
        .args(["/Delete", "/F", "/TN", "AuraOS_InstantBoot"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    delete_reg_value(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Run",
        Some("AuraShell"),
    );
    delete_reg_value(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize",
        Some("StartupDelayInMSec"),
    );
}

fn set_powercfg_console_lock(val: &str) {
    for p_args in [
        ["/SETACVALUEINDEX", "SCHEME_CURRENT", "SUB_NONE", "CONSOLELOCK", val].as_slice(),
        ["/SETDCVALUEINDEX", "SCHEME_CURRENT", "SUB_NONE", "CONSOLELOCK", val].as_slice(),
        ["/SETACTIVE", "SCHEME_CURRENT"].as_slice(),
    ] {
        let _ = std::process::Command::new("powercfg.exe")
            .args(p_args)
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
}

fn run_as_admin_sync(exe: &str, args: &str) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let verb = to_wide("runas");
        let file = to_wide(exe);
        let params = to_wide(args);
        let _ = ShellExecuteW(
            HWND::default(),
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            if args.is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR(params.as_ptr())
            },
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        CoUninitialize();
    }
}

fn apply_lock_policy(allow_uac_prompt: bool) {
    let wrote_hkcu_policy = set_reg_dword(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Policies\System",
        "DisableLockWorkstation",
        1,
    );
    set_reg_sz(
        HKEY_CURRENT_USER,
        r"Control Panel\Desktop",
        Some("ScreenSaverIsSecure"),
        "0",
    );
    set_powercfg_console_lock("0");

    let wrote_hklm = set_reg_dword(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Policies\Microsoft\Windows\Personalization",
        "NoLockScreen",
        1,
    );
    if !wrote_hkcu_policy || !wrote_hklm {
        if allow_uac_prompt && !win32_shell::is_process_elevated() {
            if let Ok(exe) = std::env::current_exe() {
                run_as_admin_sync(
                    &exe.to_string_lossy(),
                    "--apply-lock-policy --no-uac",
                );
            }
        } else {
            eprintln!("Info: Elevated lock policy keys (DisableLockWorkstation / NoLockScreen) skipped without UAC; ScreenSaverIsSecure=0 applied.");
        }
    }
}

fn remove_lock_policy(allow_uac_prompt: bool) {
    let removed_hkcu_policy = delete_reg_value_checked(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Policies\System",
        Some("DisableLockWorkstation"),
    );
    set_powercfg_console_lock("1");

    let removed_hklm = delete_reg_value_checked(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Policies\Microsoft\Windows\Personalization",
        Some("NoLockScreen"),
    );
    if !removed_hkcu_policy || !removed_hklm {
        if allow_uac_prompt && !win32_shell::is_process_elevated() {
            if let Ok(exe) = std::env::current_exe() {
                run_as_admin_sync(
                    &exe.to_string_lossy(),
                    "--remove-lock-policy --no-uac",
                );
            }
        } else {
            eprintln!("Info: Elevated lock policy removal skipped (not elevated).");
        }
    }
}

fn delete_reg_value(root: HKEY, subkey: &str, name: Option<&str>) {
    unsafe {
        let mut hk = HKEY::default();
        if RegOpenKeyExW(
            root,
            PCWSTR(to_wide(subkey).as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hk,
        )
        .is_ok()
        {
            let wn = name.map(to_wide);
            let pn = wn
                .as_ref()
                .map(|x| PCWSTR(x.as_ptr()))
                .unwrap_or(PCWSTR::null());
            let _ = RegDeleteValueW(hk, pn);
            let _ = RegCloseKey(hk);
        }
    }
}

fn icon_ref(install_dir: &Path, stem: &str, exe_path: &Path) -> String {
    let ico = install_dir.join(format!("{}.ico", stem));
    if ico.exists() {
        ico.to_string_lossy().to_string()
    } else {
        format!("{},0", exe_path.to_string_lossy())
    }
}

fn register_prog_id(prog_id: &str, friendly: &str, exe: &Path, icon: &str) {
    let base = format!(r"Software\Classes\{}", prog_id);
    set_reg_sz(HKEY_CURRENT_USER, &base, None, friendly);
    set_reg_sz(HKEY_CURRENT_USER, &format!(r"{}\DefaultIcon", base), None, icon);
    set_reg_sz(
        HKEY_CURRENT_USER,
        &format!(r"{}\shell\open\command", base),
        None,
        &format!("\"{}\" \"%1\"", exe.to_string_lossy()),
    );
}

fn register_ext_assoc(ext: &str, prog_id: &str, verb_label: &str, exe: &Path, icon: &str) {
    set_reg_sz(
        HKEY_CURRENT_USER,
        &format!(r"Software\Classes\{}\OpenWithProgids", ext),
        Some(prog_id),
        "",
    );
    let menu = format!(r"Software\Classes\SystemFileAssociations\{}\shell\open_auraos", ext);
    set_reg_sz(HKEY_CURRENT_USER, &menu, None, verb_label);
    set_reg_sz(HKEY_CURRENT_USER, &menu, Some("Icon"), icon);
    set_reg_sz(
        HKEY_CURRENT_USER,
        &format!(r"{}\command", menu),
        None,
        &format!("\"{}\" \"%1\"", exe.to_string_lossy()),
    );
}

fn register_suite_file_associations(install_dir: &Path) {
    let files_exe = install_dir.join("AuraFiles.exe");
    if files_exe.exists() {
        let files_ico = icon_ref(install_dir, "AuraFiles", &files_exe);
        let dir_verb = r"Software\Classes\Directory\shell\open_aurafiles";
        set_reg_sz(HKEY_CURRENT_USER, dir_verb, None, "Abrir en AuraFiles");
        set_reg_sz(HKEY_CURRENT_USER, dir_verb, Some("Icon"), &files_ico);
        set_reg_sz(
            HKEY_CURRENT_USER,
            &format!(r"{}\command", dir_verb),
            None,
            &format!("\"{}\" \"%1\"", files_exe.to_string_lossy()),
        );
        set_reg_sz(
            HKEY_CURRENT_USER,
            r"Software\Classes\Directory\shell",
            None,
            "open_aurafiles",
        );

        let bg_verb = r"Software\Classes\Directory\Background\shell\open_aurafiles";
        set_reg_sz(HKEY_CURRENT_USER, bg_verb, None, "Abrir carpeta en AuraFiles");
        set_reg_sz(HKEY_CURRENT_USER, bg_verb, Some("Icon"), &files_ico);
        set_reg_sz(
            HKEY_CURRENT_USER,
            &format!(r"{}\command", bg_verb),
            None,
            &format!("\"{}\" \"%V\"", files_exe.to_string_lossy()),
        );
    }

    let pdf = install_dir.join("AuraPDF.exe");
    if pdf.exists() {
        let ico = icon_ref(install_dir, "AuraPDF", &pdf);
        register_prog_id("AuraOS.PDF", "Documento PDF (AuraPDF · PdfCraft)", &pdf, &ico);
        register_ext_assoc(".pdf", "AuraOS.PDF", "Abrir y editar en AuraPDF (PdfCraft)", &pdf, &ico);
    }
    let photos = install_dir.join("AuraPhotos.exe");
    if photos.exists() {
        let ico = icon_ref(install_dir, "AuraPhotos", &photos);
        register_prog_id("AuraOS.Photos", "Imagen (AuraPhotos Studio)", &photos, &ico);
        for ext in [".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".ico"] {
            register_ext_assoc(ext, "AuraOS.Photos", "Abrir con AuraPhotos Studio", &photos, &ico);
        }
    }
    let player = install_dir.join("AuraPlayer.exe");
    if player.exists() {
        let ico = icon_ref(install_dir, "AuraPlayer", &player);
        register_prog_id("AuraOS.Player", "Multimedia (AuraPlayer)", &player, &ico);
        for ext in [
            ".mp4", ".mkv", ".webm", ".mov", ".avi", ".wmv", ".mp3", ".wav", ".flac", ".ogg",
        ] {
            register_ext_assoc(ext, "AuraOS.Player", "Reproducir en AuraPlayer", &player, &ico);
        }
    }
    let notes = install_dir.join("AuraNotes.exe");
    if notes.exists() {
        let ico = icon_ref(install_dir, "AuraNotes", &notes);
        register_prog_id("AuraOS.Notes", "Documento de texto (AuraNotes)", &notes, &ico);
        for ext in [".txt", ".md", ".json", ".log", ".ini", ".cfg", ".toml", ".yaml"] {
            register_ext_assoc(ext, "AuraOS.Notes", "Editar en AuraNotes", &notes, &ico);
        }
    }
    let apk = install_dir.join("AuraAPK.exe");
    if apk.exists() {
        let ico = icon_ref(install_dir, "AuraAPK", &apk);
        register_prog_id("AuraOS.APK", "Aplicación Android (AuraAPK)", &apk, &ico);
        register_ext_assoc(".apk", "AuraOS.APK", "Instalar y abrir en AuraAPK", &apk, &ico);
        if read_reg_sz(HKEY_CURRENT_USER, r"Software\Classes\.apk", None)
            .map(|v| v.trim().is_empty())
            .unwrap_or(true)
        {
            set_reg_sz(HKEY_CURRENT_USER, r"Software\Classes\.apk", None, "AuraOS.APK");
        }
    }
    aura_os::aura_share::register_windows_context_menu(install_dir);
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

fn apply_safe_windows_polish() {
    let pers = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    set_reg_dword(HKEY_CURRENT_USER, pers, "AppsUseLightTheme", 0);
    set_reg_dword(HKEY_CURRENT_USER, pers, "SystemUsesLightTheme", 0);
    set_reg_dword(HKEY_CURRENT_USER, pers, "EnableTransparency", 1);

    let adv = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
    set_reg_dword(HKEY_CURRENT_USER, adv, "TaskbarDa", 0);
    set_reg_dword(HKEY_CURRENT_USER, adv, "TaskbarMn", 0);
}

fn patch_apb_script_source(src: &str, low_spec: bool) -> String {
    let mut out = src.to_string();

    // 1. Guard missing Microsoft Store store.db before calling icacls
    for flag in ["/deny *S-1-1-0:F", "/grant *S-1-1-0:F"] {
        let orig = format!(
            "\"icacls \\\"$Env:LocalAppData\\\\Packages\\\\Microsoft.WindowsStore_8wekyb3d8bbwe\\\\LocalState\\\\store.db\\\" {}\"",
            flag
        );
        let safe = format!(
            "\"if (Test-Path \\\"$Env:LocalAppData\\\\Packages\\\\Microsoft.WindowsStore_8wekyb3d8bbwe\\\\LocalState\\\\store.db\\\") {{ icacls \\\"$Env:LocalAppData\\\\Packages\\\\Microsoft.WindowsStore_8wekyb3d8bbwe\\\\LocalState\\\\store.db\\\" {} }}\"",
            flag
        );
        out = out.replace(&orig, &safe);
    }

    // 2. Generous hardware-aware deadlines for slow storage/CPU PCs (DISM/WindowsAI/RemoveEdge)
    let heavy_secs = if low_spec { 1800 } else { 1200 };
    let old_guided_fn = "function Get-WinUtilGuidedTimeoutSeconds {\r\n    param(\r\n        [Parameter(Mandatory)][string]$Key,\r\n        [ValidateSet('Auto', 'General', 'Service', 'Task')][string]$Kind = 'Auto'\r\n    )\r\n    if ($Key -eq 'WPFTweaksDiskCleanup') { return 900 }\r\n    $entry = $sync.configs.tweaks.$Key\r\n    if ($Kind -in @('Service', 'Task') -\r\n        or ($Kind -eq 'Auto' -and ($entry.service -or $entry.scheduledTask))) { return 120 }\r\n    return 300\r\n}";
    let old_guided_lf = old_guided_fn.replace("\r\n", "\n");
    let old_guided_exact = "    if ($Key -eq 'WPFTweaksDiskCleanup') { return 900 }\r\n    $entry = $sync.configs.tweaks.$Key\r\n    if ($Kind -in @('Service', 'Task') -or\r\n        ($Kind -eq 'Auto' -and ($entry.service -or $entry.scheduledTask))) { return 120 }\r\n    return 300";
    let old_guided_exact_lf = old_guided_exact.replace("\r\n", "\n");
    let new_guided = format!(
        "    if ($Key -in @('WPFTweaksDiskCleanup', 'WPFTweaksWindowsAI', 'WPFTweaksRemoveCopilot', 'WPFTweaksRemoveEdge')) {{ return {} }}\n    $entry = $sync.configs.tweaks.$Key\n    if ($Kind -in @('Service', 'Task') -or\n        ($Kind -eq 'Auto' -and ($entry.service -or $entry.scheduledTask))) {{ return 240 }}\n    return 600",
        heavy_secs
    );
    if out.contains(old_guided_exact) {
        out = out.replace(old_guided_exact, &new_guided.replace('\n', "\r\n"));
    } else if out.contains(&old_guided_exact_lf) {
        out = out.replace(&old_guided_exact_lf, &new_guided);
    } else if out.contains(&old_guided_lf) {
        out = out.replace(&old_guided_lf, &new_guided);
    } else {
        out = out.replace(
            "if ($Key -eq 'WPFTweaksDiskCleanup') { return 900 }",
            &format!(
                "if ($Key -in @('WPFTweaksDiskCleanup', 'WPFTweaksWindowsAI', 'WPFTweaksRemoveCopilot', 'WPFTweaksRemoveEdge')) {{ return {} }}",
                heavy_secs
            ),
        );
    }

    // 3. Windows AI worker timeout
    out = out.replace(
        "param([ValidateRange(1, 3600)][int]$TimeoutSeconds = 300)",
        &format!("param([ValidateRange(1, 3600)][int]$TimeoutSeconds = {})", heavy_secs),
    );

    // 4. Do not abort remaining tweaks when one heavy step hits its deadline
    for crlf in [true, false] {
        let sep = if crlf { "\r\n" } else { "\n" };
        let old_abort = format!(
            "if ($clock.Elapsed.TotalSeconds -ge $TimeoutSeconds) {{{s}                $message = \"Tiempo de espera agotado en $Key ($TimeoutSeconds s). Plan interrumpido; los pasos restantes no se ejecutaron. Los cambios anteriores se conservan. Windows o un proceso externo podria seguir trabajando; espera a que termine antes de reintentar o reiniciar.\"{s}                $sync.GuidedApplyInterrupted = [pscustomobject]@{{ Key = $Key; TimeoutSeconds = $TimeoutSeconds; Message = $message }}{s}                throw [TimeoutException]::new($message){s}            }}",
            s = sep
        );
        let new_continue = format!(
            "if ($clock.Elapsed.TotalSeconds -ge $TimeoutSeconds) {{{s}                Write-WinUtilLog -Level 'WARN' -Component 'Guided' -Message \"Tiempo de espera agotado en $Key ($TimeoutSeconds s); continuando con los pasos restantes...\"{s}                Step-WinUtilGuidedJob -Status \"$status (omitido por tiempo)\" -Percent $percent{s}                return{s}            }}",
            s = sep
        );
        out = out.replace(&old_abort, &new_continue);
    }

    out
}

pub fn patch_apb_optimizer_script(raw_bytes: &[u8], low_spec: bool) -> Vec<u8> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let Ok(wrapper) = std::str::from_utf8(raw_bytes) else {
        return raw_bytes.to_vec();
    };
    let marker = "FromBase64String(@\"";
    let Some(m_idx) = wrapper.find(marker) else {
        return raw_bytes.to_vec();
    };
    let b64_start = m_idx + marker.len();
    let Some(end_rel) = wrapper[b64_start..].find("\"@") else {
        return raw_bytes.to_vec();
    };
    let b64_end = b64_start + end_rel;
    let compact_b64: String = wrapper[b64_start..b64_end]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let Ok(decoded_bytes) = STANDARD.decode(compact_b64.as_bytes()) else {
        return raw_bytes.to_vec();
    };
    let Ok(decoded_src) = String::from_utf8(decoded_bytes) else {
        return raw_bytes.to_vec();
    };
    let patched_src = patch_apb_script_source(&decoded_src, low_spec);
    let reencoded = STANDARD.encode(patched_src.as_bytes());
    let mut wrapped_b64 = String::with_capacity(reencoded.len() + reencoded.len() / 76 + 8);
    wrapped_b64.push('\n');
    for chunk in reencoded.as_bytes().chunks(76) {
        if let Ok(line) = std::str::from_utf8(chunk) {
            wrapped_b64.push_str(line);
            wrapped_b64.push('\n');
        }
    }
    let mut out = String::with_capacity(wrapper.len() + 64);
    out.push_str(&wrapper[..b64_start]);
    out.push_str(&wrapped_b64);
    out.push_str(&wrapper[b64_end..]);
    out.into_bytes()
}

fn run_on_demand_optimizer_via_winhttp<F: FnMut(i32, &str)>(
    install_dir: &Path,
    wait: bool,
    mut report: F,
) -> Result<(), String> {
    report(10, "Descargando optimizador on-demand vía WinHTTP...");
    let raw_bytes = winhttp_get_bytes(OPT_ON_DEMAND_URL, 10 * 1024 * 1024)?;
    if raw_bytes.is_empty() {
        return Err("El optimizador remoto devolvió contenido vacío.".into());
    }
    let bytes = patch_apb_optimizer_script(&raw_bytes, aura_os::models::detect_modest_hardware());
    let temp_dir = std::env::temp_dir().join("AuraOS-OnDemand-Opt");
    let _ = fs::create_dir_all(&temp_dir);
    let script_path = temp_dir.join("AuraOnDemandOpt.ps1");
    fs::write(&script_path, &bytes).map_err(|e| format!("write temp opt: {}", e))?;

    report(
        14,
        if wait {
            "Ejecutando optimizador opcional (acepta UAC)..."
        } else {
            "Abriendo optimizador opcional como Administrador..."
        },
    );
    let args = format!(
        "-ExecutionPolicy Bypass -NoProfile -File \"{}\"",
        script_path.to_string_lossy()
    );
    if wait {
        let mut child = std::process::Command::new("powershell.exe")
            .args([
                "-ExecutionPolicy",
                "Bypass",
                "-NoProfile",
                "-File",
                &script_path.to_string_lossy(),
            ])
            .spawn()
            .map_err(|e| format!("Failed to start optimizer: {}", e))?;
        let _ = child.wait();
    } else {
        win32_shell::run_as_admin("powershell.exe", &args);
    }

    let mut st = load_install_state(install_dir);
    st.apb_completed = true;
    st.apb_completed_at = format_now_stamp();
    save_install_state(install_dir, &st);
    Ok(())
}

fn format_now_stamp() -> String {
    unsafe {
        use windows::Win32::System::SystemInformation::GetLocalTime;
        let st = GetLocalTime();
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute
        )
    }
}

fn perform_install<F: FnMut(i32, &str)>(
    opts: &InstallOptions,
    mut report: F,
) -> Result<String, String> {
    let install_dir = &opts.install_dir;
    fs::create_dir_all(install_dir).map_err(|e| format!("create install dir: {}", e))?;
    report(5, &format!("Preparando destino: {}", install_dir.display()));

    if opts.run_optimizer_opt_in {
        if let Err(e) = run_on_demand_optimizer_via_winhttp(install_dir, true, &mut report) {
            report(15, &format!("Optimizador opcional omitido ({})", e));
        }
    }

    let source_dir = ensure_payload_ready(opts, &mut report)?;
    report(20, "Deteniendo instancias previas de AuraOS...");
    stop_running_aura_apps();

    let mut chosen: HashSet<String> = opts.selected_modules.clone();
    for c in CORE_STEMS {
        chosen.insert((*c).to_string());
    }
    chosen.insert("AuraRestore".to_string());

    let total = chosen.len().max(1);
    let mut idx = 0usize;
    for stem in ALL_SUITE_STEMS {
        if !chosen.contains(*stem) {
            continue;
        }
        idx += 1;
        let pct = 24 + ((idx * 42) / total) as i32;
        let exe_name = format!("{}.exe", stem);
        let src_exe = source_dir.join(&exe_name);
        if src_exe.exists() {
            report(pct, &format!("Instalando {} ({}/{})...", exe_name, idx, total));
            copy_file_with_retry(&src_exe, &install_dir.join(&exe_name))?;
        }

        for ext in [".ico", "_256.png"] {
            let asset_name = format!("{}{}", stem, ext);
            let candidates = [
                source_dir.join(&asset_name),
                source_dir.join("assets").join("icons").join(&asset_name),
                source_dir.join("..").join("assets").join("icons").join(&asset_name),
            ];
            if let Some(src_asset) = candidates.into_iter().find(|p| p.exists()) {
                let _ = copy_file_with_retry(&src_asset, &install_dir.join(&asset_name));
            }
        }
    }

    report(68, "Copiando manifiesto y actualizador AuraShell-Setup...");
    let src_ver = source_dir.join("version.json");
    if src_ver.exists() {
        let _ = copy_file_with_retry(&src_ver, &install_dir.join("version.json"));
    }
    for lic in [
        "AuraFiles-LICENSE.txt",
        "AuraPDF-LICENSE.txt",
        "AuraSpotify-LICENSE.txt",
        "AuraMusic-LICENSE.txt",
        "aura_spotifast_autoupdate.ps1",
        "auraspotify_version.txt",
    ] {
        let p = source_dir.join(lic);
        if p.exists() {
            let _ = copy_file_with_retry(&p, &install_dir.join(lic));
        }
    }
    let src_models = source_dir.join("models");
    if chosen.contains("AuraPDF") && src_models.is_dir() {
        let dst_models = install_dir.join("models");
        let _ = fs::create_dir_all(&dst_models);
        if let Ok(rd) = fs::read_dir(&src_models) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_file() {
                    let _ = copy_file_with_retry(&p, &dst_models.join(ent.file_name()));
                }
            }
        }
    }

    // Remove obsolete PowerShell scripts from %LOCALAPPDATA%\AuraShell if left over from older versions
    for legacy_ps1 in ["restore-windows.ps1", "APBOptimizer.ps1"] {
        let legacy_p = install_dir.join(legacy_ps1);
        if legacy_p.exists() {
            let _ = fs::remove_file(&legacy_p);
        }
    }

    let dst_setup = install_dir.join("AuraShell-Setup.exe");
    let src_setup_cands = [
        source_dir.join("AuraShell-Setup.exe"),
        source_dir.join("..").join("AuraShell-Setup.exe"),
    ];
    let src_setup = src_setup_cands
        .into_iter()
        .find(|p| p.exists())
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| dst_setup.clone());
    copy_self_updater(&src_setup, &dst_setup);

    // Ensure version.json exists in install_dir even if source didn't have one
    if !install_dir.join("version.json").exists() {
        let vm = VersionManifest {
            version: TARGET_VERSION.to_string(),
            build_number: 0,
            build_time: format_now_stamp(),
            source_dir: source_dir.to_string_lossy().to_string(),
            changelog: format!("AuraOS v{} Pure Rust", TARGET_VERSION),
        };
        if let Ok(js) = serde_json::to_string_pretty(&vm) {
            let _ = fs::write(install_dir.join("version.json"), js);
        }
    }

    report(
        74,
        &format!(
            "Aplicando perfil {} a settings_v3.json...",
            opts.selected_tier.label()
        ),
    );
    let v3_path = install_dir.join("settings_v3.json");
    let mut v3_obj: serde_json::Map<String, serde_json::Value> = if opts.preserve_existing_settings
        && v3_path.exists()
    {
        fs::read_to_string(&v3_path)
            .ok()
            .and_then(|s| serde_json::from_str(s.trim_start_matches('\u{FEFF}')).ok())
            .unwrap_or_default()
    } else {
        serde_json::Map::new()
    };

    let is_light = opts.selected_tier == HardwareTier::UltraLight;
    if v3_obj.is_empty() {
        v3_obj.insert(
            "glass_opacity".into(),
            serde_json::json!(if is_light { 0.90 } else { 0.78 }),
        );
        v3_obj.insert(
            "auto_game_boost".into(),
            serde_json::json!(opts.selected_tier == HardwareTier::UltraGamer),
        );
        v3_obj.insert("dock_auto_hide".into(), serde_json::json!(true));
        v3_obj.insert(
            "show_desktop_widgets".into(),
            serde_json::json!(opts.widgets_preset != 2),
        );
        v3_obj.insert("last_mode".into(), serde_json::json!("PC"));
        v3_obj.insert("style_windows_apps".into(), serde_json::json!(true));
        v3_obj.insert(
            "wallpaper_id".into(),
            serde_json::json!(if is_light {
                "preset:matte_grid"
            } else {
                "preset:waves_ocean"
            }),
        );
        v3_obj.insert(
            "wallpaper_auto_pause".into(),
            serde_json::json!(opts.wallpaper_auto_pause),
        );
        v3_obj.insert("performance_mode".into(), serde_json::json!(is_light));
        v3_obj.insert("theme_scheme".into(), serde_json::json!("Auto"));
        v3_obj.insert("clock_widget_style".into(), serde_json::json!("Vertical"));
        v3_obj.insert(
            "bloom_status_left".into(),
            serde_json::json!(["weather"]),
        );
        v3_obj.insert(
            "bloom_status_right".into(),
            serde_json::json!(["battery", "cpu"]),
        );
    } else if opts.apply_hardware_profile_to_settings {
        v3_obj.insert("performance_mode".into(), serde_json::json!(is_light));
        v3_obj.insert(
            "wallpaper_auto_pause".into(),
            serde_json::json!(opts.wallpaper_auto_pause),
        );
        v3_obj.insert(
            "show_desktop_widgets".into(),
            serde_json::json!(opts.widgets_preset != 2),
        );
        v3_obj.insert(
            "auto_game_boost".into(),
            serde_json::json!(opts.selected_tier == HardwareTier::UltraGamer),
        );
    }
    v3_obj.insert(
        "hide_windows_taskbar".into(),
        serde_json::json!(opts.hide_taskbar_on_start),
    );
    v3_obj.insert(
        "start_with_windows".into(),
        serde_json::json!(opts.start_with_windows),
    );
    v3_obj.insert(
        "dock_position".into(),
        serde_json::json!(opts.dock_position),
    );
    v3_obj.insert("bar_style".into(), serde_json::json!(opts.bar_style));
    if let Ok(js) = serde_json::to_string_pretty(&v3_obj) {
        let _ = fs::write(&v3_path, js);
    }

    if opts.apply_windows_dark_polish {
        report(80, "Aplicando tema oscuro nativo de Windows...");
        apply_safe_windows_polish();
    }

    let dst_shell = install_dir.join("AuraShell.exe");
    let shell_ico = icon_ref(install_dir, "AuraShell", &dst_shell);
    let install_dir_str = install_dir.to_string_lossy().to_string();

    report(84, "Creando accesos directos...");
    if opts.create_desktop_shortcuts {
        if let Ok(up) = std::env::var("USERPROFILE") {
            let desktop = PathBuf::from(up).join("Desktop");
            let _ = win32_shell::create_shortcut(
                &desktop.join("AuraShell.lnk").to_string_lossy(),
                &dst_shell.to_string_lossy(),
                "",
                &install_dir_str,
                &shell_ico,
                "AuraOS — Escritorio Nativo Rust",
            );
            let dst_files = install_dir.join("AuraFiles.exe");
            if dst_files.exists() {
                let files_ico = icon_ref(install_dir, "AuraFiles", &dst_files);
                let _ = win32_shell::create_shortcut(
                    &desktop.join("AuraFiles.lnk").to_string_lossy(),
                    &dst_files.to_string_lossy(),
                    "",
                    &install_dir_str,
                    &files_ico,
                    "AuraFiles — Gestor de Archivos",
                );
            }
        }
    }

    if opts.create_start_menu {
        if let Ok(ad) = std::env::var("APPDATA") {
            let sm_dir = PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs\AuraShell");
            let _ = fs::create_dir_all(&sm_dir);
            let shortcuts: &[(&str, &str, &str, &str)] = &[
                ("AuraShell.lnk", "AuraShell.exe", "", "Iniciar entorno AuraOS"),
                ("AuraFiles.lnk", "AuraFiles.exe", "", "Gestor de Archivos AuraFiles"),
                ("AuraPDF Studio.lnk", "AuraPDF.exe", "", "Visor y Editor PDF Nativo (PdfCraft)"),
                ("AuraPhotos Studio.lnk", "AuraPhotos.exe", "", "Visor GPU AuraPhotos"),
                ("AuraShot Capturas.lnk", "AuraShot.exe", "", "Captura y OCR WinRT AuraShot"),
                ("AuraPlayer.lnk", "AuraPlayer.exe", "", "Reproductor Multimedia AuraPlayer"),
                ("AuraSpotify.lnk", "AuraSpotify.exe", "", "Spotify Nativo en Rust"),
                ("AuraMusic.lnk", "AuraMusic.exe", "", "YouTube Music Nativo"),
                ("AuraTube.lnk", "AuraTube.exe", "", "Cliente YouTube en Rust"),
                ("AuraNotes.lnk", "AuraNotes.exe", "", "Editor instantáneo AuraNotes"),
                ("Configuración AuraOS.lnk", "AuraSettings.exe", "", "Configuración nativa AuraOS"),
                ("AuraTasks (Tareas).lnk", "AuraTasks.exe", "", "Administrador de Tareas"),
                ("AuraLock (Bloquear).lnk", "AuraLock.exe", "", "Pantalla de bloqueo GPU"),
                ("AuraAPK (Apps Android).lnk", "AuraAPK.exe", "", "Lanzador de apps Android"),
                (
                    "Actualizar o Configurar AuraOS.lnk",
                    "AuraShell-Setup.exe",
                    "",
                    "Actualizar o desinstalar AuraOS",
                ),
                (
                    "Restaurar Barra de Windows.lnk",
                    "AuraRestore.exe",
                    "",
                    "Restaurar barra clásica y Windows (Pure Rust)",
                ),
            ];
            for (lnk, exe_name, args, desc) in shortcuts {
                let target = install_dir.join(exe_name);
                if target.exists() {
                    let stem = exe_name.trim_end_matches(".exe");
                    let ico = icon_ref(install_dir, stem, &target);
                    let _ = win32_shell::create_shortcut(
                        &sm_dir.join(lnk).to_string_lossy(),
                        &target.to_string_lossy(),
                        args,
                        &install_dir_str,
                        &ico,
                        desc,
                    );
                }
            }
        }
    }

    report(88, "Configurando arranque instantáneo, bloqueo nativo y asociaciones...");
    if let Ok(ad) = std::env::var("APPDATA") {
        let old_startup =
            PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs\Startup\AuraShell.lnk");
        let _ = fs::remove_file(old_startup);
    }
    if opts.start_with_windows {
        configure_instant_boot(install_dir);
    } else {
        remove_instant_boot();
    }

    let replace_lock = v3_obj
        .get("replace_windows_lock_screen")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    if replace_lock {
        apply_lock_policy(false);
    }

    if opts.register_file_associations {
        register_suite_file_associations(install_dir);
    }

    let ver_meta = read_manifest(install_dir).or_else(|| read_manifest(&source_dir));
    let ver_label = ver_meta
        .as_ref()
        .map(|m| m.version.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(TARGET_VERSION)
        .to_string();

    set_reg_sz(
        HKEY_CURRENT_USER,
        UNINSTALL_REG_KEY,
        Some("DisplayName"),
        "AuraOS (Suite Nativa Rust + AuraWallpaper)",
    );
    set_reg_sz(
        HKEY_CURRENT_USER,
        UNINSTALL_REG_KEY,
        Some("DisplayVersion"),
        &ver_label,
    );
    set_reg_sz(HKEY_CURRENT_USER, UNINSTALL_REG_KEY, Some("Publisher"), "AuraOS");
    set_reg_sz(
        HKEY_CURRENT_USER,
        UNINSTALL_REG_KEY,
        Some("DisplayIcon"),
        &shell_ico,
    );
    set_reg_sz(
        HKEY_CURRENT_USER,
        UNINSTALL_REG_KEY,
        Some("InstallLocation"),
        &install_dir_str,
    );
    set_reg_sz(
        HKEY_CURRENT_USER,
        UNINSTALL_REG_KEY,
        Some("UninstallString"),
        &format!("\"{}\" --uninstall", dst_setup.to_string_lossy()),
    );
    set_reg_dword(HKEY_CURRENT_USER, UNINSTALL_REG_KEY, "NoModify", 1);
    set_reg_dword(HKEY_CURRENT_USER, UNINSTALL_REG_KEY, "NoRepair", 1);

    let mut st = load_install_state(install_dir);
    st.hardware_tier = opts.selected_tier.as_str().to_string();
    st.last_installed_version = ver_label.clone();
    let mut mod_list: Vec<String> = chosen.iter().cloned().collect();
    mod_list.sort();
    st.installed_modules = mod_list;
    st.install_dir = install_dir_str.clone();
    save_install_state(install_dir, &st);

    if opts.launch_after && dst_shell.exists() {
        report(96, &format!("Iniciando AuraOS v{}...", ver_label));
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        let _ = std::process::Command::new(&dst_shell)
            .current_dir(install_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
            .spawn();
    }

    report(100, &format!("¡AuraOS v{} listo y optimizado!", ver_label));
    Ok(format!(
        "AuraOS v{} instalado en {} ({} módulos · {}).",
        ver_label,
        install_dir.display(),
        chosen.len(),
        opts.selected_tier.label()
    ))
}

fn perform_uninstall(install_dir: &Path, schedule_self_cleanup: bool) {
    stop_running_aura_apps();
    win32_shell::restore_windows_safely();

    // Run AuraRestore silently if available to ensure full Winlogon/DWM/assoc cleanup
    let restore_exe = install_dir.join("AuraRestore.exe");
    if restore_exe.exists() {
        let _ = std::process::Command::new(&restore_exe)
            .arg("--silent")
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    // Also run direct cleanup so standalone Uninstall works even without AuraRestore.exe
    unsafe {
        if let Ok(tray) = find_window_w_str("Shell_TrayWnd") {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(tray, SW_SHOW);
        }
        let (sw, sh) = win32_shell::screen_size();
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: sw,
            bottom: (sh - 48).max(400),
        };
        let _ = SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            Some(&mut rc as *mut RECT as *mut _),
            SPIF_SENDCHANGE,
        );

        let _ = RegDeleteTreeW(
            HKEY_CURRENT_USER,
            PCWSTR(to_wide(UNINSTALL_REG_KEY).as_ptr()),
        );
        let _ = RegDeleteTreeW(
            HKEY_CURRENT_USER,
            PCWSTR(to_wide(LEGACY_UNINSTALL_REG_KEY).as_ptr()),
        );
        delete_reg_value(
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\Run",
            Some("AuraShell"),
        );
        delete_reg_value(
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
            Some("AuraShell"),
        );
        delete_reg_value(
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize",
            Some("StartupDelayInMSec"),
        );
        for prog in [
            "AuraOS.PDF",
            "AuraOS.Photos",
            "AuraOS.Player",
            "AuraOS.Notes",
            "AuraOS.APK",
        ] {
            let _ = RegDeleteTreeW(
                HKEY_CURRENT_USER,
                PCWSTR(to_wide(&format!(r"Software\Classes\{}", prog)).as_ptr()),
            );
        }
        let _ = RegDeleteTreeW(
            HKEY_CURRENT_USER,
            PCWSTR(to_wide(r"Software\Classes\Directory\shell\open_aurafiles").as_ptr()),
        );
        let _ = RegDeleteTreeW(
            HKEY_CURRENT_USER,
            PCWSTR(to_wide(r"Software\Classes\Directory\Background\shell\open_aurafiles").as_ptr()),
        );
        aura_os::aura_share::unregister_windows_context_menu();
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }

    if let Ok(up) = std::env::var("USERPROFILE") {
        for rel in [
            r"Desktop\AuraShell.lnk",
            r"Desktop\AuraFiles.lnk",
            r"OneDrive\Desktop\AuraShell.lnk",
            r"OneDrive\Desktop\AuraFiles.lnk",
        ] {
            let _ = fs::remove_file(PathBuf::from(&up).join(rel));
        }
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        let _ = fs::remove_file(
            PathBuf::from(&ad).join(r"Microsoft\Windows\Start Menu\Programs\Startup\AuraShell.lnk"),
        );
        let _ = fs::remove_dir_all(
            PathBuf::from(&ad).join(r"Microsoft\Windows\Start Menu\Programs\AuraShell"),
        );
    }

    for stem in ALL_SUITE_STEMS {
        for ext in [".exe", ".ico", "_256.png"] {
            let _ = fs::remove_file(install_dir.join(format!("{}{}", stem, ext)));
        }
    }
    for extra in [
        "AuraFiles-LICENSE.txt",
        "settings.json",
        "settings_v3.json",
        "install_state.json",
        "version.json",
        "AuraShell.log",
        "AuraShell_v3.log",
    ] {
        let _ = fs::remove_file(install_dir.join(extra));
    }

    if find_pids_by_name("explorer.exe").is_empty() {
        let _ = std::process::Command::new("explorer.exe").spawn();
    }

    if schedule_self_cleanup && install_dir.exists() {
        let keep_legacy_wsa = install_dir.join("android").join("wsa").exists();
        let current_exe = std::env::current_exe().ok();
        let running_in_dir = current_exe
            .as_ref()
            .and_then(|p| p.parent().map(|d| same_path(d, install_dir)))
            .unwrap_or(false);
        if keep_legacy_wsa {
            let self_name = current_exe
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string());
            if let Ok(entries) = fs::read_dir(install_dir) {
                for ent in entries.flatten() {
                    let name = ent.file_name().to_string_lossy().to_string();
                    if name.eq_ignore_ascii_case("android") {
                        continue;
                    }
                    if running_in_dir && self_name.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(&name)) {
                        continue;
                    }
                    let path = ent.path();
                    if path.is_dir() {
                        let _ = fs::remove_dir_all(&path);
                    } else {
                        let _ = fs::remove_file(&path);
                    }
                }
            }
            if running_in_dir {
                if let Some(exe) = current_exe {
                    let exe_s = exe.to_string_lossy().replace('"', "");
                    let cmd = format!("ping -n 3 127.0.0.1 >nul & del /f /q \"{}\"", exe_s);
                    let _ = std::process::Command::new("cmd.exe")
                        .args(["/c", &cmd])
                        .creation_flags(CREATE_NO_WINDOW)
                        .spawn();
                }
            }
        } else if running_in_dir {
            let dir_s = install_dir.to_string_lossy().replace('"', "");
            let cmd = format!("ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"", dir_s);
            let _ = std::process::Command::new("cmd.exe")
                .args(["/c", &cmd])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        } else {
            let _ = fs::remove_dir_all(install_dir);
        }
    }
}

unsafe fn find_window_w_str(class: &str) -> windows::core::Result<HWND> {
    windows::Win32::UI::WindowsAndMessaging::FindWindowW(PCWSTR(to_wide(class).as_ptr()), None)
}

// ==================== DIRECT2D WIZARD GUI ====================

const WIN_W: f32 = 760.0;
const WIN_H: f32 = 620.0;
const HEADER_H: f32 = 68.0;

#[derive(Clone)]
enum SetupAct {
    Close,
    Minimize,
    GoStep(usize),
    SelectTier(HardwareTier),
    ToggleModule(String),
    SelectAllModules,
    SelectCoreOnly,
    SetDock(String),
    SetBar(String),
    SetWidgets(u8),
    ToggleStartWithWin,
    ToggleHideTaskbar,
    ToggleAutoPause,
    ToggleShortcuts,
    ToggleDarkPolish,
    ToggleLaunchAfter,
    ToggleOptimizerOptIn,
    RunOptimizerManual,
    StartInstall(bool), // true = quick update/install
    RunUninstall,
    OpenAuraShell,
}

#[derive(Clone)]
struct Hit {
    id: String,
    rect: Rect,
    act: SetupAct,
}

enum BgMsg {
    Progress(i32, String),
    Done(Result<String, String>),
    OptDone(Result<(), String>),
    Uninstalled,
}

struct SetupRuntime {
    hwnd: HWND,
    gpu: GpuEngine,
    surf: WindowSurface,
    width: f32,
    height: f32,
    hw: HardwareProfile,
    opts: InstallOptions,
    install_state: InstallStateRecord,
    is_installed: bool,
    installed_ver: Option<String>,
    avail_ver: String,
    step: usize,
    busy: bool,
    finished_ok: bool,
    uninstalled_clean: bool,
    progress_pct: i32,
    headline: String,
    logs: Vec<String>,
    log_scroll: usize,
    hovered_id: Option<String>,
    hits: Vec<Hit>,
    bg_rx: Option<Receiver<BgMsg>>,
}

impl SetupRuntime {
    fn redraw(&mut self) {
        let mut hits = Vec::new();
        let snap = RenderSnap {
            w: self.width,
            h: self.height,
            hw: self.hw.clone(),
            opts: self.opts.clone(),
            install_state: self.install_state.clone(),
            is_installed: self.is_installed,
            installed_ver: self.installed_ver.clone(),
            avail_ver: self.avail_ver.clone(),
            step: self.step,
            busy: self.busy,
            finished_ok: self.finished_ok,
            uninstalled_clean: self.uninstalled_clean,
            progress_pct: self.progress_pct,
            headline: self.headline.clone(),
            logs: self.logs.clone(),
            log_scroll: self.log_scroll,
            hovered_id: self.hovered_id.clone(),
        };
        self.surf.draw(&mut self.gpu, |ctx| {
            render_setup_ui(ctx, &snap, &mut hits);
        });
        self.hits = hits;
    }

    fn execute(&mut self, act: SetupAct) {
        match act {
            SetupAct::Close => {
                if !self.busy {
                    if self.uninstalled_clean {
                        perform_uninstall(&self.opts.install_dir, true);
                    }
                    unsafe { PostQuitMessage(0) };
                }
            }
            SetupAct::Minimize => {
                if !win32_shell::request_genie_minimize(self.hwnd) {
                    unsafe { let _ = ShowWindow(self.hwnd, SW_MINIMIZE); }
                }
            }
            SetupAct::GoStep(s) => {
                if !self.busy && s < 3 {
                    self.step = s;
                    self.redraw();
                }
            }
            SetupAct::SelectTier(t) => {
                apply_tier_to_options(&mut self.opts, t);
                self.opts.apply_hardware_profile_to_settings = true;
                self.redraw();
            }
            SetupAct::ToggleModule(stem) => {
                if !CORE_STEMS.contains(&stem.as_str()) {
                    if self.opts.selected_modules.contains(&stem) {
                        self.opts.selected_modules.remove(&stem);
                    } else {
                        self.opts.selected_modules.insert(stem);
                    }
                    self.redraw();
                }
            }
            SetupAct::SelectAllModules => {
                for s in ALL_SUITE_STEMS {
                    self.opts.selected_modules.insert((*s).to_string());
                }
                self.redraw();
            }
            SetupAct::SelectCoreOnly => {
                self.opts.selected_modules.clear();
                for c in CORE_STEMS {
                    self.opts.selected_modules.insert((*c).to_string());
                }
                self.opts.selected_modules.insert("AuraRestore".to_string());
                self.redraw();
            }
            SetupAct::SetDock(d) => {
                self.opts.dock_position = d;
                self.redraw();
            }
            SetupAct::SetBar(b) => {
                self.opts.bar_style = b;
                self.redraw();
            }
            SetupAct::SetWidgets(w) => {
                self.opts.widgets_preset = w;
                self.opts.apply_hardware_profile_to_settings = true;
                self.redraw();
            }
            SetupAct::ToggleStartWithWin => {
                self.opts.start_with_windows = !self.opts.start_with_windows;
                self.redraw();
            }
            SetupAct::ToggleHideTaskbar => {
                self.opts.hide_taskbar_on_start = !self.opts.hide_taskbar_on_start;
                self.redraw();
            }
            SetupAct::ToggleAutoPause => {
                self.opts.wallpaper_auto_pause = !self.opts.wallpaper_auto_pause;
                self.redraw();
            }
            SetupAct::ToggleShortcuts => {
                let next = !self.opts.register_file_associations;
                self.opts.register_file_associations = next;
                self.opts.create_desktop_shortcuts = next;
                self.opts.create_start_menu = next;
                self.redraw();
            }
            SetupAct::ToggleDarkPolish => {
                self.opts.apply_windows_dark_polish = !self.opts.apply_windows_dark_polish;
                self.redraw();
            }
            SetupAct::ToggleLaunchAfter => {
                self.opts.launch_after = !self.opts.launch_after;
                self.redraw();
            }
            SetupAct::ToggleOptimizerOptIn => {
                self.opts.run_optimizer_opt_in = !self.opts.run_optimizer_opt_in;
                self.redraw();
            }
            SetupAct::RunOptimizerManual => {
                if self.busy {
                    return;
                }
                self.busy = true;
                let dir = self.opts.install_dir.clone();
                let (tx, rx) = mpsc::channel();
                self.bg_rx = Some(rx);
                std::thread::spawn(move || {
                    let res = run_on_demand_optimizer_via_winhttp(&dir, false, |_, _| {});
                    let _ = tx.send(BgMsg::OptDone(res));
                });
                self.redraw();
            }
            SetupAct::StartInstall(quick) => {
                if self.busy {
                    return;
                }
                self.busy = true;
                self.finished_ok = false;
                self.step = 3;
                self.progress_pct = 0;
                self.logs.clear();
                self.logs
                    .push(format!("[0%] Iniciando instalación AuraOS v{}...", TARGET_VERSION));
                self.headline = format!("Instalando AuraOS v{}...", TARGET_VERSION);
                let mut opts = self.opts.clone();
                if quick {
                    opts.run_optimizer_opt_in = false;
                    opts.launch_after = true;
                }
                let (tx, rx) = mpsc::channel();
                self.bg_rx = Some(rx);
                std::thread::spawn(move || {
                    let tx_p = tx.clone();
                    let res = perform_install(&opts, |pct, msg| {
                        let _ = tx_p.send(BgMsg::Progress(pct, msg.to_string()));
                    });
                    let _ = tx.send(BgMsg::Done(res));
                });
                self.redraw();
            }
            SetupAct::RunUninstall => {
                if self.busy {
                    return;
                }
                self.busy = true;
                self.step = 3;
                self.progress_pct = 20;
                self.logs.clear();
                self.headline = "Desinstalando AuraOS y restaurando Windows...".into();
                self.logs.push("[20%] Deteniendo procesos y restaurando escritorio...".into());
                let dir = self.opts.install_dir.clone();
                let (tx, rx) = mpsc::channel();
                self.bg_rx = Some(rx);
                std::thread::spawn(move || {
                    perform_uninstall(&dir, false);
                    let _ = tx.send(BgMsg::Uninstalled);
                });
                self.redraw();
            }
            SetupAct::OpenAuraShell => {
                let exe = self.opts.install_dir.join("AuraShell.exe");
                if exe.exists() {
                    const DETACHED_PROCESS: u32 = 0x0000_0008;
                    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
                    let _ = std::process::Command::new(&exe)
                        .current_dir(&self.opts.install_dir)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
                        .spawn();
                }
            }
        }
    }

    fn poll_bg(&mut self) {
        let Some(rx) = self.bg_rx.take() else {
            return;
        };
        let mut changed = false;
        let mut keep_rx = true;
        while let Ok(msg) = rx.try_recv() {
            changed = true;
            match msg {
                BgMsg::Progress(pct, text) => {
                    self.progress_pct = pct;
                    self.headline = text.clone();
                    self.logs.push(format!("[{}%] {}", pct, text));
                }
                BgMsg::Done(res) => {
                    self.busy = false;
                    keep_rx = false;
                    match res {
                        Ok(summary) => {
                            self.finished_ok = true;
                            self.progress_pct = 100;
                            self.headline = summary.clone();
                            self.logs.push(format!("[OK] {}", summary));
                            self.is_installed = true;
                            self.installed_ver = Some(self.avail_ver.clone());
                            self.install_state = load_install_state(&self.opts.install_dir);
                        }
                        Err(e) => {
                            self.finished_ok = false;
                            self.headline = format!("Error: {}", e);
                            self.logs.push(format!("[ERROR] {}", e));
                        }
                    }
                }
                BgMsg::OptDone(res) => {
                    self.busy = false;
                    keep_rx = false;
                    if res.is_ok() {
                        self.install_state = load_install_state(&self.opts.install_dir);
                        self.opts.run_optimizer_opt_in = false;
                    }
                }
                BgMsg::Uninstalled => {
                    self.busy = false;
                    keep_rx = false;
                    self.uninstalled_clean = true;
                    self.is_installed = false;
                    self.finished_ok = false;
                    self.progress_pct = 100;
                    self.headline = "AuraOS desinstalado y Windows restaurado correctamente.".into();
                    self.logs
                        .push("[OK] Desinstalación limpia completada.".into());
                }
            }
        }
        if keep_rx {
            self.bg_rx = Some(rx);
        }
        if changed {
            self.redraw();
        }
    }
}

struct RenderSnap {
    w: f32,
    h: f32,
    hw: HardwareProfile,
    opts: InstallOptions,
    install_state: InstallStateRecord,
    is_installed: bool,
    installed_ver: Option<String>,
    avail_ver: String,
    step: usize,
    busy: bool,
    finished_ok: bool,
    uninstalled_clean: bool,
    progress_pct: i32,
    headline: String,
    logs: Vec<String>,
    log_scroll: usize,
    hovered_id: Option<String>,
}

fn render_setup_ui(ctx: &mut DrawCtx<'_>, s: &RenderSnap, hits: &mut Vec<Hit>) {
    let pal = theme::pal();
    let full = Rect::new(0.0, 0.0, s.w, s.h);
    ctx.fill_card(full, 18.0, pal.canvas, pal.border_strong);

    // Header
    ctx.draw_text(
        "AuraOS",
        Rect::new(24.0, 14.0, 120.0, 28.0),
        TextStyle::Title22Bold,
        pal.text_primary,
    );
    let badge_text = if !s.is_installed {
        format!("Nueva · v{}", s.avail_ver)
    } else if s.installed_ver.as_deref() != Some(s.avail_ver.as_str()) {
        format!("Actualización · v{}", s.avail_ver)
    } else {
        format!("Instalado · v{}", s.avail_ver)
    };
    let badge_bg = if s.is_installed { theme::EMERALD } else { pal.accent };
    let badge_r = Rect::new(118.0, 17.0, 148.0, 22.0);
    ctx.fill_rrect(badge_r, 8.0, theme::with_alpha(badge_bg, 0.24));
    ctx.stroke_rrect(badge_r, 8.0, badge_bg, 1.0);
    ctx.draw_text_center(&badge_text, badge_r, TextStyle::Small10Bold, pal.text_primary);
    ctx.draw_text(
        "Instalador Nativo 100% Pure Rust · Direct2D + Adaptación de Hardware",
        Rect::new(24.0, 44.0, s.w - 140.0, 18.0),
        TextStyle::Small10Med,
        pal.text_tertiary,
    );

    // Traffic lights top-right
    let tl_y = 26.0;
    let close_x = s.w - 28.0;
    let min_x = s.w - 50.0;
    ctx.fill_circle(close_x, tl_y, 7.0, theme::CORAL);
    ctx.fill_circle(min_x, tl_y, 7.0, theme::AMBER);
    hits.push(Hit {
        id: "tl_close".into(),
        rect: Rect::new(close_x - 10.0, tl_y - 10.0, 20.0, 20.0),
        act: SetupAct::Close,
    });
    hits.push(Hit {
        id: "tl_min".into(),
        rect: Rect::new(min_x - 10.0, tl_y - 10.0, 20.0, 20.0),
        act: SetupAct::Minimize,
    });

    // 4-step stepper bar
    let pad = 24.0;
    let cw = s.w - pad * 2.0;
    let step_labels = [
        "1. Diagnóstico PC",
        "2. Suite y Módulos",
        "3. Integración",
        "4. Instalación",
    ];
    let sw = (cw - 18.0) / 4.0;
    for (i, lbl) in step_labels.iter().enumerate() {
        let r = Rect::new(pad + i as f32 * (sw + 6.0), 74.0, sw, 30.0);
        let active = i == s.step;
        let done = i < s.step || (s.step == 3 && s.finished_ok);
        let bg = if active {
            theme::with_alpha(pal.accent, 0.25)
        } else if done {
            theme::with_alpha(theme::EMERALD, 0.16)
        } else {
            pal.surface
        };
        let border = if active {
            pal.accent
        } else if done {
            theme::EMERALD
        } else {
            pal.border
        };
        ctx.fill_card(r, 9.0, bg, border);
        let txt = if done {
            format!("✓ {}", lbl)
        } else {
            (*lbl).to_string()
        };
        ctx.draw_text_center(
            &txt,
            r,
            TextStyle::Small10Bold,
            if active || done {
                pal.text_primary
            } else {
                pal.text_tertiary
            },
        );
        if !s.busy && i < 3 {
            hits.push(Hit {
                id: format!("step_{}", i),
                rect: r,
                act: SetupAct::GoStep(i),
            });
        }
    }

    let body_y = 116.0;
    match s.step {
        0 => render_step1_hw(ctx, s, pad, body_y, cw, hits),
        1 => render_step2_modules(ctx, s, pad, body_y, cw, hits),
        2 => render_step3_integration(ctx, s, pad, body_y, cw, hits),
        _ => render_step4_progress(ctx, s, pad, body_y, cw),
    }

    // Footer buttons
    let fy = s.h - 54.0;
    if s.step == 0 && s.is_installed {
        let r = Rect::new(pad, fy, 122.0, 36.0);
        draw_btn(
            ctx,
            r,
            "Desinstalar",
            theme::CORAL_BG,
            theme::CORAL,
            s.hovered_id.as_deref() == Some("btn_uninst"),
        );
        hits.push(Hit {
            id: "btn_uninst".into(),
            rect: r,
            act: SetupAct::RunUninstall,
        });
    } else if s.step > 0 && s.step < 3 && !s.busy {
        let r = Rect::new(pad, fy, 108.0, 36.0);
        draw_btn(
            ctx,
            r,
            "← Atrás",
            pal.card_bg,
            pal.border_strong,
            s.hovered_id.as_deref() == Some("btn_back"),
        );
        hits.push(Hit {
            id: "btn_back".into(),
            rect: r,
            act: SetupAct::GoStep(s.step - 1),
        });
    }

    match s.step {
        0 => {
            let r_q = Rect::new(s.w - pad - 374.0, fy, 180.0, 36.0);
            let q_lbl = if s.is_installed {
                "Actualización rápida"
            } else {
                "Instalación rápida"
            };
            draw_btn(
                ctx,
                r_q,
                q_lbl,
                theme::with_alpha(theme::EMERALD, 0.22),
                theme::EMERALD,
                s.hovered_id.as_deref() == Some("btn_quick"),
            );
            hits.push(Hit {
                id: "btn_quick".into(),
                rect: r_q,
                act: SetupAct::StartInstall(true),
            });

            let r_n = Rect::new(s.w - pad - 184.0, fy, 184.0, 36.0);
            draw_btn(
                ctx,
                r_n,
                "Personalizar →",
                pal.accent,
                pal.accent_light,
                s.hovered_id.as_deref() == Some("btn_next0"),
            );
            hits.push(Hit {
                id: "btn_next0".into(),
                rect: r_n,
                act: SetupAct::GoStep(1),
            });
        }
        1 => {
            let r_n = Rect::new(s.w - pad - 208.0, fy, 208.0, 36.0);
            draw_btn(
                ctx,
                r_n,
                "Siguiente: Integración →",
                pal.accent,
                pal.accent_light,
                s.hovered_id.as_deref() == Some("btn_next1"),
            );
            hits.push(Hit {
                id: "btn_next1".into(),
                rect: r_n,
                act: SetupAct::GoStep(2),
            });
        }
        2 => {
            let lbl = if s.is_installed {
                "Aplicar y Actualizar".to_string()
            } else {
                format!("Instalar AuraOS v{}", s.avail_ver)
            };
            let r_go = Rect::new(s.w - pad - 210.0, fy, 210.0, 36.0);
            draw_btn(
                ctx,
                r_go,
                &lbl,
                pal.accent,
                pal.accent_light,
                s.hovered_id.as_deref() == Some("btn_install"),
            );
            hits.push(Hit {
                id: "btn_install".into(),
                rect: r_go,
                act: SetupAct::StartInstall(false),
            });
        }
        _ => {
            if s.finished_ok {
                let r_open = Rect::new(s.w - pad - 266.0, fy, 146.0, 36.0);
                draw_btn(
                    ctx,
                    r_open,
                    "Abrir AuraOS",
                    theme::with_alpha(theme::EMERALD, 0.25),
                    theme::EMERALD,
                    s.hovered_id.as_deref() == Some("btn_open"),
                );
                hits.push(Hit {
                    id: "btn_open".into(),
                    rect: r_open,
                    act: SetupAct::OpenAuraShell,
                });
            }
            let r_close = Rect::new(s.w - pad - 110.0, fy, 110.0, 36.0);
            draw_btn(
                ctx,
                r_close,
                if s.busy { "Instalando..." } else { "Cerrar" },
                pal.card_bg,
                pal.border_strong,
                s.hovered_id.as_deref() == Some("btn_close"),
            );
            hits.push(Hit {
                id: "btn_close".into(),
                rect: r_close,
                act: SetupAct::Close,
            });
        }
    }
}

fn draw_btn(
    ctx: &mut DrawCtx<'_>,
    r: Rect,
    text: &str,
    bg: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    border: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    hovered: bool,
) {
    let pal = theme::pal();
    let fill = if hovered { theme::with_alpha(border, 0.42) } else { bg };
    ctx.fill_card(r, 10.0, fill, border);
    ctx.draw_text_center(text, r, TextStyle::Body11Med, pal.text_primary);
}

fn render_step1_hw(
    ctx: &mut DrawCtx<'_>,
    s: &RenderSnap,
    x: f32,
    mut y: f32,
    w: f32,
    hits: &mut Vec<Hit>,
) {
    let pal = theme::pal();
    let info_r = Rect::new(x, y, w, 62.0);
    ctx.fill_card(info_r, 12.0, pal.card_bg, pal.border);
    let col_w = (w - 28.0) / 3.0;
    let inst_lbl = s
        .installed_ver
        .as_deref()
        .map(|v| format!("v{}", v))
        .unwrap_or_else(|| {
            if s.is_installed {
                "Instalada".into()
            } else {
                "Sin instalar".into()
            }
        });
    let cells = [
        ("INSTALADA", inst_lbl),
        ("DESTINO (--install-dir)", s.opts.install_dir.to_string_lossy().to_string()),
        ("SISTEMA", s.hw.windows_label.clone()),
    ];
    for (i, (lbl, val)) in cells.iter().enumerate() {
        let cx = x + 14.0 + i as f32 * col_w;
        ctx.draw_text(
            lbl,
            Rect::new(cx, y + 10.0, col_w - 8.0, 14.0),
            TextStyle::Small9Reg,
            pal.text_tertiary,
        );
        ctx.draw_text(
            val,
            Rect::new(cx, y + 28.0, col_w - 8.0, 20.0),
            TextStyle::Body11Med,
            pal.text_primary,
        );
    }
    y += 72.0;

    let hw_r = Rect::new(x, y, w, 174.0);
    ctx.fill_card(hw_r, 12.0, pal.card_bg, pal.border);
    ctx.draw_text(
        "ESCÁNER DE HARDWARE",
        Rect::new(x + 14.0, y + 10.0, 220.0, 16.0),
        TextStyle::Small10Bold,
        pal.accent_light,
    );
    let form_lbl = if s.hw.is_laptop {
        format!("Laptop · Batería {}%", s.hw.battery_pct)
    } else {
        "PC de Escritorio".into()
    };
    ctx.draw_text_right(
        &form_lbl,
        Rect::new(x + w - 210.0, y + 10.0, 196.0, 16.0),
        TextStyle::Small10Bold,
        theme::EMERALD,
    );

    let tiles = [
        (
            "PROCESADOR",
            s.hw.cpu_name.clone(),
            format!(
                "{} hilos{}",
                s.hw.logical_cores,
                if s.hw.cpu_mhz > 0 {
                    format!(" · {:.2} GHz", s.hw.cpu_mhz as f64 / 1000.0)
                } else {
                    String::new()
                }
            ),
        ),
        (
            "MEMORIA RAM",
            format!("{:.1} GB Totales", s.hw.total_ram_gb),
            format!("{:.1} GB libres", s.hw.available_ram_gb),
        ),
        (
            "GPU",
            s.hw.gpu_name.clone(),
            if s.hw.has_dedicated_gpu {
                format!("Dedicada · {:.1} GB VRAM", s.hw.gpu_vram_gb)
            } else {
                "Integrada".into()
            },
        ),
        (
            "PANTALLA",
            format!("{}×{} @ {} Hz", s.hw.screen_w, s.hw.screen_h, s.hw.refresh_hz),
            format!("{} monitor(es)", s.hw.monitor_count),
        ),
        (
            "DISCO LIBRE",
            format!("{:.1} GB libres", s.hw.free_disk_gb),
            "AuraOS ocupa ~28 MB".into(),
        ),
        (
            "CONFLICTOS",
            if s.hw.external_wallpaper_active {
                "Wallpaper Engine activo".into()
            } else {
                "Sin conflictos".into()
            },
            "Listo para AuraWallpaper".into(),
        ),
    ];
    let tw = (w - 40.0) / 3.0;
    for (idx, (lbl, val, sub)) in tiles.iter().enumerate() {
        let col = (idx % 3) as f32;
        let row = (idx / 3) as f32;
        let tr = Rect::new(x + 14.0 + col * (tw + 6.0), y + 34.0 + row * 64.0, tw, 58.0);
        ctx.fill_card(tr, 9.0, pal.surface, pal.border);
        ctx.draw_text(
            lbl,
            Rect::new(tr.x + 10.0, tr.y + 6.0, tw - 18.0, 13.0),
            TextStyle::Small9Reg,
            pal.text_tertiary,
        );
        ctx.draw_text(
            val,
            Rect::new(tr.x + 10.0, tr.y + 20.0, tw - 18.0, 18.0),
            TextStyle::Body11Med,
            pal.text_primary,
        );
        ctx.draw_text(
            sub,
            Rect::new(tr.x + 10.0, tr.y + 39.0, tw - 18.0, 14.0),
            TextStyle::Small9Reg,
            pal.text_secondary,
        );
    }
    y += 184.0;

    let rec_r = Rect::new(x, y, w, 174.0);
    ctx.fill_card(rec_r, 12.0, pal.accent_tint, pal.accent_border);
    ctx.draw_text(
        "PERFIL RECOMENDADO PARA TU HARDWARE",
        Rect::new(x + 14.0, y + 10.0, w - 28.0, 16.0),
        TextStyle::Small10Bold,
        pal.accent_light,
    );
    ctx.draw_text_wrap(
        &s.hw.recommendation_summary,
        Rect::new(x + 14.0, y + 30.0, w - 28.0, 42.0),
        TextStyle::Body11Reg,
        pal.text_primary,
    );

    let tiers = [
        (
            HardwareTier::UltraGamer,
            "Ultra / Gamer",
            "60 FPS HD · Genie 120Hz · Boost",
        ),
        (
            HardwareTier::BalancedLaptop,
            "Equilibrado / Laptop",
            "Auto-pausa · Batería · Ligero",
        ),
        (
            HardwareTier::UltraLight,
            "Ultra-Ligero",
            "0% GPU · <35 MB RAM · Rápido",
        ),
    ];
    let bw = (w - 40.0) / 3.0;
    for (i, (tier, title, desc)) in tiers.iter().enumerate() {
        let tr = Rect::new(x + 14.0 + i as f32 * (bw + 6.0), y + 84.0, bw, 74.0);
        let sel = s.opts.selected_tier == *tier;
        let is_rec = s.hw.recommended_tier == *tier;
        ctx.fill_card(
            tr,
            10.0,
            if sel {
                theme::with_alpha(pal.accent, 0.28)
            } else {
                pal.surface
            },
            if sel { pal.accent } else { pal.border },
        );
        ctx.draw_text(
            title,
            Rect::new(tr.x + 10.0, tr.y + 10.0, bw - 56.0, 18.0),
            TextStyle::Body11Med,
            pal.text_primary,
        );
        if is_rec {
            let ir = Rect::new(tr.x + bw - 48.0, tr.y + 10.0, 38.0, 16.0);
            ctx.fill_rrect(ir, 5.0, theme::EMERALD);
            ctx.draw_text_center("Ideal", ir, TextStyle::Small9Reg, theme::DARK_INK);
        }
        ctx.draw_text_wrap(
            desc,
            Rect::new(tr.x + 10.0, tr.y + 34.0, bw - 20.0, 32.0),
            TextStyle::Small9Reg,
            pal.text_secondary,
        );
        hits.push(Hit {
            id: format!("tier_{}", i),
            rect: tr,
            act: SetupAct::SelectTier(*tier),
        });
    }
}

fn render_step2_modules(
    ctx: &mut DrawCtx<'_>,
    s: &RenderSnap,
    x: f32,
    y: f32,
    w: f32,
    hits: &mut Vec<Hit>,
) {
    let pal = theme::pal();
    let card = Rect::new(x, y, w, 434.0);
    ctx.fill_card(card, 12.0, pal.card_bg, pal.border);
    ctx.draw_text(
        "MÓDULOS NATIVOS DE LA SUITE (100% PURE RUST)",
        Rect::new(x + 14.0, y + 12.0, 360.0, 18.0),
        TextStyle::Small10Bold,
        pal.accent_light,
    );

    let r_all = Rect::new(x + w - 236.0, y + 8.0, 108.0, 26.0);
    draw_btn(
        ctx,
        r_all,
        "Todo",
        pal.surface,
        pal.border_strong,
        s.hovered_id.as_deref() == Some("mod_all"),
    );
    hits.push(Hit {
        id: "mod_all".into(),
        rect: r_all,
        act: SetupAct::SelectAllModules,
    });
    let r_core = Rect::new(x + w - 122.0, y + 8.0, 108.0, 26.0);
    draw_btn(
        ctx,
        r_core,
        "Solo Núcleo",
        pal.surface,
        pal.border_strong,
        s.hovered_id.as_deref() == Some("mod_core"),
    );
    hits.push(Hit {
        id: "mod_core".into(),
        rect: r_core,
        act: SetupAct::SelectCoreOnly,
    });

    let mods: &[(&str, &str, bool)] = &[
        ("AuraShell", "Escritorio, TopBar, Bloom Notch y Dock", true),
        ("AuraWallpaper", "Motor de Video 60 FPS aislado", true),
        ("AuraSettings", "Configuración nativa del sistema", true),
        ("AuraRestore", "Restauración nativa de Windows", true),
        ("AuraFiles", "Gestor de Archivos + Analizador de Disco", false),
        ("AuraTasks", "Administrador de Tareas GPU", false),
        ("AuraPDF", "Visor y editor PDF nativo (PdfCraft)", false),
        ("AuraPhotos", "Visor y editor de imágenes GPU", false),
        ("AuraPlayer", "Reproductor multimedia ligero", false),
        ("AuraNotes", "Bloc de notas y código", false),
        ("AuraShot", "Capturas y OCR WinRT", false),
        ("AuraLock", "Pantalla de bloqueo GPU", false),
        ("AuraAPK", "Lanzador de apps Android (.apk)", false),
        ("AuraSpotify", "Cliente Spotify en Rust", false),
        ("AuraMusic", "Cliente YouTube Music", false),
        ("AuraTube", "Cliente YouTube ligero", false),
    ];

    let cw = (w - 36.0) / 2.0;
    for (i, (stem, desc, req)) in mods.iter().enumerate() {
        let col = (i % 2) as f32;
        let row = (i / 2) as f32;
        let mr = Rect::new(x + 14.0 + col * (cw + 8.0), y + 44.0 + row * 47.0, cw, 41.0);
        let on = *req || s.opts.selected_modules.contains(*stem);
        let border = if on {
            if *req {
                theme::EMERALD
            } else {
                pal.accent
            }
        } else {
            pal.border
        };
        ctx.fill_card(mr, 9.0, pal.surface, border);
        ctx.draw_text(
            stem,
            Rect::new(mr.x + 10.0, mr.y + 4.0, cw - 46.0, 16.0),
            TextStyle::Body11Med,
            pal.text_primary,
        );
        ctx.draw_text(
            desc,
            Rect::new(mr.x + 10.0, tr_y(mr.y + 21.0), cw - 46.0, 14.0),
            TextStyle::Small9Reg,
            pal.text_tertiary,
        );
        let cb = Rect::new(mr.x + cw - 30.0, mr.y + 10.0, 20.0, 20.0);
        ctx.fill_card(
            cb,
            6.0,
            if on {
                if *req {
                    theme::EMERALD
                } else {
                    pal.accent
                }
            } else {
                pal.card_bg
            },
            pal.border_strong,
        );
        if on {
            ctx.draw_text_center("✓", cb, TextStyle::Small10Bold, pal.text_primary);
        }
        if !*req {
            hits.push(Hit {
                id: format!("mod_{}", stem),
                rect: mr,
                act: SetupAct::ToggleModule((*stem).to_string()),
            });
        }
    }
}

#[inline]
fn tr_y(v: f32) -> f32 {
    v
}

fn render_step3_integration(
    ctx: &mut DrawCtx<'_>,
    s: &RenderSnap,
    x: f32,
    mut y: f32,
    w: f32,
    hits: &mut Vec<Hit>,
) {
    let pal = theme::pal();
    // Strip 1: Dock / Bar / Widgets
    let strip = Rect::new(x, y, w, 68.0);
    ctx.fill_card(strip, 12.0, pal.card_bg, pal.border);
    let col_w = (w - 28.0) / 3.0;

    ctx.draw_text(
        "POSICIÓN DOCK",
        Rect::new(x + 14.0, y + 8.0, col_w, 14.0),
        TextStyle::Small9Reg,
        pal.text_tertiary,
    );
    for (i, (lbl, val)) in [("Izquierda", "Left"), ("Abajo", "Bottom")].iter().enumerate() {
        let r = Rect::new(x + 14.0 + i as f32 * 82.0, y + 28.0, 76.0, 28.0);
        let act = s.opts.dock_position.eq_ignore_ascii_case(val);
        draw_btn(
            ctx,
            r,
            lbl,
            if act { pal.accent } else { pal.surface },
            if act { pal.accent_light } else { pal.border },
            false,
        );
        hits.push(Hit {
            id: format!("dock_{}", val),
            rect: r,
            act: SetupAct::SetDock((*val).to_string()),
        });
    }

    let bx = x + 14.0 + col_w;
    ctx.draw_text(
        "ESTILO TOPBAR",
        Rect::new(bx, y + 8.0, col_w, 14.0),
        TextStyle::Small9Reg,
        pal.text_tertiary,
    );
    for (i, bs) in ["Hug", "Float", "Rect"].iter().enumerate() {
        let r = Rect::new(bx + i as f32 * 64.0, y + 28.0, 58.0, 28.0);
        let act = s.opts.bar_style.eq_ignore_ascii_case(bs);
        draw_btn(
            ctx,
            r,
            bs,
            if act { pal.accent } else { pal.surface },
            if act { pal.accent_light } else { pal.border },
            false,
        );
        hits.push(Hit {
            id: format!("bar_{}", bs),
            rect: r,
            act: SetupAct::SetBar((*bs).to_string()),
        });
    }

    let wx = x + 14.0 + col_w * 2.0;
    ctx.draw_text(
        "WIDGETS ESCRITORIO",
        Rect::new(wx, y + 8.0, col_w, 14.0),
        TextStyle::Small9Reg,
        pal.text_tertiary,
    );
    for (i, lbl) in ["Todos", "Reloj", "Off"].iter().enumerate() {
        let r = Rect::new(wx + i as f32 * 64.0, y + 28.0, 58.0, 28.0);
        let act = s.opts.widgets_preset == i as u8;
        draw_btn(
            ctx,
            r,
            lbl,
            if act { pal.accent } else { pal.surface },
            if act { pal.accent_light } else { pal.border },
            false,
        );
        hits.push(Hit {
            id: format!("wid_{}", i),
            rect: r,
            act: SetupAct::SetWidgets(i as u8),
        });
    }
    y += 78.0;

    // Toggles card
    let toggles: &[(&str, bool, SetupAct)] = &[
        (
            "Iniciar AuraOS automáticamente al encender Windows (HKCU\\Run)",
            s.opts.start_with_windows,
            SetupAct::ToggleStartWithWin,
        ),
        (
            "Ocultar barra clásica de Windows al iniciar AuraShell",
            s.opts.hide_taskbar_on_start,
            SetupAct::ToggleHideTaskbar,
        ),
        (
            "Auto-pausar video wallpaper al maximizar o jugar",
            s.opts.wallpaper_auto_pause,
            SetupAct::ToggleAutoPause,
        ),
        (
            "Crear accesos directos y asociaciones de archivos",
            s.opts.register_file_associations,
            SetupAct::ToggleShortcuts,
        ),
        (
            "Aplicar modo oscuro nativo de Windows",
            s.opts.apply_windows_dark_polish,
            SetupAct::ToggleDarkPolish,
        ),
        (
            "Abrir AuraOS automáticamente al finalizar",
            s.opts.launch_after,
            SetupAct::ToggleLaunchAfter,
        ),
    ];
    let t_card = Rect::new(x, y, w, 232.0);
    ctx.fill_card(t_card, 12.0, pal.card_bg, pal.border);
    for (i, (lbl, on, act)) in toggles.iter().enumerate() {
        let row_r = Rect::new(x + 14.0, y + 10.0 + i as f32 * 36.0, w - 28.0, 32.0);
        draw_toggle_row(ctx, row_r, lbl, *on);
        hits.push(Hit {
            id: format!("tog_{}", i),
            rect: row_r,
            act: act.clone(),
        });
    }
    y += 242.0;

    // Optional On-Demand Windows Optimization Card (WinHTTP, zero bundled .ps1!)
    let opt_card = Rect::new(x, y, w, 108.0);
    ctx.fill_card(
        opt_card,
        12.0,
        pal.accent_tint,
        if s.install_state.apb_completed {
            theme::EMERALD
        } else {
            pal.accent_border
        },
    );
    ctx.draw_text(
        "OPTIMIZADOR OPCIONAL ON-DEMAND (VÍA WINHTTP)",
        Rect::new(x + 14.0, y + 10.0, w - 160.0, 16.0),
        TextStyle::Small10Bold,
        pal.accent_light,
    );
    let man_r = Rect::new(x + w - 144.0, y + 8.0, 130.0, 26.0);
    draw_btn(
        ctx,
        man_r,
        "Abrir ahora",
        pal.surface,
        pal.border_strong,
        s.hovered_id.as_deref() == Some("btn_opt_man"),
    );
    hits.push(Hit {
        id: "btn_opt_man".into(),
        rect: man_r,
        act: SetupAct::RunOptimizerManual,
    });
    ctx.draw_text(
        "Solo se descarga y ejecuta si lo activas explícitamente (sin scripts en el repositorio).",
        Rect::new(x + 14.0, y + 32.0, w - 28.0, 18.0),
        TextStyle::Small9Reg,
        pal.text_secondary,
    );
    let opt_row = Rect::new(x + 14.0, y + 60.0, w - 28.0, 34.0);
    draw_toggle_row(
        ctx,
        opt_row,
        "Descargar y ejecutar optimizador opcional antes de instalar",
        s.opts.run_optimizer_opt_in,
    );
    hits.push(Hit {
        id: "tog_opt".into(),
        rect: opt_row,
        act: SetupAct::ToggleOptimizerOptIn,
    });
}

fn draw_toggle_row(ctx: &mut DrawCtx<'_>, r: Rect, label: &str, on: bool) {
    let pal = theme::pal();
    ctx.draw_text(
        label,
        Rect::new(r.x, r.y, r.w - 56.0, r.h),
        TextStyle::Body11Reg,
        pal.text_primary,
    );
    let track = Rect::new(r.x + r.w - 42.0, r.y + (r.h - 22.0) * 0.5, 40.0, 22.0);
    ctx.fill_card(
        track,
        11.0,
        if on { pal.accent } else { pal.surface },
        pal.border_strong,
    );
    let thumb_x = if on { track.x + 29.0 } else { track.x + 11.0 };
    ctx.fill_circle(thumb_x, track.y + 11.0, 8.0, theme::CRISP_WHITE);
}

fn render_step4_progress(ctx: &mut DrawCtx<'_>, s: &RenderSnap, x: f32, y: f32, w: f32) {
    let pal = theme::pal();
    let card = Rect::new(x, y, w, 434.0);
    ctx.fill_card(card, 12.0, pal.card_bg, pal.border);

    ctx.draw_text(
        &s.headline,
        Rect::new(x + 16.0, y + 14.0, w - 90.0, 24.0),
        TextStyle::Title14Semi,
        pal.text_primary,
    );
    ctx.draw_text_right(
        &format!("{}%", s.progress_pct),
        Rect::new(x + w - 80.0, y + 14.0, 64.0, 24.0),
        TextStyle::Title14Semi,
        pal.accent_light,
    );

    let track = Rect::new(x + 16.0, y + 48.0, w - 32.0, 12.0);
    ctx.fill_rrect(track, 6.0, pal.surface);
    let fill_w = ((s.progress_pct.clamp(0, 100) as f32 / 100.0) * track.w).max(12.0);
    let fill_col = if s.finished_ok || s.uninstalled_clean {
        theme::EMERALD
    } else if !s.busy && s.headline.starts_with("Error:") {
        theme::CORAL
    } else {
        pal.accent
    };
    ctx.fill_rrect(Rect::new(track.x, track.y, fill_w, track.h), 6.0, fill_col);

    let log_box = Rect::new(x + 16.0, y + 74.0, w - 32.0, 342.0);
    ctx.fill_card(log_box, 10.0, pal.surface, pal.border);
    let max_lines = 16usize;
    let total = s.logs.len();
    let start = total.saturating_sub(max_lines + s.log_scroll);
    let end = (start + max_lines).min(total);
    for (idx, line) in s.logs[start..end].iter().enumerate() {
        ctx.draw_text(
            line,
            Rect::new(
                log_box.x + 12.0,
                log_box.y + 10.0 + idx as f32 * 20.0,
                log_box.w - 24.0,
                18.0,
            ),
            TextStyle::Mono11Med,
            pal.text_secondary,
        );
    }
}

thread_local! {
    static SETUP_RT: std::cell::RefCell<Option<SetupRuntime>> = const { std::cell::RefCell::new(None) };
}

unsafe extern "system" fn setup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => return LRESULT(0),
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_POLL);
            PostQuitMessage(0);
            return LRESULT(0);
        }
        WM_CLOSE => {
            let busy = SETUP_RT.with(|c| c.borrow().as_ref().map(|r| r.busy).unwrap_or(false));
            if !busy {
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }
        _ => {}
    }

    let mut start_drag = false;
    let handled = SETUP_RT.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        match msg {
            WM_TIMER if wparam.0 == TIMER_POLL => {
                rt.poll_bg();
                true
            }
            WM_SIZE => {
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let nw = (rc.right - rc.left).max(200) as u32;
                let nh = (rc.bottom - rc.top).max(200) as u32;
                rt.width = nw as f32;
                rt.height = nh as f32;
                rt.surf.resize(&rt.gpu, nw, nh);
                rt.redraw();
                true
            }
            WM_MOUSEMOVE => {
                let px = (lparam.0 & 0xFFFF) as i16 as f32;
                let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                let hov = rt
                    .hits
                    .iter()
                    .rev()
                    .find(|h| h.rect.contains(px, py))
                    .map(|h| h.id.clone());
                if hov != rt.hovered_id {
                    rt.hovered_id = hov;
                    rt.redraw();
                }
                true
            }
            WM_LBUTTONDOWN => {
                let px = (lparam.0 & 0xFFFF) as i16 as f32;
                let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                if let Some(hit) = rt.hits.iter().rev().find(|h| h.rect.contains(px, py)).cloned() {
                    rt.execute(hit.act);
                } else if py < HEADER_H {
                    start_drag = true;
                }
                true
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as i16) as f32;
                if rt.step == 3 {
                    if delta > 0.0 {
                        rt.log_scroll = rt.log_scroll.saturating_add(2);
                    } else {
                        rt.log_scroll = rt.log_scroll.saturating_sub(2);
                    }
                    rt.redraw();
                }
                true
            }
            _ => false,
        }
    });

    if start_drag {
        let _ = ReleaseCapture();
        let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), LPARAM(0));
    }
    if handled {
        LRESULT(0)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

fn run_gui(install_dir: PathBuf, initial_step: usize) {
    let Ok(gpu) = GpuEngine::new() else {
        return;
    };
    let (sw, sh) = win32_shell::screen_size();
    let win_w = WIN_W as i32;
    let win_h = WIN_H as i32;
    let wx = (sw - win_w) / 2;
    let wy = ((sh - win_h) / 2).max(24);

    let hwnd = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("AuraSetup_Rust_v61");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(setup_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let title = to_wide(&format!("AuraOS v{} — Instalador Nativo Rust", TARGET_VERSION));
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            aura_window::AURA_APP_STYLE,
            wx,
            wy,
            win_w,
            win_h,
            None,
            None,
            hinst,
            None,
        )
        .unwrap_or_default()
    };
    if hwnd.is_invalid() {
        return;
    }
    aura_window::configure_frameless_dwm(hwnd);
    let Ok(surf) = WindowSurface::new(&gpu, hwnd, win_w as u32, win_h as u32) else {
        return;
    };

    let hw = scan_hardware(&install_dir);
    let is_installed = install_dir.join("AuraShell.exe").exists();
    let install_state = load_install_state(&install_dir);
    let installed_ver = read_manifest(&install_dir).map(|m| m.version);
    let avail_ver = resolve_local_source_dir(&install_dir)
        .and_then(|d| read_manifest(&d))
        .map(|m| m.version)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| TARGET_VERSION.to_string());
    let opts = build_recommended_options(&hw, &install_dir, is_installed);

    let mut rt = SetupRuntime {
        hwnd,
        gpu,
        surf,
        width: WIN_W,
        height: WIN_H,
        hw,
        opts,
        install_state,
        is_installed,
        installed_ver,
        avail_ver,
        step: initial_step.min(3),
        busy: false,
        finished_ok: false,
        uninstalled_clean: false,
        progress_pct: 0,
        headline: format!("Listo para instalar AuraOS v{}", TARGET_VERSION),
        logs: Vec::new(),
        log_scroll: 0,
        hovered_id: None,
        hits: Vec::new(),
        bg_rx: None,
    };
    rt.redraw();
    SETUP_RT.with(|c| *c.borrow_mut() = Some(rt));

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        SetTimer(hwnd, TIMER_POLL, 60, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    SETUP_RT.with(|c| *c.borrow_mut() = None);
}

fn run_capture(out_path: &Path, step: usize, install_dir: &Path) {
    let Ok(mut gpu) = GpuEngine::new() else {
        return;
    };
    let hw = scan_hardware(install_dir);
    let is_installed = install_dir.join("AuraShell.exe").exists();
    let opts = build_recommended_options(&hw, install_dir, is_installed);
    let snap = RenderSnap {
        w: WIN_W,
        h: WIN_H,
        hw,
        opts,
        install_state: load_install_state(install_dir),
        is_installed,
        installed_ver: read_manifest(install_dir).map(|m| m.version),
        avail_ver: TARGET_VERSION.to_string(),
        step: step.min(3),
        busy: false,
        finished_ok: step == 3,
        uninstalled_clean: false,
        progress_pct: if step == 3 { 100 } else { 0 },
        headline: format!("AuraOS v{} — Vista previa", TARGET_VERSION),
        logs: vec!["[100%] Paquete listo.".into()],
        log_scroll: 0,
        hovered_id: None,
    };
    if let Some(p) = out_path.parent() {
        let _ = fs::create_dir_all(p);
    }
    let _ = gpu.render_to_png(WIN_W as u32, WIN_H as u32, out_path, |ctx| {
        let mut hits = Vec::new();
        render_setup_ui(ctx, &snap, &mut hits);
    });
}

// ==================== ENTRYPOINT & CLI FLAGS ====================

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let _ = theme::load_active_palette();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut install_dir = default_install_dir();
    let mut explicit_source_dir: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        if args[i].eq_ignore_ascii_case("--install-dir") && i + 1 < args.len() {
            install_dir = PathBuf::from(&args[i + 1]);
            i += 2;
        } else if args[i].eq_ignore_ascii_case("--source-dir") && i + 1 < args.len() {
            explicit_source_dir = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else {
            i += 1;
        }
    }

    // Clean any leftover .old files from prior self-updates
    if let Ok(entries) = fs::read_dir(&install_dir) {
        for e in entries.flatten() {
            if let Some(name) = e.file_name().to_str() {
                if name.contains(".old") {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
    }

    let has_flag = |f: &str| args.iter().any(|a| a.eq_ignore_ascii_case(f));

    if has_flag("--verify-self") {
        if let Some(zip_bytes) = read_embedded_payload_zip() {
            match parse_zip_entries(&zip_bytes) {
                Ok(entries) => {
                    let has_shell = entries
                        .iter()
                        .any(|e| e.name.eq_ignore_ascii_case("AuraShell.exe"));
                    println!(
                        "AuraShell-Setup v{} | EmbeddedPayload={} ({} files)",
                        TARGET_VERSION,
                        if has_shell { "OK" } else { "NO_AURASHELL" },
                        entries.len()
                    );
                    std::process::exit(if has_shell { 0 } else { 1 });
                }
                Err(e) => {
                    eprintln!("Embedded payload corrupt: {}", e);
                    std::process::exit(1);
                }
            }
        } else if let Some(local) = resolve_local_source_dir(&install_dir) {
            println!(
                "AuraShell-Setup v{} | AdjacentSource={}",
                TARGET_VERSION,
                local.display()
            );
            return;
        } else {
            println!("AuraShell-Setup v{} | OnlineGitHubMode", TARGET_VERSION);
            return;
        }
    }

    if let Some(pos) = args.iter().position(|a| a.eq_ignore_ascii_case("--capture")) {
        let out = args
            .get(pos + 1)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("aurasetup.png"));
        let step = args
            .get(pos + 2)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        run_capture(&out, step, &install_dir);
        return;
    }

    if !win32_shell::acquire_single_instance_mutex("AuraOS_Setup_SingleInstance_v1") {
        return;
    }

    if has_flag("--configure-boot") {
        configure_instant_boot(&install_dir);
        return;
    }

    if has_flag("--remove-boot") {
        remove_instant_boot();
        return;
    }

    if has_flag("--apply-lock-policy") {
        apply_lock_policy(!has_flag("--no-uac"));
        return;
    }

    if has_flag("--remove-lock-policy") {
        remove_lock_policy(!has_flag("--no-uac"));
        return;
    }

    if has_flag("--uninstall") || has_flag("--uninstall-silent") {
        perform_uninstall(&install_dir, true);
        return;
    }

    if has_flag("--silent-update") || has_flag("--update") {
        let hw = scan_hardware(&install_dir);
        let already = install_dir.join("AuraShell.exe").exists();
        let mut opts = build_recommended_options(&hw, &install_dir, already);
        opts.is_update_mode = true;
        opts.explicit_source_dir = explicit_source_dir;
        opts.run_optimizer_opt_in = false;
        opts.launch_after = true;
        if let Err(e) = perform_install(&opts, |_, _| {}) {
            eprintln!("Silent update failed: {}", e);
            std::process::exit(1);
        }
        return;
    }

    if has_flag("--install") {
        let hw = scan_hardware(&install_dir);
        let mut opts = build_recommended_options(&hw, &install_dir, false);
        opts.explicit_source_dir = explicit_source_dir;
        opts.run_optimizer_opt_in = has_flag("--with-optimizer") || has_flag("--run-optimizer");
        opts.launch_after = false;
        match perform_install(&opts, |pct, msg| println!("[{}%] {}", pct, msg)) {
            Ok(msg) => println!("{}", msg),
            Err(e) => {
                eprintln!("Install failed: {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    run_gui(install_dir, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inflate_stored_and_fixed_huffman_blocks() {
        // Stored deflate block: BFINAL=1, BTYPE=00 -> 0x01, LEN=5, NLEN=!5, "hello"
        let stored = [0x01u8, 0x05, 0x00, 0xFA, 0xFF, b'h', b'e', b'l', b'l', b'o'];
        assert_eq!(inflate_deflate(&stored, 5).unwrap(), b"hello");

        // Fixed Huffman deflate block for "hello" (from standard RFC1951 compressor)
        // 'h'=104 (0x98), 'e'=101 (0x95), 'l'=108 (0x9C), 'l'=108, 'o'=111 (0x9F), EOB=256 (0)
        // Compressed with zlib/deflate raw: CB 48 CD C9 C9 07 00
        let fixed = [0xCB, 0x48, 0xCD, 0xC9, 0xC9, 0x07, 0x00];
        assert_eq!(inflate_deflate(&fixed, 5).unwrap(), b"hello");
    }

    #[test]
    fn zip_extractor_handles_stored_zip_and_blocks_traversal() {
        let content = b"auraos_test_payload";
        let crc = crc32(content);
        let name = b"app/test.txt";
        let mut zip = Vec::new();
        // Local header
        zip.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&crc.to_le_bytes());
        zip.extend_from_slice(&(content.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(content.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(name);
        zip.extend_from_slice(content);
        let cd_off = zip.len() as u32;
        // Central dir
        zip.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&crc.to_le_bytes());
        zip.extend_from_slice(&(content.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(content.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(name);
        let cd_size = zip.len() as u32 - cd_off;
        // EOCD
        zip.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_off.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());

        let dest = std::env::temp_dir().join("aura_setup_zip_extract_test");
        let _ = fs::remove_dir_all(&dest);
        let n = extract_zip_bytes_to_dir(&zip, &dest, true).unwrap();
        assert_eq!(n, 1);
        assert_eq!(fs::read(dest.join("test.txt")).unwrap(), content);
        let _ = fs::remove_dir_all(&dest);
    }

    #[test]
    fn patch_apb_optimizer_fixes_store_db_and_timeouts() {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        let sample_src = concat!(
            "\"WPFTweaksDisableStoreSearch\": { \"InvokeScript\": [ \"icacls \\\"$Env:LocalAppData\\\\Packages\\\\Microsoft.WindowsStore_8wekyb3d8bbwe\\\\LocalState\\\\store.db\\\" /deny *S-1-1-0:F\" ], \"UndoScript\": [ \"icacls \\\"$Env:LocalAppData\\\\Packages\\\\Microsoft.WindowsStore_8wekyb3d8bbwe\\\\LocalState\\\\store.db\\\" /grant *S-1-1-0:F\" ] }\n",
            "function Get-WinUtilGuidedTimeoutSeconds {\n",
            "    if ($Key -eq 'WPFTweaksDiskCleanup') { return 900 }\n",
            "    $entry = $sync.configs.tweaks.$Key\n",
            "    if ($Kind -in @('Service', 'Task') -or\n",
            "        ($Kind -eq 'Auto' -and ($entry.service -or $entry.scheduledTask))) { return 120 }\n",
            "    return 300\n",
            "}\n",
            "function Invoke-WinUtilGuidedStep {\n",
            "    while ($true) {\n",
            "            if ($clock.Elapsed.TotalSeconds -ge $TimeoutSeconds) {\n",
            "                $message = \"Tiempo de espera agotado en $Key ($TimeoutSeconds s). Plan interrumpido; los pasos restantes no se ejecutaron. Los cambios anteriores se conservan. Windows o un proceso externo podria seguir trabajando; espera a que termine antes de reintentar o reiniciar.\"\n",
            "                $sync.GuidedApplyInterrupted = [pscustomobject]@{ Key = $Key; TimeoutSeconds = $TimeoutSeconds; Message = $message }\n",
            "                throw [TimeoutException]::new($message)\n",
            "            }\n",
            "    }\n",
            "}\n",
            "param([ValidateRange(1, 3600)][int]$TimeoutSeconds = 300)\n",
        );
        let wrapper = format!(
            "$source = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String(@\"\n{}\n\"@))\n",
            STANDARD.encode(sample_src.as_bytes())
        );
        let patched_wrapper = String::from_utf8(patch_apb_optimizer_script(wrapper.as_bytes(), true)).unwrap();
        let s = patched_wrapper.find("FromBase64String(@\"").unwrap() + 19;
        let e = patched_wrapper[s..].find("\"@").unwrap() + s;
        let clean: String = patched_wrapper[s..e].chars().filter(|c| !c.is_whitespace()).collect();
        let decoded = String::from_utf8(STANDARD.decode(clean).unwrap()).unwrap();

        assert!(decoded.contains("if (Test-Path \\\"$Env:LocalAppData\\\\Packages\\\\Microsoft.WindowsStore_8wekyb3d8bbwe\\\\LocalState\\\\store.db\\\") { icacls"));
        assert!(decoded.contains("'WPFTweaksWindowsAI'") && decoded.contains("return 1800"));
        assert!(decoded.contains("return 240") && decoded.contains("return 600"));
        assert!(!decoded.contains("throw [TimeoutException]::new($message)"));
        assert!(decoded.contains("continuando con los pasos restantes..."));
        assert!(decoded.contains("[int]$TimeoutSeconds = 1800"));
        // Invalid/unwrapped content passes through untouched
        assert_eq!(patch_apb_optimizer_script(b"plain", false), b"plain");
    }

    #[test]
    fn self_update_skips_stale_embedded_payload() {
        assert!(should_skip_embedded_payload_for_self_update(true, true));
        assert!(!should_skip_embedded_payload_for_self_update(true, false));
        assert!(!should_skip_embedded_payload_for_self_update(false, true));
        assert!(!should_skip_embedded_payload_for_self_update(false, false));
    }
}
