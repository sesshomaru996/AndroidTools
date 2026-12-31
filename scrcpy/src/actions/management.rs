use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{io::Write, process::Stdio};

const SHIZUKU: &str = "moe.shizuku.privileged.api";

#[derive(Default)]
pub(super) struct Manager {
    pub system: bool,
    package: String,
    permission: String,
    confirm: Option<&'static str>,
    destination: String,
    starter: String,
}

impl Manager {
    pub fn select(&mut self, package: String) {
        self.package = package;
        self.permission.clear();
        self.confirm = None;
    }
}

impl Actions {
    pub(super) fn refresh_apps(&mut self, ui: &Ui) {
        let system = self.manager.system;
        self.manager.select(String::new());
        self.start(ui, "Loading apps…", move |serial| {
            let output = shell(
                &serial,
                if system {
                    "pm list packages --user 0"
                } else {
                    "pm list packages -3 --user 0"
                },
            )?;
            let mut packages: Vec<_> = output
                .lines()
                .filter_map(|line| line.trim().strip_prefix("package:").map(str::to_owned))
                .collect();
            packages.sort();
            Ok(JobResult::Apps(packages))
        });
    }

    pub(super) fn manage_ui(&mut self, ui: &mut Ui) {
        let package = self.manager.package.clone();
        if package.is_empty() {
            return;
        }
        theme::panel(ui, |ui| {
            theme::section(ui, icon::PACKAGE, "Manage app", "Android user 0");
            ui.label(&package);
            let mut action = None;
            ui.horizontal_wrapped(|ui| {
                for (glyph, label) in [
                    (icon::GEAR, "Settings"),
                    (icon::STOP, "Force stop"),
                    (icon::PLAY, "Enable"),
                    (icon::POWER, "Disable"),
                    (icon::TRASH, "Clear data"),
                    (icon::TRASH, "Uninstall"),
                ] {
                    if theme::button(ui, glyph, label).clicked() {
                        self.manager.confirm = None;
                        if matches!(label, "Disable" | "Clear data" | "Uninstall") {
                            self.manager.confirm = Some(label)
                        } else {
                            action = Some(label)
                        }
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.add(theme::input(
                    &mut self.manager.permission,
                    "android.permission.CAMERA",
                    280.,
                ));
                let ready = !self.manager.permission.trim().is_empty();
                for label in ["Grant", "Revoke", "Permissions"] {
                    if theme::button_if(ui, ready || label == "Permissions", icon::KEY, label)
                        .clicked()
                    {
                        self.manager.confirm = None;
                        action = Some(label);
                    }
                }
            });
            if let Some(label) = self.manager.confirm {
                let warning = match label {
                    "Disable" => "Disabling system apps can break Android.",
                    "Clear data" => "All local app data will be deleted.",
                    _ => "Removes the app and its data for user 0.",
                };
                theme::banner(
                    ui,
                    Tone::Warn,
                    &format!("{label} {package} on {}? {warning}", self.serial),
                );
                ui.horizontal_wrapped(|ui| {
                    if theme::danger(ui, icon::TRASH, label).clicked() {
                        action = Some(label);
                        self.manager.confirm = None;
                    }
                    if theme::button(ui, icon::X, "Cancel").clicked() {
                        self.manager.confirm = None;
                    }
                });
            }
            if let Some(label) = action {
                let permission = self.manager.permission.trim().to_owned();
                self.start(ui, label, move |serial| {
                    let command = app_command(label, &package, &permission)?;
                    let output = shell(&serial, &command)?;
                    if label == "Uninstall" && output.trim() == "Success" {
                        return Ok(JobResult::Removed(package));
                    }
                    if label == "Permissions" {
                        let permissions = output
                            .lines()
                            .filter(|line| {
                                line.contains("permission.") || line.contains("granted=")
                            })
                            .map(str::trim)
                            .collect::<Vec<_>>()
                            .join("\n");
                        return Ok(JobResult::Message(format!(
                            "{package} • Permissions\n{permissions}"
                        )));
                    }
                    Ok(JobResult::Message(format!("{package} • {label}\n{output}")))
                });
            }
        });
    }

    pub(super) fn shizuku_ui(&mut self, ui: &mut Ui) {
        theme::panel(ui, |ui| {
            theme::section(
                ui,
                icon::TERMINAL_WINDOW,
                "Shizuku / Shizuku Next",
                "Open the manager on Android first. Leave blank for the default package.",
            );
            ui.horizontal_wrapped(|ui| {
                ui.add(theme::input(&mut self.manager.starter, SHIZUKU, 310.));
                if theme::button(ui, icon::PLAY, "Start via ADB").clicked() {
                    let package = self.manager.starter.trim().to_owned();
                    self.start(ui, "Starting Shizuku…", move |serial| {
                        let cmd = starter_command(if package.is_empty() {
                            SHIZUKU
                        } else {
                            &package
                        })?;
                        shell(&serial, &cmd).map(JobResult::Message)
                    });
                }
            });
        });
    }

    pub(super) fn transfer_ui(&mut self, ui: &mut Ui, serials: &[String]) {
        theme::panel(ui, |ui| {
            theme::section(
                ui,
                icon::CLIPBOARD,
                "Clipboard",
                "Text only • Replaces the destination clipboard",
            );
            ui.horizontal_wrapped(|ui| {
                if theme::button(ui, icon::ARROW_RIGHT, "PC → Device").clicked() {
                    self.start(ui, "Sending clipboard…", |serial| {
                        let text = arboard::Clipboard::new()
                            .and_then(|mut c| c.get_text())
                            .map_err(|e| e.to_string())?;
                        send_text(&serial, &text)
                    });
                }
                if theme::button(ui, icon::ARROW_LEFT, "Device → PC").clicked() {
                    self.start(ui, "Reading clipboard…", |serial| {
                        let text = read_text(&serial)?;
                        arboard::Clipboard::new()
                            .and_then(|mut c| c.set_text(text))
                            .map_err(|e| e.to_string())?;
                        Ok(JobResult::Message("Copied text to PC.".into()))
                    });
                }
            });
            if serials.len() > 1 {
                ui.horizontal_wrapped(|ui| {
                    let dst = &mut self.manager.destination;
                    if !serials.contains(dst) || dst == &self.serial {
                        dst.clear()
                    }
                    egui::ComboBox::from_id_salt("clipboard-to")
                        .width(230.)
                        .selected_text(if dst.is_empty() {
                            "Destination device"
                        } else {
                            dst.as_str()
                        })
                        .show_ui(ui, |ui| {
                            for id in serials.iter().filter(|id| *id != &self.serial) {
                                ui.selectable_value(dst, id.clone(), id);
                            }
                        });
                    if theme::button_if(ui, !dst.is_empty(), icon::DEVICES, "Device → Device")
                        .clicked()
                    {
                        let to = dst.clone();
                        self.start(ui, "Transferring clipboard…", move |serial| {
                            send_text(&to, &read_text(&serial)?)
                        });
                    }
                });
            }
        });
    }
}

fn app_command(label: &str, package: &str, permission: &str) -> Result<String, String> {
    let p = shell_quote(package);
    Ok(match label {
        "Settings" => format!(
            "am start --user 0 -a android.settings.APPLICATION_DETAILS_SETTINGS -d package:{p}"
        ),
        "Force stop" => format!("am force-stop --user 0 {p}"),
        "Enable" => format!("pm enable --user 0 {p}"),
        "Disable" => format!("pm disable-user --user 0 {p}"),
        "Clear data" => format!("pm clear --user 0 {p}"),
        "Uninstall" => format!("pm uninstall --user 0 {p}"),
        "Permissions" => format!("dumpsys package {p}"),
        "Grant" | "Revoke" if !permission.is_empty() => format!(
            "pm {} --user 0 {p} {}",
            label.to_ascii_lowercase(),
            shell_quote(permission)
        ),
        _ => return Err("Invalid app action".into()),
    })
}

pub(crate) fn starter_command(package: &str) -> Result<String, String> {
    if !package.contains('.')
        || package.split('.').any(|part| {
            part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
    {
        return Err("Enter the installed manager package name.".into());
    }
    Ok(format!(
        r#"pkg={package}
apk=$(pm path --user 0 "$pkg" | head -n 1)
case "$apk" in package:*) ;; *) echo "Manager not installed: $pkg"; exit 1;; esac
apk=${{apk#package:}}
script="/sdcard/Android/data/$pkg/start.sh"
for bin in "${{apk%/*}}"/lib/*/libshizuku.so; do
    if [ -x "$bin" ]; then exec "$bin"; fi
done
if [ -f "$script" ]; then exec sh "$script"; fi
echo 'Starter not found. Open the manager or run its supplied command in Shell.'
exit 1"#
    ))
}

fn send_text(serial: &str, text: &str) -> TaskResult {
    clipboard(serial, Some(text))?;
    Ok(JobResult::Message(format!("Copied text to {serial}.")))
}

fn read_text(serial: &str) -> Result<String, String> {
    let data = clipboard(serial, None)?;
    let encoded = data
        .lines()
        .find_map(|line| line.strip_prefix("TEXT:"))
        .ok_or("No readable text returned.")?;
    String::from_utf8(
        STANDARD
            .decode(encoded)
            .map_err(|_| "Invalid clipboard response")?,
    )
    .map_err(|_| "Invalid UTF-8".into())
}

fn clipboard(serial: &str, text: Option<&str>) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut jar = exe.with_file_name("tools").join("ras-inspector.jar");
    if !jar.is_file() {
        if let Some(target) = exe.ancestors().find(|p| p.ends_with("target")) {
            jar = target.join("ras-inspector.jar");
        }
    }
    let bytes=std::fs::read(jar).map_err(|_|"Missing ras-inspector.jar. Run scrcpy/scripts/build-inspector.ps1 or use the portable build.")?;
    let encoded_jar = STANDARD.encode(bytes);
    let mode = if text.is_some() { "write" } else { "read" };
    let command = format!(
        r#"set -e
umask 077
jar=$(mktemp /data/local/tmp/ras-clip.XXXXXX)
trap 'rm -f "$jar"' EXIT
IFS= read -r payload
printf %s "$payload" | base64 -d > "$jar"
chmod 400 "$jar"
CLASSPATH="$jar" app_process /system/bin RasClipboard {mode}"#
    );
    let mut child = crate::adb::command()
        .args(["-s", serial, "shell", "-T", &command])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut input = child.stdin.take().unwrap();
    let sent = writeln!(
        input,
        "{}\n{}",
        encoded_jar,
        STANDARD.encode(text.unwrap_or_default())
    );
    drop(input);
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "Clipboard unavailable on {serial}. {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    sent.map_err(|e| e.to_string())?;
    let reply = String::from_utf8_lossy(&output.stdout);
    if text.is_some() && !reply.lines().any(|line| line == "OK") {
        return Err("Clipboard write not acknowledged.".into());
    }
    Ok(reply.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn package_actions_are_scoped() {
        assert_eq!(
            app_command("Uninstall", "a.b", "").unwrap(),
            "pm uninstall --user 0 'a.b'"
        );
        assert_eq!(
            app_command("Disable", "a.b", "").unwrap(),
            "pm disable-user --user 0 'a.b'"
        );
        assert!(app_command("Grant", "a.b", "").is_err());
        assert!(app_command("Revoke", "a.b", "android.permission.CAMERA")
            .unwrap()
            .ends_with("'android.permission.CAMERA'"));
    }
    #[test]
    fn starter_rejects_shell_and_paths() {
        assert!(starter_command("a.b;id").is_err());
        assert!(starter_command("../a.b").is_err());
        assert!(starter_command("org.example.next")
            .unwrap()
            .contains("pkg=org.example.next"));
    }
}
