use super::Credentials;
use crate::proxy_library::Proxy;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};

const SOCKS_VERSION: u8 = 5;
const AUTH_USER_PASSWORD: u8 = 2;
const AUTH_NONE: u8 = 0;
const AUTH_VERSION: u8 = 1;
const CONNECT: u8 = 1;
const IPV4: u8 = 1;
const DOMAIN: u8 = 3;
const IPV6: u8 = 4;
const MAX_CONNECT_HEADERS: usize = 16 * 1024;

pub(super) trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub(super) struct Target {
    host: String,
    port: u16,
}

impl Target {
    fn authority(&self) -> String {
        if self.host.parse::<Ipv6Addr>().is_ok() {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    fn encode(&self, request: &mut Vec<u8>) {
        match self.host.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) => {
                request.push(IPV4);
                request.extend(ip.octets());
            }
            Ok(IpAddr::V6(ip)) => {
                request.push(IPV6);
                request.extend(ip.octets());
            }
            Err(_) => {
                request.push(DOMAIN);
                request.push(self.host.len() as u8);
                request.extend(self.host.as_bytes());
            }
        }
        request.extend(self.port.to_be_bytes());
    }
}

fn protocol_error(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

async fn octet_string(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut value = vec![0; reader.read_u8().await? as usize];
    reader.read_exact(&mut value).await?;
    Ok(value)
}

async fn address(reader: &mut (impl AsyncRead + Unpin), kind: u8) -> io::Result<String> {
    match kind {
        IPV4 => {
            let mut bytes = [0; 4];
            reader.read_exact(&mut bytes).await?;
            Ok(Ipv4Addr::from(bytes).to_string())
        }
        IPV6 => {
            let mut bytes = [0; 16];
            reader.read_exact(&mut bytes).await?;
            Ok(Ipv6Addr::from(bytes).to_string())
        }
        DOMAIN => {
            let bytes = octet_string(reader).await?;
            if bytes.is_empty()
                || !bytes
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(b))
            {
                return Err(protocol_error("Invalid SOCKS5 hostname"));
            }
            String::from_utf8(bytes).map_err(|_| protocol_error("Invalid SOCKS5 hostname"))
        }
        _ => Err(protocol_error("Unknown SOCKS5 address type")),
    }
}

