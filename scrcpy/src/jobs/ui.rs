use super::{apk, Jobs, Status};
use crate::{adb, theme};
use eframe::egui::{self, RichText, Ui};
use egui_phosphor::regular as icon;
use std::time::Duration;

impl Jobs {
    pub fn show_installer(&mut self, ui: &mut Ui, devices: &[adb::Device], targets: &[String]) {
        let online: Vec<_> = targets
            .iter()
            .filter(|serial| {
                devices
                    .iter()
                    .any(|d| d.state == "device" && &d.serial == *serial)
            })
            .cloned()
            .collect();
        self.installer.info.retain(|serial, _| {
            devices
                .iter()
                .any(|d| d.state == "device" && &d.serial == serial)
        });
        let scanning = self.installer.scan(&online);
        if scanning {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }

        theme::panel(ui, |ui| self.setup(ui, devices, &online, scanning));
    }

    pub fn show_monitor(&mut self, ui: &mut Ui) {
        self.poll();
        if self.running() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        theme::panel(ui, |ui| self.monitor(ui));
    }

    fn setup(&mut self, ui: &mut Ui, devices: &[adb::Device], targets: &[String], scanning: bool) {
        theme::section(ui, icon::PACKAGE, "APK installer", "");
        ui.horizontal_wrapped(|ui| {
            if theme::button(ui, icon::FOLDER_OPEN, "Add APKs").clicked() {
                if let Some(paths) = rfd::FileDialog::new()
                    .add_filter("APK files", &["apk"])
                    .pick_files()
                {
                    self.add_apks(paths);
                    ui.ctx().request_repaint();
                }
            }
            if theme::button_if(
                ui,
                !self.installer.apks.is_empty(),
                icon::TRASH,
                "Clear files",
            )
            .clicked()
            {
                self.installer.apks.clear();
                self.installer.notice = None;
            }
            theme::muted(ui, "Drop .apk files here to add them.");
            if scanning {
                ui.spinner();
            }
        });
        if let Some(notice) = &self.installer.notice {
            let (tone, text) = match notice {
                Ok(text) => (theme::Tone::Good, text),
                Err(text) => (theme::Tone::Warn, text),
            };
            theme::banner(ui, tone, text);
        }

        let mut reorder = None;
        let mut remove = None;
        let count = self.installer.apks.len();
        for (index, apk) in self.installer.apks.iter().enumerate() {
            ui.push_id(index, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if theme::button_if(ui, index > 0, icon::ARROW_UP, "")
                        .on_hover_text("Move earlier")
                        .clicked()
                    {
                        reorder = Some((index, index - 1));
                    }
                    if theme::button_if(ui, index + 1 < count, icon::ARROW_DOWN, "")
                        .on_hover_text("Move later")
                        .clicked()
                    {
                        reorder = Some((index, index + 1));
                    }
                    if theme::icon_button(ui, icon::X, "Remove APK").clicked() {
                        remove = Some(index);
                    }
                    ui.label(theme::strong(apk.label(), 13.0))
                        .on_hover_text(apk.path.display().to_string());
                    match &apk.metadata {
                        Some(Ok(info)) => {
                            let role = info.split.as_deref().unwrap_or("base");
                            let min = info
                                .min_sdk
                                .map_or("Unknown API".into(), |sdk| format!("API {sdk}+"));
                            let abi = if info.abis.is_empty() {
                                "No native ABIs listed".into()
                            } else {
                                info.abis.join(", ")
                            };
                            theme::muted(
                                ui,
                                &format!(
                                    "{} · {} ({}) · {} · {} · {}",
                                    info.package, info.version_name, info.version, role, min, abi,
                                ),
                            );
                        }
                        Some(Err(error)) => {
                            ui.label(
                                RichText::new("Metadata unavailable").color(theme::pal(ui).warn),
                            )
                            .on_hover_text(error);
                        }
                        None => {
                            theme::muted(ui, "Reading APK metadata…");
                        }
                    }
                });
            });
        }
        if let Some((a, b)) = reorder {
            self.installer.apks.swap(a, b);
        }
        if let Some(index) = remove {
            self.installer.apks.remove(index);
        }

        ui.add_space(8.0);
        let opts = &mut self.installer.options;
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut opts.split, false, "Independent APKs");
            ui.radio_value(&mut opts.split, true, "One split APK set");
        });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut opts.replace, "Replace existing");
            ui.checkbox(&mut opts.downgrade, "Allow downgrade");
            ui.checkbox(&mut opts.grant, "Grant runtime permissions");
            ui.checkbox(&mut opts.launch, "Launch after install");
            ui.checkbox(&mut opts.continue_on_error, "Continue on error")
                .on_hover_text("Continue with later APKs on that device after a failure.");
        });

        self.compatibility(ui, devices, targets, scanning);
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if targets.is_empty() {
                theme::muted(ui, "Select online targets in Devices.");
            } else {
                theme::muted(ui, &format!("{} online target(s)", targets.len()));
            }
            ui.add(egui::Slider::new(&mut self.workers, 1..=8).text("Parallel devices"));
        });
        let apks = &self.installer.apks;
        let options = self.installer.options;
        let split_error = (options.split && !apks.is_empty())
            .then(|| apk::split_error(apks))
            .flatten();
        if let Some(error) = &split_error {
            theme::banner(ui, theme::Tone::Warn, error);
        } else if (options.launch || options.split)
            && apks.iter().any(|apk| matches!(&apk.metadata, Some(Err(_))))
        {
            theme::muted(ui, "Some metadata is unavailable. ADB will validate installation; launching requires a readable package name.");
        }
        let ready = !targets.is_empty()
            && !apks.is_empty()
            && split_error.is_none()
            && apks.iter().all(|apk| apk.metadata.is_some());
        if theme::primary_if(ui, ready, icon::DOWNLOAD_SIMPLE, "Queue installation").clicked() {
            let steps = apk::install_steps(apks.clone(), options);
            if self.enqueue(
                "APK install",
                targets.to_vec(),
                steps,
                options.continue_on_error,
            ) {
                self.installer.notice =
                    Some(Ok("Installation queued. Track results in Tasks.".into()));
            }
            ui.ctx().request_repaint();
        }
    }

    fn compatibility(
        &mut self,
        ui: &mut Ui,
        devices: &[adb::Device],
        targets: &[String],
        scanning: bool,
    ) {
        if self.installer.apks.is_empty() || targets.is_empty() {
            return;
        }
        ui.collapsing("Target compatibility", |ui| {
            if theme::button_if(
                ui,
                !scanning,
                icon::ARROWS_CLOCKWISE,
                "Refresh device information",
            )
            .clicked()
            {
                self.installer.info.clear();
                ui.ctx().request_repaint();
            }
            let options = self.installer.options;
            for serial in targets {
                ui.horizontal_wrapped(|ui| {
                    let model = devices
                        .iter()
                        .find(|d| &d.serial == serial)
                        .map(|d| d.model.as_str())
                        .filter(|model| !model.is_empty());
                    ui.label(theme::strong(model.unwrap_or(serial), 13.0))
                        .on_hover_text(serial);
                    let Some(info) = self.installer.info.get(serial) else {
                        theme::muted(ui, "Reading device…");
                        return;
                    };
                    let info = match info {
                        Ok(info) => info,
                        Err(error) => {
                            theme::muted(ui, "Compatibility unavailable");
                            ui.label("ⓘ").on_hover_text(error);
                            return;
                        }
                    };
                    theme::muted(ui, &info.summary());
                    let apks = &self.installer.apks;
                    let metadata: Vec<_> = apks
                        .iter()
                        .filter_map(|apk| apk.metadata.as_ref()?.as_ref().ok())
                        .collect();
                    let errors: Vec<_> = if options.split {
                        if metadata.len() == apks.len() {
                            info.compatible(&metadata).err().into_iter().collect()
                        } else {
                            vec![]
                        }
                    } else {
                        apks.iter()
                            .filter_map(|apk| {
                                let metadata = apk.metadata.as_ref()?.as_ref().ok()?;
                                info.compatible(&[metadata])
                                    .err()
                                    .map(|error| format!("{}: {error}", apk.label()))
                            })
                            .collect()
                    };
                    if !errors.is_empty() {
                        ui.label(RichText::new("Compatibility issue").color(theme::pal(ui).warn))
                            .on_hover_text(errors.join("\n"));
                    } else if metadata.len() != apks.len() {
                        theme::muted(ui, "APK compatibility unknown");
                    } else {
                        theme::muted(ui, "SDK and ABI match");
                    }
                });
            }
        });
    }

    fn monitor(&mut self, ui: &mut Ui) {
        theme::section(ui, icon::LIST_CHECKS, "Bulk tasks", "");
        if self.batches.is_empty() {
            theme::muted(
                ui,
                "Queued tasks and their per-device results will appear here.",
            );
            return;
        }
        egui::ComboBox::from_id_salt("bulk-task-batches")
            .selected_text(&self.batches[self.viewed].title)
            .show_ui(ui, |ui| {
                for (index, batch) in self.batches.iter().enumerate().rev() {
                    ui.selectable_value(
                        &mut self.viewed,
                        index,
                        format!("{} · {}", index + 1, batch.title),
                    );
                }
            });
        let index = self.viewed;
        let batch = &self.batches[index];
        let total = batch.rows.len() * batch.steps.len();
        let mut done = 0;
        let mut failed = 0;
        for status in batch.rows.iter().flat_map(|row| &row.statuses) {
            done += usize::from(status.terminal());
            failed += usize::from(matches!(status, Status::Failed(_)));
        }
        ui.add(
            egui::ProgressBar::new(done as f32 / total as f32)
                .text(format!("{done}/{total} complete · {failed} failed")),
        );
        let stopped = self.active.as_ref().is_some_and(|active| {
            active.index == index && active.cancel.load(std::sync::atomic::Ordering::Acquire)
        });
        if stopped && done < total {
            theme::muted(
                ui,
                "Cancelling pending steps. Waiting for in-flight commands.",
            );
        }
        let mut retry = false;
        let mut cancel = false;
        ui.horizontal_wrapped(|ui| {
            retry = theme::button_if(
                ui,
                done == total && failed > 0,
                icon::ARROWS_CLOCKWISE,
                "Retry failed",
            )
            .on_hover_text("Rerun failed steps and steps skipped because of those failures.")
            .clicked();
            cancel = theme::button_if(ui, done < total && !stopped, icon::X, "Cancel pending")
                .on_hover_text("Running ADB commands finish; pending steps are cancelled.")
                .clicked();
            if theme::button(ui, icon::EXPORT, "Export CSV").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("CSV", &["csv"])
                    .set_file_name("bulk-tasks.csv")
                    .save_file()
                {
                    self.status = match std::fs::write(&path, batch.csv()) {
                        Ok(()) => format!("Saved {}", path.display()),
                        Err(err) => format!("Could not export report: {err}"),
                    };
                }
            }
        });
        if !self.status.is_empty() {
            theme::muted(ui, &self.status);
        }
        egui::ScrollArea::horizontal()
            .id_salt(("bulk-matrix", index))
            .show(ui, |ui| {
                egui::Grid::new(("bulk-grid", index))
                    .striped(true)
                    .show(ui, |ui| {
                        ui.strong("Device");
                        for step in &batch.steps {
                            ui.strong(&step.label);
                        }
                        ui.end_row();
                        for row in &batch.rows {
                            ui.label(&row.serial);
                            for status in &row.statuses {
                                let tone = match status {
                                    Status::Failed(_) => theme::Tone::Bad,
                                    Status::Passed(_) => theme::Tone::Good,
                                    Status::Running => theme::Tone::Warn,
                                    _ => theme::Tone::Neutral,
                                };
                                let (color, _) = tone.colors(theme::pal(ui));
                                let response = ui.label(RichText::new(status.label()).color(color));
                                if !status.detail().is_empty() {
                                    response.on_hover_text(status.detail());
                                }
                            }
                            ui.end_row();
                        }
                    });
            });
        for (row_index, row) in batch.rows.iter().enumerate() {
            for (step_index, (step, status)) in batch.steps.iter().zip(&row.statuses).enumerate() {
                if let Status::Failed(error) = status {
                    ui.push_id((index, row_index, step_index), |ui| {
                        ui.collapsing(format!("{} · {}", row.serial, step.label), |ui| {
                            ui.monospace(error);
                        });
                    });
                }
            }
        }
        if retry {
            self.retry(index);
        }
        if cancel {
            self.cancel(index);
        }
    }
}
