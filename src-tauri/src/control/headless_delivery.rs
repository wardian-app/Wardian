//! Leased background message execution and native Codex dispatch.
use super::*;
use crate::delivery::registered_process::{
    capacity::{CapacityStartError, CapacityStartRequest},
    RegisteredProcessStart,
};
use crate::state::resource_admission::{ResourceWaitError, StartIdentity};
use wardian_core::resource_admission::WaitingReason;

/// Records the lease-derived status that the roster, telemetry, and CLI
/// snapshots expose during a headless run. The underlying persisted status is
/// left intact: a completed run returns an offline agent to `off` rather than
/// inventing a live `idle` session.
pub(super) async fn record_headless_status_observation(
    app: Option<&AppHandle>,
    state: &AppState,
    info: &DeliveryTargetInfo,
) {
    let observed_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let agents = state.agents.lock().await;
    let Some(agent) = agents.get(&info.uuid) else {
        return;
    };
    if !delivery_target_matches_current_agent(agent, info)
        || !matches!(
            (
                &info.lifecycle_revision,
                wardian_core::agent_lifecycle_intent::registered_start_revision(&info.uuid)
            ),
            (Ok(captured), Ok(current)) if *captured == current
        )
    {
        return;
    };
    let status = snapshot_agent(agent).status;
    if let Ok(mut last_status_at) = agent.last_status_at.lock() {
        *last_status_at = Some(observed_at.clone());
    }
    if let Ok(mut watch_state) = agent.watch_state.lock() {
        watch_state.push_event(
            "status",
            serde_json::json!({
                "status": status,
                "observed_at": observed_at,
                "source": "headless_process",
            }),
        );
    };
    // Publish while the roster read is still held so a Pause status cannot
    // overtake this observation after the exact revision check.
    if let Some(app) = app {
        let display_status = display_status_for_agent_event(&status);
        let _ = app.emit(
            "agent-status-updated",
            serde_json::json!({
                "session_id": info.uuid,
                "current_status": display_status,
            }),
        );
    }
    drop(agents);
}

fn display_status_for_agent_event(status: &str) -> &'static str {
    match status {
        "headless" => "Headless",
        "idle" => "Idle",
        "processing" => "Processing...",
        "action_required" => "Action Needed",
        _ => "Off",
    }
}

/// Keep an Off agent's conversation across headless runs. Called while the
/// run's lease is still held; a failed publication leaves the next run fresh.
pub(super) async fn publish_headless_run_identity(
    state: &AppState,
    info: &DeliveryTargetInfo,
    provider_session_id: Option<&str>,
) {
    let Some(native_id) = provider_session_id else {
        return;
    };
    if let Err(error) =
        crate::manager::headless_identity::publish_headless_identity(state, &info.config, native_id)
            .await
    {
        crate::utils::logging::log_debug(&format!(
            "[Wardian] headless {} conversation for {} was not kept: {error}",
            info.provider, info.uuid
        ));
    }
}

