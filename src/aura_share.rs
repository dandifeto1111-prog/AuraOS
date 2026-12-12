//! AuraShare: Unified Dual-Protocol Mobile & PC Transfer Background Service
//! - LocalSend v2.1 HTTPS/mTLS server, UDP multicast (224.0.0.167:53317) & HTTP /24 subnet discovery (`localsend-rs`)
//! - Google Quick Share LAN mDNS (`_FC9F5ED42C8A._tcp.local.`) + UKEY2/P-256 + WinRT BLE (`crate::quickshare`)
//! - Runs strictly off the AuraShell UI critical path on a dedicated background Tokio worker thread.

use crate::models::{app_data_dir, now_unix_ms, ShellSettings};
use crate::quickshare::{self, QsEvent, QsPeer, QuickShareConfig, QuickShareHandle};
use localsend_rs::client::{LocalSendClient, TlsTrustPolicy};
use localsend_rs::core::build_file_metadata;
use localsend_rs::crypto::{load_or_generate_tls_certificate, TlsCertificate};
use localsend_rs::discovery::{Discovery, HttpDiscovery, MulticastDiscovery};
use localsend_rs::get_local_ip;
use localsend_rs::protocol::{DeviceInfo, DeviceType, FileId, FileMetadata, Protocol, DEFAULT_HTTP_PORT};
use localsend_rs::server::{LocalSendServer, PendingRequest, ServerEvent};
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::{mpsc as async_mpsc, oneshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareProtocol {
    LocalSend,
    QuickShare,
}

impl ShareProtocol {
    pub fn label(self) -> &'static str {
        match self {
            Self::LocalSend => "LocalSend",
            Self::QuickShare => "Quick Share",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SharePeer {
    pub id: String,
    pub alias: String,
    pub device_model: String,
    pub ip: String,
    pub port: u16,
    pub protocol: ShareProtocol,
    pub fingerprint: String,
    pub is_https: bool,
    pub last_seen_ms: u64,
    #[doc(hidden)]
    pub ls_device: Option<DeviceInfo>,
    #[doc(hidden)]
    pub qs_fullname: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharePendingOffer {
    pub id: String,
    pub sender_alias: String,
    pub protocol: ShareProtocol,
    pub pin: String,
    pub files: Vec<(String, u64)>,
    pub total_bytes: u64,
    pub is_text: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShareProgress {
    pub label: String,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub is_sending: bool,
}

impl ShareProgress {
    pub fn ratio(&self) -> f32 {
        if self.total_bytes == 0 {
            return 0.0;
        }
        (self.bytes_done as f32 / self.total_bytes as f32).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareHistoryItem {
    pub name: String,
    pub path: Option<PathBuf>,
    pub size: u64,
    pub peer_name: String,
    pub incoming: bool,
    pub protocol: ShareProtocol,
}

#[derive(Debug, Clone, Default)]
pub struct ShareSnapshot {
    pub enabled: bool,
    pub running: bool,
    pub quickshare_active: bool,
    pub ble_advertising: bool,
    pub ls_port: u16,
    pub qs_port: u16,
    pub alias: String,
    pub save_dir: PathBuf,
    pub auto_accept: bool,
    pub status_line: String,
    pub peers: Vec<SharePeer>,
    pub pending: Vec<SharePendingOffer>,
    pub progress: Option<ShareProgress>,
    pub history: Vec<ShareHistoryItem>,
}

#[derive(Debug, Clone)]
pub enum ShareUiEvent {
    OfferArrived(SharePendingOffer),
    FileSaved {
        file_name: String,
        path: PathBuf,
        size: u64,
        sender_alias: String,
        protocol: ShareProtocol,
    },
    TextReceived {
        text: String,
        sender_alias: String,
        protocol: ShareProtocol,
    },
    SendFinished {
        peer_alias: String,
        ok: bool,
        message: String,
    },
    StateChanged,
}

#[derive(Debug, Clone)]
pub struct ShareServiceConfig {
    pub enabled: bool,
    pub quickshare_enabled: bool,
    pub alias: String,
    pub save_dir: PathBuf,
    pub auto_accept: bool,
    pub pin: String,
    pub preferred_ls_port: u16,
    pub preferred_qs_port: u16,
    pub tls_dir: PathBuf,
    pub enable_network_discovery: bool,
}

impl ShareServiceConfig {
    pub fn from_shell_settings(s: &ShellSettings) -> Self {
        Self {
            enabled: s.aura_share_enabled,
            quickshare_enabled: s.aura_share_quickshare,
            alias: if s.aura_share_alias.trim().is_empty() {
                default_device_alias()
            } else {
                s.aura_share_alias.trim().to_string()
            },
            save_dir: resolve_save_dir(&s.aura_share_save_dir),
            auto_accept: s.aura_share_auto_accept,
            pin: s.aura_share_pin.trim().to_string(),
            preferred_ls_port: DEFAULT_HTTP_PORT,
            preferred_qs_port: 0,
            tls_dir: app_data_dir().join("share_tls"),
            enable_network_discovery: true,
        }
    }
}

pub fn default_device_alias() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "AuraOS".to_string())
}

pub fn resolve_save_dir(configured: &str) -> PathBuf {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        let _ = std::fs::create_dir_all(&p);
        return p;
    }
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    let dl = if home.is_empty() {
        app_data_dir().join("AuraShare")
    } else {
        PathBuf::from(home).join("Downloads").join("AuraShare")
    };
    let _ = std::fs::create_dir_all(&dl);
    dl
}

pub fn format_bytes_short(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

enum ShareCmd {
    RefreshDiscovery,
    SendFiles { peer_id: String, files: Vec<PathBuf> },
    SendText { peer_id: String, text: String },
    AcceptOffer(String),
    DeclineOffer(String),
    UpdateConfig(ShareServiceConfig),
    Shutdown,
}

pub struct AuraShareService {
    cmd_tx: async_mpsc::UnboundedSender<ShareCmd>,
    ui_rx: mpsc::Receiver<ShareUiEvent>,
    snapshot: Arc<Mutex<ShareSnapshot>>,
    worker: Option<JoinHandle<()>>,
}

impl AuraShareService {
    pub fn spawn(cfg: ShareServiceConfig) -> Self {
        let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
        let (ui_tx, ui_rx) = mpsc::channel();
        let init_snap = ShareSnapshot {
            enabled: cfg.enabled,
            alias: cfg.alias.clone(),
            save_dir: cfg.save_dir.clone(),
            auto_accept: cfg.auto_accept,
            status_line: if cfg.enabled {
                "Iniciando AuraShare (LocalSend + Quick Share)...".into()
            } else {
                "AuraShare desactivado".into()
            },
            ..Default::default()
        };
        let snapshot = Arc::new(Mutex::new(init_snap));
        let snap_bg = Arc::clone(&snapshot);

        let worker = std::thread::Builder::new()
            .name("AuraOS-ShareSvc".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(r) => r,
                    Err(e) => {
                        if let Ok(mut g) = snap_bg.lock() {
                            g.status_line = format!("Error Tokio AuraShare: {e}");
                        }
                        let _ = ui_tx.send(ShareUiEvent::StateChanged);
                        return;
                    }
                };
                rt.block_on(run_actor(cfg, cmd_rx, ui_tx, snap_bg));
            })
            .ok();

        Self {
            cmd_tx,
            ui_rx,
            snapshot,
            worker,
        }
    }

    pub fn spawn_disabled() -> Self {
        let (cmd_tx, _cmd_rx) = async_mpsc::unbounded_channel();
        let (_ui_tx, ui_rx) = mpsc::channel();
        Self {
            cmd_tx,
            ui_rx,
            snapshot: Arc::new(Mutex::new(ShareSnapshot::default())),
            worker: None,
        }
    }

    pub fn poll_events(&mut self) -> Vec<ShareUiEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.ui_rx.try_recv() {
            out.push(ev);
        }
        out
    }

    pub fn snapshot(&self) -> ShareSnapshot {
        self.snapshot.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn refresh_discovery(&self) {
        let _ = self.cmd_tx.send(ShareCmd::RefreshDiscovery);
    }

    pub fn send_files(&self, peer_id: String, files: Vec<PathBuf>) {
        if !files.is_empty() {
            let _ = self.cmd_tx.send(ShareCmd::SendFiles { peer_id, files });
        }
    }

    pub fn send_text(&self, peer_id: String, text: String) {
        if !text.trim().is_empty() {
            let _ = self.cmd_tx.send(ShareCmd::SendText { peer_id, text });
        }
    }

    pub fn accept_offer(&self, offer_id: &str) {
        let _ = self.cmd_tx.send(ShareCmd::AcceptOffer(offer_id.to_string()));
    }

    pub fn decline_offer(&self, offer_id: &str) {
        let _ = self.cmd_tx.send(ShareCmd::DeclineOffer(offer_id.to_string()));
    }

    pub fn update_config(&self, cfg: ShareServiceConfig) {
        let _ = self.cmd_tx.send(ShareCmd::UpdateConfig(cfg));
    }

    pub fn shutdown(&mut self) {
        let _ = self.cmd_tx.send(ShareCmd::Shutdown);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AuraShareService {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(ShareCmd::Shutdown);
    }
}

struct RunningEngines {
    ls_server: Option<LocalSendServer>,
    ls_events: Option<async_mpsc::Receiver<ServerEvent>>,
    ls_mc: Option<MulticastDiscovery>,
    mc_dev_rx: Option<async_mpsc::Receiver<DeviceInfo>>,
    ls_cert: Option<TlsCertificate>,
    ls_device: Option<DeviceInfo>,
    qs_handle: Option<QuickShareHandle>,
    qs_events: Option<async_mpsc::Receiver<QsEvent>>,
    ls_port: u16,
    qs_port: u16,
    ble_advertising: bool,
}

impl RunningEngines {
    fn empty() -> Self {
        Self {
            ls_server: None,
            ls_events: None,
            ls_mc: None,
            mc_dev_rx: None,
            ls_cert: None,
            ls_device: None,
            qs_handle: None,
            qs_events: None,
            ls_port: 0,
            qs_port: 0,
            ble_advertising: false,
        }
    }

    async fn stop_all(&mut self) {
        if let Some(mut mc) = self.ls_mc.take() {
            mc.stop();
        }
        if let Some(mut srv) = self.ls_server.take() {
            srv.stop().await;
        }
        if let Some(mut qs) = self.qs_handle.take() {
            qs.stop();
        }
        self.ls_events = None;
        self.mc_dev_rx = None;
        self.qs_events = None;
        self.ls_port = 0;
        self.qs_port = 0;
        self.ble_advertising = false;
    }
}

async fn start_engines(cfg: &ShareServiceConfig) -> (RunningEngines, String) {
    let mut eng = RunningEngines::empty();
    if !cfg.enabled {
        return (eng, "AuraShare desactivado".into());
    }
    let _ = std::fs::create_dir_all(&cfg.save_dir);
    let _ = std::fs::create_dir_all(&cfg.tls_dir);

    let cert_path = cfg.tls_dir.join("cert.pem");
    let key_path = cfg.tls_dir.join("key.pem");
    let cert = load_or_generate_tls_certificate(&cert_path, &key_path).ok();
    let mut ls_err = None;

    // 1. LocalSend v2.1 HTTPS server (try preferred port 53317, fallback ephemeral port if busy)
    let mut built = None;
    for candidate_port in [cfg.preferred_ls_port, 0u16] {
        let mut builder = LocalSendServer::builder()
            .alias(&cfg.alias)
            .port(candidate_port)
            .save_dir(&cfg.save_dir)
            .auto_accept(cfg.auto_accept);
        if !cfg.pin.is_empty() {
            builder = builder.pin(&cfg.pin);
        }
        if let Some(ref c) = cert {
            builder = builder.protocol(Protocol::Https).tls_certificate(c.clone());
        } else {
            builder = builder.protocol(Protocol::Http);
        }
        match builder.build().await {
            Ok((srv, ev)) => {
                built = Some((srv, ev));
                break;
            }
            Err(e) => ls_err = Some(e.to_string()),
        }
        if candidate_port == 0 {
            break;
        }
    }

    if let Some((srv, ev)) = built {
        eng.ls_port = srv.port();
        eng.ls_device = Some(srv.device().clone());
        eng.ls_server = Some(srv);
        eng.ls_events = Some(ev);
        eng.ls_cert = cert.clone();

        if cfg.enable_network_discovery {
            let mut mc = MulticastDiscovery::new_with_device(eng.ls_device.clone().unwrap());
            if let Some(ref c) = cert {
                mc.set_client_certificate(c.clone());
            }
            let (dev_tx, dev_rx) = async_mpsc::channel::<DeviceInfo>(64);
            mc.on_discovered(move |dev| {
                let _ = dev_tx.try_send(dev);
            });
            if mc.start().await.is_ok() {
                let mc_clone = mc.clone();
                tokio::spawn(async move {
                    let _ = mc_clone.announce_presence().await;
                });
                eng.ls_mc = Some(mc);
                eng.mc_dev_rx = Some(dev_rx);
            }
        }
    }

    // 2. Quick Share engine (_FC9F5ED42C8A._tcp + UKEY2 + optional WinRT BLE)
    if cfg.quickshare_enabled {
        let (qs_tx, qs_rx) = async_mpsc::channel(64);
        let qs_cfg = QuickShareConfig {
            alias: cfg.alias.clone(),
            save_dir: cfg.save_dir.clone(),
            auto_accept: cfg.auto_accept,
            preferred_port: cfg.preferred_qs_port,
        };
        if let Ok(qs) = quickshare::start_quickshare_engine(qs_cfg, qs_tx, cfg.enable_network_discovery).await {
            eng.qs_port = qs.port;
            eng.ble_advertising = qs.ble_advertising;
            eng.qs_handle = Some(qs);
            eng.qs_events = Some(qs_rx);
        }
    }

    let status = match (eng.ls_port > 0, eng.qs_port > 0) {
        (true, true) => format!("LocalSend :{} · Quick Share :{}", eng.ls_port, eng.qs_port),
        (true, false) => format!("LocalSend :{}", eng.ls_port),
        (false, true) => format!("Quick Share :{}", eng.qs_port),
        (false, false) => ls_err.unwrap_or_else(|| "Sin puertos activos".into()),
    };
    (eng, status)
}

async fn run_actor(
    mut cfg: ShareServiceConfig,
    mut cmd_rx: async_mpsc::UnboundedReceiver<ShareCmd>,
    ui_tx: mpsc::Sender<ShareUiEvent>,
    snapshot: Arc<Mutex<ShareSnapshot>>,
) {
    let (mut eng, mut status_line) = start_engines(&cfg).await;
    let mut peers: HashMap<String, SharePeer> = HashMap::new();
    let mut pending_ls: HashMap<String, PendingRequest> = HashMap::new();
    let mut pending_qs: HashMap<String, oneshot::Sender<bool>> = HashMap::new();
    let mut pending_offers: Vec<SharePendingOffer> = Vec::new();
    let mut progress: Option<ShareProgress> = None;
    let mut history: Vec<ShareHistoryItem> = Vec::new();
    let (internal_tx, mut internal_rx) = async_mpsc::unbounded_channel::<InternalMsg>();

    sync_snapshot(
        &snapshot,
        &cfg,
        &eng,
        &status_line,
        &peers,
        &pending_offers,
        &progress,
        &history,
        &ui_tx,
    );

    if cfg.enabled && cfg.enable_network_discovery {
        trigger_http_subnet_scan(&eng, internal_tx.clone());
    }

    let mut announce_tick = tokio::time::interval(Duration::from_secs(20));
    announce_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = announce_tick.tick() => {
                // Prune peers silent > 120s
                let cutoff = now_unix_ms().saturating_sub(120_000);
                let before = peers.len();
                peers.retain(|_, p| p.last_seen_ms >= cutoff);
                if let Some(ref mc) = eng.ls_mc {
                    let mc_c = mc.clone();
                    tokio::spawn(async move {
                        let _ = mc_c.announce_presence().await;
                    });
                }
                if peers.len() != before {
                    sync_snapshot(&snapshot, &cfg, &eng, &status_line, &peers, &pending_offers, &progress, &history, &ui_tx);
                }
            }
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    ShareCmd::Shutdown => {
                        eng.stop_all().await;
                        break;
                    }
                    ShareCmd::RefreshDiscovery => {
                        if let Some(ref mc) = eng.ls_mc {
                            let mc_c = mc.clone();
                            tokio::spawn(async move {
                                let _ = mc_c.announce_presence().await;
                            });
                        }
                        if cfg.enabled && cfg.enable_network_discovery {
                            trigger_http_subnet_scan(&eng, internal_tx.clone());
                        }
                    }
                    ShareCmd::AcceptOffer(oid) => {
                        pending_offers.retain(|o| o.id != oid);
                        if let Some(req) = pending_ls.remove(&oid) {
                            req.accept();
                        }
                        if let Some(tx) = pending_qs.remove(&oid) {
                            let _ = tx.send(true);
                        }
                        sync_snapshot(&snapshot, &cfg, &eng, &status_line, &peers, &pending_offers, &progress, &history, &ui_tx);
                    }
                    ShareCmd::DeclineOffer(oid) => {
                        pending_offers.retain(|o| o.id != oid);
                        if let Some(req) = pending_ls.remove(&oid) {
                            req.decline();
                        }
                        if let Some(tx) = pending_qs.remove(&oid) {
                            let _ = tx.send(false);
                        }
                        sync_snapshot(&snapshot, &cfg, &eng, &status_line, &peers, &pending_offers, &progress, &history, &ui_tx);
                    }
                    ShareCmd::SendFiles { peer_id, files } => {
                        if let Some(peer) = peers.get(&peer_id).cloned() {
                            let itx = internal_tx.clone();
                            let local_dev = eng.ls_device.clone();
                            let cert = eng.ls_cert.clone();
                            let alias = cfg.alias.clone();
                            tokio::spawn(async move {
                                send_to_peer_task(peer, files, local_dev, cert, alias, itx).await;
                            });
                        }
                    }
                    ShareCmd::SendText { peer_id, text } => {
                        if let Some(peer) = peers.get(&peer_id).cloned() {
                            let itx = internal_tx.clone();
                            let local_dev = eng.ls_device.clone();
                            let cert = eng.ls_cert.clone();
                            let alias = cfg.alias.clone();
                            tokio::spawn(async move {
                                send_text_to_peer_task(peer, text, local_dev, cert, alias, itx).await;
                            });
                        }
                    }
                    ShareCmd::UpdateConfig(next) => {
                        let restart_needed = next.enabled != cfg.enabled
                            || next.quickshare_enabled != cfg.quickshare_enabled
                            || next.alias != cfg.alias
                            || next.save_dir != cfg.save_dir
                            || next.pin != cfg.pin;
                        if !restart_needed && next.auto_accept != cfg.auto_accept {
                            if let Some(ref srv) = eng.ls_server {
                                srv.set_auto_accept(next.auto_accept);
                            }
                            if let Some(ref qs) = eng.qs_handle {
                                qs.update_config(next.alias.clone(), next.save_dir.clone(), next.auto_accept).await;
                            }
                            cfg = next;
                        } else {
                            cfg = next;
                            eng.stop_all().await;
                            peers.clear();
                            pending_ls.clear();
                            pending_qs.clear();
                            pending_offers.clear();
                            let (new_eng, new_st) = start_engines(&cfg).await;
                            eng = new_eng;
                            status_line = new_st;
                            if cfg.enabled && cfg.enable_network_discovery {
                                trigger_http_subnet_scan(&eng, internal_tx.clone());
                            }
                        }
                        sync_snapshot(&snapshot, &cfg, &eng, &status_line, &peers, &pending_offers, &progress, &history, &ui_tx);
                    }
                }
            }
            Some(imsg) = internal_rx.recv() => {
                match imsg {
                    InternalMsg::HttpFound(devs) => {
                        for d in devs {
                            upsert_ls_peer(&mut peers, d);
                        }
                        sync_snapshot(&snapshot, &cfg, &eng, &status_line, &peers, &pending_offers, &progress, &history, &ui_tx);
                    }
                    InternalMsg::SendProgress { label, done, total } => {
                        progress = Some(ShareProgress { label, bytes_done: done, total_bytes: total, is_sending: true });
                        sync_snapshot(&snapshot, &cfg, &eng, &status_line, &peers, &pending_offers, &progress, &history, &ui_tx);
                    }
                    InternalMsg::SendDone { peer_alias, file_names, total_bytes, protocol, ok, message } => {
                        progress = None;
                        if ok {
                            for fname in file_names {
                                push_history(&mut history, ShareHistoryItem {
                                    name: fname,
                                    path: None,
                                    size: total_bytes,
                                    peer_name: peer_alias.clone(),
                                    incoming: false,
                                    protocol,
                                });
                            }
                        }
                        let _ = ui_tx.send(ShareUiEvent::SendFinished { peer_alias, ok, message });
                        sync_snapshot(&snapshot, &cfg, &eng, &status_line, &peers, &pending_offers, &progress, &history, &ui_tx);
                    }
                }
            }
            mc_ev = async {
                if let Some(ref mut rx) = eng.mc_dev_rx { Some(rx.recv().await) } else { std::future::pending().await }
            } => {
                match mc_ev {
                    Some(Some(dev)) => {
                        upsert_ls_peer(&mut peers, dev);
                        sync_snapshot(&snapshot, &cfg, &eng, &status_line, &peers, &pending_offers, &progress, &history, &ui_tx);
                    }
                    Some(None) | None => {
                        eng.mc_dev_rx = None;
                    }
                }
            }
            ls_ev = async {
                if let Some(ref mut rx) = eng.ls_events { Some(rx.recv().await) } else { std::future::pending().await }
            } => {
                let Some(sev) = ls_ev.flatten() else {
                    eng.ls_events = None;
                    continue;
                };
                match sev {
                    ServerEvent::PeerRegistered(dev) => {
                        upsert_ls_peer(&mut peers, dev);
                    }
                    ServerEvent::TransferRequest(req) => {
                        let sid = format!("ls_{}", now_unix_ms());
                        let files: Vec<(String, u64)> = req.files().values().map(|f| (f.file_name.clone(), f.size)).collect();
                        let total: u64 = files.iter().map(|(_, s)| *s).sum();
                        let offer = SharePendingOffer {
                            id: sid.clone(),
                            sender_alias: req.sender().alias.clone(),
                            protocol: ShareProtocol::LocalSend,
                            pin: String::new(),
                            files,
                            total_bytes: total,
                            is_text: false,
                        };
                        pending_ls.insert(sid, req);
                        pending_offers.push(offer.clone());
                        let _ = ui_tx.send(ShareUiEvent::OfferArrived(offer));
                    }
                    ServerEvent::FileReceiveProgress { file_name, bytes_received, total_bytes, .. } => {
                        progress = Some(ShareProgress {
                            label: format!("Recibiendo {file_name}"),
                            bytes_done: bytes_received,
                            total_bytes,
                            is_sending: false,
                        });
                    }
                    ServerEvent::FileReceived { file_name, path, size, sender_alias, .. } => {
                        push_history(&mut history, ShareHistoryItem {
                            name: file_name.clone(),
                            path: Some(path.clone()),
                            size,
                            peer_name: sender_alias.clone(),
                            incoming: true,
                            protocol: ShareProtocol::LocalSend,
                        });
                        let _ = ui_tx.send(ShareUiEvent::FileSaved {
                            file_name,
                            path,
                            size,
                            sender_alias,
                            protocol: ShareProtocol::LocalSend,
                        });
                    }
                    ServerEvent::TextReceived { text, sender_alias, .. } => {
                        let _ = ui_tx.send(ShareUiEvent::TextReceived {
                            text,
                            sender_alias,
                            protocol: ShareProtocol::LocalSend,
                        });
                    }
                    ServerEvent::SessionDone { .. } => {
                        progress = None;
                    }
                    _ => {}
                }
                sync_snapshot(&snapshot, &cfg, &eng, &status_line, &peers, &pending_offers, &progress, &history, &ui_tx);
            }
            qs_ev = async {
                if let Some(ref mut rx) = eng.qs_events { Some(rx.recv().await) } else { std::future::pending().await }
            } => {
                let Some(qev) = qs_ev.flatten() else {
                    eng.qs_events = None;
                    continue;
                };
                match qev {
                    QsEvent::PeerDiscovered(qp) => {
                        upsert_qs_peer(&mut peers, qp);
                    }
                    QsEvent::PeerRemoved(fullname) => {
                        peers.retain(|_, p| p.qs_fullname.as_deref() != Some(fullname.as_str()));
                    }
                    QsEvent::IncomingOffer { id, sender_name, pin, files, is_text, responder } => {
                        let total: u64 = files.iter().map(|(_, s)| *s).sum();
                        let offer = SharePendingOffer {
                            id: id.clone(),
                            sender_alias: sender_name,
                            protocol: ShareProtocol::QuickShare,
                            pin,
                            files,
                            total_bytes: total,
                            is_text,
                        };
                        pending_qs.insert(id, responder);
                        pending_offers.push(offer.clone());
                        let _ = ui_tx.send(ShareUiEvent::OfferArrived(offer));
                    }
                    QsEvent::ReceiveProgress { bytes_done, total_bytes, .. } => {
                        progress = Some(ShareProgress {
                            label: "Quick Share recibiendo...".into(),
                            bytes_done,
                            total_bytes,
                            is_sending: false,
                        });
                    }
                    QsEvent::FileReceived { sender_name, file_name, path, size } => {
                        progress = None;
                        push_history(&mut history, ShareHistoryItem {
                            name: file_name.clone(),
                            path: Some(path.clone()),
                            size,
                            peer_name: sender_name.clone(),
                            incoming: true,
                            protocol: ShareProtocol::QuickShare,
                        });
                        let _ = ui_tx.send(ShareUiEvent::FileSaved {
                            file_name,
                            path,
                            size,
                            sender_alias: sender_name,
                            protocol: ShareProtocol::QuickShare,
                        });
                    }
                    QsEvent::TextReceived { sender_name, text } => {
                        let _ = ui_tx.send(ShareUiEvent::TextReceived {
                            text,
                            sender_alias: sender_name,
                            protocol: ShareProtocol::QuickShare,
                        });
                    }
                }
                sync_snapshot(&snapshot, &cfg, &eng, &status_line, &peers, &pending_offers, &progress, &history, &ui_tx);
            }
        }
    }
}

