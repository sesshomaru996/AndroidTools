use eframe::egui::{ColorImage, Context};
use std::io::{self, BufRead, BufReader, Read};
use std::net::{Shutdown, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

const VERSION: &str = "5.1";
static NEXT_ID: AtomicU32 = AtomicU32::new(0);
static ACTIVE_WORKERS: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Profile {
    UltraLight,
    Farm,
    #[default]
    Balanced,
    Smooth,
    Master,
}

impl Profile {
    pub const TILES: [Self; 4] = [Self::UltraLight, Self::Farm, Self::Balanced, Self::Smooth];

    pub fn label(self) -> &'static str {
        match self {
            Self::UltraLight => "Ultra Light",
            Self::Farm => "Farm",
            Self::Balanced => "Balanced",
            Self::Smooth => "Smooth",
            Self::Master => "Master",
        }
    }

    pub fn for_tile(self, master: bool, prioritize_master: bool) -> Self {
        match (master, prioritize_master, self) {
            (true, true, _) => Self::Master,
            (false, true, Self::Smooth | Self::Master) => Self::Balanced,
            (false, true, Self::Balanced) => Self::Farm,
            (false, true, Self::Farm) => Self::UltraLight,
            _ => self,
        }
    }

    pub fn settings(self) -> (usize, u32, u32) {
        match self {
            Self::UltraLight => (240, 5, 150_000),
            Self::Farm => (320, 8, 250_000),
            Self::Balanced => (384, 10, 350_000),
            Self::Smooth => (480, 20, 800_000),
            Self::Master => (1080, 60, 6_000_000),
        }
    }
}

struct WorkerGuard;

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        ACTIVE_WORKERS.fetch_sub(1, Ordering::Release);
    }
}

// The UI drops its previews first; give their workers time to release the tunnels.
pub fn shutdown() {
    let deadline = Instant::now() + Duration::from_secs(8);
    while ACTIVE_WORKERS.load(Ordering::Acquire) != 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
}

struct Shared {
    stop: AtomicBool,
    frame: Mutex<Option<ColorImage>>,
    status: Mutex<String>,
    ctx: Context,
}

impl Shared {
    fn set_status(&self, status: impl Into<String>) {
        *self.status.lock().unwrap() = status.into();
        self.ctx.request_repaint();
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

pub struct Preview {
    shared: Arc<Shared>,
    profile: Profile,
}

impl Preview {
    #[cfg(test)]
    pub fn start(serial: String, ctx: Context, gpu: bool) -> Self {
        Self::with_profile(serial, ctx, gpu, Profile::Balanced)
    }

    pub fn with_profile(serial: String, ctx: Context, gpu: bool, profile: Profile) -> Self {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            frame: Mutex::new(None),
            status: Mutex::new("Starting preview…".to_owned()),
            ctx,
        });
        let worker = shared.clone();
        ACTIVE_WORKERS.fetch_add(1, Ordering::Relaxed);
        thread::spawn(move || {
            let _guard = WorkerGuard;
            let mut gpu = gpu;
            let mut delay = Duration::from_secs(1);
            while !worker.stopped() {
                let began = Instant::now();
                let result = run(&serial, &worker, gpu, profile);
                if worker.stopped() {
                    break;
                }
                if gpu && result.as_ref().is_err_and(|(_, decoder)| *decoder) {
                    gpu = false;
                    worker.set_status("GPU preview unavailable; switching to CPU…");
                    continue;
                }
                if began.elapsed() >= Duration::from_secs(20) {
                    delay = Duration::from_secs(1);
                }
                let detail = result
                    .err()
                    .map_or_else(|| "Connection ended".into(), |(error, _)| error.to_string());
                worker.set_status(format!("Reconnecting… {detail}"));
                let deadline = Instant::now() + delay;
                while !worker.stopped() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(100));
                }
                delay = (delay * 2).min(Duration::from_secs(15));
            }
        });
        Self { shared, profile }
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }

    pub fn frame(&self) -> Option<ColorImage> {
        self.shared.frame.lock().unwrap().take()
    }

    pub fn status(&self) -> String {
        self.shared.status.lock().unwrap().clone()
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

fn adb(serial: &str) -> Command {
    let mut command = crate::adb::command();
    command.args(["-s", serial]);
    command
}

fn checked_output(
    command: &mut Command,
    timeout: Duration,
    shared: Option<&Shared>,
) -> io::Result<String> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if shared.is_some_and(Shared::stopped) || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("ADB preview command stopped or timed out"));
        }
        thread::sleep(Duration::from_millis(25));
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn capture_log(
    pipe: impl Read + Send + 'static,
    log: Arc<Mutex<String>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
            if !line.trim().is_empty() {
                *log.lock().unwrap() = line;
            }
        }
    })
}

