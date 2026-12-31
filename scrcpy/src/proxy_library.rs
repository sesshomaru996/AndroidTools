use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::io::Read;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use serde::{Deserialize, Serialize};

mod interchange;
mod storage;
mod ui;

const KINDS: [&str; 3] = ["http", "https", "socks5"];
const IP_CHECK: &str = "https://api64.ipify.org";
const CHECK_INTERVAL: Duration = Duration::from_secs(15 * 60);

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct StoredLibrary {
    proxies: Vec<Proxy>,
    periodic_checks: bool,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Proxy {
    pub id: String,
    pub name: String,
    pub group: String,
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub expires: String,
    health: Health,
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Proxy")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("group", &self.group)
            .field("kind", &self.kind)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("health", &self.health)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
enum Health {
    #[default]
    Untested,
    Passed {
        ip: IpAddr,
        millis: u64,
    },
    Failed(String),
}

impl Proxy {
    pub fn healthy(&self) -> bool {
        matches!(self.health, Health::Passed { .. }) && !self.expired()
    }

    pub fn expired(&self) -> bool {
        self.days_until_expiry().is_some_and(|days| days < 0)
    }

    fn days_until_expiry(&self) -> Option<i64> {
        let expires = expiry_day(&self.expires).ok().flatten()?;
        let today = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            / 86_400;
        Some(expires - today as i64)
    }

    pub fn endpoint(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    fn same_connection(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.host == other.host
            && self.port == other.port
            && self.username == other.username
            && self.password == other.password
    }

    fn validate(&mut self) -> Result<(), &'static str> {
        self.kind = self.kind.trim().to_ascii_lowercase();
        if !KINDS.contains(&self.kind.as_str()) {
            return Err("Protocol must be HTTP, HTTPS, or SOCKS5.");
        }
        let host = self.host.trim();
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        self.host = match host.parse::<IpAddr>() {
            Ok(ip) => ip.to_string(),
            Err(_) => match url::Host::parse(host) {
                Ok(url::Host::Domain(domain))
                    if !domain.is_empty()
                        && domain.bytes().all(|b| {
                            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')
                        }) =>
                {
                    domain.trim_end_matches('.').to_ascii_lowercase()
                }
                _ => return Err("Enter a valid proxy host."),
            },
        };
        if self.host.is_empty() || self.port == 0 {
            return Err("Enter a valid proxy host and a port from 1 to 65535.");
        }
        if self
            .username
            .chars()
            .chain(self.password.chars())
            .any(char::is_control)
            || self.username.is_empty() && !self.password.is_empty()
        {
            return Err(
                "Credentials cannot contain control characters; passwords require a username.",
            );
        }
        if self.kind == "socks5"
            && !self.username.is_empty()
            && (self.username.len() > 255 || self.password.is_empty() || self.password.len() > 255)
        {
            return Err("SOCKS5 requires a username and password of 1 to 255 bytes each.");
        }
        if self.kind != "socks5" && self.username.contains(':') {
            return Err("HTTP Basic usernames cannot contain colons.");
        }
        self.expires = self.expires.trim().to_owned();
        expiry_day(&self.expires)?;
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() {
            self.name = self.endpoint();
        }
        self.group = self.group.trim().to_owned();
        Ok(())
    }
}

fn expiry_day(date: &str) -> Result<Option<i64>, &'static str> {
    if date.is_empty() {
        return Ok(None);
    }
    let error = "Expiration must be a valid YYYY-MM-DD date.";
    if date.len() != 10
        || date.bytes().enumerate().any(|(index, b)| {
            if index == 4 || index == 7 {
                b != b'-'
            } else {
                !b.is_ascii_digit()
            }
        })
    {
        return Err(error);
    }
    let year: i64 = date[..4].parse().map_err(|_| error)?;
    let month: usize = date[5..7].parse().map_err(|_| error)?;
    let day: i64 = date[8..].parse().map_err(|_| error)?;
    let leap = |y| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let months = [
        31,
        if leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if year == 0 || !(1..=12).contains(&month) || !(1..=months[month - 1]).contains(&day) {
        return Err(error);
    }
    let previous = year - 1;
    let elapsed = 365 * previous + previous / 4 - previous / 100 + previous / 400;
    let day_of_year = months[..month - 1].iter().sum::<i64>() + day - 1;
    Ok(Some(elapsed + day_of_year - 719_162))
}

fn probe(proxy: &Proxy) -> Result<(IpAddr, u64), &'static str> {
    use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
    let scheme = if proxy.kind == "socks5" {
        "socks5h"
    } else {
        &proxy.kind
    };
    let endpoint = proxy.endpoint();
    let address = if proxy.username.is_empty() {
        format!("{scheme}://{endpoint}")
    } else {
        let user = utf8_percent_encode(&proxy.username, NON_ALPHANUMERIC);
        let pass = utf8_percent_encode(&proxy.password, NON_ALPHANUMERIC);
        format!("{scheme}://{user}:{pass}@{endpoint}")
    };
    let upstream = reqwest::Proxy::all(address).map_err(|_| "Invalid proxy settings.")?;
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .proxy(upstream)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(6))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| "Could not initialize the HTTPS client.")?;
    let started = Instant::now();
    let response = client.get(IP_CHECK).send().map_err(|err| {
        if err.is_timeout() {
            "Proxy request timed out."
        } else {
            "Proxy connection, authentication, or TLS failed."
        }
    })?;
    if !response.status().is_success() {
        return Err("The public IP service returned an error.");
    }
    let mut body = String::new();
    response
        .take(128)
        .read_to_string(&mut body)
        .map_err(|_| "Could not read the public IP response.")?;
    let ip = body
        .trim()
        .parse()
        .map_err(|_| "The service did not return a valid IP address.")?;
    Ok((ip, started.elapsed().as_millis() as u64))
}