enum InternalMsg {
    HttpFound(Vec<DeviceInfo>),
    SendProgress { label: String, done: u64, total: u64 },
    SendDone { peer_alias: String, file_names: Vec<String>, total_bytes: u64, protocol: ShareProtocol, ok: bool, message: String },
}

fn push_history(list: &mut Vec<ShareHistoryItem>, item: ShareHistoryItem) {
    list.insert(0, item);
    if list.len() > 16 {
        list.truncate(16);
    }
}

fn upsert_ls_peer(peers: &mut HashMap<String, SharePeer>, dev: DeviceInfo) {
    let Some(ref ip) = dev.ip else { return };
    let key = format!("ls:{}", dev.fingerprint);
    let model = dev.device_model.clone().unwrap_or_else(|| {
        match dev.device_type.unwrap_or(DeviceType::Desktop) {
            DeviceType::Mobile => "Móvil".into(),
            DeviceType::Desktop => "PC".into(),
            _ => "LocalSend".into(),
        }
    });
    peers.insert(
        key.clone(),
        SharePeer {
            id: key,
            alias: dev.alias.clone(),
            device_model: model,
            ip: ip.clone(),
            port: dev.port,
            protocol: ShareProtocol::LocalSend,
            fingerprint: dev.fingerprint.clone(),
            is_https: dev.protocol == Protocol::Https,
            last_seen_ms: now_unix_ms(),
            ls_device: Some(dev),
            qs_fullname: None,
        },
    );
}

