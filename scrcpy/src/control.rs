use eframe::egui;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const STALE: Duration = Duration::from_millis(750);
const POLL: Duration = Duration::from_millis(30);
const MAX_CLIPBOARD: usize = (1 << 18) - 14;
static NEXT_ID: AtomicU32 = AtomicU32::new(0);
static ACTIVE_WORKERS: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Touch {
        phase: Phase,
        point: [f32; 2],
    },
    Scroll {
        point: [f32; 2],
        delta: [f32; 2],
    },
    Key {
        code: u16,
        pressed: bool,
        repeat: u32,
        meta: u32,
    },
    Text(String),
    TypeText(String),
    Tap {
        point: [f32; 2],
    },
    Swipe {
        from: [f32; 2],
        to: [f32; 2],
        duration_ms: u64,
    },
    KeyPress(u16),
    /// Release captured touches and keys, e.g. on focus loss.
    Release,
}

fn valid_point(point: [f32; 2]) -> bool {
    point.into_iter().all(f32::is_finite)
}

fn validate(input: &Input) -> io::Result<()> {
    let valid = match input {
        Input::Touch { point, .. } | Input::Tap { point } => valid_point(*point),
        Input::Scroll { point, delta } => valid_point(*point) && valid_point(*delta),
        Input::Swipe {
            from,
            to,
            duration_ms,
        } => valid_point(*from) && valid_point(*to) && *duration_ms <= 60_000,
        Input::Text(text) | Input::TypeText(text) => text.len() <= MAX_CLIPBOARD,
        _ => true,
    };
    if valid {
        Ok(())
    } else {
        Err(io::Error::other(
            "Invalid input coordinates, duration, or text length",
        ))
    }
}

struct DeviceState {
    size: Option<[u16; 2]>,
    status: String,
}

struct Target {
    serial: String,
    tx: mpsc::SyncSender<Queued>,
    state: Arc<Mutex<DeviceState>>,
}

struct Queued {
    input: Arc<Input>,
    sent: Instant,
    absolute: Option<[u16; 2]>,
}

pub struct Controller {
    targets: Vec<Target>,
    stop: Arc<AtomicBool>,
    dispatch_lock: Arc<Mutex<()>>,
    ctx: egui::Context,
}

impl Controller {
    pub fn start(master: String, followers: Vec<String>, ctx: egui::Context) -> Self {
        let mut controller = Self {
            targets: Vec::new(),
            stop: Arc::new(AtomicBool::new(false)),
            dispatch_lock: Arc::new(Mutex::new(())),
            ctx,
        };
        for serial in std::iter::once(master).chain(followers) {
            if controller
                .targets
                .iter()
                .any(|target| target.serial == serial)
            {
                continue;
            }
            let (tx, rx) = mpsc::sync_channel(128);
            let state = Arc::new(Mutex::new(DeviceState {
                size: None,
                status: "Connecting control…".into(),
            }));
            controller.targets.push(Target {
                serial: serial.clone(),
                tx,
                state: state.clone(),
            });
            let stop = controller.stop.clone();
            let dispatch_lock = controller.dispatch_lock.clone();
            let ctx = controller.ctx.clone();
            ACTIVE_WORKERS.fetch_add(1, Ordering::AcqRel);
            thread::spawn(move || {
                let _worker = WorkerGuard;
                let result = run_worker(&serial, &rx, &state, &stop, &dispatch_lock, &ctx);
                stop.store(true, Ordering::Release);
                let mut state = state.lock().unwrap();
                state.size = None;
                state.status = match result {
                    Ok(()) if state.status.starts_with("Control: ") => state.status.clone(),
                    Ok(()) => "Stopped".into(),
                    Err(error) => format!("Control: {error}"),
                };
                ctx.request_repaint();
            });
        }
        controller
    }

    pub fn master(&self) -> &str {
        &self.targets[0].serial
    }

    pub fn is_running(&self) -> bool {
        !self.stop.load(Ordering::Acquire)
    }

    pub fn is_ready(&self) -> bool {
        self.is_running()
            && self
                .targets
                .iter()
                .all(|target| target.state.lock().unwrap().size.is_some())
    }

    pub fn status(&self) -> Vec<(String, String)> {
        self.targets
            .iter()
            .map(|target| {
                (
                    target.serial.clone(),
                    target.state.lock().unwrap().status.clone(),
                )
            })
            .collect()
    }

    pub fn display_size(&self, serial: &str) -> Option<[u16; 2]> {
        self.targets
            .iter()
            .find(|target| target.serial == serial)?
            .state
            .lock()
            .unwrap()
            .size
    }

    pub fn dispatch(&self, input: Input) -> bool {
        self.enqueue(input, None)
    }

    pub fn dispatch_absolute(&self, input: Input, source_size: [u16; 2]) -> bool {
        self.enqueue(input, Some(source_size))
    }

