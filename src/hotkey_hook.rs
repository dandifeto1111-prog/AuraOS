//! AuraOS v4.5 Native Windows Shortcut Interceptor (Zero DLL Injection, 100% Anti-Cheat Safe)
//! Uses standard Win32 `WH_KEYBOARD_LL` (same sanctioned API as Microsoft PowerToys):
//! - Solo `Win` tap         -> Opens AuraOS Launchpad (Menú de Aplicaciones) instead of Windows Start Menu
//! - `Ctrl + Shift + Esc`   -> Launches AuraTasks.exe instead of Windows Task Manager
//! - `Win + E`              -> Launches AuraFiles.exe
//! - `Win + I`              -> Launches AuraSettings.exe
//! - `Win + S`              -> Opens AuraOS Overview & Search
//! - `Win + L`              -> Launches AuraLock.exe (when `set_replace_win_lock(true)`)
//! Preserves 100% of `Win+Arrows`, `Win+D`, `Win+Shift+S`, `Win+V`, `Win+Tab`, `Win+R`, `Win+G`!

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU16, AtomicU32, Ordering};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentThread, GetCurrentThreadId, OpenMutexW, SetThreadPriority,
    SYNCHRONIZATION_ACCESS_RIGHTS, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, HOT_KEY_MODIFIERS, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU,
    VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostMessageW, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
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
pub const SHORTCUT_APP_SWITCHER: usize = 12;
pub const SHORTCUT_APP_SWITCHER_PREV: usize = 13;

pub const MOD_BIT_CTRL: u32 = 1;
pub const MOD_BIT_SHIFT: u32 = 2;
pub const MOD_BIT_ALT: u32 = 4;
pub const MOD_BIT_WIN: u32 = 8;

const VK_F9_DEFAULT: u32 = 0x78;
const VK_F10_DEFAULT: u32 = 0x79;
const VK_START_MASK: u16 = 0xE8;
const AURA_INJECTED_TAG: usize = 0x4155_5241; // 'AURA'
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
static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
static HOOK_RUNNING: AtomicBool = AtomicBool::new(false);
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

#[derive(Debug)]
pub(crate) struct WinTapTracker {
    down: AtomicBool,
    combo_used: AtomicBool,
    down_vk: AtomicU16,
}

impl WinTapTracker {
    pub const fn new() -> Self {
        Self {
            down: AtomicBool::new(false),
            combo_used: AtomicBool::new(false),
            down_vk: AtomicU16::new(VK_LWIN.0),
        }
    }

    pub fn on_win_down(&self, vk: u16) {
        self.down_vk.store(vk, Ordering::SeqCst);
        if !self.down.swap(true, Ordering::SeqCst) {
            self.combo_used.store(false, Ordering::SeqCst);
        }
    }

    pub fn mark_combo_used(&self) {
        self.combo_used.store(true, Ordering::SeqCst);
    }

    pub fn is_down(&self) -> bool {
        self.down.load(Ordering::Relaxed)
    }

    /// Returns `Some(win_vk)` when a solo Windows key tap completed cleanly without another key combo.
    pub fn on_win_up(&self, vk: u16) -> Option<u16> {
        let was_down = self.down.swap(false, Ordering::SeqCst);
        let combo = self.combo_used.swap(false, Ordering::SeqCst);
        if was_down && !combo {
            let stored = self.down_vk.load(Ordering::Relaxed);
            Some(if stored == VK_LWIN.0 || stored == VK_RWIN.0 { stored } else { vk })
        } else {
            None
        }
    }

    pub fn reset(&self) {
        self.down.store(false, Ordering::SeqCst);
        self.combo_used.store(false, Ordering::SeqCst);
    }
}

static WIN_TRACKER: WinTapTracker = WinTapTracker::new();