fn upsert_qs_peer(peers: &mut HashMap<String, SharePeer>, qp: QsPeer) {
    peers.insert(
        qp.id.clone(),
        SharePeer {
            id: qp.id,
            alias: qp.name,
            device_model: qp.device_type.label_es().into(),
            ip: qp.ip.to_string(),
            port: qp.port,
            protocol: ShareProtocol::QuickShare,
            fingerprint: String::new(),
            is_https: false,
            last_seen_ms: now_unix_ms(),
            ls_device: None,
            qs_fullname: Some(qp.fullname),
        },
    );
}

fn sync_snapshot(
    slot: &Arc<Mutex<ShareSnapshot>>,
    cfg: &ShareServiceConfig,
    eng: &RunningEngines,
    status_line: &str,
    peers: &HashMap<String, SharePeer>,
    pending: &[SharePendingOffer],
    progress: &Option<ShareProgress>,
    history: &[ShareHistoryItem],
    ui_tx: &mpsc::Sender<ShareUiEvent>,
) {
    let mut sorted_peers: Vec<SharePeer> = peers.values().cloned().collect();
    sorted_peers.sort_by(|a, b| a.alias.to_lowercase().cmp(&b.alias.to_lowercase()));
    if let Ok(mut g) = slot.lock() {
        g.enabled = cfg.enabled;
        g.running = eng.ls_port > 0 || eng.qs_port > 0;
        g.quickshare_active = eng.qs_port > 0;
        g.ble_advertising = eng.ble_advertising;
        g.ls_port = eng.ls_port;
        g.qs_port = eng.qs_port;
        g.alias = cfg.alias.clone();
        g.save_dir = cfg.save_dir.clone();
        g.auto_accept = cfg.auto_accept;
        g.status_line = status_line.to_string();
        g.peers = sorted_peers;
        g.pending = pending.to_vec();
        g.progress = progress.clone();
        g.history = history.to_vec();
    }
    let _ = ui_tx.send(ShareUiEvent::StateChanged);
}

