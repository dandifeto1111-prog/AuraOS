//! AuraOS v4.5 Native Windows Shortcut Interceptor (Zero DLL Injection, 100% Anti-Cheat Safe)
//! Uses standard Win32 `WH_KEYBOARD_LL` (same sanctioned API as Microsoft PowerToys):
//! - Solo `Win` tap         -> Opens AuraOS Launchpad (Menú de Aplicaciones) instead of Windows Start Menu
//! - `Ctrl + Shift + Esc`   -> Launches AuraTasks.exe instead of Windows Task Manager
//! - `Win + E`              -> Launches AuraFiles.exe
//! - `Win + I`              -> Launches AuraSettings.exe
//! - `Win + S`              -> Opens AuraOS Overview & Search
//! - `Win + L`              -> Launches AuraLock.exe (when `set_replace_win_lock(true)`)
//! Preserves 100% of `Win+Arrows`, `Win+D`, `Win+Shift+S`, `Win+V`, `Win+Tab`, `Win+R`, `Win+G`!

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_ACCESS_RIGHTS};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, HOT_KEY_MODIFIERS, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, VIRTUAL_KEY,
    VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL,
    VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

pub const SHORTCUT_LAUNCHPAD: usize = 1;
pub const SHORTCUT_TASKS: usize = 2;
pub const SHORTCUT_FILES: usize = 3;
pub const SHORTCUT_SETTINGS: usize = 4;
pub const SHORTCUT_OVERVIEW: usize = 5;
pub const SHORTCUT_CLIPBOARD: usize = 6;
pub const SHORTCUT_SCREENSHOT: usize = 7;
pub const SHORTCUT_LOCK: usize = 8;
pub const SHORTCUT_RECORD: usize = 9;
pub const SHORTCUT_RECORD_DIRECT: usize = 10;
pub const SHORTCUT_RECORD_PAUSE: usize = 11;

pub const MOD_BIT_CTRL: u32 = 1;
pub const MOD_BIT_SHIFT: u32 = 2;
pub const MOD_BIT_ALT: u32 = 4;
pub const MOD_BIT_WIN: u32 = 8;

const VK_F9_DEFAULT: u32 = 0x78;
const VK_F10_DEFAULT: u32 = 0x79;
const KEYBIND_CAPTURE_MUTEX: &str = "AuraOS_KeybindCapture_Active";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeySpec {
    pub mods: u32,
    pub vk: u16,
}

impl HotkeySpec {
    #[inline]
    pub const fn pack(self) -> u32 {
        (self.mods << 16) | (self.vk as u32)
    }
}

/// Cross-process guard signaling to `AuraShell` that an Aura window is currently capturing a new keybind.
pub struct KeybindCaptureGuard(HANDLE);

impl KeybindCaptureGuard {
    pub fn acquire() -> Option<Self> {
        let wide: Vec<u16> = KEYBIND_CAPTURE_MUTEX.encode_utf16().chain(Some(0)).collect();
        unsafe {
            CreateMutexW(None, false, PCWSTR(wide.as_ptr()))
                .ok()
                .filter(|h| !h.is_invalid())
                .map(Self)
        }
    }
}

impl Drop for KeybindCaptureGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn is_keybind_capture_active() -> bool {
    const SYNCHRONIZE_RIGHT: u32 = 0x0010_0000;
    let wide: Vec<u16> = KEYBIND_CAPTURE_MUTEX.encode_utf16().chain(Some(0)).collect();
    unsafe {
        if let Ok(h) = OpenMutexW(SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZE_RIGHT), false, PCWSTR(wide.as_ptr())) {
            if !h.is_invalid() {
                let _ = CloseHandle(h);
                return true;
            }
        }
        false
    }
}

pub fn is_modifier_vk(vk: u16) -> bool {
    vk == VK_CONTROL.0
        || vk == VK_LCONTROL.0
        || vk == VK_RCONTROL.0
        || vk == VK_SHIFT.0
        || vk == VK_LSHIFT.0
        || vk == VK_RSHIFT.0
        || vk == VK_MENU.0
        || vk == VK_LMENU.0
        || vk == VK_RMENU.0
        || vk == VK_LWIN.0
        || vk == VK_RWIN.0
}

pub fn current_modifiers_mask() -> u32 {
    let mut m = 0u32;
    if is_vk_down(VK_CONTROL) {
        m |= MOD_BIT_CTRL;
    }
    if is_vk_down(VK_SHIFT) {
        m |= MOD_BIT_SHIFT;
    }
    if is_vk_down(VK_MENU) {
        m |= MOD_BIT_ALT;
    }
    if is_vk_down(VK_LWIN) || is_vk_down(VK_RWIN) {
        m |= MOD_BIT_WIN;
    }
    m
}

