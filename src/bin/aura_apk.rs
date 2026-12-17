//! AuraAPK — 100% Pure-Rust Android `.apk` Inspector, Installer & Native WSA Launcher
//!
//! - `--inspect <path.apk> [out.json]`: Headless APK metadata inspection
//! - `<path.apk>`: Native 1-click Installer window (icon, permissions, WSA + ADB status, Launchpad registration)
//! - `--launch <package>`: Direct native Windows launch via `WsaClient.exe /launch wsa://<package>`
//! - No args: Manager dashboard with Drag & Drop `.apk`, WSA readiness/ADB setup, and installed Android apps

#![windows_subsystem = "windows"]

use aura_os::apk_engine::{
    self, ApkMetadata, InstalledAndroidApp, RuntimeInfo, RuntimeKind,
};
use aura_os::aura_window::{self, SnapZone};
use aura_os::renderer::{DrawCtx, GpuEngine, Rect, TextStyle, WindowSurface};
use aura_os::theme::{self, VectorIcon};
use aura_os::win32_shell;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, VK_DOWN, VK_LEFT, VK_RIGHT, VK_UP};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW, IsZoomed,
    LoadCursorW, PostQuitMessage, RegisterClassW, SendMessageW, SetTimer, ShowWindow,
    TranslateMessage, HTCAPTION, IDC_ARROW, MSG, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE,
    SW_RESTORE, SW_SHOW, WM_CLOSE, WM_DESTROY, WM_DROPFILES, WM_GETMINMAXINFO, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCHITTEST, WM_NCLBUTTONDOWN,
    WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP,
};

const TOP_BAR_H: f32 = 42.0;
const TIMER_POLL: usize = 71;

#[derive(Clone)]
enum ApkAct {
    WinClose,
    WinMin,
    WinMax,
    PickApk,
    InstallAndLaunch,
    ProvisionAdb,
    ProvisionWsaAndAdb,
    RefreshWsa,
    ConnectWsaAdb,
    OpenWsaSettings,
    CancelTask,
    OpenManager,
    LaunchPkg(String),
    UninstallPkg(String),
}

#[derive(Clone)]
struct Hit {
    id: String,
    rect: Rect,
    act: ApkAct,
}

#[derive(Clone, PartialEq, Eq)]
enum ViewMode {
    Manager,
    Installer,
}

enum WorkerEvent {
    Status(String),
    DownloadProgress {
        step: usize,
        total_steps: usize,
        dl: u64,
        total: u64,
        mbps: f64,
        msg: String,
    },
    RuntimeReady(RuntimeInfo, String),
    InstalledAndLaunched(InstalledAndroidApp),
    LaunchedOk(String),
    Failed(String),
}

struct ApkRuntime {
    hwnd: HWND,
    gpu: GpuEngine,
    surf: WindowSurface,
    width: f32,
    height: f32,
    maximized: bool,

    mode: ViewMode,
    runtime: RuntimeInfo,
    installed: Vec<InstalledAndroidApp>,
    pending_apk: Option<ApkMetadata>,
    preview_icon_path: Option<PathBuf>,

    busy: bool,
    status_text: String,
    error_text: Option<String>,
    dl_fraction: Option<f32>,
    dl_detail: String,
    cancel_flag: Arc<AtomicBool>,
    worker_rx: Option<Receiver<WorkerEvent>>,

    scroll_y: f32,
    hovered_id: Option<String>,
    hits: Vec<Hit>,
}

thread_local! {
    static APK_RT: RefCell<Option<ApkRuntime>> = const { RefCell::new(None) };
}

fn attach_parent_console() {
    extern "system" {
        fn AttachConsole(dwProcessId: u32) -> i32;
    }
    unsafe {
        let _ = AttachConsole(0xFFFF_FFFF);
    }
}