fn trigger_http_subnet_scan(eng: &RunningEngines, tx: async_mpsc::UnboundedSender<InternalMsg>) {
    let (Some(ref dev), Some(ref cert)) = (&eng.ls_device, &eng.ls_cert) else {
        return;
    };
    let dev_c = dev.clone();
    let cert_c = cert.clone();
    tokio::spawn(async move {
        let Ok(ip) = get_local_ip() else { return };
        let base_ip = ip.to_string();
        if let Ok(disc) = HttpDiscovery::new_with_client_certificate(
            dev_c.alias.clone(),
            DEFAULT_HTTP_PORT,
            Protocol::Https,
            &cert_c,
        ) {
            if let Ok(out) = disc.scan_subnet_within(&base_ip, Duration::from_millis(2400)).await {
                if !out.devices.is_empty() {
                    let _ = tx.send(InternalMsg::HttpFound(out.devices));
                }
            }
        }
    });
}

struct TempCleanupGuard(Vec<PathBuf>);

impl Drop for TempCleanupGuard {
    fn drop(&mut self) {
        for p in self.0.drain(..) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// Resolves input files and zips any directory into `%TEMP%\AuraShare_Folders\<name>.zip`.
/// Returns `(resolved_files, temp_zip_files_to_cleanup)`.
pub(crate) fn prepare_send_paths(paths: &[PathBuf]) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let mut resolved = Vec::new();
    let mut temp_cleanup = Vec::new();

    for p in paths {
        if p.is_file() {
            resolved.push(p.clone());
        } else if p.is_dir() {
            let raw_name = p
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Carpeta");
            let safe_name: String = raw_name
                .chars()
                .map(|c| {
                    if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                        '_'
                    } else {
                        c
                    }
                })
                .collect();
            let tmp_dir = std::env::temp_dir().join("AuraShare_Folders");
            let _ = std::fs::create_dir_all(&tmp_dir);
            let zip_path = tmp_dir.join(format!("{}_{}.zip", safe_name, now_unix_ms()));
            crate::zip_util::compress_paths_to_zip(std::slice::from_ref(p), &zip_path).map_err(|e| {
                if e.contains("No files") {
                    format!("La carpeta '{}' no contiene archivos para enviar", raw_name)
                } else {
                    format!("No se pudo empaquetar '{}': {e}", raw_name)
                }
            })?;
            resolved.push(zip_path.clone());
            temp_cleanup.push(zip_path);
        }
    }