    fn enqueue(&self, input: Input, absolute: Option<[u16; 2]>) -> bool {
        let _dispatch = self.dispatch_lock.lock().unwrap();
        if !self.is_ready() || validate(&input).is_err() {
            return false;
        }
        let sent = Instant::now();
        let input = Arc::new(input);
        for (index, target) in self.targets.iter().enumerate() {
            if target
                .tx
                .try_send(Queued {
                    input: input.clone(),
                    sent,
                    absolute: if index == 0 { None } else { absolute },
                })
                .is_err()
            {
                self.stop.store(true, Ordering::Release);
                target.state.lock().unwrap().status = "Control: queue unavailable; stopped".into();
                self.ctx.request_repaint();
                return false;
            }
        }
        true
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

struct WorkerGuard;

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        ACTIVE_WORKERS.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn shutdown() {
    let deadline = Instant::now() + Duration::from_secs(8);
    while ACTIVE_WORKERS.load(Ordering::Acquire) != 0 && Instant::now() < deadline {
        thread::sleep(POLL);
    }
}

/// Send one atomic input operation from a background job.
pub fn send(serial: &str, input: Input) -> Result<(), String> {
    send_batch(serial, [input])
}

/// Reuse the same socket for a sequence of background job inputs.
pub fn send_batch(serial: &str, inputs: impl IntoIterator<Item = Input>) -> Result<(), String> {
    send_batch_inner(serial, inputs, &AtomicBool::new(false)).map_err(|error| error.to_string())
}

pub fn send_cancelled(serial: &str, input: Input, stop: &AtomicBool) -> Result<(), String> {
    send_batch_cancelled(serial, [input], stop)
}

pub fn send_batch_cancelled(
    serial: &str,
    inputs: impl IntoIterator<Item = Input>,
    stop: &AtomicBool,
) -> Result<(), String> {
    send_batch_inner(serial, inputs, stop).map_err(|error| error.to_string())
}

fn check_stop(stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Control stopped",
        ));
    }
    Ok(())
}

fn send_batch_inner(
    serial: &str,
    inputs: impl IntoIterator<Item = Input>,
    stop: &AtomicBool,
) -> io::Result<()> {
    let mut session = None;
    for input in inputs {
        check_stop(stop)?;
        validate(&input)?;
        let session = match &mut session {
            Some(session) => session,
            slot @ None => slot.insert(InputSession::open_inner(serial, stop)?),
        };
        session.send_inner(input)?;
    }
    Ok(())
}

pub struct InputSession<'a> {
    session: Session<'a>,
    _active: WorkerGuard,
    stop: &'a AtomicBool,
    measured: Instant,
}

impl<'a> InputSession<'a> {
    pub fn open(serial: &'a str, stop: &'a AtomicBool) -> Result<Self, String> {
        Self::open_inner(serial, stop).map_err(|error| error.to_string())
    }

    fn open_inner(serial: &'a str, stop: &'a AtomicBool) -> io::Result<Self> {
        check_stop(stop)?;
        ACTIVE_WORKERS.fetch_add(1, Ordering::AcqRel);
        let guard = WorkerGuard;
        let session = Session::open(serial, stop)?;
        check_stop(stop)?;
        Ok(Self {
            session,
            _active: guard,
            stop,
            measured: Instant::now(),
        })
    }

    pub fn send(&mut self, input: Input) -> Result<(), String> {
        self.send_inner(input).map_err(|error| error.to_string())
    }

    fn send_inner(&mut self, input: Input) -> io::Result<()> {
        check_stop(self.stop)?;
        validate(&input)?;
        if matches!(
            input,
            Input::Touch { .. } | Input::Tap { .. } | Input::Swipe { .. } | Input::Scroll { .. }
        ) && self.session.touch.is_none()
            && self.measured.elapsed() >= Duration::from_secs(1)
        {
            self.session.size = display_size(self.session.tunnel.serial, self.stop)?;
            self.measured = Instant::now();
        }
        check_stop(self.stop)?;
        self.session.tunnel.check()?;
        self.session.apply(&input, None, self.stop)?;
        check_stop(self.stop)
    }
}
fn run_worker(
    serial: &str,
    rx: &mpsc::Receiver<Queued>,
    state: &Mutex<DeviceState>,
    stop: &AtomicBool,
    dispatch_lock: &Mutex<()>,
    ctx: &egui::Context,
) -> io::Result<()> {
    let mut session = match Session::open(serial, stop) {
        Ok(session) => session,
        Err(_) if stop.load(Ordering::Acquire) => return Ok(()),
        Err(error) => return Err(error),
    };
    {
        let mut state = state.lock().unwrap();
        state.size = Some(session.size);
        state.status = "Control ready".into();
    }
    ctx.request_repaint();

    thread::scope(|workers| {
        // Display queries can be slow over Wi-Fi. Never make touch/key
        // delivery wait on the metadata channel.
        workers.spawn(|| watch_size(serial, state, stop, ctx));
        let result = deliver(&mut session, rx, state, stop, dispatch_lock);
        // Stop peers before dropping the failed socket and ADB tunnel.
        if stop.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        result
    })
}

