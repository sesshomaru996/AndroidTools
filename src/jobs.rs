//! Local, restart-readable build records. Only the detached worker writes status.
mod process;
use crate::{artifacts, diagnostics, project};
use serde_json::{Value, json};
use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{env, thread};

const POLL: Duration = Duration::from_millis(150);
const TARGET: &[&str] = &[
    "cwd",
    "module_dir",
    "variant",
    "format",
    "abi",
    "split_abi",
    "universal",
    "check",
    "configuration",
    "dependency",
];

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn hide(_cmd: &mut Command) {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(_cmd, 0x08000000);
}

fn root() -> Result<PathBuf, String> {
    let base = env::var_os("ATOOLS_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("LOCALAPPDATA").map(|v| PathBuf::from(v).join("AndroidTools")))
        .or_else(|| env::var_os("HOME").map(|v| PathBuf::from(v).join(".androidtools")))
        .ok_or("set ATOOLS_HOME to a writable data directory")?;
    let dir = base.join("jobs");
    fs::create_dir_all(&dir).map_err(err)?;
    Ok(dir)
}

fn directory(id: &str) -> Result<PathBuf, String> {
    if id.len() != 33 || !id.starts_with('b') || !id[1..].bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("invalid job id".into());
    }
    let dir = root()?.join(id);
    if !dir.is_dir() {
        return Err(format!("job not found: {id}"));
    }
    Ok(dir)
}

fn read(path: PathBuf) -> Result<Value, String> {
    serde_json::from_slice(&fs::read(path).map_err(err)?).map_err(err)
}

fn save(dir: &Path, state: &Value) -> Result<(), String> {
    let temp = dir.join("status.tmp");
    fs::write(&temp, state.to_string()).map_err(err)?;
    fs::rename(temp, dir.join("status.json")).map_err(err)
}

fn lock(path: PathBuf) -> Result<Option<File>, String> {
    let f = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(err)?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(err(e)),
    }
}

fn active(s: &Value) -> bool {
    matches!(
        s["status"].as_str(),
        Some("queued" | "running" | "verifying")
    )
}

fn status(dir: &Path) -> Result<Value, String> {
    let mut s = read(dir.join("status.json"))?;
    if active(&s) {
        let elapsed = now().saturating_sub(s["created_ms"].as_u64().unwrap_or_default());
        s["elapsed_s"] = json!(elapsed / 1000);
        if elapsed > 10_000
            && let Some(_lock) = lock(dir.join("worker.lock"))?
        {
            s = read(dir.join("status.json"))?;
            if active(&s) {
                s["ok"] = json!(false);
                s["status"] = json!("failed");
                s["error"] = json!("worker exited unexpectedly");
            }
        }
    }
    Ok(s)
}

fn wait(dir: &Path, seconds: u64) -> Result<Value, String> {
    let started = Instant::now();
    loop {
        let s = status(dir)?;
        if !active(&s) || started.elapsed().as_secs() >= seconds {
            return Ok(s);
        }
        thread::sleep(POLL)
    }
}

fn seconds(a: &Value, key: &str, default: u64) -> Result<u64, String> {
    if a[key].is_null() {
        return Ok(default);
    }
    a[key]
        .as_u64()
        .filter(|v| (1..=86400).contains(v))
        .ok_or_else(|| format!("{key} must be 1..86400 seconds"))
}

