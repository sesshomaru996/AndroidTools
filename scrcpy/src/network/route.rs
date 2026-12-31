use super::*;
use crate::{agent_client, bridge};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Action {
    Start,
    Stop,
    Poll,
    CheckIp,
    Recover,
    Resume,
    Inspect,
}
#[derive(Default)]
pub(super) struct Session {
    pub active: Option<Profile>,
    pub gateway: Option<Gateway>,
    pub rx: u64,
    pub tx: u64,
    pub ip: String,
    pub using_backup: bool,
}
impl Session {
    pub fn total(&self) -> u64 {
        self.tx.saturating_add(self.rx)
    }
    fn info(&mut self, v: &Value) -> Result<String, String> {
        let s = &v["status"];
        let state = s["vpn_state"].as_str().ok_or("Missing Agent status")?;
        self.ip = s["public_ip"].as_str().unwrap_or_default().into();
        (self.tx, self.rx) = self
            .gateway
            .as_ref()
            .map(Gateway::bytes)
            .unwrap_or_else(|| {
                (
                    s["tx_bytes"].as_u64().unwrap_or_default(),
                    s["rx_bytes"].as_u64().unwrap_or_default(),
                )
            });
        if state != "running" && self.active.is_some()
            || s["vpn_error"].as_str().is_some_and(|e| !e.is_empty())
        {
            return Err(format!(
                "VPN {state} · {}",
                s["vpn_error"].as_str().unwrap_or("")
            ));
        }
        let label = self
            .active
            .as_ref()
            .map(|p| p.mode.title())
            .unwrap_or("Agent");
        Ok(format!(
            "{label} · {state}{} {}",
            if self.using_backup { " · backup" } else { "" },
            self.ip
        ))
    }
    pub fn run(
        &mut self,
        key: &str,
        id: &str,
        action: Action,
        p: &Profile,
        primary: Option<Proxy>,
        backup: Option<Proxy>,
    ) -> Result<String, String> {
        let file = state::dir(key).join("system-proxy.json");
        let marker = state::dir(key).join("agent-vpn.active");
        let current = self.active.as_ref().map(|p| p.mode);
        if action == Action::Inspect {
            return Ok(format!("System HTTP: {}", read_system(id)?));
        }
        if action == Action::CheckIp {
            if current == Some(Mode::System) {
                return Err(
                    "System proxy coverage is app-specific. Check in the target app.".into(),
                );
            }
            return self.info(&agent_client::request(id, json!({"command":"check_ip"}))?);
        }
        if action == Action::Poll {
            if current == Some(Mode::System) {
                let actual = read_system(id)?;
                if snapshot(&file)?.is_some_and(|s| s.applied == actual) {
                    return Ok(format!("System · {actual}"));
                }
                return Err("System proxy changed outside AndroidTools".into());
            }
            if current == Some(Mode::Usb) && self.gateway.is_none() {
                return Err("Gateway disconnected · start again".into());
            }
            let response = agent_client::request(id, json!({"command":"status"}))?;
            if response["status"]["vpn_state"] == "stopped" {
                // Respect Stop on the phone, including Android's VPN revoke dialog.
                self.active = None;
                self.gateway = None;
                if marker.exists() {
                    fs::remove_file(&marker).map_err(|e| e.to_string())?;
                }
                return Ok("Stopped on Android".into());
            }
            return self.info(&response);
        }
        let stop = action == Action::Stop || p.mode == Mode::Direct;
        if action == Action::Resume {
            // ADB may have reappeared after a reboot. Only reopen the installed helper
            // for a route whose user explicitly opted in to automatic reconnection.
            if let Err(e) = agent_client::request(id, json!({"command":"status"})) {
                if !agent_client::unavailable(&e) {
                    return Err(e);
                }
                bridge::adb(
                    id,
                    &[
                        "shell",
                        "am start -W -n com.androidtools.agent/.MainActivity",
                    ],
                )?;
            }
        }
        let use_backup = action == Action::Recover && backup.is_some() && !self.using_backup;
        let proxy = if use_backup { backup } else { primary };
        if !stop {
            p.validate(proxy.as_ref())?;
        }
        if stop || p.mode == Mode::System {
            let restore = snapshot(&file)?;
            if matches!(current, Some(Mode::Agent | Mode::Usb)) || marker.exists() {
                if let Err(e) = agent_client::request(id, json!({"command":"stop"})) {
                    if !agent_client::unavailable(&e) {
                        return Err(e);
                    }
                    let out = bridge::adb(
                        id,
                        &["shell", "pm path com.androidtools.agent || test $? -eq 1"],
                    )?;
                    if !out.is_empty() {
                        return Err(e);
                    }
                }
                if marker.exists() {
                    fs::remove_file(&marker).map_err(|e| e.to_string())?;
                }
            }
            self.active = None;
            self.gateway = None;
            self.using_backup = false;
            self.ip.clear();
            self.rx = 0;
            self.tx = 0;
            if stop {
                if let Some(s) = restore {
                    restore_system(id, &file, s)?;
                }
                return Ok("Stopped · unmanaged settings preserved".into());
            }
            let endpoint = proxy.ok_or("Missing HTTP proxy")?.endpoint();
            apply_system(id, &file, &endpoint, restore)?;
            self.active = Some(p.clone());
            return Ok(format!("System · {endpoint}"));
        }
        if let Some(s) = snapshot(&file)? {
            restore_system(id, &file, s)?;
            self.active = None;
        }
        let gw = if p.mode == Mode::Usb {
            Some(Gateway::start(id, proxy.clone(), p.limit)?)
        } else {
            None
        };
        let cmd = start_command(p, proxy.as_ref(), gw.as_ref())?;
        fs::create_dir_all(state::dir(key)).map_err(|e| e.to_string())?;
        agent_client::request(id, cmd)?;
        self.active = Some(p.clone());
        self.gateway = gw;
        fs::write(&marker, b"1")
            .map_err(|e| format!("VPN started but could not record ownership: {e}"))?;
        self.using_backup = use_backup;
        self.ip.clear();
        // Service startup is asynchronous. Never report the start acknowledgement as verified egress.
        for _ in 0..16 {
            std::thread::sleep(Duration::from_millis(350));
            let v = agent_client::request(id, json!({"command":"status"}))?;
            match v["status"]["vpn_state"].as_str() {
                Some("starting" | "stopped") => continue,
                Some("running") if p.verify => {
                    return self.info(&agent_client::request(id, json!({"command":"check_ip"}))?)
                }
                _ => return self.info(&v),
            }
        }
        Err("Agent has not confirmed VPN startup".into())
    }
}
fn start_command(
    p: &Profile,
    proxy: Option<&Proxy>,
    gw: Option<&Gateway>,
) -> Result<Value, String> {
    let mut v = if let Some(g) = gw {
        json!({"host":"127.0.0.1","port":g.port(),"username":g.username(),"password":g.password(),"type":"usb"})
    } else {
        let r = proxy.ok_or("Missing proxy")?;
        json!({"host":r.host,"port":r.port,"username":r.username,"password":r.password,"type":r.kind})
    };
    v["command"] = json!("start");
    v["doh"] = json!(p.doh);
    if !p.doh && !p.dns.is_empty() {
        v["dns"] = json!(p.dns)
    }
    let apps: Vec<_> = p
        .apps
        .split([',', ' ', '\n'])
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .collect();
    v[if p.exclude {
        "disallowed_apps"
    } else {
        "allowed_apps"
    }] = json!(apps);
    Ok(v)
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    original: String,
    applied: String,
}
fn snapshot(file: &std::path::Path) -> Result<Option<Snapshot>, String> {
    match fs::read(file) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|_| "Invalid proxy recovery file".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
fn read_system(id: &str) -> Result<String, String> {
    let out = bridge::adb(id, &["shell", "settings get global http_proxy"])?;
    let value = String::from_utf8_lossy(&out).trim().to_owned();
    if value.is_empty() || value.contains(['@', '\n', '\r']) || value.len() > 300 {
        return Err("Unsupported existing proxy setting; left unchanged".into());
    }
    Ok(value)
}
fn write_system(id: &str, value: &str) -> Result<(), String> {
    let cmd = format!(
        "settings put global http_proxy {}",
        bridge::shell_quote(if value == "null" { ":0" } else { value })
    );
    bridge::adb(id, &["shell", &cmd])?;
    if value == "null" {
        bridge::adb(id, &["shell", "settings delete global http_proxy"])?;
    }
    if read_system(id)? != value {
        return Err("Android did not retain the requested HTTP proxy setting".into());
    }
    Ok(())
}
fn restore_system(id: &str, file: &std::path::Path, s: Snapshot) -> Result<(), String> {
    let current = read_system(id)?;
    if current == s.applied {
        write_system(id, &s.original)?;
    } else if current != s.original {
        return Err("External proxy change detected; not overwriting it".into());
    }
    fs::remove_file(file).map_err(|e| e.to_string())
}
fn apply_system(
    id: &str,
    file: &std::path::Path,
    endpoint: &str,
    prior: Option<Snapshot>,
) -> Result<(), String> {
    let actual = read_system(id)?;
    let original = if let Some(old) = prior {
        if actual != old.applied && actual != old.original {
            return Err("External proxy change detected; not overwriting it".into());
        }
        old.original
    } else {
        let advanced=bridge::adb(id,&["shell","settings get global global_proxy_pac_url; settings get global global_http_proxy_exclusion_list"])?;
        if String::from_utf8_lossy(&advanced)
            .lines()
            .any(|line| !matches!(line.trim(), "" | "null"))
        {
            return Err(
                "Existing PAC or exclusions: refusing to replace a complex system policy".into(),
            );
        }
        actual.clone()
    };
    let save = |applied: &str| -> Result<(), String> {
        let tmp = file.with_extension("tmp");
        let bytes = serde_json::to_vec(&Snapshot {
            original: original.clone(),
            applied: applied.into(),
        })
        .map_err(|e| e.to_string())?;
        fs::create_dir_all(file.parent().unwrap())
            .and_then(|_| fs::write(&tmp, bytes))
            .and_then(|_| fs::rename(tmp, file))
            .map_err(|e| e.to_string())
    };
    save(endpoint)?;
    if let Err(e) = write_system(id, endpoint) {
        if read_system(id).as_deref() == Ok(actual.as_str()) {
            save(&actual)?
        }
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn app_scope_dns_and_credentials_are_sent_but_profile_is_secret_free() {
        let p = Profile {
            proxy: "proxy-id".into(),
            apps: "org.example.one, org.example.two".into(),
            exclude: true,
            dns: "9.9.9.9".into(),
            ..Default::default()
        };
        let mut proxy = Proxy::default();
        proxy.password = "sensitive".into();
        let v = start_command(&p, Some(&proxy), None).unwrap();
        assert_eq!(
            v["disallowed_apps"],
            json!(["org.example.one", "org.example.two"])
        );
        assert!(v.get("allowed_apps").is_none());
        assert_eq!(v["dns"], "9.9.9.9");
        assert_eq!(v["password"], "sensitive");
        assert!(!serde_json::to_string(&p).unwrap().contains("sensitive"));
    }
    #[test]
    fn state_is_not_confused_with_verified_ip() {
        let mut s = Session {
            active: Some(Profile::default()),
            ..Default::default()
        };
        let v = json!({"status":{"vpn_state":"running","tx_bytes":10,"rx_bytes":12}});
        assert!(s.info(&v).is_ok());
        assert_eq!(s.total(), 22);
        assert_eq!(s.ip, "");
        let v = json!({"status":{"vpn_state":"reconnecting","vpn_error":"unreachable"}});
        assert!(s.info(&v).is_err());
    }
}
