use crate::{
    adb::Device,
    state,
    theme::{self, icon, pal, Tone},
};
use eframe::egui::{ComboBox, RichText, ScrollArea, Ui};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub struct Dashboard {
    serial: String,
    last_read: Option<Instant>,
    events: Vec<Value>,
    lease: Option<Value>,
    paused: bool,
    stopped: bool,
    errors_only: bool,
    notice: String,
}

fn tail(dir: &Path) -> io::Result<Vec<Value>> {
    let mut file = File::open(dir.join("events.jsonl"))?;
    let offset = file.metadata()?.len().saturating_sub(65536);
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    file.take(65536).read_to_end(&mut buf)?;
    Ok(buf
        .split(|&b| b == b'\n')
        .rev()
        .filter_map(|line| serde_json::from_slice(line).ok())
        .take(100)
        .collect())
}

fn report_steps(dir: &Path, path: &str) -> Option<Value> {
    let name = Path::new(path).file_name()?.to_str()?;
    name.strip_prefix("report-")?
        .strip_suffix(".json")?
        .parse::<u128>()
        .ok()?;
    let file = File::open(dir.join(name)).ok()?;
    let mut report: Value = serde_json::from_reader(file.take(1024 * 1024)).ok()?;
    report.as_object_mut()?.remove("steps")
}

fn control(dir: &Path, action: &str, expected_lease: Option<&Value>) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    match action {
        "Pause" => fs::write(dir.join("paused"), []),
        "Resume" => fs::remove_file(dir.join("paused")),
        "Stop" => fs::write(dir.join("stopped"), []),
        "Enable" => fs::remove_file(dir.join("stopped")),
        "Release lease" => {
            let file = File::options()
                .create(true)
                .write(true)
                .truncate(false)
                .open(dir.join("command.lock"))?;
            file.try_lock().map_err(|_| {
                io::Error::other("Command active. Wait for it to finish before releasing.")
            })?;
            let lease: Value = serde_json::from_reader(File::open(dir.join("lease.json"))?)?;
            if expected_lease != Some(&lease) {
                return Err(io::Error::other(
                    "Lease changed. Check the session before releasing.",
                ));
            }
            fs::remove_file(dir.join("lease.json"))
        }
        "Open artifacts" => std::process::Command::new("explorer.exe")
            .arg(dir)
            .spawn()
            .map(|_| ()),
        _ => Err(io::Error::other("Unknown action")),
    }
}

fn age_text(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs} s ago"),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86399 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86400),
    }
}

fn bytes_text(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1_048_575 => format!("{:.1} KB", bytes as f64 / 1024.),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.),
    }
}

fn connect(ui: &mut Ui) {
    theme::panel(ui, |ui| {
        theme::section(
            ui,
            icon::PLUGS_CONNECTED,
            "Connect an AI",
            "Add the local MCP server to your AI client so it can work with your devices.",
        );
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let ras = exe.with_file_name("ras.exe");
        if !ras.is_file() {
            theme::banner(ui, Tone::Warn, "Build ras.exe alongside the desktop app.");
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if theme::button(ui, icon::COPY, "Copy Codex TOML").clicked() {
                let path = Value::String(ras.to_string_lossy().into_owned());
                ui.ctx().copy_text(format!("[mcp_servers.android_tools_unified]\ncommand = {path}\nargs = [\"mcp\", \"--stdio\"]\ntool_timeout_sec = 180"));
            }
            if theme::button(ui, icon::COPY, "Copy MCP JSON").clicked() {
                ui.ctx().copy_text(serde_json::json!({"mcpServers":{"android_tools_unified":{"command":ras,"args":["mcp","--stdio"]}}}).to_string());
            }
        });
    });
}

