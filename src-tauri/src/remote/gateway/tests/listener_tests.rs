//! Client-origin allowlist saves against the real loopback listener.
use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const GATEWAY_HOST: &str = "wardian.tailnet.ts.net";

/// Send one keep-alive pairing preflight and return the status code and the
/// origin the gateway allowed, if any.
async fn pairing_preflight(
    stream: &mut tokio::net::TcpStream,
    origin: &str,
) -> (u16, Option<String>) {
    let request = format!(
        "OPTIONS /remote/client/v1/pairing/submit HTTP/1.1\r\nHost: {GATEWAY_HOST}\r\n\
         Origin: {origin}\r\nAccess-Control-Request-Method: POST\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    let mut buffer = [0_u8; 1024];
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(end) = response.windows(4).position(|window| window == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&response[..end]).to_ascii_lowercase();
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map(|value| value.trim().parse::<usize>().unwrap());
                let complete = match length {
                    Some(length) => response.len() >= end + 4 + length,
                    None if head.contains("transfer-encoding: chunked") => {
                        response.ends_with(b"0\r\n\r\n")
                    }
                    None => true,
                };
                if complete {
                    break;
                }
            }
            let read = stream.read(&mut buffer).await.unwrap();
            assert_ne!(read, 0, "the gateway closed the client's connection");
            response.extend_from_slice(&buffer[..read]);
        }
    })
    .await
    .expect("the gateway accepted the connection but never answered");
    let head = String::from_utf8_lossy(&response).into_owned();
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("status line");
    let allowed = head.lines().find_map(|line| {
        line.to_ascii_lowercase()
            .starts_with("access-control-allow-origin:")
            .then(|| line.split_once(':').unwrap().1.trim().to_string())
    });
    (status, allowed)
}

#[tokio::test]
async fn saved_client_origins_reach_pairing_through_the_running_listener() {
    let temp = tempfile::tempdir().expect("temp home");
    let _home = WardianHomeEnvGuard::set_async(temp.path()).await;
    let addr = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let mut saved = config();
    saved.loopback_port = addr.port();
    let app = tauri::test::mock_app();
    app.manage(AppState::new());
    let listener = crate::remote::listener::RemoteListener::default();
    // Mirrors the settings save: persist, then configure with a fresh router.
    let save = |config: RemoteGatewayConfig| {
        crate::remote::storage::save_remote_config_at(temp.path(), &config)
            .expect("save gateway config");
        let router = client_namespace_router(RemoteGatewayContext {
            app: app.handle().clone(),
            config: config.clone(),
        });
        listener.configure(config, addr, router)
    };

    save(saved.clone()).await.unwrap();
    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
    assert_eq!(
        pairing_preflight(&mut client, "https://client.example").await,
        (403, None)
    );
    for origin in ["https://client.example", "https://other.example"] {
        saved.client_origin_allowlist.push(origin.to_string());
        save(saved.clone()).await.unwrap();
        let (status, allowed) = pairing_preflight(&mut client, origin).await;
        assert!((200..300).contains(&status), "preflight status {status}");
        assert_eq!(allowed.as_deref(), Some(origin));
    }
    saved
        .client_origin_allowlist
        .retain(|origin| origin != "https://client.example");
    save(saved).await.unwrap();
    assert_eq!(
        pairing_preflight(&mut client, "https://client.example").await,
        (403, None)
    );
    assert_eq!(
        pairing_preflight(&mut client, "https://other.example")
            .await
            .1
            .as_deref(),
        Some("https://other.example")
    );
    listener.shutdown().await.unwrap();
}
