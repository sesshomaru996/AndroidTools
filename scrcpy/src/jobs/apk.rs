use super::Step;
use crate::adb;
use android_tools::{artifacts::sdk_build_tools, bounded_output};
use std::{
    collections::{HashMap, HashSet},
    env,
    path::{Path, PathBuf},
    process::Command,
    sync::{mpsc, Arc, OnceLock},
    thread,
};

#[derive(Clone, Copy)]
pub struct InstallOptions {
    pub replace: bool,
    pub downgrade: bool,
    pub grant: bool,
    pub launch: bool,
    pub split: bool,
    pub continue_on_error: bool,
}

impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            replace: true,
            downgrade: false,
            grant: false,
            launch: false,
            split: false,
            continue_on_error: false,
        }
    }
}

#[derive(Default)]
pub(super) struct Installer {
    pub(super) apks: Vec<Apk>,
    pub(super) options: InstallOptions,
    pub(super) info: HashMap<String, Result<DeviceInfo, String>>,
    pub(super) notice: Option<Result<String, String>>,
    scan: Option<mpsc::Receiver<Scan>>,
}

enum Scan {
    Apk(PathBuf, Result<Metadata, String>),
    Device(String, Result<DeviceInfo, String>),
}

impl Installer {
    pub(super) fn add(&mut self, paths: Vec<PathBuf>) {
        let mut rejected = 0;
        for path in paths {
            if !is_apk(&path) {
                rejected += 1;
                continue;
            }
            let path = std::path::absolute(&path).unwrap_or(path);
            if self.apks.iter().all(|apk| apk.path != path) {
                self.apks.push(Apk::unchecked(path));
            }
        }
        self.notice =
            (rejected != 0).then(|| Err(format!("Ignored {rejected} file(s): expected .apk.")));
    }

    pub(super) fn scan(&mut self, targets: &[String]) -> bool {
        if let Some(rx) = &self.scan {
            loop {
                match rx.try_recv() {
                    Ok(Scan::Apk(path, metadata)) => {
                        if let Some(apk) = self.apks.iter_mut().find(|apk| apk.path == path) {
                            apk.metadata = Some(metadata);
                        }
                    }
                    Ok(Scan::Device(serial, info)) => {
                        self.info.insert(serial, info);
                    }
                    Err(mpsc::TryRecvError::Empty) => return true,
                    Err(mpsc::TryRecvError::Disconnected) => break,
                }
            }
            self.scan = None;
        }
        let files: Vec<_> = self
            .apks
            .iter()
            .filter(|apk| apk.metadata.is_none())
            .map(|apk| apk.path.clone())
            .collect();
        let devices: Vec<_> = targets
            .iter()
            .filter(|serial| !self.apks.is_empty() && !self.info.contains_key(*serial))
            .cloned()
            .collect();
        if files.is_empty() && devices.is_empty() {
            return false;
        }
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for path in files {
                let metadata = inspect(&path);
                if tx.send(Scan::Apk(path, metadata)).is_err() {
                    return;
                }
            }
            for serial in devices {
                let info = DeviceInfo::read(&serial);
                if tx.send(Scan::Device(serial, info)).is_err() {
                    return;
                }
            }
        });
        self.scan = Some(rx);
        true
    }
}

#[derive(Clone)]
pub(super) struct Apk {
    pub(super) path: PathBuf,
    pub(super) metadata: Option<Result<Metadata, String>>,
}

impl Apk {
    pub(super) fn unchecked(path: PathBuf) -> Self {
        Self {
            path,
            metadata: None,
        }
    }