impl Dashboard {
    pub fn ui(&mut self, ui: &mut Ui, devices: &[Device]) {
        ScrollArea::vertical().id_salt("automation").show(ui, |ui| {
            connect(ui);
            let mut online = devices.iter().filter(|d| d.state == "device");
            let Some(first) = online.next() else {
                theme::panel(ui, |ui| {
                    theme::empty(
                        ui,
                        icon::DEVICE_MOBILE,
                        "No device connected",
                        "Connect a device to manage its automation sessions.",
                    );
                    ui.vertical_centered(|ui| {
                        if theme::button(ui, icon::FOLDER_OPEN, "Open artifacts").clicked() {
                            self.notice =
                                control(&state::root().join("automation"), "Open artifacts", None)
                                    .err()
                                    .map(|e| e.to_string())
                                    .unwrap_or_default();
                        }
                    });
                    if !self.notice.is_empty() {
                        theme::banner(ui, Tone::Bad, &self.notice);
                    }
                });
                return;
            };
            let before = self.serial.clone();
            if !devices
                .iter()
                .any(|d| d.serial == self.serial && d.state == "device")
            {
                self.serial.clone_from(&first.serial);
            }
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let dir = theme::panel(ui, |ui| {
                theme::section(ui, icon::ROBOT, "Session", "Local CLI & MCP sessions");
                ui.horizontal_wrapped(|ui| {
                    theme::muted(ui, "Device");
                    ComboBox::from_id_salt("ai-device")
                        .selected_text(&self.serial)
                        .show_ui(ui, |ui| {
                            for d in std::iter::once(first).chain(online) {
                                ui.selectable_value(&mut self.serial, d.serial.clone(), &d.serial);
                            }
                        });
                });
                if self.serial != before {
                    self.last_read = None;
                    self.notice.clear();
                }
                let dir = state::dir(&self.serial);
                self.refresh(ui, &dir);
                self.controls(ui, &dir, now);
                dir
            });
            self.history(ui, &dir, now);
        });
    }