fn watch_size(serial: &str, state: &Mutex<DeviceState>, stop: &AtomicBool, ctx: &egui::Context) {
    while !stop.load(Ordering::Acquire) {
        let next = Instant::now() + Duration::from_secs(1);
        while Instant::now() < next && !stop.load(Ordering::Acquire) {
            thread::sleep(POLL);
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
        match display_size(serial, stop) {
            Ok(size) => {
                let mut state = state.lock().unwrap();
                if state.size != Some(size) {
                    state.size = Some(size);
                    ctx.request_repaint();
                }
            }
            Err(error) => {
                if !stop.swap(true, Ordering::AcqRel) {
                    let mut state = state.lock().unwrap();
                    state.size = None;
                    state.status = format!("Control: {error}");
                    ctx.request_repaint();
                }
                break;
            }
        }
    }
}

fn deliver(
    session: &mut Session<'_>,
    rx: &mpsc::Receiver<Queued>,
    state: &Mutex<DeviceState>,
    stop: &AtomicBool,
    dispatch_lock: &Mutex<()>,
) -> io::Result<()> {
    while !stop.load(Ordering::Acquire) {
        session.tunnel.check()?;
        let event = match rx.recv_timeout(POLL) {
            Ok(event) => event,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        };
        // Do not send any part of this fanout until enqueue has
        // succeeded for every target.
        drop(dispatch_lock.lock().unwrap());
        if stop.load(Ordering::Acquire) {
            break;
        }
        if event.sent.elapsed() > STALE {
            return Err(io::Error::other("Stale input discarded"));
        }
        if session.touch.is_none() {
            if let Some(size) = state.lock().unwrap().size {
                session.size = size;
            }
        }
        session.apply(&event.input, event.absolute, stop)?;
    }
    Ok(())
}
fn adb(serial: &str) -> Command {
    let mut command = crate::adb::command();
    command.args(["-s", serial]);
    command
}

fn bounded_output(
    command: &mut Command,
    stop: &AtomicBool,
    timeout: Duration,
) -> io::Result<String> {
    check_stop(stop)?;
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if !stop.load(Ordering::Acquire) && Instant::now() < deadline => {
                thread::sleep(POLL)
            }
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(result
                    .err()
                    .unwrap_or_else(|| io::Error::other("ADB command stopped or timed out")));
            }
        }
    }
    let output = child.wait_with_output()?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(io::Error::other(format!("ADB: {}", stderr.trim())))
    }
}

fn parse_size(text: &str) -> Option<[u16; 2]> {
    text.split_whitespace().find_map(|token| {
        let (width, height) = token.strip_prefix("cur=")?.split_once('x')?;
        let width = width.parse().ok()?;
        let height = height.parse().ok()?;
        (width != 0 && height != 0).then_some([width, height])
    })
}

fn display_size(serial: &str, stop: &AtomicBool) -> io::Result<[u16; 2]> {
    let output = bounded_output(
        adb(serial).args(["shell", "-T", "dumpsys window displays | grep -m 1 ' cur='"]),
        stop,
        Duration::from_secs(3),
    )?;
    parse_size(&output)
        .ok_or_else(|| io::Error::other("Could not determine the Android display size"))
}

struct Tunnel<'a> {
    serial: &'a str,
    scid: String,
    jar: String,
    pid: String,
    port: Option<u16>,
    forward_attempted: bool,
    server: Option<Child>,
    log: Arc<Mutex<String>>,
}