    if resolved.is_empty() {
        return Err("No hay archivos válidos para enviar".into());
    }
    Ok((resolved, temp_cleanup))
}

async fn send_to_peer_task(
    peer: SharePeer,
    raw_files: Vec<PathBuf>,
    local_dev: Option<DeviceInfo>,
    cert: Option<TlsCertificate>,
    alias: String,
    tx: async_mpsc::UnboundedSender<InternalMsg>,
) {
    if raw_files.iter().any(|p| p.is_dir()) {
        let _ = tx.send(InternalMsg::SendProgress {
            label: format!("Empaquetando carpeta para {}...", peer.alias),
            done: 0,
            total: 100,
        });
    }

    let prepared = tokio::task::spawn_blocking(move || prepare_send_paths(&raw_files)).await;
    let (files, cleanup) = match prepared {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => {
            let _ = tx.send(InternalMsg::SendDone {
                peer_alias: peer.alias,
                file_names: Vec::new(),
                total_bytes: 0,
                protocol: peer.protocol,
                ok: false,
                message: e,
            });
            return;
        }
        Err(e) => {
            let _ = tx.send(InternalMsg::SendDone {
                peer_alias: peer.alias,
                file_names: Vec::new(),
                total_bytes: 0,
                protocol: peer.protocol,
                ok: false,
                message: format!("Error preparando envío: {e}"),
            });
            return;
        }
    };
    let _cleanup_guard = TempCleanupGuard(cleanup);

    let fnames: Vec<String> = files
        .iter()
        .filter_map(|p| p.file_name().and_then(|s| s.to_str()).map(str::to_string))
        .collect();
    let total_bytes: u64 = files
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok().map(|m| m.len()))
        .sum();

    match peer.protocol {
        ShareProtocol::QuickShare => {
            let Ok(ip) = peer.ip.parse::<IpAddr>() else {
                let _ = tx.send(InternalMsg::SendDone {
                    peer_alias: peer.alias,
                    file_names: fnames,
                    total_bytes,
                    protocol: ShareProtocol::QuickShare,
                    ok: false,
                    message: "IP inválida".into(),
                });
                return;
            };
            let tx_p = tx.clone();
            let label = format!("Enviando a {}", peer.alias);
            let _ = tx.send(InternalMsg::SendProgress {
                label: format!("Esperando a {}...", peer.alias),
                done: 0,
                total: total_bytes.max(1),
            });
            let last_pct = Mutex::new(0u64);
            let res = quickshare::send_files_to_peer(ip, peer.port, &alias, &files, |done, tot| {
                let pct = if tot > 0 { done * 100 / tot } else { 0 };
                let mut lp = last_pct.lock().unwrap();
                if pct >= *lp + 5 || done == tot {
                    *lp = pct;
                    let _ = tx_p.send(InternalMsg::SendProgress {
                        label: label.clone(),
                        done,
                        total: tot,
                    });
                }
            })
            .await;
            let _ = tx.send(InternalMsg::SendDone {
                peer_alias: peer.alias.clone(),
                file_names: fnames,
                total_bytes,
                protocol: ShareProtocol::QuickShare,
                ok: res.is_ok(),
                message: match res {
                    Ok(()) => format!("Enviado por Quick Share a {}", peer.alias),
                    Err(e) => e,
                },
            });
        }
        ShareProtocol::LocalSend => {
            let Some(target) = peer.ls_device.clone() else { return };
            let Some(ldev) = local_dev else { return };
            let client = build_ls_client(&target, ldev, cert);
            let Ok(client) = client else {
                let _ = tx.send(InternalMsg::SendDone {
                    peer_alias: peer.alias,
                    file_names: fnames,
                    total_bytes,
                    protocol: ShareProtocol::LocalSend,
                    ok: false,
                    message: "Error inicializando cliente TLS LocalSend".into(),
                });
                return;
            };

            let mut file_map: HashMap<FileId, FileMetadata> = HashMap::new();
            let mut ordered: Vec<(FileId, PathBuf, u64)> = Vec::new();
            for path in &files {
                if let Ok(meta) = build_file_metadata(path).await {
                    let id = meta.id.clone();
                    let sz = meta.size;
                    file_map.insert(id.clone(), meta);
                    ordered.push((id, path.clone(), sz));
                }
            }
            if file_map.is_empty() {
                let _ = tx.send(InternalMsg::SendDone {
                    peer_alias: peer.alias,
                    file_names: fnames,
                    total_bytes,
                    protocol: ShareProtocol::LocalSend,
                    ok: false,
                    message: "No se pudo leer los archivos para enviar".into(),
                });
                return;
            }

            let prep = match client.prepare_upload(&target, file_map, None).await {
                Ok(r) => r,
                Err(e) => {
                    let _ = tx.send(InternalMsg::SendDone {
                        peer_alias: peer.alias,
                        file_names: fnames,
                        total_bytes,
                        protocol: ShareProtocol::LocalSend,
                        ok: false,
                        message: format!("Rechazado o sin respuesta: {e}"),
                    });
                    return;
                }
            };

            let mut uploaded_before = 0u64;
            for (fid, path, sz) in ordered {
                if let Some(token) = prep.files.get(&fid) {
                    let tx_p = tx.clone();
                    let lbl = format!("Enviando a {}", peer.alias);
                    let tot_all = total_bytes.max(1);
                    let cb = Box::new(move |sent_file, _, _| {
                        let _ = tx_p.send(InternalMsg::SendProgress {
                            label: lbl.clone(),
                            done: uploaded_before + sent_file,
                            total: tot_all,
                        });
                    });
                    if let Err(e) = client
                        .upload_file(&target, &prep.session_id, &fid, token, &path, Some(cb))
                        .await
                    {
                        let _ = tx.send(InternalMsg::SendDone {
                            peer_alias: peer.alias,
                            file_names: fnames,
                            total_bytes,
                            protocol: ShareProtocol::LocalSend,
                            ok: false,
                            message: format!("Fallo subiendo archivo: {e}"),
                        });
                        return;
                    }
                    uploaded_before += sz;
                }
            }
            let _ = tx.send(InternalMsg::SendDone {
                peer_alias: peer.alias.clone(),
                file_names: fnames,
                total_bytes,
                protocol: ShareProtocol::LocalSend,
                ok: true,
                message: format!("Enviado por LocalSend a {}", peer.alias),
            });
        }
    }
}

