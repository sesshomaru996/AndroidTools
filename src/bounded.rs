use std::{
    io::Read,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

pub fn output(cmd: &mut Command, seconds: u64) -> Result<Output, String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", cmd.get_program().to_string_lossy()))?;
    let (tx, rx) = std::sync::mpsc::channel();
    fn drain(
        mut stream: impl Read + Send + 'static,
        tx: std::sync::mpsc::Sender<(bool, std::io::Result<Vec<u8>>)>,
        stdout: bool,
    ) {
        thread::spawn(move || {
            let mut data = Vec::new();
            let result = stream
                .by_ref()
                .take(16 * 1024 * 1024)
                .read_to_end(&mut data)
                .and_then(|_| std::io::copy(&mut stream, &mut std::io::sink()))
                .map(|_| data);
            let _ = tx.send((stdout, result));
        });
    }
    drain(child.stdout.take().unwrap(), tx.clone(), true);
    drain(child.stderr.take().unwrap(), tx, false);
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if start.elapsed() >= Duration::from_secs(seconds) {
            #[cfg(windows)]
            let _ = Command::new("taskkill.exe")
                .args(["/F", "/T", "/PID", &child.id().to_string()])
                .output();
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("command timed out after {seconds}s"));
        }
        thread::sleep(Duration::from_millis(40));
    };
    let mut out = Output {
        status,
        stdout: vec![],
        stderr: vec![],
    };
    for _ in 0..2 {
        let (stdout, result) = rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| "tool left output pipe open")?;
        let bytes = result.map_err(|e| e.to_string())?;
        if stdout {
            out.stdout = bytes
        } else {
            out.stderr = bytes
        }
    }
    Ok(out)
}