pub(super) async fn deliver_headless_message(
    state: &AppState,
    request: HeadlessMessageDeliveryRequest<'_>,
) -> HeadlessMessageDelivery {
    let HeadlessMessageDeliveryRequest {
        app,
        info,
        interaction_id,
        prompt,
        input_mode,
        queue_policy,
        origin,
        timeout,
        lifecycle_guard,
        orchestration,
        parent_interaction_id,
        client_send_authority,
    } = request;
    drop(lifecycle_guard);
    let deadline = match codex_background::startup_deadline(
        orchestration.and_then(|options| options.deadline_at.as_deref()),
        timeout,
    ) {
        Ok(deadline) => deadline,
        Err(error) => {
            return HeadlessMessageDelivery::Completed(Box::new(native_delivery_failure_detail(
                info,
                interaction_id,
                input_mode,
                queue_policy,
                &error,
            )))
        }
    };
    let admission = direct_start_request(info, interaction_id, origin, prompt.as_bytes());
    let start = match admission {
        Ok(admission) => {
            RegisteredProcessStart::claim_capacity(
                state,
                info.registered_start_target(),
                &info.config,
                CapacityStartRequest {
                    admission,
                    interaction_id: interaction_id.to_owned(),
                    attempt_id: None,
                    lease: draft_headless_message_lease(info, interaction_id),
                    workspace: info.cwd.clone(),
                    deadline: queue_policy.is_queue_if_busy().then_some(deadline.0),
                    interrupted: false,
                },
                || false,
            )
            .await
        }
        Err(error) => Err(CapacityStartError::from(ResourceWaitError::from(error))),
    };
    let (start, lifecycle_guard) = match start {
        Ok(start) => start,
        Err(CapacityStartError::Wait(ResourceWaitError::Waiting(
            WaitingReason::ConversationBusy,
        ))) => {
            return HeadlessMessageDelivery::Rejected(
                Box::new(
                    delivery_target_info(state, &info.uuid)
                        .await
                        .unwrap_or_else(|_| info.clone()),
                ),
                "conversation_leased",
            );
        }
        Err(error) => {
            let existing_admission = matches!(
                &error,
                CapacityStartError::Wait(ResourceWaitError::Existing(_))
            );
            let error = error.into_headless();
            let mut detail = headless_message_failure_detail(
                info,
                interaction_id,
                input_mode,
                queue_policy,
                "resource_admission",
                error.message(),
            );
            if error.kind() == crate::manager::HeadlessRunErrorKind::Uncertain {
                detail.delivery_state = "submitted_unconfirmed".into();
                detail.delivery_phase = Some("submitted_unconfirmed".into());
            } else if error.kind() == crate::manager::HeadlessRunErrorKind::Cancelled {
                detail.delivery_state = "cancelled".into();
                detail.delivery_phase = Some("cancelled_before_submit".into());
            }
            // A duplicate observer cannot reserve the original attempt's
            // delivery key. Only persist a new definite admission failure.
            if !existing_admission && error.failed_before_submit() {
                persist_interaction_delivery_attempt(
                    state,
                    interaction_id,
                    &info.uuid,
                    DeliveryTransportKind::HeadlessProcess,
                    &detail,
                )
                .await;
            }
            record_delivery_attempt(state, &detail).await;
            return HeadlessMessageDelivery::Completed(Box::new(detail));
        }
    };
    let lease_owner = start
        .coupled_lease_owner()
        .expect("coupled registered start")
        .clone();
    let current_info = match delivery_target_info(state, &info.uuid).await {
        Ok(current_info) => current_info,
        Err(error) => {
            let detail = headless_message_failure_detail(
                info,
                interaction_id,
                input_mode,
                queue_policy,
                "target_replaced",
                error.message,
            );
            persist_interaction_delivery_attempt(
                state,
                interaction_id,
                &info.uuid,
                DeliveryTransportKind::HeadlessProcess,
                &detail,
            )
            .await;
            record_delivery_attempt(state, &detail).await;
            return HeadlessMessageDelivery::Completed(Box::new(detail));
        }
    };
    if !same_background_delivery_target(info, &current_info) {
        return HeadlessMessageDelivery::Rejected(Box::new(current_info), "target_replaced");
    }
    if !status_uses_headless_delivery(&current_info.status) {
        return HeadlessMessageDelivery::Rejected(Box::new(current_info), "target_not_dormant");
    }
    record_headless_status_observation(app, state, &current_info).await;
    let codex_generation = if current_info.provider == "codex" {
        Some(
            state
                .interactions
                .start_provider_input_generation(
                    &current_info.uuid,
                    ProviderInputReadiness::Booting,
                    None,
                )
                .await
                .generation,
        )
    } else {
        None
    };
    if let Some(generation) = codex_generation {
        let local = match state.native_delivery.register_queued_codex_delivery(
            &current_info.uuid,
            generation,
            &lease_owner,
        ) {
            Ok(local) => local,
            Err(error) => {
                return HeadlessMessageDelivery::Completed(Box::new(
                    native_delivery_failure_detail(
                        &current_info,
                        interaction_id,
                        input_mode,
                        queue_policy,
                        &error,
                    ),
                ))
            }
        };
        drop(lifecycle_guard);
        return codex_background::admit(
            state,
            HeadlessMessageDeliveryRequest {
                app,
                info: &current_info,
                interaction_id,
                prompt,
                input_mode,
                queue_policy,
                origin,
                timeout,
                lifecycle_guard: None,
                orchestration,
                parent_interaction_id,
                client_send_authority,
            },
            start,
            local,
            deadline,
        )
        .await;
    }
    drop(lifecycle_guard);

    let result = crate::delivery::headless_process::run_headless_process_prompt_with_capacity(
        state,
        crate::delivery::HeadlessProcessPromptRequest {
            node: "message_delivery".to_string(),
            provider: current_info.provider.clone(),
            cwd: current_info.cwd.clone(),
            prompt: prompt.to_string(),
            session_id: current_info.uuid.clone(),
            memory_agent_id: Some(current_info.uuid.clone()),
            resume_session: current_info.resume_session.clone(),
            config_override: Some(current_info.config.clone()),
            interaction_id: Some(interaction_id.to_string()),
            timeout,
            lease_owner: Some(lease_owner),
            cancellation_marker: None,
        },
        client_send_authority.clone(),
        None,
        start,
    )
    .await;

    match result {
        Ok(result) => {
            publish_headless_run_identity(
                state,
                &current_info,
                result.provider_session_id.as_deref(),
            )
            .await;
            record_headless_message_response(
                state,
                &current_info,
                interaction_id,
                &result.response,
            )
            .await;
            record_headless_message_exchange(
                state,
                &current_info,
                interaction_id,
                prompt,
                &result.response,
                origin,
            )
            .await;
            let detail = DeliveryDetail {
                uuid: current_info.uuid.clone(),
                name: current_info.name.clone(),
                provider: current_info.provider.clone(),
                runtime_state: "headless_process".to_string(),
                delivery_state: "provider_applied".to_string(),
                input_mode,
                queue_policy,
                message_id: Some(interaction_id.to_string()),
                delivery_phase: Some("process_completed".to_string()),
                observed_state: Some("stdout_parsed".to_string()),
                reason: Some("target was not live; ran provider headlessly".to_string()),
                profile: Some(
                    crate::utils::delivery_profile::delivery_profile(&current_info.provider)
                        .provider,
                ),
                error: None,
            };
            record_delivery_attempt(state, &detail).await;
            drop(result);
            record_headless_status_observation(app, state, &current_info).await;
            HeadlessMessageDelivery::Completed(Box::new(detail))
        }
        Err(error) => {
            let diagnostic =
                crate::delivery::headless_process::sanitize_headless_error(error.message(), prompt);
            let error_code = if client_send_authority.is_some()
                && crate::remote::client_messages::is_authority_failure_code(error.message())
            {
                error.message()
            } else {
                "headless_process_failed"
            };
            let mut detail = headless_message_failure_detail(
                &current_info,
                interaction_id,
                input_mode,
                queue_policy,
                error_code,
                diagnostic,
            );
            let (state_name, phase) = match error.kind() {
                crate::manager::HeadlessRunErrorKind::DefiniteFailure
                    if error.failed_before_submit() =>
                {
                    ("failed", "failed_before_submit")
                }
                crate::manager::HeadlessRunErrorKind::DefiniteFailure => {
                    ("failed", "process_failed")
                }
                crate::manager::HeadlessRunErrorKind::Uncertain => {
                    ("submitted_unconfirmed", "process_outcome_uncertain")
                }
                crate::manager::HeadlessRunErrorKind::Cancelled => {
                    ("cancelled", "process_cancelled")
                }
            };
            detail.delivery_state = state_name.to_string();
            detail.delivery_phase = Some(phase.to_string());
            // The process runner already persisted this attempt. This watch
            // record is intentionally not another durable delivery attempt.
            record_delivery_attempt(state, &detail).await;
            record_headless_status_observation(app, state, &current_info).await;
            HeadlessMessageDelivery::Completed(Box::new(detail))
        }
    }
}

