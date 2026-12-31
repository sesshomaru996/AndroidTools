use eframe::egui::Ui;

use super::*;

impl Library {
    pub fn ui(&mut self, ui: &mut Ui) {
        ui.heading("Proxy Library");
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!self.load_failed, egui::Button::new("Add proxy"))
                .clicked()
            {
                self.draft = Some(
                    Proxy {
                        kind: "http".into(),
                        ..Proxy::default()
                    }
                    .into(),
                );
            }
            if ui
                .add_enabled(!self.load_failed, egui::Button::new("Paste proxies"))
                .clicked()
            {
                self.import = Some(String::new());
            }
            if ui
                .add_enabled(!self.load_failed, egui::Button::new("Import TXT / CSV"))
                .clicked()
            {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Proxy lists", &["txt", "csv"])
                    .pick_file()
                {
                    self.notice = self.import_file(&path).unwrap_or_else(|err| err);
                }
            }
            if ui
                .add_enabled(
                    !self.proxies.is_empty(),
                    egui::Button::new("Export CSV (no credentials)"),
                )
                .clicked()
            {
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name("proxies.csv")
                    .add_filter("CSV", &["csv"])
                    .save_file()
                {
                    self.notice = interchange::export(&path, &self.proxies)
                        .map(|()| "Exported library without credentials.".into())
                        .unwrap_or_else(|err| err);
                }
            }
        });
        let groups: std::collections::BTreeSet<_> =
            self.proxies.iter().map(|p| p.group.clone()).collect();
        if self
            .filter
            .as_ref()
            .is_some_and(|value| !groups.contains(value))
        {
            self.filter = None;
        }
        let group_name = |value: &str| {
            if value.is_empty() {
                "Ungrouped".to_owned()
            } else {
                value.to_owned()
            }
        };
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("proxy_group_filter")
                .selected_text(
                    self.filter
                        .as_deref()
                        .map(group_name)
                        .unwrap_or_else(|| "All groups".into()),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filter, None, "All groups");
                    for group in groups {
                        ui.selectable_value(
                            &mut self.filter,
                            Some(group.clone()),
                            group_name(&group),
                        );
                    }
                });
            let eligible = self
                .proxies
                .iter()
                .filter(|p| {
                    !p.expired() && self.filter.as_ref().is_none_or(|group| &p.group == group)
                })
                .map(|p| p.id.clone())
                .collect::<Vec<_>>();
            if ui
                .add_enabled(
                    !eligible.is_empty() && self.results.is_none(),
                    egui::Button::new("Test shown proxies"),
                )
                .on_hover_text("Check the public IP and round-trip time through each proxy using api64.ipify.org.")
                .clicked()
            {
                self.start_checks(eligible, ui.ctx());
            }
            let mut periodic = self.periodic_checks;
            if ui.add_enabled(!self.load_failed, egui::Checkbox::new(&mut periodic, "Recheck every 15 min"))
                .on_hover_text("Background checks contact api64.ipify.org through all unexpired proxies.")
                .changed()
            {
                match self.persist(&self.proxies, periodic) {
                    Ok(()) => {
                        self.periodic_checks = periodic;
                        self.next_check = periodic.then(|| Instant::now() + CHECK_INTERVAL);
                    }
                    Err(err) => self.notice = err,
                }
            }
            if !self.pending.is_empty() {
                ui.spinner();
                ui.label(format!("{} checks remaining", self.pending.len()));
            }
        });
        if !self.notice.is_empty() {
            ui.label(&self.notice);
        }
        ui.separator();

        let (mut edit, mut test, mut remove) = (None, None, None);
        egui::ScrollArea::vertical().show(ui, |ui| {
            if self.proxies.is_empty() {
                ui.label("Add or import proxies to assign to devices.");
            }
            for proxy in self
                .proxies
                .iter()
                .filter(|p| self.filter.as_ref().is_none_or(|group| &p.group == group))
            {
                ui.push_id(&proxy.id, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&proxy.name);
                        ui.label(format!(
                            "{} · {}",
                            proxy.kind.to_uppercase(),
                            proxy.endpoint()
                        ));
                        ui.label(group_name(&proxy.group));
                        if !proxy.username.is_empty() {
                            ui.label("Authenticated");
                        }
                        if let Some(days) = proxy.days_until_expiry() {
                            let label = match days {
                                ..=-1 => format!("Expired {}", proxy.expires),
                                0 => "Expires today (UTC)".to_owned(),
                                1..=7 => format!("Expires in {days} days ({})", proxy.expires),
                                _ => format!("Expires {}", proxy.expires),
                            };
                            if days <= 7 {
                                ui.colored_label(ui.visuals().warn_fg_color, label);
                            } else {
                                ui.label(label);
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if self.pending.contains(&proxy.id) {
                            ui.spinner();
                            ui.label("Testing…");
                        } else {
                            match &proxy.health {
                                Health::Untested => {
                                    ui.label("Untested");
                                }
                                Health::Passed { ip, millis } => {
                                    ui.label(format!("IP {ip} · {millis} ms"));
                                }
                                Health::Failed(error) => {
                                    ui.colored_label(ui.visuals().error_fg_color, error);
                                }
                            }
                        }
                        if ui
                            .add_enabled(
                                self.results.is_none() && !proxy.expired(),
                                egui::Button::new("Test"),
                            )
                            .on_hover_text("Check the public IP and round-trip time through this proxy using api64.ipify.org.")
                            .clicked()
                        {
                            test = Some(proxy.id.clone());
                        }
                        if ui.button("Edit").clicked() {
                            edit = Some(proxy.clone());
                        }
                        if ui.button("Delete").clicked() {
                            remove = Some(proxy.id.clone());
                        }
                    });
                    ui.separator();
                });
            }
        });
        if let Some(proxy) = edit {
            self.draft = Some(proxy.into());
        }
        if let Some(id) = test {
            self.start_checks(vec![id], ui.ctx());
        }
        if remove.is_some() {
            self.remove = remove;
        }
        self.dialogs(ui.ctx());
    }
}