#[derive(Default)]
struct Draft {
    proxy: Proxy,
    port: String,
    show_password: bool,
}

impl From<Proxy> for Draft {
    fn from(proxy: Proxy) -> Self {
        let port = if proxy.port == 0 {
            String::new()
        } else {
            proxy.port.to_string()
        };
        Self {
            proxy,
            port,
            show_password: false,
        }
    }
}

pub struct Library {
    pub proxies: Vec<Proxy>,
    file: PathBuf,
    load_failed: bool,
    notice: String,
    draft: Option<Draft>,
    remove: Option<String>,
    import: Option<String>,
    import_group: String,
    filter: Option<String>,
    periodic_checks: bool,
    next_check: Option<Instant>,
    pending: HashSet<String>,
    results: Option<mpsc::Receiver<(Proxy, Health)>>,
}

impl Default for Library {
    fn default() -> Self {
        let file = crate::state::root().join("proxy-library.dpapi");
        let loaded = storage::load(&file);
        let load_failed = loaded.is_err();
        let notice = loaded
            .as_ref()
            .err()
            .map(|e| format!("Could not open the proxy library: {e}"))
            .unwrap_or_default();
        let data = loaded.unwrap_or_default();
        Self {
            proxies: data.proxies,
            file,
            load_failed,
            notice,
            draft: None,
            remove: None,
            import: None,
            import_group: String::new(),
            filter: None,
            periodic_checks: data.periodic_checks,
            next_check: data
                .periodic_checks
                .then(|| Instant::now() + CHECK_INTERVAL),
            pending: HashSet::new(),
            results: None,
        }
    }
}

impl Library {
    fn commit(&mut self, proxies: Vec<Proxy>) -> Result<(), String> {
        self.persist(&proxies, self.periodic_checks)?;
        self.proxies = proxies;
        Ok(())
    }

    fn persist(&self, proxies: &[Proxy], periodic_checks: bool) -> Result<(), String> {
        if self.load_failed {
            return Err(
                "The existing proxy library could not be read and will not be overwritten.".into(),
            );
        }
        storage::save(&self.file, proxies, periodic_checks)
            .map_err(|err| format!("Could not save proxy library: {err}"))
    }

    fn save_draft(&mut self) -> Result<(), String> {
        let draft = self.draft.as_ref().ok_or("No proxy to save.")?;
        let mut proxy = draft.proxy.clone();
        proxy.port = draft
            .port
            .trim()
            .parse()
            .map_err(|_| "Port must be a number from 1 to 65535.")?;
        proxy.validate()?;
        if self
            .proxies
            .iter()
            .any(|p| p.id != proxy.id && p.same_connection(&proxy))
        {
            return Err(
                "A proxy with this endpoint, protocol and credentials already exists.".into(),
            );
        }
        let mut proxies = self.proxies.clone();
        if let Some(existing) = proxies.iter_mut().find(|p| p.id == proxy.id) {
            proxy.health = if existing.same_connection(&proxy) {
                existing.health.clone()
            } else {
                Health::Untested
            };
            *existing = proxy;
        } else {
            proxy.id = storage::new_id()?;
            proxies.push(proxy);
        }
        self.commit(proxies)?;
        self.draft = None;
        Ok(())
    }

    fn import_rows(&mut self, input: &str, csv: bool) -> Result<String, String> {
        let rows = interchange::read(input, csv);
        let mut next = self.proxies.clone();
        let mut duplicate = 0;
        let mut invalid = 0;
        let mut first_error = None;
        for (line, row) in rows {
            let mut proxy = match row {
                Ok(proxy) => proxy,
                Err(err) => {
                    invalid += 1;
                    first_error.get_or_insert((line, err));
                    continue;
                }
            };
            if next.iter().any(|p| p.same_connection(&proxy)) {
                duplicate += 1;
                continue;
            }
            if proxy.group.is_empty() {
                proxy.group = self.import_group.trim().to_owned();
            }
            proxy.id = storage::new_id()?;
            next.push(proxy);
        }
        let added = next.len() - self.proxies.len();
        if added > 0 {
            self.commit(next)?;
        }
        let mut result =
            format!("Imported {added}; skipped {duplicate} duplicates and {invalid} invalid rows.");
        if let Some((line, err)) = first_error {
            result.push_str(&format!(" First error, line {line}: {err}"));
        }
        Ok(result)
    }