pub(super) fn direct_start_request(
    info: &DeliveryTargetInfo,
    interaction_id: &str,
    origin: Option<&MessageOrigin>,
    input: &[u8],
) -> Result<
    wardian_core::resource_admission::AdmissionRequest,
    wardian_core::resource_admission::AdmissionError,
> {
    let project = info
        .config
        .git_worktree_source
        .as_deref()
        .map(std::path::Path::new)
        .unwrap_or(&info.cwd);
    StartIdentity::Direct {
        interaction_id,
        target_id: &info.uuid,
    }
    .request(
        origin.map(|MessageOrigin::WardianAgent { session_id, .. }| session_id.as_str()),
        project,
        &info.provider,
        input,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::resource_admission::ResourceTicket;

    #[tokio::test]
    async fn duplicate_observer_does_not_reserve_the_original_launch_receipt() {
        let home = super::super::test_support::TestWardianHome::new_async().await;
        let state = AppState::new();
        let agent = super::super::tests::test_agent("receiver", "Receiver", "Test");
        {
            let mut config = agent.config.lock().unwrap();
            config.provider = "mock".into();
            config.is_off = true;
            config.folder = home.path().to_string_lossy().into_owned();
        }
        *agent.current_status.lock().unwrap() = "Off".into();
        state.agents.lock().await.insert("receiver".into(), agent);
        let info = delivery_target_info(&state, "receiver").await.unwrap();
        let interaction = state
            .interactions
            .create_message_durable(
                None,
                vec!["receiver".into()],
                wardian_core::control::InteractionBodyRef::Inline {
                    body: "synthetic".into(),
                },
            )
            .await
            .unwrap();
        let request = direct_start_request(&info, &interaction.id, None, b"synthetic").unwrap();
        let host = state.resource_admission_host().await.unwrap();
        let _original = ResourceTicket::enroll(host, &request, info.cwd.clone(), None).unwrap();
        let observed = deliver_headless_message(
            &state,
            HeadlessMessageDeliveryRequest {
                app: None,
                info: &info,
                interaction_id: &interaction.id,
                prompt: "synthetic",
                input_mode: MessageInputMode::Message,
                queue_policy: QueuePolicy::QueueIfBusy,
                origin: None,
                timeout: std::time::Duration::from_secs(5),
                lifecycle_guard: None,
                orchestration: None,
                parent_interaction_id: None,
                client_send_authority: None,
            },
        )
        .await;
        let HeadlessMessageDelivery::Completed(detail) = observed else {
            panic!("duplicate must return the observed pending ownership")
        };
        assert_eq!(
            detail.delivery_phase.as_deref(),
            Some("submitted_unconfirmed")
        );
        assert!(
            wardian_core::db::list_interaction_delivery_attempts(&interaction.id)
                .unwrap()
                .is_empty()
        );
    }
}
