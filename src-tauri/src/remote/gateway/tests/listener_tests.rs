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

const ORIGIN_X: &str = "https://client.example";
const ORIGIN_Y: &str = "https://other.example";

fn client_session(
    gateway: &RemoteGatewayConfig,
    client_origin: &str,
) -> crate::remote::models::RemoteClientSessionRecord {
    crate::remote::models::RemoteClientSessionRecord {
        session_id: format!("session-{client_origin}"),
        device_id: "client-device".to_string(),
        client_origin: client_origin.to_string(),
        gateway_origin: gateway.canonical_origin.clone(),
        audience: RemoteCredentialAudience::PairedClientV1,
        gateway_identity_fingerprint: gateway.gateway_identity_fingerprint.clone(),
        read_grants: vec![RemoteReadGrant::AgentsRead],
        send_grants: Vec::new(),
        idempotency_namespace: None,
        idempotency_expires_at_ms: None,
        expires_at_ms: i64::MAX,
        revoked: false,
    }
}

fn client_offer(
    gateway: &RemoteGatewayConfig,
    client_origin: &str,
) -> crate::remote::models::PairingOfferRecord {
    crate::remote::models::PairingOfferRecord {
        offer_id: format!("offer-{client_origin}"),
        nonce: "nonce".to_string(),
        canonical_origin: gateway.canonical_origin.clone(),
        gateway_identity_fingerprint: gateway.gateway_identity_fingerprint.clone(),
        credential_kind: DeviceCredentialKind::PairedClient,
        audience: RemoteCredentialAudience::PairedClientV1,
        client_origin: Some(client_origin.to_string()),
        read_grants: vec![RemoteReadGrant::AgentsRead],
        expires_at_ms: i64::MAX,
        used: false,
    }
}

/// The gateway a router was built for, allowing both test origins.
fn retained_gateway() -> RemoteGatewayConfig {
    let mut config = client_config();
    config.client_origin_allowlist = vec![ORIGIN_X.to_string(), ORIGIN_Y.to_string()];
    config
}

// The next two tests replay a request that read the saved configuration, saw
// ORIGIN_X removed, and resumed only after the settings changed again. Calling
// the revocation step with what that request captured makes the interleaving
// deterministic.

#[tokio::test]
async fn a_stale_removal_spares_authority_issued_after_the_origin_returns() {
    let temp = tempfile::tempdir().expect("temp home");
    let _home = WardianHomeEnvGuard::set_async(temp.path()).await;
    let app = tauri::test::mock_app();
    app.manage(AppState::new());
    let state = app.state::<AppState>();
    let gateway = retained_gateway();
    let stale_request = RemoteGatewayContext {
        app: app.handle().clone(),
        config: gateway.clone(),
    };

    // ORIGIN_X is saved again and its client authenticates.
    crate::remote::storage::save_remote_config_at(temp.path(), &gateway).unwrap();
    state
        .remote_runtime
        .lock()
        .await
        .client_sessions
        .insert("fresh-x".to_string(), client_session(&gateway, ORIGIN_X));
    revoke_unsaved_client_authority(&stale_request, Some(ORIGIN_X)).await;
    assert!(state
        .remote_runtime
        .lock()
        .await
        .client_sessions
        .contains_key("fresh-x"));

    // While the removal stays saved, only ORIGIN_X loses its authority.
    let mut removed = gateway.clone();
    removed.client_origin_allowlist = vec![ORIGIN_Y.to_string()];
    crate::remote::storage::save_remote_config_at(temp.path(), &removed).unwrap();
    state
        .remote_runtime
        .lock()
        .await
        .client_sessions
        .insert("kept-y".to_string(), client_session(&gateway, ORIGIN_Y));
    revoke_unsaved_client_authority(&stale_request, Some(ORIGIN_X)).await;
    let runtime = state.remote_runtime.lock().await;
    assert!(!runtime.client_sessions.contains_key("fresh-x"));
    assert!(runtime.client_sessions.contains_key("kept-y"));
}