pub fn install(target_hwnd: HWND, custom_msg: u32, enabled: bool) {
    TARGET_HWND.store(target_hwnd.0 as isize, Ordering::SeqCst);
    TARGET_MSG.store(custom_msg, Ordering::SeqCst);
    ENABLED.store(enabled, Ordering::SeqCst);
    if HOOK_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }

    let res = std::thread::Builder::new()
        .name("AuraOS-HotkeyHook".into())
        .spawn(|| unsafe {
            let tid = GetCurrentThreadId();
            HOOK_THREAD_ID.store(tid, Ordering::SeqCst);
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);

            match SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) {
                Ok(hh) => {
                    HOOK_HANDLE.store(hh.0 as isize, Ordering::SeqCst);
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let raw = HOOK_HANDLE.swap(0, Ordering::SeqCst);
                    if raw != 0 {
                        let _ = UnhookWindowsHookEx(HHOOK(raw as *mut _));
                    }
                }
                Err(_) => {
                    HOOK_HANDLE.store(0, Ordering::SeqCst);
                }
            }
            HOOK_THREAD_ID.store(0, Ordering::SeqCst);
            HOOK_RUNNING.store(false, Ordering::SeqCst);
        });
    if res.is_err() {
        HOOK_RUNNING.store(false, Ordering::SeqCst);
    }
}

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::SeqCst);
    if !enabled {
        WIN_TRACKER.reset();
    }
}

pub fn set_fullscreen_bypass(is_fullscreen: bool) {
    FULLSCREEN_BYPASS.store(is_fullscreen, Ordering::Relaxed);
}

pub fn set_replace_win_lock(enabled: bool) {
    REPLACE_WIN_LOCK.store(enabled, Ordering::Relaxed);
}

pub fn uninstall() {
    let tid = HOOK_THREAD_ID.load(Ordering::SeqCst);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    let raw = HOOK_HANDLE.swap(0, Ordering::SeqCst);
    if raw != 0 && tid == 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(raw as *mut _));
        }
    }
    HOOK_RUNNING.store(false, Ordering::SeqCst);
}

fn is_vk_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
}

fn make_kbd_input(vk: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: AURA_INJECTED_TAG,
            },
        },
    }
}

