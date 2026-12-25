use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use wardian_core::control::{
    DeliveryErrorDetail, DeliveryTransportKind, InteractionBodyRef,
    InteractionDeliveryAttemptRecord, InteractionRecord,
};
use wardian_core::conversation_lease::ConversationLeaseOwner;
use wardian_core::models::AgentConfig;

#[cfg(test)]
use super::registered_process::RegisteredStartTarget;
use super::registered_process::{RegisteredProcessOwnership, RegisteredProcessStart};
use crate::state::resource_admission::ResourceTicket;

#[derive(Debug, Clone)]
pub struct HeadlessProcessPromptRequest {
    pub node: String,
    pub provider: String,
    pub cwd: PathBuf,
    pub prompt: String,
    pub session_id: String,
    pub memory_agent_id: Option<String>,
    pub resume_session: Option<String>,
    pub config_override: Option<AgentConfig>,
    pub interaction_id: Option<String>,
    pub timeout: Duration,
    pub lease_owner: Option<ConversationLeaseOwner>,
    pub cancellation_marker: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct HeadlessProcessPromptResult {
    pub interaction: InteractionRecord,
    pub response: String,
    /// Provider-native conversation identity when the provider emitted one.
    pub provider_session_id: Option<String>,
    // Keep exact ownership through post-process publication by the caller.
    _ownership: Option<Arc<RegisteredProcessOwnership>>,
}

enum ProcessAdmission {
    Temporary(Box<ResourceTicket>),
    Registered(Box<RegisteredProcessStart>),
    #[cfg(test)]
    Fixture(Option<RegisteredStartTarget>),
}

pub(crate) async fn run_temporary_headless_process_prompt(
    state: &crate::state::AppState,
    request: HeadlessProcessPromptRequest,
    after_spawn: Option<&(dyn Fn() + Sync)>,
    capacity: ResourceTicket,
) -> Result<HeadlessProcessPromptResult, crate::manager::HeadlessRunError> {
    run_headless_process_prompt(
        state,
        request,
        None,
        after_spawn,
        ProcessAdmission::Temporary(Box::new(capacity)),
    )
    .await
}

pub(crate) async fn run_headless_process_prompt_with_capacity(
    state: &crate::state::AppState,
    request: HeadlessProcessPromptRequest,
    client_send_authority: Option<crate::remote::client_messages::ClientSendAuthority>,
    after_spawn: Option<&(dyn Fn() + Sync)>,
    registered: RegisteredProcessStart,
) -> Result<HeadlessProcessPromptResult, crate::manager::HeadlessRunError> {
    run_headless_process_prompt(
        state,
        request,
        client_send_authority,
        after_spawn,
        ProcessAdmission::Registered(Box::new(registered)),
    )
    .await
}

async fn run_headless_process_prompt(
    state: &crate::state::AppState,
    request: HeadlessProcessPromptRequest,
    client_send_authority: Option<crate::remote::client_messages::ClientSendAuthority>,
    after_spawn: Option<&(dyn Fn() + Sync)>,
    admission: ProcessAdmission,
) -> Result<HeadlessProcessPromptResult, crate::manager::HeadlessRunError> {
    let has_client_send_authority = client_send_authority.is_some();
    let interaction = match request.interaction_id.clone() {
        Some(id) => state
            .interactions
            .interaction(&id)
            .await
            .ok_or_else(|| format!("interaction not found: {id}"))?,
        None => state
            .interactions
            .create_message_durable(
                None,
                vec![request.session_id.clone()],
                InteractionBodyRef::Inline {
                    body: request.prompt.clone(),
                },
            )
            .await
            .map_err(|error| error.to_string())?,
    };

    let coupled = match &admission {
        ProcessAdmission::Registered(registered) => Some(registered.as_ref()),
        _ => None,
    };
    let now = chrono::Utc::now().to_rfc3339();
    let mut attempt = InteractionDeliveryAttemptRecord {
        id: coupled
            .and_then(RegisteredProcessStart::coupled_attempt_id)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("att_{}", uuid::Uuid::new_v4().simple())),
        interaction_id: interaction.id.clone(),
        target_session_id: if coupled.is_some() {
            request
                .memory_agent_id
                .as_ref()
                .unwrap_or(&request.session_id)
        } else {
            &request.session_id
        }
        .clone(),
        transport: DeliveryTransportKind::HeadlessProcess,
        generation: 0,
        runtime_state: "headless_process".into(),
        delivery_state: "submit_started".into(),
        delivery_phase: Some("process_launching".into()),
        observed_state: None,
        reason: Some(format!("headless run {}", request.node)),
        error: None,
        created_at: now.clone(),
        updated_at: now,
    };
    if state
        .interactions
        .reserve_headless_process_attempt(&attempt)
        .await
        .map_err(crate::manager::HeadlessRunError::uncertain)?
        .is_some()
    {
        return Err(crate::manager::HeadlessRunError::uncertain(
            "Previous headless submission retained for this interaction",
        ));
    }

