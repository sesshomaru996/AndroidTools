use super::*;

fn credentials() -> Credentials {
    Credentials {
        username: "user".into(),
        password: "pass".into(),
    }
}

#[test]
fn reverse_mapping_is_identified_by_its_windows_endpoint() {
    let mappings = "host tcp:31000 tcp:32000\r\nhost tcp:31001 tcp:32001\r\n";
    assert_eq!(reverse_port(mappings, "tcp:32001"), Some(31001));
    assert_eq!(reverse_port(mappings, "tcp:31001"), None);
    assert_eq!(
        reverse_port("host tcp:31001 tcp:32002\r\n", "tcp:32001"),
        None
    );
}

async fn socks_client(port: u16, request: &[u8]) -> TcpStream {
    authenticated_client(port, &credentials(), request).await
}

async fn authenticated_client(port: u16, credentials: &Credentials, request: &[u8]) -> TcpStream {
    let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    client.write_all(&[5, 2, 0, 2]).await.unwrap();
    let mut reply = [0; 2];
    client.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply, [5, 2]);
    let mut auth = vec![1, credentials.username.len() as u8];
    auth.extend(credentials.username.as_bytes());
    auth.push(credentials.password.len() as u8);
    auth.extend(credentials.password.as_bytes());
    client.write_all(&auth).await.unwrap();
    client.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply, [1, 0]);
    client.write_all(request).await.unwrap();
    let mut result = [0; 10];
    client.read_exact(&mut result).await.unwrap();
    assert_eq!(result, [5, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    client
}

async fn listener() -> TcpListener {
    TcpListener::bind(("127.0.0.1", 0)).await.unwrap()
}

fn start_test_gateway(
    listener: TcpListener,
    upstream: Option<Proxy>,
    bytes_per_second: u64,
) -> (oneshot::Sender<()>, Arc<Stats>, tokio::task::JoinHandle<()>) {
    let (stop, stopped) = oneshot::channel();
    let stats = Arc::new(Stats::default());
    let relay = Relay {
        credentials: credentials(),
        upstream,
        bytes_per_second,
        next_write: Mutex::new(Instant::now()),
        stats: stats.clone(),
    };
    let task = tokio::spawn(serve(listener, Arc::new(relay), stopped));
    (stop, stats, task)
}

#[tokio::test]
async fn direct_gateway_authenticates_relays_limits_counts_and_stops() {
    time::timeout(Duration::from_secs(15), async {
        let destination = listener().await;
        let target = destination.local_addr().unwrap().port();
        let remote = tokio::spawn(async move {
            let (mut peer, _) = destination.accept().await.unwrap();
            let mut payload = Vec::new();
            peer.read_to_end(&mut payload).await.unwrap();
            assert_eq!(payload, b"ping");
            peer.write_all(b"pong").await.unwrap();
        });

        let gateway = listener().await;
        let port = gateway.local_addr().unwrap().port();
        let (stop, stats, task) = start_test_gateway(gateway, None, 100);

        let mut rejected = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        // A client cannot select the unauthenticated method.
        rejected.write_all(&[5, 1, 0]).await.unwrap();
        let mut reply = [0; 2];
        rejected.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [5, 0xff]);
        assert_eq!(rejected.read(&mut reply).await.unwrap(), 0);

        let mut rejected = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        rejected.write_all(&[5, 1, 2]).await.unwrap();
        rejected.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [5, 2]);
        rejected.write_all(b"\x01\x04user\x04fail").await.unwrap();
        rejected.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [1, 1]);
        assert_eq!(rejected.read(&mut reply).await.unwrap(), 0);

        let mut request = vec![5, 1, 0, 3, 9];
        request.extend(b"localhost");
        request.extend(target.to_be_bytes());
        let mut client = socks_client(port, &request).await;
        let start = Instant::now();
        client.write_all(b"ping").await.unwrap();
        client.shutdown().await.unwrap();
        let mut payload = Vec::new();
        client.read_to_end(&mut payload).await.unwrap();
        assert_eq!(payload, b"pong");
        assert!(start.elapsed() >= Duration::from_millis(80));
        assert_eq!(stats.upload.load(Ordering::Relaxed), 4);
        assert_eq!(stats.download.load(Ordering::Relaxed), 4);
        remote.await.unwrap();

        // Shutdown must cancel in-flight handshakes rather than wait for their timeout.
        let mut idle = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        idle.write_all(&[5, 1, 2]).await.unwrap();
        idle.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [5, 2]);
        drop(stop);
        task.await.unwrap();
        assert_eq!(idle.read(&mut reply).await.unwrap(), 0);
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn http_upstream_preserves_ipv6_authority_auth_and_early_payload() {
    time::timeout(Duration::from_secs(5), async {
        let upstream = listener().await;
        let proxy = proxy("http", &upstream);
        let mock = tokio::spawn(async move {
            let (mut stream, _) = upstream.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            assert_eq!(
                request,
                b"CONNECT [2001:db8::1]:443 HTTP/1.1\r\nHost: [2001:db8::1]:443\r\nProxy-Authorization: Basic dXNlcjpwYXNz\r\n\r\n"
            );
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\nbanner").await.unwrap();
        });
        let gateway = listener().await;
        let port = gateway.local_addr().unwrap().port();
        let (stop, _, task) = start_test_gateway(gateway, Some(proxy), 0);
        let mut request = vec![5, 1, 0, 4];
        request.extend("2001:db8::1".parse::<std::net::Ipv6Addr>().unwrap().octets());
        request.extend(443u16.to_be_bytes());
        let mut client = socks_client(port, &request).await;
        let mut banner = [0; 6];
        client.read_exact(&mut banner).await.unwrap();
        assert_eq!(&banner, b"banner");
        mock.await.unwrap();
        drop(stop);
        task.await.unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn socks_upstream_preserves_hostname_for_remote_resolution() {
    time::timeout(Duration::from_secs(5), async {
        let upstream = listener().await;
        let proxy = proxy("socks5", &upstream);
        let request = b"\x05\x01\x00\x03\x0bexample.com\x00\x35";
        let mock = tokio::spawn(async move {
            let (mut stream, _) = upstream.accept().await.unwrap();
            let mut greeting = [0; 3];
            stream.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [5, 1, 2]);
            stream.write_all(&[5, 2]).await.unwrap();
            let mut auth = [0; 11];
            stream.read_exact(&mut auth).await.unwrap();
            assert_eq!(&auth, b"\x01\x04user\x04pass");
            stream.write_all(&[1, 0]).await.unwrap();
            let mut target = [0; 18];
            stream.read_exact(&mut target).await.unwrap();
            assert_eq!(&target, request);
            stream
                .write_all(b"\x05\x00\x00\x01\x00\x00\x00\x00\x00\x00dns")
                .await
                .unwrap();
        });
        let gateway = listener().await;
        let port = gateway.local_addr().unwrap().port();
        let (stop, _, task) = start_test_gateway(gateway, Some(proxy), 0);
        let mut client = socks_client(port, request).await;
        let mut payload = [0; 3];
        client.read_exact(&mut payload).await.unwrap();
        assert_eq!(&payload, b"dns");
        mock.await.unwrap();
        drop(stop);
        task.await.unwrap();
    })
    .await
    .unwrap();
}

fn proxy(kind: &str, listener: &TcpListener) -> Proxy {
    let mut proxy = Proxy::default();
    proxy.kind = kind.into();
    proxy.host = "127.0.0.1".into();
    proxy.port = listener.local_addr().unwrap().port();
    proxy.username = "user".into();
    proxy.password = "pass".into();
    proxy
}

// Run with: cargo test -p RustAndroidScrcpy --bin AndroidTools benchmark_20_gateway_sessions -- --ignored --nocapture
// Measures loopback relay and scheduling only, without ADB, USB, Android, or an upstream proxy.
#[tokio::test]
#[ignore = "synthetic throughput benchmark"]
async fn benchmark_20_gateway_sessions() {
    const SESSIONS: usize = 20;
    const CHUNK_BYTES: usize = 64 * 1024;
    const CHUNKS: usize = 64;
    const PAYLOAD: u64 = (CHUNK_BYTES * CHUNKS) as u64;

    time::timeout(Duration::from_secs(60), async {
        let mut sessions = Vec::with_capacity(SESSIONS);
        for id in 0..SESSIONS {
            let target = listener().await;
            let mut request = vec![5, 1, 0, 1, 127, 0, 0, 1];
            request.extend(target.local_addr().unwrap().port().to_be_bytes());
            let gateway = Gateway::start_loopback("benchmark", None, 0).unwrap();
            let port = gateway.local.strip_prefix("tcp:").unwrap().parse().unwrap();
            let client = authenticated_client(port, &gateway.credentials, &request).await;
            let peer = target.accept().await.unwrap().0;
            let data: Vec<_> = (0..CHUNK_BYTES * CHUNKS)
                .map(|offset| ((offset ^ (offset >> 8) ^ (offset >> 16)) + id * 37) as u8)
                .collect();
            sessions.push((id, gateway, client, peer, data));
        }

        let mut transfers = JoinSet::new();
        let started = Instant::now();
        for (id, gateway, mut client, mut peer, data) in sessions {
            transfers.spawn(async move {
                let (mut client_read, mut client_write) = client.split();
                let (mut peer_read, mut peer_write) = peer.split();
                let (_, _, echoed) = tokio::try_join!(
                    async {
                        client_write.write_all(&data).await?;
                        client_write.shutdown().await
                    },
                    async {
                        let mut received = vec![0; CHUNK_BYTES];
                        for (block, expected) in data.chunks_exact(CHUNK_BYTES).enumerate() {
                            client_read.read_exact(&mut received).await?;
                            assert!(received == expected, "session {id}, block {block} corrupted");
                        }
                        assert_eq!(client_read.read_u8().await.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
                        Ok(())
                    },
                    async {
                        let echoed = aio::copy(&mut peer_read, &mut peer_write).await?;
                        peer_write.shutdown().await?;
                        Ok(echoed)
                    },
                ).unwrap();

                assert_eq!(echoed, PAYLOAD, "session {id} echo server bytes");
                assert_eq!(gateway.bytes(), (PAYLOAD, PAYLOAD), "session {id} gateway counters");
                (started.elapsed(), gateway)
            });
        }

        let mut completed = Vec::with_capacity(SESSIONS);
        let mut fastest = Duration::MAX;
        let mut slowest = Duration::ZERO;
        while let Some(result) = transfers.join_next().await {
            let (elapsed, gateway) = result.unwrap();
            fastest = fastest.min(elapsed);
            slowest = slowest.max(elapsed);
            completed.push(gateway);
        }
        assert_eq!(completed.len(), SESSIONS);
        let aggregate_mib = (SESSIONS as u64 * PAYLOAD * 2) as f64 / 1_048_576.0;
        println!(
            "{SESSIONS} concurrent gateways: {aggregate_mib:.0} MiB verified in {:.3} s ({:.1} MiB/s aggregate duplex); first/last session {:.3}/{:.3} s",
            slowest.as_secs_f64(),
            aggregate_mib / slowest.as_secs_f64(),
            fastest.as_secs_f64(),
            slowest.as_secs_f64(),
        );
    }).await.unwrap();
}