fn run_inspect_cli(apk_path: &Path, out_file: Option<&Path>) -> i32 {
    attach_parent_console();
    match apk_engine::inspect_apk(apk_path) {
        Ok(meta) => {
            let json = serde_json::to_string_pretty(&meta).unwrap_or_else(|_| "{}".into());
            if let Some(out) = out_file {
                if let Err(e) = std::fs::write(out, &json) {
                    eprintln!("Error escribiendo {:?}: {}", out, e);
                    return 2;
                }
            }
            println!("{}", json);
            0
        }
        Err(e) => {
            if let Some(out) = out_file {
                let _ = std::fs::write(out, format!(r#"{{"error":{:?}}}"#, e));
            }
            eprintln!("Error inspeccionando APK: {}", e);
            1
        }
    }
}

fn format_bytes(b: u64) -> String {
    if b >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", b as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if b >= 1024 * 1024 {
        format!("{:.1} MB", b as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", (b / 1024).max(1))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1].eq_ignore_ascii_case("--inspect") {
        let out_p = args.get(3).map(PathBuf::from);
        let code = run_inspect_cli(Path::new(&args[2]), out_p.as_deref());
        std::process::exit(code);
    }

    let mut initial_mode = ViewMode::Manager;
    let mut initial_apk: Option<PathBuf> = None;
    let mut launch_error: Option<String> = None;

    if args.len() >= 3 && args[1].eq_ignore_ascii_case("--launch") {
        let pkg = args[2].trim().trim_matches('"').to_string();
        if !pkg.is_empty() {
            let rt_info = apk_engine::detect_runtime();
            match apk_engine::launch_android_app(&rt_info, &pkg, |_| {}) {
                Ok(()) => return,
                Err(e) => {
                    apk_engine::push_aura_notify("AuraAPK (WSA)", &e);
                    launch_error = Some(e);
                }
            }
        }
    } else if args.len() >= 2 {
        let cand = PathBuf::from(args[1].trim().trim_matches('"'));
        if cand.is_file() {
            initial_apk = Some(cand);
        }
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let _ = theme::load_active_palette();

    let (win_w, win_h) = if initial_apk.is_some() {
        initial_mode = ViewMode::Installer;
        (680i32, 570i32)
    } else {
        (800i32, 600i32)
    };

    let Ok(gpu) = GpuEngine::new() else {
        return;
    };
    let (sw, sh) = win32_shell::screen_size();
    let x = ((sw - win_w) / 2).max(40);
    let y = ((sh - win_h) / 2).max(40);

    let cls = win32_shell::to_wide("AuraAPK_WSA_v61_Wnd");
    let title = win32_shell::to_wide("AuraAPK — Apps Android (WSA)");
    let hwnd = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(apk_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            aura_window::AURA_APP_STYLE,
            x,
            y,
            win_w,
            win_h,
            HWND::default(),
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
    unsafe {
        DragAcceptFiles(hwnd, true);
    }

    let Ok(surf) = WindowSurface::new(&gpu, hwnd, win_w as u32, win_h as u32) else {
        return;
    };

    let mut rt = ApkRuntime {
        hwnd,
        gpu,
        surf,
        width: win_w as f32,
        height: win_h as f32,
        maximized: false,
        mode: initial_mode,
        runtime: apk_engine::detect_runtime(),
        installed: apk_engine::load_installed_apps(),
        pending_apk: None,
        preview_icon_path: None,
        busy: false,
        status_text: String::new(),
        error_text: launch_error,
        dl_fraction: None,
        dl_detail: String::new(),
        cancel_flag: Arc::new(AtomicBool::new(false)),
        worker_rx: None,
        scroll_y: 0.0,
        hovered_id: None,
        hits: Vec::new(),
    };

    if let Some(apk_p) = initial_apk {
        rt.load_apk_for_install(&apk_p);
    }

    rt.redraw();
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        SetTimer(hwnd, TIMER_POLL, 60, None);
    }

    APK_RT.with(|c| *c.borrow_mut() = Some(rt));

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    APK_RT.with(|c| {
        if let Ok(mut g) = c.try_borrow_mut() {
            if let Some(mut r) = g.take() {
                r.cleanup_on_exit();
            }
        }
    });
}

impl ApkRuntime {
    fn cleanup_on_exit(&mut self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        if let Some(ref p) = self.preview_icon_path {
            let _ = std::fs::remove_file(p);
        }
    }

    fn load_apk_for_install(&mut self, apk_path: &Path) {
        self.mode = ViewMode::Installer;
        self.error_text = None;
        self.dl_fraction = None;
        self.dl_detail.clear();
        self.status_text.clear();
        if let Some(prev) = self.preview_icon_path.take() {
            let _ = std::fs::remove_file(prev);
        }

        match apk_engine::inspect_apk(apk_path) {
            Ok(meta) => {
                if let Some(ref png) = meta.icon_png {
                    let p = std::env::temp_dir().join(format!(
                        "aura_apk_preview_{}_{}.png",
                        std::process::id(),
                        meta.package.replace('.', "_")
                    ));
                    if std::fs::write(&p, png).is_ok() {
                        self.preview_icon_path = Some(p);
                    }
                }
                self.pending_apk = Some(meta);
                self.resize_host_window(680, 570);
            }
            Err(e) => {
                self.pending_apk = None;
                self.error_text = Some(e);
            }
        }
    }

    fn resize_host_window(&mut self, target_w: i32, target_h: i32) {
        if self.maximized {
            return;
        }
        let (sw, sh) = win32_shell::screen_size();
        let x = ((sw - target_w) / 2).max(30);
        let y = ((sh - target_h) / 2).max(40);
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                self.hwnd,
                HWND::default(),
                x,
                y,
                target_w,
                target_h,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
            );
        }
        self.width = target_w as f32;
        self.height = target_h as f32;
        self.surf.resize(&self.gpu, target_w as u32, target_h as u32);
    }

    fn start_provision_adb(&mut self) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error_text = None;
        self.dl_fraction = Some(0.05);
        self.status_text = "Descargando ADB ligero para WSA (~6 MB)...".into();
        self.cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel_flag.clone();
        let (tx, rx) = mpsc::channel();
        self.worker_rx = Some(rx);

        std::thread::spawn(move || {
            match apk_engine::provision_adb_only(&cancel, |p| {
                let _ = tx.send(WorkerEvent::DownloadProgress {
                    step: p.step_index,
                    total_steps: p.step_total,
                    dl: p.downloaded_bytes,
                    total: p.total_bytes,
                    mbps: p.speed_mbps,
                    msg: p.message,
                });
            }) {
                Ok(rt) => {
                    let _ = tx.send(WorkerEvent::RuntimeReady(rt, "ADB para WSA preparado (~6 MB).".into()));
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Failed(e));
                }
            }
        });
    }

    fn start_provision_wsa(&mut self) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error_text = None;
        self.dl_fraction = Some(0.02);
        self.status_text = "Buscando e instalando Windows Subsystem for Android (WSA)...".into();
        self.cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel_flag.clone();
        let (tx, rx) = mpsc::channel();
        self.worker_rx = Some(rx);

        std::thread::spawn(move || {
            match apk_engine::provision_wsa_and_adb(&cancel, |p| {
                let _ = tx.send(WorkerEvent::DownloadProgress {
                    step: p.step_index,
                    total_steps: p.step_total,
                    dl: p.downloaded_bytes,
                    total: p.total_bytes,
                    mbps: p.speed_mbps,
                    msg: p.message,
                });
            }) {
                Ok(rt) => {
                    let _ = tx.send(WorkerEvent::RuntimeReady(
                        rt,
                        "WSA + ADB instalados automáticamente. Ya puedes instalar .apk en 1 clic.".into(),
                    ));
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Failed(e));
                }
            }
        });
    }

    fn start_connect_wsa_adb(&mut self) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error_text = None;
        self.dl_fraction = None;
        self.status_text = "Conectando ADB con WSA (127.0.0.1:58526)...".into();
        let rt_info = self.runtime.clone();
        let (tx, rx) = mpsc::channel();
        self.worker_rx = Some(rx);

        std::thread::spawn(move || {
            let tx_st = tx.clone();
            match apk_engine::ensure_wsa_ready(&rt_info, |msg| {
                let _ = tx_st.send(WorkerEvent::Status(msg.to_string()));
            }) {
                Ok(serial) => {
                    let updated = apk_engine::detect_runtime();
                    let _ = tx.send(WorkerEvent::RuntimeReady(
                        updated,
                        format!("WSA conectado vía ADB ({}). Listo para instalar APKs.", serial),
                    ));
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Failed(e));
                }
            }
        });
    }

    fn start_install_and_launch(&mut self) {
        let Some(meta) = self.pending_apk.clone() else {
            return;
        };
        if self.busy {
            return;
        }
        self.busy = true;
        self.error_text = None;
        self.dl_fraction = Some(0.05);
        self.status_text = "Preparando instalación en WSA...".into();
        self.cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel_flag.clone();
        let mut rt_info = self.runtime.clone();
        let (tx, rx) = mpsc::channel();
        self.worker_rx = Some(rx);

        std::thread::spawn(move || {
            if !rt_info.ready
                || !rt_info.adb_available
                || rt_info.kind == RuntimeKind::WsaMissing
                || rt_info.kind == RuntimeKind::WsaCorrupted
            {
                match apk_engine::provision_wsa_and_adb(&cancel, |p| {
                    let _ = tx.send(WorkerEvent::DownloadProgress {
                        step: p.step_index,
                        total_steps: p.step_total,
                        dl: p.downloaded_bytes,
                        total: p.total_bytes,
                        mbps: p.speed_mbps,
                        msg: p.message,
                    });
                }) {
                    Ok(new_rt) => rt_info = new_rt,
                    Err(e) => {
                        let _ = tx.send(WorkerEvent::Failed(e));
                        return;
                    }
                }
            }

            if rt_info.kind == RuntimeKind::WsaMissing || rt_info.kind == RuntimeKind::WsaCorrupted {
                let _ = tx.send(WorkerEvent::Failed(
                    "No se detectó WSA íntegro tras reparar. Si Windows activó Virtualización, reinicia tu PC una vez.".into(),
                ));
                return;
            }

            let tx_st = tx.clone();
            match apk_engine::install_apk_to_wsa(&rt_info, &meta, |msg| {
                let _ = tx_st.send(WorkerEvent::Status(msg.to_string()));
            }) {
                Ok(app) => {
                    let tx_st2 = tx.clone();
                    match apk_engine::launch_android_app(&rt_info, &app.package, |msg| {
                        let _ = tx_st2.send(WorkerEvent::Status(msg.to_string()));
                    }) {
                        Ok(()) => {
                            let _ = tx.send(WorkerEvent::InstalledAndLaunched(app));
                        }
                        Err(e) => {
                            let _ = tx.send(WorkerEvent::Failed(e));
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Failed(e));
                }
            }
        });
    }

    fn start_launch_flow(&mut self, package: &str) {
        if self.busy {
            return;
        }
        let app_name = self
            .installed
            .iter()
            .find(|a| a.package.eq_ignore_ascii_case(package))
            .map(|a| a.name.clone())
            .unwrap_or_else(|| package.to_string());

        self.error_text = None;
        self.busy = true;
        self.dl_fraction = None;
        self.status_text = format!("Abriendo {} en WSA (ventana nativa)...", app_name);

        let rt_info = apk_engine::detect_runtime();
        self.runtime = rt_info.clone();
        let pkg = package.to_string();
        let (tx, rx) = mpsc::channel();
        self.worker_rx = Some(rx);

        std::thread::spawn(move || {
            let tx_st = tx.clone();
            match apk_engine::launch_android_app(&rt_info, &pkg, |msg| {
                let _ = tx_st.send(WorkerEvent::Status(msg.to_string()));
            }) {
                Ok(()) => {
                    let _ = tx.send(WorkerEvent::LaunchedOk(format!("{} abierto en ventana nativa WSA.", app_name)));
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::Failed(e));
                }
            }
        });
    }

    fn poll_worker(&mut self) {
        let mut events = Vec::new();
        if let Some(ref rx) = self.worker_rx {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        if events.is_empty() {
            return;
        }
        let mut finished = false;
        for ev in events {
            match ev {
                WorkerEvent::Status(s) => {
                    self.status_text = s;
                    self.dl_detail.clear();
                }
                WorkerEvent::DownloadProgress {
                    step,
                    total_steps,
                    dl,
                    total,
                    mbps,
                    msg,
                } => {
                    let base = (step.saturating_sub(1) as f32) / (total_steps as f32);
                    let part = if total > 0 {
                        (dl as f32 / total as f32).clamp(0.0, 1.0) / (total_steps as f32)
                    } else {
                        0.0
                    };
                    self.dl_fraction = Some((base + part).clamp(0.02, 0.99));
                    self.status_text = msg;
                    if total > 1024 {
                        self.dl_detail = format!(
                            "{} / {}  ({:.1} MB/s)",
                            format_bytes(dl),
                            format_bytes(total),
                            mbps
                        );
                    }
                }
                WorkerEvent::RuntimeReady(rt, msg) => {
                    self.runtime = rt;
                    self.busy = false;
                    self.dl_fraction = None;
                    self.dl_detail.clear();
                    self.status_text = msg;
                    finished = true;
                }
                WorkerEvent::InstalledAndLaunched(app) => {
                    self.installed = apk_engine::load_installed_apps();
                    self.runtime = apk_engine::detect_runtime();
                    self.busy = false;
                    self.dl_fraction = None;
                    self.dl_detail.clear();
                    self.status_text = format!("{} instalada y abierta como ventana nativa en WSA.", app.name);
                    self.mode = ViewMode::Manager;
                    self.resize_host_window(800, 600);
                    finished = true;
                }
                WorkerEvent::LaunchedOk(msg) => {
                    self.busy = false;
                    self.dl_fraction = None;
                    self.dl_detail.clear();
                    self.status_text = msg;
                    finished = true;
                }
                WorkerEvent::Failed(e) => {
                    self.busy = false;
                    self.dl_fraction = None;
                    self.dl_detail.clear();
                    self.error_text = Some(e);
                    finished = true;
                }
            }
            self.redraw();
        }
        if finished {
            self.worker_rx = None;
        }
    }

    fn handle_action(&mut self, act: ApkAct) {
        match act {
            ApkAct::WinClose => unsafe {
                let _ = SendMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            ApkAct::WinMin | ApkAct::WinMax => {}
            ApkAct::PickApk => {
                if let Some(path) = win32_shell::pick_file_dialog(
                    "Seleccionar paquete Android (.apk)",
                    "Paquete Android (*.apk)",
                    "*.apk",
                ) {
                    self.load_apk_for_install(Path::new(&path));
                }
            }
            ApkAct::InstallAndLaunch => self.start_install_and_launch(),
            ApkAct::ProvisionAdb => self.start_provision_adb(),
            ApkAct::ProvisionWsaAndAdb => self.start_provision_wsa(),
            ApkAct::RefreshWsa => {
                self.runtime = apk_engine::detect_runtime();
                self.error_text = None;
                self.status_text = if self.runtime.ready {
                    "WSA detectado y listo para usar.".into()
                } else {
                    "No se encontró WSA todavía. Pulsa instalar para configurarlo automáticamente.".into()
                };
            }
            ApkAct::ConnectWsaAdb => self.start_connect_wsa_adb(),
            ApkAct::OpenWsaSettings => {
                apk_engine::open_wsa_settings(&self.runtime);
                self.status_text = "Abriendo Ajustes de WSA (activa Modo de desarrollador)...".into();
            }
            ApkAct::CancelTask => {
                self.cancel_flag.store(true, Ordering::Relaxed);
                self.status_text = "Cancelando...".into();
            }
            ApkAct::OpenManager => {
                self.mode = ViewMode::Manager;
                self.error_text = None;
                self.installed = apk_engine::load_installed_apps();
                self.runtime = apk_engine::detect_runtime();
                self.resize_host_window(800, 600);
            }
            ApkAct::LaunchPkg(pkg) => self.start_launch_flow(&pkg),
            ApkAct::UninstallPkg(pkg) => {
                if let Err(e) = apk_engine::uninstall_android_app(&self.runtime, &pkg) {
                    self.error_text = Some(e);
                } else {
                    self.installed = apk_engine::load_installed_apps();
                    self.status_text = "Aplicación eliminada de WSA y AuraOS.".into();
                }
            }
        }
        self.redraw();
    }

    fn redraw(&mut self) {
        let w = self.width;
        let h = self.height;
        let maxd = self.maximized;
        let mode = self.mode.clone();
        let runtime = self.runtime.clone();
        let installed = self.installed.clone();
        let pending = self.pending_apk.clone();
        let preview_png = self
            .preview_icon_path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string());
        let busy = self.busy;
        let status = self.status_text.clone();
        let err = self.error_text.clone();
        let dl_frac = self.dl_fraction;
        let dl_det = self.dl_detail.clone();
        let scroll = self.scroll_y;
        let hov = self.hovered_id.clone();
        let hits = &mut self.hits;

        self.surf.draw(&mut self.gpu, |ctx| {
            hits.clear();
            let p = theme::pal();
            let corner = if maxd { 0.0 } else { 14.0 };
            let bounds = Rect::new(0.0, 0.0, w, h);
            let _layer = if corner > 0.0 {
                ctx.push_rrect_mask_layer(bounds, bounds, corner, 1.0)
            } else {
                None
            };

            ctx.fill_rrect(bounds, corner, p.canvas);

            // Top bar
            ctx.fill_rrect(Rect::new(0.0, 0.0, w, TOP_BAR_H), 0.0, p.surface);
            ctx.draw_line(0.0, TOP_BAR_H, w, TOP_BAR_H, p.border, 1.0);

            let lights = [
                ("tl_c", 20.0, theme::CORAL, "×", ApkAct::WinClose),
                ("tl_m", 39.0, theme::AMBER, "−", ApkAct::WinMin),
                ("tl_x", 58.0, theme::EMERALD, "+", ApkAct::WinMax),
            ];
            let tl_hov = matches!(hov.as_deref(), Some("tl_c") | Some("tl_m") | Some("tl_x"));
            for (id, cx, col, glyph, act) in lights {
                ctx.fill_circle(cx, 21.0, if tl_hov { 6.2 } else { 5.6 }, col);
                if tl_hov {
                    ctx.draw_text_center(glyph, Rect::new(cx - 5.5, 14.5, 11.0, 12.0), TextStyle::Small9Reg, theme::DARK_INK);
                }
                hits.push(Hit { id: id.into(), rect: Rect::new(cx - 8.0, 11.0, 16.0, 20.0), act });
            }

            let bar_title = match &mode {
                ViewMode::Manager => "AuraAPK — Windows Subsystem for Android (WSA)",
                ViewMode::Installer => "Instalador Android nativo WSA · AuraAPK",
            };
            ctx.draw_vector_icon(VectorIcon::Sparkle, 86.0, 21.0, 13.0, theme::EMERALD);
            ctx.draw_text(
                bar_title,
                Rect::new(100.0, 11.0, (w - 300.0).max(120.0), 20.0),
                TextStyle::Title14Semi,
                p.text_primary,
            );

            match &mode {
                ViewMode::Installer => {
                    let mbr = Rect::new(w - 134.0, 8.0, 120.0, 26.0);
                    ctx.fill_card(
                        mbr,
                        8.0,
                        if hov.as_deref() == Some("btn_mgr") { p.elevated_hover } else { p.elevated },
                        p.border,
                    );
                    ctx.draw_text_center("Mis Apps Android", mbr, TextStyle::Small10Bold, p.text_secondary);
                    hits.push(Hit { id: "btn_mgr".into(), rect: mbr, act: ApkAct::OpenManager });
                    render_installer_body(
                        ctx,
                        w,
                        h,
                        pending.as_ref(),
                        preview_png.as_deref(),
                        &runtime,
                        busy,
                        &status,
                        err.as_deref(),
                        dl_frac,
                        &dl_det,
                        hov.as_deref(),
                        hits,
                    );
                }
                ViewMode::Manager => {
                    let pick_r = Rect::new(w - 144.0, 8.0, 130.0, 26.0);
                    ctx.fill_rrect(
                        pick_r,
                        8.0,
                        if hov.as_deref() == Some("btn_pick") { theme::EMERALD } else { theme::rgba(16, 185, 129, 0.88) },
                    );
                    ctx.draw_text_center("+ Instalar APK...", pick_r, TextStyle::Small10Bold, theme::DARK_INK);
                    hits.push(Hit { id: "btn_pick".into(), rect: pick_r, act: ApkAct::PickApk });

                    render_manager_body(
                        ctx,
                        w,
                        h,
                        &runtime,
                        &installed,
                        busy,
                        &status,
                        err.as_deref(),
                        dl_frac,
                        &dl_det,
                        scroll,
                        hov.as_deref(),
                        hits,
                    );
                }
            }

            if corner > 0.0 {
                ctx.stroke_rrect(bounds.inset(0.5, 0.5), corner, p.border, 1.0);
                ctx.pop_layer();
            }
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn render_installer_body(
    ctx: &mut DrawCtx<'_>,
    w: f32,
    h: f32,
    pending: Option<&ApkMetadata>,
    preview_png: Option<&str>,
    rt: &RuntimeInfo,
    busy: bool,
    status: &str,
    err: Option<&str>,
    dl_frac: Option<f32>,
    dl_det: &str,
    hov: Option<&str>,
    hits: &mut Vec<Hit>,
) {
    let p = theme::pal();
    let pad = 26.0;
    let card = Rect::new(pad, TOP_BAR_H + 20.0, w - pad * 2.0, h - TOP_BAR_H - 40.0);
    ctx.fill_card(card, 20.0, p.surface, p.border_strong);

    let Some(meta) = pending else {
        ctx.draw_text_center(
            err.unwrap_or("Arrastra un archivo .apk aquí o selecciona uno para instalarlo en WSA."),
            Rect::new(card.x + 28.0, card.y + 90.0, card.w - 56.0, 80.0),
            TextStyle::Body12Med,
            if err.is_some() { theme::CORAL } else { p.text_secondary },
        );
        let btn = Rect::new(w * 0.5 - 95.0, card.y + 190.0, 190.0, 38.0);
        ctx.fill_rrect(btn, 11.0, theme::EMERALD);
        ctx.draw_text_center("Seleccionar APK...", btn, TextStyle::Body12Semi, theme::DARK_INK);
        hits.push(Hit { id: "pick_err".into(), rect: btn, act: ApkAct::PickApk });
        return;
    };

    // Icon squircle + App Title + Package + Version
    let ico_r = Rect::new(card.x + 24.0, card.y + 24.0, 74.0, 74.0);
    ctx.fill_card(ico_r, 18.0, p.elevated, p.border);
    let drew_img = preview_png
        .map(|pp| ctx.draw_image_rrect(pp, ico_r.inset(4.0, 4.0), 14.0, 1.0))
        .unwrap_or(false);
    if !drew_img {
        ctx.draw_vector_icon(VectorIcon::Sparkle, ico_r.x + 37.0, ico_r.y + 37.0, 30.0, theme::EMERALD);
    }

    let tx = ico_r.x + ico_r.w + 18.0;
    let tw = card.w - (tx - card.x) - 24.0;
    ctx.draw_text(&meta.app_label, Rect::new(tx, ico_r.y + 2.0, tw, 26.0), TextStyle::Title22Bold, p.text_primary);
    ctx.draw_text(
        &format!("{}  ·  v{}  ·  {}", meta.package, meta.version_name, format_bytes(meta.file_size_bytes)),
        Rect::new(tx, ico_r.y + 32.0, tw, 18.0),
        TextStyle::Mono11Med,
        p.text_secondary,
    );
    let abi_str = if meta.abis.is_empty() { "Universal / DEX".into() } else { meta.abis.join(", ") };
    ctx.draw_text(
        &format!("Arquitectura: {}  ·  SDK {}", abi_str, meta.target_sdk.map(|v| v.to_string()).unwrap_or_else(|| "Android".into())),
        Rect::new(tx, ico_r.y + 52.0, tw, 18.0),
        TextStyle::Small10Med,
        p.text_tertiary,
    );

    // WSA readiness banner
    let mut y = ico_r.y + ico_r.h + 20.0;
    let rt_r = Rect::new(card.x + 24.0, y, card.w - 48.0, 56.0);
    let ok_style = rt.kind == RuntimeKind::Wsa || rt.kind == RuntimeKind::AdbDevice;
    ctx.fill_card(
        rt_r,
        12.0,
        if ok_style { theme::rgba(16, 185, 129, 0.12) } else { theme::rgba(245, 158, 11, 0.12) },
        if ok_style { theme::rgba(16, 185, 129, 0.42) } else { theme::rgba(245, 158, 11, 0.42) },
    );
    let (rt_title, rt_sub) = match rt.kind {
        RuntimeKind::Wsa => (
            "Windows Subsystem for Android listo — Abre apps como ventanas nativas".to_string(),
            if rt.wsa_connected {
                "ADB conectado en 127.0.0.1:58526 · Instalación en 1 clic.".to_string()
            } else if rt.wsa_unauthorized {
                "WSA activo · Falta autorizar ADB: al pulsar Instalar, acepta «Permitir» en el aviso de WSA.".to_string()
            } else {
                "Si es la primera vez, activa «Modo de desarrollador» en Ajustes WSA.".to_string()
            },
        ),
        RuntimeKind::WsaNeedsAdb => (
            "WSA detectado · Falta ADB ligero (~6 MB)".to_string(),
            "Descarga automática de adb.exe sin ningún emulador pesado.".to_string(),
        ),
        RuntimeKind::AdbDevice => (
            rt.label.clone(),
            "Dispositivo ADB conectado directamente.".to_string(),
        ),
        RuntimeKind::WsaCorrupted => (
            "WSA dañado o incompleto — Faltan archivos del subsistema en Windows".to_string(),
            "Repara automáticamente hacia %LOCALAPPDATA%\\AuraWSA conservando tus apps y datos.".to_string(),
        ),
        RuntimeKind::WsaMissing => (
            "WSA no instalado aún · Se descargará e instalará automáticamente".to_string(),
            "Al pulsar instalar, AuraAPK busca el paquete oficial x64, instala WSA y luego abre tu .apk.".to_string(),
        ),
    };
    ctx.draw_text(&rt_title, Rect::new(rt_r.x + 14.0, rt_r.y + 8.0, rt_r.w - 28.0, 18.0), TextStyle::Body11Med, p.text_primary);
    ctx.draw_text(&rt_sub, Rect::new(rt_r.x + 14.0, rt_r.y + 29.0, rt_r.w - 28.0, 16.0), TextStyle::Small9Reg, p.text_secondary);
    y += 72.0;

    // Permissions summary
    ctx.draw_text("Permisos solicitados:", Rect::new(card.x + 24.0, y, 220.0, 18.0), TextStyle::Small10Bold, p.text_secondary);
    y += 22.0;
    if meta.permission_badges.is_empty() {
        ctx.draw_text("Sin permisos especiales sensibles declarados.", Rect::new(card.x + 24.0, y, card.w - 48.0, 20.0), TextStyle::Body11Reg, p.text_tertiary);
    } else {
        let mut px = card.x + 24.0;
        let mut py = y;
        for badge in &meta.permission_badges {
            let bw = (badge.chars().count() as f32 * 7.2 + 20.0).max(66.0);
            if px + bw > card.x + card.w - 24.0 {
                px = card.x + 24.0;
                py += 30.0;
            }
            let br = Rect::new(px, py, bw, 24.0);
            ctx.fill_card(br, 8.0, p.elevated, p.border);
            ctx.draw_text_center(badge, br, TextStyle::Small10Med, p.text_primary);
            px += bw + 8.0;
        }
    }

    // Status / Error / Progress at bottom
    let foot_y = card.y + card.h - 78.0;
    if let Some(ref e) = err {
        ctx.draw_text(e, Rect::new(card.x + 24.0, foot_y - 26.0, card.w - 48.0, 22.0), TextStyle::Body11Med, theme::CORAL);
    } else if !status.is_empty() {
        ctx.draw_text(status, Rect::new(card.x + 24.0, foot_y - 34.0, card.w - 48.0, 18.0), TextStyle::Body11Med, p.text_primary);
        if let Some(frac) = dl_frac {
            let bar = Rect::new(card.x + 24.0, foot_y - 12.0, card.w - 190.0, 7.0);
            ctx.fill_rrect(bar, 3.5, p.elevated);
            ctx.fill_rrect(Rect::new(bar.x, bar.y, (bar.w * frac).max(8.0), bar.h), 3.5, theme::EMERALD);
            if !dl_det.is_empty() {
                ctx.draw_text_right(dl_det, Rect::new(bar.x + bar.w + 10.0, foot_y - 17.0, 130.0, 16.0), TextStyle::Small9Reg, p.text_secondary);
            }
        }
    }

    if busy {
        let cancel_r = Rect::new(card.x + card.w - 154.0, card.y + card.h - 54.0, 130.0, 36.0);
        ctx.fill_card(cancel_r, 10.0, theme::CORAL_BG, theme::CORAL);
        ctx.draw_text_center("Cancelar", cancel_r, TextStyle::Body12Semi, theme::CORAL);
        hits.push(Hit { id: "btn_cancel".into(), rect: cancel_r, act: ApkAct::CancelTask });
    } else {
        match rt.kind {
            RuntimeKind::Wsa | RuntimeKind::AdbDevice => {
                let sec_r = Rect::new(card.x + 24.0, card.y + card.h - 54.0, 140.0, 36.0);
                ctx.fill_card(sec_r, 10.0, if hov == Some("btn_wsa_set") { p.elevated_hover } else { p.elevated }, p.border);
                ctx.draw_text_center("Ajustes WSA", sec_r, TextStyle::Body11Med, p.text_secondary);
                hits.push(Hit { id: "btn_wsa_set".into(), rect: sec_r, act: ApkAct::OpenWsaSettings });

                let inst_r = Rect::new(card.x + card.w - 244.0, card.y + card.h - 54.0, 220.0, 36.0);
                ctx.fill_rrect(inst_r, 10.0, if hov == Some("btn_install") { theme::rgba(52, 211, 153, 1.0) } else { theme::EMERALD });
                ctx.draw_text_center("Instalar y Abrir en WSA", inst_r, TextStyle::Body12Semi, theme::DARK_INK);
                hits.push(Hit { id: "btn_install".into(), rect: inst_r, act: ApkAct::InstallAndLaunch });
            }
            RuntimeKind::WsaNeedsAdb => {
                let inst_r = Rect::new(card.x + card.w - 264.0, card.y + card.h - 54.0, 240.0, 36.0);
                ctx.fill_rrect(inst_r, 10.0, if hov == Some("btn_install") { theme::rgba(52, 211, 153, 1.0) } else { theme::EMERALD });
                ctx.draw_text_center("Descargar ADB (~6 MB) e Instalar", inst_r, TextStyle::Body12Semi, theme::DARK_INK);
                hits.push(Hit { id: "btn_install".into(), rect: inst_r, act: ApkAct::InstallAndLaunch });
            }
            RuntimeKind::WsaCorrupted => {
                let ref_r = Rect::new(card.x + 24.0, card.y + card.h - 54.0, 148.0, 36.0);
                ctx.fill_card(ref_r, 10.0, if hov == Some("btn_ref") { p.elevated_hover } else { p.elevated }, p.border);
                ctx.draw_text_center("Re-verificar WSA", ref_r, TextStyle::Body11Med, p.text_primary);
                hits.push(Hit { id: "btn_ref".into(), rect: ref_r, act: ApkAct::RefreshWsa });

                let inst_r = Rect::new(card.x + card.w - 274.0, card.y + card.h - 54.0, 250.0, 36.0);
                ctx.fill_rrect(inst_r, 10.0, if hov == Some("btn_install") { theme::rgba(52, 211, 153, 1.0) } else { theme::EMERALD });
                ctx.draw_text_center("Reparar WSA e Instalar", inst_r, TextStyle::Body12Semi, theme::DARK_INK);
                hits.push(Hit { id: "btn_install".into(), rect: inst_r, act: ApkAct::InstallAndLaunch });
            }
            RuntimeKind::WsaMissing => {
                let ref_r = Rect::new(card.x + 24.0, card.y + card.h - 54.0, 148.0, 36.0);
                ctx.fill_card(ref_r, 10.0, if hov == Some("btn_ref") { p.elevated_hover } else { p.elevated }, p.border);
                ctx.draw_text_center("Re-verificar WSA", ref_r, TextStyle::Body11Med, p.text_primary);
                hits.push(Hit { id: "btn_ref".into(), rect: ref_r, act: ApkAct::RefreshWsa });

                let inst_r = Rect::new(card.x + card.w - 274.0, card.y + card.h - 54.0, 250.0, 36.0);
                ctx.fill_rrect(inst_r, 10.0, if hov == Some("btn_install") { theme::rgba(52, 211, 153, 1.0) } else { theme::EMERALD });
                ctx.draw_text_center("Instalar WSA y App en 1 clic", inst_r, TextStyle::Body12Semi, theme::DARK_INK);
                hits.push(Hit { id: "btn_install".into(), rect: inst_r, act: ApkAct::InstallAndLaunch });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_manager_body(
    ctx: &mut DrawCtx<'_>,
    w: f32,
    h: f32,
    rt: &RuntimeInfo,
    apps: &[InstalledAndroidApp],
    busy: bool,
    status: &str,
    err: Option<&str>,
    dl_frac: Option<f32>,
    dl_det: &str,
    scroll: f32,
    hov: Option<&str>,
    hits: &mut Vec<Hit>,
) {
    let p = theme::pal();
    let pad = 22.0;

    // Top WSA Status Card
    let rc = Rect::new(pad, TOP_BAR_H + 16.0, w - pad * 2.0, 86.0);
    let ok_card = rt.kind == RuntimeKind::Wsa || rt.kind == RuntimeKind::AdbDevice;
    ctx.fill_card(
        rc,
        16.0,
        p.surface,
        if ok_card { theme::rgba(16, 185, 129, 0.38) } else { p.border_strong },
    );
    ctx.draw_text(&rt.label, Rect::new(rc.x + 18.0, rc.y + 14.0, rc.w - 310.0, 22.0), TextStyle::Title14Semi, p.text_primary);

    let sub = if let Some(e) = err {
        e.to_string()
    } else if !status.is_empty() {
        if dl_det.is_empty() { status.to_string() } else { format!("{} · {}", status, dl_det) }
    } else {
        match rt.kind {
            RuntimeKind::Wsa => {
                if rt.wsa_connected {
                    "WSA + ADB (127.0.0.1:58526) activo · Ventanas nativas de Windows · Arrastra un .apk aquí".into()
                } else if rt.wsa_unauthorized {
                    "WSA activo · Falta autorizar ADB: al pulsar Instalar, acepta «Permitir» en el aviso de WSA.".into()
                } else {
                    "WSA instalado · Abre apps como ventanas nativas · Activa Modo desarrollador para instalar APKs".into()
                }
            }
            RuntimeKind::WsaNeedsAdb => {
                "WSA detectado en tu PC · Solo falta descargar adb.exe (~6 MB) para instalar archivos .apk".into()
            }
            RuntimeKind::AdbDevice => "Dispositivo ADB conectado · Arrastra cualquier archivo .apk aquí".into(),
            RuntimeKind::WsaCorrupted => {
                "Faltan archivos de registro o sistema en WSA · Pulsa «Reparar WSA Auto» para restaurarlo".into()
            }
            RuntimeKind::WsaMissing => {
                "Descarga e instala WSA automáticamente sin abrir navegador · Arrastra un .apk aquí".into()
            }
        }
    };
    ctx.draw_text(
        &sub,
        Rect::new(rc.x + 18.0, rc.y + 40.0, rc.w - 310.0, 20.0),
        TextStyle::Small10Med,
        if err.is_some() { theme::CORAL } else { p.text_secondary },
    );
    if let Some(frac) = dl_frac {
        let bar = Rect::new(rc.x + 18.0, rc.y + 66.0, rc.w - 310.0, 6.0);
        ctx.fill_rrect(bar, 3.0, p.elevated);
        ctx.fill_rrect(Rect::new(bar.x, bar.y, (bar.w * frac).max(8.0), bar.h), 3.0, theme::EMERALD);
    }

    if busy {
        let cr = Rect::new(rc.x + rc.w - 146.0, rc.y + 25.0, 128.0, 34.0);
        ctx.fill_card(cr, 10.0, theme::CORAL_BG, theme::CORAL);
        ctx.draw_text_center("Cancelar", cr, TextStyle::Body11Med, theme::CORAL);
        hits.push(Hit { id: "mgr_cancel".into(), rect: cr, act: ApkAct::CancelTask });
    } else {
        match rt.kind {
            RuntimeKind::WsaNeedsAdb => {
                let pr = Rect::new(rc.x + rc.w - 210.0, rc.y + 25.0, 192.0, 34.0);
                ctx.fill_rrect(pr, 10.0, theme::EMERALD);
                ctx.draw_text_center("Descargar ADB (~6 MB)", pr, TextStyle::Body11Med, theme::DARK_INK);
                hits.push(Hit { id: "mgr_adb".into(), rect: pr, act: ApkAct::ProvisionAdb });
            }
            RuntimeKind::WsaCorrupted => {
                let rr = Rect::new(rc.x + rc.w - 318.0, rc.y + 25.0, 118.0, 34.0);
                ctx.fill_card(rr, 10.0, if hov == Some("mgr_ref") { p.elevated_hover } else { p.elevated }, p.border);
                ctx.draw_text_center("Re-verificar", rr, TextStyle::Body11Med, p.text_primary);
                hits.push(Hit { id: "mgr_ref".into(), rect: rr, act: ApkAct::RefreshWsa });

                let gr = Rect::new(rc.x + rc.w - 192.0, rc.y + 25.0, 174.0, 34.0);
                ctx.fill_rrect(gr, 10.0, if hov == Some("mgr_wsa_auto") { theme::rgba(52, 211, 153, 1.0) } else { theme::EMERALD });
                ctx.draw_text_center("Reparar WSA Auto", gr, TextStyle::Body11Med, theme::DARK_INK);
                hits.push(Hit { id: "mgr_wsa_auto".into(), rect: gr, act: ApkAct::ProvisionWsaAndAdb });
            }
            RuntimeKind::WsaMissing => {
                let rr = Rect::new(rc.x + rc.w - 318.0, rc.y + 25.0, 118.0, 34.0);
                ctx.fill_card(rr, 10.0, if hov == Some("mgr_ref") { p.elevated_hover } else { p.elevated }, p.border);
                ctx.draw_text_center("Re-verificar", rr, TextStyle::Body11Med, p.text_primary);
                hits.push(Hit { id: "mgr_ref".into(), rect: rr, act: ApkAct::RefreshWsa });

                let gr = Rect::new(rc.x + rc.w - 192.0, rc.y + 25.0, 174.0, 34.0);
                ctx.fill_rrect(gr, 10.0, if hov == Some("mgr_wsa_auto") { theme::rgba(52, 211, 153, 1.0) } else { theme::EMERALD });
                ctx.draw_text_center("Instalar WSA Auto", gr, TextStyle::Body11Med, theme::DARK_INK);
                hits.push(Hit { id: "mgr_wsa_auto".into(), rect: gr, act: ApkAct::ProvisionWsaAndAdb });
            }
            RuntimeKind::Wsa | RuntimeKind::AdbDevice => {
                let cr = Rect::new(rc.x + rc.w - 288.0, rc.y + 25.0, 134.0, 34.0);
                ctx.fill_card(cr, 10.0, if hov == Some("mgr_conn") { p.elevated_hover } else { p.elevated }, p.border);
                ctx.draw_text_center("Conectar ADB", cr, TextStyle::Body11Med, p.text_primary);
                hits.push(Hit { id: "mgr_conn".into(), rect: cr, act: ApkAct::ConnectWsaAdb });

                let sr = Rect::new(rc.x + rc.w - 146.0, rc.y + 25.0, 128.0, 34.0);
                ctx.fill_card(sr, 10.0, if hov == Some("mgr_wsa") { p.elevated_hover } else { p.elevated }, p.border);
                ctx.draw_text_center("Ajustes WSA", sr, TextStyle::Body11Med, p.text_secondary);
                hits.push(Hit { id: "mgr_wsa".into(), rect: sr, act: ApkAct::OpenWsaSettings });
            }
        }
    }

    // Installed Apps Header & List
    let ly = rc.y + rc.h + 18.0;
    ctx.draw_text(
        &format!("Apps Android Instaladas ({})", apps.len()),
        Rect::new(pad, ly, 320.0, 20.0),
        TextStyle::Title14Semi,
        p.text_primary,
    );

    let list_r = Rect::new(pad, ly + 28.0, w - pad * 2.0, h - (ly + 40.0));
    if apps.is_empty() {
        ctx.fill_card(list_r, 16.0, p.card_bg, p.border);
        ctx.draw_text_center(
            "Aún no has instalado archivos .apk en WSA.\nHaz doble clic en cualquier .apk del Explorador o pulsa «+ Instalar APK...».",
            list_r.inset(30.0, 40.0),
            TextStyle::Body12Med,
            p.text_tertiary,
        );
        return;
    }

    ctx.push_clip(list_r);
    let mut y = list_r.y - scroll;
    for app in apps {
        if y + 68.0 >= list_r.y && y <= list_r.y + list_r.h {
            let row = Rect::new(list_r.x, y, list_r.w, 64.0);
            ctx.fill_card(row, 14.0, p.surface, p.border);
            let ir = Rect::new(row.x + 12.0, row.y + 10.0, 44.0, 44.0);
            ctx.fill_card(ir, 11.0, p.elevated, p.border);
            if app.icon_png.is_empty() || !ctx.draw_image_rrect(&app.icon_png, ir.inset(2.0, 2.0), 9.0, 1.0) {
                ctx.draw_vector_icon(VectorIcon::Sparkle, ir.x + 22.0, ir.y + 22.0, 20.0, theme::EMERALD);
            }
            ctx.draw_text(&app.name, Rect::new(ir.x + 56.0, row.y + 12.0, row.w - 290.0, 20.0), TextStyle::Body12Semi, p.text_primary);
            ctx.draw_text(
                &format!("{}  ·  v{}", app.package, app.version_name),
                Rect::new(ir.x + 56.0, row.y + 34.0, row.w - 290.0, 16.0),
                TextStyle::Mono11Med,
                p.text_secondary,
            );

            let open_id = format!("open_{}", app.package);
            let open_r = Rect::new(row.x + row.w - 212.0, row.y + 16.0, 102.0, 32.0);
            ctx.fill_rrect(open_r, 9.0, if hov == Some(&open_id) { theme::rgba(52, 211, 153, 1.0) } else { theme::EMERALD });
            ctx.draw_text_center("Abrir (WSA)", open_r, TextStyle::Body11Med, theme::DARK_INK);
            hits.push(Hit { id: open_id, rect: open_r, act: ApkAct::LaunchPkg(app.package.clone()) });

            let un_id = format!("del_{}", app.package);
            let un_r = Rect::new(row.x + row.w - 102.0, row.y + 16.0, 88.0, 32.0);
            ctx.fill_card(un_r, 9.0, theme::CORAL_BG, p.border);
            ctx.draw_text_center("Quitar", un_r, TextStyle::Body11Med, theme::CORAL);
            hits.push(Hit { id: un_id, rect: un_r, act: ApkAct::UninstallPkg(app.package.clone()) });
        }
        y += 72.0;
    }
    ctx.pop_clip();
}

unsafe extern "system" fn apk_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        apk_wnd_proc_inner(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or_else(|_| DefWindowProcW(hwnd, msg, wparam, lparam))
}

unsafe fn apk_wnd_proc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        let _ = ShowWindow(hwnd, SW_HIDE);
        PostQuitMessage(0);
        return LRESULT(0);
    }
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }
    if msg == WM_NCCALCSIZE {
        if let Some(res) = aura_window::handle_nccalcsize(hwnd, wparam, lparam) {
            return res;
        }
    }
    if msg == WM_GETMINMAXINFO {
        return aura_window::handle_getminmaxinfo(hwnd, lparam, 540, 440);
    }
    if msg == WM_NCHITTEST {
        return aura_window::handle_nchittest(hwnd, lparam, TOP_BAR_H, |lx, ly| {
            APK_RT.with(|c| {
                c.try_borrow()
                    .ok()
                    .and_then(|g| g.as_ref().map(|r| r.hits.iter().any(|h| h.rect.contains(lx, ly))))
                    .unwrap_or(false)
            })
        });
    }
    if msg == WM_SYSKEYDOWN {
        let vk = wparam.0 as u16;
        if vk == VK_LEFT.0 { aura_window::snap_window(hwnd, SnapZone::LeftHalf); return LRESULT(0); }
        if vk == VK_RIGHT.0 { aura_window::snap_window(hwnd, SnapZone::RightHalf); return LRESULT(0); }
        if vk == VK_UP.0 { aura_window::snap_window(hwnd, SnapZone::Maximize); return LRESULT(0); }
        if vk == VK_DOWN.0 { aura_window::snap_window(hwnd, SnapZone::Center); return LRESULT(0); }
    }

    if msg == WM_DROPFILES {
        let hdrop = HDROP(wparam.0 as *mut _);
        let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
        if count > 0 {
            let mut buf = [0u16; 512];
            let n = DragQueryFileW(hdrop, 0, Some(&mut buf));
            if n > 0 {
                let p = PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]));
                if p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("apk")).unwrap_or(false) {
                    APK_RT.with(|c| {
                        if let Ok(mut g) = c.try_borrow_mut() {
                            if let Some(rt) = g.as_mut() {
                                rt.load_apk_for_install(&p);
                                rt.redraw();
                            }
                        }
                    });
                }
            }
        }
        DragFinish(hdrop);
        return LRESULT(0);
    }

    let mut start_title_drag = false;
    let mut deferred_min = false;
    let mut deferred_max: Option<bool> = None;

    let handled = APK_RT.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return false;
        };
        let Some(rt) = guard.as_mut() else {
            return false;
        };

        match msg {
            WM_TIMER => {
                if wparam.0 == TIMER_POLL {
                    rt.poll_worker();
                }
                true
            }
            WM_SIZE => {
                let mut rc = windows::Win32::Foundation::RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let nw = (rc.right - rc.left).max(320);
                let nh = (rc.bottom - rc.top).max(240);
                rt.maximized = IsZoomed(hwnd).as_bool();
                rt.width = nw as f32;
                rt.height = nh as f32;
                rt.surf.resize(&rt.gpu, nw as u32, nh as u32);
                rt.redraw();
                true
            }
            WM_MOUSEMOVE => {
                let lx = (lparam.0 & 0xFFFF) as i16 as f32;
                let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                let new_hov = rt.hits.iter().rev().find(|h| h.rect.contains(lx, ly)).map(|h| h.id.clone());
                if new_hov != rt.hovered_id {
                    rt.hovered_id = new_hov;
                    rt.redraw();
                }
                true
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
                let max_s = (rt.installed.len() as f32 * 72.0 - 240.0).max(0.0);
                rt.scroll_y = (rt.scroll_y - delta * 48.0).clamp(0.0, max_s);
                rt.redraw();
                true
            }
            WM_LBUTTONDBLCLK => {
                let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                if ly <= TOP_BAR_H {
                    deferred_max = Some(!IsZoomed(hwnd).as_bool());
                }
                true
            }
            WM_LBUTTONDOWN => {
                let lx = (lparam.0 & 0xFFFF) as i16 as f32;
                let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                if let Some(hit) = rt.hits.iter().rev().find(|h| h.rect.contains(lx, ly)).cloned() {
                    match hit.act {
                        ApkAct::WinMin => deferred_min = true,
                        ApkAct::WinMax => deferred_max = Some(!IsZoomed(hwnd).as_bool()),
                        other => rt.handle_action(other),
                    }
                    return true;
                }
                if ly <= TOP_BAR_H {
                    start_title_drag = true;
                }
                true
            }
            _ => false,
        }
    });

    if start_title_drag {
        let _ = ReleaseCapture();
        let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), LPARAM(0));
    } else if deferred_min {
        if !win32_shell::request_genie_minimize(hwnd) {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        }
    } else if let Some(max) = deferred_max {
        let _ = ShowWindow(hwnd, if max { SW_MAXIMIZE } else { SW_RESTORE });
    }

    if handled {
        LRESULT(0)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}
