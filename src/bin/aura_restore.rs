//! AuraRestore — Pure Rust Windows Desktop, Taskbar, Winlogon & DWM Recovery Utility
//! Replaces `scripts/restore-windows.ps1` with zero PowerShell / .NET overhead.
//!
//! Usage:
//!   AuraRestore [--silent | --quiet] [--restart-explorer]

use aura_os::win32_shell::{
    from_wide, get_open_user_windows, restore_windows_safely, screen_size, to_wide,
};
use aura_os::window_styler::restore_all_styled_windows;
use std::os::windows::process::CommandExt;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_DEFAULT, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR,
    DWMWA_COLOR_DEFAULT, DWMWA_TEXT_COLOR, DWMWA_TRANSITIONS_FORCEDISABLED,
    DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteKeyW, RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::Shell::{
    SHAppBarMessage, SHChangeNotify, ABM_SETSTATE, APPBARDATA, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, IsWindow, MessageBoxW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, HWND_TOP, MB_ICONINFORMATION, MB_OK, SPIF_SENDCHANGE, SPI_SETWORKAREA,
    SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOW,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn restore_taskbar_and_workarea() {
    restore_windows_safely();
    let (sw, sh) = screen_size();
    unsafe {
        if let Ok(primary) = FindWindowW(PCWSTR(to_wide("Shell_TrayWnd").as_ptr()), None) {
            if !primary.is_invalid() {
                let _ = EnableWindow(primary, true);
                let _ = SetWindowPos(
                    primary,
                    HWND_TOP,
                    0,
                    (sh - 48).max(0),
                    sw,
                    48,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                let mut abd = APPBARDATA {
                    cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                    hWnd: primary,
                    lParam: LPARAM(0), // normal (non-autohide)
                    ..Default::default()
                };
                SHAppBarMessage(ABM_SETSTATE, &mut abd);
                let _ = ShowWindow(primary, SW_SHOW);
            }
        }

        let sec_cls = to_wide("Shell_SecondaryTrayWnd");
        let mut sec = HWND::default();
        while let Ok(next) = FindWindowExW(HWND::default(), sec, PCWSTR(sec_cls.as_ptr()), None) {
            if next.is_invalid() {
                break;
            }
            let _ = EnableWindow(next, true);
            let _ = ShowWindow(next, SW_SHOW);
            sec = next;
        }

        if let Ok(progman) = FindWindowW(PCWSTR(to_wide("Progman").as_ptr()), None) {
            if !progman.is_invalid() {
                let _ = ShowWindow(progman, SW_SHOW);
            }
        }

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
    }
}

fn reset_all_styled_windows_cross_process() {
    restore_all_styled_windows();
    let windows = get_open_user_windows();
    unsafe {
        let def_col: u32 = DWMWA_COLOR_DEFAULT;
        let def_corner = DWMWCP_DEFAULT;
        let transitions_on: BOOL = BOOL(0);
        for w in windows {
            let hwnd = HWND(w.hwnd as *mut _);
            if hwnd.is_invalid() || !IsWindow(hwnd).as_bool() {
                continue;
            }
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                &def_col as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TEXT_COLOR,
                &def_col as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &def_col as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &def_corner as *const _ as *const _,
                std::mem::size_of_val(&def_corner) as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TRANSITIONS_FORCEDISABLED,
                &transitions_on as *const BOOL as *const _,
                std::mem::size_of::<BOOL>() as u32,
            );
        }
    }
}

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

fn delete_reg_value(root: HKEY, subkey: &str, value_name: Option<&str>) {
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
            let wval = value_name.map(to_wide);
            let pval = wval
                .as_ref()
                .map(|v| PCWSTR(v.as_ptr()))
                .unwrap_or(PCWSTR::null());
            let _ = RegDeleteValueW(hk, pval);
            let _ = RegCloseKey(hk);
        }
    }
}

