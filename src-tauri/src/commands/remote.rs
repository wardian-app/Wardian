use crate::remote::models::{
    DeviceRecord, PendingPairingDecision, PendingPairingRequestRecord, RemoteAccessStatus,
    RemoteAgentActionRequest, RemoteAuditRecord, RemoteDeviceStore, RemoteGatewayConfig,
    RemotePendingPairingRequest, RemoteSetupCheckResult, REMOTE_AUDIT_SCHEMA_VERSION,
};
use tauri::Manager;

/// Sends a desktop Inbox provider choice through the same durable idempotency
/// path used by authenticated remote Inbox actions.
#[tauri::command]
pub async fn submit_inbox_provider_choice(
    app: tauri::AppHandle,
    session_id: String,
    prompt: String,
    inbox_item_id: String,
) -> Result<(), String> {
    crate::remote::operations::run_remote_agent_action(
        &app,
        RemoteAgentActionRequest {
            action: "send_prompt".to_string(),
            target: session_id,
            prompt: Some(prompt),
            input_mode: Some(wardian_core::control::MessageInputMode::Message),
            inbox_item_id: Some(inbox_item_id),
            attachment_ids: Vec::new(),
            submission_id: None,
            chat_composer: false,
        },
    )
    .await
    .map(|_| ())
}

fn canonicalized_remote_gateway_config(
    config: &RemoteGatewayConfig,
) -> Result<RemoteGatewayConfig, String> {
    let mut normalized = config.clone();
    normalized.client_origin_allowlist =
        crate::remote::policy::canonicalized_client_origins(&config.client_origin_allowlist)?;
    if !config.enabled {
        return Ok(normalized);
    }
    let origin = crate::remote::policy::CanonicalOrigin::parse(&config.canonical_origin)?;
    normalized.canonical_origin = origin.raw().to_string();
    if !crate::remote::policy::is_loopback_bind_host(&config.loopback_host) {
        return Err("Remote gateway must bind to loopback in v1".to_string());
    }
    Ok(normalized)
}

fn validate_remote_gateway_config(config: &RemoteGatewayConfig) -> Result<(), String> {
    canonicalized_remote_gateway_config(config).map(|_| ())
}

fn remote_access_status_for_config(config: Option<&RemoteGatewayConfig>) -> RemoteAccessStatus {
    match config {
        Some(config) if config.enabled && validate_remote_gateway_config(config).is_ok() => {
            RemoteAccessStatus::Enabled
        }
        Some(config) if config.enabled => RemoteAccessStatus::NeedsRepair,
        _ => RemoteAccessStatus::Disabled,
    }
}

#[tauri::command]
pub fn load_remote_access_status() -> Result<RemoteAccessStatus, String> {
    let config = crate::remote::storage::load_remote_config()?;
    Ok(remote_access_status_for_config(config.as_ref()))
}

#[tauri::command]
pub fn load_remote_gateway_config() -> Result<Option<RemoteGatewayConfig>, String> {
    crate::remote::storage::load_remote_config()
}

#[tauri::command]
pub async fn load_remote_gateway_bind_failure(
    app: tauri::AppHandle,
) -> Result<Option<String>, String> {
    let Some(config) = crate::remote::storage::load_remote_config()? else {
        return Ok(None);
    };
    let state = app.state::<crate::state::AppState>();
    Ok(state.remote_listener.bind_failure(&config).await)
}

#[tauri::command]
pub async fn load_remote_setup_check(
    app: tauri::AppHandle,
) -> Result<RemoteSetupCheckResult, String> {
    let state = app.state::<crate::state::AppState>();
    Ok(crate::remote::setup_check::load_remote_setup_check(&state.remote_listener).await)
}

