mod management;
use crate::theme::{self, icon, Tone};
use eframe::egui::{self, vec2, Align, Button, Label, Layout, RichText, ScrollArea, Ui};
pub(crate) use management::starter_command as shizuku_starter_command;
use std::{
    ffi::OsString,
    path::PathBuf,
    process::Output,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Page {
    #[default]
    Files,
    Apps,
    Controls,
    Shell,
}

struct RemoteEntry {
    name: String,
    directory: bool,
}

enum JobResult {
    Message(String),
    Files(String, Vec<RemoteEntry>, String),
    Apps(Vec<String>),
    Removed(String),
}

type TaskResult = Result<JobResult, String>;

pub struct Actions {
    serial: String,
    page: Page,
    remote_dir: String,
    path_input: String,
    entries: Vec<RemoteEntry>,
    selected_file: Option<String>,
    packages: Vec<String>,
    manager: management::Manager,
    app_filter: String,
    shell_command: String,
    output: String,
    pending: Option<Receiver<TaskResult>>,
    running: String,
}

impl Default for Actions {
    fn default() -> Self {
        Self {
            serial: String::new(),
            page: Page::default(),
            remote_dir: "/sdcard".into(),
            path_input: "/sdcard".into(),
            entries: Vec::new(),
            selected_file: None,
            packages: Vec::new(),
            manager: Default::default(),
            app_filter: String::new(),
            shell_command: String::new(),
            output: String::new(),
            pending: None,
            running: String::new(),
        }
    }
}

impl Actions {
    pub fn ui(&mut self, ui: &mut Ui, serials: &[String]) {
        self.poll();
        let previous_serial = self.serial.clone();
        if self.pending.is_none() && !serials.contains(&self.serial) {
            self.serial = serials.first().cloned().unwrap_or_default();
        }

        theme::panel(ui, |ui| {
            let p = theme::pal(ui);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(icon::DEVICE_MOBILE)
                        .size(18.0)
                        .color(p.accent),
                );
                ui.label(theme::strong("Target device", 14.0));
                ui.add_enabled_ui(self.pending.is_none(), |ui| {
                    egui::ComboBox::from_id_salt("tools-device")
                        .selected_text(if self.serial.is_empty() {
                            "No connected device"
                        } else {
                            &self.serial
                        })
                        .width(230.0)
                        .show_ui(ui, |ui| {
                            for serial in serials {
                                ui.selectable_value(&mut self.serial, serial.clone(), serial);
                            }
                        });
                });
                if self.pending.is_some() {
                    ui.spinner();
                    theme::muted(ui, &self.running);
                }
            });
            theme::segmented(
                ui,
                &mut self.page,
                &[
                    (Page::Files, icon::FOLDERS, "Files"),
                    (Page::Apps, icon::SQUARES_FOUR, "Apps"),
                    (Page::Controls, icon::GAME_CONTROLLER, "Controls"),
                    (Page::Shell, icon::TERMINAL_WINDOW, "Shell"),
                ],
            );
        });

        if previous_serial != self.serial {
            self.remote_dir = "/sdcard".into();
            self.path_input = self.remote_dir.clone();
            self.entries.clear();
            self.selected_file = None;
            self.manager = Default::default();
            self.packages.clear();
            self.output.clear();
        }

        let ready = self.pending.is_none() && serials.contains(&self.serial);
        if self.serial.is_empty() {
            theme::panel(ui, |ui| {
                theme::empty(
                    ui,
                    icon::DEVICE_MOBILE,
                    "No connected device",
                    "Connect an ADB device to use these tools.",
                );
            });
        } else {
            ui.add_enabled_ui(ready, |ui| match self.page {
                Page::Files => self.files_ui(ui),
                Page::Apps => self.apps_ui(ui, serials),
                Page::Controls => self.controls_ui(ui, serials),
                Page::Shell => self.shell_ui(ui),
            });
        }

        self.output_ui(ui);
    }

    fn output_ui(&mut self, ui: &mut Ui) {
        theme::panel(ui, |ui| {
            let p = theme::pal(ui);
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon::TERMINAL).size(18.0).color(p.accent));
                ui.label(RichText::new("Output").heading());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button(ui, icon::TRASH, "Clear output").clicked() {
                        self.output.clear();
                    }
                    ui.add_enabled_ui(!self.output.is_empty(), |ui| {
                        if theme::icon_button(ui, icon::COPY, "Copy output").clicked() {
                            ui.ctx().copy_text(self.output.clone());
                        }
                    });
                });
            });
            let output = if self.output.is_empty() {
                "Command results will appear here."
            } else {
                &self.output
            };
            theme::console(ui, "tools-output", output, 220.0);
        });
    }

    fn files_ui(&mut self, ui: &mut Ui) {
        theme::panel(ui, |ui| {
            theme::section(ui, icon::FOLDERS, "Device files", "");
            ui.horizontal(|ui| {
                if theme::icon_button(ui, icon::ARROW_UP, "Up").clicked() {
                    let parent = self
                        .remote_dir
                        .trim_end_matches('/')
                        .rsplit_once('/')
                        .map_or(
                            "/",
                            |(parent, _)| {
                                if parent.is_empty() {
                                    "/"
                                } else {
                                    parent
                                }
                            },
                        );
                    self.list_files(ui, parent.to_owned());
                }
                if theme::icon_button(ui, icon::ARROWS_CLOCKWISE, "Refresh").clicked() {
                    self.list_files(ui, self.remote_dir.clone());
                }
                let width = (ui.available_width() - 80.0).max(120.0);
                let response = ui.add(theme::input(&mut self.path_input, "/sdcard", width));
                if theme::button(ui, "", "Go").clicked()
                    || (response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    self.list_files(ui, self.path_input.clone());
                }
            });
            ui.horizontal_wrapped(|ui| {
                if theme::primary(ui, icon::UPLOAD_SIMPLE, "Upload file…").clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_file() {
                        let directory = self.remote_dir.clone();
                        self.start(ui, "Uploading file…", move |serial| {
                            let destination = format!("{}/", directory.trim_end_matches('/'));
                            let message = run(
                                &serial,
                                vec!["push".into(), path.into_os_string(), destination.into()],
                            )?;
                            read_directory(&serial, directory, message.clone()).or_else(|error| {
                                Ok(JobResult::Message(format!("{message}\n{error}")))
                            })
                        });
                    }
                }
                if ui
                    .add_enabled(
                        self.selected_file.is_some(),
                        Button::new(format!("{}  Download selected…", icon::DOWNLOAD_SIMPLE)),
                    )
                    .clicked()
                {
                    if let Some(name) = self.selected_file.clone() {
                        if let Some(path) = rfd::FileDialog::new().set_file_name(&name).save_file()
                        {
                            let from = remote_join(&self.remote_dir, &name);
                            self.start(ui, "Downloading file…", move |serial| {
                                run(
                                    &serial,
                                    vec!["pull".into(), from.into(), path.into_os_string()],
                                )
                                .map(JobResult::Message)
                            });
                        }
                    }
                }
                theme::pill(ui, Tone::Neutral, &format!("{} items", self.entries.len()));
            });
            let mut navigate = None;
            ScrollArea::vertical()
                .id_salt("tools-files")
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if self.entries.is_empty() {
                        theme::muted(ui, "Use Go or Refresh to load the directory.");
                    }
                    ui.with_layout(Layout::top_down_justified(Align::LEFT), |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for entry in &self.entries {
                            let glyph = if entry.directory {
                                icon::FOLDER
                            } else {
                                icon::FILE
                            };
                            let response = ui.selectable_label(
                                self.selected_file.as_ref() == Some(&entry.name),
                                format!("{glyph}  {}", entry.name),
                            );
                            if response.clicked() {
                                self.selected_file = if entry.directory {
                                    None
                                } else {
                                    Some(entry.name.clone())
                                };
                            }
                            if entry.directory && response.clicked() {
                                navigate = Some(remote_join(&self.remote_dir, &entry.name));
                            }
                        }
                    });
                });
            if let Some(path) = navigate {
                self.list_files(ui, path);
            }
        });
    }

    fn apps_ui(&mut self, ui: &mut Ui, serials: &[String]) {
        theme::panel(ui, |ui| {
            theme::section(ui, icon::SQUARES_FOUR, "Installed apps", "");
            ui.horizontal_wrapped(|ui| {
                if theme::button(ui, icon::ARROWS_CLOCKWISE, "Refresh apps").clicked() {
                    self.refresh_apps(ui);
                }
                if theme::check(ui, true, &mut self.manager.system, "Include system").changed() {
                    self.packages.clear();
                    self.refresh_apps(ui);
                }
                ui.label("Include system");
                let single = theme::primary(ui, icon::PACKAGE, "Install APK…").clicked();
                let batch = serials.len() > 1
                    && theme::button(
                        ui,
                        icon::DEVICES,
                        &format!("Install on all {}…", serials.len()),
                    )
                    .clicked();
                if single || batch {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Android package", &["apk"])
                        .pick_file()
                    {
                        let ids = if batch {
                            serials.to_vec()
                        } else {
                            vec![self.serial.clone()]
                        };
                        self.start(ui, "Installing APK…", move |_| {
                            batch_run(&ids, |id| {
                                run(
                                    id,
                                    vec![
                                        "install".into(),
                                        "-r".into(),
                                        path.clone().into_os_string(),
                                    ],
                                )
                            })
                        });
                    }
                }
            });
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 120.0).clamp(160.0, 360.0);
                let hint = format!("{}  Search packages", icon::MAGNIFYING_GLASS);
                ui.add(theme::input(&mut self.app_filter, &hint, width));
                theme::pill(ui, Tone::Neutral, &format!("{} apps", self.packages.len()));
            });
            let mut launch = None;
            let mut selected = None;
            let filter = self.app_filter.to_lowercase();
            ScrollArea::vertical()
                .id_salt("tools-apps")
                .max_height(240.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if self.packages.is_empty() {
                        theme::muted(ui, "Refresh the list to find apps.");
                    }
                    let accent = theme::pal(ui).accent;
                    for package in self
                        .packages
                        .iter()
                        .filter(|package| package.to_lowercase().contains(&filter))
                    {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(icon::ANDROID_LOGO).size(18.0).color(accent));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if theme::button(ui, icon::PLAY, "Launch").clicked() {
                                    launch = Some(package.clone());
                                }
                                if theme::button(ui, icon::PACKAGE, "Manage").clicked() {
                                    selected = Some(package.clone());
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(Label::new(package).truncate());
                                });
                            });
                        });
                    }
                });
            if let Some(package) = selected {
                self.manager.select(package);
            }
            if let Some(package) = launch {
                self.start(ui, "Launching app…", move |serial| {
                    shell(
                        &serial,
                        &format!(
                            "monkey -p {} -c android.intent.category.LAUNCHER 1",
                            shell_quote(&package)
                        ),
                    )
                    .map(JobResult::Message)
                });
            }
        });
        self.manage_ui(ui);
    }

    fn controls_ui(&mut self, ui: &mut Ui, serials: &[String]) {
        self.transfer_ui(ui, serials);
        self.shizuku_ui(ui);
        theme::panel(ui, |ui| {
            theme::section(ui, icon::GAME_CONTROLLER, "Device controls", "");
            let groups: [(&str, &[(&str, &str, &str)]); 4] = [
                (
                    "Navigation",
                    &[
                        (icon::HOUSE, "Home", "3"),
                        (icon::ARROW_LEFT, "Back", "4"),
                        (icon::STACK, "Recent apps", "187"),
                    ],
                ),
                (
                    "Power",
                    &[(icon::SUN, "Wake", "224"), (icon::POWER, "Power", "26")],
                ),
                (
                    "Volume",
                    &[
                        (icon::SPEAKER_HIGH, "Volume +", "24"),
                        (icon::SPEAKER_LOW, "Volume −", "25"),
                        (icon::SPEAKER_SLASH, "Toggle mute", "164"),
                    ],
                ),
                (
                    "System",
                    &[
                        (icon::BELL, "Notifications", "83"),
                        (icon::GEAR, "Settings", "176"),
                    ],
                ),
            ];
            for (group, keys) in groups {
                theme::muted(ui, group);
                ui.horizontal_wrapped(|ui| {
                    for &(glyph, label, keycode) in keys {
                        let key =
                            Button::new(format!("{glyph}  {label}")).min_size(vec2(140.0, 36.0));
                        if ui.add(key).clicked() {
                            self.start(ui, "Sending key…", move |serial| {
                                shell(&serial, &format!("input keyevent {keycode}"))
                                    .map(JobResult::Message)
                            });
                        }
                    }
                });
            }
        });
        if serials.len() > 1 {
            theme::panel(ui, |ui| {
                theme::section(
                    ui,
                    icon::DEVICES,
                    &format!("Send to all {} selected", serials.len()),
                    "",
                );
                ui.horizontal_wrapped(|ui| {
                    for (glyph, label, key) in [
                        (icon::HOUSE, "Home", "3"),
                        (icon::ARROW_LEFT, "Back", "4"),
                        (icon::STACK, "Recent apps", "187"),
                    ] {
                        let button =
                            Button::new(format!("{glyph}  {label}")).min_size(vec2(140.0, 36.0));
                        if ui.add(button).clicked() {
                            let ids = serials.to_vec();
                            self.start(ui, "Sending group key…", move |_| {
                                batch_run(&ids, |id| shell(id, &format!("input keyevent {key}")))
                            });
                        }
                    }
                });
            });
        }
        theme::panel(ui, |ui| {
            theme::section(
                ui,
                icon::CAMERA,
                "Screenshot",
                "Capture the device screen as a PNG file.",
            );
            if theme::primary(ui, icon::CAMERA, "Save screenshot…").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("PNG image", &["png"])
                    .set_file_name("screenshot.png")
                    .save_file()
                {
                    self.start(ui, "Capturing screenshot…", move |serial| {
                        capture_screenshot(&serial, path)
                    });
                }
            }
        });
    }

    fn shell_ui(&mut self, ui: &mut Ui) {
        theme::panel(ui, |ui| {
            theme::section(ui, icon::TERMINAL_WINDOW, "ADB shell", "");
            ui.add(
                egui::TextEdit::multiline(&mut self.shell_command)
                    .font(egui::TextStyle::Monospace)
                    .hint_text("Enter an Android shell command")
                    .margin(egui::Margin::same(10))
                    .desired_width(f32::INFINITY)
                    .desired_rows(4),
            );
            let filled = !self.shell_command.trim().is_empty();
            let run_command = ui
                .add_enabled_ui(filled, |ui| theme::primary(ui, icon::PLAY, "Run command"))
                .inner;
            if run_command.clicked() {
                let command = self.shell_command.clone();
                self.start(ui, "Running shell command…", move |serial| {
                    shell(&serial, &command).map(JobResult::Message)
                });
            }
        });
    }

    fn list_files(&mut self, ui: &Ui, path: String) {
        if !path.starts_with('/') {
            self.output = "Enter an absolute Android path, such as /sdcard.".into();
            return;
        }
        self.start(ui, "Loading files…", move |serial| {
            read_directory(&serial, path, String::new())
        });
    }

    fn start(
        &mut self,
        ui: &Ui,
        label: &str,
        task: impl FnOnce(String) -> TaskResult + Send + 'static,
    ) {
        if self.pending.is_some() || self.serial.is_empty() {
            return;
        }
        let serial = self.serial.clone();
        let ctx = ui.ctx().clone();
        let (sender, receiver) = mpsc::channel();
        self.pending = Some(receiver);
        self.running = label.into();
        thread::spawn(move || {
            let _ = sender.send(task(serial));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        let Some(pending) = &self.pending else { return };
        let result = match pending.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Err("The background task stopped unexpectedly.".into())
            }
        };
        self.pending = None;
        self.running.clear();
        match result {
            Ok(JobResult::Message(message)) => self.output = message,
            Ok(JobResult::Files(path, entries, message)) => {
                self.remote_dir = path;
                self.path_input = self.remote_dir.clone();
                self.output = if message.is_empty() {
                    format!("Loaded {} items from {}.", entries.len(), self.remote_dir)
                } else {
                    message
                };
                self.entries = entries;
                self.selected_file = None;
            }
            Ok(JobResult::Removed(package)) => {
                self.packages.retain(|name| name != &package);
                self.manager.select(String::new());
                self.output = format!("Uninstalled {package} for user 0.");
            }
            Ok(JobResult::Apps(packages)) => {
                self.output = format!("Found {} apps.", packages.len());
                self.packages = packages;
            }
            Err(message) => self.output = message,
        }
        if self.output.len() > 131_072 {
            let boundary = self
                .output
                .char_indices()
                .take_while(|(index, _)| *index < 131_072)
                .last()
                .map_or(0, |(index, _)| index);
            self.output.truncate(boundary);
            self.output.push_str("\n[Output truncated]");
        }
    }
}