fn delete_matching_values(root: HKEY, subkey: &str) {
    unsafe {
        let mut hk = HKEY::default();
        if RegOpenKeyExW(
            root,
            PCWSTR(to_wide(subkey).as_ptr()),
            0,
            KEY_READ | KEY_SET_VALUE,
            &mut hk,
        )
        .is_err()
        {
            return;
        }
        let mut to_del = Vec::new();
        let mut idx = 0u32;
        loop {
            let mut nbuf = [0u16; 256];
            let mut nlen = nbuf.len() as u32;
            let mut dbuf = [0u16; 512];
            let mut dlen = (dbuf.len() * 2) as u32;
            let mut vtype_raw = 0u32;
            if RegEnumValueW(
                hk,
                idx,
                PWSTR(nbuf.as_mut_ptr()),
                &mut nlen,
                None,
                Some(&mut vtype_raw),
                Some(dbuf.as_mut_ptr() as *mut u8),
                Some(&mut dlen),
            )
            .is_err()
            {
                break;
            }
            let name = String::from_utf16_lossy(&nbuf[..nlen as usize]);
            let data = if REG_VALUE_TYPE(vtype_raw) == REG_SZ {
                from_wide(&dbuf)
            } else {
                String::new()
            };
            let nl = name.to_lowercase();
            let dl = data.to_lowercase();
            if nl.starts_with("auraos.")
                || nl.contains("aurashell")
                || nl.contains("aurafiles")
                || nl.contains("aura")
                || dl.contains("aurashell")
                || dl.contains("aurafiles")
            {
                to_del.push(name);
            }
            idx += 1;
            if idx > 1024 {
                break;
            }
        }
        for name in to_del {
            let _ = RegDeleteValueW(hk, PCWSTR(to_wide(&name).as_ptr()));
        }
        let _ = RegCloseKey(hk);
    }
}

fn reset_winlogon_shell_if_modified() {
    let wl = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";
    if let Some(cur) = read_reg_sz(HKEY_CURRENT_USER, wl, Some("Shell")) {
        if cur.to_lowercase().contains("aura") {
            delete_reg_value(HKEY_CURRENT_USER, wl, Some("Shell"));
        }
    }
    if let Some(cur_lm) = read_reg_sz(HKEY_LOCAL_MACHINE, wl, Some("Shell")) {
        let low = cur_lm.to_lowercase();
        if low.contains("aura") && !low.trim().eq_ignore_ascii_case("explorer.exe") {
            unsafe {
                let mut hk = HKEY::default();
                if RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE,
                    PCWSTR(to_wide(wl).as_ptr()),
                    0,
                    KEY_SET_VALUE,
                    &mut hk,
                )
                .is_ok()
                {
                    let val = to_wide("explorer.exe");
                    let bytes =
                        std::slice::from_raw_parts(val.as_ptr() as *const u8, val.len() * 2);
                    let _ = RegSetValueExW(
                        hk,
                        PCWSTR(to_wide("Shell").as_ptr()),
                        0,
                        REG_SZ,
                        Some(bytes),
                    );
                    let _ = RegCloseKey(hk);
                }
            }
        }
    }
}