    let started = AtomicBool::new(false);
    let observe_spawn = || {
        started.store(true, Ordering::Relaxed);
        if let Some(after_spawn) = after_spawn {
            after_spawn();
        }
    };
    let mut temporary_capacity = None;
    let registered = match (
        admission,
        request.config_override.as_ref(),
        request.lease_owner.as_ref(),
    ) {
        (ProcessAdmission::Registered(start), Some(config), Some(lease))
            if start.coupled_matches(&interaction.id, config, lease)
                && registered_request_matches(&request, config) =>
        {
            Ok(Some(*start))
        }
        (ProcessAdmission::Temporary(ticket), _, None) => {
            temporary_capacity = Some(*ticket);
            Ok(None)
        }
        #[cfg(test)]
        (ProcessAdmission::Fixture(Some(identity)), Some(config), Some(lease))
            if registered_request_matches(&request, config) =>
        {
            RegisteredProcessStart::prepare(
                state,
                identity,
                config,
                lease,
                attempt.id.clone(),
                &interaction.id,
            )
            .await
            .map(Some)
        }
        #[cfg(test)]
        (ProcessAdmission::Fixture(None), _, None) => Ok(None),
        _ => Err(crate::manager::HeadlessRunError::definite(
            "Registered process start requires exact identity, settings and lease ownership",
        )),
    };
    let ownership = registered.as_ref().ok().and_then(|registered| {
        registered
            .as_ref()
            .map(|registered| registered.ownership.clone())
    });
    let value = match registered {
        Ok(registered) => {
            crate::manager::run_headless_with_client_authority(
                crate::manager::HeadlessRunOptions {
                    cwd: &request.cwd,
                    prompt: &request.prompt,
                    wardian_session_id: &request.session_id,
                    memory_agent_id: request.memory_agent_id.as_deref(),
                    resume_session: request.resume_session.as_deref(),
                    output_format: "json",
                    provider_name: &request.provider,
                    config_override: request.config_override.as_ref(),
                    timeout: request.timeout,
                    lease_owner: request.lease_owner.clone(),
                    cancellation_marker: request.cancellation_marker.as_deref(),
                    after_spawn: Some(&observe_spawn),
                },
                client_send_authority,
                registered.as_ref(),
                temporary_capacity.map(|ticket| (ticket, attempt.id.as_str())),
            )
            .await
        }
        Err(error) => Err(error),
    };