#[cfg(debug_assertions)]
impl Actions {
    /// Sample contents for the demo pictures.
    pub fn demo(&mut self, page: usize) {
        self.page = [Page::Files, Page::Apps, Page::Controls, Page::Shell][page];
        self.entries = [("DCIM", true), ("Download", true), ("notes.txt", false)]
            .map(|(name, directory)| RemoteEntry {
                name: name.into(),
                directory,
            })
            .into();
        self.manager.select("com.example.shop".into());
        self.packages = [
            "com.example.shop",
            "com.example.shop.debug",
            "org.sample.notes",
        ]
        .map(String::from)
        .into();
    }
}

fn batch_run(ids: &[String], task: impl Fn(&str) -> Result<String, String> + Sync) -> TaskResult {
    let mut results = Vec::new();
    for chunk in ids.chunks(3) {
        thread::scope(|scope| {
            let workers: Vec<_> = chunk.iter().map(|id| scope.spawn(|| task(id))).collect();
            for (id, worker) in chunk.iter().zip(workers) {
                let message = match worker.join() {
                    Ok(Ok(msg)) => msg,
                    Ok(Err(error)) => format!("Failed: {error}"),
                    Err(_) => "Worker stopped".into(),
                };
                results.push(format!("{id}: {message}"));
            }
        });
    }
    Ok(JobResult::Message(results.join("\n")))
}