async fn send_text_to_peer_task(
    peer: SharePeer,
    text: String,
    local_dev: Option<DeviceInfo>,
    cert: Option<TlsCertificate>,
    alias: String,
    tx: async_mpsc::UnboundedSender<InternalMsg>,
) {
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        let _ = tx.send(InternalMsg::SendDone {
            peer_alias: peer.alias,
            file_names: Vec::new(),
            total_bytes: 0,
            protocol: peer.protocol,
            ok: false,
            message: "Texto o enlace vacío".into(),
        });
        return;
    }
    let short_lbl: String = if trimmed.chars().count() > 36 {
        format!("{}…", trimmed.chars().take(36).collect::<String>())
    } else {
        trimmed.clone()
    };
    let byte_len = trimmed.as_bytes().len() as u64;

    match peer.protocol {
        ShareProtocol::QuickShare => {
            let Ok(ip) = peer.ip.parse::<IpAddr>() else {
                let _ = tx.send(InternalMsg::SendDone {
                    peer_alias: peer.alias,
                    file_names: Vec::new(),
                    total_bytes: byte_len,
                    protocol: ShareProtocol::QuickShare,
                    ok: false,
                    message: "IP inválida".into(),
                });
                return;
            };
            let _ = tx.send(InternalMsg::SendProgress {
                label: format!("Esperando a {}...", peer.alias),
                done: 0,
                total: byte_len.max(1),
            });
            let res = quickshare::send_text_to_peer(ip, peer.port, &alias, &trimmed).await;
            let _ = tx.send(InternalMsg::SendDone {
                peer_alias: peer.alias.clone(),
                file_names: if res.is_ok() { vec![short_lbl] } else { Vec::new() },
                total_bytes: byte_len,
                protocol: ShareProtocol::QuickShare,
                ok: res.is_ok(),
                message: match res {
                    Ok(()) => format!("Enlace/texto enviado por Quick Share a {}", peer.alias),
                    Err(e) => e,
                },
            });
        }
        ShareProtocol::LocalSend => {
            let Some(target) = peer.ls_device.clone() else { return };
            let Some(ldev) = local_dev else { return };
            let Ok(client) = build_ls_client(&target, ldev, cert) else {
                let _ = tx.send(InternalMsg::SendDone {
                    peer_alias: peer.alias,
                    file_names: Vec::new(),
                    total_bytes: byte_len,
                    protocol: ShareProtocol::LocalSend,
                    ok: false,
                    message: "Error inicializando cliente TLS LocalSend".into(),
                });
                return;
            };

            let fid = FileId::from_string("text_1".into());
            let mut file_map = HashMap::new();
            file_map.insert(
                fid.clone(),
                FileMetadata {
                    id: fid.clone(),
                    file_name: "message.txt".into(),
                    size: byte_len,
                    file_type: "text/plain".into(),
                    sha256: None,
                    preview: Some(trimmed.clone()),
                    metadata: None,
                },
            );

            let prep = match client.prepare_upload(&target, file_map, None).await {
                Ok(r) => r,
                Err(e) => {
                    let _ = tx.send(InternalMsg::SendDone {
                        peer_alias: peer.alias,
                        file_names: Vec::new(),
                        total_bytes: byte_len,
                        protocol: ShareProtocol::LocalSend,
                        ok: false,
                        message: format!("Rechazado o sin respuesta: {e}"),
                    });
                    return;
                }
            };

            if let Some(token) = prep.files.get(&fid) {
                if let Err(e) = client
                    .upload_bytes(&target, &prep.session_id, &fid, token, trimmed.into_bytes())
                    .await
                {
                    let _ = tx.send(InternalMsg::SendDone {
                        peer_alias: peer.alias,
                        file_names: Vec::new(),
                        total_bytes: byte_len,
                        protocol: ShareProtocol::LocalSend,
                        ok: false,
                        message: format!("Error enviando texto: {e}"),
                    });
                    return;
                }
            }

            let _ = tx.send(InternalMsg::SendDone {
                peer_alias: peer.alias.clone(),
                file_names: vec![short_lbl],
                total_bytes: byte_len,
                protocol: ShareProtocol::LocalSend,
                ok: true,
                message: format!("Enlace/texto enviado por LocalSend a {}", peer.alias),
            });
        }
    }
}

// ==================== OS-WIDE SHARE IPC, .URL SHORTCUTS & EXPLORER CONTEXT MENU ====================

pub const WM_AURAOS_SHARE_REQUEST_NAME: &str = "WM_AURAOS_SHARE_REQUEST_V1";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShareIpcRequest {
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub source_app: String,
    #[serde(default)]
    pub ts_ms: u64,
}

pub fn share_queue_path() -> PathBuf {
    app_data_dir().join("ipc").join("share_queue.jsonl")
}

/// Extracts an `http://` or `https://` target from a Windows `.url` Internet Shortcut file.
pub fn extract_url_from_internet_shortcut(path: &std::path::Path) -> Option<String> {
    let ext = path.extension().and_then(|s| s.to_str())?;
    if !ext.eq_ignore_ascii_case("url") {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > 32 * 1024 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let raw = String::from_utf8_lossy(&bytes);
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.len() >= 4 && trimmed[..4].eq_ignore_ascii_case("url=") {
            let url = trimmed[4..].trim();
            if url.starts_with("http://") || url.starts_with("https://") {
                return Some(url.to_string());
            }
        }
    }
    None
}

pub fn enqueue_share_request(
    paths: &[PathBuf],
    text: Option<&str>,
    source_app: &str,
) -> Result<(), String> {
    enqueue_share_request_to(&share_queue_path(), paths, text, source_app, true)
}

fn enqueue_share_request_to(
    queue_file: &std::path::Path,
    paths: &[PathBuf],
    text: Option<&str>,
    source_app: &str,
    broadcast: bool,
) -> Result<(), String> {
    let clean_paths: Vec<String> = paths
        .iter()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    let clean_text = text.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    if clean_paths.is_empty() && clean_text.is_none() {
        return Err("Nada que compartir".into());
    }

    if let Some(parent) = queue_file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Error creando carpeta IPC: {e}"))?;
    }
    let req = ShareIpcRequest {
        paths: clean_paths,
        text: clean_text,
        source_app: source_app.to_string(),
        ts_ms: now_unix_ms(),
    };
    let line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(queue_file)
        .map_err(|e| format!("Error escribiendo cola AuraShare: {e}"))?;
    use std::io::Write;
    writeln!(f, "{line}").map_err(|e| format!("Error guardando solicitud AuraShare: {e}"))?;

    if broadcast {
        unsafe {
            use windows::core::PCWSTR;
            use windows::Win32::Foundation::{LPARAM, WPARAM};
            use windows::Win32::UI::WindowsAndMessaging::{
                FindWindowW, PostMessageW, RegisterWindowMessageW, HWND_BROADCAST,
            };
            let wname = crate::win32_shell::to_wide(WM_AURAOS_SHARE_REQUEST_NAME);
            let msg = RegisterWindowMessageW(PCWSTR(wname.as_ptr()));
            if msg != 0 {
                let top_w = crate::win32_shell::to_wide("AuraTopBar");
                let target = FindWindowW(None, PCWSTR(top_w.as_ptr())).unwrap_or(HWND_BROADCAST);
                let dst = if target.is_invalid() { HWND_BROADCAST } else { target };
                let _ = PostMessageW(dst, msg, WPARAM(0), LPARAM(0));
            }
        }
    }
    Ok(())
}