#[tauri::command]
pub async fn save_remote_gateway_config(
    app: tauri::AppHandle,
    config: RemoteGatewayConfig,
) -> Result<RemoteGatewayConfig, String> {
    let state = app.state::<crate::state::AppState>();
    let _config_guard = state.remote_gateway_config_lock.lock().await;
    let previous_config = crate::remote::storage::load_remote_config().ok().flatten();
    let saved = save_remote_gateway_config_with_starter(config, |_| {})?;
    {
        let mut runtime = state.remote_runtime.lock().await;
        crate::remote::auth::invalidate_client_authority_for_config_change(
            &mut runtime,
            previous_config.as_ref(),
            &saved,
        );
    }
    crate::remote::gateway::configure_remote_gateway(app.clone(), saved.clone()).await?;
    Ok(saved)
}

fn save_remote_gateway_config_with_starter(
    config: RemoteGatewayConfig,
    start_gateway: impl FnOnce(RemoteGatewayConfig),
) -> Result<RemoteGatewayConfig, String> {
    let config = canonicalized_remote_gateway_config(&config)?;
    let saved = crate::remote::storage::save_remote_config(&config)?;
    start_gateway(saved.clone());
    Ok(saved)
}

#[tauri::command]
pub fn list_remote_devices() -> Result<Vec<DeviceRecord>, String> {
    Ok(crate::remote::storage::load_device_store()?.devices)
}

fn pending_pairing_to_dto(request: &PendingPairingRequestRecord) -> RemotePendingPairingRequest {
    RemotePendingPairingRequest {
        request_id: request.request_id.clone(),
        device_label: request.device_label.clone(),
        public_key_fingerprint: request.public_key_fingerprint.clone(),
        canonical_origin: request.canonical_origin.clone(),
        credential_kind: request.credential_kind,
        audience: request.audience,
        client_origin: request.client_origin.clone(),
        read_grants: request.read_grants.clone(),
        send_grants: request.send_grants.clone(),
        submitted_at: millis_to_rfc3339(request.submitted_at_ms),
        expires_at: millis_to_rfc3339(request.expires_at_ms),
    }
}

fn active_pending_pairing_requests(
    runtime: &mut crate::remote::models::RemoteRuntimeState,
    now_ms: i64,
) -> Vec<RemotePendingPairingRequest> {
    crate::remote::auth::prune_expired_runtime_state(runtime, now_ms);
    runtime
        .pending_pairing_requests
        .values()
        .filter(|request| {
            request.decision == PendingPairingDecision::Pending
                && crate::remote::auth::pending_pairing_request_is_active(request, now_ms)
        })
        .map(pending_pairing_to_dto)
        .collect()
}

#[tauri::command]
pub async fn list_pending_remote_pairing_requests(
    app: tauri::AppHandle,
) -> Result<Vec<RemotePendingPairingRequest>, String> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let state = app.state::<crate::state::AppState>();
    let mut runtime = state.remote_runtime.lock().await;
    Ok(active_pending_pairing_requests(&mut runtime, now_ms))
}

fn device_record_from_pending_pairing(
    request: &PendingPairingRequestRecord,
    paired_at: &str,
) -> DeviceRecord {
    DeviceRecord {
        device_id: request.device_id.clone(),
        label: request.device_label.clone(),
        public_key_spki_der_base64: request.public_key_spki_der_base64.clone(),
        public_key_fingerprint: request.public_key_fingerprint.clone(),
        credential_kind: request.credential_kind,
        audience: request.audience,
        client_origin: request.client_origin.clone(),
        read_grants: request.read_grants.clone(),
        send_grants: request.send_grants.clone(),
        created_at: paired_at.to_string(),
        last_used_at: None,
        revoked_at: None,
    }
}

fn approve_device_in_store(
    store: &mut RemoteDeviceStore,
    request: &PendingPairingRequestRecord,
    paired_at: &str,
) -> Result<(), String> {
    if store.devices.iter().any(|device| {
        device.revoked_at.is_none()
            && device.public_key_fingerprint == request.public_key_fingerprint
    }) {
        return Err("device_already_paired".to_string());
    }
    if store
        .devices
        .iter()
        .any(|device| device.device_id == request.device_id)
    {
        return Err("remote_device_id_already_exists".to_string());
    }
    store
        .devices
        .push(device_record_from_pending_pairing(request, paired_at));
    Ok(())
}