    fn import_file(&mut self, path: &Path) -> Result<String, String> {
        let bytes =
            std::fs::read(path).map_err(|err| format!("Could not read import file: {err}"))?;
        let input = std::str::from_utf8(&bytes).map_err(|_| "Import file must be UTF-8.")?;
        let csv = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("csv"));
        self.import_rows(input, csv)
    }

    fn start_checks(&mut self, ids: Vec<String>, ctx: &egui::Context) {
        if self.results.is_some() {
            return;
        }
        let work: VecDeque<_> = self
            .proxies
            .iter()
            .filter(|p| ids.contains(&p.id) && !p.expired())
            .cloned()
            .collect();
        if work.is_empty() {
            return;
        }
        self.pending = work.iter().map(|p| p.id.clone()).collect();
        let threads = work.len().min(4);
        let work = Arc::new(Mutex::new(work));
        let (send, receive) = mpsc::channel();
        for _ in 0..threads {
            let (queue, send, ctx) = (Arc::clone(&work), send.clone(), ctx.clone());
            std::thread::spawn(move || loop {
                let Some(proxy) = queue.lock().unwrap().pop_front() else {
                    break;
                };
                let health = match probe(&proxy) {
                    Ok((ip, millis)) => Health::Passed { ip, millis },
                    Err(error) => Health::Failed(error.into()),
                };
                if send.send((proxy, health)).is_err() {
                    break;
                }
                ctx.request_repaint();
            });
        }
        self.results = Some(receive);
    }

    pub fn tick(&mut self, ctx: &egui::Context) {
        if let Some(due) = self.next_check {
            let now = Instant::now();
            if now >= due && self.results.is_none() {
                let ids = self.proxies.iter().map(|proxy| proxy.id.clone()).collect();
                self.start_checks(ids, ctx);
                self.next_check = Some(now + CHECK_INTERVAL);
            }
            let remaining = self
                .next_check
                .unwrap_or(due)
                .saturating_duration_since(now);
            ctx.request_repaint_after(remaining.max(Duration::from_millis(250)));
        }
        let Some(results) = self.results.as_ref() else {
            return;
        };
        let mut changed = false;
        loop {
            match results.try_recv() {
                Ok((tested, health)) => {
                    self.pending.remove(&tested.id);
                    if let Some(proxy) = self
                        .proxies
                        .iter_mut()
                        .find(|p| p.id == tested.id && p.same_connection(&tested))
                    {
                        proxy.health = health;
                        changed = true;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if !self.pending.is_empty() {
                        self.pending.clear();
                        self.notice = "Some proxy checks did not finish.".into();
                    }
                    break;
                }
            }
        }
        if self.pending.is_empty() {
            self.results = None;
        } else {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        if changed {
            if let Err(error) = self.persist(&self.proxies, self.periodic_checks) {
                self.notice = error;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn expiration_checks_utc_calendar_and_century_leap_days() {
        assert_eq!(expiry_day("1970-01-01"), Ok(Some(0)));
        assert_eq!(expiry_day("1969-12-31"), Ok(Some(-1)));
        assert!(expiry_day("2000-02-29").is_ok());
        assert!(expiry_day("1900-02-29").is_err());
        assert!(expiry_day("2026-04-31").is_err());
        assert!(expiry_day("2026-01-00").is_err());
    }

    #[test]
    fn health_probe_sends_connect_and_uses_supplied_basic_auth() {
        use base64::{engine::general_purpose::STANDARD, Engine};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let proxy = Proxy {
            kind: "http".into(),
            host: "127.0.0.1".into(),
            port,
            username: "example+user".into(),
            password: "p@ss%word".into(),
            ..Proxy::default()
        };
        let probe_thread = std::thread::spawn(move || probe(&proxy));
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(err)
                    if err.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(err) => panic!("expected a connection to the configured proxy: {err}"),
            }
        };
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = BufReader::new(&mut socket);
        let mut first = String::new();
        request.read_line(&mut first).unwrap();
        assert!(first.starts_with("CONNECT api64.ipify.org:443 "));
        let auth = format!("Basic {}", STANDARD.encode("example+user:p@ss%word"));
        let mut matched = false;
        loop {
            let mut header = String::new();
            if request.read_line(&mut header).unwrap() == 0 || header.trim().is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':') {
                matched |= name.eq_ignore_ascii_case("proxy-authorization") && value.trim() == auth;
            }
        }
        assert!(matched);
        socket
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        assert!(probe_thread.join().unwrap().is_err());
    }
}