    fn refresh(&mut self, ui: &Ui, dir: &Path) {
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        if self
            .last_read
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            self.paused = dir.join("paused").exists();
            self.stopped = dir.join("stopped").exists();
            self.lease = fs::read(dir.join("lease.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok());
            self.events = tail(dir).unwrap_or_else(|e| {
                if e.kind() != io::ErrorKind::NotFound {
                    self.notice = e.to_string();
                }
                vec![]
            });
            self.last_read = Some(Instant::now());
        }
    }

    fn controls(&mut self, ui: &mut Ui, dir: &Path, now: u64) {
        ui.horizontal_wrapped(|ui| {
            let (tone, state) = if self.stopped {
                (Tone::Bad, "Stopped")
            } else if self.paused {
                (Tone::Warn, "Paused")
            } else {
                (Tone::Good, "Enabled")
            };
            theme::pill(ui, tone, state);
            if let Some(lease) = &self.lease {
                let secs = lease["expires"]
                    .as_u64()
                    .unwrap_or_default()
                    .saturating_sub(now);
                let owner = lease["session"].as_str().unwrap_or("?");
                let text = if secs > 0 {
                    format!("Lease: {owner} · {secs}s left")
                } else {
                    format!("Expired lease: {owner}")
                };
                theme::meta(ui, icon::LOCK, &text);
            } else {
                theme::meta(ui, icon::LOCK_OPEN, "No lease");
            }
        });
        ui.horizontal(|ui| {
            for (label, glyph, enabled) in [
                if self.paused {
                    ("Resume", icon::PLAY, !self.stopped)
                } else {
                    ("Pause", icon::PAUSE, !self.stopped)
                },
                if self.stopped {
                    ("Enable", icon::POWER, true)
                } else {
                    ("Stop", icon::STOP, true)
                },
                ("Release lease", icon::LOCK_OPEN, self.lease.is_some()),
                ("Open artifacts", icon::FOLDER_OPEN, true),
            ] {
                let response = ui
                    .add_enabled_ui(enabled, |ui| {
                        if label == "Stop" {
                            theme::danger(ui, glyph, label)
                        } else {
                            theme::button(ui, glyph, label)
                        }
                    })
                    .inner;
                if response.clicked() {
                    self.notice = control(dir, label, self.lease.as_ref())
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_default();
                    self.last_read = None;
                }
            }
        });
        theme::muted(
            ui,
            "Controls apply at command boundaries. In-flight ADB operations can still finish.",
        );
        if !self.notice.is_empty() {
            theme::banner(ui, Tone::Bad, &self.notice);
        }
    }

    fn history(&mut self, ui: &mut Ui, dir: &Path, now: u64) {
        theme::panel(ui, |ui| {
            let mut raw = 0.;
            let mut returned = 0.;
            for event in &self.events {
                if let (Some(input), Some(output)) =
                    (event["raw_bytes"].as_f64(), event["bytes"].as_f64())
                {
                    if input > 0. {
                        raw += input;
                        returned += output;
                    }
                }
            }
            ui.horizontal_wrapped(|ui| {
                let accent = pal(ui).accent;
                ui.label(RichText::new(icon::PULSE).size(18.).color(accent));
                ui.label(RichText::new("Recent activity").heading());
                theme::pill(ui, Tone::Neutral, &self.events.len().to_string());
                if raw > 0. {
                    theme::pill(
                        ui,
                        Tone::Good,
                        &format!(
                            "Output reduction: {:.0}% by bytes",
                            100. * (1. - returned / raw)
                        ),
                    );
                }
            });
            theme::toggle(ui, &mut self.errors_only, "Errors only", "");
            if self.events.is_empty() {
                theme::empty(
                    ui,
                    icon::PULSE,
                    "No activity recorded",
                    "Run ras.exe or connect a local MCP client.",
                );
            }
            let failed = |e: &Value| e["ok"].as_bool() != Some(true);
            if self.errors_only && !self.events.is_empty() && !self.events.iter().any(failed) {
                theme::muted(ui, "No errors in recent activity.");
            }
            for event in &self.events {
                let ok = event["ok"].as_bool() == Some(true);
                if self.errors_only && ok {
                    continue;
                }
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if ok {
                        theme::pill(ui, Tone::Good, "OK");
                    } else {
                        theme::pill(ui, Tone::Bad, "FAIL");
                    }
                    ui.label(theme::strong(event["tool"].as_str().unwrap_or("?"), 14.));
                    theme::meta(ui, icon::USER, event["session"].as_str().unwrap_or("?"));
                    let age = now.saturating_sub(event["ts"].as_u64().unwrap_or(now));
                    theme::meta(ui, icon::CLOCK, &age_text(age));
                    if let Some(n) = event["bytes"].as_u64() {
                        theme::meta(ui, icon::DATABASE, &bytes_text(n));
                    }
                });
                if let Some(summary) = event["summary"].as_str().filter(|s| !s.is_empty()) {
                    ui.label(summary);
                }
                if let Some(path) = event["report"].as_str() {
                    ui.push_id(path, |ui| {
                        ui.collapsing("Workflow report", |ui| {
                            let steps = report_steps(dir, path);
                            if let Some(rows) = steps.as_ref().and_then(Value::as_array) {
                                for (index, step) in rows.iter().enumerate() {
                                    let outcome = if step["ok"] == true { "OK" } else { "FAIL" };
                                    let tool = step["tool"].as_str().unwrap_or("?");
                                    ui.label(format!(
                                        "{}. {tool} · {outcome} · {} ms",
                                        index + 1,
                                        step["ms"]
                                    ));
                                }
                            } else {
                                theme::muted(ui, "Report unavailable.");
                            }
                        })
                    });
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ages_and_sizes_are_readable() {
        assert_eq!(age_text(59), "59 s ago");
        assert_eq!(age_text(60), "1 min ago");
        assert_eq!(age_text(7200), "2 h ago");
        assert_eq!(age_text(172800), "2 d ago");
        assert_eq!(bytes_text(1023), "1023 B");
        assert_eq!(bytes_text(1536), "1.5 KB");
        assert_eq!(bytes_text(2 * 1_048_576), "2.0 MB");
    }
    #[test]
    fn controls_and_recent_history() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("ras-dashboard-{}", std::process::id()));
        fs::create_dir(&dir)?;
        control(&dir, "Pause", None)?;
        control(&dir, "Stop", None)?;
        control(&dir, "Enable", None)?;
        assert!(dir.join("paused").exists() && !dir.join("stopped").exists());
        control(&dir, "Resume", None)?;
        let lease = serde_json::json!({});
        fs::write(dir.join("lease.json"), "{}")?;
        let lock = File::create(dir.join("command.lock"))?;
        lock.try_lock().unwrap();
        assert!(control(&dir, "Release lease", Some(&lease)).is_err());
        drop(lock);
        assert!(control(&dir, "Release lease", None).is_err());
        control(&dir, "Release lease", Some(&lease))?;
        fs::write(dir.join("report-12.json"), r#"{"steps":[{"tool":"wait"}]}"#)?;
        assert_eq!(
            report_steps(&dir, "report-12.json").unwrap()[0]["tool"],
            "wait"
        );
        fs::write(dir.join("events.jsonl"), "{\"ts\":1}\n{\"ts\":2}\n{")?;
        assert_eq!(tail(&dir)?[0]["ts"], 2);
        fs::remove_dir_all(dir)
    }
}