pub fn poll_share_queue() -> Vec<ShareIpcRequest> {
    poll_share_queue_from(&share_queue_path())
}

fn poll_share_queue_from(queue_file: &std::path::Path) -> Vec<ShareIpcRequest> {
    if !queue_file.exists() {
        return Vec::new();
    }
    let Some(parent) = queue_file.parent() else {
        return Vec::new();
    };
    let drain = parent.join(format!("share_queue.drain_{}_{}.jsonl", std::process::id(), now_unix_ms()));
    if std::fs::rename(queue_file, &drain).is_err() {
        return Vec::new();
    }
    let raw = std::fs::read_to_string(&drain).unwrap_or_default();
    let _ = std::fs::remove_file(&drain);

    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(req) = serde_json::from_str::<ShareIpcRequest>(trimmed) {
            out.push(req);
        }
    }
    out
}

const EXPLORER_SHARE_KEYS: &[&str] = &[
    r"Software\Classes\*\shell\AuraShare",
    r"Software\Classes\Directory\shell\AuraShare",
    r"Software\Classes\Directory\Background\shell\AuraShare",
];

fn hkcu_read_sz(subkey: &str, name: Option<&str>) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_SZ,
        REG_VALUE_TYPE,
    };
    unsafe {
        let mut hk = HKEY::default();
        let wsub = crate::win32_shell::to_wide(subkey);
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(wsub.as_ptr()), 0, KEY_READ, &mut hk).is_err() {
            return None;
        }
        let wname = name.map(crate::win32_shell::to_wide);
        let pname = wname.as_ref().map(|v| PCWSTR(v.as_ptr())).unwrap_or(PCWSTR::null());
        let mut ty = REG_VALUE_TYPE::default();
        let mut buf = [0u16; 512];
        let mut sz = (buf.len() * 2) as u32;
        let ok = RegQueryValueExW(
            hk,
            pname,
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut sz),
        )
        .is_ok()
            && ty == REG_SZ;
        let _ = RegCloseKey(hk);
        ok.then(|| crate::win32_shell::from_wide(&buf))
    }
}

fn hkcu_set_sz(subkey: &str, name: Option<&str>, val: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
        REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    unsafe {
        let mut hk = HKEY::default();
        let wsub = crate::win32_shell::to_wide(subkey);
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wsub.as_ptr()),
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
            let wname = name.map(crate::win32_shell::to_wide);
            let pname = wname.as_ref().map(|v| PCWSTR(v.as_ptr())).unwrap_or(PCWSTR::null());
            let wval = crate::win32_shell::to_wide(val);
            let bytes = std::slice::from_raw_parts(wval.as_ptr() as *const u8, wval.len() * 2);
            let _ = RegSetValueExW(hk, pname, 0, REG_SZ, Some(bytes));
            let _ = RegCloseKey(hk);
        }
    }
}