struct Tunnel<'a> {
    serial: &'a str,
    scid: String,
    jar: String,
    pid_file: String,
    port: Option<u16>,
    server: Option<Child>,
    log: Arc<Mutex<String>>,
}

impl<'a> Tunnel<'a> {
    fn open(serial: &'a str, shared: &Shared, profile: Profile) -> io::Result<Self> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let scid = format!(
            "{:08x}",
            // The control tunnel reserves bit 30 for its independent sessions.
            (std::process::id().wrapping_mul(65537).wrapping_add(id)) & 0x3fff_ffff
        );
        let path = format!("/data/local/tmp/ras-preview-{scid}");
        let mut tunnel = Self {
            serial,
            scid: scid.clone(),
            jar: format!("{path}.jar"),
            pid_file: format!("{path}.pid"),
            port: None,
            server: None,
            log: Arc::new(Mutex::new(String::new())),
        };

        let copied = crate::components::scrcpy_copy(serial, &tunnel.jar).is_some_and(|copy| {
            checked_output(
                adb(serial).args(["shell", "-T", &copy]),
                Duration::from_secs(3),
                Some(shared),
            )
            .is_ok()
        });
        if !copied && !shared.stopped() {
            checked_output(
                adb(serial)
                    .arg("push")
                    .arg(crate::tool("scrcpy-server"))
                    .arg(&tunnel.jar),
                Duration::from_secs(10),
                Some(shared),
            )?;
        }
        if shared.stopped() {
            return Err(io::Error::other("Stopped"));
        }

        // Read the allocated port even if cancellation races with adb forward;
        // Tunnel::drop then knows which forwarding rule to remove.
        let port = checked_output(
            adb(serial).args(["forward", "tcp:0", &format!("localabstract:scrcpy_{scid}")]),
            Duration::from_secs(2),
            None,
        )?;
        tunnel.port = Some(port.parse().map_err(io::Error::other)?);
        if shared.stopped() {
            return Err(io::Error::other("Stopped"));
        }

        let (max_size, max_fps, bit_rate) = profile.settings();
        let remote = format!(
            "echo $$ > {}; CLASSPATH={} exec app_process / com.genymobile.scrcpy.Server {VERSION} scid={scid} tunnel_forward=true video=true audio=false control=false cleanup=false power_on=false raw_stream=true send_dummy_byte=true video_codec=h264 max_size={max_size} max_fps={max_fps} video_bit_rate={bit_rate}",
            tunnel.pid_file, tunnel.jar
        );
        let mut server = adb(serial)
            .args(["shell", "-T", &remote])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        capture_log(server.stdout.take().unwrap(), tunnel.log.clone());
        capture_log(server.stderr.take().unwrap(), tunnel.log.clone());
        tunnel.server = Some(server);
        Ok(tunnel)
    }

    fn connect(&mut self, shared: &Shared) -> io::Result<TcpStream> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !shared.stopped() && Instant::now() < deadline {
            if self.server.as_mut().unwrap().try_wait()?.is_some() {
                return Err(io::Error::other(format!(
                    "Server exited: {}",
                    self.log.lock().unwrap()
                )));
            }
            if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", self.port.unwrap())) {
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                let mut dummy = [0xff];
                if stream.read_exact(&mut dummy).is_ok() && dummy == [0] {
                    stream.set_read_timeout(None)?;
                    return Ok(stream);
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
        Err(io::Error::other(format!(
            "Could not connect to server: {}",
            self.log.lock().unwrap()
        )))
    }
}

impl Drop for Tunnel<'_> {
    fn drop(&mut self) {
        if let Some(port) = self.port {
            let _ = checked_output(
                adb(self.serial).args(["forward", "--remove", &format!("tcp:{port}")]),
                Duration::from_secs(2),
                None,
            );
        }
        if let Some(server) = self.server.as_mut() {
            let _ = server.kill();
            let _ = server.wait();
        }
        // Kill only this server, if it is still running with our session id.
        let cleanup = format!(
            "pid=$(cat {} 2>/dev/null); case \"$pid\" in ''|*[!0-9]*) ;; *) if tr '\\000' ' ' < /proc/$pid/cmdline 2>/dev/null | grep -Fq 'scid={}'; then kill \"$pid\"; fi ;; esac; rm -f {} {}",
            self.pid_file, self.scid, self.jar, self.pid_file
        );
        let _ = checked_output(
            adb(self.serial).args(["shell", "-T", &cleanup]),
            Duration::from_secs(2),
            None,
        );
    }
}