fn remote_audit_origin() -> Option<String> {
    crate::remote::storage::load_remote_config()
        .ok()
        .flatten()
        .and_then(|config| {
            crate::remote::policy::CanonicalOrigin::parse(&config.canonical_origin).ok()
        })
        .map(|origin| origin.raw().to_string())
}

struct DesktopRemoteAuditEvent<'a> {
    origin: Option<&'a str>,
    device_id: Option<&'a str>,
    event_type: &'a str,
    action: &'a str,
    target_type: Option<&'a str>,
    target_id: Option<&'a str>,
    outcome: &'a str,
    error_code: Option<&'a str>,
}

fn append_desktop_remote_audit(event: DesktopRemoteAuditEvent<'_>) {
    let record = RemoteAuditRecord {
        schema_version: REMOTE_AUDIT_SCHEMA_VERSION,
        event_id: crate::remote::crypto::random_url_token(12),
        timestamp: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        request_id: crate::remote::crypto::random_url_token(12),
        device_id: event.device_id.map(str::to_string),
        session_id: None,
        origin: event.origin.map(str::to_string),
        event_type: event.event_type.to_string(),
        action: event.action.to_string(),
        target_type: event.target_type.map(str::to_string),
        target_id: event.target_id.map(str::to_string),
        outcome: event.outcome.to_string(),
        error_code: event.error_code.map(str::to_string),
    };
    if let Err(error) = crate::remote::audit::append_audit_record(&record) {
        crate::utils::logging::log_debug(&format!("[Wardian] remote audit append failed: {error}"));
    }
}

#[tauri::command]
pub async fn approve_remote_pairing_request(
    app: tauri::AppHandle,
    request_id: String,
) -> Result<Vec<DeviceRecord>, String> {
    tokio::spawn(approve_remote_pairing_request_inner(app, request_id))
        .await
        .map_err(|error| error.to_string())?
}

async fn approve_remote_pairing_request_inner(
    app: tauri::AppHandle,
    request_id: String,
) -> Result<Vec<DeviceRecord>, String> {
    let request_id = request_id.trim().to_string();
    let state = app.state::<crate::state::AppState>();
    let _device_store_guard = state.remote_device_store_lock.clone().lock_owned().await;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let paired_at = millis_to_rfc3339(now_ms);
    let request = {
        let mut runtime = state.remote_runtime.lock().await;
        crate::remote::auth::begin_pending_pairing_approval(&mut runtime, &request_id, now_ms)?
    };

    let request_for_store = request.clone();
    let paired_at_for_store = paired_at.clone();
    let mutation = crate::remote::storage::update_device_store(move |store| {
        approve_device_in_store(store, &request_for_store, &paired_at_for_store)
    })
    .await;

    let saved = match mutation {
        Ok((saved, ())) => saved,
        Err(error) => {
            let reconciled = if error.publish_state
                != crate::remote::storage::DeviceStorePublishState::NotPublished
            {
                crate::remote::storage::load_device_store()
                    .ok()
                    .filter(|store| {
                        let expected = device_record_from_pending_pairing(&request, &paired_at);
                        store.devices.iter().any(|device| device == &expected)
                    })
            } else {
                None
            };
            let mut runtime = state.remote_runtime.lock().await;
            if let Some(saved) = reconciled {
                crate::remote::auth::mark_pending_pairing_approved(
                    &mut runtime,
                    &request_id,
                    &paired_at,
                )?;
                drop(runtime);
                append_desktop_remote_audit(DesktopRemoteAuditEvent {
                    origin: Some(&request.canonical_origin),
                    device_id: Some(&request.device_id),
                    event_type: "pairing",
                    action: "approve",
                    target_type: Some("device"),
                    target_id: Some(&request.device_id),
                    outcome: "accepted",
                    error_code: None,
                });
                return Ok(saved.devices);
            }
            crate::remote::auth::mark_pending_pairing_approval_failed(
                &mut runtime,
                &request_id,
                chrono::Utc::now().timestamp_millis(),
            );
            drop(runtime);
            if error.message == "device_already_paired" {
                append_desktop_remote_audit(DesktopRemoteAuditEvent {
                    origin: Some(&request.canonical_origin),
                    device_id: Some(&request.device_id),
                    event_type: "pairing",
                    action: "approve",
                    target_type: Some("device"),
                    target_id: Some(&request.device_id),
                    outcome: "rejected",
                    error_code: Some("device_already_paired"),
                });
            }
            return Err(error.message);
        }
    };

    let mut runtime = state.remote_runtime.lock().await;
    crate::remote::auth::mark_pending_pairing_approved(&mut runtime, &request_id, &paired_at)?;
    drop(runtime);
    append_desktop_remote_audit(DesktopRemoteAuditEvent {
        origin: Some(&request.canonical_origin),
        device_id: Some(&request.device_id),
        event_type: "pairing",
        action: "approve",
        target_type: Some("device"),
        target_id: Some(&request.device_id),
        outcome: "accepted",
        error_code: None,
    });
    Ok(saved.devices)
}