impl<'a> Tunnel<'a> {
    fn open(serial: &'a str, stop: &AtomicBool) -> io::Result<Self> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let scid = format!(
            "{:08x}",
            (std::process::id().wrapping_mul(65537).wrapping_add(id) & 0x3fff_ffff) | 0x4000_0000
        );
        let remote = format!("/data/local/tmp/ras-control-{scid}");
        let mut tunnel = Self {
            serial,
            scid,
            jar: format!("{remote}.jar"),
            pid: format!("{remote}.pid"),
            port: None,
            forward_attempted: false,
            server: None,
            log: Arc::new(Mutex::new(String::new())),
        };
        let copied = crate::components::scrcpy_copy(serial, &tunnel.jar).is_some_and(|copy| {
            bounded_output(
                adb(serial).args(["shell", "-T", &copy]),
                stop,
                Duration::from_secs(3),
            )
            .is_ok()
        });
        if !copied {
            bounded_output(
                adb(serial)
                    .arg("push")
                    .arg(crate::tool("scrcpy-server"))
                    .arg(&tunnel.jar),
                stop,
                Duration::from_secs(10),
            )?;
        }
        let socket = format!("localabstract:scrcpy_{}", tunnel.scid);
        tunnel.forward_attempted = true;
        let port = bounded_output(
            adb(serial).args(["forward", "tcp:0", &socket]),
            stop,
            Duration::from_secs(5),
        )?;
        tunnel.port = Some(port.parse().map_err(io::Error::other)?);
        check_stop(stop)?;
        let command = format!(
            "echo $$ > {}; CLASSPATH={} exec app_process / com.genymobile.scrcpy.Server 5.1 scid={} tunnel_forward=true video=false audio=false control=true cleanup=false power_on=false clipboard_autosync=false send_device_meta=false send_dummy_byte=true",
            tunnel.pid, tunnel.jar, tunnel.scid
        );
        let mut server = adb(serial)
            .args(["shell", "-T", &command])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        use std::io::BufRead;
        let output: Vec<Box<dyn Read + Send>> = vec![
            Box::new(server.stdout.take().unwrap()),
            Box::new(server.stderr.take().unwrap()),
        ];
        for pipe in output {
            let log = tunnel.log.clone();
            thread::spawn(move || {
                for line in io::BufReader::new(pipe).lines().map_while(Result::ok) {
                    if !line.trim().is_empty() {
                        *log.lock().unwrap() = line;
                    }
                }
            });
        }
        tunnel.server = Some(server);
        Ok(tunnel)
    }

    fn check(&mut self) -> io::Result<()> {
        if self.server.as_mut().unwrap().try_wait()?.is_some() {
            let log = self.log.lock().unwrap();
            return Err(io::Error::other(format!(
                "Scrcpy control disconnected: {log}"
            )));
        }
        Ok(())
    }

    fn connect(&mut self, stop: &AtomicBool) -> io::Result<TcpStream> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let address = ([127, 0, 0, 1], self.port.unwrap()).into();
        while !stop.load(Ordering::Acquire) && Instant::now() < deadline {
            self.check()?;
            if let Ok(mut socket) = TcpStream::connect_timeout(&address, Duration::from_millis(200))
            {
                socket.set_read_timeout(Some(Duration::from_millis(500)))?;
                let mut dummy = [0xff];
                if socket.read_exact(&mut dummy).is_ok() && dummy == [0] {
                    socket.set_nodelay(true)?;
                    socket.set_write_timeout(Some(Duration::from_millis(300)))?;
                    return Ok(socket);
                }
            }
            thread::sleep(POLL);
        }
        Err(io::Error::other("Control handshake stopped or timed out"))
    }
}

impl Drop for Tunnel<'_> {
    fn drop(&mut self) {
        let cleanup = AtomicBool::new(false);
        let mut port = self.port.map(|port| format!("tcp:{port}"));
        if port.is_none() && self.forward_attempted {
            let remote = format!("localabstract:scrcpy_{}", self.scid);
            if let Ok(list) = bounded_output(
                adb(self.serial).args(["forward", "--list"]),
                &cleanup,
                Duration::from_secs(2),
            ) {
                port = list.lines().find_map(|line| {
                    let mut fields = line
                        .strip_prefix(self.serial)?
                        .strip_prefix(char::is_whitespace)?
                        .split_whitespace();
                    let local = fields.next()?;
                    let target = fields.next()?;
                    (local.starts_with("tcp:") && target == remote).then(|| local.to_owned())
                });
            }
        }
        if let Some(port) = port {
            let _ = bounded_output(
                adb(self.serial).args(["forward", "--remove", &port]),
                &cleanup,
                Duration::from_secs(2),
            );
        }
        if let Some(server) = &mut self.server {
            let _ = server.kill();
            let _ = server.wait();
        }
        let command = format!(
            "pid=$(cat {} 2>/dev/null); case \"$pid\" in ''|*[!0-9]*) ;; *) if tr '\\000' ' ' < /proc/$pid/cmdline 2>/dev/null | grep -Fq 'scid={}'; then kill \"$pid\"; fi ;; esac; rm -f {} {}",
            self.pid, self.scid, self.jar, self.pid
        );
        let _ = bounded_output(
            adb(self.serial).args(["shell", "-T", &command]),
            &cleanup,
            Duration::from_secs(2),
        );
    }
}

pub fn probe(serial: &str, stop: &AtomicBool) -> Result<(), String> {
    let mut tunnel = Tunnel::open(serial, stop).map_err(|error| error.to_string())?;
    tunnel
        .connect(stop)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

struct Session<'a> {
    socket: TcpStream,
    tunnel: Tunnel<'a>,
    size: [u16; 2],
    touch: Option<[u32; 2]>,
    keys: HashMap<u16, u32>,
}