    let value = value.and_then(|value| {
        if let Some(owner) = &ownership {
            owner.record_provider_acceptance()?;
        }
        Ok(value)
    });
    match value {
        Ok(value) => {
            let provider_session_id = value
                .get("thread_id")
                .or_else(|| value.get("session_id"))
                .and_then(|value| value.as_str())
                .map(str::to_string);
            let response = value
                .get("response")
                .and_then(|value| value.as_str())
                .or_else(|| value.get("text").and_then(|value| value.as_str()))
                .map(ToString::to_string)
                .unwrap_or_else(|| value.to_string());
            attempt.delivery_state = "provider_applied".into();
            attempt.delivery_phase = Some("process_completed".into());
            attempt.observed_state = Some("stdout_parsed".into());
            attempt.updated_at = chrono::Utc::now().to_rfc3339();
            state
                .interactions
                .settle_headless_process_attempt(&attempt)
                .await
                .map_err(crate::manager::HeadlessRunError::uncertain)?;
            Ok(HeadlessProcessPromptResult {
                interaction,
                response,
                provider_session_id,
                _ownership: ownership,
            })
        }
        Err(error) => {
            let error = if started.load(Ordering::Relaxed) {
                error.with_started_process()
            } else {
                error
            };
            let authority_error_code = (has_client_send_authority
                && crate::remote::client_messages::is_authority_failure_code(error.message()))
            .then(|| error.message().to_string());
            let (delivery_state, process_state) = match error.kind() {
                crate::manager::HeadlessRunErrorKind::DefiniteFailure
                    if error.failed_before_submit() =>
                {
                    ("failed", "failed_before_submit")
                }
                crate::manager::HeadlessRunErrorKind::DefiniteFailure => {
                    ("failed", "process_failed")
                }
                crate::manager::HeadlessRunErrorKind::Uncertain => {
                    ("unknown", "process_outcome_uncertain")
                }
                crate::manager::HeadlessRunErrorKind::Cancelled => {
                    ("cancelled", "process_cancelled")
                }
            };
            attempt.delivery_state = delivery_state.into();
            attempt.delivery_phase = Some(process_state.into());
            attempt.observed_state = Some(process_state.into());
            attempt.error = Some(DeliveryErrorDetail {
                code: authority_error_code.unwrap_or_else(|| "headless_process_failed".into()),
                message: sanitize_headless_error(error.message(), &request.prompt),
            });
            attempt.updated_at = chrono::Utc::now().to_rfc3339();
            state
                .interactions
                .settle_headless_process_attempt(&attempt)
                .await
                .map_err(|persist_error| {
                    error.with_context(format!(
                        "failed to persist the delivery outcome: {persist_error}"
                    ))
                })?;
            Err(error)
        }
    }
}

fn registered_request_matches(
    request: &HeadlessProcessPromptRequest,
    config: &AgentConfig,
) -> bool {
    request.provider == config.provider
        && request.memory_agent_id.as_deref() == Some(config.session_id.as_str())
        && request.cwd == crate::utils::fs::resolve_cwd(&config.folder, &config.session_id)
        && request.resume_session.as_deref().is_none_or(|resume| {
            request.session_id == config.session_id
                && config.resume_session.as_deref() == Some(resume)
        })
}