pub(super) async fn accept(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    credentials: &Credentials,
) -> io::Result<Target> {
    if stream.read_u8().await? != SOCKS_VERSION {
        return Err(protocol_error("Expected SOCKS5 greeting"));
    }
    if !octet_string(stream).await?.contains(&AUTH_USER_PASSWORD) {
        stream.write_all(&[SOCKS_VERSION, 0xff]).await?;
        return Err(protocol_error("SOCKS5 client must offer authentication"));
    }
    stream
        .write_all(&[SOCKS_VERSION, AUTH_USER_PASSWORD])
        .await?;
    if stream.read_u8().await? != AUTH_VERSION {
        return Err(protocol_error("Unknown SOCKS5 authentication version"));
    }
    let username = octet_string(stream).await?;
    let password = octet_string(stream).await?;
    if username != credentials.username.as_bytes() || password != credentials.password.as_bytes() {
        stream.write_all(&[AUTH_VERSION, 1]).await?;
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    stream.write_all(&[AUTH_VERSION, 0]).await?;

    let mut header = [0; 4];
    stream.read_exact(&mut header).await?;
    if header[0] != SOCKS_VERSION || header[2] != 0 {
        return Err(protocol_error("Invalid SOCKS5 request"));
    }
    if header[1] != CONNECT {
        reply(stream, 7).await?;
        return Err(protocol_error("Only SOCKS5 CONNECT is supported"));
    }
    let host = match address(stream, header[3]).await {
        Ok(host) => host,
        Err(e) => {
            reply(stream, 8).await?;
            return Err(e);
        }
    };
    let port = stream.read_u16().await?;
    if port == 0 {
        reply(stream, 1).await?;
        return Err(protocol_error("Invalid SOCKS5 port"));
    }
    Ok(Target { host, port })
}

pub(super) async fn reply(stream: &mut (impl AsyncWrite + Unpin), status: u8) -> io::Result<()> {
    stream
        .write_all(&[SOCKS_VERSION, status, 0, IPV4, 0, 0, 0, 0, 0, 0])
        .await
}

pub(super) async fn dial(proxy: Option<&Proxy>, target: &Target) -> io::Result<Box<dyn Stream>> {
    let Some(proxy) = proxy else {
        return Ok(Box::new(
            TcpStream::connect((target.host.as_str(), target.port)).await?,
        ));
    };
    let tcp = TcpStream::connect((proxy.host.as_str(), proxy.port)).await?;
    match proxy.kind.as_str() {
        "socks5" => {
            let mut stream = tcp;
            socks_connect(&mut stream, proxy, target).await?;
            Ok(Box::new(stream))
        }
        "http" => {
            let mut stream = tcp;
            http_connect(&mut stream, proxy, target).await?;
            Ok(Box::new(stream))
        }
        "https" => {
            let connector = native_tls::TlsConnector::new().map_err(io::Error::other)?;
            let connector = tokio_native_tls::TlsConnector::from(connector);
            let mut stream = connector
                .connect(&proxy.host, tcp)
                .await
                .map_err(io::Error::other)?;
            http_connect(&mut stream, proxy, target).await?;
            Ok(Box::new(stream))
        }
        _ => Err(protocol_error("Unsupported upstream proxy type")),
    }
}

async fn socks_connect(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    proxy: &Proxy,
    target: &Target,
) -> io::Result<()> {
    let method = if proxy.username.is_empty() && proxy.password.is_empty() {
        AUTH_NONE
    } else {
        AUTH_USER_PASSWORD
    };
    stream.write_all(&[SOCKS_VERSION, 1, method]).await?;
    let mut response = [0; 2];
    stream.read_exact(&mut response).await?;
    if response != [SOCKS_VERSION, method] {
        return Err(protocol_error(
            "Upstream SOCKS5 rejected the authentication method",
        ));
    }
    if method == AUTH_USER_PASSWORD {
        let username = proxy.username.as_bytes();
        let password = proxy.password.as_bytes();
        let username_len = u8::try_from(username.len())
            .map_err(|_| protocol_error("SOCKS5 upstream username exceeds 255 bytes"))?;
        let password_len = u8::try_from(password.len())
            .map_err(|_| protocol_error("SOCKS5 upstream password exceeds 255 bytes"))?;
        let mut auth = vec![AUTH_VERSION, username_len];
        auth.extend(username);
        auth.push(password_len);
        auth.extend(password);
        stream.write_all(&auth).await?;
        stream.read_exact(&mut response).await?;
        if response != [AUTH_VERSION, 0] {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    let mut request = vec![SOCKS_VERSION, CONNECT, 0];
    target.encode(&mut request);
    stream.write_all(&request).await?;

    let mut reply = [0; 4];
    stream.read_exact(&mut reply).await?;
    if reply[0] != SOCKS_VERSION || reply[2] != 0 {
        return Err(protocol_error("Invalid upstream SOCKS5 reply"));
    }
    if reply[1] != 0 {
        return Err(match reply[1] {
            2 => io::ErrorKind::PermissionDenied,
            4 => io::ErrorKind::NotFound,
            5 => io::ErrorKind::ConnectionRefused,
            _ => io::ErrorKind::Other,
        }
        .into());
    }
    address(stream, reply[3]).await?;
    stream.read_u16().await?;
    Ok(())
}

async fn http_connect(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    proxy: &Proxy,
    target: &Target,
) -> io::Result<()> {
    let authority = target.authority();
    let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if !proxy.username.is_empty() || !proxy.password.is_empty() {
        let auth = STANDARD.encode(format!("{}:{}", proxy.username, proxy.password));
        request.push_str(&format!("Proxy-Authorization: Basic {auth}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;
    stream.flush().await?;

    // Do not consume any tunneled bytes (for example an early server banner).
    let mut header = Vec::new();
    while header.len() < MAX_CONNECT_HEADERS {
        header.push(stream.read_u8().await?);
        if header.ends_with(b"\r\n\r\n") {
            let first_line = header
                .split(|byte| *byte == b'\n')
                .next()
                .unwrap_or_default();
            let mut words = first_line.split(|b| b.is_ascii_whitespace());
            let version = words.next().unwrap_or_default();
            let status = words
                .next()
                .and_then(|word| std::str::from_utf8(word).ok())
                .and_then(|word| word.parse::<u16>().ok());
            if !matches!(version, b"HTTP/1.0" | b"HTTP/1.1") {
                return Err(protocol_error("Invalid upstream CONNECT response"));
            }
            return match status {
                Some(200..=299) => Ok(()),
                Some(407) => Err(io::ErrorKind::PermissionDenied.into()),
                _ => Err(io::Error::other("Upstream proxy rejected CONNECT")),
            };
        }
    }
    Err(protocol_error("Upstream CONNECT headers exceed 16 KiB"))
}