/// Registers "Compartir con AuraShare" in Windows Explorer right-click menus (HKCU, zero UAC).
pub fn register_windows_context_menu(install_dir: &std::path::Path) {
    let exe = install_dir.join("AuraShell.exe");
    if !exe.exists() {
        return;
    }
    let exe_str = exe.to_string_lossy().to_string();
    let ico_path = install_dir.join("AuraShell.ico");
    let icon_val = if ico_path.exists() {
        ico_path.to_string_lossy().to_string()
    } else {
        format!("{exe_str},0")
    };
    let file_cmd = format!("\"{exe_str}\" --share \"%1\"");
    let bg_cmd = format!("\"{exe_str}\" --share \"%V\"");

    let c1 = hkcu_read_sz(r"Software\Classes\*\shell\AuraShare\command", None);
    let c2 = hkcu_read_sz(r"Software\Classes\Directory\shell\AuraShare\command", None);
    let c3 = hkcu_read_sz(r"Software\Classes\Directory\Background\shell\AuraShare\command", None);
    if c1.as_deref() == Some(file_cmd.as_str())
        && c2.as_deref() == Some(file_cmd.as_str())
        && c3.as_deref() == Some(bg_cmd.as_str())
    {
        return;
    }

    hkcu_set_sz(r"Software\Classes\*\shell\AuraShare", None, "Compartir con AuraShare");
    hkcu_set_sz(r"Software\Classes\*\shell\AuraShare", Some("Icon"), &icon_val);
    hkcu_set_sz(r"Software\Classes\*\shell\AuraShare", Some("MultiSelectModel"), "Player");
    hkcu_set_sz(r"Software\Classes\*\shell\AuraShare\command", None, &file_cmd);

    hkcu_set_sz(r"Software\Classes\Directory\shell\AuraShare", None, "Compartir carpeta con AuraShare");
    hkcu_set_sz(r"Software\Classes\Directory\shell\AuraShare", Some("Icon"), &icon_val);
    hkcu_set_sz(r"Software\Classes\Directory\shell\AuraShare\command", None, &file_cmd);

    hkcu_set_sz(r"Software\Classes\Directory\Background\shell\AuraShare", None, "Compartir esta carpeta con AuraShare");
    hkcu_set_sz(r"Software\Classes\Directory\Background\shell\AuraShare", Some("Icon"), &icon_val);
    hkcu_set_sz(r"Software\Classes\Directory\Background\shell\AuraShare\command", None, &bg_cmd);

    unsafe {
        use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

/// Removes AuraShare Windows Explorer context menu entries cleanly during uninstall/restore.
pub fn unregister_windows_context_menu() {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
    use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
    unsafe {
        for k in EXPLORER_SHARE_KEYS {
            let wk = crate::win32_shell::to_wide(k);
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(wk.as_ptr()));
        }
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

fn build_ls_client(
    target: &DeviceInfo,
    local_dev: DeviceInfo,
    cert: Option<TlsCertificate>,
) -> Result<LocalSendClient, String> {
    if target.protocol == Protocol::Https {
        let policy = if !target.fingerprint.trim().is_empty() {
            TlsTrustPolicy::PinnedFingerprint(target.fingerprint.clone())
        } else {
            TlsTrustPolicy::InsecureForTests
        };
        if let Some(ref c) = cert {
            LocalSendClient::with_trust_policy_and_client_certificate(local_dev, policy, c)
                .map_err(|e| e.to_string())
        } else {
            LocalSendClient::with_trust_policy(local_dev, policy).map_err(|e| e.to_string())
        }
    } else {
        Ok(LocalSendClient::new(local_dev))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aura_share_service_localsend_https_loopback_roundtrip() {
        let tmp_root = std::env::temp_dir().join(format!("aura_ls_test_{}", std::process::id()));
        let recv_dir = tmp_root.join("recv");
        let send_dir = tmp_root.join("send");
        let tls_srv_dir = tmp_root.join("tls_srv");
        let _ = std::fs::remove_dir_all(&tmp_root);
        std::fs::create_dir_all(&recv_dir).unwrap();
        std::fs::create_dir_all(&send_dir).unwrap();
        std::fs::create_dir_all(&tls_srv_dir).unwrap();

        let payload: Vec<u8> = b"AuraOS QuickShare + LocalSend v2.1 HTTPS verification payload!".to_vec();
        let src_file = send_dir.join("nota_aura.txt");
        std::fs::write(&src_file, &payload).unwrap();

        let mut svc = AuraShareService::spawn(ShareServiceConfig {
            enabled: true,
            quickshare_enabled: true,
            alias: "AuraHostTest".into(),
            save_dir: recv_dir.clone(),
            auto_accept: true,
            pin: String::new(),
            preferred_ls_port: 0,
            preferred_qs_port: 0,
            tls_dir: tls_srv_dir,
            enable_network_discovery: false,
        });

        // Wait briefly for loopback servers to bind
        let mut snap = svc.snapshot();
        for _ in 0..40 {
            let _ = svc.poll_events();
            snap = svc.snapshot();
            if snap.ls_port > 0 && snap.qs_port > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(snap.ls_port > 0, "LocalSend server did not start: {:?}", snap.status_line);
        assert!(snap.qs_port > 0, "QuickShare server did not start");

        // Send via LocalSendClient over loopback TLS (self-signed Cert + PinnedFingerprint!)
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let sender_cert = localsend_rs::crypto::generate_tls_certificate().unwrap();
            let sender_dev = DeviceInfo::new("AndroidMock".into(), 53318, Protocol::Https);
            let client = LocalSendClient::with_trust_policy_and_client_certificate(
                sender_dev,
                TlsTrustPolicy::InsecureForTests,
                &sender_cert,
            )
            .unwrap();
            let target = DeviceInfo {
                alias: "AuraHostTest".into(),
                version: localsend_rs::PROTOCOL_VERSION.into(),
                device_model: None,
                device_type: Some(DeviceType::Desktop),
                fingerprint: String::new(),
                port: snap.ls_port,
                protocol: Protocol::Https,
                download: false,
                ip: Some("127.0.0.1".into()),
            };
            let meta = build_file_metadata(&src_file).await.unwrap();
            let fid = meta.id.clone();
            let mut map = HashMap::new();
            map.insert(fid.clone(), meta);
            let prep = client.prepare_upload(&target, map, None).await.unwrap();
            let tok = prep.files.get(&fid).unwrap();
            client
                .upload_file(&target, &prep.session_id, &fid, tok, &src_file, None)
                .await
                .unwrap();
        });

        // Drain UI events and confirm FileSaved!
        let mut saved_path = None;
        for _ in 0..30 {
            for ev in svc.poll_events() {
                if let ShareUiEvent::FileSaved { path, size, protocol, .. } = ev {
                    assert_eq!(protocol, ShareProtocol::LocalSend);
                    assert_eq!(size as usize, payload.len());
                    saved_path = Some(path);
                }
            }
            if saved_path.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let path = saved_path.expect("expected ShareUiEvent::FileSaved");
        assert_eq!(std::fs::read(path).unwrap(), payload);

        svc.shutdown();
        let _ = std::fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn aura_share_localsend_text_loopback_roundtrip() {
        let tmp_root = std::env::temp_dir().join(format!("aura_ls_txt_test_{}", std::process::id()));
        let recv_dir = tmp_root.join("recv");
        let tls_srv_dir = tmp_root.join("tls_srv");
        let _ = std::fs::remove_dir_all(&tmp_root);
        std::fs::create_dir_all(&recv_dir).unwrap();
        std::fs::create_dir_all(&tls_srv_dir).unwrap();

        let mut svc = AuraShareService::spawn(ShareServiceConfig {
            enabled: true,
            quickshare_enabled: false,
            alias: "AuraTextHost".into(),
            save_dir: recv_dir,
            auto_accept: true,
            pin: String::new(),
            preferred_ls_port: 0,
            preferred_qs_port: 0,
            tls_dir: tls_srv_dir,
            enable_network_discovery: false,
        });

        let mut ls_port = 0u16;
        for _ in 0..40 {
            let _ = svc.poll_events();
            ls_port = svc.snapshot().ls_port;
            if ls_port > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(ls_port > 0);

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let test_url = "https://github.com/dandifeto1111-prog/AuraOS".to_string();
        rt.block_on(async {
            let peer = SharePeer {
                id: "ls:loop".into(),
                alias: "AuraTextHost".into(),
                device_model: "PC".into(),
                ip: "127.0.0.1".into(),
                port: ls_port,
                protocol: ShareProtocol::LocalSend,
                fingerprint: String::new(),
                is_https: true,
                last_seen_ms: now_unix_ms(),
                ls_device: Some(DeviceInfo {
                    alias: "AuraTextHost".into(),
                    version: localsend_rs::PROTOCOL_VERSION.into(),
                    device_model: None,
                    device_type: Some(DeviceType::Desktop),
                    fingerprint: String::new(),
                    port: ls_port,
                    protocol: Protocol::Https,
                    download: false,
                    ip: Some("127.0.0.1".into()),
                }),
                qs_fullname: None,
            };
            let sender_cert = localsend_rs::crypto::generate_tls_certificate().unwrap();
            let sender_dev = DeviceInfo::new("SenderPC".into(), 53319, Protocol::Https);
            let (itx, mut irx) = async_mpsc::unbounded_channel();
            send_text_to_peer_task(peer, test_url.clone(), Some(sender_dev), Some(sender_cert), "SenderPC".into(), itx).await;
            let done = irx.recv().await.unwrap();
            match done {
                InternalMsg::SendDone { ok, message, .. } => assert!(ok, "LocalSend text send failed: {message}"),
                _ => panic!("expected SendDone"),
            }
        });

        let mut received = None;
        for _ in 0..30 {
            for ev in svc.poll_events() {
                if let ShareUiEvent::TextReceived { text, protocol, .. } = ev {
                    assert_eq!(protocol, ShareProtocol::LocalSend);
                    received = Some(text);
                }
            }
            if received.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(received.as_deref(), Some(test_url.as_str()));

        svc.shutdown();
        let _ = std::fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn aura_share_ipc_queue_and_folder_zip_and_url_helpers() {
        let tmp_root = std::env::temp_dir().join(format!("aura_share_helpers_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_root);
        let folder = tmp_root.join("MiCarpetaPrueba");
        std::fs::create_dir_all(&folder).unwrap();
        let f1 = folder.join("hola.txt");
        std::fs::write(&f1, b"contenido").unwrap();

        let (resolved, cleanup) = prepare_send_paths(&[folder.clone()]).unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(cleanup.len(), 1);
        assert!(resolved[0].exists());
        assert_eq!(resolved[0].extension().and_then(|e| e.to_str()), Some("zip"));
        drop(TempCleanupGuard(cleanup));
        assert!(!resolved[0].exists());

        let url_file = tmp_root.join("repo.url");
        std::fs::write(&url_file, "[InternetShortcut]\r\nURL=https://auraos.app/docs\r\n").unwrap();
        assert_eq!(
            extract_url_from_internet_shortcut(&url_file).as_deref(),
            Some("https://auraos.app/docs")
        );

        let qpath = tmp_root.join("ipc").join("share_queue.jsonl");
        enqueue_share_request_to(&qpath, &[f1.clone()], None, "AuraFiles", false).unwrap();
        enqueue_share_request_to(&qpath, &[], Some("https://github.com"), "AuraClip", false).unwrap();
        let drained = poll_share_queue_from(&qpath);
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0].source_app, "AuraFiles");
        assert_eq!(drained[1].text.as_deref(), Some("https://github.com"));
        assert!(poll_share_queue_from(&qpath).is_empty());

        let _ = std::fs::remove_dir_all(&tmp_root);
    }
}