#[tauri::command]
pub async fn reject_remote_pairing_request(
    app: tauri::AppHandle,
    request_id: String,
) -> Result<Vec<RemotePendingPairingRequest>, String> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let state = app.state::<crate::state::AppState>();
    let mut runtime = state.remote_runtime.lock().await;
    let request = runtime
        .pending_pairing_requests
        .get(request_id.trim())
        .cloned();
    crate::remote::auth::mark_pending_pairing_rejected(&mut runtime, request_id.trim(), now_ms)?;
    if let Some(request) = request {
        append_desktop_remote_audit(DesktopRemoteAuditEvent {
            origin: Some(&request.canonical_origin),
            device_id: Some(&request.device_id),
            event_type: "pairing",
            action: "reject",
            target_type: Some("device"),
            target_id: Some(&request.device_id),
            outcome: "accepted",
            error_code: None,
        });
    }
    Ok(active_pending_pairing_requests(&mut runtime, now_ms))
}

#[tauri::command]
pub async fn revoke_remote_device(
    app: tauri::AppHandle,
    device_id: String,
) -> Result<Vec<DeviceRecord>, String> {
    tokio::spawn(revoke_remote_device_inner(app, device_id))
        .await
        .map_err(|error| error.to_string())?
}

async fn revoke_remote_device_inner(
    app: tauri::AppHandle,
    device_id: String,
) -> Result<Vec<DeviceRecord>, String> {
    let state = app.state::<crate::state::AppState>();
    let revoked_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let saved = crate::remote::auth::revoke_device_and_sessions(
        state.remote_device_store_lock.clone(),
        &state.remote_runtime,
        device_id.clone(),
        revoked_at,
    )
    .await
    .map_err(|error| error.message)?;
    let attachment_store = state.remote_attachments.lock().await.clone();
    if let Some(store) = attachment_store {
        let revoked_device = device_id.clone();
        if !matches!(
            tokio::task::spawn_blocking(move || store.revoke_device(&revoked_device)).await,
            Ok(Ok(()))
        ) {
            crate::utils::logging::log_debug(
                "[Wardian] revoked attachment cleanup deferred to retention sweep",
            );
        }
    }
    let origin = remote_audit_origin();
    append_desktop_remote_audit(DesktopRemoteAuditEvent {
        origin: origin.as_deref(),
        device_id: Some(&device_id),
        event_type: "device_revocation",
        action: "revoke",
        target_type: Some("device"),
        target_id: Some(&device_id),
        outcome: "accepted",
        error_code: None,
    });
    Ok(saved.devices)
}