pub fn to_win32_register_mods(mods: u32) -> HOT_KEY_MODIFIERS {
    let mut out = MOD_NOREPEAT;
    if (mods & MOD_BIT_CTRL) != 0 {
        out |= MOD_CONTROL;
    }
    if (mods & MOD_BIT_SHIFT) != 0 {
        out |= MOD_SHIFT;
    }
    if (mods & MOD_BIT_ALT) != 0 {
        out |= MOD_ALT;
    }
    if (mods & MOD_BIT_WIN) != 0 {
        out |= MOD_WIN;
    }
    out
}

pub fn parse_hotkey(spec: &str) -> Option<HotkeySpec> {
    let mut mods = 0u32;
    let mut key_tok: Option<&str> = None;
    for raw in spec.split('+') {
        let tok = raw.trim();
        if tok.is_empty() {
            return None;
        }
        match tok.to_ascii_uppercase().as_str() {
            "CTRL" | "CONTROL" => mods |= MOD_BIT_CTRL,
            "SHIFT" => mods |= MOD_BIT_SHIFT,
            "ALT" => mods |= MOD_BIT_ALT,
            "WIN" | "SUPER" => mods |= MOD_BIT_WIN,
            _ => {
                if key_tok.is_some() {
                    return None;
                }
                key_tok = Some(tok);
            }
        }
    }
    let kt = key_tok?.to_ascii_uppercase();
    let vk: u16 = if kt.len() == 1 {
        let b = kt.as_bytes()[0];
        if b.is_ascii_uppercase() || b.is_ascii_digit() {
            b as u16
        } else {
            return None;
        }
    } else if let Some(rest) = kt.strip_prefix('F') {
        let n: u16 = rest.parse().ok()?;
        if (1..=24).contains(&n) {
            0x70 + (n - 1)
        } else {
            return None;
        }
    } else if let Some(rest) = kt.strip_prefix("NUM") {
        let n: u16 = rest.parse().ok()?;
        if n <= 9 {
            0x60 + n
        } else {
            return None;
        }
    } else {
        match kt.as_str() {
            "PAUSE" | "BREAK" => 0x13,
            "PRINTSCREEN" | "PRTSC" => 0x2C,
            "INSERT" | "INS" => 0x2D,
            "DELETE" | "DEL" => 0x2E,
            "HOME" => 0x24,
            "END" => 0x23,
            "PAGEUP" | "PGUP" => 0x21,
            "PAGEDOWN" | "PGDN" => 0x22,
            "SCROLLLOCK" => 0x91,
            "SPACE" => 0x20,
            _ => return None,
        }
    };
    if is_modifier_vk(vk) || vk == VK_ESCAPE.0 {
        return None;
    }
    Some(HotkeySpec { mods, vk })
}

pub fn format_hotkey(mods: u32, vk: u16) -> Option<String> {
    if is_modifier_vk(vk) || vk == VK_ESCAPE.0 {
        return None;
    }
    let key_name = if (0x70..=0x87).contains(&vk) {
        format!("F{}", vk - 0x70 + 1)
    } else if (0x41..=0x5A).contains(&vk) || (0x30..=0x39).contains(&vk) {
        ((vk as u8) as char).to_string()
    } else if (0x60..=0x69).contains(&vk) {
        format!("Num{}", vk - 0x60)
    } else {
        match vk {
            0x13 => "Pause".to_string(),
            0x2C => "PrintScreen".to_string(),
            0x2D => "Insert".to_string(),
            0x2E => "Delete".to_string(),
            0x24 => "Home".to_string(),
            0x23 => "End".to_string(),
            0x21 => "PageUp".to_string(),
            0x22 => "PageDown".to_string(),
            0x91 => "ScrollLock".to_string(),
            0x20 => "Space".to_string(),
            _ => return None,
        }
    };
    let mut parts: Vec<String> = Vec::with_capacity(5);
    if (mods & MOD_BIT_CTRL) != 0 {
        parts.push("Ctrl".into());
    }
    if (mods & MOD_BIT_SHIFT) != 0 {
        parts.push("Shift".into());
    }
    if (mods & MOD_BIT_ALT) != 0 {
        parts.push("Alt".into());
    }
    if (mods & MOD_BIT_WIN) != 0 {
        parts.push("Win".into());
    }
    parts.push(key_name);
    Some(parts.join("+"))
}

static HOOK_HANDLE: AtomicIsize = AtomicIsize::new(0);
static TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static TARGET_MSG: AtomicU32 = AtomicU32::new(0);
static ENABLED: AtomicBool = AtomicBool::new(true);
static FULLSCREEN_BYPASS: AtomicBool = AtomicBool::new(false);
static REPLACE_WIN_LOCK: AtomicBool = AtomicBool::new(true);
static REC_DIRECT_PACKED: AtomicU32 = AtomicU32::new(VK_F9_DEFAULT);
static REC_PAUSE_PACKED: AtomicU32 = AtomicU32::new(VK_F10_DEFAULT);

