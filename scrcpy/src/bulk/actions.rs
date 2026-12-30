use crate::{
    adb, bridge,
    jobs::{self, Jobs, Step},
    macros,
};
use eframe::egui::{self, Ui};
use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) fn output_folder(base: &Path) -> Result<PathBuf, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis();
    let path = base.join(format!("Batch-{stamp}"));
    std::fs::create_dir(&path).map_err(|e| e.to_string())?;
    Ok(path)
}
pub(super) fn filename(index: usize, id: &str) -> String {
    let name: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(100)
        .collect();
    format!("{:02}_{name}", index + 1)
}
fn adb_run(id: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = android_tools::bounded_output(adb::command().args(["-s", id]).args(args), 180)?;
    if !out.status.success() {
        return Err(format!(
            "{} {}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        )
        .trim()
        .to_owned());
    }
    Ok(out.stdout)
}
pub(super) fn shell(cmd: String) -> Step {
    Step::new("Android", move |id| {
        let bytes = adb_run(id, &["shell", &cmd])?;
        let out = String::from_utf8_lossy(&bytes).trim().to_owned();
        if out.starts_with("Failure") || out.starts_with("Error:") {
            return Err(out);
        }
        Ok(out)
    })
}
fn package_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name.split('.').all(|part| {
            part.starts_with(|c: char| c.is_ascii_alphabetic())
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

#[derive(Default)]
pub(super) struct Actions {
    package: String,
    remote: String,
    command: String,
    brightness: u8,
    volume: u8,
    key: u16,
    pending: Option<(String, Vec<String>, Step)>,
    error: String,
}
impl Actions {
    fn confirm(&mut self, label: impl Into<String>, targets: &[String], step: Step) {
        self.pending = Some((label.into(), targets.to_vec(), step));
    }
    pub(super) fn ui(
        &mut self,
        ui: &mut Ui,
        targets: &[String],
        jobs: &mut Jobs,
        macros: &mut macros::Macros,
    ) -> bool {
        let mut action = None;
        if let Some((title, ids, _)) = &self.pending {
            ui.heading(format!("{title} on {} device(s)?", ids.len()));
            ui.label(ids.join(" · "));
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Changes may be irreversible. Check the targets before running.",
            );
            let valid = ids == targets;
            if !valid {
                ui.label("Selection changed. Cancel and review again.");
            }
            if ui
                .add_enabled(valid, egui::Button::new("Confirm and run"))
                .clicked()
            {
                let (label, ids, step) = self.pending.take().unwrap();
                return jobs.enqueue(label, ids, vec![step], false);
            }
            if ui.button("Cancel").clicked() {
                self.pending = None;
            }
            return false;
        }
        ui.heading("Apps");
        ui.add(egui::TextEdit::singleline(&mut self.package).hint_text("com.example.app"));
        let package = self.package.trim().to_owned();
        ui.add_enabled_ui(package_valid(&package), |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Launch").clicked() {
                    macros.record(macros::Step::Launch {
                        package: package.clone(),
                    });
                    action = Some(("Launch", jobs::launch_step(package.clone())));
                }
                if ui.button("Force stop").clicked() {
                    action = Some(("Force stop", shell(format!("am force-stop {package}"))));
                }
                if ui.button("Clear data…").clicked() {
                    self.confirm(
                        format!("Clear data for {package}"),
                        targets,
                        shell(format!("pm clear {package}")),
                    );
                }
                if ui.button("Uninstall…").clicked() {
                    self.confirm(
                        format!("Uninstall {package}"),
                        targets,
                        shell(format!("pm uninstall {package}")),
                    );
                }
            })
        });
        ui.separator();
        ui.heading("System");
        ui.horizontal_wrapped(|ui| {
            for (label, cmd) in [
                ("Wake", "input keyevent 224"),
                ("Sleep", "input keyevent 223"),
                ("Settings", "am start -a android.settings.SETTINGS"),
                (
                    "Rotate",
                    "wm user-rotation lock $((($(settings get system user_rotation)+1)%4))",
                ),
                ("Auto-rotate", "wm user-rotation free"),
            ] {
                if ui.button(label).clicked() {
                    action = Some((label, shell(cmd.into())));
                }
            }
            if ui.button("Reboot…").clicked() {
                self.confirm(
                    "Reboot",
                    targets,
                    Step::new("Reboot", |id| {
                        adb_run(id, &["reboot"]).map(|_| "Reboot requested".into())
                    }),
                );
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Slider::new(&mut self.brightness, 1..=255).text("Brightness"));
            if ui.button("Set brightness").clicked() {
                action = Some((
                    "Brightness",
                    shell(format!(
                        "settings put system screen_brightness {}",
                        self.brightness
                    )),
                ));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Slider::new(&mut self.volume, 0..=15).text("Media volume"));
            if ui.button("Set volume").clicked() {
                action = Some((
                    "Volume",
                    shell(format!(
                        "cmd media_session volume --stream 3 --set {}",
                        self.volume
                    )),
                ));
            }
            ui.add(egui::DragValue::new(&mut self.key).range(0..=999));
            if ui.button("Send keycode").clicked() {
                macros.record_input(&crate::control::Input::KeyPress(self.key));
                action = Some(("Key", shell(format!("input keyevent {}", self.key))));
            }
        });
        ui.separator();
        ui.heading("Files & diagnostics");
        ui.label("Android path (full path for pull; destination directory for push)");
        ui.text_edit_singleline(&mut self.remote);
        let remote = self.remote.trim().to_owned();
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(remote.starts_with('/') && !remote.contains('\0'), |ui| {
                for (label, folder) in [("Push file…", false), ("Push folder…", true)] {
                    if ui.button(label).clicked() {
                        let dialog = rfd::FileDialog::new();
                        if let Some(path) = if folder {
                            dialog.pick_folder()
                        } else {
                            dialog.pick_file()
                        } {
                            let remote = remote.clone();
                            self.confirm(
                                format!(
                                    "Push {} to {remote} (may overwrite files)",
                                    path.display()
                                ),
                                targets,
                                Step::new("Push", move |id| {
                                    adb_run(
                                        id,
                                        &[
                                            "push",
                                            path.to_str().ok_or("Unsupported path")?,
                                            &remote,
                                        ],
                                    )
                                    .map(|_| "Pushed".into())
                                }),
                            );
                        }
                    }
                }
                if ui.button("Pull…").clicked() {
                    action = self.collect("Pull", targets);
                }
            });
            if ui.button("Logcat…").clicked() {
                action = self.collect("Logcat", targets);
            }
            if ui.button("Device info…").clicked() {
                action = self.collect("Device info", targets);
            }
        });
        ui.add(
            egui::TextEdit::multiline(&mut self.command)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .hint_text("Android shell command (no adb shell prefix)"),
        );
        if ui
            .add_enabled(
                !self.command.trim().is_empty(),
                egui::Button::new("Run shell…"),
            )
            .clicked()
        {
            self.confirm(
                format!("Run shell: {}", self.command),
                targets,
                shell(self.command.clone()),
            );
        }
        if !self.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.error);
        }
        action.is_some_and(|(title, step)| jobs.enqueue(title, targets.to_vec(), vec![step], false))
    }
    fn collect(&mut self, kind: &'static str, targets: &[String]) -> Option<(&'static str, Step)> {
        let base = rfd::FileDialog::new().pick_folder()?;
        let folder = match output_folder(&base) {
            Ok(path) => path,
            Err(e) => {
                self.error = e;
                return None;
            }
        };
        let remote = self.remote.trim().to_owned();
        let ids = targets.to_vec();
        Some((
            kind,
            Step::new(kind, move |id| {
                let dir = folder.join(filename(
                    ids.iter().position(|x| x == id).ok_or("Unknown device")?,
                    id,
                ));
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                if kind == "Pull" {
                    adb_run(
                        id,
                        &["pull", &remote, dir.to_str().ok_or("Unsupported path")?],
                    )?;
                } else {
                    let bytes = if kind == "Logcat" {
                        adb_run(id, &["logcat", "-d", "-t", "1000"])?
                    } else {
                        adb_run(id, &["shell", "getprop"])?
                    };
                    std::fs::write(dir.join(format!("{kind}.txt")), bytes)
                        .map_err(|e| e.to_string())?;
                }
                Ok(dir.display().to_string())
            }),
        ))
    }
}