impl<'a> Session<'a> {
    fn open(serial: &'a str, stop: &AtomicBool) -> io::Result<Self> {
        let size = display_size(serial, stop)?;
        let mut tunnel = Tunnel::open(serial, stop)?;
        let socket = tunnel.connect(stop)?;
        Ok(Self {
            socket,
            tunnel,
            size,
            touch: None,
            keys: HashMap::new(),
        })
    }

    fn touch(
        &mut self,
        phase: Phase,
        point: [f32; 2],
        absolute: Option<[u16; 2]>,
    ) -> io::Result<()> {
        if phase == Phase::Down && self.touch.is_some() {
            self.release_touch()?;
        }
        if phase != Phase::Down && self.touch.is_none() {
            return Ok(());
        }
        let xy = map_point(point, self.size, absolute);
        if phase == Phase::Cancel {
            return self.release_touch();
        }
        self.socket.write_all(&touch_packet(phase, xy, self.size))?;
        self.touch = match phase {
            Phase::Down | Phase::Move => Some(xy),
            Phase::Up | Phase::Cancel => None,
        };
        Ok(())
    }

    fn release_touch(&mut self) -> io::Result<()> {
        if let Some(xy) = self.touch.take() {
            self.socket
                .write_all(&touch_packet(Phase::Cancel, xy, self.size))?;
            // CANCEL disarms an app click. Scrcpy 5.1 frees the finger slot
            // only on UP, which follows after Android has canceled the gesture.
            self.socket
                .write_all(&touch_packet(Phase::Up, xy, self.size))?;
        }
        Ok(())
    }

    fn release(&mut self) -> io::Result<()> {
        self.release_touch()?;
        for (code, meta) in self.keys.drain() {
            self.socket.write_all(&key_packet(code, false, 0, meta))?;
        }
        Ok(())
    }

    fn apply(
        &mut self,
        input: &Input,
        absolute: Option<[u16; 2]>,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        match *input {
            Input::Touch { phase, point } => self.touch(phase, point, absolute),
            Input::Scroll { point, delta } => {
                let xy = map_point(point, self.size, absolute);
                self.socket.write_all(&scroll_packet(xy, self.size, delta))
            }
            Input::Key {
                code,
                pressed,
                repeat,
                meta,
            } => {
                if pressed {
                    self.keys.insert(code, meta);
                } else {
                    self.keys.remove(&code);
                }
                self.socket
                    .write_all(&key_packet(code, pressed, repeat, meta))
            }
            Input::TypeText(ref text) if text.bytes().all(|b| (b' '..=b'~').contains(&b)) => {
                for chunk in text.as_bytes().chunks(300) {
                    let mut packet = Vec::with_capacity(5 + chunk.len());
                    packet.push(1);
                    packet.extend((chunk.len() as u32).to_be_bytes());
                    packet.extend(chunk);
                    self.socket.write_all(&packet)?;
                }
                Ok(())
            }
            Input::Text(ref text) | Input::TypeText(ref text) => {
                if text.is_empty() {
                    return Ok(());
                }
                self.socket.write_all(&clipboard_packet(text))
            }
            Input::Tap { point } => {
                self.touch(Phase::Down, point, absolute)?;
                self.touch(Phase::Up, point, absolute)
            }
            Input::Swipe {
                from,
                to,
                duration_ms,
            } => {
                self.touch(Phase::Down, from, absolute)?;
                let start = Instant::now();
                let updates = (duration_ms / 16).max(1);
                for index in 1..=updates {
                    let deadline = start + Duration::from_millis(duration_ms * index / updates);
                    while !stop.load(Ordering::Acquire) && Instant::now() < deadline {
                        thread::sleep(deadline.saturating_duration_since(Instant::now()).min(POLL));
                    }
                    if stop.load(Ordering::Acquire) {
                        return self.release_touch();
                    }
                    let part = index as f32 / updates as f32;
                    let point = [
                        from[0] + (to[0] - from[0]) * part,
                        from[1] + (to[1] - from[1]) * part,
                    ];
                    self.touch(Phase::Move, point, absolute)?;
                }
                self.touch(Phase::Up, to, absolute)
            }
            Input::KeyPress(code) => {
                self.apply(
                    &Input::Key {
                        code,
                        pressed: true,
                        repeat: 0,
                        meta: 0,
                    },
                    absolute,
                    stop,
                )?;
                self.apply(
                    &Input::Key {
                        code,
                        pressed: false,
                        repeat: 0,
                        meta: 0,
                    },
                    absolute,
                    stop,
                )
            }
            Input::Release => self.release(),
        }
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        let _ = self.release();
        // Give the ADB forward time to deliver the last releases before killing
        // the server. EOF makes the control-only server stop on its own.
        let _ = self.socket.shutdown(Shutdown::Write);
        let _ = self
            .socket
            .set_read_timeout(Some(Duration::from_millis(200)));
        let _ = self.socket.read(&mut [0_u8; 1]);
    }
}

