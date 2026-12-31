use android_device::{adb_wire, bridge};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::TcpStream,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, LazyLock, Mutex, Weak,
    },
    time::{Duration, Instant},
};

pub const PACKAGE: &str = "com.androidtools.agent";
const SOCKET: &str = "localabstract:androidtools.agent.v1";
const MAX_REQUEST: usize = 32 * 1024;
const MAX_RESPONSE: usize = 16 * 1024;
const AUTH_UNAVAILABLE: &str =
    "Agent authentication unavailable. Install the debug agent and open it on Android.";
const NOT_LISTENING: &str = "Agent is not listening. Open it on Android or use Restart.";
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static LOCKS: LazyLock<Mutex<HashMap<String, Weak<Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn with_device<T>(serial: &str, run: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    if serial.trim().is_empty() {
        return Err("No Android device selected".into());
    }
    let lock = {
        let mut locks = LOCKS
            .lock()
            .map_err(|_| "Agent device registry unavailable")?;
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(serial).and_then(Weak::upgrade) {
            lock
        } else {
            let lock = Arc::new(Mutex::new(()));
            locks.insert(serial.into(), Arc::downgrade(&lock));
            lock
        }
    };
    let _guard = lock.lock().map_err(|_| "Agent device lock unavailable")?;
    run()
}

pub fn request(serial: &str, command: Value) -> Result<Value, String> {
    with_device(serial, || request_locked(serial, command))
}

pub fn unavailable(error: &str) -> bool {
    matches!(error, AUTH_UNAVAILABLE | NOT_LISTENING)
}

pub fn request_locked(serial: &str, command: Value) -> Result<Value, String> {
    let token = bridge::adb(
        serial,
        &[
            "shell",
            "-T",
            "run-as",
            PACKAGE,
            "cat",
            "files/control.token",
        ],
    )
    .map_err(|error| {
        if error.contains("run-as:") || error.contains("files/control.token") {
            AUTH_UNAVAILABLE.to_owned()
        } else {
            "ADB could not reach the agent app. Check the device connection.".to_owned()
        }
    })?;
    let token = std::str::from_utf8(&token)
        .map_err(|_| "Invalid agent token")?
        .trim();
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid agent token. Restart the debug agent.".into());
    }
    // Use the same ADB transport as ras-inspector, without exposing a forwarded host port.
    let mut stream =
        TcpStream::connect_timeout(&([127, 0, 0, 1], 5037).into(), Duration::from_secs(2))
            .map_err(|error| format!("ADB transport unavailable: {error}"))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| e.to_string())?;
    adb_wire::request(&mut stream, &format!("host:transport:{serial}"))
        .map_err(|e| format!("Device connection unavailable: {e}"))?;
    adb_wire::request(&mut stream, SOCKET).map_err(|error| {
        if error.kind() == std::io::ErrorKind::Other {
            NOT_LISTENING.to_owned()
        } else {
            format!("Agent connection failed: {error}")
        }
    })?;
    authenticated_command(&mut stream, token, command)
}

fn authenticated_command(
    stream: &mut TcpStream,
    token: &str,
    mut command: Value,
) -> Result<Value, String> {
    let fields = command
        .as_object_mut()
        .ok_or("Expected an agent command object")?;
    // An unrelated app could claim the abstract socket name while the agent is down.
    // Verify possession of the app-private key before sending credentials on this socket.
    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce).map_err(|_| "Could not generate agent authentication challenge")?;
    let challenge = hex::encode(nonce);
    let hello = json!({"command":"hello","challenge":challenge});
    let proof = exchange(stream, hello, Duration::from_secs(3))
        .map_err(|_| "Agent authentication failed. Use Repair to install the matching APK.")?;
    let mut proof_bytes = [0; 32];
    hex::decode_to_slice(
        proof["proof"].as_str().unwrap_or_default(),
        &mut proof_bytes,
    )
    .map_err(|_| "Invalid agent authentication proof")?;
    let mut mac =
        Hmac::<Sha256>::new_from_slice(token.as_bytes()).map_err(|_| "Invalid agent key")?;
    mac.update(challenge.as_bytes());
    mac.verify_slice(&proof_bytes)
        .map_err(|_| "Agent identity could not be verified")?;
    fields.insert("token".into(), json!(token));
    let duration = if command["command"] == "check_ip" {
        25
    } else {
        8
    };
    exchange(stream, command, Duration::from_secs(duration))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        thread,
    };

    #[test]
    fn agent_client_never_sends_secrets_to_an_unverified_socket() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let hello: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(hello["command"], "hello");
            assert!(hello.get("token").is_none());
            assert!(hello.get("password").is_none());
            writeln!(
                reader.get_mut(),
                "{}",
                json!({
                    "request_id": hello["request_id"],
                    "ok": true,
                    "proof": "00".repeat(32)
                })
            )
            .unwrap();
            line.clear();
            assert_eq!(reader.read_line(&mut line).unwrap(), 0);
        });
        let mut connection = TcpStream::connect(address).unwrap();
        let error = authenticated_command(
            &mut connection,
            &"ab".repeat(32),
            json!({"command":"start", "password":"secret"}),
        )
        .unwrap_err();
        assert_eq!(error, "Agent identity could not be verified");
        drop(connection);
        server.join().unwrap();
    }
}

fn exchange(
    stream: &mut TcpStream,
    mut message: Value,
    timeout: Duration,
) -> Result<Value, String> {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed).to_string();
    message["request_id"] = json!(id);
    let mut frame = serde_json::to_vec(&message).map_err(|_| "Invalid agent request")?;
    frame.push(b'\n');
    if frame.len() > MAX_REQUEST + 1 {
        return Err("Agent request exceeds 32 KiB".into());
    }
    stream
        .write_all(&frame)
        .map_err(|e| format!("Agent write failed: {e}"))?;
    let mut response = Vec::new();
    let mut buffer = [0; 1024];
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("Agent response timed out".into());
        }
        stream
            .set_read_timeout(Some(remaining))
            .map_err(|e| e.to_string())?;
        let n = stream
            .read(&mut buffer)
            .map_err(|e| format!("Agent response failed: {e}"))?;
        if n == 0 {
            return Err("Agent closed the connection before replying".into());
        }
        let newline = buffer[..n].iter().position(|&b| b == b'\n');
        let len = newline.unwrap_or(n);
        if response.len() + len > MAX_RESPONSE {
            return Err("Agent response exceeds 16 KiB".into());
        }
        response.extend_from_slice(&buffer[..len]);
        if newline.is_some() {
            break;
        }
    }

    let response: Value =
        serde_json::from_slice(&response).map_err(|_| "Malformed agent response")?;
    if response["request_id"] != id {
        return Err("Agent response ID did not match the request".into());
    }
    match response["ok"].as_bool() {
        Some(true) => Ok(response),
        Some(false) => Err(response["error"]
            .as_str()
            .unwrap_or("Agent rejected the command")
            .chars()
            .take(240)
            .collect()),
        None => Err("Malformed agent response".into()),
    }
}
