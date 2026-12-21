//! Opt-in isolated desktop Core consumer smoke; no system VPN or settings.
//! Uses the existing Polaris gRPC client, not a second protocol implementation.
use polaris_singbox_grpc::{daemon, Endpoint, SingBoxApiClient};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 3 {
        return Err("usage: core-smoke <isolated-api-port> <isolated-mixed-port>".into());
    }
    let port: u16 = args[1].parse()?;
    let mixed: u16 = args[2].parse()?;
    if port < 1024 || mixed < 1024 || port == mixed {
        return Err("distinct unprivileged loopback ports required".into());
    }
    let secret = std::env::var("POLARIS_SLINT_FIXTURE_SECRET")?;
    if secret.is_empty() {
        return Err("fixture API secret must not be empty".into());
    }
    // The library returns a lazy channel. Wait for the fixture listener
    // explicitly before capturing the first authenticated transport.
    timeout(Duration::from_secs(15), async {
        loop {
            if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)).await {
                drop(stream);
                break;
            }
            sleep(Duration::from_millis(125)).await;
        }
    })
    .await?;
    let api = SingBoxApiClient::connect_captured(Endpoint::new("127.0.0.1", port), secret).await?;
    let http = TcpListener::bind("127.0.0.1:0").await?;
    let http_port = http.local_addr()?.port();
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut socket, peer) = http.accept().await?;
            if !peer.ip().is_loopback() {
                return Err(std::io::Error::other("non-loopback peer"));
            }
            let mut request = vec![0u8; 2048];
            let n = socket.read(&mut request).await?;
            if n == 0 {
                return Err(std::io::Error::other("empty request"));
            }
            socket.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 17\r\n\r\npolaris-slnt-test").await?;
        }
        Ok::<_, std::io::Error>(())
    });

    let mut before = None;
    for _ in 0..2 {
        let identity = api
            .get_runtime_config_status(daemon::RuntimeConfigStatusRequest {
                contract_version: 1,
                transaction_id: String::new(),
                runtime_incarnation: String::new(),
            })
            .await?
            .active
            .ok_or("no live runtime identity")?;
        if identity.incarnation.is_empty() {
            return Err("empty runtime incarnation".into());
        }
        let status_identity = (identity.incarnation, identity.applied_revision);
        if let Some(prior) = &before {
            if prior != &status_identity {
                return Err("runtime identity changed across views".into());
            }
        } else {
            before = Some(status_identity);
        }
        // Deliberately one stream; it is fully out of scope before creating the next.
        let mut stream = api.open_status_stream(200_000_000).await?;
        let first = timeout(Duration::from_secs(5), stream.message())
            .await??
            .ok_or("missing first status frame")?;
        let mut request = TcpStream::connect(("127.0.0.1", mixed)).await?;
        let target = format!(
            "GET http://127.0.0.1:{http_port}/ HTTP/1.1\r\nHost: 127.0.0.1:{http_port}\r\nConnection: close\r\n\r\n"
        );
        request.write_all(target.as_bytes()).await?;
        let mut body = Vec::new();
        timeout(Duration::from_secs(5), request.read_to_end(&mut body)).await??;
        if !body.ends_with(b"polaris-slnt-test") {
            return Err("loopback flow did not reach target".into());
        }
        timeout(Duration::from_secs(6), async {
            while let Some(frame) = stream.message().await? {
                if frame.traffic_available
                    && frame.uplink_total > first.uplink_total
                    && frame.downlink_total > first.downlink_total
                {
                    return Ok::<_, Box<dyn std::error::Error>>(());
                }
            }
            Err(std::io::Error::other("no nonzero traffic delta").into())
        })
        .await??;
        drop(stream);
        println!("attached → positive loopback transfer → detached");
    }
    timeout(Duration::from_secs(3), server).await???;
    println!("two successive views measured from one live Core incarnation and applied revision");
    Ok(())
}
