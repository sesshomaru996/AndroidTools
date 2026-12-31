use super::{Action, Component, Health};
use crate::{agent_client, control, tool};
use android_device::{bridge, persistent, state};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread,
    time::Duration,
};

const SCRCPY: &str = "/data/local/tmp/ras-component-scrcpy-5.1.jar";
const SHIZUKU: &str = "moe.shizuku.privileged.api";
static NEXT_STAGE: AtomicU64 = AtomicU64::new(1);

pub(super) fn run(
    serial: &str,
    component: Component,
    action: Action,
    selected_apk: Option<&Path>,
    stop: &AtomicBool,
) -> Result<Health, String> {
    checkpoint(stop)?;
    if adb(serial, &["get-state"])? != "device" {
        return Err("Device is no longer online and authorized".into());
    }
    checkpoint(stop)?;
    match component {
        Component::Scrcpy => scrcpy(serial, action, stop),
        Component::Inspector => inspector(serial, action, stop),
        Component::Shizuku => shizuku(serial, action),
        Component::Agent => {
            agent_client::with_device(serial, || agent(serial, action, selected_apk, stop))
        }
    }
}

fn checkpoint(stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        Err("Cancelled".into())
    } else {
        Ok(())
    }
}

fn adb(serial: &str, args: &[&str]) -> Result<String, String> {
    bridge::adb(serial, args).map(|output| String::from_utf8_lossy(&output).trim().to_owned())
}

fn shell(serial: &str, command: &str) -> Result<String, String> {
    adb(serial, &["shell", "-T", command])
}

fn cache_marker(serial: &str) -> PathBuf {
    state::dir(serial).join("scrcpy-component-cache")
}

fn scrcpy_digest() -> Result<String, String> {
    let path = tool("scrcpy-server");
    fs::read(&path)
        .map(|bytes| format!("{:x}", Sha256::digest(bytes)))
        .map_err(|error| {
            format!(
                "Local scrcpy server is unavailable ({}): {error}",
                path.display()
            )
        })
}

pub(crate) fn scrcpy_copy(serial: &str, destination: &str) -> Option<String> {
    if !cache_marker(serial).is_file() {
        return None;
    }
    let digest = scrcpy_digest().ok()?;
    let destination = bridge::shell_quote(destination);
    // Verify the private session copy, not a shared path that can be changed after checking.
    Some(format!("cp {SCRCPY} {destination} && test \"$(sha256sum {destination} | cut -d ' ' -f 1)\" = {digest}"))
}

fn staged_digest(serial: &str) -> Result<String, String> {
    shell(
        serial,
        &format!("if [ -f {SCRCPY} ]; then sha256sum {SCRCPY}; fi"),
    )
    .map(|output| {
        output
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned()
    })
}

fn stage(serial: &str, digest: &str) -> Result<(), String> {
    let id = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
    let temp = format!("{SCRCPY}.{}.{id}.tmp", std::process::id());
    let path = tool("scrcpy-server");
    let path = path.to_str().ok_or("Unsupported scrcpy server path")?;
    let result = adb(serial, &["push", path, &temp]).and_then(|_| {
        shell(serial, &format!("test \"$(sha256sum {temp} | cut -d ' ' -f 1)\" = {digest} && mv -f {temp} {SCRCPY}"))
    });
    if result.is_err() {
        let _ = shell(serial, &format!("rm -f {temp}"));
    }
    result.map(|_| ())
}

fn scrcpy(serial: &str, action: Action, stop: &AtomicBool) -> Result<Health, String> {
    if action == Action::Cleanup {
        shell(serial, &format!("rm -f {SCRCPY}"))?;
        match fs::remove_file(cache_marker(serial)) {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => {
                return Err(format!(
                    "Remote cache removed; local cache marker could not be removed: {error}"
                ))
            }
        }
        return Ok(Health::missing(
            "Managed cache removed. Existing sessions are unchanged.",
        ));
    }
    let digest = scrcpy_digest()?;
    let mut found = staged_digest(serial)?;
    if matches!(action, Action::Setup | Action::Repair) {
        if found != digest || action == Action::Repair {
            stage(serial, &digest)?;
            found = digest.clone();
        }
        fs::create_dir_all(state::dir(serial))
            .and_then(|_| fs::File::create(cache_marker(serial)))
            .map_err(|error| format!("Could not enable the local scrcpy cache: {error}"))?;
    }
    checkpoint(stop)?;
    control::probe(serial, stop)?;
    let detail = if found == digest {
        "5.1 · fresh control handshake passed · staged copy verified"
    } else if found.is_empty() {
        "5.1 · fresh control handshake passed · staged copy not installed"
    } else {
        return Ok(Health::attention(
            "5.1 · default control works · staged copy differs; run Repair",
        ));
    };
    Ok(Health::ready(detail))
}

fn inspector(serial: &str, action: Action, stop: &AtomicBool) -> Result<Health, String> {
    if matches!(action, Action::Stop | Action::Repair | Action::Restart) {
        persistent::stop(serial).map_err(|error| format!("Could not stop inspector: {error}"))?;
    }
    if action == Action::Stop {
        return Ok(Health::missing(
            "Stopped. The next automation session can launch it again.",
        ));
    }
    checkpoint(stop)?;
    let xml = if action == Action::Check {
        match persistent::health(serial) {
            Ok(xml) => xml,
            Err(error) => {
                return Ok(Health::attention(format!(
                    "Not responding: {error}. Run Setup or Repair."
                )))
            }
        }
    } else {
        persistent::snapshot(serial)?
    };
    if !xml.starts_with(b"<?xml") && !xml.starts_with(b"<hierarchy") {
        return Err(
            "Inspector replied without a UI hierarchy. Try Repair or the basic inspector.".into(),
        );
    }
    Ok(Health::ready("Protocol v1 · fresh UI hierarchy received"))
}