fn map_point(point: [f32; 2], target: [u16; 2], absolute: Option<[u16; 2]>) -> [u32; 2] {
    let source = absolute.unwrap_or(target);
    std::array::from_fn(|axis| {
        let x = (point[axis].clamp(0.0, 1.0) * f32::from(source[axis])).floor() as u32;
        x.min(u32::from(source[axis].saturating_sub(1)))
            .min(u32::from(target[axis].saturating_sub(1)))
    })
}

fn write_position(packet: &mut [u8], xy: [u32; 2], size: [u16; 2]) {
    packet[..4].copy_from_slice(&xy[0].to_be_bytes());
    packet[4..8].copy_from_slice(&xy[1].to_be_bytes());
    packet[8..10].copy_from_slice(&size[0].to_be_bytes());
    packet[10..12].copy_from_slice(&size[1].to_be_bytes());
}

fn touch_packet(phase: Phase, xy: [u32; 2], size: [u16; 2]) -> [u8; 32] {
    let mut packet = [0; 32];
    packet[0] = 2;
    packet[1] = match phase {
        Phase::Down => 0,

        Phase::Up => 1,
        Phase::Cancel => 3,
        Phase::Move => 2,
    };
    packet[2..10].copy_from_slice(&(-2_i64).to_be_bytes());
    write_position(&mut packet[10..22], xy, size);
    if matches!(phase, Phase::Down | Phase::Move) {
        packet[22..24].fill(0xff);
    }
    packet
}

fn scroll_packet(xy: [u32; 2], size: [u16; 2], delta: [f32; 2]) -> [u8; 21] {
    let mut packet = [0; 21];
    packet[0] = 3;
    write_position(&mut packet[1..13], xy, size);
    for (i, value) in delta.into_iter().enumerate() {
        let fixed = ((value / 16.0).clamp(-1.0, 1.0) * 32768.0).clamp(-32768.0, 32767.0) as i16;
        packet[13 + 2 * i..15 + 2 * i].copy_from_slice(&fixed.to_be_bytes());
    }
    packet
}

fn key_packet(code: u16, pressed: bool, repeat: u32, meta: u32) -> [u8; 14] {
    let mut packet = [0; 14];
    packet[1] = u8::from(!pressed);
    packet[2..6].copy_from_slice(&u32::from(code).to_be_bytes());
    packet[6..10].copy_from_slice(&repeat.to_be_bytes());
    packet[10..14].copy_from_slice(&meta.to_be_bytes());
    packet
}