fn run(
    serial: &str,
    shared: &Arc<Shared>,
    gpu: bool,
    profile: Profile,
) -> Result<(), (io::Error, bool)> {
    let mut tunnel = Tunnel::open(serial, shared, profile).map_err(|error| (error, false))?;
    let socket = tunnel.connect(shared).map_err(|error| (error, false))?;
    if shared.stopped() {
        return Ok(());
    }
    decode(socket, shared, gpu, serial)
}

fn decoder_command(gpu: bool) -> Command {
    let mut command = Command::new(crate::tool("ffmpeg"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-threads",
        "1",
    ]);
    if gpu {
        command.args(["-hwaccel", "d3d11va"]);
    }
    command
        .args([
            "-flags",
            "low_delay",
            "-probesize",
            "32",
            "-analyzeduration",
            "1",
            "-f",
            "h264",
            "-i",
            "pipe:0",
            "-an",
            "-noautoscale",
            "-filter_threads",
            "1",
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "rgb24",
            "-threads",
            "1",
            "-c:v",
            "ppm",
            "-f",
            "image2pipe",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

// ffmpeg's PPM encoder prefixes each RGB frame with its own dimensions. The
// encoder can change resolution mid-stream when the Android display rotates.
fn read_frame(
    input: &mut impl BufRead,
    header: &mut String,
    pixels: &mut Vec<u8>,
) -> io::Result<[usize; 2]> {
    fn line(input: &mut impl BufRead, header: &mut String) -> io::Result<()> {
        header.clear();
        if input.take(64).read_line(header)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Preview stream ended",
            ));
        }
        if !header.ends_with('\n') {
            return Err(io::Error::other("Invalid preview frame header"));
        }
        Ok(())
    }
    line(input, header)?;
    if header.trim_end() != "P6" {
        return Err(io::Error::other("Unexpected preview frame encoding"));
    }
    line(input, header)?;
    let mut dimensions = header.split_ascii_whitespace();
    let mut size = [0; 2];
    for dimension in &mut size {
        *dimension = dimensions
            .next()
            .and_then(|text| text.parse().ok())
            .filter(|size| (1..=4096).contains(size))
            .ok_or_else(|| io::Error::other("Invalid preview frame dimensions"))?;
    }
    line(input, header)?;
    if header.trim_end() != "255" {
        return Err(io::Error::other("Unexpected preview pixel range"));
    }
    pixels.resize(size[0] * size[1] * 3, 0);
    input.read_exact(pixels)?;
    Ok(size)
}