fn installed(serial: &str, package: &str) -> Result<bool, String> {
    // pm path may return a nonzero exit status when the package is absent.
    shell(
        serial,
        &format!("pm path --user 0 {package} || test $? -eq 1"),
    )
    .map(|output| output.lines().any(|line| line.starts_with("package:")))
}

fn shizuku(serial: &str, action: Action) -> Result<Health, String> {
    if !installed(serial, SHIZUKU)? {
        return Ok(Health::missing(
            "Optional. Install the Shizuku manager on Android first.",
        ));
    }
    if matches!(action, Action::Setup | Action::Repair) {
        let command = crate::actions::shizuku_starter_command(SHIZUKU)?;
        shell(serial, &command)?;
    }
    let running = !shell(serial, "pidof shizuku_server || test $? -eq 1")?.is_empty();
    Ok(if running {
        Health::ready("Shizuku service is running")
    } else {
        Health::attention("Installed but not running. Open Shizuku on Android, then use Setup.")
    })
}

pub(super) fn default_apk() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let packaged = exe.with_file_name("tools").join("androidtools-agent.apk");
    if packaged.is_file() {
        return Some(packaged);
    }
    let target = exe.ancestors().find(|path| path.ends_with("target"))?;
    let source = target
        .parent()?
        .join("agent/app/build/outputs/apk/debug/app-debug.apk");
    source.is_file().then_some(source)
}

fn install_agent(serial: &str, selected_apk: Option<&Path>) -> Result<(), String> {
    let path = if let Some(path) = selected_apk {
        crate::jobs::verify_package(path, agent_client::PACKAGE)?;
        path.to_owned()
    } else {
        default_apk().ok_or("Agent APK not found. Build the debug agent or select its APK.")?
    };
    let local = path.to_str().ok_or("Unsupported APK path")?;
    let result = adb(serial, &["install", "-r", local])?;
    if result.lines().any(|line| line.trim() == "Success") {
        Ok(())
    } else {
        Err(format!(
            "Agent installation did not report success: {result}"
        ))
    }
}

fn agent(
    serial: &str,
    action: Action,
    selected_apk: Option<&Path>,
    stop: &AtomicBool,
) -> Result<Health, String> {
    let package = agent_client::PACKAGE;
    let present = installed(serial, package)?;
    if action == Action::Uninstall {
        if present {
            adb(serial, &["uninstall", package])?;
            if installed(serial, package)? {
                return Err("Android still reports the agent installed".into());
            }
        }
        return Ok(Health::missing("AndroidTools Agent is not installed"));
    }
    if action == Action::Stop {
        if !present {
            return Ok(Health::missing("AndroidTools Agent is not installed"));
        }
        adb(serial, &["shell", "-T", "am", "force-stop", package])?;
        return Ok(Health::attention(
            "Agent stopped. Use Setup to open it again.",
        ));
    }
    if !present && matches!(action, Action::Check | Action::Restart) {
        return Ok(Health::missing(
            "Optional. Use Setup to install the AndroidTools Agent.",
        ));
    }
    if action == Action::Repair || !present {
        install_agent(serial, selected_apk)?;
    }
    checkpoint(stop)?;
    if action != Action::Check {
        if matches!(action, Action::Restart | Action::Repair) {
            adb(serial, &["shell", "-T", "am", "force-stop", package])?;
        }
        let activity = format!("{package}/.MainActivity");
        let result = adb(serial, &["shell", "-T", "am", "start", "-n", &activity])?;
        if result.lines().any(|line| line.starts_with("Error")) {
            return Err(format!("Could not open agent: {result}"));
        }
    }
    let mut retry = 0;
    let status = loop {
        match agent_client::request_locked(serial, json!({"command":"status"})) {
            Ok(response) => break response["status"].clone(),
            Err(error) if action == Action::Check => {
                return Ok(Health::attention(format!("Installed · {error}")));
            }
            Err(error) if retry >= 4 => return Err(error),
            Err(_) => {
                checkpoint(stop)?;
                retry += 1;
                thread::sleep(Duration::from_millis(250));
            }
        }
    };
    if status["version"] != 1 {
        return Err(
            "Unsupported agent protocol. Install the matching debug APK with Repair.".into(),
        );
    }
    let vpn = status["vpn_state"].as_str().unwrap_or("unknown");
    let mut detail = format!(
        "Protocol v1 · {}",
        status["network"].as_str().unwrap_or("unknown network")
    );
    if let Some(level) = status["battery_percent"].as_i64() {
        detail.push_str(&format!(" · Battery {level}%"));
    }
    if let Some(temp) = status["battery_temperature_c"].as_f64() {
        detail.push_str(&format!(" · {temp:.1} °C"));
    }
    if status["vpn_prepared"] != true {
        return Ok(Health::attention(format!(
            "{detail} · tap Authorize VPN on Android"
        )));
    }
    if matches!(vpn, "error" | "reconnecting") {
        return Ok(Health::attention(format!(
            "{detail} · VPN {vpn}; see Network"
        )));
    }
    Ok(Health::ready(format!("{detail} · VPN {vpn}")))
}