fn clean_directory_shell_keys(shell_path: &str) {
    unsafe {
        let open_aura = format!(r"{}\open_aurafiles", shell_path);
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(to_wide(&open_aura).as_ptr()));
        let share_aura = format!(r"{}\AuraShare", shell_path);
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(to_wide(&share_aura).as_ptr()));
        if let Some(def) = read_reg_sz(HKEY_CURRENT_USER, shell_path, None) {
            if def.to_lowercase().contains("aura") {
                delete_reg_value(HKEY_CURRENT_USER, shell_path, None);
            }
        }
        let mut hk = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(to_wide(shell_path).as_ptr()),
            0,
            KEY_READ | KEY_SET_VALUE,
            &mut hk,
        )
        .is_ok()
        {
            let mut sub_names = Vec::new();
            let mut idx = 0u32;
            loop {
                let mut buf = [0u16; 256];
                let mut len = buf.len() as u32;
                if RegEnumKeyExW(
                    hk,
                    idx,
                    PWSTR(buf.as_mut_ptr()),
                    &mut len,
                    None,
                    PWSTR::null(),
                    None,
                    None,
                )
                .is_err()
                {
                    break;
                }
                sub_names.push(String::from_utf16_lossy(&buf[..len as usize]));
                idx += 1;
            }
            for sub in sub_names {
                let sl = sub.to_lowercase();
                let mut drop = sl.contains("aurafiles") || sl.contains("auraos");
                if !drop {
                    let cmd_key = format!(r"{}\{}\command", shell_path, sub);
                    if let Some(cmd) = read_reg_sz(HKEY_CURRENT_USER, &cmd_key, None) {
                        if cmd.to_lowercase().contains("aura") {
                            drop = true;
                        }
                    }
                }
                if drop {
                    let full = format!(r"{}\{}", shell_path, sub);
                    let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(to_wide(&full).as_ptr()));
                }
            }
            let _ = RegCloseKey(hk);
        }
        let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(to_wide(shell_path).as_ptr()));
    }
}