#[tokio::test]
async fn a_request_from_a_replaced_gateway_spares_the_replacement_authority() {
    let temp = tempfile::tempdir().expect("temp home");
    let _home = WardianHomeEnvGuard::set_async(temp.path()).await;
    let app = tauri::test::mock_app();
    app.manage(AppState::new());
    let state = app.state::<AppState>();
    let retired = retained_gateway();
    let mut replacement = retired.clone();
    replacement.canonical_origin = "https://replacement.tailnet.ts.net".to_string();
    replacement.gateway_identity_public_key = "pub-replacement".to_string();
    replacement.gateway_identity_fingerprint = "fp-replacement".to_string();
    replacement.client_origin_allowlist = vec![ORIGIN_Y.to_string()];

    // Settings replaced the gateway, and the replacement issued its own
    // session and pairing offer before the retired request resumed.
    crate::remote::storage::save_remote_config_at(temp.path(), &replacement).unwrap();
    {
        let mut runtime = state.remote_runtime.lock().await;
        runtime
            .client_sessions
            .insert("retired-x".to_string(), client_session(&retired, ORIGIN_X));
        runtime.client_sessions.insert(
            "fresh-y".to_string(),
            client_session(&replacement, ORIGIN_Y),
        );
        runtime.pairing_offers.insert(
            "retired-offer".to_string(),
            client_offer(&retired, ORIGIN_X),
        );
        runtime.pairing_offers.insert(
            "fresh-offer".to_string(),
            client_offer(&replacement, ORIGIN_Y),
        );
    }
    let stale_request = RemoteGatewayContext {
        app: app.handle().clone(),
        config: retired,
    };
    revoke_unsaved_client_authority(&stale_request, Some(ORIGIN_X)).await;

    let runtime = state.remote_runtime.lock().await;
    assert!(!runtime.client_sessions.contains_key("retired-x"));
    assert!(!runtime.pairing_offers.contains_key("retired-offer"));
    assert!(runtime.client_sessions.contains_key("fresh-y"));
    assert!(runtime.pairing_offers.contains_key("fresh-offer"));
}

#[tokio::test]
async fn a_request_from_a_key_only_replacement_spares_the_replacement_authority() {
    let temp = tempfile::tempdir().expect("temp home");
    let _home = WardianHomeEnvGuard::set_async(temp.path()).await;
    let app = tauri::test::mock_app();
    app.manage(AppState::new());
    let state = app.state::<AppState>();
    let retired = retained_gateway();
    // Settings accept a new public key with the same origin and fingerprint.
    // Its save cleared the old authority; the records below are the
    // replacement's own, and look exactly like the retired binding's would.
    let mut replacement = retired.clone();
    replacement.gateway_identity_public_key = "pub-replacement".to_string();
    replacement.client_origin_allowlist = vec![ORIGIN_Y.to_string()];
    crate::remote::storage::save_remote_config_at(temp.path(), &replacement).unwrap();
    {
        let mut runtime = state.remote_runtime.lock().await;
        runtime.client_sessions.insert(
            "fresh-y".to_string(),
            client_session(&replacement, ORIGIN_Y),
        );
        runtime.pairing_offers.insert(
            "fresh-offer".to_string(),
            client_offer(&replacement, ORIGIN_Y),
        );
        runtime.client_sessions.insert(
            "removed-x".to_string(),
            client_session(&replacement, ORIGIN_X),
        );
    }
    let stale_request = RemoteGatewayContext {
        app: app.handle().clone(),
        config: retired,
    };
    // Whether the stale request saw a removed origin or only the key change,
    // it revokes nothing the saved settings still grant.
    revoke_unsaved_client_authority(&stale_request, None).await;
    revoke_unsaved_client_authority(&stale_request, Some(ORIGIN_X)).await;

    let runtime = state.remote_runtime.lock().await;
    assert!(runtime.client_sessions.contains_key("fresh-y"));
    assert!(runtime.pairing_offers.contains_key("fresh-offer"));
    assert!(!runtime.client_sessions.contains_key("removed-x"));
}

#[tokio::test]
async fn a_request_from_a_removed_origin_revokes_only_that_origin() {
    let temp = tempfile::tempdir().expect("temp home");
    let _home = WardianHomeEnvGuard::set_async(temp.path()).await;
    let app = tauri::test::mock_app();
    app.manage(AppState::new());
    let state = app.state::<AppState>();
    let gateway = retained_gateway();
    let mut removed = gateway.clone();
    removed.client_origin_allowlist = vec![ORIGIN_Y.to_string()];
    crate::remote::storage::save_remote_config_at(temp.path(), &removed).unwrap();
    {
        let mut runtime = state.remote_runtime.lock().await;
        runtime
            .client_sessions
            .insert("x".to_string(), client_session(&gateway, ORIGIN_X));
        runtime
            .client_sessions
            .insert("y".to_string(), client_session(&gateway, ORIGIN_Y));
    }
    let router = client_namespace_router(RemoteGatewayContext {
        app: app.handle().clone(),
        config: gateway,
    });
    let request = client_request(
        Method::GET,
        "/remote/client/v1/agents",
        ORIGIN_X,
        Body::empty(),
    );
    let response = router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let runtime = state.remote_runtime.lock().await;
    assert!(!runtime.client_sessions.contains_key("x"));
    assert!(runtime.client_sessions.contains_key("y"));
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
        listener.configure(config, addr, router, |_| async {})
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