impl Library {
    fn dialogs(&mut self, ctx: &egui::Context) {
        let mut save = false;
        let mut open = true;
        if let Some(draft) = &mut self.draft {
            let title = if draft.proxy.id.is_empty() {
                "Add proxy"
            } else {
                "Edit proxy"
            };
            egui::Window::new(title)
                .id(egui::Id::new("proxy_editor"))
                .open(&mut open)
                .collapsible(false)
                .show(ctx, |ui| {
                    let proxy = &mut draft.proxy;
                    egui::Grid::new("proxy_fields").show(ui, |ui| {
                        ui.label("Name");
                        ui.text_edit_singleline(&mut proxy.name);
                        ui.end_row();
                        ui.label("Group");
                        ui.text_edit_singleline(&mut proxy.group);
                        ui.end_row();
                        ui.label("Protocol");
                        egui::ComboBox::from_id_salt("proxy_protocol")
                            .selected_text(proxy.kind.to_uppercase())
                            .show_ui(ui, |ui| {
                                for kind in KINDS {
                                    ui.selectable_value(
                                        &mut proxy.kind,
                                        kind.into(),
                                        kind.to_uppercase(),
                                    );
                                }
                            });
                        ui.end_row();
                        ui.label("Host");
                        ui.text_edit_singleline(&mut proxy.host);
                        ui.end_row();
                        ui.label("Port");
                        ui.text_edit_singleline(&mut draft.port);
                        ui.end_row();
                        ui.label("Username");
                        ui.text_edit_singleline(&mut proxy.username);
                        ui.end_row();
                        ui.label("Password");
                        ui.add(
                            egui::TextEdit::singleline(&mut proxy.password)
                                .password(!draft.show_password),
                        );
                        ui.end_row();
                        ui.label("");
                        ui.checkbox(&mut draft.show_password, "Show password");
                        ui.end_row();
                        ui.label("Expires (UTC)");
                        ui.add(
                            egui::TextEdit::singleline(&mut proxy.expires)
                                .hint_text("YYYY-MM-DD, optional"),
                        );
                        ui.end_row();
                    });
                    save = ui.button("Save").clicked();
                    if !self.notice.is_empty() {
                        ui.label(&self.notice);
                    }
                });
        }
        if !open {
            self.draft = None;
        } else if save {
            self.notice = self
                .save_draft()
                .map(|()| "Proxy saved.".into())
                .unwrap_or_else(|err| err);
        }

        let mut paste = false;
        let mut open = true;
        if let Some(input) = &mut self.import {
            egui::Window::new("Paste proxies").open(&mut open).collapsible(false).show(ctx, |ui| {
                ui.label("One proxy per line: scheme://user:password@host:port, host:port, or host:port:user:password.");
                ui.label("Without a scheme, HTTP is used. CSV rows with host and port are also accepted.");
                ui.horizontal(|ui| {
                    ui.label("Group");
                    ui.text_edit_singleline(&mut self.import_group);
                });
                ui.add(egui::TextEdit::multiline(input).desired_rows(7).desired_width(480.));
                paste = ui.button("Import").clicked();
            });
        }
        if !open {
            self.import = None;
        } else if paste {
            let input = self.import.take().unwrap_or_default();
            self.notice = self
                .import_rows(&input, interchange::paste_uses_csv(&input))
                .unwrap_or_else(|err| err);
        }

        let mut delete = false;
        let mut open = true;
        if let Some(id) = &self.remove {
            if let Some(proxy) = self.proxies.iter().find(|p| &p.id == id) {
                egui::Window::new("Delete proxy")
                    .open(&mut open)
                    .collapsible(false)
                    .show(ctx, |ui| {
                        ui.label(format!("Remove {} from the library?", proxy.name));
                        delete = ui.button("Delete proxy").clicked();
                    });
            }
        }
        if !open {
            self.remove = None;
        } else if delete {
            if let Some(id) = self.remove.take() {
                let mut next = self.proxies.clone();
                next.retain(|p| p.id != id);
                self.notice = self
                    .commit(next)
                    .map(|()| "Proxy deleted.".into())
                    .unwrap_or_else(|err| err);
            }
        }
    }
}