pub(super) type Picture = (String, egui::ColorImage);
pub(super) fn capture(
    base: &Path,
    ids: Vec<String>,
    tx: std::sync::mpsc::Sender<Picture>,
) -> Result<Step, String> {
    let folder = output_folder(base)?;
    Ok(Step::new("Screenshot", move |id| {
        let path = folder.join(format!(
            "{}.png",
            filename(
                ids.iter().position(|x| x == id).ok_or("Unknown device")?,
                id
            )
        ));
        let data = bridge::adb(id, &["exec-out", "screencap", "-p"])?;
        let picture = image::load_from_memory_with_format(&data, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        std::fs::write(&path, &data).map_err(|e| e.to_string())?;
        let thumb = picture.thumbnail(540, 1080).to_rgba8();
        let _ = tx.send((
            id.to_owned(),
            egui::ColorImage::from_rgba_unmultiplied(
                [thumb.width() as usize, thumb.height() as usize],
                &thumb,
            ),
        ));
        Ok(path.display().to_string())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn package_arguments_are_not_shell_expressions() {
        assert!(package_valid("com.test.app_1"));
        for bad in ["", "foo;reboot", "app \n", "-k", "foo..bar", "foo.$(cmd)"] {
            assert!(!package_valid(bad))
        }
    }
    #[test]
    fn paths_are_safe_and_unique() {
        assert_ne!(filename(1, "a:b"), filename(2, "a/b"));
        assert!(!filename(0, "../a").contains('/'));
    }
}