pub fn build(a: &Value) -> Result<Value, String> {
    let p = project::plan(a)?;
    if a["plan"] == true {
        return Ok(p);
    }
    let timeout = seconds(a, "timeout_s", 1800)?;
    let idle = seconds(a, "idle_timeout_s", 600)?;
    let created = now();
    let id = format!(
        "b{:032x}",
        (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            << 32)
            | u128::from(std::process::id())
    );
    let dir = root()?.join(&id);
    fs::create_dir(&dir).map_err(err)?;
    let mut s = json!({"job":id,"status":"queued","created_ms":created,"timeout_s":timeout,"idle_timeout_s":idle});
    for &key in TARGET {
        if !p[key].is_null() {
            s[key] = p[key].clone()
        }
    }
    fs::write(dir.join("plan.json"), p.to_string()).map_err(err)?;
    save(&dir, &s)?;
    let mut cmd = Command::new(env::current_exe().map_err(err)?);
    hide(&mut cmd);
    // Windows can inherit the CLI's original pipe handles even when worker stdio is nulled.
    // Otherwise a piped caller (e.g. ConvertFrom-Json) cannot see EOF until the build ends.
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        for handle in [
            std::io::stdin().as_raw_handle(),
            std::io::stdout().as_raw_handle(),
            std::io::stderr().as_raw_handle(),
        ] {
            unsafe {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
    let mut child = cmd
        .arg("__worker")
        .arg(&id)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(err)?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    if a["background"] == true {
        return Ok(s);
    }
    wait(&dir, timeout + 60)
}

fn stop(dir: &Path, s: &mut Value, deadline: Instant, idle: bool) -> bool {
    let reason = if dir.join("cancel").exists() {
        "cancelled"
    } else if idle {
        "idle_timeout"
    } else if Instant::now() >= deadline {
        "timeout"
    } else {
        return false;
    };
    s["status"] = json!(reason);
    s["ok"] = json!(false);
    true
}

fn canonical(path: &str) -> String {
    let p = Path::new(path);
    let full = p
        .canonicalize()
        .unwrap_or_else(|_| p.to_owned())
        .to_string_lossy()
        .into_owned();
    if cfg!(windows) {
        full.to_lowercase()
    } else {
        full
    }
}

fn execute(dir: &Path, s: &mut Value) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    let mut p = read(dir.join("plan.json"))?;
    let deadline =
        Instant::now() + Duration::from_secs(s["timeout_s"].as_u64().ok_or("missing timeout")?);
    let slots = env::var("ATOOLS_MAX_BUILDS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(2)
        .clamp(1, 64);
    let cwd = canonical(p["cwd"].as_str().ok_or("plan missing cwd")?);
    let locks = dir.parent().unwrap();
    let key = format!("{:x}.lock", Sha256::digest(cwd));
    let (_project, _slot) = 'queue: loop {
        if stop(dir, s, deadline, false) {
            return Ok(());
        }
        if let Some(worktree) = lock(locks.join(&key))? {
            for i in 0..slots {
                if let Some(slot) = lock(locks.join(format!("slot-{i}.lock")))? {
                    break 'queue (worktree, slot);
                }
            }
        }
        thread::sleep(POLL)
    };
    p["started_ms"] = json!(now());
    s["started_ms"] = p["started_ms"].clone();
    s["status"] = json!("running");
    save(dir, s)?;
    process::run(dir, &p, s, deadline)?;
    if p["performance"] == true {
        s["performance"] = crate::performance::report(&p);
    }
    let log = dir.join("build.log");
    if s["ok"] == true && p["check"].is_null() {
        let mut verifying = s.clone();
        verifying["status"] = json!("verifying");
        verifying.as_object_mut().unwrap().remove("ok");
        save(dir, &verifying)?;
        let result = artifacts::verify_build(&p)
            .unwrap_or_else(|e| json!({"ok":false, "error":diagnostics::redact(&e)}));
        if result["ok"] != true {
            s["ok"] = json!(false);
            s["status"] = json!("verification_failed")
        }
        s["verification"] = result;
    }
    s["diagnostics"] = diagnostics::logs(&log, &json!({"limit":5}), None)?;
    Ok(())
}

pub fn worker(a: &Value) -> Result<Value, String> {
    let dir = directory(a["job"].as_str().ok_or("missing job")?)?;
    let _lease = lock(dir.join("worker.lock"))?.ok_or("worker active")?;
    let mut s = read(dir.join("status.json"))?;
    if s["status"] != "queued" {
        return Err("job already started".into());
    }
    if let Err(e) = execute(&dir, &mut s) {
        s["ok"] = json!(false);
        s["status"] = json!("failed");
        s["error"] = json!(diagnostics::redact(&e));
    }
    let end = now();
    s["finished_ms"] = json!(end);
    s["elapsed_s"] = json!(end.saturating_sub(s["created_ms"].as_u64().unwrap_or(end)) / 1000);
    save(&dir, &s)?;
    Ok(s)
}

pub fn job(a: &Value) -> Result<Value, String> {
    if a["action"] == "list" {
        return history(a);
    }
    let dir = directory(a["job"].as_str().ok_or("missing job")?)?;
    match a["action"].as_str().unwrap_or("status") {
        "status" => status(&dir),
        "wait" => wait(&dir, seconds(a, "timeout_s", 30)?),
        "cancel" => {
            let s = status(&dir)?;
            if s["status"] == "running" || s["status"] == "queued" {
                File::create(dir.join("cancel")).map_err(err)?;
                return wait(&dir, 3);
            }
            Ok(s)
        }
        _ => Err("job action must be status, wait, cancel or list".into()),
    }
}

fn records() -> Result<Vec<PathBuf>, String> {
    let mut dirs: Vec<_> = fs::read_dir(root()?)
        .map_err(err)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join("status.json").is_file())
        .collect();
    dirs.sort_unstable_by(|a, b| b.cmp(a));
    Ok(dirs)
}

