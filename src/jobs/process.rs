use super::*;
use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};

#[cfg(windows)]
mod tree {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Child;
    use windows_sys::Win32::System::JobObjects::*;

    // Only the newly launched process and its descendants, never a shared, pre-existing daemon.
    pub struct Tree(OwnedHandle);

    impl Tree {
        pub fn attach(child: &Child) -> std::io::Result<Self> {
            unsafe {
                let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if raw.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let job = Self(OwnedHandle::from_raw_handle(raw));
                if AssignProcessToJobObject(raw, child.as_raw_handle()) == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                job.guard(true)?;
                Ok(job)
            }
        }

        // Kill an orphaned build on worker crash; let reusable daemons live after normal exit.
        pub fn guard(&self, enabled: bool) -> std::io::Result<()> {
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            if enabled {
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            }
            unsafe {
                if SetInformationJobObject(
                    self.0.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    size_of_val(&info) as u32,
                ) == 0
                {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        }
    }
}

pub(super) fn run(
    dir: &Path,
    p: &Value,
    state: &mut Value,
    deadline: Instant,
) -> Result<(), String> {
    let mut cmd = Command::new(p["program"].as_str().ok_or("plan missing program")?);
    for arg in p["args"].as_array().ok_or("plan missing args")? {
        cmd.arg(arg.as_str().ok_or("non-string build argument")?);
    }
    for (field, key) in [("sdk_dir", "ANDROID_HOME"), ("java_home", "JAVA_HOME")] {
        if let Some(path) = p[field].as_str().filter(|s| Path::new(s).is_dir())
            && (key == "JAVA_HOME" || env::var_os(key).is_none())
        {
            cmd.env(key, path);
        }
    }
    let mut log = File::create(dir.join("build.log")).map_err(err)?;
    let (rx, tx) = std::io::pipe().map_err(err)?;
    cmd.current_dir(p["cwd"].as_str().ok_or("missing cwd")?)
        .stdin(Stdio::null())
        .stdout(tx.try_clone().map_err(err)?)
        .stderr(tx);
    hide(&mut cmd);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn().map_err(err)?;
    drop(cmd);
    #[cfg(windows)]
    let tree = tree::Tree::attach(&child)
        .map(Some)
        .or_else(|e| {
            if child.try_wait()?.is_some() {
                Ok(None)
            } else {
                let _ = child.kill();
                Err(e)
            }
        })
        .map_err(err)?;
    let (send, lines) = sync_channel(256);
    thread::spawn(move || {
        for line in BufReader::new(rx).split(b'\n') {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let idle = Duration::from_secs(state["idle_timeout_s"].as_u64().unwrap());
    let mut last_output = Instant::now();
    let mut last_report = last_output;
    let mut eof = false;
    let mut finished = None;
    loop {
        if eof {
            thread::sleep(POLL);
        } else {
            match lines.recv_timeout(POLL) {
                Ok(line) => {
                    last_output = Instant::now();
                    let line = diagnostics::redact(
                        String::from_utf8_lossy(&line.map_err(err)?).trim_end(),
                    );
                    if let Some(task) = line
                        .strip_prefix("> Task ")
                        .and_then(|s| s.split_whitespace().next())
                    {
                        state["task"] = json!(task);
                        state["tasks_seen"] =
                            json!(state["tasks_seen"].as_u64().unwrap_or_default() + 1);
                    }
                    writeln!(log, "{line}").map_err(err)?;
                }
                Err(RecvTimeoutError::Disconnected) => eof = true,
                Err(RecvTimeoutError::Timeout) => (),
            }
        }
        if finished.is_none()
            && let Some(exit) = child.try_wait().map_err(err)?
        {
            finished = Some((exit, Instant::now()));
        }
        if let Some((exit, when)) = finished
            && (eof || when.elapsed() > Duration::from_secs(3))
        {
            #[cfg(windows)]
            if let Some(job) = tree {
                job.guard(false).map_err(err)?;
            }
            if !eof {
                state["log_incomplete"] = json!(true)
            }
            state["exit_code"] = json!(exit.code());
            state["ok"] = json!(exit.success());
            state["status"] = json!(if exit.success() {
                "succeeded"
            } else {
                "failed"
            });
            return Ok(());
        }
        if stop(dir, state, deadline, last_output.elapsed() >= idle) {
            #[cfg(windows)]
            drop(tree);
            #[cfg(unix)]
            unsafe {
                unsafe extern "C" {
                    fn kill(pid: i32, sig: i32) -> i32;
                }
                kill(-(child.id() as i32), 9);
            }
            let _ = child.kill();
            let stopping = Instant::now();
            while child.try_wait().map_err(err)?.is_none() {
                if stopping.elapsed() > Duration::from_secs(2) {
                    return Err("could not confirm termination of build process".into());
                }
                thread::sleep(Duration::from_millis(20));
            }
            return Ok(());
        }
        if last_report.elapsed() >= Duration::from_secs(1) {
            state["idle_s"] = json!(last_output.elapsed().as_secs());
            save(dir, state)?;
            last_report = Instant::now();
        }
    }
}