pub(crate) fn sanitize_headless_error(error: &str, prompt: &str) -> String {
    let mut diagnostic = error.replace(['\r', '\n'], " ");
    let trimmed_prompt = prompt.trim();
    if !trimmed_prompt.is_empty() {
        diagnostic = diagnostic.replace(trimmed_prompt, "[redacted prompt]");
    }
    for marker in ["sk-", "ghp_", "github_pat_", "glpat-", "xoxb-", "xoxp-"] {
        if diagnostic.contains(marker) {
            diagnostic = diagnostic.replace(marker, "[redacted-secret-prefix]");
        }
    }
    let max_chars = 240;
    let mut bounded = diagnostic.chars().take(max_chars).collect::<String>();
    if diagnostic.chars().count() > max_chars {
        bounded.push_str("...");
    }
    if bounded.trim().is_empty() {
        "provider process failed; diagnostic unavailable".to_string()
    } else {
        bounded
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use wardian_core::control::{DeliveryTransportKind, InteractionBodyRef};

    pub(crate) async fn run_headless_process_prompt_with_authority(
        state: &crate::state::AppState,
        request: HeadlessProcessPromptRequest,
        client_send_authority: Option<crate::remote::client_messages::ClientSendAuthority>,
        after_spawn: Option<&(dyn Fn() + Sync)>,
        registered_identity: Option<RegisteredStartTarget>,
    ) -> Result<HeadlessProcessPromptResult, crate::manager::HeadlessRunError> {
        super::run_headless_process_prompt(
            state,
            request,
            client_send_authority,
            after_spawn,
            ProcessAdmission::Fixture(registered_identity),
        )
        .await
    }

    async fn run_headless_process_prompt(
        state: &crate::state::AppState,
        request: HeadlessProcessPromptRequest,
    ) -> Result<HeadlessProcessPromptResult, crate::manager::HeadlessRunError> {
        run_headless_process_prompt_with_authority(state, request, None, None, None).await
    }

    struct TestEnv {
        _lock: tokio::sync::MutexGuard<'static, ()>,
        previous_home: Option<std::ffi::OsString>,
        previous_script: Option<std::ffi::OsString>,
        previous_scenario: Option<std::ffi::OsString>,
        previous_delay: Option<std::ffi::OsString>,
        _home: tempfile::TempDir,
    }

    impl TestEnv {
        async fn new_async() -> Self {
            let lock = crate::utils::wardian_test_env_lock_async().await;
            let home = tempfile::tempdir().expect("temp wardian home");
            let previous_home = std::env::var_os("WARDIAN_HOME");
            let previous_script = std::env::var_os("WARDIAN_MOCK_SCRIPT");
            let previous_scenario = std::env::var_os("WARDIAN_MOCK_SCENARIO");
            let previous_delay = std::env::var_os("WARDIAN_MOCK_DELAY_MS");
            std::env::set_var("WARDIAN_HOME", home.path());
            wardian_core::db::init_db_at_path(&home.path().join("state.db"))
                .expect("init test database");
            std::env::remove_var("WARDIAN_MOCK_SCRIPT");
            std::env::set_var("WARDIAN_MOCK_SCENARIO", "headless");
            Self {
                _lock: lock,
                previous_home,
                previous_script,
                previous_scenario,
                previous_delay,
                _home: home,
            }
        }
    }

    impl Drop for TestEnv {
        fn drop(&mut self) {
            match self.previous_home.take() {
                Some(value) => std::env::set_var("WARDIAN_HOME", value),
                None => std::env::remove_var("WARDIAN_HOME"),
            }
            match self.previous_script.take() {
                Some(value) => std::env::set_var("WARDIAN_MOCK_SCRIPT", value),
                None => std::env::remove_var("WARDIAN_MOCK_SCRIPT"),
            }
            match self.previous_scenario.take() {
                Some(value) => std::env::set_var("WARDIAN_MOCK_SCENARIO", value),
                None => std::env::remove_var("WARDIAN_MOCK_SCENARIO"),
            }
            match self.previous_delay.take() {
                Some(value) => std::env::set_var("WARDIAN_MOCK_DELAY_MS", value),
                None => std::env::remove_var("WARDIAN_MOCK_DELAY_MS"),
            }
        }
    }

    fn node_available() -> bool {
        std::process::Command::new(if cfg!(windows) { "node.exe" } else { "node" })
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    #[test]
    fn headless_request_keeps_transport_separate_from_live_surface() {
        let request = HeadlessProcessPromptRequest {
            node: "audit".to_string(),
            provider: "mock".to_string(),
            cwd: std::path::PathBuf::from("<absolute-workspace-path>"),
            prompt: "hello".to_string(),
            session_id: "agent-1".to_string(),
            memory_agent_id: None,
            resume_session: None,
            config_override: None,
            interaction_id: Some("int-1".to_string()),
            timeout: crate::manager::DEFAULT_HEADLESS_RUN_TIMEOUT,
            lease_owner: None,
            cancellation_marker: None,
        };

        assert_eq!(request.provider, "mock");
        assert_eq!(request.interaction_id.as_deref(), Some("int-1"));
    }

    #[tokio::test]
    async fn headless_process_success_persists_transport_attempt() {
        if !node_available() {
            return;
        }
        let _env = TestEnv::new_async().await;
        let workspace = tempfile::tempdir().expect("workspace");
        let state = crate::state::AppState::new();

        let result = run_headless_process_prompt(
            &state,
            HeadlessProcessPromptRequest {
                node: "audit".to_string(),
                provider: "mock".to_string(),
                cwd: workspace.path().to_path_buf(),
                prompt: "hello".to_string(),
                session_id: "agent-1".to_string(),
                memory_agent_id: None,
                resume_session: None,
                config_override: None,
                interaction_id: None,
                timeout: crate::manager::DEFAULT_HEADLESS_RUN_TIMEOUT,
                lease_owner: None,
                cancellation_marker: None,
            },
        )
        .await
        .expect("headless success");

        assert_eq!(
            result.response,
            "Mock headless execution completed successfully."
        );
        let attempts = wardian_core::db::list_interaction_delivery_attempts(&result.interaction.id)
            .expect("list attempts");
        assert_eq!(attempts.len(), 1);
        assert_eq!(
            attempts[0].transport,
            DeliveryTransportKind::HeadlessProcess
        );
        assert_eq!(attempts[0].delivery_state, "provider_applied");
    }

    #[tokio::test]
    async fn headless_process_failure_persists_sanitized_attempt() {
        if !node_available() {
            return;
        }
        let _env = TestEnv::new_async().await;
        let workspace = tempfile::tempdir().expect("workspace");
        let script_dir = tempfile::tempdir().expect("script dir");
        let script = script_dir.path().join("failing-mock-agent.cjs");
        std::fs::write(
            &script,
            "process.stderr.write('raw failure for secret prompt\\n'); process.exit(1);\n",
        )
        .expect("write failing script");
        std::env::set_var("WARDIAN_MOCK_SCRIPT", &script);

        let state = crate::state::AppState::new();
        let interaction = state
            .interactions
            .create_message_durable(
                None,
                vec!["agent-1".to_string()],
                InteractionBodyRef::Inline {
                    body: "automation task".to_string(),
                },
            )
            .await
            .expect("interaction");

        let error = run_headless_process_prompt(
            &state,
            HeadlessProcessPromptRequest {
                node: "audit".to_string(),
                provider: "mock".to_string(),
                cwd: workspace.path().to_path_buf(),
                prompt: "secret prompt".to_string(),
                session_id: "agent-1".to_string(),
                memory_agent_id: None,
                resume_session: None,
                config_override: None,
                interaction_id: Some(interaction.id.clone()),
                timeout: crate::manager::DEFAULT_HEADLESS_RUN_TIMEOUT,
                lease_owner: None,
                cancellation_marker: None,
            },
        )
        .await
        .expect_err("headless failure");

        assert!(!error.failed_before_submit());
        assert!(error.contains("secret prompt"));
        let attempts = wardian_core::db::list_interaction_delivery_attempts(&interaction.id)
            .expect("attempts");
        assert_eq!(attempts.len(), 1);
        assert_eq!(
            attempts[0].transport,
            DeliveryTransportKind::HeadlessProcess
        );
        assert_eq!(attempts[0].delivery_state, "failed");
        let persisted_error = attempts[0].error.as_ref().expect("persisted error");
        assert_eq!(persisted_error.code, "headless_process_failed");
        assert!(!persisted_error.message.contains("secret prompt"));
        assert!(persisted_error.message.contains("[redacted prompt]"));
    }

    #[tokio::test]
    async fn headless_preflight_failure_has_a_retry_safe_receipt() {
        let _env = TestEnv::new_async().await;
        let workspace = tempfile::tempdir().expect("workspace");
        let state = crate::state::AppState::new();
        let interaction = state
            .interactions
            .create_message_durable(
                None,
                vec!["agent-1".to_string()],
                InteractionBodyRef::Inline {
                    body: "synthetic prompt".into(),
                },
            )
            .await
            .unwrap();
        let error = run_headless_process_prompt(
            &state,
            HeadlessProcessPromptRequest {
                node: "audit".into(),
                provider: "unknown-test-provider".into(),
                cwd: workspace.path().into(),
                prompt: "synthetic prompt".into(),
                session_id: "agent-1".into(),
                memory_agent_id: None,
                resume_session: None,
                config_override: None,
                interaction_id: Some(interaction.id.clone()),
                timeout: crate::manager::DEFAULT_HEADLESS_RUN_TIMEOUT,
                lease_owner: None,
                cancellation_marker: None,
            },
        )
        .await
        .unwrap_err();
        assert!(error.failed_before_submit());
        let attempts =
            wardian_core::db::list_interaction_delivery_attempts(&interaction.id).unwrap();
        assert_eq!(attempts.len(), 1);
        assert_eq!(
            attempts[0].delivery_phase.as_deref(),
            Some("failed_before_submit")
        );
    }

    #[tokio::test]
    async fn a_lost_process_receipt_cannot_start_the_same_interaction_twice() {
        if !node_available() {
            return;
        }
        let _env = TestEnv::new_async().await;
        std::env::set_var("WARDIAN_MOCK_SCENARIO", "headless_delayed");
        std::env::set_var("WARDIAN_MOCK_DELAY_MS", "5000");
        let workspace = tempfile::tempdir().unwrap();
        // Match the canonical workspace passed by normal delivery, including
        // Windows paths whose temp directory is spelled through an alias.
        let cwd = crate::utils::fs::validate_workspace_path(workspace.path()).unwrap();
        let state = crate::state::AppState::new();
        let agent = crate::control::tests::test_agent("agent-1", "Owned worker", "Coder");
        let identity = agent.config.clone();
        let config = {
            let mut config = identity.lock().unwrap();
            config.is_off = true;
            config.folder = workspace.path().to_string_lossy().into_owned();
            config.clone()
        };
        *agent.current_status.lock().unwrap() = "Off".into();
        state.agents.lock().await.insert("agent-1".into(), agent);
        let interaction = state
            .interactions
            .create_message_durable(
                None,
                vec!["agent-1".into()],
                InteractionBodyRef::Inline {
                    body: "synthetic prompt".into(),
                },
            )
            .await
            .unwrap();
        let now = chrono::Utc::now();
        let lease = wardian_core::conversation_lease::ConversationLease {
            agent_id: "agent-1".into(),
            provider: "mock".into(),
            resume_session: String::new(),
            owner_kind: "message_delivery".into(),
            owner_id: interaction.id.clone(),
            acquisition_id: uuid::Uuid::new_v4().to_string(),
            owner_node_id: None,
            mode: "background_fresh".into(),
            started_at: now.to_rfc3339(),
            heartbeat_at: now.to_rfc3339(),
            expires_at: (now + chrono::Duration::minutes(20)).to_rfc3339(),
        };
        wardian_core::conversation_lease::acquire_lease(lease.clone(), &now.to_rfc3339()).unwrap();
        let request = HeadlessProcessPromptRequest {
            node: "fallback".into(),
            provider: "mock".into(),
            cwd,
            prompt: "synthetic prompt".into(),
            session_id: "agent-1".into(),
            memory_agent_id: Some("agent-1".into()),
            resume_session: None,
            config_override: Some(config),
            interaction_id: Some(interaction.id.clone()),
            timeout: crate::manager::DEFAULT_HEADLESS_RUN_TIMEOUT,
            lease_owner: Some(lease.owner()),
            cancellation_marker: None,
        };
        let launched = tokio::sync::Notify::new();
        let launches = std::sync::atomic::AtomicUsize::new(0);
        let after_spawn = || {
            launches.fetch_add(1, Ordering::Relaxed);
            launched.notify_one();
        };
        {
            let first = run_headless_process_prompt_with_authority(
                &state,
                request.clone(),
                None,
                Some(&after_spawn),
                Some(RegisteredStartTarget::capture("agent-1", identity.clone())),
            );
            tokio::pin!(first);
            tokio::select! {
                _ = launched.notified() => {},
                result = &mut first => panic!("process returned before simulating lost receipt: {result:?}"),
            }
            use wardian_core::conversation_lease::{find_active_conflict, load_leases_checked};
            assert!(find_active_conflict(
                &load_leases_checked().unwrap(),
                "agent-1",
                "",
                &(now + chrono::Duration::hours(1)).to_rfc3339(),
            )
            .is_some());
        }

        let duplicate = run_headless_process_prompt_with_authority(
            &state,
            request,
            None,
            Some(&after_spawn),
            Some(RegisteredStartTarget::capture("agent-1", identity)),
        )
        .await
        .unwrap_err();
        assert_eq!(
            duplicate.kind(),
            crate::manager::HeadlessRunErrorKind::Uncertain
        );
        assert_eq!(launches.load(Ordering::Relaxed), 1);
        let attempts =
            wardian_core::db::list_interaction_delivery_attempts(&interaction.id).unwrap();
        assert_eq!(attempts.len(), 1);
        assert_eq!(
            attempts[0].delivery_phase.as_deref(),
            Some("process_launching")
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if wardian_core::conversation_lease::load_leases_checked()
                    .unwrap()
                    .is_empty()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the detached supervisor joined its process and released the exact lease");
        let evidence = wardian_core::db::get_db_conn(|conn| {
            Ok(conn.query_row(
                "SELECT mode, effect, closure FROM registered_dispatch_attempts WHERE id = ?1",
                [&attempts[0].id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )?)
        })
        .unwrap();
        assert_eq!(
            evidence,
            (
                "standalone".into(),
                "possible".into(),
                "process_closed".into()
            )
        );
    }

    #[tokio::test]
    async fn headless_process_timeout_preserves_an_uncertain_attempt() {
        if !node_available() {
            return;
        }
        let _env = TestEnv::new_async().await;
        let workspace = tempfile::tempdir().expect("workspace");
        std::env::set_var("WARDIAN_MOCK_SCENARIO", "headless_delayed");
        std::env::set_var("WARDIAN_MOCK_DELAY_MS", "1000");
        let state = crate::state::AppState::new();
        let interaction = state
            .interactions
            .create_message_durable(
                None,
                vec!["agent-1".to_string()],
                InteractionBodyRef::Inline {
                    body: "take too long".to_string(),
                },
            )
            .await
            .expect("interaction");

        // Deadline and cancellation observation are checked with paused time in
        // manager::headless. This real-process test includes OS cleanup and persistence.
        let error = run_headless_process_prompt(
            &state,
            HeadlessProcessPromptRequest {
                node: "timeout".to_string(),
                provider: "mock".to_string(),
                cwd: workspace.path().to_path_buf(),
                prompt: "take too long".to_string(),
                session_id: "agent-1".to_string(),
                memory_agent_id: None,
                resume_session: None,
                config_override: None,
                interaction_id: Some(interaction.id.clone()),
                timeout: Duration::from_millis(25),
                lease_owner: None,
                cancellation_marker: None,
            },
        )
        .await
        .expect_err("headless process should time out");

        assert_eq!(
            error.kind(),
            crate::manager::HeadlessRunErrorKind::Uncertain
        );
        assert!(error.contains("exceeded its"));
        let attempts = wardian_core::db::list_interaction_delivery_attempts(&interaction.id)
            .expect("attempts");
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].delivery_state, "unknown");
        assert_eq!(
            attempts[0].observed_state.as_deref(),
            Some("process_outcome_uncertain")
        );
    }

    #[test]
    fn headless_error_diagnostic_redacts_prompt_and_bounds_output() {
        let prompt = "secret customer prompt";
        let raw = format!(
            "Headless provider mock exited with status 1: failed while handling {prompt}\n{}",
            "x".repeat(400)
        );

        let sanitized = sanitize_headless_error(&raw, prompt);

        assert!(!sanitized.contains(prompt));
        assert!(sanitized.contains("[redacted prompt]"));
        assert!(sanitized.len() <= 243);
    }
}