#[tauri::command]
pub async fn create_remote_pairing_offer(
    app: tauri::AppHandle,
) -> Result<crate::remote::models::PairingQrPayload, String> {
    let config =
        crate::remote::storage::load_remote_config()?.ok_or("Remote access is not configured")?;
    if !config.enabled {
        return Err("Remote access is disabled".to_string());
    }
    validate_remote_gateway_config(&config)?;
    let origin = crate::remote::policy::CanonicalOrigin::parse(&config.canonical_origin)?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let state = app.state::<crate::state::AppState>();
    let mut runtime = state.remote_runtime.lock().await;
    if crate::remote::auth::check_rate_limit(
        &mut runtime,
        "pairing_offer:desktop",
        now_ms,
        3,
        10 * 60_000,
    )
    .is_err()
    {
        append_desktop_remote_audit(DesktopRemoteAuditEvent {
            origin: Some(origin.raw()),
            device_id: None,
            event_type: "pairing",
            action: "create",
            target_type: None,
            target_id: None,
            outcome: "rejected",
            error_code: Some("rate_limited"),
        });
        return Err("rate_limited".to_string());
    }
    let offer = crate::remote::auth::create_pairing_offer(
        &mut runtime,
        origin.raw(),
        &config.gateway_identity_fingerprint,
        now_ms,
    )?;
    append_desktop_remote_audit(DesktopRemoteAuditEvent {
        origin: Some(origin.raw()),
        device_id: None,
        event_type: "pairing",
        action: "create",
        target_type: Some("pairing_offer"),
        target_id: Some(&offer.pairing_offer_id),
        outcome: "accepted",
        error_code: None,
    });
    Ok(offer)
}

/// Creates a single-use companion offer for an already allowlisted origin.
/// UI and CLI callers share configuration, expiry, rate limits, and audit policy.
#[tauri::command]
pub async fn create_remote_client_pairing_offer(
    app: tauri::AppHandle,
    client_origin: String,
) -> Result<crate::remote::models::RemoteClientPairingQrPayload, String> {
    let state = app.state::<crate::state::AppState>();
    let _config_guard = state.remote_gateway_config_lock.lock().await;
    let config =
        crate::remote::storage::load_remote_config()?.ok_or("Remote access is not configured")?;
    if !config.enabled {
        return Err("Remote access is disabled".to_string());
    }
    validate_remote_gateway_config(&config)?;
    if !crate::remote::policy::is_approved_client_origin(
        &config.client_origin_allowlist,
        &client_origin,
    ) {
        return Err("client_origin_not_allowlisted".to_string());
    }
    let gateway_origin = crate::remote::policy::CanonicalOrigin::parse(&config.canonical_origin)?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut runtime = state.remote_runtime.lock().await;
    if crate::remote::auth::check_rate_limit(
        &mut runtime,
        "client_pairing_offer:desktop",
        now_ms,
        3,
        10 * 60_000,
    )
    .is_err()
    {
        append_desktop_remote_audit(DesktopRemoteAuditEvent {
            origin: Some(gateway_origin.raw()),
            device_id: None,
            event_type: "pairing",
            action: "create_client_offer",
            target_type: None,
            target_id: None,
            outcome: "rejected",
            error_code: Some("rate_limited"),
        });
        return Err("rate_limited".to_string());
    }
    let offer = crate::remote::auth::create_client_pairing_offer(
        &mut runtime,
        gateway_origin.raw(),
        &client_origin,
        &config.gateway_identity_fingerprint,
        now_ms,
    )?;
    append_desktop_remote_audit(DesktopRemoteAuditEvent {
        origin: Some(gateway_origin.raw()),
        device_id: None,
        event_type: "pairing",
        action: "create_client_offer",
        target_type: Some("pairing_offer"),
        target_id: Some(&offer.pairing_offer_id),
        outcome: "accepted",
        error_code: None,
    });
    Ok(offer)
}

