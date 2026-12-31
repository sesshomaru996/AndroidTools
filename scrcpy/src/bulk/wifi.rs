use crate::{
    adb::Device,
    bridge,
    jobs::{Jobs, Step},
    wall::wireless,
};
use eframe::egui::{self, Button, Context, Id, TextEdit, Ui};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Wifi {
    ssid: String,
    password: String,
    wpa3: bool,
    password_id: Option<Id>,
}

impl Wifi {
    pub(super) fn ui(&mut self, ui: &mut Ui, devices: &[Device], jobs: &mut Jobs) -> bool {
        let targets = online_targets(devices);
        ui.label("Network name (SSID)");
        ui.add(TextEdit::singleline(&mut self.ssid));
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.wpa3, false, "WPA2-Personal");
            ui.selectable_value(&mut self.wpa3, true, "WPA3-Personal");
        });
        ui.label("Password");
        let field = ui.add(TextEdit::singleline(&mut self.password).password(true));
        self.password_id = Some(field.id);

        ui.collapsing(format!("{} online device(s)", targets.len()), |ui| {
            for device in &targets {
                ui.label(&device.serial);
            }
        });
        if targets.iter().any(|device| wireless(device)) {
            ui.small("Switching networks may disconnect wireless ADB. Use USB to keep control and verify the switch.");
        }
        let validation = validate(&self.ssid, &self.password, self.wpa3);
        if let Err(message) = validation {
            if !self.ssid.is_empty() && !self.password.is_empty() {
                ui.small(message);
            }
        }
        if !ui
            .add_enabled(
                validation.is_ok() && !targets.is_empty(),
                Button::new("Connect all online devices"),
            )
            .clicked()
        {
            return false;
        }

        let security = if self.wpa3 { "wpa3" } else { "wpa2" };
        let ssid = self.ssid.clone();
        // Send credentials through ADB stdin, not the host process arguments.
        let script = format!(
            "cmd wifi connect-network {} {security} {}",
            bridge::shell_quote(&ssid),
            bridge::shell_quote(&self.password)
        );
        self.clear_password(ui.ctx());
        let step = Step::cancellable("Join Wi-Fi", move |serial, stop| {
            connect(serial, &ssid, &script, stop)
        });
        jobs.enqueue(
            "Quick Wi-Fi",
            targets.iter().map(|device| device.serial.clone()).collect(),
            vec![step],
            false,
        )
    }

    pub(super) fn clear_password(&mut self, ctx: &Context) {
        self.password.clear();
        if let Some(id) = self.password_id.take() {
            TextEdit::store_state(ctx, id, egui::text_edit::TextEditState::default());
        }
    }
}

fn online_targets(devices: &[Device]) -> Vec<&Device> {
    let mut online: Vec<_> = devices.iter().filter(|d| d.state == "device").collect();
    online.sort_by_key(|d| (wireless(d), &d.serial));
    let mut seen = HashSet::new();
    online.retain(|d| {
        let identity = if d.identity.is_empty() {
            &d.serial
        } else {
            &d.identity
        };
        seen.insert(identity)
    });
    online
}

fn validate(ssid: &str, password: &str, wpa3: bool) -> Result<(), &'static str> {
    if ssid.is_empty() || ssid.len() > 32 || ssid.chars().any(char::is_control) {
        return Err("Enter an SSID of 1–32 bytes with no control characters.");
    }
    let minimum = if wpa3 { 1 } else { 8 };
    if !(minimum..=63).contains(&password.len()) || password.chars().any(char::is_control) {
        return Err(if wpa3 {
            "Enter a WPA3 password of 1–63 bytes with no control characters."
        } else {
            "Enter a WPA2 passphrase of 8–63 bytes with no control characters."
        });
    }
    Ok(())
}

fn status(serial: &str) -> Result<String, String> {
    let output = bridge::adb(serial, &["shell", "cmd wifi status"])?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

fn connected_to(output: &str, ssid: &str) -> bool {
    let expected = format!("\"{ssid}\"");
    output
        .lines()
        .filter_map(|line| line.strip_prefix("Wifi is connected to "))
        .any(|name| name == expected)
}

fn cancelled(stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    Ok(())
}

fn connect(serial: &str, ssid: &str, script: &str, stop: &AtomicBool) -> Result<String, String> {
    const STATUS_UNAVAILABLE: &str =
        "Cannot read Wi-Fi status. Check that the device is online and supports ADB Wi-Fi commands.";
    const LOST_ADB: &str =
        "Could not verify the switch: ADB stopped responding. Check the phone via USB or reconnect wireless debugging.";

    let mut current = status(serial).map_err(|_| STATUS_UNAVAILABLE)?;
    if connected_to(&current, ssid) {
        return Ok("Already connected".into());
    }
    if current.lines().any(|line| line == "Wifi is disabled") {
        cancelled(stop)?;
        bridge::adb(serial, &["shell", "cmd wifi set-wifi-enabled enabled"])
            .map_err(|_| "Could not turn on Wi-Fi on this device.")?;
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            cancelled(stop)?;
            current = status(serial).map_err(|_| STATUS_UNAVAILABLE)?;
            if current.lines().any(|line| line == "Wifi is enabled") {
                break;
            }
            if Instant::now() >= deadline {
                return Err("Wi-Fi did not turn on.".into());
            }
            thread::sleep(Duration::from_millis(500));
        }
    } else if !current.lines().any(|line| line == "Wifi is enabled") {
        return Err(STATUS_UNAVAILABLE.into());
    }

    cancelled(stop)?;
    let rejected = match bridge::input(serial, script) {
        Ok(output) => String::from_utf8_lossy(&output)
            .lines()
            .any(|line| line.trim() == "Connection failed"),
        // Never surface raw command output: Android errors could include submitted values.
        Err(_) => {
            return match status(serial) {
                Ok(output) if connected_to(&output, ssid) => Ok("Connected".into()),
                Ok(_) => Err("Android rejected the Wi-Fi command or does not support it.".into()),
                Err(_) => Err(LOST_ADB.into()),
            };
        }
    };
    if rejected {
        return Err("Android rejected the connection request. Verify the network settings.".into());
    }

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cancelled(stop)?;
        let output = status(serial).map_err(|_| LOST_ADB)?;
        if connected_to(&output, ssid) {
            return Ok("Connected".into());
        }
        if Instant::now() >= deadline {
            return Err(
                "Not connected to the requested Wi-Fi. Check signal, security type and password."
                    .into(),
            );
        }
        thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_targets_include_all_online_devices_once_and_prefer_usb() {
        let device = |serial: &str, identity: &str, state: &str| Device {
            serial: serial.into(),
            identity: identity.into(),
            state: state.into(),
            model: String::new(),
            brand: String::new(),
            android: String::new(),
            ip: String::new(),
            battery: String::new(),
        };
        let devices = [
            device("192.0.2.1:5555", "phone-a", "device"),
            device("phone-a", "phone-a", "device"),
            device("phone-b", "phone-b", "unauthorized"),
            device("192.0.2.2:5555", "phone-c", "device"),
            device("phone-c", "phone-c", "offline"),
        ];
        let targets = online_targets(&devices);
        assert_eq!(targets, [&devices[1], &devices[3]]);
    }

    #[test]
    fn wifi_status_requires_an_exact_ssid() {
        let output = "Wifi is enabled\r\nWifi is connected to \" Café 'home' \"\r\n";
        assert!(connected_to(output, " Café 'home' "));
        assert!(!connected_to(output, "Café 'home'"));
        assert!(!connected_to(output, " Café "));
        assert!(!connected_to("Wifi is not connected", " Café 'home' "));
    }
}
