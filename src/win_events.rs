//! AuraOS Zero-Injection Win32 Window Event Watcher & Foreground Snapshot Ring-Cache
//! - Uses `SetWinEventHook` with `WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS` (100% Riot-Vanguard /
//!   anti-cheat safe: zero DLL injection, zero API hooking in foreign processes).
//! - Hooks `EVENT_SYSTEM_FOREGROUND`, `EVENT_SYSTEM_MINIMIZESTART`, `EVENT_SYSTEM_MINIMIZEEND`,
//!   `EVENT_OBJECT_DESTROY`, `EVENT_OBJECT_SHOW`, and `EVENT_OBJECT_HIDE` in 3 narrow event ranges.
//! - Wakes `AuraShell`'s message loop immediately via `PostMessageW` (zero 260ms polling lag).
//! - Maintains a bounded foreground snapshot ring-cache so traditional Windows minimize/close clicks
//!   already have a crisp pre-captured frame ready for Genie & Close animations.

use crate::genie::{capture_window_bgra, set_dwm_transitions_disabled};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, PostMessageW, GA_ROOT,
    GWL_EXSTYLE, GWL_STYLE, GW_OWNER, WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const EVENT_SYSTEM_MINIMIZESTART: u32 = 0x0016;
const EVENT_SYSTEM_MINIMIZEEND: u32 = 0x0017;
const EVENT_OBJECT_DESTROY: u32 = 0x8001;
const EVENT_OBJECT_SHOW: u32 = 0x8002;
const EVENT_OBJECT_HIDE: u32 = 0x8003;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;
const OBJID_WINDOW: i32 = 0;
const CHILDID_SELF: i32 = 0;

const MAX_EVENT_QUEUE: usize = 128;
const MAX_RING_SNAPSHOTS: usize = 3;
const SNAPSHOT_REFRESH_MS: u64 = 10_000;
const EVENT_COOLDOWN_MS: u64 = 420;
const CLOSE_AFTER_MIN_GUARD_MS: u64 = 650;
const AURA_SUPPRESS_MS: u64 = 750;

type WinEventProc = unsafe extern "system" fn(
    h_win_event_hook: isize,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    id_event_thread: u32,
    dwms_event_time: u32,
);

#[link(name = "user32")]
extern "system" {
    fn SetWinEventHook(
        event_min: u32,
        event_max: u32,
        hmod_win_event_proc: *mut std::ffi::c_void,
        pfn_win_event_proc: WinEventProc,
        id_process: u32,
        id_thread: u32,
        dw_flags: u32,
    ) -> isize;
    fn UnhookWinEvent(h_win_event_hook: isize) -> i32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellWinEventKind {
    Foreground,
    DesktopForeground,
    MinimizeStart,
    MinimizeEnd,
    WindowShow,
    WindowHide,
    WindowDestroy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellWinEvent {
    pub kind: ShellWinEventKind,
    pub hwnd: isize,
}

#[derive(Clone)]
pub struct WindowSnapshot {
    pub hwnd: isize,
    pub rect: RECT,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub captured_at: Instant,
}

struct SharedHookState {
    queue: VecDeque<ShellWinEvent>,
    ignored: HashSet<isize>,
    suppressed_until: HashMap<isize, Instant>,
}

static HOOK_STATE: Mutex<Option<SharedHookState>> = Mutex::new(None);
static NOTIFY_HWND: AtomicIsize = AtomicIsize::new(0);
static NOTIFY_MSG: AtomicU32 = AtomicU32::new(0);
static NOTIFY_PENDING: AtomicBool = AtomicBool::new(false);
static ANIMS_ENABLED: AtomicBool = AtomicBool::new(true);

fn with_hook_state<F, R>(f: F) -> R
where
    F: FnOnce(&mut SharedHookState) -> R,
{
    let mut guard = HOOK_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(|| SharedHookState {
        queue: VecDeque::with_capacity(32),
        ignored: HashSet::new(),
        suppressed_until: HashMap::new(),
    });
    f(state)
}

/// Pure filter validating window styles, dimensions, visibility, ownership, and shell class names.
pub fn is_valid_window_metrics(
    ex_style: u32,
    style: u32,
    has_owner: bool,
    cloaked: u32,
    visible: bool,
    width: i32,
    height: i32,
    class_name: &str,
) -> bool {
    if !visible || cloaked != 0 || has_owner {
        return false;
    }
    if (style & WS_CHILD.0) != 0 {
        return false;
    }
    if (ex_style & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0)) != 0 {
        return false;
    }
    if width < 160 || height < 120 {
        return false;
    }
    !matches!(
        class_name,
        "Progman"
            | "WorkerW"
            | "SHELLDLL_DefView"
            | "SysListView32"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "ForegroundStaging"
            | "ApplicationManager_DesktopShellWindow"
            | "MultitaskingViewFrame"
            | "Windows.UI.Core.CoreWindow"
            | "Xaml_WindowedPopupClass"
            | "PopupHost"
            | "SysShadow"
            | "#32768"
            | "tooltips_class32"
            | "TaskListThumbnailWnd"
            | "AuraGenieOverlay_v51"
            | "AuraWindowAnimOverlay_v1"
    )
}

fn is_animatable_user_window(hwnd: HWND, allow_invisible_or_iconic: bool) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return false;
        }
        if GetAncestor(hwnd, GA_ROOT) != hwnd {
            return false;
        }

        let visible = if allow_invisible_or_iconic {
            true
        } else {
            IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool()
        };
        if !visible {
            return false;
        }

        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let has_owner = GetWindow(hwnd, GW_OWNER).map(|h| !h.is_invalid()).unwrap_or(false);

        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        );

        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return false;
        }
        let (w, h) = if allow_invisible_or_iconic && rc.left <= -10000 {
            (640, 480)
        } else {
            (rc.right - rc.left, rc.bottom - rc.top)
        };

        let mut cls_buf = [0u16; 128];
        let clen = GetClassNameW(hwnd, &mut cls_buf);
        let cls = String::from_utf16_lossy(&cls_buf[..clen as usize]);

        is_valid_window_metrics(ex_style, style, has_owner, cloaked, visible, w, h, &cls)
    }
}