fn remote_join(directory: &str, name: &str) -> String {
    format!("{}/{name}", directory.trim_end_matches('/'))
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn shell(serial: &str, command: &str) -> Result<String, String> {
    run(serial, vec!["shell".into(), command.into()])
}

fn run(serial: &str, args: Vec<OsString>) -> Result<String, String> {
    let output = crate::adb::command()
        .args(["-s", serial])
        .args(args)
        .output()
        .map_err(|error| error.to_string())?;
    let message = output_text(&output);
    if output.status.success() {
        Ok(if message.is_empty() {
            "Done.".into()
        } else {
            message
        })
    } else {
        Err(format!("ADB failed ({}).\n{message}", output.status))
    }
}

fn output_text(output: &Output) -> String {
    let mut message = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.stderr.is_empty() {
        if !message.is_empty() && !message.ends_with('\n') {
            message.push('\n');
        }
        message.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    message
}

fn read_directory(serial: &str, path: String, message: String) -> TaskResult {
    let output = crate::adb::command()
        .args([
            "-s",
            serial,
            "shell",
            &format!("ls -1Ap -- {}", shell_quote(&remote_join(&path, ""))),
        ])
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "Could not list {}.\n{}",
            path,
            output_text(&output)
        ));
    }
    let mut entries: Vec<_> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| RemoteEntry {
            name: line.trim_end_matches('/').to_owned(),
            directory: line.ends_with('/'),
        })
        .collect();
    entries.sort_by(|a, b| {
        b.directory
            .cmp(&a.directory)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(JobResult::Files(path, entries, message))
}

fn capture_screenshot(serial: &str, path: PathBuf) -> TaskResult {
    let output = crate::adb::command()
        .args(["-s", serial, "exec-out", "screencap", "-p"])
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() || !output.stdout.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(format!(
            "Screenshot failed.\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    std::fs::write(&path, output.stdout).map_err(|error| error.to_string())?;
    Ok(JobResult::Message(format!(
        "Screenshot saved to {}",
        path.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_keeps_errors_and_continues() {
        let ids = ["one", "two", "three", "four"].map(str::to_string);
        let Ok(JobResult::Message(result)) = batch_run(&ids, |id| {
            if id == "two" {
                Err("offline".into())
            } else {
                Ok("ok".into())
            }
        }) else {
            panic!()
        };
        assert_eq!(result, "one: ok\ntwo: Failed: offline\nthree: ok\nfour: ok");
    }
    #[test]
    fn remote_paths_preserve_spaces_and_quote_shell_metacharacters() {
        assert_eq!(remote_join("/", "file name"), "/file name");
        assert_eq!(
            shell_quote("/sdcard/a'b; $(id)"),
            "'/sdcard/a'\\''b; $(id)'"
        );
    }
}