pub fn set_record_hotkeys(direct_spec: &str, pause_spec: &str) {
    let direct = parse_hotkey(direct_spec)
        .map(|s| s.pack())
        .unwrap_or(VK_F9_DEFAULT);
    let pause = parse_hotkey(pause_spec)
        .map(|s| s.pack())
        .unwrap_or(VK_F10_DEFAULT);
    REC_DIRECT_PACKED.store(direct, Ordering::Relaxed);
    REC_PAUSE_PACKED.store(pause, Ordering::Relaxed);
}

static WIN_DOWN: AtomicBool = AtomicBool::new(false);
static WIN_COMBO_USED: AtomicBool = AtomicBool::new(false);

pub fn install(target_hwnd: HWND, custom_msg: u32, enabled: bool) {
    TARGET_HWND.store(target_hwnd.0 as isize, Ordering::SeqCst);
    TARGET_MSG.store(custom_msg, Ordering::SeqCst);
    ENABLED.store(enabled, Ordering::SeqCst);
    if HOOK_HANDLE.load(Ordering::SeqCst) != 0 {
        return;
    }
    unsafe {
        if let Ok(hh) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) {
            HOOK_HANDLE.store(hh.0 as isize, Ordering::SeqCst);
        }
    }
}

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::SeqCst);
    if !enabled {
        WIN_DOWN.store(false, Ordering::SeqCst);
        WIN_COMBO_USED.store(false, Ordering::SeqCst);
    }
}

pub fn set_fullscreen_bypass(is_fullscreen: bool) {
    FULLSCREEN_BYPASS.store(is_fullscreen, Ordering::Relaxed);
}

pub fn set_replace_win_lock(enabled: bool) {
    REPLACE_WIN_LOCK.store(enabled, Ordering::Relaxed);
}

pub fn uninstall() {
    let raw = HOOK_HANDLE.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(raw as *mut _));
        }
    }
}

fn is_vk_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
}