unsafe extern "system" fn win_event_proc(
    _h_win_event_hook: isize,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    if id_object != OBJID_WINDOW || id_child != CHILDID_SELF || hwnd.is_invalid() {
        return;
    }

    let kind = match event {
        EVENT_SYSTEM_FOREGROUND => ShellWinEventKind::Foreground,
        EVENT_SYSTEM_MINIMIZESTART => ShellWinEventKind::MinimizeStart,
        EVENT_SYSTEM_MINIMIZEEND => ShellWinEventKind::MinimizeEnd,
        EVENT_OBJECT_SHOW => ShellWinEventKind::WindowShow,
        EVENT_OBJECT_HIDE => ShellWinEventKind::WindowHide,
        EVENT_OBJECT_DESTROY => ShellWinEventKind::WindowDestroy,
        _ => return,
    };

    let raw = hwnd.0 as isize;
    if raw == 0 {
        return;
    }

    let now = Instant::now();
    let skip = with_hook_state(|st| {
        if st.ignored.contains(&raw) {
            return true;
        }
        if let Some(&until) = st.suppressed_until.get(&raw) {
            if now < until && kind != ShellWinEventKind::Foreground {
                return true;
            }
        }
        false
    });
    if skip {
        return;
    }

    // Suppress Windows' native DWM minimize transition immediately when a user clicks
    // a non-suppressed window's traditional minimize button (only while animations are active).
    if kind == ShellWinEventKind::MinimizeStart
        && ANIMS_ENABLED.load(Ordering::Relaxed)
        && is_animatable_user_window(hwnd, true)
    {
        set_dwm_transitions_disabled(hwnd, true);
    }

    with_hook_state(|st| {
        if st.queue.len() >= MAX_EVENT_QUEUE {
            st.queue.pop_front();
        }
        st.queue.push_back(ShellWinEvent { kind, hwnd: raw });
    });

    let target_hw = NOTIFY_HWND.load(Ordering::Relaxed);
    let target_msg = NOTIFY_MSG.load(Ordering::Relaxed);
    if target_hw != 0 && target_msg != 0 && !NOTIFY_PENDING.swap(true, Ordering::AcqRel) {
        let _ = PostMessageW(HWND(target_hw as *mut _), target_msg, WPARAM(0), LPARAM(0));
    }
}

pub struct WinEventWatcher {
    hooks: Vec<isize>,
    snapshots: Vec<WindowSnapshot>,
    recent_cooldowns: HashMap<(isize, u8), Instant>,
    last_fg_check: Instant,
}

impl WinEventWatcher {
    pub fn new() -> Self {
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
        ];
        let mut hooks = Vec::with_capacity(ranges.len());
        unsafe {
            for (min_ev, max_ev) in ranges {
                let h = SetWinEventHook(
                    min_ev,
                    max_ev,
                    std::ptr::null_mut(),
                    win_event_proc,
                    0,
                    0,
                    flags,
                );
                if h != 0 {
                    hooks.push(h);
                }
            }
        }