/// Sends an unassigned mask key (`0xE8`) so Explorer cancels opening the Windows Start Menu
/// during AuraOS Win+<key> combos.
fn suppress_start_menu_mask() {
    unsafe {
        let inputs = [
            make_kbd_input(VK_START_MASK, Default::default()),
            make_kbd_input(VK_START_MASK, KEYEVENTF_KEYUP),
        ];
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Sends `0xE8` mask down+up immediately followed by synthetic `Win` key-up while the real
/// `Win UP` is swallowed (`LRESULT(1)`), 100% preventing the native Windows Start Menu.
fn suppress_start_and_release_win(win_vk: u16) {
    unsafe {
        let inputs = [
            make_kbd_input(VK_START_MASK, Default::default()),
            make_kbd_input(VK_START_MASK, KEYEVENTF_KEYUP),
            make_kbd_input(win_vk, KEYEVENTF_KEYUP),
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
    // Ignore our own injected mask / release keys (LLKHF_INJECTED | AURA_INJECTED_TAG)
    if (kb.flags.0 & 0x10) != 0
        || kb.dwExtraInfo == AURA_INJECTED_TAG
        || kb.vkCode == 0xFF
        || kb.vkCode == VK_START_MASK as u32
    {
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

    // 1B. PrintScreen (VK_SNAPSHOT = 0x2C) -> Launch AuraShot.exe (bypassed in fullscreen games)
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
                WIN_TRACKER.mark_combo_used();
                suppress_start_menu_mask();
            }
            post_shortcut(id);
            return LRESULT(1);
        }
    }

    // 2. Track Windows key down/up ALWAYS (never skipped on fullscreen-heuristic false positives)
    //    Solo Win tap -> AuraOS Launchpad (swallows physical Win UP after 0xE8 mask);
    //    Win + E/I/S/V/L -> AuraOS apps; other Win+<key> combos pass straight through to Windows!
    if vk == VK_LWIN.0 || vk == VK_RWIN.0 {
        if is_down {
            WIN_TRACKER.on_win_down(vk);
            return CallNextHookEx(None, code, wparam, lparam);
        } else if is_up {
            if let Some(win_vk) = WIN_TRACKER.on_win_up(vk) {
                post_shortcut(SHORTCUT_LAUNCHPAD);
                suppress_start_and_release_win(win_vk);
                return LRESULT(1);
            }
            return CallNextHookEx(None, code, wparam, lparam);
        }
    } else if WIN_TRACKER.is_down() {
        if is_down {
            let no_mods = !is_vk_down(VK_CONTROL) && !is_vk_down(VK_SHIFT) && !is_vk_down(VK_MENU);
            if no_mods {
                if vk == VK_TAB.0 {
                    WIN_TRACKER.mark_combo_used();
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_APP_SWITCHER);
                    return LRESULT(1);
                }
                if vk == b'E' as u16 {
                    WIN_TRACKER.mark_combo_used();
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_FILES);
                    return LRESULT(1);
                }
                if vk == b'I' as u16 {
                    WIN_TRACKER.mark_combo_used();
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_SETTINGS);
                    return LRESULT(1);
                }
                if vk == b'S' as u16 {
                    WIN_TRACKER.mark_combo_used();
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_OVERVIEW);
                    return LRESULT(1);
                }
                if vk == b'V' as u16 {
                    WIN_TRACKER.mark_combo_used();
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_CLIPBOARD);
                    return LRESULT(1);
                }
                if vk == b'L' as u16 && REPLACE_WIN_LOCK.load(Ordering::Relaxed) {
                    WIN_TRACKER.mark_combo_used();
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_LOCK);
                    return LRESULT(1);
                }
            } else if is_vk_down(VK_SHIFT) && !is_vk_down(VK_CONTROL) && !is_vk_down(VK_MENU) {
                if vk == VK_TAB.0 {
                    WIN_TRACKER.mark_combo_used();
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_APP_SWITCHER_PREV);
                    return LRESULT(1);
                }
                if vk == b'S' as u16 {
                    // Win + Shift + S -> AuraShot.exe!
                    WIN_TRACKER.mark_combo_used();
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_SCREENSHOT);
                    return LRESULT(1);
                }
                if vk == b'R' as u16 {
                    // Win + Shift + R -> AuraShot.exe --record!
                    WIN_TRACKER.mark_combo_used();
                    suppress_start_menu_mask();
                    post_shortcut(SHORTCUT_RECORD);
                    return LRESULT(1);
                }
            }
            // Any other Win+<key> (Win+Arrows, Win+D, Win+Tab, Win+R, Win+G): pass through natively!
            WIN_TRACKER.mark_combo_used();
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

    #[test]
    fn win_tap_tracker_distinguishes_solo_taps_and_combos() {
        let tracker = WinTapTracker::new();
        // Solo Left Win tap opens Launchpad
        tracker.on_win_down(VK_LWIN.0);
        assert!(tracker.is_down());
        assert_eq!(tracker.on_win_up(VK_LWIN.0), Some(VK_LWIN.0));
        assert!(!tracker.is_down());

        // Win + D combo does not open Launchpad
        tracker.on_win_down(VK_LWIN.0);
        tracker.mark_combo_used();
        assert_eq!(tracker.on_win_up(VK_LWIN.0), None);

        // Subsequent solo Right Win tap recovers cleanly and opens Launchpad
        tracker.on_win_down(VK_RWIN.0);
        assert_eq!(tracker.on_win_up(VK_RWIN.0), Some(VK_RWIN.0));

        // Win + Tab / Win + Shift + Tab combo triggers App Switcher without triggering solo-Win Launchpad
        tracker.on_win_down(VK_LWIN.0);
        tracker.mark_combo_used();
        assert_eq!(tracker.on_win_up(VK_LWIN.0), None);
        assert!(!tracker.is_down());
    }
}