fn clipboard_packet(text: &str) -> Vec<u8> {
    let mut packet = Vec::with_capacity(14 + text.len());
    // Sequence 0 means no acknowledgement; clipboard autosync is disabled.
    packet.extend([9, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
    packet.extend((text.len() as u32).to_be_bytes());
    packet.extend(text.as_bytes());
    packet
}
#[derive(Default)]
pub struct MirrorInput {
    touch: Option<[f32; 2]>,
    keys: HashMap<egui::Key, (u16, u32)>,
    focused: bool,
}

impl MirrorInput {
    pub fn feed(&mut self, ui: &egui::Ui, response: &egui::Response, enabled: bool) -> Vec<Input> {
        let (focused, events, last_pos, held) = ui.input(|input| {
            (
                input.focused,
                input.events.clone(),
                input.pointer.latest_pos(),
                input.pointer.button_down(egui::PointerButton::Primary),
            )
        });
        let mut inputs = Vec::new();
        if !enabled || !focused || !response.enabled() {
            self.release(&mut inputs);
            return inputs;
        }
        let rect = response.rect;
        let hit_rect = rect.intersect(ui.clip_rect());
        let mut pointer = last_pos;
        self.focused = response.has_focus();
        if response.lost_focus() {
            self.release(&mut inputs);
        }
        for event in events {
            use egui::{Event, PointerButton};
            match event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    ..
                } => {
                    pointer = Some(pos);
                    let point = normalized(rect, pos);
                    if pressed && hit_rect.contains(pos) && response.contains_pointer() {
                        response.request_focus();
                        self.focused = true;
                        self.touch = Some(point);
                        inputs.push(Input::Touch {
                            phase: Phase::Down,
                            point,
                        });
                    } else if !pressed && self.touch.take().is_some() {
                        inputs.push(Input::Touch {
                            phase: Phase::Up,
                            point,
                        });
                    }
                }
                Event::PointerMoved(pos) => {
                    pointer = Some(pos);
                    if let Some(last) = &mut self.touch {
                        let point = normalized(rect, pos);
                        if point != *last {
                            *last = point;
                            inputs.push(Input::Touch {
                                phase: Phase::Move,
                                point,
                            });
                        }
                    }
                }
                Event::PointerGone => {
                    pointer = None;
                    if let Some(point) = self.touch.take() {
                        inputs.push(Input::Touch {
                            phase: Phase::Cancel,
                            point,
                        });
                    }
                }
                Event::MouseWheel { unit, delta, .. } if response.contains_pointer() => {
                    if let Some(pos) = pointer.filter(|pos| hit_rect.contains(*pos)) {
                        let scale = match unit {
                            egui::MouseWheelUnit::Point => 1.0 / 36.0,
                            egui::MouseWheelUnit::Line => 1.0,
                            egui::MouseWheelUnit::Page => 12.0,
                        };
                        inputs.push(Input::Scroll {
                            point: normalized(rect, pos),
                            delta: [delta.x * scale, delta.y * scale],
                        });
                    }
                }
                Event::WindowFocused(false) => self.release(&mut inputs),
                Event::Paste(text) if self.focused => inputs.push(Input::Text(text)),
                Event::Text(text) | Event::Ime(egui::ImeEvent::Commit(text)) if self.focused => {
                    if !text.is_empty() {
                        inputs.push(Input::TypeText(text));
                    }
                }
                Event::Copy if self.focused => inputs.push(Input::KeyPress(278)),
                Event::Cut if self.focused => inputs.push(Input::KeyPress(277)),
                Event::Key {
                    key,
                    pressed,
                    modifiers,
                    ..
                } if self.focused => {
                    if pressed {
                        let shortcut = modifiers.ctrl || modifiers.alt || modifiers.mac_cmd;
                        if let Some(code) = android_key(key, shortcut) {
                            let state = self.keys.entry(key).or_insert((code, 0));
                            let repeat = state.1;
                            state.1 = repeat.saturating_add(1);
                            inputs.push(Input::Key {
                                code,
                                pressed,
                                repeat,
                                meta: meta(modifiers),
                            });
                        }
                    } else if let Some((code, _)) = self.keys.remove(&key) {
                        inputs.push(Input::Key {
                            code,
                            pressed,
                            repeat: 0,
                            meta: meta(modifiers),
                        });
                    }
                }
                _ => {}
            }
        }
        if !held {
            if let Some(point) = self.touch.take() {
                inputs.push(Input::Touch {
                    phase: Phase::Cancel,
                    point,
                });
            }
        }
        inputs
    }

    fn release(&mut self, inputs: &mut Vec<Input>) {
        if let Some(point) = self.touch.take() {
            inputs.push(Input::Touch {
                phase: Phase::Cancel,
                point,
            });
        }
        if !self.keys.is_empty() {
            self.keys.clear();
            inputs.push(Input::Release);
        }
        self.focused = false;
    }
}

fn normalized(rect: egui::Rect, pos: egui::Pos2) -> [f32; 2] {
    [
        ((pos.x - rect.min.x) / rect.width().max(1.0)).clamp(0.0, 1.0),
        ((pos.y - rect.min.y) / rect.height().max(1.0)).clamp(0.0, 1.0),
    ]
}

fn meta(m: egui::Modifiers) -> u32 {
    u32::from(m.shift) | (u32::from(m.alt) << 1) | (u32::from(m.ctrl || m.mac_cmd) << 12)
}