fn comparable(a: &Value, b: &Value) -> bool {
    TARGET.iter().all(|k| a[*k] == b[*k])
}

pub fn logs(a: &Value) -> Result<Value, String> {
    let dir = directory(a["job"].as_str().ok_or("missing job")?)?;
    let current = status(&dir)?;
    let mut previous = None;
    if let Some(since) = a["since"].as_str() {
        let old = if since == "previous" {
            records()?
                .into_iter()
                .find(|p| {
                    p < &dir
                        && status(p).is_ok_and(|s| {
                            !active(&s) && comparable(&s, &current) && s["exit_code"].is_number()
                        })
                })
                .ok_or("no comparable previous build")?
        } else {
            let old = directory(since)?;
            if !comparable(&current, &status(&old)?) {
                return Err("incompatible worktree, module or target".into());
            }
            old
        };
        previous = Some(old.join("build.log"))
    }
    let mut data = diagnostics::logs(&dir.join("build.log"), a, previous.as_deref())?;
    data["job"] = a["job"].clone();
    if let Some(old) = previous {
        data["since"] = json!(
            old.parent()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
        )
    }
    Ok(data)
}

pub fn history(a: &Value) -> Result<Value, String> {
    if a["action"] == "compare" {
        let mut query = a.clone();
        if query["since"].is_null() {
            query["since"] = json!("previous")
        }
        return logs(&query);
    }
    let project = a["project"].as_str().map(canonical);
    let limit = a["limit"].as_u64().unwrap_or(10).clamp(1, 100) as usize;
    let mut jobs = Vec::new();
    for dir in records()? {
        let Ok(s) = status(&dir) else { continue };
        if let Some(ref filter) = project
            && !Path::new(&canonical(s["cwd"].as_str().unwrap_or_default())).starts_with(filter)
        {
            continue;
        }
        let mut brief = json!({});
        for key in [
            "job",
            "status",
            "cwd",
            "variant",
            "check",
            "format",
            "abi",
            "created_ms",
            "elapsed_s",
            "task",
        ] {
            if !s[key].is_null() {
                brief[key] = s[key].clone()
            }
        }
        jobs.push(brief);
        if jobs.len() >= limit {
            break;
        }
    }
    Ok(json!({"jobs":jobs}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_paths_and_incompatible_targets() {
        assert!(directory("../elsewhere").is_err());
        assert!(!comparable(
            &json!({"variant":"release"}),
            &json!({"variant":"debug"})
        ));
        assert!(!comparable(
            &json!({"cwd":"worktree1"}),
            &json!({"cwd":"worktree2"})
        ));
    }

    #[test]
    fn lock_released_after_drop() {
        let path = env::temp_dir().join(format!("atools-lock-{}-{}", std::process::id(), now()));
        let lease = lock(path.clone()).unwrap().unwrap();
        assert!(lock(path.clone()).unwrap().is_none());
        drop(lease);
        assert!(lock(path.clone()).unwrap().is_some());
        fs::remove_file(path).unwrap();
    }

    #[test]
    #[ignore = "subprocess fixture for watchdog test"]
    fn slow_task() {
        println!("> Task :app:compileDebugKotlin");
        thread::sleep(Duration::from_secs(8));
    }

    #[test]
    fn watchdog_and_cancellation() {
        let dir = env::temp_dir().join(format!("atools-task-{}-{}", std::process::id(), now()));
        fs::create_dir(&dir).unwrap();
        let p = json!({
            "cwd":dir,
            "program":env::current_exe().unwrap(),
            "args":["--ignored","--exact","jobs::tests::slow_task","--nocapture"]
        });
        for reason in ["timeout", "idle_timeout", "cancelled"] {
            let mut s =
                json!({"status":"running","idle_timeout_s":if reason=="idle_timeout" {1} else {4}});
            if reason == "cancelled" {
                File::create(dir.join("cancel")).unwrap();
            }
            let deadline =
                Instant::now() + Duration::from_secs(if reason == "timeout" { 1 } else { 4 });
            process::run(&dir, &p, &mut s, deadline).unwrap();
            assert_eq!(s["status"], reason);
            assert_eq!(s["ok"], false);
            if reason != "cancelled" {
                assert_eq!(s["task"], ":app:compileDebugKotlin");
            }
        }
        for name in ["cancel", "status.json", "build.log"] {
            let _ = fs::remove_file(dir.join(name));
        }
        fs::remove_dir(dir).unwrap();
    }
}