    pub(super) fn label(&self) -> String {
        self.path
            .file_name()
            .unwrap_or(self.path.as_os_str())
            .to_string_lossy()
            .into_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Metadata {
    pub(super) package: String,
    pub(super) version: String,
    pub(super) version_name: String,
    pub(super) split: Option<String>,
    pub(super) min_sdk: Option<u32>,
    pub(super) abis: Vec<String>,
}

fn is_apk(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("apk"))
}

fn aapt() -> PathBuf {
    let exe = format!("aapt2{}", env::consts::EXE_SUFFIX);
    sdk_build_tools(None).map_or_else(|| PathBuf::from(&exe), |dir| dir.join(&exe))
}

fn inspect(path: &Path) -> Result<Metadata, String> {
    if !is_apk(path) || !path.is_file() {
        return Err("Not a readable APK file".into());
    }
    let mut command = Command::new(aapt());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let output =
        bounded_output(command.args(["dump", "badging"]).arg(path), 15).map_err(|err| {
            format!(
                "Could not run AAPT2. Install Android SDK Build-Tools or put aapt2 on PATH: {err}"
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "AAPT2: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    parse_badging(&String::from_utf8_lossy(&output.stdout))
}

pub fn verify_package(path: &Path, expected: &str) -> Result<(), String> {
    let metadata = inspect(path)?;
    if metadata.package != expected || metadata.split.is_some() {
        return Err(format!("Choose a standalone APK for {expected}."));
    }
    Ok(())
}

fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.strip_prefix(key)?
        .strip_prefix('\'')?
        .split('\'')
        .next()
}

fn parse_badging(text: &str) -> Result<Metadata, String> {
    let attrs = text
        .lines()
        .find_map(|line| line.strip_prefix("package: "))
        .ok_or("No package information in APK")?;
    let attr = |key: &str| {
        attrs
            .split(' ')
            .find_map(|item| field(item, key))
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    Ok(Metadata {
        package: attr("name=").ok_or("Missing APK package name")?,
        version: attr("versionCode=").unwrap_or_default(),
        version_name: attrs
            .split_once(" versionName='")
            .and_then(|(_, after)| after.split('\'').next())
            .unwrap_or_default()
            .into(),
        split: attr("split="),
        min_sdk: text
            .lines()
            .find_map(|line| field(line, "sdkVersion:"))
            .and_then(|sdk| sdk.parse().ok()),
        abis: text
            .lines()
            .find_map(|line| line.strip_prefix("native-code:"))
            .into_iter()
            .flat_map(str::split_whitespace)
            .map(|abi| abi.trim_matches('\'').to_owned())
            .collect(),
    })
}

pub(super) struct DeviceInfo {
    sdk: u32,
    abis: Vec<String>,
}

impl DeviceInfo {
    fn read(serial: &str) -> Result<Self, String> {
        let out = checked(adb::command().args(["-s", serial, "shell", "getprop"]), 8)?;
        let property = |key: &str| {
            out.lines()
                .find_map(|line| {
                    let (property, value) = line.split_once("]: [")?;
                    (property.strip_prefix('[')? == key).then(|| value.trim_end_matches(']'))
                })
                .unwrap_or_default()
        };
        let sdk = property("ro.build.version.sdk")
            .parse()
            .map_err(|_| "Device did not report an SDK level")?;
        let mut abis = property("ro.product.cpu.abilist");
        if abis.is_empty() {
            abis = property("ro.product.cpu.abi");
        }
        Ok(Self {
            sdk,
            abis: abis
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
        })
    }

    pub(super) fn summary(&self) -> String {
        format!("API {} · {}", self.sdk, self.abis.join(", "))
    }

    pub(super) fn compatible(&self, metadata: &[&Metadata]) -> Result<(), String> {
        if let Some(min) = metadata.iter().filter_map(|item| item.min_sdk).max() {
            if self.sdk < min {
                return Err(format!("Requires API {min}; device is API {}", self.sdk));
            }
        }
        let native: Vec<_> = metadata.iter().flat_map(|item| item.abis.iter()).collect();
        if !self.abis.is_empty()
            && !native.is_empty()
            && !native.iter().any(|abi| self.abis.contains(abi))
        {
            return Err(format!(
                "APK native ABIs ({}) do not match device ({})",
                native
                    .into_iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
                self.abis.join(", "),
            ));
        }
        Ok(())
    }
}

fn checked(cmd: &mut Command, seconds: u64) -> Result<String, String> {
    let output = bounded_output(cmd, seconds)?;
    let out = String::from_utf8_lossy(&output.stdout);
    let err = String::from_utf8_lossy(&output.stderr);
    let message = [out.trim(), err.trim()]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    // Include both ADB streams, but don't let tool output overwhelm the report.
    let mut message: String = message.chars().take(4096).collect();
    if !output.status.success() {
        if message.is_empty() {
            message = format!("ADB exited with {}", output.status);
        }
        return Err(message);
    }
    Ok(message)
}

pub(super) fn split_error(apks: &[Apk]) -> Option<String> {
    if apks.len() < 2 {
        return Some("Add a base APK and at least one split APK.".into());
    }
    let known: Vec<_> = apks
        .iter()
        .filter_map(|apk| apk.metadata.as_ref()?.as_ref().ok())
        .collect();
    if let Some(first) = known.first() {
        if known.iter().any(|item| {
            item.package != first.package
                || (!item.version.is_empty()
                    && !first.version.is_empty()
                    && item.version != first.version)
        }) {
            return Some("Split APKs must have the same package and version code.".into());
        }
    }
    let mut seen = HashSet::new();
    if known.iter().any(|item| !seen.insert(item.split.as_deref())) {
        return Some("Split set contains duplicate splits or more than one base APK.".into());
    }
    if known.len() == apks.len() && !seen.contains(&None) {
        return Some("Split set is missing its base APK.".into());
    }
    None
}

fn perform_install(serial: &str, apks: &[Apk], options: InstallOptions) -> Result<String, String> {
    for apk in apks {
        if !is_apk(&apk.path) || !apk.path.is_file() {
            return Err(format!("Not a readable APK file: {}", apk.path.display()));
        }
    }
    if options.split {
        if let Some(message) = split_error(apks) {
            return Err(message);
        }
    } else if apks.iter().any(|apk| {
        apk.metadata
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .is_some_and(|info| info.split.is_some())
    }) {
        return Err("This is a split APK. Install it together with its base in split mode.".into());
    }
    if apks.is_empty() || (!options.split && apks.len() != 1) {
        return Err("Expected one APK for independent installation".into());
    }
    let metadata: Vec<_> = apks
        .iter()
        .filter_map(|apk| apk.metadata.as_ref()?.as_ref().ok())
        .collect();
    // An incomplete set of metadata can miss a matching native ABI in another split.
    if metadata.len() == apks.len() {
        if let Ok(info) = DeviceInfo::read(serial) {
            info.compatible(&metadata)?;
        }
    }
    let mut cmd = adb::command();
    cmd.args([
        "-s",
        serial,
        if options.split {
            "install-multiple"
        } else {
            "install"
        },
    ]);
    cmd.arg(if options.replace { "-r" } else { "-R" });
    if options.downgrade {
        cmd.arg("-d");
    }
    if options.grant {
        cmd.arg("-g");
    }
    for apk in apks {
        cmd.arg(std::path::absolute(&apk.path).map_err(|err| err.to_string())?);
    }
    let text = checked(&mut cmd, 180)?;
    if text.lines().any(|line| line.trim() == "Success") {
        Ok(text)
    } else {
        Err(if text.is_empty() {
            "Installer did not report success".into()
        } else {
            text
        })
    }
}

fn install_apks(apks: Vec<Apk>, options: InstallOptions) -> Step {
    let description = if options.split {
        format!("Install split set ({})", apks.len())
    } else {
        format!(
            "Install {}",
            apks.first().map(Apk::label).unwrap_or_default()
        )
    };
    let snapshot = OnceLock::new();
    Step::new(description, move |serial| {
        let apks = snapshot.get_or_init(|| {
            apks.iter()
                .cloned()
                .map(|mut apk| {
                    // Re-read if necessary for jobs queued with no picker.
                    if apk.metadata.is_none() {
                        apk.metadata = Some(inspect(&apk.path));
                    }
                    apk
                })
                .collect::<Vec<_>>()
        });
        perform_install(serial, apks, options)
    })
}

/// Hold the staged file for as long as installation may need to be retried.
pub fn verified_install(
    path: impl Fn() -> Result<PathBuf, String> + Send + Sync + 'static,
) -> Step {
    let metadata = OnceLock::new();
    Step::new("Install verified APK", move |serial| {
        let path = path()?;
        let apk = metadata.get_or_init(|| Apk {
            metadata: Some(inspect(&path)),
            path,
        });
        perform_install(serial, std::slice::from_ref(apk), InstallOptions::default())
    })
}

fn launch(serial: &str, package: &str) -> Result<String, String> {
    if package.is_empty()
        || !package.as_bytes()[0].is_ascii_alphabetic()
        || !package
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
    {
        return Err("Invalid Android package name".into());
    }
    let resolved = checked(
        adb::command().args([
            "-s",
            serial,
            "shell",
            "cmd",
            "package",
            "resolve-activity",
            "--brief",
            "-a",
            "android.intent.action.MAIN",
            "-c",
            "android.intent.category.LAUNCHER",
            package,
        ]),
        10,
    )?;
    let component = resolved
        .lines()
        .map(str::trim)
        .find(|line| {
            line.split_once('/').is_some_and(|(pkg, class)| {
                pkg == package
                    && !class.is_empty()
                    && class
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'$'))
            })
        })
        .ok_or_else(|| format!("No launcher activity for {package}: {resolved}"))?;
    // ADB passes shell arguments back through the device shell. Keep a literal '$'
    // in inner activity class names from being expanded by that shell.
    let component = format!("'{component}'");
    let result = checked(
        adb::command().args(["-s", serial, "shell", "am", "start", "-W", "-n", &component]),
        30,
    )?;
    if result.lines().any(|line| line.trim() == "Status: ok") {
        Ok(result)
    } else {
        Err(format!(
            "Activity did not report a successful launch: {result}"
        ))
    }
}

pub fn launch_step(package: String) -> Step {
    Step::new(format!("Launch {package}"), move |serial| {
        launch(serial, &package)
    })
}

pub(super) fn install_steps(apks: Vec<Apk>, options: InstallOptions) -> Vec<Step> {
    let mut steps = Vec::new();
    let groups = if options.split {
        vec![apks]
    } else {
        apks.into_iter().map(|apk| vec![apk]).collect()
    };
    for group in groups.into_iter().filter(|group| !group.is_empty()) {
        let launch_apk = group
            .iter()
            .find(|apk| {
                apk.metadata
                    .as_ref()
                    .and_then(|info| info.as_ref().ok())
                    .is_some_and(|info| info.split.is_none())
            })
            .unwrap_or(&group[0])
            .clone();
        steps.push(install_apks(group, options));
        if options.launch {
            let info = Arc::new(OnceLock::new());
            steps.push(
                Step::new(format!("Launch {}", launch_apk.label()), move |serial| {
                    let metadata = info.get_or_init(|| {
                        launch_apk
                            .metadata
                            .clone()
                            .unwrap_or_else(|| inspect(&launch_apk.path))
                    });
                    let metadata = metadata
                        .as_ref()
                        .map_err(|error| format!("Cannot determine launcher package: {error}"))?;
                    launch(serial, &metadata.package)
                })
                .after_previous(),
            );
        }
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_badging_and_checks_device_limits() {
        let text = "package: name='com.example' versionCode='51' versionName='1. 2' split='config.arm64_v8a'\nsdkVersion:'26'\nnative-code: 'arm64-v8a' 'x86_64'";
        let m = parse_badging(text).unwrap();
        assert_eq!(m.package, "com.example");
        assert_eq!(m.version, "51");
        assert_eq!(m.version_name, "1. 2");
        assert_eq!(m.split.as_deref(), Some("config.arm64_v8a"));
        assert_eq!(m.min_sdk, Some(26));

        let mut device = DeviceInfo {
            sdk: 25,
            abis: vec!["arm64-v8a".into()],
        };
        assert!(device.compatible(&[&m]).unwrap_err().contains("API 26"));
        device.sdk = 28;
        assert!(device.compatible(&[&m]).is_ok());
        device.abis = vec!["x86".into()];
        assert!(device
            .compatible(&[&m])
            .unwrap_err()
            .contains("native ABIs"));
    }

    fn file(name: &str, badging: &str) -> Apk {
        Apk {
            path: PathBuf::from(name),
            metadata: Some(parse_badging(badging)),
        }
    }

    #[test]
    fn tests_split_package_version_and_base() {
        let base = file("base.apk", "package: name='a' versionCode='1'");
        let split = file(
            "split.apk",
            "package: name='a' versionCode='1' split='conf.en'",
        );
        let wrong_version = file(
            "wrong.apk",
            "package: name='a' versionCode='2' split='conf.en'",
        );
        let wrong_package = file(
            "wrong.apk",
            "package: name='b' versionCode='1' split='conf.en'",
        );
        assert_eq!(split_error(&[base.clone(), split.clone()]), None);
        assert!(split_error(&[base.clone(), wrong_package])
            .unwrap()
            .contains("same package"));
        assert!(split_error(&[base.clone(), wrong_version])
            .unwrap()
            .contains("same package"));
        assert!(split_error(&[base.clone(), base])
            .unwrap()
            .contains("more than one base"));
        let other_split = file(
            "other.apk",
            "package: name='a' versionCode='1' split='conf.fr'",
        );
        assert!(split_error(&[split, other_split])
            .unwrap()
            .contains("missing its base"));
    }
}