fn android_key(key: egui::Key, shortcut: bool) -> Option<u16> {
    use egui::Key::*;
    Some(match key {
        ArrowUp => 19,
        ArrowDown => 20,
        ArrowLeft => 21,
        ArrowRight => 22,
        Tab => 61,
        Enter => 66,
        Backspace => 67,
        PageUp => 92,
        PageDown => 93,
        Escape => 111,
        Delete => 112,
        Home => 122,
        End => 123,
        Insert => 124,
        F1 => 131,
        F2 => 132,
        F3 => 133,
        F4 => 134,
        F5 => 135,
        F6 => 136,
        F7 => 137,
        F8 => 138,
        F9 => 139,
        F10 => 140,
        F11 => 141,
        F12 => 142,
        Copy => 278,
        Cut => 277,
        Paste => return None,
        Space if shortcut => 62,
        // egui-winit emits Copy, Cut, Paste separately for these shortcuts.
        C | V | X if shortcut => return None,
        _ if shortcut && (A..=Z).contains(&key) => 29 + key as u16 - A as u16,
        _ if shortcut && (Num0..=Num9).contains(&key) => 7 + key as u16 - Num0 as u16,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canceled_input_never_attempts_to_open_a_session() {
        let result = send_cancelled(
            "no-device-needed",
            Input::Tap { point: [0.5, 0.5] },
            &AtomicBool::new(true),
        );
        assert_eq!(result.unwrap_err(), "Control stopped");
    }

    #[test]
    fn dispatch_queues_each_target_in_order_and_stops_on_saturation() {
        let make_target = |serial: &str| {
            let (tx, rx) = mpsc::sync_channel(2);
            (
                Target {
                    serial: serial.to_owned(),
                    tx,
                    state: Arc::new(Mutex::new(DeviceState {
                        size: Some([100, 200]),
                        status: "Control ready".into(),
                    })),
                },
                rx,
            )
        };
        let (master, master_rx) = make_target("master");
        let (follower, follower_rx) = make_target("follower");
        let controller = Controller {
            targets: vec![master, follower],
            stop: Arc::new(AtomicBool::new(false)),
            dispatch_lock: Arc::new(Mutex::new(())),
            ctx: egui::Context::default(),
        };
        let tap = Input::Tap { point: [0.3, 0.4] };
        assert!(controller.dispatch_absolute(tap.clone(), [200, 400]));
        assert!(controller.dispatch(Input::KeyPress(66)));
        let first_master = master_rx.try_recv().unwrap();
        assert_eq!(*first_master.input, tap);
        assert_eq!(first_master.absolute, None);
        assert_eq!(*master_rx.try_recv().unwrap().input, Input::KeyPress(66));
        assert!(!controller.dispatch(Input::KeyPress(67)));
        assert!(!controller.is_running());
        let first_follower = follower_rx.try_recv().unwrap();
        assert_eq!(*first_follower.input, tap);
        assert_eq!(first_follower.absolute, Some([200, 400]));
        assert_eq!(*follower_rx.try_recv().unwrap().input, Input::KeyPress(66));
    }

    #[test]
    fn mapping_clamps_and_distinguishes_normalized_and_absolute() {
        assert_eq!(map_point([0.5, 0.5], [1080, 2400], None), [540, 1200]);
        assert_eq!(
            map_point([0.5, 0.5], [1080, 2400], Some([720, 1280])),
            [360, 640]
        );
        assert_eq!(map_point([1.0, -0.5], [720, 100], None), [719, 0]);
        assert_eq!(
            map_point([1.0, 1.0], [720, 100], Some([1080, 2400])),
            [719, 99]
        );
        assert_eq!(
            parse_size("Display: init=1080x2400 420dpi cur=2400x1080 app=2400x1080"),
            Some([2400, 1080])
        );
        assert_eq!(parse_size("Display: cur=0x1080"), None);
    }

    #[test]
    #[ignore = "Requires an explicitly authorized RAS_CONTROL_TEST_SERIAL; sends no input"]
    fn live_handshake_releases_forward_and_server_files() {
        let serial = std::env::var("RAS_CONTROL_TEST_SERIAL").unwrap();
        let stop = AtomicBool::new(false);
        let session = Session::open(&serial, &stop).expect("control-only scrcpy handshake");
        let port = format!("tcp:{}", session.tunnel.port.unwrap());
        let jar = session.tunnel.jar.clone();
        let pid = session.tunnel.pid.clone();
        assert!(session.size.into_iter().all(|value| value > 0));
        println!(
            "Control-only handshake: {}x{}",
            session.size[0], session.size[1]
        );
        drop(session);

        let forwards = bounded_output(
            adb(&serial).args(["forward", "--list"]),
            &stop,
            Duration::from_secs(3),
        )
        .unwrap();
        assert!(!forwards
            .lines()
            .any(|line| line.split_whitespace().rev().nth(1) == Some(&port)));
        bounded_output(
            adb(&serial).args([
                "shell",
                "-T",
                &format!("test ! -e {jar} && test ! -e {pid}"),
            ]),
            &stop,
            Duration::from_secs(3),
        )
        .expect("temporary server files removed");
    }

    #[test]
    fn serializes_scrcpy_touch_scroll_key_and_unicode() {
        assert_eq!(
            touch_packet(Phase::Down, [100, 200], [1080, 1920]),
            [
                2, 0, 255, 255, 255, 255, 255, 255, 255, 254, 0, 0, 0, 100, 0, 0, 0, 200, 4, 56, 7,
                128, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
            ]
        );
        assert_eq!(touch_packet(Phase::Cancel, [0; 2], [1; 2])[1], 3);
        assert_eq!(
            scroll_packet([0; 2], [1; 2], [1.0, -1.0])[13..17],
            [8, 0, 248, 0]
        );
        assert_eq!(
            key_packet(66, true, 3, 0x1001),
            [0, 0, 0, 0, 0, 66, 0, 0, 0, 3, 0, 0, 16, 1]
        );
        assert_eq!(clipboard_packet("日本📱"), b"\x09\x00\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x0a\xe6\x97\xa5\xe6\x9c\xac\xf0\x9f\x93\xb1");
        assert_eq!(android_key(egui::Key::Q, true), Some(45));
        assert_eq!(android_key(egui::Key::W, false), None);
    }
}
