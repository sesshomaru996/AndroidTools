mod protocol;

use crate::{bridge, proxy_library::Proxy};
use std::{
    io,
    net::TcpListener as StdListener,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::{
    io::{self as aio, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    runtime::Builder,
    sync::oneshot,
    task::JoinSet,
    time::{self, Instant},
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_CONNECTIONS: usize = 256;

pub struct Gateway {
    serial: String,
    local: String,
    port: u16,
    credentials: Credentials,
    stats: Arc<Stats>,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Clone)]
struct Credentials {
    username: String,
    password: String,
}

#[derive(Default)]
struct Stats {
    upload: AtomicU64,
    download: AtomicU64,
}

impl Gateway {
    pub fn start(serial: &str, upstream: Option<Proxy>, limit_kbps: u64) -> Result<Self, String> {
        let mut gateway = Self::start_loopback(serial, upstream, limit_kbps)?;
        let output = bridge::adb(serial, &["reverse", "--no-rebind", "tcp:0", &gateway.local]);
        gateway.port = output
            .as_ref()
            .ok()
            .and_then(|output| String::from_utf8_lossy(output).trim().parse::<u16>().ok())
            .filter(|port| *port != 0)
            .or_else(|| find_reverse_port(serial, &gateway.local))
            .ok_or_else(|| {
                output
                    .err()
                    .unwrap_or_else(|| "ADB did not return the Android gateway port".into())
            })?;
        Ok(gateway)
    }

    fn start_loopback(
        serial: &str,
        upstream: Option<Proxy>,
        limit_kbps: u64,
    ) -> Result<Self, String> {
        let listener = StdListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let local = format!(
            "tcp:{}",
            listener.local_addr().map_err(|e| e.to_string())?.port()
        );

        let credentials = Credentials {
            username: random_token()?,
            password: random_token()?,
        };
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let listener = {
            let _entered = runtime.enter();
            TcpListener::from_std(listener).map_err(|e| e.to_string())?
        };
        let (stop, stopped) = oneshot::channel();
        let stats = Arc::new(Stats::default());
        let state = Arc::new(Relay {
            credentials: credentials.clone(),
            upstream,
            bytes_per_second: limit_kbps.saturating_mul(125),
            next_write: Mutex::new(Instant::now()),
            stats: stats.clone(),
        });
        let worker = thread::Builder::new()
            .name("usb-gateway".into())
            .spawn(move || {
                runtime.block_on(serve(listener, state, stopped));
                runtime.shutdown_background();
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            serial: serial.into(),
            local,
            port: 0,
            credentials,
            stats,
            stop: Some(stop),
            worker: Some(worker),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn username(&self) -> &str {
        &self.credentials.username
    }

    pub fn password(&self) -> &str {
        &self.credentials.password
    }

    pub fn bytes(&self) -> (u64, u64) {
        (
            self.stats.upload.load(Ordering::Relaxed),
            self.stats.download.load(Ordering::Relaxed),
        )
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        // A reconnect may already have cleared this mapping and another
        // service may have reused its Android port. Compare the host endpoint
        // while our Windows listener still owns that unique port.
        if self.port != 0 && find_reverse_port(&self.serial, &self.local) == Some(self.port) {
            let remote = format!("tcp:{}", self.port);
            let _ = bridge::adb(&self.serial, &["reverse", "--remove", &remote]);
        }
        drop(self.stop.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn find_reverse_port(serial: &str, local: &str) -> Option<u16> {
    let output = bridge::adb(serial, &["reverse", "--list"]).ok()?;
    reverse_port(&String::from_utf8_lossy(&output), local)
}

fn reverse_port(mappings: &str, local: &str) -> Option<u16> {
    mappings.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let (_, remote, target) = (fields.next()?, fields.next()?, fields.next()?);
        if target == local {
            return remote
                .strip_prefix("tcp:")?
                .parse::<u16>()
                .ok()
                .filter(|port| *port != 0);
        }
        None
    })
}

fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

struct Relay {
    credentials: Credentials,
    upstream: Option<Proxy>,
    bytes_per_second: u64,
    next_write: Mutex<Instant>,
    stats: Arc<Stats>,
}

async fn serve(listener: TcpListener, relay: Arc<Relay>, mut stopped: oneshot::Receiver<()>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = &mut stopped => break,
            _ = connections.join_next(), if !connections.is_empty() => {},
            result = listener.accept() => match result {
                Ok((stream, _)) if connections.len() < MAX_CONNECTIONS => {
                    connections.spawn(connection(stream, relay.clone()));
                }
                Ok(_) => {},
                Err(_) => time::sleep(Duration::from_millis(100)).await,
            },
        }
    }
    connections.shutdown().await;
}

async fn connection(mut client: TcpStream, relay: Arc<Relay>) -> io::Result<()> {
    let mut remote = time::timeout(HANDSHAKE_TIMEOUT, async {
        let target = protocol::accept(&mut client, &relay.credentials).await?;
        match protocol::dial(relay.upstream.as_ref(), &target).await {
            Ok(remote) => {
                protocol::reply(&mut client, 0).await?;
                Ok(remote)
            }
            Err(e) => {
                let status = match e.kind() {
                    io::ErrorKind::ConnectionRefused => 5,
                    io::ErrorKind::NotFound | io::ErrorKind::TimedOut => 4,
                    _ => 1,
                };
                let _ = protocol::reply(&mut client, status).await;
                Err(e)
            }
        }
    })
    .await??;

    let (client_read, client_write) = client.split();
    let (remote_read, remote_write) = aio::split(&mut remote);
    tokio::try_join!(
        copy(client_read, remote_write, &relay, &relay.stats.upload),
        copy(remote_read, client_write, &relay, &relay.stats.download),
    )?;
    Ok(())
}

async fn copy(
    mut reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
    relay: &Relay,
    counter: &AtomicU64,
) -> io::Result<()> {
    let mut buffer = [0u8; 8192];
    // Reserve at most about 50 ms of bandwidth at once, shared by both
    // directions and by all connections to the device.
    let rate = relay.bytes_per_second;
    let chunk = if rate == 0 {
        buffer.len()
    } else {
        (rate / 20).clamp(1, buffer.len() as u64) as usize
    };
    loop {
        let len = reader.read(&mut buffer[..chunk]).await?;
        let mut data = &buffer[..len];
        if data.is_empty() {
            return writer.shutdown().await;
        }
        if rate != 0 {
            let deadline = {
                let mut next = relay.next_write.lock().unwrap();
                *next =
                    (*next).max(Instant::now()) + Duration::from_secs_f64(len as f64 / rate as f64);
                *next
            };
            time::sleep_until(deadline).await;
        }
        while !data.is_empty() {
            let written = writer.write(data).await?;
            if written == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            counter.fetch_add(written as u64, Ordering::Relaxed);
            data = &data[written..];
        }
        writer.flush().await?;
    }
}

#[cfg(test)]
mod tests;