fn clean_registry_and_associations() {
    reset_winlogon_shell_if_modified();
    clean_directory_shell_keys(r"Software\Classes\Directory\shell");
    clean_directory_shell_keys(r"Software\Classes\Directory\Background\shell");
    clean_directory_shell_keys(r"Software\Classes\Folder\shell");

    unsafe {
        let _ = RegDeleteTreeW(
            HKEY_CURRENT_USER,
            PCWSTR(to_wide(r"Software\Classes\*\shell\AuraShare").as_ptr()),
        );
        for prog in [
            "AuraOS.PDF",
            "AuraOS.Photos",
            "AuraOS.Player",
            "AuraOS.Notes",
            "AuraOS.Beats",
            "AuraOS.DAW",
            "AuraOS.APK",
        ] {
            let k = format!(r"Software\Classes\{}", prog);
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(to_wide(&k).as_ptr()));
        }

        if let Some(apk_cls) = read_reg_sz(HKEY_CURRENT_USER, r"Software\Classes\.apk", None) {
            if apk_cls.eq_ignore_ascii_case("AuraOS.APK") {
                delete_reg_value(HKEY_CURRENT_USER, r"Software\Classes\.apk", None);
            }
        }

        let exts = [
            ".pdf", ".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".ico", ".mp4", ".mkv",
            ".webm", ".mov", ".avi", ".wmv", ".mp3", ".wav", ".flac", ".ogg", ".txt", ".md",
            ".json", ".log", ".ini", ".cfg", ".toml", ".yaml", ".ps1", ".flp", ".lsp", ".apk",
        ];
        for ext in exts {
            for verb in ["open_auraos", "open_aurabeats"] {
                let sfa = format!(r"Software\Classes\SystemFileAssociations\{}\shell\{}", ext, verb);
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(to_wide(&sfa).as_ptr()));
            }
            delete_matching_values(
                HKEY_CURRENT_USER,
                &format!(r"Software\Classes\{}\OpenWithProgids", ext),
            );
            delete_matching_values(
                HKEY_CURRENT_USER,
                &format!(
                    r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{}\OpenWithProgids",
                    ext
                ),
            );
            let uc_path = format!(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{}\UserChoice",
                ext
            );
            if let Some(prog_id) = read_reg_sz(HKEY_CURRENT_USER, &uc_path, Some("ProgId")) {
                if prog_id.to_ascii_lowercase().starts_with("auraos.") {
                    let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(to_wide(&uc_path).as_ptr()));
                }
            }
        }

        delete_matching_values(
            HKEY_CURRENT_USER,
            r"Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache",
        );
        delete_matching_values(
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\ShellNoRoam\MUICache",
        );

        for (sub, val) in [
            (r"Software\Microsoft\Windows\CurrentVersion\Run", "AuraShell"),
            (
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
                "AuraShell",
            ),
            (
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize",
                "StartupDelayInMSec",
            ),
            (
                r"Software\Microsoft\Windows\CurrentVersion\Policies\System",
                "DisableLockWorkstation",
            ),
        ] {
            delete_reg_value(HKEY_CURRENT_USER, sub, Some(val));
        }
        // Best-effort HKLM NoLockScreen policy removal (succeeds when elevated)
        delete_reg_value(
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Policies\Microsoft\Windows\Personalization",
            Some("NoLockScreen"),
        );

        let _ = std::process::Command::new("schtasks.exe")
            .args(["/Delete", "/F", "/TN", "AuraOS_InstantBoot"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();

        for p_args in [
            ["/SETACVALUEINDEX", "SCHEME_CURRENT", "SUB_NONE", "CONSOLELOCK", "1"].as_slice(),
            ["/SETDCVALUEINDEX", "SCHEME_CURRENT", "SUB_NONE", "CONSOLELOCK", "1"].as_slice(),
            ["/SETACTIVE", "SCHEME_CURRENT"].as_slice(),
        ] {
            let _ = std::process::Command::new("powercfg.exe")
                .args(p_args)
                .creation_flags(CREATE_NO_WINDOW)
                .output();
        }

        let _ = RegDeleteTreeW(
            HKEY_CURRENT_USER,
            PCWSTR(to_wide(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\AuraShell").as_ptr()),
        );
        let _ = RegDeleteTreeW(
            HKEY_CURRENT_USER,
            PCWSTR(to_wide(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\AuraOS").as_ptr()),
        );

        let mut hk_notif = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(to_wide(r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings").as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hk_notif,
        )
        .is_ok()
        {
            let one: u32 = 1;
            let _ = RegSetValueExW(
                hk_notif,
                PCWSTR(to_wide("NOC_GLOBAL_SETTING_ALLOW_NOTIFICATION_SOUND").as_ptr()),
                0,
                REG_DWORD,
                Some(&one.to_le_bytes()),
            );
            let _ = RegCloseKey(hk_notif);
        }

        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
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
                let name = from_wide(&pe.szExeFile);
                if name.eq_ignore_ascii_case(exe_name) {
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

fn ensure_or_restart_explorer(force_restart: bool) {
    let pids = find_pids_by_name("explorer.exe");
    let tray_missing = unsafe {
        FindWindowW(PCWSTR(to_wide("Shell_TrayWnd").as_ptr()), None)
            .map(|h| h.is_invalid())
            .unwrap_or(true)
    };

    if force_restart || (!pids.is_empty() && tray_missing) {
        for pid in pids {
            unsafe {
                if let Ok(proc_h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                    let _ = TerminateProcess(proc_h, 0);
                    let _ = CloseHandle(proc_h);
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(350));
        let _ = std::process::Command::new("explorer.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    } else if pids.is_empty() {
        let _ = std::process::Command::new("explorer.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let silent = args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("--silent") || a.eq_ignore_ascii_case("--quiet"));
    let restart_explorer = args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("--restart-explorer"));

    restore_taskbar_and_workarea();
    reset_all_styled_windows_cross_process();
    clean_registry_and_associations();
    ensure_or_restart_explorer(restart_explorer);
    restore_taskbar_and_workarea();

    let summary = "Barra de tareas, WorkArea, ventanas DWM, Winlogon/Run y asociaciones de Windows restaurados por completo.";
    println!("{}", summary);

    if !silent && std::env::var_os("AURA_NO_POPUP").is_none() {
        unsafe {
            let msg = to_wide(summary);
            let title = to_wide("AuraRestore — Windows Restaurado");
            let _ = MessageBoxW(
                HWND::default(),
                PCWSTR(msg.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }
}