fn millis_to_rfc3339(ms: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
        .unwrap_or_else(chrono::Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::models::{
        DeviceCredentialKind, RemoteCredentialAudience, REMOTE_DEVICE_STORE_SCHEMA_VERSION,
        REMOTE_SETTINGS_SCHEMA_VERSION,
    };

    fn enabled_config(origin: &str, host: &str) -> RemoteGatewayConfig {
        RemoteGatewayConfig {
            schema_version: REMOTE_SETTINGS_SCHEMA_VERSION,
            enabled: true,
            canonical_origin: origin.to_string(),
            client_origin_allowlist: Vec::new(),
            loopback_host: host.to_string(),
            loopback_port: 41241,
            gateway_identity_public_key: "pub".to_string(),
            gateway_identity_fingerprint: "fp".to_string(),
        }
    }

    fn with_temp_wardian_home<T>(test: impl FnOnce() -> T) -> T {
        let _lock = crate::utils::wardian_test_env_lock();
        let temp = tempfile::tempdir().expect("temp dir");
        let previous_home = std::env::var_os("WARDIAN_HOME");
        unsafe { std::env::set_var("WARDIAN_HOME", temp.path()) };
        let output = test();
        match previous_home {
            Some(value) => unsafe { std::env::set_var("WARDIAN_HOME", value) },
            None => unsafe { std::env::remove_var("WARDIAN_HOME") },
        }
        output
    }

    #[test]
    fn enabled_status_requires_valid_https_origin_and_loopback_host() {
        assert_eq!(
            remote_access_status_for_config(Some(&enabled_config(
                "https://wardian.tailnet.ts.net",
                "127.0.0.1",
            ))),
            RemoteAccessStatus::Enabled
        );
        assert_eq!(
            remote_access_status_for_config(Some(&enabled_config(
                "http://wardian.tailnet.ts.net",
                "127.0.0.1",
            ))),
            RemoteAccessStatus::NeedsRepair
        );
        assert_eq!(
            remote_access_status_for_config(Some(&enabled_config(
                "https://wardian.tailnet.ts.net",
                "0.0.0.0",
            ))),
            RemoteAccessStatus::NeedsRepair
        );
    }

    #[test]
    fn saving_enabled_config_rejects_invalid_remote_boundary() {
        assert!(validate_remote_gateway_config(&enabled_config(
            "http://wardian.tailnet.ts.net",
            "127.0.0.1",
        ))
        .is_err());
        assert!(validate_remote_gateway_config(&enabled_config(
            "https://wardian.tailnet.ts.net",
            "0.0.0.0",
        ))
        .is_err());
    }

    #[test]
    fn saving_enabled_config_persists_canonical_origin() {
        let (saved, loaded) = with_temp_wardian_home(|| {
            let saved = save_remote_gateway_config_with_starter(
                enabled_config(" https://wardian.tailnet.ts.net/ ", "127.0.0.1"),
                |_| {},
            )
            .expect("save config");
            let loaded = crate::remote::storage::load_remote_config()
                .expect("load config")
                .expect("stored config");
            (saved, loaded)
        });

        assert_eq!(saved.canonical_origin, "https://wardian.tailnet.ts.net");
        assert_eq!(loaded.canonical_origin, "https://wardian.tailnet.ts.net");
    }

    #[test]
    fn saving_config_normalizes_client_origins_and_rejects_ambiguous_entries() {
        let mut config = enabled_config("https://wardian.tailnet.ts.net", "127.0.0.1");
        config.client_origin_allowlist = vec![
            "https://Client.Example:443/".to_string(),
            "http://localhost:80".to_string(),
        ];
        let normalized = canonicalized_remote_gateway_config(&config).expect("valid origins");
        assert_eq!(
            normalized.client_origin_allowlist,
            ["https://client.example", "http://localhost"]
        );

        config.client_origin_allowlist = vec![
            "https://client.example".to_string(),
            "https://CLIENT.example:443".to_string(),
        ];
        assert!(canonicalized_remote_gateway_config(&config).is_err());
        config.client_origin_allowlist = vec!["http://client.example".to_string()];
        assert!(canonicalized_remote_gateway_config(&config).is_err());
    }

    #[test]
    fn saving_enabled_config_requests_gateway_start_after_persisting_config() {
        with_temp_wardian_home(|| {
            let mut started = Vec::new();
            let saved = save_remote_gateway_config_with_starter(
                enabled_config("https://wardian.tailnet.ts.net", "127.0.0.1"),
                |config| started.push(config),
            )
            .expect("save config");

            assert_eq!(started, vec![saved]);
        });
    }

    #[test]
    fn saving_disabled_config_requests_gateway_stop() {
        with_temp_wardian_home(|| {
            let mut disabled = enabled_config("https://wardian.tailnet.ts.net", "127.0.0.1");
            disabled.enabled = false;
            let mut started = Vec::new();

            save_remote_gateway_config_with_starter(disabled.clone(), |config| {
                started.push(config)
            })
            .expect("save disabled config");

            assert_eq!(started, vec![disabled]);
        });
    }

    #[test]
    fn pairing_approval_appends_without_replacing_revoked_or_unrelated_devices() {
        let old_revocation = "2026-05-21T00:05:00.000Z".to_string();
        let unrelated = DeviceRecord {
            device_id: "dev-other".to_string(),
            label: "Tablet".to_string(),
            public_key_spki_der_base64: "other-key".to_string(),
            public_key_fingerprint: "other-fp".to_string(),
            credential_kind: DeviceCredentialKind::Pwa,
            audience: RemoteCredentialAudience::Pwa,
            client_origin: None,
            read_grants: Vec::new(),
            send_grants: Vec::new(),
            created_at: "2026-05-20T00:00:00Z".to_string(),
            last_used_at: Some("2026-05-21T00:04:00Z".to_string()),
            revoked_at: None,
        };
        let mut store = RemoteDeviceStore {
            schema_version: REMOTE_DEVICE_STORE_SCHEMA_VERSION,
            devices: vec![
                DeviceRecord {
                    device_id: "dev-revoked".to_string(),
                    label: "Old phone".to_string(),
                    public_key_spki_der_base64: "old-key".to_string(),
                    public_key_fingerprint: "same-fp".to_string(),
                    credential_kind: DeviceCredentialKind::Pwa,
                    audience: RemoteCredentialAudience::Pwa,
                    client_origin: None,
                    read_grants: Vec::new(),
                    send_grants: Vec::new(),
                    created_at: "2026-05-19T00:00:00Z".to_string(),
                    last_used_at: Some("2026-05-21T00:04:00Z".to_string()),
                    revoked_at: Some(old_revocation.clone()),
                },
                unrelated.clone(),
            ],
        };
        let request = PendingPairingRequestRecord {
            request_id: "pair-1".to_string(),
            pairing_offer_id: "offer-1".to_string(),
            device_id: "dev-new".to_string(),
            device_label: "Phone".to_string(),
            public_key_spki_der_base64: "new-key".to_string(),
            public_key_fingerprint: "same-fp".to_string(),
            canonical_origin: "https://wardian.tailnet.ts.net".to_string(),
            credential_kind: DeviceCredentialKind::Pwa,
            audience: RemoteCredentialAudience::Pwa,
            client_origin: None,
            read_grants: Vec::new(),
            send_grants: Vec::new(),
            submitted_at_ms: 1,
            expires_at_ms: 2,
            decision: PendingPairingDecision::Approving,
            paired_at: None,
        };

        approve_device_in_store(&mut store, &request, "2026-05-22T00:00:00Z")
            .expect("explicit re-pair after revocation");

        assert_eq!(store.devices.len(), 3);
        assert_eq!(store.devices[0].revoked_at.as_ref(), Some(&old_revocation));
        assert_eq!(store.devices[1], unrelated);
        assert_eq!(store.devices[2].device_id, "dev-new");
    }
}