fn decode(
    socket: TcpStream,
    shared: &Arc<Shared>,
    gpu: bool,
    serial: &str,
) -> Result<(), (io::Error, bool)> {
    let shutdown = socket.try_clone().map_err(|error| (error, false))?;
    let mut child = decoder_command(gpu)
        .spawn()
        .map_err(|error| (error, true))?;
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let log = Arc::new(Mutex::new(String::new()));
    let logs = capture_log(child.stderr.take().unwrap(), log.clone());
    let feeder = thread::spawn(move || {
        let _ = io::copy(&mut &socket, &mut input);
    });

    let first_frame = Arc::new(AtomicBool::new(false));
    let started = first_frame.clone();
    let worker = shared.clone();
    let dir = crate::state::dir(serial);
    let reader = thread::spawn(move || {
        let request = dir.join("preview.request");
        let mut bytes = Vec::new();
        let mut header = String::new();
        let mut last_request_check = Instant::now() - Duration::from_secs(1);
        while !worker.stopped() {
            let Ok([width, height]) = read_frame(&mut output, &mut header, &mut bytes) else {
                break;
            };
            if !started.swap(true, Ordering::AcqRel) {
                worker.set_status(if gpu { "Live (GPU)" } else { "Live (CPU)" });
            }
            *worker.frame.lock().unwrap() = Some(ColorImage::from_rgb([width, height], &bytes));
            // Publish only a requested fresh frame; never continuously write a device's screen to disk.
            if last_request_check.elapsed() >= Duration::from_millis(100) {
                last_request_check = Instant::now();
                if let Ok(id) = std::fs::read_to_string(&request) {
                    if let Ok(id) = id.parse::<u64>() {
                        let path = dir.join(format!("shot-{id}.png"));
                        if image::save_buffer(
                            &path,
                            &bytes,
                            width as u32,
                            height as u32,
                            image::ColorType::Rgb8,
                        )
                        .is_ok()
                            && std::fs::read_to_string(&request).ok() == Some(id.to_string())
                        {
                            let _ = std::fs::remove_file(&request);
                        }
                    }
                }
            }
            worker.ctx.request_repaint();
        }
    });

    let mut deadline = Instant::now() + Duration::from_secs(6);
    let result = loop {
        if shared.stopped() {
            break Ok(());
        }
        if reader.is_finished() {
            break Err(io::Error::other("Preview stream ended"));
        }
        match child.try_wait() {
            Ok(Some(_)) => break Err(io::Error::other("Decoder exited")),
            Err(error) => break Err(error),
            Ok(None) => {}
        }
        if !first_frame.load(Ordering::Relaxed) && Instant::now() >= deadline {
            // Some devices do not emit frames while asleep. Keep the lease instead
            // of repeatedly launching encoders, and never wake a phone just to preview it.
            let asleep = checked_output(
                adb(serial).args(["shell", "dumpsys power | grep mWakefulness="]),
                Duration::from_secs(3),
                Some(shared),
            )
            .is_ok_and(|state| state.contains("Asleep") || state.contains("Dozing"));
            if gpu && !first_frame.load(Ordering::Acquire) {
                // D3D11 may buffer a static screen. Try the low-delay software decoder once.
                break Err(io::Error::other("GPU decoder did not produce a frame"));
            }
            if asleep {
                if !first_frame.load(Ordering::Acquire) {
                    shared.set_status("Screen asleep · use Wake");
                }
                deadline = Instant::now() + Duration::from_secs(12);
            } else {
                break Err(io::Error::other("Decoder did not receive a frame"));
            }
        }
        thread::sleep(Duration::from_millis(100));
    };
    let _ = shutdown.shutdown(Shutdown::Both);
    let _ = child.kill();
    let _ = child.wait();
    let _ = feeder.join();
    let _ = reader.join();
    let _ = logs.join();

    result.map_err(|error| {
        let message = log.lock().unwrap();
        let error = if message.is_empty() {
            error
        } else {
            io::Error::other(format!("{error}: {message}"))
        };
        (error, !first_frame.load(Ordering::Relaxed))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Requires an authorized ANDROID_SERIAL and scrcpy 5.1"]
    fn live_preview() {
        let serial = std::env::var("ANDROID_SERIAL").expect("Set ANDROID_SERIAL");
        for gpu in [false, true] {
            let start = Instant::now();
            let preview = Preview::start(serial.clone(), Context::default(), gpu);
            let mut received = false;
            while start.elapsed() < Duration::from_secs(30) {
                if let Some(image) = preview.frame() {
                    assert!(
                        image.size.into_iter().max().unwrap() <= Profile::Balanced.settings().0
                    );
                    received = true;
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            let status = preview.status();
            println!("{status} in {:?}", start.elapsed());
            drop(preview);
            shutdown();
            assert!(received, "{status}");
            assert_eq!(ACTIVE_WORKERS.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn frame_dimensions_follow_display_rotation() {
        let mut encoded = &b"P6\n2 1\n255\n12\n456P6\n1 2\n255\nabcdef"[..];
        let mut header = String::new();
        let mut pixels = Vec::new();
        assert_eq!(
            read_frame(&mut encoded, &mut header, &mut pixels).unwrap(),
            [2, 1]
        );
        assert_eq!(pixels, b"12\n456");
        assert_eq!(
            read_frame(&mut encoded, &mut header, &mut pixels).unwrap(),
            [1, 2]
        );
        assert_eq!(pixels, b"abcdef");
        assert!(read_frame(&mut encoded, &mut header, &mut pixels).is_err());
    }

    #[test]
    fn prioritizing_master_reduces_cost_for_other_tiles() {
        assert_eq!(Profile::Smooth.for_tile(true, true), Profile::Master);
        assert_eq!(Profile::Smooth.for_tile(false, true), Profile::Balanced);
        assert_eq!(
            Profile::UltraLight.for_tile(false, true),
            Profile::UltraLight
        );
        assert_eq!(Profile::Smooth.for_tile(true, false), Profile::Smooth);
    }

    #[test]
    fn wall_profiles_set_size_fps_and_bitrate() {
        assert_eq!(
            Profile::TILES.map(Profile::settings),
            [
                (240, 5, 150_000),
                (320, 8, 250_000),
                (384, 10, 350_000),
                (480, 20, 800_000),
            ]
        );
        assert_eq!(Profile::Master.settings(), (1080, 60, 6_000_000));
    }
}
