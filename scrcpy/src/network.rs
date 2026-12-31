//! Desktop orchestration. Saved routes contain references, never proxy credentials.
mod route;
mod ui;
use crate::{
    adb::Device,
    gateway::Gateway,
    proxy_library::{Library, Proxy},
    state,
};
use eframe::egui;
use route::{Action, Session};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Default, Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
enum Mode {
    #[default]
    Agent,
    System,
    Usb,
    Direct,
}
impl Mode {
    fn title(self) -> &'static str {
        match self {
            Self::Agent => "Agent VPN",
            Self::System => "System HTTP",
            Self::Usb => "USB gateway",
            Self::Direct => "Direct / restore",
        }
    }
}
#[derive(Clone, Serialize, Deserialize, Default, Debug, PartialEq)]
#[serde(default)]
struct Profile {
    mode: Mode,
    proxy: String,
    backup: String,
    reconnect: bool,
    verify: bool,
    dns: String,
    doh: bool,
    apps: String,
    exclude: bool,
    limit: u64,
}
impl Profile {
    fn validate(&self, p: Option<&Proxy>) -> Result<(), String> {
        if self.mode == Mode::Direct {
            return Ok(());
        }
        if let Some(p) = p {
            if p.expired() {
                return Err("Proxy expired".into());
            }
            if self.mode == Mode::System
                && (p.kind != "http"
                    || !p.username.is_empty()
                    || !p.password.is_empty()
                    || p.host.contains(':'))
            {
                return Err(
                    "System mode requires HTTP without credentials and an IPv4 host or domain"
                        .into(),
                );
            }
            if self.mode == Mode::Agent && p.kind == "https" {
                return Err("Use the USB gateway for TLS to an HTTPS proxy".into());
            }
        } else if self.mode != Mode::Usb || !self.proxy.is_empty() {
            return Err("Select an existing proxy".into());
        }
        if self.mode != Mode::System
            && !self.doh
            && !self.dns.is_empty()
            && self.dns.parse::<std::net::IpAddr>().is_err()
        {
            return Err("DNS must be a literal IP address".into());
        }
        Ok(())
    }
}
fn identity(d: &Device) -> String {
    if d.identity.is_empty() {
        d.serial.clone()
    } else {
        d.identity.clone()
    }
}
fn lookup<'a>(list: &'a [Proxy], id: &str) -> Option<&'a Proxy> {
    list.iter().find(|p| p.id == id)
}
type Assignments = HashMap<String, Profile>;
#[derive(Default)]
struct Work {
    serial: String,
    session: Session,
    message: String,
    error: bool,
    recover: bool,
    last: Option<Instant>,
    history: VecDeque<u64>,
    prev: u64,
}
struct Completion {
    key: String,
    work: Work,
    action: Action,
}
#[derive(Default)]
pub struct Network {
    library: Library,
    saved: Assignments,
    draft: Profile,
    page: usize,
    method: usize,
    group: String,
    device_group: String,
    healthy: bool,
    preset: String,
    presets: Assignments,
    sessions: HashMap<String, Work>,
    pending: VecDeque<(String, String, Action)>,
    running: HashMap<String, mpsc::Receiver<Completion>>,
    logs: VecDeque<String>,
    notice: String,
    loaded: bool,
    load_error: bool,
    offline: HashSet<String>,
}
#[derive(Default, Serialize, Deserialize)]
struct Config {
    routes: Assignments,
    presets: Assignments,
}
fn path() -> std::path::PathBuf {
    state::root().join("network.json")
}
impl Network {
    pub fn focus_selection(&mut self) {
        self.page = 0;
        self.device_group.clear();
    }
    fn load(&mut self) {
        self.loaded = true;
        let result = fs::read(path()).and_then(|b| Ok(serde_json::from_slice::<Config>(&b)?));
        match result {
            Ok(c) => {
                self.saved = c.routes;
                self.presets = c.presets;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => {
                self.load_error = true;
                self.notice = format!("Cannot load network.json: {e}. File preserved.")
            }
        }
    }
    fn save(&self, routes: &Assignments, presets: &Assignments) -> Result<(), String> {
        if self.load_error {
            return Err("Fix network.json and restart before saving".into());
        }
        let tmp = path().with_extension(format!("{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec_pretty(&Config {
            routes: routes.clone(),
            presets: presets.clone(),
        })
        .map_err(|e| e.to_string())?;
        fs::create_dir_all(state::root())
            .and_then(|_| fs::write(&tmp, bytes))
            .and_then(|_| fs::rename(tmp, path()))
            .map_err(|e| e.to_string())
    }
    fn busy(&self, key: &str) -> bool {
        self.running.contains_key(key) || self.pending.iter().any(|(k, _, _)| k == key)
    }
    fn queue(&mut self, d: &Device, action: Action) {
        let key = identity(d);
        if !self.busy(&key) {
            self.pending.push_back((key, d.serial.clone(), action));
        }
    }
    pub fn badge(&self, d: &Device) -> Option<String> {
        let k = identity(d);
        if self.busy(&k) {
            return Some("Network · working".into());
        }
        if let Some(w) = self.sessions.get(&k) {
            return Some(w.message.chars().take(52).collect());
        }
        self.saved
            .get(&k)
            .map(|p| format!("{} · saved", p.mode.title()))
    }
    fn log(&mut self, msg: String) {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            % 86400;
        self.logs.push_front(format!(
            "{:02}:{:02}:{:02} UTC   {msg}",
            t / 3600,
            t / 60 % 60,
            t % 60
        ));
        self.logs.truncate(300);
    }
    pub fn tick(&mut self, ctx: &egui::Context, devices: &[Device]) {
        if !self.loaded {
            self.load()
        }
        self.library.tick(ctx);
        let mut done = Vec::new();
        self.running.retain(|k, rx| match rx.try_recv() {
            Ok(c) => {
                done.push(c);
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            Err(_) => {
                self.notice = format!("Network worker stopped for {k}");
                false
            }
        });
        for c in done {
            if c.action != Action::Poll || c.work.error {
                self.log(format!(
                    "{} · {:?} · {}",
                    c.work.serial, c.action, c.work.message
                ))
            }
            self.sessions.insert(c.key, c.work);
        }
        let online: HashMap<_, _> = devices
            .iter()
            .filter(|d| d.state == "device")
            .map(|d| (identity(d), d))
            .collect();
        for (k, w) in &mut self.sessions {
            if !online.contains_key(k) {
                self.offline.insert(k.clone());
                w.message = "Disconnected".into();
                if let Some(g) = w.session.gateway.take() {
                    std::thread::spawn(move || drop(g));
                }
            }
        }
        for (k, d) in &online {
            if self.busy(k) {
                continue;
            }
            let Some(w) = self.sessions.get(k) else {
                continue;
            };
            let reconnected = self.offline.remove(k);
            let Some(profile) = w.session.active.as_ref() else {
                continue;
            };
            if profile.reconnect && (reconnected || w.recover) {
                if reconnected
                    || w.last
                        .is_some_and(|t| t.elapsed() >= Duration::from_secs(30))
                {
                    self.queue(
                        d,
                        if reconnected {
                            Action::Resume
                        } else {
                            Action::Recover
                        },
                    );
                }
            } else if reconnected
                || w.last
                    .is_some_and(|t| t.elapsed() >= Duration::from_secs(12))
            {
                self.queue(d, Action::Poll);
            }
        }
        while self.running.len() < 4 {
            let Some((key, serial, action)) = self.pending.pop_front() else {
                break;
            };
            if !devices
                .iter()
                .any(|d| d.state == "device" && d.serial == serial && identity(d) == key)
            {
                self.log(format!("{serial} disconnected before {action:?}"));
                continue;
            }
            let mut work = self.sessions.remove(&key).unwrap_or_default();
            work.serial = serial.clone();
            let profile = if matches!(action, Action::Recover | Action::Resume | Action::Poll) {
                work.session.active.clone()
            } else {
                self.saved.get(&key).cloned()
            }
            .unwrap_or_default();
            let primary = lookup(&self.library.proxies, &profile.proxy).cloned();
            let backup = lookup(&self.library.proxies, &profile.backup).cloned();
            let (tx, rx) = mpsc::channel();
            self.running.insert(key.clone(), rx);
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let result = work
                    .session
                    .run(&key, &serial, action, &profile, primary, backup);
                if result
                    .as_ref()
                    .is_err_and(|e| crate::agent_client::unavailable(e))
                    && matches!(
                        action,
                        Action::Poll | Action::Recover | Action::Resume | Action::Stop
                    )
                {
                    work.session.active = None;
                    work.session.gateway = None;
                }
                work.error = result.is_err();
                // A failed exit-IP service or a read-only inspection must not switch proxies.
                work.recover = work.error && matches!(action, Action::Poll | Action::Recover);
                work.message = result.unwrap_or_else(|e| format!("Error: {e}"));
                work.last = Some(Instant::now());
                let total = work.session.total();
                if work.prev > 0 {
                    work.history.push_front(total.saturating_sub(work.prev));
                    work.history.truncate(36);
                }
                work.prev = total;
                let _ = tx.send(Completion { key, work, action });
                ctx.request_repaint();
            });
        }
        if !self.running.is_empty() || self.sessions.values().any(|w| w.session.active.is_some()) {
            ctx.request_repaint_after(Duration::from_secs(1))
        }
    }
}