        Self {
            hooks,
            snapshots: Vec::with_capacity(MAX_RING_SNAPSHOTS),
            recent_cooldowns: HashMap::new(),
            last_fg_check: Instant::now() - Duration::from_secs(2),
        }
    }

    pub fn is_active(&self) -> bool {
        !self.hooks.is_empty()
    }

    /// Configures a Win32 HWND + message ID to wake immediately whenever a hook event is queued.
    pub fn set_notify_target(&mut self, hwnd: isize, msg: u32) {
        NOTIFY_HWND.store(hwnd, Ordering::Relaxed);
        NOTIFY_MSG.store(msg, Ordering::Relaxed);
        NOTIFY_PENDING.store(false, Ordering::Release);
    }

    /// Controls whether `MinimizeStart` pre-suppresses DWM native transitions inside the hook callback.
    pub fn set_animations_enabled(&mut self, enabled: bool) {
        ANIMS_ENABLED.store(enabled, Ordering::Relaxed);
    }

    pub fn register_ignored_hwnd(&mut self, hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        with_hook_state(|st| {
            st.ignored.insert(hwnd);
        });
    }

    /// Suppresses re-entrant hook events for `hwnd` briefly when AuraOS triggers an animation itself.
    pub fn mark_aura_animating(&mut self, hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        let until = Instant::now() + Duration::from_millis(AURA_SUPPRESS_MS);
        with_hook_state(|st| {
            st.suppressed_until.insert(hwnd, until);
        });
    }

    pub fn has_snapshot(&self, hwnd: isize) -> bool {
        self.snapshots.iter().any(|s| s.hwnd == hwnd)
    }

    pub fn get_snapshot(&self, hwnd: isize) -> Option<(RECT, u32, u32, Vec<u8>)> {
        self.snapshots
            .iter()
            .find(|s| s.hwnd == hwnd)
            .map(|s| (s.rect, s.width, s.height, s.bgra.clone()))
    }

    pub fn take_snapshot(&mut self, hwnd: isize) -> Option<(RECT, u32, u32, Vec<u8>)> {
        let pos = self.snapshots.iter().position(|s| s.hwnd == hwnd)?;
        let s = self.snapshots.remove(pos);
        Some((s.rect, s.width, s.height, s.bgra))
    }

    pub fn cache_snapshot(&mut self, hwnd_raw: isize) -> bool {
        if hwnd_raw == 0 || !ANIMS_ENABLED.load(Ordering::Relaxed) {
            return false;
        }
        let hw = HWND(hwnd_raw as *mut _);
        if !is_animatable_user_window(hw, false) {
            return false;
        }
        let mut rc = RECT::default();
        if unsafe { GetWindowRect(hw, &mut rc).is_err() } {
            return false;
        }
        let Some((w, h, bgra)) = capture_window_bgra(hw, rc) else {
            return false;
        };

        self.snapshots.retain(|s| s.hwnd != hwnd_raw);
        if self.snapshots.len() >= MAX_RING_SNAPSHOTS {
            self.snapshots.remove(0);
        }
        self.snapshots.push(WindowSnapshot {
            hwnd: hwnd_raw,
            rect: rc,
            width: w,
            height: h,
            bgra,
            captured_at: Instant::now(),
        });
        true
    }

    /// Releases cached BGRA buffers for closed windows or snapshots older than 45s.
    pub fn prune_stale_snapshots(&mut self) {
        let now = Instant::now();
        self.snapshots.retain(|s| {
            let alive = unsafe { IsWindow(HWND(s.hwnd as *mut _)).as_bool() };
            alive && now.duration_since(s.captured_at) < Duration::from_secs(45)
        });
    }

    /// Periodically captures or refreshes the current foreground user window in the ring cache.
    pub fn refresh_foreground_snapshot(&mut self) {
        if !ANIMS_ENABLED.load(Ordering::Relaxed) {
            return;
        }
        let now = Instant::now();
        if now.duration_since(self.last_fg_check) < Duration::from_millis(2500) {
            return;
        }
        self.last_fg_check = now;

        let fg = unsafe { GetForegroundWindow() };
        let fg_raw = fg.0 as isize;
        if fg_raw == 0 {
            return;
        }
        let ignored = with_hook_state(|st| st.ignored.contains(&fg_raw));
        if ignored || !is_animatable_user_window(fg, false) {
            return;
        }

        let mut rc = RECT::default();
        if unsafe { GetWindowRect(fg, &mut rc).is_err() } {
            return;
        }

        let needs_refresh = match self.snapshots.iter().find(|s| s.hwnd == fg_raw) {
            None => true,
            Some(existing) => {
                existing.rect.left != rc.left
                    || existing.rect.top != rc.top
                    || existing.rect.right != rc.right
                    || existing.rect.bottom != rc.bottom
                    || now.duration_since(existing.captured_at)
                        >= Duration::from_millis(SNAPSHOT_REFRESH_MS)
            }
        };

        if needs_refresh {
            self.cache_snapshot(fg_raw);
        }
    }

    /// Drains queued WinEvents, applying AuraOS window filtering and anti-bounce deduplication.
    pub fn drain_events(&mut self) -> Vec<ShellWinEvent> {
        NOTIFY_PENDING.store(false, Ordering::Release);
        let raw_events: Vec<ShellWinEvent> = with_hook_state(|st| st.queue.drain(..).collect());
        if raw_events.is_empty() {
            return raw_events;
        }

        let now = Instant::now();
        self.recent_cooldowns
            .retain(|_, t| now.duration_since(*t) < Duration::from_secs(2));

        let mut out = Vec::with_capacity(raw_events.len());
        for ev in raw_events {
            let kind_tag = match ev.kind {
                ShellWinEventKind::Foreground | ShellWinEventKind::DesktopForeground => 1u8,
                ShellWinEventKind::MinimizeStart => 2u8,
                ShellWinEventKind::MinimizeEnd => 3u8,
                ShellWinEventKind::WindowShow => 4u8,
                ShellWinEventKind::WindowHide | ShellWinEventKind::WindowDestroy => 5u8,
            };

            let hw = HWND(ev.hwnd as *mut _);

            if !matches!(ev.kind, ShellWinEventKind::Foreground | ShellWinEventKind::DesktopForeground) {
                if let Some(prev) = self.recent_cooldowns.get(&(ev.hwnd, kind_tag)) {
                    if now.duration_since(*prev) < Duration::from_millis(EVENT_COOLDOWN_MS) {
                        if ev.kind == ShellWinEventKind::MinimizeStart {
                            set_dwm_transitions_disabled(hw, false);
                        }
                        continue;
                    }
                }
            }

            if ev.kind == ShellWinEventKind::Foreground {
                let mut cbuf = [0u16; 64];
                let clen = unsafe { GetClassNameW(hw, &mut cbuf) };
                let cls = String::from_utf16_lossy(&cbuf[..clen.max(0) as usize]);
                if matches!(
                    cls.as_str(),
                    "Progman" | "WorkerW" | "SHELLDLL_DefView" | "SysListView32"
                ) {
                    out.push(ShellWinEvent {
                        kind: ShellWinEventKind::DesktopForeground,
                        hwnd: ev.hwnd,
                    });
                    continue;
                }
            }

            let valid = match ev.kind {
                ShellWinEventKind::WindowDestroy => self.has_snapshot(ev.hwnd),
                ShellWinEventKind::WindowHide => {
                    let recently_minimized = self
                        .recent_cooldowns
                        .get(&(ev.hwnd, 2u8))
                        .map(|t| now.duration_since(*t) < Duration::from_millis(CLOSE_AFTER_MIN_GUARD_MS))
                        .unwrap_or(false);
                    let iconic = unsafe { IsWindow(hw).as_bool() && IsIconic(hw).as_bool() };
                    self.has_snapshot(ev.hwnd) && !recently_minimized && !iconic
                }
                ShellWinEventKind::MinimizeStart | ShellWinEventKind::MinimizeEnd => {
                    self.has_snapshot(ev.hwnd) || is_animatable_user_window(hw, true)
                }
                ShellWinEventKind::WindowShow => {
                    !self.has_snapshot(ev.hwnd) && is_animatable_user_window(hw, false)
                }
                ShellWinEventKind::Foreground | ShellWinEventKind::DesktopForeground => {
                    is_animatable_user_window(hw, false)
                }
            };

            if !valid {
                if ev.kind == ShellWinEventKind::MinimizeStart {
                    set_dwm_transitions_disabled(hw, false);
                }
                continue;
            }

            self.recent_cooldowns.insert((ev.hwnd, kind_tag), now);
            if ev.kind == ShellWinEventKind::Foreground {
                let _ = self.cache_snapshot(ev.hwnd);
            }
            out.push(ev);
        }
        out
    }

    pub fn shutdown(&mut self) {
        NOTIFY_HWND.store(0, Ordering::Relaxed);
        NOTIFY_MSG.store(0, Ordering::Relaxed);
        NOTIFY_PENDING.store(false, Ordering::Release);
        unsafe {
            for h in self.hooks.drain(..) {
                let _ = UnhookWinEvent(h);
            }
        }
        self.snapshots.clear();
        self.recent_cooldowns.clear();
        with_hook_state(|st| {
            st.queue.clear();
            st.suppressed_until.clear();
        });
    }
}

impl Default for WinEventWatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for WinEventWatcher {
    fn drop(&mut self) {
        self.shutdown();
    }
}
