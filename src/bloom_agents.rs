//! Native Rust port of Bloom's Live Agent Activities bridge (`src-tauri/src/agent_alerts.rs` + `agentAlerts.ts`).
//! Accepts local data-only POST JSON notifications from Claude Code, Codex, OpenCode, or AuraAgent
//! over a loopback HTTP socket and writes `bridge.json` into `%LOCALAPPDATA%\AuraShell\agents\`.

use crate::models::{app_data_dir, now_unix_ms};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

const MAX_HEADERS: usize = 4096;
const MAX_BODY: usize = 4096;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct AgentAlert {
    pub agent: String,
    pub session: String,
    pub project: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(default, skip_serializing)]
    pub at: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct QueuedAgentAlert {
    pub alert: AgentAlert,
    pub received_ms: u64,
    pub started_ms: u64,
    pub shown: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AgentAlertState {
    pub entries: Vec<QueuedAgentAlert>,
    pub active: Option<QueuedAgentAlert>,
}

impl AgentAlert {
    pub fn agent_display_name(&self) -> &str {
        match self.agent.to_ascii_lowercase().as_str() {
            "claude" => "Claude Code",
            "codex" => "Codex",
            "opencode" => "OpenCode",
            "antigravity" => "Antigravity",
            "aura" => "AuraAgent",
            _ => self.agent.as_str(),
        }
    }

    pub fn status_label_es(&self) -> &str {
        match self.kind.as_str() {
            "working" => match self.activity.as_deref().unwrap_or("working") {
                "reading" => "Leyendo",
                "editing" => "Editando",
                "running" => "Ejecutando",
                "thinking" => "Pensando",
                _ => "Trabajando",
            },
            "ready" => "Respuesta lista",
            "attention" => "Requiere atención",
            "error" => "Error de sesión",
            "resolved" => "Reanudado",
            "stopped" => "Detenido",
            _ => "Activo",
        }
    }
}

impl AgentAlertState {
    fn same_session(a: &AgentAlert, b: &AgentAlert) -> bool {
        a.agent.eq_ignore_ascii_case(&b.agent) && a.session == b.session
    }

    fn is_fresh(entry: &QueuedAgentAlert, now: u64) -> bool {
        let ttl = if entry.alert.kind == "working" {
            86_400_000
        } else {
            600_000
        };
        now.saturating_sub(entry.received_ms) < ttl
    }

    pub fn receive(&mut self, alert: AgentAlert, now: u64) {
        if let Some(prev) = self.entries.iter().find(|e| Self::same_session(&e.alert, &alert)) {
            if prev.alert.kind == alert.kind
                && prev.alert.activity == alert.activity
                && now.saturating_sub(prev.received_ms) < 2000
            {
                return;
            }
        }
        let previous = self
            .entries
            .iter()
            .find(|e| Self::same_session(&e.alert, &alert))
            .cloned();
        self.entries
            .retain(|e| !Self::same_session(&e.alert, &alert) && Self::is_fresh(e, now));

        let continuing = previous
            .as_ref()
            .map(|p| p.alert.kind == "working" || p.alert.kind == "attention")
            .unwrap_or(false);
        let started_ms = if continuing {
            previous.map(|p| p.started_ms).unwrap_or(now)
        } else {
            now
        };
        let next = QueuedAgentAlert {
            alert: alert.clone(),
            received_ms: now,
            started_ms,
            shown: false,
        };
        let removed = alert.kind == "resolved" || alert.kind == "stopped";
        if !removed {
            self.entries.push(next.clone());
        }
        if self.entries.len() > 12 {
            let drop_n = self.entries.len() - 12;
            self.entries.drain(0..drop_n);
        }

        if let Some(ref act) = self.active {
            if Self::same_session(&act.alert, &alert) {
                self.active = if removed { None } else { Some(next) };
            } else if act.alert.kind == "working" && !removed && alert.kind != "working" {
                self.active = Some(next);
            }
        }
        self.present(now);
    }

    pub fn present(&mut self, now: u64) {
        self.entries.retain(|e| Self::is_fresh(e, now));
        if let Some(ref act) = self.active {
            if self.entries.iter().any(|e| Self::same_session(&e.alert, &act.alert)) {
                return;
            }
            self.active = None;
        }
        let chosen = self
            .entries
            .iter()
            .find(|e| !e.shown && e.alert.kind == "attention")
            .or_else(|| self.entries.iter().find(|e| !e.shown && e.alert.kind != "working"))
            .or_else(|| self.entries.iter().find(|e| e.alert.kind == "working"))
            .cloned();
        self.active = chosen;
    }

    pub fn prune(&mut self, now: u64) -> bool {
        let before_len = self.entries.len();
        let had_active = self.active.is_some();
        self.entries.retain(|e| Self::is_fresh(e, now));
        if let Some(ref act) = self.active {
            if !self.entries.iter().any(|e| Self::same_session(&e.alert, &act.alert)) {
                self.active = None;
            }
        }
        if self.active.is_none() && !self.entries.is_empty() {
            self.present(now);
        }
        before_len != self.entries.len() || had_active != self.active.is_some()
    }

    pub fn dismiss(&mut self, agent: &str, session: &str) {
        self.entries
            .retain(|e| !(e.alert.agent.eq_ignore_ascii_case(agent) && e.alert.session == session));
        if let Some(ref act) = self.active {
            if act.alert.agent.eq_ignore_ascii_case(agent) && act.alert.session == session {
                self.active = None;
            }
        }
        self.present(now_unix_ms());
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.active = None;
    }

    pub fn elapsed_str(entry: &QueuedAgentAlert, now: u64) -> String {
        let secs = now.saturating_sub(entry.started_ms) / 1000;
        format!("{}:{:02}", secs / 60, secs % 60)
    }

    pub fn push_demo_alert(&mut self) {
        let now = now_unix_ms();
        let kind = match self.entries.len() % 3 {
            0 => ("working", Some("editing")),
            1 => ("attention", None),
            _ => ("ready", None),
        };
        self.receive(
            AgentAlert {
                agent: "claude".into(),
                session: "aura-demo".into(),
                project: "AuraOS".into(),
                kind: kind.0.into(),
                activity: kind.1.map(|s| s.to_string()),
                at: Some(now),
            },
            now,
        );
    }
}

pub fn spawn_agent_bridge() -> Receiver<AgentAlert> {
    let (tx, rx) = mpsc::channel::<AgentAlert>();
    std::thread::spawn(move || {
        let Ok(listener) = TcpListener::bind("127.0.0.1:0") else {
            return;
        };
        let Ok(addr) = listener.local_addr() else {
            return;
        };
        let token = format!("aura_{:016x}", now_unix_ms() ^ ((std::process::id() as u64) << 24));
        write_bridge_files(addr.port(), &token);

        let mut order_map: HashMap<String, u64> = HashMap::new();
        for stream in listener.incoming().flatten() {
            handle_client(stream, &token, &mut order_map, &tx);
        }
    });
    rx
}

fn write_bridge_files(port: u16, token: &str) {
    let payload = json!({
        "port": port,
        "token": token,
        "host": "127.0.0.1",
        "source": "AuraOS"
    })
    .to_string();

    let aura_agents = app_data_dir().join("agents");
    let _ = std::fs::create_dir_all(&aura_agents);
    let _ = std::fs::write(aura_agents.join("bridge.json"), &payload);

    // Optional compatibility bridge for users who already configured Bloom agent hooks,
    // written only if %APPDATA%\bloom exists and standalone Bloom isn't running.
    if let Ok(appdata) = std::env::var("APPDATA") {
        let bloom_dir = std::path::PathBuf::from(appdata).join("bloom");
        if bloom_dir.exists() && !is_bloom_process_running() {
            let agents_dir = bloom_dir.join("agents");
            let _ = std::fs::create_dir_all(&agents_dir);
            let _ = std::fs::write(agents_dir.join("bridge.json"), &payload);
        }
    }
}

fn is_bloom_process_running() -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut pe = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = false;
        if Process32FirstW(snap, &mut pe).is_ok() {
            loop {
                let len = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(pe.szExeFile.len());
                let name = String::from_utf16_lossy(&pe.szExeFile[..len]);
                if name.eq_ignore_ascii_case("bloom.exe") {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut pe).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

fn handle_client(
    mut stream: TcpStream,
    token: &str,
    order_map: &mut HashMap<String, u64>,
    tx: &Sender<AgentAlert>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(600)));
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let mut header_end = None;

    while buf.len() < MAX_HEADERS + MAX_BODY {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                    }
                }
                if let Some(hend) = header_end {
                    let hdr_str = String::from_utf8_lossy(&buf[..hend]);
                    let cl = hdr_str
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0)
                        .min(MAX_BODY);
                    if buf.len() >= hend + cl {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }

    let Some(hend) = header_end else {
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
        return;
    };
    let hdr_str = String::from_utf8_lossy(&buf[..hend]);
    let auth_ok = hdr_str
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("authorization") {
                Some(v.trim().strip_prefix("Bearer ").unwrap_or(v.trim()).to_string())
            } else {
                None
            }
        })
        .map(|t| t == token)
        .unwrap_or(true);

    if !auth_ok {
        let _ = stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n");
        return;
    }

    let body = &buf[hend..buf.len().min(hend + MAX_BODY)];
    if let Ok(alert) = serde_json::from_slice::<AgentAlert>(body) {
        if let Some(at) = alert.at {
            let skey = format!("{}:{}", alert.agent, alert.session);
            if order_map.get(&skey).is_some_and(|last| at < *last) {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
                return;
            }
            if order_map.len() >= 512 && !order_map.contains_key(&skey) {
                order_map.clear();
            }
            order_map.insert(skey, at);
        }
        let _ = tx.send(alert);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
    } else {
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
    }
}
