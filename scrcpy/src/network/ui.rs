use super::*;
use crate::theme;
use egui::{ComboBox, ScrollArea, Ui};
fn assign(
    existing: &Assignments,
    keys: &[String],
    draft: &Profile,
    method: usize,
    pool: &[&Proxy],
) -> Result<Assignments, String> {
    if keys.is_empty() {
        return Err("Select online devices first".into());
    }
    let mut next = existing.clone();
    let used: HashSet<_> = existing
        .iter()
        .filter(|(k, _)| !keys.contains(k))
        .map(|(_, p)| p.proxy.as_str())
        .collect();
    let available: Vec<_> = pool
        .iter()
        .filter(|p| method != 2 || !used.contains(p.id.as_str()))
        .collect();
    for (i, k) in keys.iter().enumerate() {
        let mut p = draft.clone();
        if p.mode == Mode::Direct {
            p = Profile {
                mode: Mode::Direct,
                ..Default::default()
            };
        } else {
            if method != 0 {
                let idx = if method == 1 {
                    i % available.len().max(1)
                } else {
                    i
                };
                p.proxy = available
                    .get(idx)
                    .ok_or("Not enough eligible proxies for this assignment")?
                    .id
                    .clone();
            }
            p.validate(pool.iter().copied().find(|x| x.id == p.proxy))?;
            if !p.backup.is_empty() {
                if p.backup == p.proxy {
                    return Err("Backup must differ from the primary".into());
                }
                p.validate(Some(
                    pool.iter()
                        .copied()
                        .find(|x| x.id == p.backup)
                        .ok_or("Backup not in eligible pool")?,
                ))?;
            }
        }
        next.insert(k.clone(), p);
    }
    Ok(next)
}
fn proxy_name(proxies: &[Proxy], id: &str) -> String {
    if id.is_empty() {
        return "None".into();
    }
    lookup(proxies, id)
        .map(|p| format!("{} · {}", p.name, p.kind))
        .unwrap_or_else(|| "Missing proxy".into())
}
fn choose(ui: &mut Ui, label: &str, id: &mut String, proxies: &[Proxy]) {
    ComboBox::from_label(label)
        .selected_text(proxy_name(proxies, id))
        .show_ui(ui, |ui| {
            ui.selectable_value(id, String::new(), "None");
            for p in proxies {
                ui.selectable_value(id, p.id.clone(), proxy_name(proxies, &p.id));
            }
        });
}
impl Network {
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        devices: &[Device],
        selected: &[String],
        groups: &HashMap<String, String>,
    ) {
        let proxies = &self.library.proxies;
        ui.horizontal_wrapped(|ui| {
            for (i, title) in ["Assignments", "Proxy library", "Traffic", "Network log"]
                .iter()
                .enumerate()
            {
                ui.selectable_value(&mut self.page, i, *title);
            }
        });
        ui.separator();
        let active = self
            .sessions
            .iter()
            .filter(|(k, w)| w.session.active.is_some() && !w.error && !self.offline.contains(*k))
            .count();
        let healthy = proxies.iter().filter(|p| p.healthy()).count();
        let queued = self.running.len() + self.pending.len();
        theme::muted(ui,&format!(
            "{} proxies   /   {healthy} healthy   /   {} saved devices   /   {active} monitored   /   {queued} queued",
            proxies.len(),self.saved.len()
        ));
        if !self.notice.is_empty() {
            ui.label(&self.notice);
        }
        ScrollArea::vertical()
            .id_salt(("network-page", self.page))
            .auto_shrink([false, false])
            .show(ui, |ui| match self.page {
                1 => self.library.ui(ui),
                2 => self.traffic(ui),
                3 => {
                    if ui.button("Clear session log").clicked() {
                        self.logs.clear()
                    }
                    for line in &self.logs {
                        ui.monospace(line);
                    }
                }
                _ => self.assignments(ui, devices, selected, groups),
            });
    }
    fn assignments(
        &mut self,
        ui: &mut Ui,
        devices: &[Device],
        selected: &[String],
        groups: &HashMap<String, String>,
    ) {
        let mut targets = Vec::new();
        let mut seen = HashSet::new();
        ui.horizontal_wrapped(|ui| {
            ui.heading("Route devices");
            ComboBox::from_id_salt("network-targets")
                .selected_text(if self.device_group.is_empty() {
                    "Device selection"
                } else {
                    &self.device_group
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.device_group, String::new(), "Device selection");
                    for g in groups
                        .values()
                        .filter(|g| !g.is_empty())
                        .collect::<std::collections::BTreeSet<_>>()
                    {
                        ui.selectable_value(&mut self.device_group, g.clone(), g);
                    }
                });
            for d in devices.iter().filter(|d| d.state == "device") {
                let include = if self.device_group.is_empty() {
                    selected.contains(&d.serial)
                } else {
                    groups.get(&d.serial) == Some(&self.device_group)
                };
                if include && seen.insert(identity(d)) {
                    targets.push(d)
                }
            }
            ui.label(format!("{} selected", targets.len()));
        });
        theme::card(ui).show(ui, |ui| self.editor(ui));

        let keys: Vec<_> = targets.iter().map(|d| identity(d)).collect();
        let ready = !keys.is_empty() && keys.iter().all(|k| !self.busy(k));
        #[cfg(debug_assertions)]
        let ready = ready && !crate::demo::enabled();
        ui.add_enabled_ui(ready, |ui| {
            ui.horizontal_wrapped(|ui| {
                if theme::primary(ui, theme::icon::WIFI_HIGH, "Save & apply").clicked() {
                    let pool: Vec<_> = self
                        .library
                        .proxies
                        .iter()
                        .filter(|p| {
                            !p.expired()
                                && (self.group.is_empty() || p.group == self.group)
                                && (!self.healthy || p.healthy())
                        })
                        .collect();
                    match assign(&self.saved, &keys, &self.draft, self.method, &pool).and_then(
                        |next| {
                            self.save(&next, &self.presets)?;
                            Ok(next)
                        },
                    ) {
                        Ok(next) => {
                            self.saved = next;
                            self.notice.clear();
                            for d in &targets {
                                self.queue(d, Action::Start)
                            }
                        }
                        Err(e) => self.notice = e,
                    }
                }
                if ui
                    .add_enabled(
                        keys.iter().all(|k| self.saved.contains_key(k)),
                        egui::Button::new("Start saved"),
                    )
                    .clicked()
                {
                    for d in &targets {
                        self.queue(d, Action::Start)
                    }
                }
                for (label, a) in [
                    ("Stop / restore", Action::Stop),
                    ("Check phone IP", Action::CheckIp),
                    ("Read HTTP", Action::Inspect),
                ] {
                    if ui.button(label).clicked() {
                        for d in &targets {
                            self.queue(d, a)
                        }
                    }
                }
            });
        });
        if keys.is_empty() {
            theme::muted(
                ui,
                "Select phones on Devices or choose a device group above.",
            );
        }
        ui.separator();
        for d in devices.iter().filter(|d| d.state == "device") {
            let k = identity(d);
            ui.push_id(&d.serial, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if targets.iter().any(|target| target.serial == d.serial) {
                        ui.colored_label(theme::pal(ui).accent, format!("✓ {}", d.serial));
                    } else {
                        ui.strong(&d.serial);
                    }
                    if let Some(p) = self.saved.get(&k) {
                        ui.label(format!(
                            "{} · {}",
                            p.mode.title(),
                            proxy_name(&self.library.proxies, &p.proxy)
                        ));
                        if ui.small_button("Load").clicked() {
                            self.draft = p.clone();
                            self.group.clear();
                            self.method = 0;
                        }
                    }
                    if self.sessions.get(&k).is_some_and(|w| w.error) {
                        ui.colored_label(ui.visuals().error_fg_color, "Attention");
                    }
                });
                let message = self
                    .sessions
                    .get(&k)
                    .map(|w| w.message.clone())
                    .or_else(|| self.badge(d))
                    .unwrap_or_else(|| "Not managed".into());
                ui.label(message);
                ui.separator();
            });
        }
    }
    fn editor(&mut self, ui: &mut Ui) {
        let proxies = &self.library.proxies;
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            for mode in [Mode::Agent, Mode::System, Mode::Usb, Mode::Direct] {
                if ui
                    .selectable_value(&mut self.draft.mode, mode, mode.title())
                    .changed()
                {
                    self.draft.backup.clear();
                    self.draft.reconnect = false;
                }
            }
        });
        let p = &mut self.draft;
        if p.mode != Mode::Direct {
            ui.horizontal_wrapped(|ui| {
                for (i, m) in ["Manual / shared", "Sequential", "One-to-one"]
                    .iter()
                    .enumerate()
                {
                    ui.selectable_value(&mut self.method, i, *m);
                }
            });
            ui.horizontal_wrapped(|ui| {
                if self.method == 0 {
                    choose(ui, "Proxy", &mut p.proxy, proxies)
                }
                ComboBox::from_id_salt("assignment_group")
                    .selected_text(if self.group.is_empty() {
                        "All proxy groups"
                    } else {
                        &self.group
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.group, String::new(), "All proxy groups");
                        for group in proxies
                            .iter()
                            .map(|p| &p.group)
                            .filter(|g| !g.is_empty())
                            .collect::<std::collections::BTreeSet<_>>()
                        {
                            ui.selectable_value(&mut self.group, group.clone(), group);
                        }
                    });
                ui.checkbox(&mut self.healthy, "Healthy only");
            });
        }
        match p.mode {
            Mode::Agent | Mode::Usb => {
                if p.mode == Mode::Usb {
                    theme::muted(ui,"None = PC Internet. Keep AndroidTools and ADB connected. Stop before exiting.");
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Limit (kbit/s, 0 = unlimited)");
                        ui.add(egui::DragValue::new(&mut p.limit).range(0..=10_000_000));
                    });
                } else {
                    theme::muted(
                        ui,
                        "Install the Agent in Components and allow VPN on the phone first.",
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut p.verify, "Check phone IP on start");
                    ui.checkbox(&mut p.reconnect, "Auto reconnect");
                    if p.reconnect {
                        choose(ui, "Backup", &mut p.backup, proxies)
                    } else {
                        p.backup.clear();
                    }
                });
                ui.collapsing("DNS & app routing", |ui| {
                    ui.checkbox(&mut p.doh, "Cloudflare DNS over HTTPS via proxy (TCP 443)");
                    ui.add_enabled_ui(!p.doh, |ui| ui.horizontal_wrapped(|ui| {
                        ui.label("DNS over TCP");
                        ui.add(egui::TextEdit::singleline(&mut p.dns)
                            .hint_text("1.1.1.1").desired_width(160.));
                    }));
                    ui.checkbox(&mut p.exclude, "Exclude listed packages instead of allowing only these");
                    ui.add(egui::TextEdit::singleline(&mut p.apps)
                        .hint_text("Comma-separated package names · empty = all apps")
                        .desired_width(f32::INFINITY));
                    theme::muted(ui, "IP checks require the Agent itself to use this VPN. No system-wide kill switch is implied.");
                });
            }
            Mode::System => {
                theme::muted(
                    ui,
                    "HTTP without authentication. Only proxy-aware apps use this setting.",
                );
            }
            Mode::Direct => {
                theme::muted(
                    ui,
                    "Stop the managed route and restore the previous system HTTP setting.",
                );
            }
        }
        ui.collapsing("Saved profiles", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.preset)
                        .hint_text("Profile name")
                        .desired_width(150.),
                );
                for name in self.presets.keys() {
                    if ui.button(name).clicked() {
                        self.preset = name.clone();
                        self.draft = self.presets[name].clone();
                        self.method = 0;
                        self.group.clear();
                    }
                }
            });
            let name = self.preset.trim();
            let mut next = self.presets.clone();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!name.is_empty(), egui::Button::new("Save profile"))
                    .clicked()
                {
                    next.insert(name.into(), self.draft.clone());
                }
                if ui.button("Delete profile").clicked() {
                    next.remove(name);
                }
            });
            if next != self.presets {
                match self.save(&self.saved, &next) {
                    Ok(()) => self.presets = next,
                    Err(e) => self.notice = e,
                }
            }
        });
    }
    fn traffic(&self, ui: &mut Ui) {
        theme::muted(ui,"Payload totals · bars show change per sample, oldest first. USB counts gateway bytes; Agent reports tunnel bytes.");
        for (k, w) in &self.sessions {
            ui.horizontal_wrapped(|ui| {
                ui.strong(k);
                ui.label(format!(
                    "↑ {} KiB   ↓ {} KiB",
                    w.session.tx / 1024,
                    w.session.rx / 1024
                ));
                ui.label(&w.message);
            });
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.), egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, 4., ui.visuals().faint_bg_color);
            let peak = w.history.iter().max().copied().unwrap_or(1).max(1) as f32;
            let width = rect.width() / 36.;
            for (i, n) in w.history.iter().rev().enumerate() {
                let x = rect.left() + width * i as f32;
                ui.painter().rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x, rect.bottom() - rect.height() * (*n as f32 / peak)),
                        egui::pos2(x + width * 0.9, rect.bottom()),
                    ),
                    2.,
                    theme::pal(ui).accent,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn proxy(id: &str) -> Proxy {
        let mut p = Proxy::default();
        p.id = id.into();
        p.kind = "socks5".into();
        p.host = "127.0.0.1".into();
        p.port = 1080;
        p
    }
    #[test]
    fn one_to_one_reserves_offline_assignments_and_fails_atomically() {
        let (a, b, c) = (proxy("a"), proxy("b"), proxy("c"));
        let draft = Profile::default();
        let existing = Assignments::from([(
            "offline".into(),
            Profile {
                proxy: "a".into(),
                ..Default::default()
            },
        )]);
        let keys = ["one".into(), "two".into()];
        assert!(assign(&existing, &keys, &draft, 2, &[&a, &b]).is_err());
        let next = assign(&existing, &keys, &draft, 2, &[&a, &b, &c]).unwrap();
        assert_eq!(next["one"].proxy, "b");
        assert_eq!(next["two"].proxy, "c");
        assert_eq!(next["offline"].proxy, "a");
    }
    #[test]
    fn sequential_wraps_but_never_silently_goes_direct() {
        let a = proxy("a");
        let keys = ["one".into(), "two".into()];
        let draft = Profile::default();
        let existing = Assignments::new();
        let next = assign(&existing, &keys, &draft, 1, &[&a]).unwrap();
        assert_eq!(next["one"], next["two"]);
        assert!(assign(&existing, &keys, &draft, 1, &[]).is_err());
        let usb = Profile {
            mode: Mode::Usb,
            proxy: "gone".into(),
            ..Default::default()
        };
        assert!(assign(&existing, &keys, &usb, 0, &[]).is_err());
    }
    #[test]
    fn system_mode_requires_unauthenticated_http() {
        let mut p = proxy("p");
        let system = Profile {
            mode: Mode::System,
            ..Default::default()
        };
        assert!(system.validate(Some(&p)).is_err());
        p.kind = "http".into();
        assert!(system.validate(Some(&p)).is_ok());
        p.username = "private".into();
        assert!(system.validate(Some(&p)).is_err());
    }
}