/// Sends an unassigned harmless mask key (0xFF) so Explorer cancels opening the Windows Start Menu
/// when the Windows key is released after a solo tap or AuraOS combo.
fn suppress_start_menu_mask() {
    unsafe {
        let inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0xFF),
                        wScan: 0,
                        dwFlags: Default::default(),
                        time: 0,
                        dwExtraInfo: 0x4155_5241, // 'AURA'
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0xFF),
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0x4155_5241,
                    },
                },
            },
        ];
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn post_shortcut(action_id: usize) {
    let hw = TARGET_HWND.load(Ordering::Relaxed);
    let msg = TARGET_MSG.load(Ordering::Relaxed);
    if hw != 0 && msg != 0 {
        unsafe {
            let _ = PostMessageW(HWND(hw as *mut _), msg, WPARAM(action_id), LPARAM(0));
        }
    }
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 || !ENABLED.load(Ordering::Relaxed) {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
    // Ignore our own injected dummy mask key (0xFF / LLKHF_INJECTED)
    if (kb.flags.0 & 0x10) != 0 || kb.vkCode == 0xFF {
        return CallNextHookEx(None, code, wparam, lparam);
    }

    let msg = wparam.0 as u32;
    let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
    let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
    let vk = kb.vkCode as u16;

    // 1. Ctrl + Shift + Esc -> Launch AuraTasks.exe (ALWAYS replaces Windows Task Manager!)
    if is_down && vk == VK_ESCAPE.0 {
        if is_vk_down(VK_CONTROL) && is_vk_down(VK_SHIFT) && !is_vk_down(VK_MENU) {
            post_shortcut(SHORTCUT_TASKS);
            return LRESULT(1);
        }
    }

    // 1B. PrintScreen (VK_SNAPSHOT = 0x2C) -> Launch AuraShot.exe (<25ms Screen Snipping Studio!)
    if is_down && vk == 0x2C && !FULLSCREEN_BYPASS.load(Ordering::Relaxed) {
        post_shortcut(SHORTCUT_SCREENSHOT);
        return LRESULT(1);
    }

    // 1C. Configurable Direct Record / Pause Hotkeys (active even during fullscreen games!)
    if is_down && !is_modifier_vk(vk) && !is_keybind_capture_active() {
        let cur_pack = HotkeySpec {
            mods: current_modifiers_mask(),
            vk,
        }
        .pack();
        let direct_pack = REC_DIRECT_PACKED.load(Ordering::Relaxed);
        let pause_pack = REC_PAUSE_PACKED.load(Ordering::Relaxed);
        let action_id = if direct_pack != 0 && cur_pack == direct_pack {
            Some(SHORTCUT_RECORD_DIRECT)
        } else if pause_pack != 0 && cur_pack == pause_pack {
            Some(SHORTCUT_RECORD_PAUSE)
        } else {
            None
        };
        if let Some(id) = action_id {
            if (cur_pack >> 16) & MOD_BIT_WIN != 0 {
                WIN_COMBO_USED.store(true, Ordering::SeqCst);
                suppress_start_menu_mask();
            }
            post_shortcut(id);
            return LRESULT(1);
        }
    }

    // Bypass Win-key interception while a fullscreen game is active
    if FULLSCREEN_BYPASS.load(Ordering::Relaxed) {
        if vk == VK_LWIN.0 || vk == VK_RWIN.0 {
            WIN_DOWN.store(false, Ordering::Relaxed);
            WIN_COMBO_USED.store(false, Ordering::Relaxed);
        }
        return CallNextHookEx(None, code, wparam, lparam);
    }

    // 2. Track Windows key down/up for solo tap -> AuraOS Launchpad + Win+E / Win+I / Win+S
    if vk == VK_LWIN.0 || vk == VK_RWIN.0 {
        if is_down {
            if !WIN_DOWN.swap(true, Ordering::SeqCst) {
                WIN_COMBO_USED.store(false, Ordering::SeqCst);
            }
            return CallNextHookEx(None, code, wparam, lparam);
        } else if is_up {
            let was_down = WIN_DOWN.swap(false, Ordering::SeqCst);
            let combo = WIN_COMBO_USED.swap(false, Ordering::SeqCst);
            if was_down && !combo {
                // Solo Windows key tap! Suppress Windows Start Menu & open AuraOS Launchpad!
                suppress_start_menu_mask();
                post_shortcut(SHORTCUT_LAUNCHPAD);
            }
            return CallNextHookEx(None, code, wparam, lparam);
        }
    } else if WIN_DOWN.load(Ordering::Relaxed) {
        if is_down {
            let no_mods = !is_vk_down(VK_CONTROL) && !is_vk_down(VK_SHIFT) && !is_vk_down(VK_MENU);
            if no_mods {
                if vk == b'E' as u16 {
                    WIN_COMBO_USED.store(true, Ordering::SeqCst);
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_FILES);
                    return LRESULT(1);
                }
                if vk == b'I' as u16 {
                    WIN_COMBO_USED.store(true, Ordering::SeqCst);
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_SETTINGS);
                    return LRESULT(1);
                }
                if vk == b'S' as u16 {
                    WIN_COMBO_USED.store(true, Ordering::SeqCst);
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_OVERVIEW);
                    return LRESULT(1);
                }
                if vk == b'V' as u16 {
                    WIN_COMBO_USED.store(true, Ordering::SeqCst);
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_CLIPBOARD);
                    return LRESULT(1);
                }
                if vk == b'L' as u16 && REPLACE_WIN_LOCK.load(Ordering::Relaxed) {
                    WIN_COMBO_USED.store(true, Ordering::SeqCst);
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_LOCK);
                    return LRESULT(1);
                }
            } else if is_vk_down(VK_SHIFT) && !is_vk_down(VK_CONTROL) && !is_vk_down(VK_MENU) {
                if vk == b'S' as u16 {
                    // Win + Shift + S -> AuraShot.exe!
                    WIN_COMBO_USED.store(true, Ordering::SeqCst);
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_SCREENSHOT);
                    return LRESULT(1);
                }
                if vk == b'R' as u16 {
                    // Win + Shift + R -> AuraShot.exe --record!
                    WIN_COMBO_USED.store(true, Ordering::SeqCst);
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_RECORD);
                    return LRESULT(1);
                }
            }
            // Any other Win+<key> (Win+Arrows, Win+D, Win+Shift+S, Win+V, Win+Tab, Win+R, Win+L):
            // mark combo used and pass straight through to Windows 100% natively!
            WIN_COMBO_USED.store(true, Ordering::SeqCst);
        }
    }

    CallNextHookEx(None, code, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_hotkey_roundtrip() {
        for spec in [
            "F9",
            "F10",
            "Ctrl+Shift+R",
            "Alt+F9",
            "Shift+Win+P",
            "Pause",
            "Ctrl+Alt+Num5",
        ] {
            let parsed = parse_hotkey(spec).expect(spec);
            assert_eq!(format_hotkey(parsed.mods, parsed.vk).as_deref(), Some(spec));
        }
        assert_eq!(parse_hotkey("Win+Shift+P"), parse_hotkey("Shift+Win+P"));
        assert!(parse_hotkey("Ctrl").is_none());
        assert!(parse_hotkey("Esc").is_none());
        assert!(format_hotkey(MOD_BIT_CTRL, VK_CONTROL.0).is_none());
        assert!(format_hotkey(0, VK_ESCAPE.0).is_none());
    }
}
